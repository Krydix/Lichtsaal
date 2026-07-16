package vpn

import (
	"context"
	"errors"
	"sync"
	"testing"
	"time"
)

type callLog struct {
	mu    sync.Mutex
	calls []string
}

func (l *callLog) add(call string) {
	l.mu.Lock()
	l.calls = append(l.calls, call)
	l.mu.Unlock()
}

func (l *callLog) snapshot() []string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return append([]string(nil), l.calls...)
}

type fakeFirewall struct {
	log       *callLog
	mu        sync.Mutex
	active    bool
	enableErr error
	activeErr error
}

func (f *fakeFirewall) EnableKillSwitch(context.Context) error {
	f.log.add("firewall.enable")
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.enableErr == nil {
		f.active = true
	}
	return f.enableErr
}

func (f *fakeFirewall) KillSwitchActive(context.Context) (bool, error) {
	f.log.add("firewall.active")
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.active, f.activeErr
}

type fakeTunnel struct {
	log            *callLog
	mu             sync.Mutex
	connects       int
	disconnects    int
	healthChecks   int
	connectErr     error
	healthErrors   map[int]error
	blockConnectAt int
	connectRelease <-chan struct{}
}

func (t *fakeTunnel) Connect(ctx context.Context) error {
	t.mu.Lock()
	t.connects++
	n := t.connects
	err := t.connectErr
	blockAt, release := t.blockConnectAt, t.connectRelease
	t.mu.Unlock()
	t.log.add("tunnel.connect")
	if n == blockAt && release != nil {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-release:
		}
	}
	return err
}

func (t *fakeTunnel) Healthy(context.Context) error {
	t.mu.Lock()
	t.healthChecks++
	n := t.healthChecks
	err := t.healthErrors[n]
	t.mu.Unlock()
	t.log.add("tunnel.healthy")
	return err
}

func (t *fakeTunnel) Disconnect(context.Context) error {
	t.mu.Lock()
	t.disconnects++
	t.mu.Unlock()
	t.log.add("tunnel.disconnect")
	return nil
}

func (t *fakeTunnel) counts() (connects, disconnects int) {
	t.mu.Lock()
	defer t.mu.Unlock()
	return t.connects, t.disconnects
}

func testConfig() Config {
	return Config{
		HealthCheckInterval: 5 * time.Millisecond,
		ReconnectDelay:      5 * time.Millisecond,
		DisconnectTimeout:   100 * time.Millisecond,
	}
}

func waitFor(t *testing.T, timeout time.Duration, condition func() bool, message string) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		if condition() {
			return
		}
		time.Sleep(time.Millisecond)
	}
	t.Fatalf("timeout waiting for %s", message)
}

func indexOf(items []string, wanted string) int {
	for i, item := range items {
		if item == wanted {
			return i
		}
	}
	return -1
}

func TestControllerEnablesFirewallBeforeConnectingAndOpeningGate(t *testing.T) {
	log := &callLog{}
	firewall := &fakeFirewall{log: log}
	tunnel := &fakeTunnel{log: log, healthErrors: map[int]error{}}
	c, err := NewController(testConfig(), tunnel, firewall)
	if err != nil {
		t.Fatal(err)
	}

	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- c.Run(ctx) }()
	readyCtx, readyCancel := context.WithTimeout(context.Background(), time.Second)
	defer readyCancel()
	if err := c.Gate().Wait(readyCtx); err != nil {
		t.Fatalf("gate did not open: %v", err)
	}

	calls := log.snapshot()
	enableAt, connectAt := indexOf(calls, "firewall.enable"), indexOf(calls, "tunnel.connect")
	if enableAt < 0 || connectAt < 0 || enableAt >= connectAt {
		t.Fatalf("kill switch must precede connection, calls=%v", calls)
	}
	status := c.Snapshot()
	if status.State != StateHealthy || !status.GateOpen || !status.KillSwitchOn {
		t.Fatalf("unexpected healthy status: %+v", status)
	}

	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("Run error=%v", err)
	}
	if c.Gate().Open() {
		t.Fatal("gate remained open after cancellation")
	}
	if !c.Snapshot().KillSwitchOn {
		t.Fatal("kill switch was not retained at shutdown")
	}
}

