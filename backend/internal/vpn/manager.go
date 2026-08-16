package vpn

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
	"strings"
	"sync"
	"time"
)

const settingsKey = "vpn.gluetun.configuration"

type AuthMode string

const (
	AuthModeAPIKey AuthMode = "api_key"
	AuthModeBasic  AuthMode = "basic"
	AuthModeNone   AuthMode = "none"
)

type SaveSettingsCommand struct {
	Enabled         bool     `json:"enabled"`
	ControlURL      string   `json:"controlUrl"`
	HealthURL       string   `json:"healthUrl"`
	AuthMode        AuthMode `json:"authMode"`
	Username        string   `json:"username"`
	Credential      string   `json:"credential"`
	ClearCredential bool     `json:"clearCredential"`
}

type ConfigurationStatus struct {
	Configured         bool      `json:"configured"`
	Enabled            bool      `json:"enabled"`
	Required           bool      `json:"required"`
	Provider           string    `json:"provider"`
	ControlURL         string    `json:"controlUrl"`
	HealthURL          string    `json:"healthUrl"`
	AuthMode           AuthMode  `json:"authMode"`
	Username           string    `json:"username,omitempty"`
	HasCredential      bool      `json:"hasCredential"`
	IsolationAvailable bool      `json:"isolationAvailable"`
	State              State     `json:"state"`
	GateOpen           bool      `json:"gateOpen"`
	KillSwitchOn       bool      `json:"killSwitchOn"`
	Reason             string    `json:"reason,omitempty"`
	LastError          string    `json:"lastError,omitempty"`
	ConnectedAt        time.Time `json:"connectedAt,omitempty"`
	UpdatedAt          time.Time `json:"updatedAt"`
}

type ConnectionTest struct {
	Reachable bool   `json:"reachable"`
	VPNStatus string `json:"vpnStatus"`
	Healthy   bool   `json:"healthy"`
	PublicIP  string `json:"publicIp,omitempty"`
}

type settings struct {
	Enabled    bool     `json:"enabled"`
	ControlURL string   `json:"controlUrl"`
	HealthURL  string   `json:"healthUrl"`
	AuthMode   AuthMode `json:"authMode"`
	Username   string   `json:"username,omitempty"`
	Credential string   `json:"credential,omitempty"`
}

type SettingsStore interface {
	Setting(context.Context, string) (string, error)
	SetSetting(context.Context, string, string) error
}

type ManagerOption func(*Manager)

func WithSharedNetworkNamespace(available bool) ManagerOption {
	return func(manager *Manager) { manager.isolationAvailable = available }
}

func WithRequired(required bool) ManagerOption {
	return func(manager *Manager) { manager.required = required }
}

func WithControllerConfig(configuration Config) ManagerOption {
	return func(manager *Manager) { manager.controllerConfig = configuration }
}

func WithClientTimeout(timeout time.Duration) ManagerOption {
	return func(manager *Manager) { manager.clientTimeout = timeout }
}

func WithConnectTimeout(timeout time.Duration) ManagerOption {
	return func(manager *Manager) { manager.connectTimeout = timeout }
}

type Manager struct {
	parent context.Context
	store  SettingsStore
	gate   *gate

	mu                 sync.RWMutex
	configuration      settings
	configured         bool
	isolationAvailable bool
	required           bool
	controllerStatus   Status
	controllerConfig   Config
	clientTimeout      time.Duration
	connectTimeout     time.Duration
	cancel             context.CancelFunc
	done               chan struct{}
	runID              uint64
	gateOpenedHandler  func()
	gateChangedHandler func(bool)
}

func NewManager(ctx context.Context, store SettingsStore, options ...ManagerOption) (*Manager, error) {
	if store == nil {
		return nil, errors.New("VPN settings store is required")
	}
	manager := &Manager{
		parent: ctx, store: store, gate: newGate(), clientTimeout: 5 * time.Second,
		connectTimeout:   30 * time.Second,
		controllerStatus: Status{State: StateStopped, UpdatedAt: time.Now().UTC()},
	}
	manager.gate.set(false, "VPN is not configured")
	for _, option := range options {
		option(manager)
	}
	raw, err := store.Setting(ctx, settingsKey)
	if err != nil {
		return nil, err
	}
	if raw == "" {
		return manager, nil
	}
	if err := json.Unmarshal([]byte(raw), &manager.configuration); err != nil {
		return nil, fmt.Errorf("decode VPN settings: %w", err)
	}
	manager.configured = true
	if manager.required && !manager.configuration.Enabled {
		manager.configuration.Enabled = true
		encoded, err := json.Marshal(manager.configuration)
		if err != nil {
			return nil, err
		}
		if err := store.SetSetting(ctx, settingsKey, string(encoded)); err != nil {
			return nil, err
		}
	}
	if err := validateSettings(manager.configuration, manager.isolationAvailable); err != nil {
		manager.controllerStatus = Status{State: StateFailed, LastError: err.Error(), UpdatedAt: time.Now().UTC()}
		manager.gate.set(false, err.Error())
		return manager, nil
	}
	if manager.configuration.Enabled {
		manager.start(manager.configuration)
	}
	return manager, nil
}

