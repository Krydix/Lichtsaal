package vpn

import (
	"context"
	"sync"
	"time"
)

type gate struct {
	mu       sync.RWMutex
	open     bool
	wake     chan struct{}
	snapshot GateSnapshot
}

func newGate() *gate {
	return &gate{
		wake:     make(chan struct{}),
		snapshot: GateSnapshot{ChangedAt: time.Now().UTC(), Reason: "vpn has not been started"},
	}
}

func (g *gate) Wait(ctx context.Context) error {
	for {
		g.mu.RLock()
		open, wake := g.open, g.wake
		g.mu.RUnlock()
		if open {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-wake:
		}
	}
}

func (g *gate) Open() bool {
	g.mu.RLock()
	defer g.mu.RUnlock()
	return g.open
}

func (g *gate) Snapshot() GateSnapshot {
	g.mu.RLock()
	defer g.mu.RUnlock()
	return g.snapshot
}

// set changes the gate atomically and returns true only when openness changed.
func (g *gate) set(open bool, reason string) bool {
	g.mu.Lock()
	defer g.mu.Unlock()
	if g.open == open {
		if reason != "" {
			g.snapshot.Reason = reason
		}
		return false
	}
	g.open = open
	g.snapshot.Open = open
	g.snapshot.Generation++
	g.snapshot.ChangedAt = time.Now().UTC()
	g.snapshot.Reason = reason
	close(g.wake)
	g.wake = make(chan struct{})
	return true
}
