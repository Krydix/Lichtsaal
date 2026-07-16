package vpn

import (
	"context"
	"errors"
	"sync"
	"time"
)

// Controller owns the security-sensitive ordering of firewall and tunnel
// operations. It deliberately has no method that disables the kill switch.
type Controller struct {
	config   Config
	tunnel   Tunnel
	firewall Firewall
	gate     *gate

	runMu   sync.Mutex
	running bool

	mu          sync.RWMutex
	status      Status
	subscribers map[uint64]chan Event
	nextSubID   uint64
}

func NewController(config Config, tunnel Tunnel, firewall Firewall) (*Controller, error) {
	if tunnel == nil {
		return nil, errors.New("vpn tunnel is required")
	}
	if firewall == nil {
		return nil, errors.New("vpn firewall is required")
	}
	return &Controller{
		config:      config.withDefaults(),
		tunnel:      tunnel,
		firewall:    firewall,
		gate:        newGate(),
		subscribers: make(map[uint64]chan Event),
		status:      Status{State: StateStopped, UpdatedAt: time.Now().UTC()},
	}, nil
}

func (c *Controller) Gate() Gate { return c.gate }

func (c *Controller) Snapshot() Status {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.status
}

// Subscribe returns state events and a cancellation function. Publishing is
// non-blocking; slow observers reconcile any missed events via Snapshot.
func (c *Controller) Subscribe(buffer int) (<-chan Event, func()) {
	if buffer < 1 {
		buffer = 1
	}
	c.mu.Lock()
	id := c.nextSubID
	c.nextSubID++
	ch := make(chan Event, buffer)
	c.subscribers[id] = ch
	c.mu.Unlock()
	var once sync.Once
	cancel := func() {
		once.Do(func() {
			c.mu.Lock()
			delete(c.subscribers, id)
			close(ch)
			c.mu.Unlock()
		})
	}
	return ch, cancel
}

// Run enables and verifies the firewall before any tunnel connection. It
// reconnects after tunnel loss. Cancellation closes the application gate and
// disconnects the tunnel while intentionally leaving the kill switch enabled.
func (c *Controller) Run(ctx context.Context) error {
	c.runMu.Lock()
	if c.running {
		c.runMu.Unlock()
		return ErrAlreadyRunning
	}
	c.running = true
	c.runMu.Unlock()
	defer func() {
		c.runMu.Lock()
		c.running = false
		c.runMu.Unlock()
	}()

	c.closeGate("vpn controller starting")
	c.transition(StateStarting, nil)
	if err := c.enableAndVerifyFirewall(ctx); err != nil {
		c.closeGate("firewall kill switch unavailable")
		c.transition(StateFailed, err)
		c.publish(EventFirewallError, err.Error())
		return err
	}

	firstAttempt := true
	for {
		if err := ctx.Err(); err != nil {
			c.shutdown()
			return err
		}
		if firstAttempt {
			c.transition(StateConnecting, nil)
			firstAttempt = false
		} else {
			c.transition(StateReconnecting, nil)
		}
		c.closeGate("vpn tunnel is not healthy")

		// Re-verify immediately before every connection attempt. This is the
		// central invariant: no tunnel starts without an active kill switch.
		if err := c.verifyFirewall(ctx); err != nil {
			c.transition(StateFailed, err)
			c.publish(EventFirewallError, err.Error())
			return err
		}
		if err := c.tunnel.Connect(ctx); err != nil {
			if ctx.Err() != nil {
				c.shutdown()
				return ctx.Err()
			}
			c.recordTunnelFailure(wrap("connect tunnel", err))
			if err := waitContext(ctx, c.config.ReconnectDelay); err != nil {
				c.shutdown()
				return err
			}
			continue
		}
		if err := c.checkHealthy(ctx); err != nil {
			c.recordTunnelFailure(err)
			c.disconnect()
			if err := waitContext(ctx, c.config.ReconnectDelay); err != nil {
				c.shutdown()
				return err
			}
			continue
		}

		c.markHealthy()
		if err := c.monitor(ctx); err != nil {
			// Close the in-process gate before logging or attempting cleanup.
			c.closeGate("vpn health check failed")
			if ctx.Err() != nil {
				c.shutdown()
				return ctx.Err()
			}
			c.recordTunnelFailure(err)
			c.disconnect()
			if err := waitContext(ctx, c.config.ReconnectDelay); err != nil {
				c.shutdown()
				return err
			}
		}
	}
}

