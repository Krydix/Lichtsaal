package vpn

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"time"
)

type gluetunClient struct {
	settings settings
	client   *http.Client
}

func newGluetunClient(configuration settings, timeout time.Duration) *gluetunClient {
	if timeout <= 0 {
		timeout = 5 * time.Second
	}
	return &gluetunClient{
		settings: configuration,
		client: &http.Client{
			Timeout: timeout,
			CheckRedirect: func(_ *http.Request, _ []*http.Request) error {
				return errors.New("Gluetun redirects are not allowed")
			},
		},
	}
}

func (client *gluetunClient) status(ctx context.Context) (string, error) {
	var response struct {
		Status string `json:"status"`
	}
	if err := client.control(ctx, http.MethodGet, "/v1/vpn/status", nil, &response); err != nil {
		return "", err
	}
	if response.Status == "" {
		return "", errors.New("Gluetun returned an empty VPN status")
	}
	return response.Status, nil
}

func (client *gluetunClient) setStatus(ctx context.Context, status string) error {
	return client.control(ctx, http.MethodPut, "/v1/vpn/status", map[string]string{"status": status}, nil)
}

func (client *gluetunClient) healthy(ctx context.Context) (bool, error) {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, client.settings.HealthURL, nil)
	if err != nil {
		return false, err
	}
	response, err := client.client.Do(request)
	if err != nil {
		return false, fmt.Errorf("reach Gluetun health server: %w", err)
	}
	defer response.Body.Close()
	_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 64<<10))
	if response.StatusCode == http.StatusOK {
		return true, nil
	}
	if response.StatusCode >= 500 {
		return false, nil
	}
	return false, fmt.Errorf("Gluetun health server returned HTTP %d", response.StatusCode)
}

func (client *gluetunClient) publicIP(ctx context.Context) (string, error) {
	var response struct {
		PublicIP string `json:"public_ip"`
	}
	if err := client.control(ctx, http.MethodGet, "/v1/publicip/ip", nil, &response); err != nil {
		return "", err
	}
	return response.PublicIP, nil
}

func (client *gluetunClient) control(ctx context.Context, method, path string, body, destination any) error {
	var reader io.Reader
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return err
		}
		reader = bytes.NewReader(encoded)
	}
	request, err := http.NewRequestWithContext(ctx, method, client.settings.ControlURL+path, reader)
	if err != nil {
		return err
	}
	request.Header.Set("Accept", "application/json")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	switch client.settings.AuthMode {
	case AuthModeAPIKey:
		request.Header.Set("X-API-Key", client.settings.Credential)
	case AuthModeBasic:
		request.SetBasicAuth(client.settings.Username, client.settings.Credential)
	}
	response, err := client.client.Do(request)
	if err != nil {
		return fmt.Errorf("reach Gluetun control server: %w", err)
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusUnauthorized || response.StatusCode == http.StatusForbidden {
		_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 64<<10))
		return errors.New("Gluetun control server authentication failed")
	}
	if response.StatusCode < 200 || response.StatusCode >= 300 {
		_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 64<<10))
		return fmt.Errorf("Gluetun control server returned HTTP %d", response.StatusCode)
	}
	if destination == nil {
		_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 64<<10))
		return nil
	}
	if err := json.NewDecoder(io.LimitReader(response.Body, 1<<20)).Decode(destination); err != nil {
		return fmt.Errorf("decode Gluetun response: %w", err)
	}
	return nil
}

type gluetunTunnel struct {
	client         *gluetunClient
	connectTimeout time.Duration
}

func (tunnel *gluetunTunnel) Connect(ctx context.Context) error {
	if err := tunnel.client.setStatus(ctx, "running"); err != nil {
		return err
	}
	timeout := tunnel.connectTimeout
	if timeout <= 0 {
		timeout = 30 * time.Second
	}
	waitCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	ticker := time.NewTicker(500 * time.Millisecond)
	defer ticker.Stop()
	for {
		if err := tunnel.Healthy(waitCtx); err == nil {
			return nil
		}
		select {
		case <-waitCtx.Done():
			return fmt.Errorf("wait for Gluetun VPN health: %w", waitCtx.Err())
		case <-ticker.C:
		}
	}
}

func (tunnel *gluetunTunnel) Healthy(ctx context.Context) error {
	status, err := tunnel.client.status(ctx)
	if err != nil {
		return err
	}
	if status != "running" {
		return fmt.Errorf("Gluetun VPN status is %q", status)
	}
	healthy, err := tunnel.client.healthy(ctx)
	if err != nil {
		return err
	}
	if !healthy {
		return errors.New("Gluetun health check did not pass")
	}
	return nil
}

func (tunnel *gluetunTunnel) Disconnect(ctx context.Context) error {
	return tunnel.client.setStatus(ctx, "stopped")
}

// gluetunFirewall represents the OS-enforced firewall owned by the Gluetun
// network namespace. The application cannot enable or disable those rules; it
// only accepts the deployment as isolated when composition explicitly places
// this process in Gluetun's namespace and both endpoints are loopback-only.
type gluetunFirewall struct {
	settings           settings
	isolationAvailable bool
}

func (firewall gluetunFirewall) EnableKillSwitch(context.Context) error {
	if !firewall.isolationAvailable {
		return errors.New("backend is not running in the Gluetun network namespace")
	}
	if !isLoopbackURL(firewall.settings.ControlURL) || !isLoopbackURL(firewall.settings.HealthURL) {
		return errors.New("Gluetun control and health endpoints must be loopback-only")
	}
	return nil
}

func (firewall gluetunFirewall) KillSwitchActive(ctx context.Context) (bool, error) {
	return firewall.isolationAvailable && isLoopbackURL(firewall.settings.ControlURL) &&
		isLoopbackURL(firewall.settings.HealthURL), ctx.Err()
}
