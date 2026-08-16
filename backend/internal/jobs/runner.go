package jobs

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"log/slog"
	"time"

	"github.com/christiantrieb/kodiyt-remote/backend/internal/app"
	"github.com/christiantrieb/kodiyt-remote/backend/internal/events"
)

type Handler func(context.Context, app.Job) Result

type Result struct {
	Err        error
	WaitReason string
	WaitFor    time.Duration
}

func Wait(reason string, delay time.Duration) Result {
	return Result{WaitReason: reason, WaitFor: delay}
}

func Fail(err error) Result { return Result{Err: err} }

type Runner struct {
	store    app.Store
	bus      *events.Bus
	workerID string
	handlers map[string]Handler
	now      func() time.Time
	poll     time.Duration
	lease    time.Duration
}

func New(store app.Store, bus *events.Bus, handlers map[string]Handler) *Runner {
	return &Runner{
		store: store, bus: bus, workerID: "worker:" + randomID(), handlers: handlers,
		now: time.Now, poll: time.Second, lease: 30 * time.Second,
	}
}

func (runner *Runner) Run(ctx context.Context) {
	ticker := time.NewTicker(runner.poll)
	defer ticker.Stop()
	for {
		runner.runOne(ctx)
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func (runner *Runner) runOne(ctx context.Context) {
	now := runner.now().UTC()
	job, err := runner.store.ClaimJob(ctx, runner.workerID, now, now.Add(runner.lease))
	if errors.Is(err, app.ErrNotFound) || errors.Is(err, context.Canceled) {
		return
	}
	if err != nil {
		slog.Error("claim background job", "error", err)
		return
	}
	handler, found := runner.handlers[job.Type]
	result := Result{}
	if !found {
		result.Err = errors.New("no handler is registered for job type " + job.Type)
	} else {
		result = handler(ctx, job)
	}
	runner.finish(ctx, job, result)
}

func (runner *Runner) finish(ctx context.Context, job app.Job, result Result) {
	now := runner.now().UTC()
	leaseOwner := job.LeaseOwner
	job.LeaseOwner = ""
	job.LeaseExpiresAt = nil
	job.UpdatedAt = now
	eventType := "job.succeeded"
	switch {
	case result.WaitReason != "":
		job.Status = app.JobStatusWaiting
		job.LastError = result.WaitReason
		if result.WaitFor < time.Second {
			result.WaitFor = time.Minute
		}
		job.AvailableAt = now.Add(result.WaitFor)
		eventType = "job.waiting"
	case result.Err != nil && job.Attempts < job.MaxAttempts:
		job.Status = app.JobStatusPending
		job.LastError = result.Err.Error()
		job.AvailableAt = now.Add(retryDelay(job.Attempts))
		eventType = "job.retry_scheduled"
	case result.Err != nil:
		job.Status = app.JobStatusFailed
		job.LastError = result.Err.Error()
		job.FinishedAt = &now
		eventType = "job.failed"
	default:
		job.Status = app.JobStatusSucceeded
		job.LastError = ""
		job.FinishedAt = &now
	}
	payload, err := json.Marshal(job)
	if err != nil {
		slog.Error("encode background job event", "job", job.ID, "error", err)
		return
	}
	event := events.Event{
		ID: randomID(), Type: eventType, AggregateID: job.AggregateID,
		ActorID: runner.workerID, OccurredAt: now, Payload: payload,
	}
	storedEvent, err := runner.store.UpdateJob(ctx, job, leaseOwner, event)
	if errors.Is(err, context.Canceled) {
		return
	}
	if err != nil {
		slog.Error("finish background job", "job", job.ID, "error", err)
		return
	}
	if runner.bus != nil {
		runner.bus.Publish(storedEvent)
	}
}

func retryDelay(attempt int) time.Duration {
	if attempt < 1 {
		attempt = 1
	}
	if attempt > 6 {
		attempt = 6
	}
	return time.Duration(1<<(attempt-1)) * 5 * time.Second
}

func randomID() string {
	var value [16]byte
	if _, err := rand.Read(value[:]); err != nil {
		panic(err)
	}
	return hex.EncodeToString(value[:])
}
