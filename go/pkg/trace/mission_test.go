package trace

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

type noopTraceLogger struct{}

func (*noopTraceLogger) Debug(string, ...any)    {}
func (*noopTraceLogger) Info(string, ...any)     {}
func (*noopTraceLogger) Warning(string, ...any)  {}
func (*noopTraceLogger) Error(string, ...any)    {}
func (*noopTraceLogger) Critical(string, ...any) {}
func (*noopTraceLogger) Logon(string, ...any)    {}
func (*noopTraceLogger) Logout(string, ...any)   {}
func (*noopTraceLogger) Trade(string, ...any)    {}
func (*noopTraceLogger) Schedule(string, ...any) {}
func (*noopTraceLogger) Report(string, ...any)   {}
func (*noopTraceLogger) Stream(string, ...any)   {}

func TestMissionIDMiddlewareAndPropagation(t *testing.T) {
	log := &noopTraceLogger{}
	var observedCtxID string

	handler := HTTPMiddleware(log, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		observedCtxID = FromContext(r.Context())
		w.WriteHeader(http.StatusOK)
	}))

	req := httptest.NewRequest(http.MethodGet, "/api/v1/status", nil)
	req.Header.Set(HeaderMissionID, "mission-alpha-001")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)

	if observedCtxID != "mission-alpha-001" {
		t.Fatalf("expected context mission_id 'mission-alpha-001', got %q", observedCtxID)
	}
	if got := rec.Header().Get(HeaderMissionID); got != "mission-alpha-001" {
		t.Fatalf("expected response header 'mission-alpha-001', got %q", got)
	}

	ctx := WithMissionID(context.Background(), "mission-beta-002")
	outReq := httptest.NewRequest(http.MethodPost, "/api/v1/exec", nil)
	InjectHTTPHeader(ctx, outReq)
	if got := outReq.Header.Get(HeaderMissionID); got != "mission-beta-002" {
		t.Fatalf("expected outbound HTTP header 'mission-beta-002', got %q", got)
	}

	natsHeaders := make(map[string]string)
	InjectMapHeaders(ctx, natsHeaders)
	if got := ExtractMapHeaders(natsHeaders); got != "mission-beta-002" {
		t.Fatalf("expected extracted map header 'mission-beta-002', got %q", got)
	}
}

func TestMissionIDSanitizeRejectsMalformedInput(t *testing.T) {
	if got := Sanitize("bad\r\nheader-injection"); got != "" {
		t.Fatalf("expected control chars rejected, got %q", got)
	}
	if got := Sanitize("has space"); got != "" {
		t.Fatalf("expected whitespace rejected, got %q", got)
	}
}
