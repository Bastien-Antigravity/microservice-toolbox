// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Defines WireTap JSON wire contracts, lock-free atomic edge/channel accumulator
// structs, and ENC(...) secret-redacting payload summary sanitization.
//
// DATA FLOW:
// 1. Input: Raw payload summaries and telemetry metrics recorded on hot paths.
// 2. Logic: Redacts ENC(...) blocks, truncates summaries to 256 bytes, and holds atomic counters.
// 3. Output: Serializable EdgeReport, ChannelMetric, IngestPayload, and IngestResponse structs.
//
// KEY PARAMETERS:
// - MaxPayloadSummaryBytes: Maximum byte length persisted per channel summary (256B).
// -----------------------------------------------------------------------------

package wiretap

import (
	"strings"
	"sync"
	"sync/atomic"
)

// -----------------------------------------------------------------------------

// ChannelMetric represents a single segregated information stream on an edge
// (e.g., a specific gRPC method, NATS subject, MCP tool, or safe-socket frame type).
type ChannelMetric struct {
	Channel     string  `json:"channel"`
	Category    string  `json:"category"`  // e.g. "rpc", "pubsub", "frame", "heartbeat", "sse", "external"
	Direction   string  `json:"direction"` // "outbound", "inbound", "bidirectional"
	Frames      uint64  `json:"frames"`
	Bytes       uint64  `json:"bytes"`
	Errors      uint64  `json:"errors"`
	AvgLatMs    float64 `json:"avg_latency_ms"`
	LastSeenIso string  `json:"last_seen"`
	LastPayload string  `json:"last_payload,omitempty"`
}

// EdgeReport represents a real-time observed connection between two ecosystem nodes
// along with all segregated information channels exchanged over that connection.
type EdgeReport struct {
	Source      string          `json:"source"`
	Target      string          `json:"target"`
	Protocol    string          `json:"protocol"` // "SAFESOCKET", "GRPC", "NATS", "HTTP", "SSE"
	Framing     string          `json:"framing"`
	ActiveConns int64           `json:"active_conns"`
	TotalFrames uint64          `json:"total_frames"`
	TotalBytes  uint64          `json:"total_bytes"`
	TotalErrors uint64          `json:"total_errors"`
	LastSeenIso string          `json:"last_seen"`
	IsExternal  bool            `json:"is_external"`
	Channels    []ChannelMetric `json:"channels"`
}

// IngestPayload is the wire format posted by microservices to web-interface.
type IngestPayload struct {
	Reporter  string       `json:"reporter"`
	Timestamp string       `json:"timestamp"`
	Enabled   bool         `json:"enabled"`
	Edges     []EdgeReport `json:"edges"`
}

// IngestResponse is returned by web-interface to synchronize the global toggle state.
type IngestResponse struct {
	Status  string `json:"status"`
	Enabled bool   `json:"enabled"`
}

// -----------------------------------------------------------------------------

type atomicChannelEntry struct {
	channel     string
	category    string
	direction   string
	frames      atomic.Uint64
	bytes       atomic.Uint64
	errors      atomic.Uint64
	totalLatUs  atomic.Uint64
	latSamples  atomic.Uint64
	lastSeenMs  atomic.Int64
	lastPayload atomic.Pointer[string]
}

type atomicEdgeEntry struct {
	source      string
	target      string
	protocol    string
	framing     atomic.Pointer[string]
	activeConns atomic.Int64
	totalFrames atomic.Uint64
	totalBytes  atomic.Uint64
	totalErrors atomic.Uint64
	lastSeenMs  atomic.Int64
	isExternal  atomic.Bool
	channels    sync.Map // string(channel) -> *atomicChannelEntry
}

// -----------------------------------------------------------------------------

const (
	// MaxPayloadSummaryBytes is the maximum byte length stored for a WireTap channel payload summary.
	MaxPayloadSummaryBytes = 256
	redactedENCToken       = "ENC([REDACTED])"
)

// SanitizePayloadSummary redacts any ENC(...) secret tokens and caps the summary length
// to at most MaxPayloadSummaryBytes (256) bytes (appending "..." if truncated).
func SanitizePayloadSummary(raw string) string {
	if raw == "" {
		return ""
	}
	s := raw
	if strings.Contains(s, "ENC(") {
		var b strings.Builder
		b.Grow(len(s))
		rem := s
		for {
			idx := strings.Index(rem, "ENC(")
			if idx == -1 {
				b.WriteString(rem)
				break
			}
			b.WriteString(rem[:idx])
			afterPrefix := rem[idx+4:]
			closeIdx := strings.IndexByte(afterPrefix, ')')
			if closeIdx == -1 {
				b.WriteString(redactedENCToken)
				break
			}
			b.WriteString(redactedENCToken)
			rem = afterPrefix[closeIdx+1:]
		}
		s = b.String()
	}
	if len(s) > MaxPayloadSummaryBytes {
		return s[:MaxPayloadSummaryBytes-3] + "..."
	}
	return s
}