func (c *Controller) enableAndVerifyFirewall(ctx context.Context) error {
	if err := c.firewall.EnableKillSwitch(ctx); err != nil {
		return wrap("enable firewall kill switch", err)
	}
	return c.verifyFirewall(ctx)
}

func (c *Controller) verifyFirewall(ctx context.Context) error {
	active, err := c.firewall.KillSwitchActive(ctx)
	if err != nil {
		c.setFirewall(false)
		return wrap("verify firewall kill switch", err)
	}
	c.setFirewall(active)
	if !active {
		return ErrFirewallNotActive
	}
	return nil
}

func (c *Controller) checkHealthy(ctx context.Context) error {
	if err := c.verifyFirewall(ctx); err != nil {
		return err
	}
	if err := c.tunnel.Healthy(ctx); err != nil {
		return wrap("check tunnel health", err)
	}
	return nil
}

func (c *Controller) monitor(ctx context.Context) error {
	ticker := time.NewTicker(c.config.HealthCheckInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-ticker.C:
			if err := c.checkHealthy(ctx); err != nil {
				return err
			}
		}
	}
}

func (c *Controller) markHealthy() {
	now := time.Now().UTC()
	c.mu.Lock()
	c.status.State = StateHealthy
	c.status.ConnectedAt = now
	c.status.LastError = ""
	c.status.UpdatedAt = now
	c.mu.Unlock()
	c.openGate("vpn tunnel and firewall are healthy")
	c.publish(EventStateChanged, "vpn is healthy")
}

func (c *Controller) recordTunnelFailure(err error) {
	c.closeGate(err.Error())
	c.transition(StateReconnecting, err)
	c.publish(EventTunnelError, err.Error())
}

func (c *Controller) shutdown() {
	c.closeGate("vpn controller stopped")
	c.transition(StateStopping, nil)
	c.disconnect()
	c.transition(StateStopped, nil)
}

func (c *Controller) disconnect() {
	ctx, cancel := context.WithTimeout(context.Background(), c.config.DisconnectTimeout)
	defer cancel()
	_ = c.tunnel.Disconnect(ctx)
}

func (c *Controller) transition(state State, err error) {
	c.mu.Lock()
	c.status.State = state
	c.status.UpdatedAt = time.Now().UTC()
	if err != nil {
		c.status.LastError = err.Error()
	}
	c.mu.Unlock()
	c.publish(EventStateChanged, string(state))
}

func (c *Controller) setFirewall(active bool) {
	c.mu.Lock()
	c.status.KillSwitchOn = active
	c.status.UpdatedAt = time.Now().UTC()
	c.mu.Unlock()
}

func (c *Controller) openGate(reason string) {
	if c.gate.set(true, reason) {
		c.mu.Lock()
		c.status.GateOpen = true
		c.status.Generation = c.gate.Snapshot().Generation
		c.status.UpdatedAt = time.Now().UTC()
		c.mu.Unlock()
		c.publish(EventGateOpened, reason)
	}
}

func (c *Controller) closeGate(reason string) {
	if c.gate.set(false, reason) {
		c.mu.Lock()
		c.status.GateOpen = false
		c.status.Generation = c.gate.Snapshot().Generation
		c.status.UpdatedAt = time.Now().UTC()
		c.mu.Unlock()
		c.publish(EventGateClosed, reason)
	}
}

func (c *Controller) publish(kind EventType, message string) {
	c.mu.RLock()
	event := Event{Type: kind, At: time.Now().UTC(), Status: c.status, Message: message}
	for _, ch := range c.subscribers {
		select {
		case ch <- event:
		default:
		}
	}
	c.mu.RUnlock()
}

func waitContext(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
