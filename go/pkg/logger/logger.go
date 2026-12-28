// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Standardized 11-level non-owning logging abstraction for microservice-toolbox.
// Structurally identical to safe-socket.Logger, distributed-config.Logger,
// flexible-logger, and universal-logger with zero upper-tier imports or hidden
// environment overrides.
// Failure Policy: Pure no-op fallback singleton when nil logger is passed.
//
// DATA FLOW:
// Log Calls (Debug..Critical) -> Injected Logger (or defaultNoOpLogger)
//
// KEY PARAMETERS:
// - Logger: 11-level canonical Printf-style non-owning interface.
// - EnsureSafeLogger: Returns l or a package-level zero-alloc no-op singleton.
// -----------------------------------------------------------------------------

package logger

// -----------------------------------------------------------------------------

// Logger is the canonical 11-level non-owning logging interface shared across
// safe-socket, distributed-config, flexible-logger, universal-logger, and
// microservice-toolbox. Callers retain ownership of the logger lifecycle.
type Logger interface {
	Debug(format string, args ...any)
	Stream(format string, args ...any)
	Info(format string, args ...any)
	Logon(format string, args ...any)
	Logout(format string, args ...any)
	Trade(format string, args ...any)
	Schedule(format string, args ...any)
	Report(format string, args ...any)
	Warning(format string, args ...any)
	Error(format string, args ...any)
	Critical(format string, args ...any)
}

// -----------------------------------------------------------------------------

type noOpLogger struct{}

func (n *noOpLogger) Debug(string, ...any)    {}
func (n *noOpLogger) Stream(string, ...any)   {}
func (n *noOpLogger) Info(string, ...any)     {}
func (n *noOpLogger) Logon(string, ...any)    {}
func (n *noOpLogger) Logout(string, ...any)   {}
func (n *noOpLogger) Trade(string, ...any)    {}
func (n *noOpLogger) Schedule(string, ...any) {}
func (n *noOpLogger) Report(string, ...any)   {}
func (n *noOpLogger) Warning(string, ...any)  {}
func (n *noOpLogger) Error(string, ...any)    {}
func (n *noOpLogger) Critical(string, ...any) {}

var defaultNoOpLogger Logger = &noOpLogger{}

// -----------------------------------------------------------------------------

// EnsureSafeLogger returns a package-level zero-alloc no-op logger when l is nil,
// preventing nil-pointer dereferences in reusable library components and tests.
func EnsureSafeLogger(l Logger) Logger {
	if l == nil {
		return defaultNoOpLogger
	}
	return l
}