func (manager *Manager) Gate() Gate { return manager.gate }

func (manager *Manager) SetGateOpenedHandler(handler func()) {
	manager.mu.Lock()
	manager.gateOpenedHandler = handler
	open := manager.gate.Open()
	manager.mu.Unlock()
	if open && handler != nil {
		go handler()
	}
}

func (manager *Manager) SetGateChangedHandler(handler func(bool)) {
	manager.mu.Lock()
	manager.gateChangedHandler = handler
	open := manager.gate.Open()
	manager.mu.Unlock()
	if handler != nil {
		handler(open)
	}
}

func (manager *Manager) Status(context.Context) (ConfigurationStatus, error) {
	manager.mu.RLock()
	configuration := manager.configuration
	configured := manager.configured
	status := manager.controllerStatus
	isolationAvailable := manager.isolationAvailable
	required := manager.required
	manager.mu.RUnlock()
	snapshot := manager.gate.Snapshot()
	return ConfigurationStatus{
		Configured: configured, Enabled: configuration.Enabled, Required: required, Provider: "gluetun",
		ControlURL: configuration.ControlURL, HealthURL: configuration.HealthURL,
		AuthMode: configuration.AuthMode, Username: configuration.Username,
		HasCredential: configuration.Credential != "", IsolationAvailable: isolationAvailable,
		State: status.State, GateOpen: snapshot.Open, KillSwitchOn: status.KillSwitchOn,
		Reason: snapshot.Reason, LastError: status.LastError, ConnectedAt: status.ConnectedAt,
		UpdatedAt: status.UpdatedAt,
	}, nil
}

func (manager *Manager) Configure(ctx context.Context, command SaveSettingsCommand) (ConfigurationStatus, error) {
	manager.mu.RLock()
	existing := manager.configuration
	isolationAvailable := manager.isolationAvailable
	required := manager.required
	manager.mu.RUnlock()
	if required && !command.Enabled {
		return ConfigurationStatus{}, errors.New("VPN acquisition protection is required by this deployment")
	}
	credential := ""
	if command.AuthMode == existing.AuthMode {
		credential = existing.Credential
	}
	configuration := settings{
		Enabled: command.Enabled, ControlURL: strings.TrimRight(strings.TrimSpace(command.ControlURL), "/"),
		HealthURL: strings.TrimRight(strings.TrimSpace(command.HealthURL), "/"), AuthMode: command.AuthMode,
		Username: strings.TrimSpace(command.Username), Credential: credential,
	}
	if command.ClearCredential {
		configuration.Credential = ""
	}
	if credential := strings.TrimSpace(command.Credential); credential != "" {
		configuration.Credential = credential
	}
	if err := validateSettings(configuration, isolationAvailable); err != nil {
		return ConfigurationStatus{}, err
	}
	encoded, err := json.Marshal(configuration)
	if err != nil {
		return ConfigurationStatus{}, err
	}
	if err := manager.store.SetSetting(ctx, settingsKey, string(encoded)); err != nil {
		return ConfigurationStatus{}, err
	}
	manager.stop()
	manager.mu.Lock()
	manager.configuration = configuration
	manager.configured = true
	manager.controllerStatus = Status{State: StateStopped, UpdatedAt: time.Now().UTC()}
	manager.mu.Unlock()
	if configuration.Enabled {
		manager.start(configuration)
	} else {
		manager.setGate(false, "VPN is disabled")
	}
	return manager.Status(ctx)
}

func (manager *Manager) Test(ctx context.Context) (ConnectionTest, error) {
	manager.mu.RLock()
	configuration := manager.configuration
	configured := manager.configured
	manager.mu.RUnlock()
	if !configured {
		return ConnectionTest{}, errors.New("VPN is not configured")
	}
	client := newGluetunClient(configuration, manager.clientTimeout)
	status, err := client.status(ctx)
	if err != nil {
		return ConnectionTest{}, err
	}
	healthy, err := client.healthy(ctx)
	if err != nil {
		return ConnectionTest{}, err
	}
	result := ConnectionTest{Reachable: true, VPNStatus: status, Healthy: healthy}
	if healthy {
		result.PublicIP, _ = client.publicIP(ctx)
	}
	return result, nil
}

func (manager *Manager) Remove(ctx context.Context) (ConfigurationStatus, error) {
	manager.mu.RLock()
	required := manager.required
	manager.mu.RUnlock()
	if required {
		return ConfigurationStatus{}, errors.New("VPN acquisition protection is required by this deployment")
	}
	manager.stop()
	if err := manager.store.SetSetting(ctx, settingsKey, ""); err != nil {
		return ConfigurationStatus{}, err
	}
	manager.mu.Lock()
	manager.configuration = settings{}
	manager.configured = false
	manager.controllerStatus = Status{State: StateStopped, UpdatedAt: time.Now().UTC()}
	manager.mu.Unlock()
	manager.setGate(false, "VPN is not configured")
	return manager.Status(ctx)
}

