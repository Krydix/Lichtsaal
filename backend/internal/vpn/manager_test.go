package vpn

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"
)

type memorySettings struct {
	mu    sync.Mutex
	value string
}

func TestManagerPublishesEveryGateTransition(t *testing.T) {
	manager, err := NewManager(context.Background(), &memorySettings{})
	if err != nil {
		t.Fatal(err)
	}
	defer manager.Close()
	changes := make(chan bool, 3)
	manager.SetGateChangedHandler(func(open bool) { changes <- open })
	assertChange := func(expected bool) {
		t.Helper()
		select {
		case actual := <-changes:
			if actual != expected {
				t.Fatalf("gate transition = %v, want %v", actual, expected)
			}
		case <-time.After(time.Second):
			t.Fatalf("gate transition %v was not published", expected)
		}
	}
	assertChange(false)
	manager.setGate(true, "healthy")
	assertChange(true)
	manager.setGate(false, "stopped")
	assertChange(false)
}

func (store *memorySettings) Setting(context.Context, string) (string, error) {
	store.mu.Lock()
	defer store.mu.Unlock()
	return store.value, nil
}

func (store *memorySettings) SetSetting(_ context.Context, _ string, value string) error {
	store.mu.Lock()
	store.value = value
	store.mu.Unlock()
	return nil
}

func TestManagerControlsGluetunAndOpensStableGate(t *testing.T) {
	var mu sync.Mutex
	vpnStatus := "stopped"
	control := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, request *http.Request) {
		if request.Header.Get("X-API-Key") != "test-api-key" {
			response.WriteHeader(http.StatusUnauthorized)
			return
		}
		switch request.URL.Path {
		case "/v1/vpn/status":
			if request.Method == http.MethodPut {
				var payload struct {
					Status string `json:"status"`
				}
				if err := json.NewDecoder(request.Body).Decode(&payload); err != nil {
					t.Error(err)
				}
				mu.Lock()
				vpnStatus = payload.Status
				mu.Unlock()
			}
			mu.Lock()
			status := vpnStatus
			mu.Unlock()
			_ = json.NewEncoder(response).Encode(map[string]string{"status": status})
		case "/v1/publicip/ip":
			_ = json.NewEncoder(response).Encode(map[string]string{"public_ip": "203.0.113.42"})
		default:
			response.WriteHeader(http.StatusNotFound)
		}
	}))
	defer control.Close()
	health := httptest.NewServer(http.HandlerFunc(func(response http.ResponseWriter, _ *http.Request) {
		mu.Lock()
		status := vpnStatus
		mu.Unlock()
		if status != "running" {
			response.WriteHeader(http.StatusInternalServerError)
			return
		}
		response.WriteHeader(http.StatusOK)
	}))
	defer health.Close()

	store := &memorySettings{}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	manager, err := NewManager(ctx, store, WithSharedNetworkNamespace(true),
		WithClientTimeout(time.Second), WithConnectTimeout(time.Second),
		WithControllerConfig(Config{HealthCheckInterval: 10 * time.Millisecond, ReconnectDelay: 10 * time.Millisecond}))
	if err != nil {
		t.Fatal(err)
	}
	defer manager.Close()
	opened := make(chan struct{}, 1)
	manager.SetGateOpenedHandler(func() {
		select {
		case opened <- struct{}{}:
		default:
		}
	})
	status, err := manager.Configure(ctx, SaveSettingsCommand{
		Enabled: true, ControlURL: control.URL, HealthURL: health.URL,
		AuthMode: AuthModeAPIKey, Credential: "test-api-key",
	})
	if err != nil {
		t.Fatal(err)
	}
	if !status.Configured || !status.Enabled || !status.HasCredential || !status.IsolationAvailable {
		t.Fatalf("configured status = %#v", status)
	}
	select {
	case <-opened:
	case <-time.After(2 * time.Second):
		t.Fatal("VPN gate did not open")
	}
	status, _ = manager.Status(ctx)
	if status.State != StateHealthy || !status.GateOpen || !status.KillSwitchOn {
		t.Fatalf("healthy status = %#v", status)
	}
	result, err := manager.Test(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Reachable || !result.Healthy || result.VPNStatus != "running" || result.PublicIP != "203.0.113.42" {
		t.Fatalf("test result = %#v", result)
	}
	encoded, _ := json.Marshal(status)
	if strings.Contains(string(encoded), "test-api-key") {
		t.Fatalf("status exposed API key: %s", encoded)
	}
	removed, err := manager.Remove(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if removed.Configured || removed.GateOpen {
		t.Fatalf("removed status = %#v", removed)
	}
}

func TestManagerRejectsUnsafeTopologyAndRemoteControlEndpoints(t *testing.T) {
	manager, err := NewManager(context.Background(), &memorySettings{})
	if err != nil {
		t.Fatal(err)
	}
	defer manager.Close()
	_, err = manager.Configure(context.Background(), SaveSettingsCommand{
		Enabled: true, ControlURL: "http://127.0.0.1:8000", HealthURL: "http://127.0.0.1:9999",
		AuthMode: AuthModeNone,
	})
	if err == nil || !strings.Contains(err.Error(), "shared network namespace") {
		t.Fatalf("unsafe topology error = %v", err)
	}
	_, err = manager.Configure(context.Background(), SaveSettingsCommand{
		ControlURL: "http://gluetun:8000", HealthURL: "http://127.0.0.1:9999", AuthMode: AuthModeNone,
	})
	if err == nil || !strings.Contains(err.Error(), "loopback") {
		t.Fatalf("remote endpoint error = %v", err)
	}
}

func TestManagerRequiredProtectionRejectsDisableAndRemoval(t *testing.T) {
	manager, err := NewManager(context.Background(), &memorySettings{}, WithSharedNetworkNamespace(true), WithRequired(true))
	if err != nil {
		t.Fatal(err)
	}
	defer manager.Close()
	_, err = manager.Configure(context.Background(), SaveSettingsCommand{
		Enabled: false, ControlURL: "http://127.0.0.1:8000", HealthURL: "http://127.0.0.1:9999",
		AuthMode: AuthModeNone,
	})
	if err == nil || !strings.Contains(err.Error(), "required") {
		t.Fatalf("disable error = %v", err)
	}
	_, err = manager.Remove(context.Background())
	if err == nil || !strings.Contains(err.Error(), "required") {
		t.Fatalf("remove error = %v", err)
	}
}

func TestManagerDoesNotReuseCredentialAcrossAuthenticationModes(t *testing.T) {
	manager, err := NewManager(context.Background(), &memorySettings{})
	if err != nil {
		t.Fatal(err)
	}
	defer manager.Close()
	_, err = manager.Configure(context.Background(), SaveSettingsCommand{
		ControlURL: "http://127.0.0.1:8000", HealthURL: "http://127.0.0.1:9999",
		AuthMode: AuthModeAPIKey, Credential: "api-key",
	})
	if err != nil {
		t.Fatal(err)
	}
	_, err = manager.Configure(context.Background(), SaveSettingsCommand{
		ControlURL: "http://127.0.0.1:8000", HealthURL: "http://127.0.0.1:9999",
		AuthMode: AuthModeBasic, Username: "operator",
	})
	if err == nil || !strings.Contains(err.Error(), "username and password") {
		t.Fatalf("authentication-mode credential reuse error = %v", err)
	}
}