func TestControllerStartupFirewallFailureRemainsClosed(t *testing.T) {
	log := &callLog{}
	firewall := &fakeFirewall{log: log, enableErr: errors.New("permission denied")}
	tunnel := &fakeTunnel{log: log, healthErrors: map[int]error{}}
	c, err := NewController(testConfig(), tunnel, firewall)
	if err != nil {
		t.Fatal(err)
	}

	err = c.Run(context.Background())
	if err == nil {
		t.Fatal("expected firewall startup error")
	}
	if c.Gate().Open() {
		t.Fatal("gate opened despite firewall failure")
	}
	if connects, _ := tunnel.counts(); connects != 0 {
		t.Fatalf("connects=%d, want 0", connects)
	}
	if c.Snapshot().State != StateFailed {
		t.Fatalf("state=%s", c.Snapshot().State)
	}
}

func TestControllerRefusesInactiveFirewall(t *testing.T) {
	log := &callLog{}
	tunnel := &fakeTunnel{log: log, healthErrors: map[int]error{}}
	c, _ := NewController(testConfig(), tunnel, &alwaysInactiveFirewall{log: log})

	err := c.Run(context.Background())
	if !errors.Is(err, ErrFirewallNotActive) {
		t.Fatalf("error=%v", err)
	}
	if c.Gate().Open() {
		t.Fatal("gate opened with inactive firewall")
	}
	if connects, _ := tunnel.counts(); connects != 0 {
		t.Fatalf("connects=%d, want 0", connects)
	}
}

type alwaysInactiveFirewall struct{ log *callLog }

func (f *alwaysInactiveFirewall) EnableKillSwitch(context.Context) error {
	f.log.add("firewall.enable")
	return nil
}
func (f *alwaysInactiveFirewall) KillSwitchActive(context.Context) (bool, error) {
	f.log.add("firewall.active")
	return false, nil
}

func TestControllerClosesGateOnDropThenReconnects(t *testing.T) {
	log := &callLog{}
	release := make(chan struct{})
	firewall := &fakeFirewall{log: log}
	tunnel := &fakeTunnel{
		log:            log,
		healthErrors:   map[int]error{2: errors.New("tunnel dropped")},
		blockConnectAt: 2,
		connectRelease: release,
	}
	c, _ := NewController(testConfig(), tunnel, firewall)
	events, unsubscribe := c.Subscribe(64)
	defer unsubscribe()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- c.Run(ctx) }()

	waitFor(t, time.Second, func() bool { connects, _ := tunnel.counts(); return connects >= 2 }, "second connection attempt")
	if c.Gate().Open() {
		t.Fatal("gate was open while reconnecting")
	}
	if c.Snapshot().State != StateReconnecting {
		t.Fatalf("state=%s", c.Snapshot().State)
	}

	foundClosed := false
	drain := true
	for drain {
		select {
		case event := <-events:
			if event.Type == EventGateClosed {
				foundClosed = true
			}
		default:
			drain = false
		}
	}
	if !foundClosed {
		t.Fatal("no gate-closed event observed")
	}

	close(release)
	waitFor(t, time.Second, c.Gate().Open, "gate to reopen")
	if c.Snapshot().State != StateHealthy {
		t.Fatalf("state=%s", c.Snapshot().State)
	}
	cancel()
	<-done
	connects, disconnects := tunnel.counts()
	if connects < 2 || disconnects < 2 {
		t.Fatalf("connects=%d disconnects=%d", connects, disconnects)
	}
}

func TestControllerCancellationDuringConnectionIsFailClosed(t *testing.T) {
	log := &callLog{}
	release := make(chan struct{})
	firewall := &fakeFirewall{log: log}
	tunnel := &fakeTunnel{log: log, healthErrors: map[int]error{}, blockConnectAt: 1, connectRelease: release}
	c, _ := NewController(testConfig(), tunnel, firewall)
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { done <- c.Run(ctx) }()
	waitFor(t, time.Second, func() bool { connects, _ := tunnel.counts(); return connects == 1 }, "blocked connection")
	if c.Gate().Open() {
		t.Fatal("gate opened during connection")
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("Run error=%v", err)
	}
	if c.Gate().Open() {
		t.Fatal("gate opened after cancellation")
	}
	_, disconnects := tunnel.counts()
	if disconnects != 1 {
		t.Fatalf("disconnects=%d, want 1", disconnects)
	}
}

func TestGateWaitBlocksAndHonorsCancellation(t *testing.T) {
	g := newGate()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Millisecond)
	defer cancel()
	if err := g.Wait(ctx); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("Wait error=%v", err)
	}

	waitDone := make(chan error, 1)
	go func() { waitDone <- g.Wait(context.Background()) }()
	g.set(true, "healthy")
	if err := <-waitDone; err != nil {
		t.Fatal(err)
	}
	first := g.Snapshot()
	g.set(false, "dropped")
	second := g.Snapshot()
	if second.Open || second.Generation != first.Generation+1 {
		t.Fatalf("snapshot=%+v", second)
	}
}
