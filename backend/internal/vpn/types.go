// Package vpn provides fail-closed coordination between a VPN tunnel, an
// operating-system firewall kill switch, and network-facing application code.
package vpn

import (
	"context"
	"errors"
	"fmt"
	"time"
)

var (
	ErrAlreadyRunning    = errors.New("vpn controller is already running")
	ErrFirewallNotActive = errors.New("vpn firewall kill switch is not active")
)

type State string

const (
	StateStopped      State = "stopped"
	StateStarting     State = "starting"
	StateConnecting   State = "connecting"
	StateHealthy      State = "healthy"
	StateReconnecting State = "reconnecting"
	StateStopping     State = "stopping"
	StateFailed       State = "failed"
)

type Config struct {
	HealthCheckInterval time.Duration
	ReconnectDelay      time.Duration
	DisconnectTimeout   time.Duration
}

func (c Config) withDefaults() Config {
	if c.HealthCheckInterval <= 0 {
		c.HealthCheckInterval = 5 * time.Second
	}
	if c.ReconnectDelay <= 0 {
		c.ReconnectDelay = 3 * time.Second
	}
	if c.DisconnectTimeout <= 0 {
		c.DisconnectTimeout = 10 * time.Second
	}
	return c
}

// Tunnel is implemented by an OpenVPN or WireGuard adapter. Healthy must
// verify the tunnel, not merely that its process is still running.
type Tunnel interface {
	Connect(context.Context) error
	Healthy(context.Context) error
	Disconnect(context.Context) error
}

// Firewall manages an OS-enforced kill switch. KillSwitchActive must inspect
// actual firewall state rather than rely only on in-memory intent.
type Firewall interface {
	EnableKillSwitch(context.Context) error
	KillSwitchActive(context.Context) (bool, error)
}

// Gate is consulted by internet-facing components before starting work.
type Gate interface {
	Wait(context.Context) error
	Open() bool
	Snapshot() GateSnapshot
}

type GateSnapshot struct {
	Open       bool      `json:"open"`
	Generation uint64    `json:"generation"`
	ChangedAt  time.Time `json:"changed_at"`
	Reason     string    `json:"reason,omitempty"`
}

type Status struct {
	State        State     `json:"state"`
	GateOpen     bool      `json:"gate_open"`
	KillSwitchOn bool      `json:"kill_switch_on"`
	Generation   uint64    `json:"generation"`
	LastError    string    `json:"last_error,omitempty"`
	ConnectedAt  time.Time `json:"connected_at,omitempty"`
	UpdatedAt    time.Time `json:"updated_at"`
}

type EventType string

const (
	EventStateChanged  EventType = "state_changed"
	EventGateOpened    EventType = "gate_opened"
	EventGateClosed    EventType = "gate_closed"
	EventTunnelError   EventType = "tunnel_error"
	EventFirewallError EventType = "firewall_error"
)

type Event struct {
	Type    EventType `json:"type"`
	At      time.Time `json:"at"`
	Status  Status    `json:"status"`
	Message string    `json:"message,omitempty"`
}

func wrap(component string, err error) error {
	if err == nil {
		return nil
	}
	return fmt.Errorf("%s: %w", component, err)
}
