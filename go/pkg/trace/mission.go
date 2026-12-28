// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Cross-service and cross-brain mission trace correlation (X-Bastien-Mission-ID).
// Extracts, sanitizes, and propagates mission_id across HTTP requests, NATS
// headers, and Go context.Context without mutating global logger metadata.
// Failure Policy: Invalid or oversized headers sanitize to empty strings.
//
// DATA FLOW:
// Inbound HTTP / NATS Header / Env -> Context -> Outbound HTTP / NATS Headers
//
// KEY PARAMETERS:
// - HeaderMissionID: Canonical wire header ("X-Bastien-Mission-ID").
// - MetadataKey: Canonical structured correlation key ("mission_id").
// - EnvMissionID: Process environment seed ("X_BASTIEN_MISSION_ID").
// -----------------------------------------------------------------------------

package trace

import (
	"context"
	"net/http"
	"os"
	"strings"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
)

// -----------------------------------------------------------------------------

const (
	// HeaderMissionID is the canonical HTTP/NATS/gRPC header carrying mission correlation IDs.
	HeaderMissionID = "X-Bastien-Mission-ID"
	// MetadataKey is the structured logger metadata key persisted to log-server and TimescaleDB.
	MetadataKey = "mission_id"
	// EnvMissionID is the optional cold-start environment seed injected by 08-Squad-Agent.
	EnvMissionID    = "X_BASTIEN_MISSION_ID"
	maxMissionIDLen = 128
)

type missionCtxKey struct{}

// -----------------------------------------------------------------------------

// Sanitize validates and trims a raw mission identifier, rejecting control characters or oversized values.
func Sanitize(raw string) string {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" || len(trimmed) > maxMissionIDLen {
		return ""
	}
	for i := 0; i < len(trimmed); i++ {
		ch := trimmed[i]
		if ch < 0x21 || ch > 0x7E {
			return ""
		}
	}
	return trimmed
}

// -----------------------------------------------------------------------------

// WithMissionID returns a derived context carrying the sanitized mission ID.
func WithMissionID(ctx context.Context, missionID string) context.Context {
	if ctx == nil {
		ctx = context.Background()
	}
	clean := Sanitize(missionID)
	if clean == "" {
		return ctx
	}
	return context.WithValue(ctx, missionCtxKey{}, clean)
}

// -----------------------------------------------------------------------------

// FromContext extracts the active mission ID from ctx, falling back to X_BASTIEN_MISSION_ID if set.
func FromContext(ctx context.Context) string {
	if ctx != nil {
		if val, ok := ctx.Value(missionCtxKey{}).(string); ok && val != "" {
			return val
		}
	}
	return Sanitize(os.Getenv(EnvMissionID))
}

// -----------------------------------------------------------------------------

// BindLogger validates missionID without mutating global logger metadata.
func BindLogger(_ logger.Logger, missionID string) {
	_ = Sanitize(missionID)
}

// -----------------------------------------------------------------------------

// BindFromEnv reads and validates X_BASTIEN_MISSION_ID at cold bootstrap without mutating global logger state.
func BindFromEnv(_ logger.Logger) string {
	return Sanitize(os.Getenv(EnvMissionID))
}

// -----------------------------------------------------------------------------

// HTTPMiddleware extracts X-Bastien-Mission-ID from inbound HTTP requests, attaches it to
// request context.Context, and echoes X-Bastien-Mission-ID on the HTTP response.
func HTTPMiddleware(_ logger.Logger, next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		missionID := Sanitize(r.Header.Get(HeaderMissionID))
		if missionID == "" {
			missionID = Sanitize(os.Getenv(EnvMissionID))
		}
		if missionID != "" {
			w.Header().Set(HeaderMissionID, missionID)
			r = r.WithContext(WithMissionID(r.Context(), missionID))
		}
		next.ServeHTTP(w, r)
	})
}

// -----------------------------------------------------------------------------

// InjectHTTPHeader propagates the active mission ID from ctx onto an outbound http.Request.
func InjectHTTPHeader(ctx context.Context, req *http.Request) {
	if req == nil {
		return
	}
	if missionID := FromContext(ctx); missionID != "" {
		req.Header.Set(HeaderMissionID, missionID)
	}
}

// -----------------------------------------------------------------------------

// InjectMapHeaders writes X-Bastien-Mission-ID into a generic string header map (e.g. NATS/gRPC metadata).
func InjectMapHeaders(ctx context.Context, headers map[string]string) {
	if headers == nil {
		return
	}
	if missionID := FromContext(ctx); missionID != "" {
		headers[HeaderMissionID] = missionID
	}
}

// -----------------------------------------------------------------------------

// ExtractMapHeaders reads X-Bastien-Mission-ID (case-insensitively) from a generic header map.
func ExtractMapHeaders(headers map[string]string) string {
	if len(headers) == 0 {
		return ""
	}
	if v, ok := headers[HeaderMissionID]; ok {
		return Sanitize(v)
	}
	for k, v := range headers {
		if strings.EqualFold(k, HeaderMissionID) {
			return Sanitize(v)
		}
	}
	return ""
}
