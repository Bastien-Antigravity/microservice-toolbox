// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Reproducible micro-benchmark measuring ManagedConnection.Write() steady-state
// lock-free atomic fast-path overhead when WireTap is disabled.
//
// DATA FLOW:
// go test -bench=. -benchmem ./go/pkg/conn_manager -> ns/op, B/op, allocs/op metrics
//
// KEY PARAMETERS:
// - b: Standard Go testing.B benchmark harness.
// -----------------------------------------------------------------------------

package conn_manager

import (
	"io"
	"testing"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"
)

// -----------------------------------------------------------------------------

type benchDiscardConn struct{}

func (benchDiscardConn) Write(p []byte) (int, error) { return len(p), nil }
func (benchDiscardConn) Close() error                { return nil }

// -----------------------------------------------------------------------------

func BenchmarkManagedConnectionWrite_AtomicFastPath(b *testing.B) {
	wiretap.SetEnabled(false)
	nm := NewPerformanceStrategy(nil)
	nm.Dialer = func(_ *Endpoint) (io.WriteCloser, error) {
		return benchDiscardConn{}, nil
	}

	ep := NewEndpoint("127.0.0.1", "9090", "", "auto")
	mc, err := nm.ConnectWithRetryEndpoint(ep)
	if err != nil {
		b.Fatalf("initial connect failed: %v", err)
	}
	defer func() { _ = mc.Close() }()

	payload := []byte("benchmark-safesocket-frame-payload-64bytes-0123456789abcdefghijk")
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if _, wErr := mc.Write(payload); wErr != nil {
			b.Fatalf("write failed: %v", wErr)
		}
	}
}