func (manager *Manager) Close() { manager.stop() }

func (manager *Manager) start(configuration settings) {
	client := newGluetunClient(configuration, manager.clientTimeout)
	controller, err := NewController(manager.controllerConfig,
		&gluetunTunnel{client: client, connectTimeout: manager.connectTimeout},
		gluetunFirewall{settings: configuration, isolationAvailable: manager.isolationAvailable})
	if err != nil {
		manager.mu.Lock()
		manager.controllerStatus = Status{State: StateFailed, LastError: err.Error(), UpdatedAt: time.Now().UTC()}
		manager.mu.Unlock()
		manager.setGate(false, err.Error())
		return
	}
	ctx, cancel := context.WithCancel(manager.parent)
	events, unsubscribe := controller.Subscribe(32)
	manager.mu.Lock()
	manager.runID++
	runID := manager.runID
	done := make(chan struct{})
	manager.cancel = cancel
	manager.done = done
	manager.controllerStatus = Status{State: StateStarting, UpdatedAt: time.Now().UTC()}
	manager.mu.Unlock()
	manager.setGate(false, "VPN controller is starting")
	go manager.runController(ctx, runID, controller, events, unsubscribe, done)
}

func (manager *Manager) runController(ctx context.Context, runID uint64, controller *Controller, eventStream <-chan Event, unsubscribe func(), done chan struct{}) {
	defer close(done)
	defer unsubscribe()
	result := make(chan error, 1)
	go func() { result <- controller.Run(ctx) }()
	for {
		select {
		case event, open := <-eventStream:
			if !open {
				eventStream = nil
				continue
			}
			manager.acceptEvent(runID, event)
		case <-result:
			manager.mu.Lock()
			current := manager.runID == runID
			if current {
				manager.controllerStatus = controller.Snapshot()
				manager.cancel = nil
				manager.done = nil
			}
			manager.mu.Unlock()
			if current {
				manager.setGate(false, controller.Gate().Snapshot().Reason)
			}
			return
		}
	}
}

func (manager *Manager) acceptEvent(runID uint64, event Event) {
	manager.mu.Lock()
	if manager.runID != runID {
		manager.mu.Unlock()
		return
	}
	manager.controllerStatus = event.Status
	manager.mu.Unlock()
	reason := event.Message
	if reason == "" {
		reason = controllerReason(event.Status)
	}
	manager.setGate(event.Status.GateOpen, reason)
}

func (manager *Manager) stop() {
	manager.setGate(false, "VPN controller is stopping")
	manager.mu.Lock()
	cancel, done := manager.cancel, manager.done
	manager.runID++
	manager.cancel = nil
	manager.done = nil
	manager.mu.Unlock()
	if cancel != nil {
		cancel()
	}
	if done != nil {
		select {
		case <-done:
		case <-time.After(12 * time.Second):
		}
	}
	manager.setGate(false, "VPN controller is stopped")
}

func (manager *Manager) setGate(open bool, reason string) {
	if !manager.gate.set(open, reason) {
		return
	}
	manager.mu.RLock()
	openedHandler := manager.gateOpenedHandler
	changedHandler := manager.gateChangedHandler
	manager.mu.RUnlock()
	if changedHandler != nil {
		changedHandler(open)
	}
	if open && openedHandler != nil {
		go openedHandler()
	}
}

func controllerReason(status Status) string {
	if status.LastError != "" {
		return status.LastError
	}
	return "VPN is " + string(status.State)
}

func validateSettings(configuration settings, isolationAvailable bool) error {
	if configuration.ControlURL == "" || configuration.HealthURL == "" {
		return errors.New("Gluetun control and health URLs are required")
	}
	if !isLoopbackURL(configuration.ControlURL) || !isLoopbackURL(configuration.HealthURL) {
		return errors.New("Gluetun control and health URLs must use localhost or a loopback IP")
	}
	switch configuration.AuthMode {
	case AuthModeAPIKey:
		if configuration.Credential == "" {
			return errors.New("Gluetun API key is required")
		}
	case AuthModeBasic:
		if configuration.Username == "" || configuration.Credential == "" {
			return errors.New("Gluetun basic-auth username and password are required")
		}
	case AuthModeNone:
	default:
		return fmt.Errorf("unsupported Gluetun authentication mode %q", configuration.AuthMode)
	}
	if configuration.Enabled && !isolationAvailable {
		return errors.New("VPN cannot be enabled until the backend runs in Gluetun's shared network namespace")
	}
	return nil
}

func isLoopbackURL(value string) bool {
	parsed, err := url.Parse(value)
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || parsed.User != nil ||
		parsed.RawQuery != "" || parsed.Fragment != "" || (parsed.Path != "" && parsed.Path != "/") {
		return false
	}
	host := strings.ToLower(parsed.Hostname())
	if host == "localhost" {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}
