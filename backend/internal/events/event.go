package events

import (
	"encoding/json"
	"time"
)

// Event is the durable envelope shared by HTTP, automation, and future MCP adapters.
type Event struct {
	Sequence      int64           `json:"sequence"`
	ID            string          `json:"id"`
	Type          string          `json:"type"`
	AggregateID   string          `json:"aggregateId"`
	CorrelationID string          `json:"correlationId,omitempty"`
	ActorID       string          `json:"actorId,omitempty"`
	OccurredAt    time.Time       `json:"occurredAt"`
	Payload       json.RawMessage `json:"payload"`
}
