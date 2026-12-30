// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Defines WireTap JSON wire contracts, lock-free atomic edge/channel accumulator
// structs, cardinality limits, and secret-redacting payload summary sanitization.
//
// DATA FLOW:
// 1. Input: Raw payload summaries and telemetry metrics recorded on hot paths.
// 2. Logic: Redacts ENC(...), Bearer tokens, and credential key-value fragments,
//    truncates UTF-8 safely to 256 bytes, and holds atomic counters.
// 3. Output: Serializable EdgeReport, ChannelMetric, IngestPayload, and IngestResponse structs.
//
// KEY PARAMETERS:
// - MaxPayloadSummaryBytes: Maximum byte length persisted per channel summary (256B).
// - MaxEdges / MaxChannelsPerEdge: Hard telemetry cardinality caps preventing OOM.
// -----------------------------------------------------------------------------

package wiretap

import (
	"regexp"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"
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
// Reporter preserves logical service_id compatibility for legacy consumers, while
// ServiceID and InstanceID explicitly separate logical service identity from process identity.
type IngestPayload struct {
	Reporter   string       `json:"reporter"`
	ServiceID  string       `json:"service_id,omitempty"`
	InstanceID string       `json:"instance_id,omitempty"`
	Seq        uint64       `json:"seq,omitempty"`
	Timestamp  string       `json:"timestamp"`
	Enabled    bool         `json:"enabled"`
	Edges      []EdgeReport `json:"edges"`
}

// ReporterHealth exposes observable metrics for the background WireTap reporter.
type ReporterHealth struct {
	LastSuccessMs  int64  `json:"last_success_ms"`
	LastErrorMs    int64  `json:"last_error_ms"`
	DroppedReports uint64 `json:"dropped_reports"`
	LastLatencyMs  int64  `json:"last_latency_ms"`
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
	source       string
	target       string
	protocol     string
	framing      atomic.Pointer[string]
	activeConns  atomic.Int64
	totalFrames  atomic.Uint64
	totalBytes   atomic.Uint64
	totalErrors  atomic.Uint64
	lastSeenMs   atomic.Int64
	isExternal   atomic.Bool
	channelCount atomic.Int64
	channels     sync.Map // string(channel) -> *atomicChannelEntry
}

// -----------------------------------------------------------------------------

const (
	// MaxPayloadSummaryBytes is the maximum byte length stored for a WireTap channel payload summary.
	MaxPayloadSummaryBytes = 256
	// MaxEdges caps local tracked edges to prevent unbounded memory growth.
	MaxEdges = 512
	// MaxReporters caps unique remote reporting process instances retained in memory.
	MaxReporters = 256
	// MaxChannelsPerEdge caps distinct segregated channels per edge before routing to OverflowChannelName.
	MaxChannelsPerEdge = 128
	// OverflowChannelName aggregates metrics once an edge reaches MaxChannelsPerEdge.
	OverflowChannelName = "_overflow"
	// DefaultReporterTTL expires stale remote reporter snapshots when a service stops reporting.
	DefaultReporterTTL = 15 * time.Second
	// DefaultStartupWindow temporarily enables WireTap on non-hub services at boot to capture
	// initial peer discovery addresses before applying the configured wiretap_enabled setting.
	DefaultStartupWindow = 6 * time.Second

	redactedENCToken = "ENC([REDACTED])"
)

var (
	bearerSecretRE = regexp.MustCompile(`(?i)\bbearer\s+[A-Za-z0-9\-._~+/=]+`)
	kvSecretRE     = regexp.MustCompile(`(?i)\b(password|passwd|secret|api_key|apikey|token|authorization)(["']?\s*[:=]\s*["']?)([^\s,&;"'}]+)`)
)

func containsASCIIFold(haystack, needleLower string) bool {
	n := len(needleLower)
	if n == 0 || len(haystack) < n {
		return false
	}
	limit := len(haystack) - n
	for i := 0; i <= limit; i++ {
		match := true
		for j := 0; j < n; j++ {
			c := haystack[i+j]
			if c >= 'A' && c <= 'Z' {
				c += 'a' - 'A'
			}
			if c != needleLower[j] {
				match = false
				break
			}
		}
		if match {
			return true
		}
	}
	return false
}

func needsPayloadRedactionScan(s string) bool {
	if strings.Contains(s, "ENC(") {
		return true
	}
	if containsASCIIFold(s, "bearer") {
		return true
	}
	if strings.IndexByte(s, ':') < 0 && strings.IndexByte(s, '=') < 0 {
		return false
	}
	return containsASCIIFold(s, "password") ||
		containsASCIIFold(s, "passwd") ||
		containsASCIIFold(s, "secret") ||
		containsASCIIFold(s, "api_key") ||
		containsASCIIFold(s, "apikey") ||
		containsASCIIFold(s, "token") ||
		containsASCIIFold(s, "authorization")
}

// SanitizePayloadSummary redacts ENC(...), Bearer tokens, and sensitive credential
// key-value fragments, and truncates UTF-8 safely to at most MaxPayloadSummaryBytes (256) bytes.
// Fast-path skips regex engines entirely when no redaction trigger bytes are present.
func SanitizePayloadSummary(raw string) string {
	if raw == "" {
		return ""
	}
	if !needsPayloadRedactionScan(raw) {
		if len(raw) <= MaxPayloadSummaryBytes {
			return raw
		}
		cut := MaxPayloadSummaryBytes - 3
		for cut > 0 && !utf8.RuneStart(raw[cut]) {
			cut--
		}
		return raw[:cut] + "..."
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

	s = bearerSecretRE.ReplaceAllString(s, "Bearer [REDACTED]")
	s = kvSecretRE.ReplaceAllStringFunc(s, func(match string) string {
		sub := kvSecretRE.FindStringSubmatch(match)
		if len(sub) != 4 {
			return match
		}
		val := sub[3]
		if strings.HasPrefix(val, "ENC(") || strings.HasPrefix(val, "[REDACTED]") || strings.EqualFold(val, "Bearer") {
			return match
		}
		return sub[1] + sub[2] + "[REDACTED]"
	})

	if len(s) <= MaxPayloadSummaryBytes {
		return s
	}
	cut := MaxPayloadSummaryBytes - 3
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return s[:cut] + "..."
}
