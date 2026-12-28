// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Unit tests for the pure 11-level non-owning Logger interface and EnsureSafeLogger
// zero-allocation NoOpLogger singleton.
//
// DATA FLOW:
// Logger injection -> EnsureSafeLogger() -> Interface & Singleton Assertions
//
// KEY PARAMETERS:
// - None (pure interface & singleton verification).
// -----------------------------------------------------------------------------

package logger_test

import (
	"testing"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
)

// -----------------------------------------------------------------------------

type recordingLogger struct {
	calls int
}

func (r *recordingLogger) Debug(string, ...any)    { r.calls++ }
func (r *recordingLogger) Info(string, ...any)     { r.calls++ }
func (r *recordingLogger) Warning(string, ...any)  { r.calls++ }
func (r *recordingLogger) Error(string, ...any)    { r.calls++ }
func (r *recordingLogger) Critical(string, ...any) { r.calls++ }
func (r *recordingLogger) Logon(string, ...any)    { r.calls++ }
func (r *recordingLogger) Logout(string, ...any)   { r.calls++ }
func (r *recordingLogger) Trade(string, ...any)    { r.calls++ }
func (r *recordingLogger) Schedule(string, ...any) { r.calls++ }
func (r *recordingLogger) Report(string, ...any)   { r.calls++ }
func (r *recordingLogger) Stream(string, ...any)   { r.calls++ }

// -----------------------------------------------------------------------------

func TestEnsureSafeLogger_NoOpSingletonAll11Levels(t *testing.T) {
	l1 := logger.EnsureSafeLogger(nil)
	l2 := logger.EnsureSafeLogger(nil)
	if l1 == nil {
		t.Fatal("expected non-nil logger from EnsureSafeLogger(nil)")
	}
	if l1 != l2 {
		t.Fatal("expected EnsureSafeLogger(nil) to return shared NoOpLogger singleton")
	}

	// All 11 canonical severity methods must be callable without panic
	l1.Debug("test debug")
	l1.Info("test info")
	l1.Warning("test warning")
	l1.Error("test error")
	l1.Critical("test critical")
	l1.Logon("test logon")
	l1.Logout("test logout")
	l1.Trade("test trade")
	l1.Schedule("test schedule")
	l1.Report("test report")
	l1.Stream("test stream")

	allocs := testing.AllocsPerRun(100, func() {
		_ = logger.EnsureSafeLogger(nil)
	})
	if allocs != 0 {
		t.Fatalf("expected 0 allocs/op from EnsureSafeLogger(nil), got %v", allocs)
	}
}

// -----------------------------------------------------------------------------

func TestEnsureSafeLogger_Passthrough(t *testing.T) {
	custom := &recordingLogger{}
	l := logger.EnsureSafeLogger(custom)
	if l != custom {
		t.Fatalf("expected logger passthrough, got %v", l)
	}
	l.Info("hello")
	if custom.calls != 1 {
		t.Fatalf("expected 1 call forwarded to custom logger, got %d", custom.calls)
	}
}

// -----------------------------------------------------------------------------

func TestLoggerInterface_PureNonOwningContract(t *testing.T) {
	noop := logger.EnsureSafeLogger(nil)
	if _, hasClose := any(noop).(interface{ Close() error }); hasClose {
		t.Fatal("non-owning logger singleton must not expose Close() error")
	}
	if _, hasMeta := any(noop).(interface{ AddMetadata(string, string) }); hasMeta {
		t.Fatal("non-owning logger singleton must not expose AddMetadata(string, string)")
	}
}

// -----------------------------------------------------------------------------

func TestLoggerInterface_StructuralDuckTypingAll11Levels(t *testing.T) {
	custom := &recordingLogger{}
	l := logger.EnsureSafeLogger(custom)
	l.Debug("d %d", 1)
	l.Stream("s %d", 2)
	l.Info("i %d", 3)
	l.Logon("li %d", 4)
	l.Logout("lo %d", 5)
	l.Trade("t %d", 6)
	l.Schedule("sc %d", 7)
	l.Report("r %d", 8)
	l.Warning("w %d", 9)
	l.Error("e %d", 10)
	l.Critical("c %d", 11)
	if custom.calls != 11 {
		t.Fatalf("expected 11 canonical level calls forwarded, got %d", custom.calls)
	}
}
