// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Reproducible micro-benchmarks measuring WireTap hot-path overhead across
// disabled-mode zero-alloc fast-path, enabled atomic edge/channel recording,
// zero-regex ASCII payload summary sanitization, secret redaction, and disabled
// gRPC interceptor passthrough.
//
// DATA FLOW:
// go test -bench=. -benchmem ./go/pkg/wiretap -> ns/op, B/op, allocs/op metrics
//
// KEY PARAMETERS:
// - b: Standard Go testing.B benchmark harness.
// -----------------------------------------------------------------------------

package wiretap

import (
	"context"
	"testing"

	"google.golang.org/grpc"
)

// -----------------------------------------------------------------------------

func BenchmarkWireTapRecordEvent_Disabled(b *testing.B) {
	Reset()
	SetEnabled(false)
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		RecordEvent("notif_server", "log_server", "SAFESOCKET", "SafeSocket/TCP (auto)", "safesocket:frame", "frame", "outbound", "outbound", 128, 0.25, false, false)
	}
}

// -----------------------------------------------------------------------------

func BenchmarkWireTapRecordEvent_EnabledFastPath(b *testing.B) {
	Reset()
	SetEnabled(true)
	defer func() {
		SetEnabled(false)
		Reset()
	}()
	// Warm up edge/channel creation so benchmark measures steady-state hot path
	RecordEvent("notif_server", "log_server", "SAFESOCKET", "SafeSocket/TCP (auto)", "safesocket:frame", "frame", "outbound", "outbound", 128, 0.25, false, false)

	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		RecordEvent("notif_server", "log_server", "SAFESOCKET", "SafeSocket/TCP (auto)", "safesocket:frame", "frame", "outbound", "outbound", 128, 0.25, false, false)
	}
}

// -----------------------------------------------------------------------------

func BenchmarkSanitizePayloadSummary_FastPathClean(b *testing.B) {
	const sample = "market:tick BTC/USDT price=68420.50 qty=0.45"
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		_ = SanitizePayloadSummary(sample)
	}
}

// -----------------------------------------------------------------------------

func BenchmarkSanitizePayloadSummary_SecretRedaction(b *testing.B) {
	const sample = "Authorization: Bearer tok_live_987654321 password=hunter2 api_key=ENC(abc123xyz)"
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		_ = SanitizePayloadSummary(sample)
	}
}

// -----------------------------------------------------------------------------

func BenchmarkUnaryClientInterceptor_Disabled(b *testing.B) {
	Reset()
	SetEnabled(false)
	interceptor := UnaryClientInterceptor("tele_remote")
	invoker := func(_ context.Context, _ string, _ any, _ any, _ *grpc.ClientConn, _ ...grpc.CallOption) error {
		return nil
	}
	ctx := context.Background()

	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		_ = interceptor(ctx, "/teleremote.TeleRemoteService/Connect", nil, nil, nil, invoker)
	}
}
