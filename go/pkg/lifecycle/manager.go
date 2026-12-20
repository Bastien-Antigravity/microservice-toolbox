// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Manages application lifecycle, OS signal traps (SIGINT, SIGTERM), and orderly
// LIFO execution of registered graceful shutdown hooks.
//
// DATA FLOW:
// OS Signals / Context Cancel -> Manager.Wait() -> LIFO Cleanup Execution -> Process Exit
//
// KEY PARAMETERS:
// - cleanups: Slice of registered cleanupHook instances (executed LIFO).
// - Logger: Universal Logger instance for audit logging.
// - HookTimeout: Maximum duration allowed per cleanup hook before advancing.
// -----------------------------------------------------------------------------

package lifecycle

import (
	"context"
	"os"
	"os/signal"
	"sync"
	"syscall"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
)

// DefaultHookTimeout is the default maximum duration allowed for a single cleanup hook.
const DefaultHookTimeout = 10 * time.Second

// ShutdownFunc is a function called during graceful shutdown.
type ShutdownFunc func() error

// ContextShutdownFunc is a cancellation-aware cleanup function that receives a
// context bounded by Manager.HookTimeout during graceful shutdown.
type ContextShutdownFunc func(ctx context.Context) error

type cleanupHook struct {
	name string
	fn   ContextShutdownFunc
}

// -----------------------------------------------------------------------------
// Manager handles application lifecycle and graceful shutdown.
type Manager struct {
	mu           sync.Mutex
	cleanups     []cleanupHook
	shuttingDown bool
	Logger       logger.Logger
	HookTimeout  time.Duration
}

// NewManager creates a new lifecycle manager with default logging.
func NewManager() *Manager {
	return NewManagerWithLogger(nil)
}

// NewManagerWithLogger creates a new lifecycle manager with an explicit logger.
func NewManagerWithLogger(l logger.Logger) *Manager {
	return &Manager{
		cleanups:    make([]cleanupHook, 0),
		Logger:      logger.EnsureSafeLogger(l),
		HookTimeout: DefaultHookTimeout,
	}
}

// -----------------------------------------------------------------------------
// Register adds a named cleanup function to the shutdown sequence safely under mutex.
// Hooks registered after shutdown has started are rejected with a WARNING log.
func (m *Manager) Register(name string, fn ShutdownFunc) {
	_ = m.TryRegisterContext(name, func(_ context.Context) error {
		return fn()
	})
}

// RegisterContext adds a named cancellation-aware cleanup function to the shutdown sequence.
// Hooks registered after shutdown has started are rejected with a WARNING log.
func (m *Manager) RegisterContext(name string, fn ContextShutdownFunc) {
	_ = m.TryRegisterContext(name, fn)
}

// TryRegisterContext registers a cancellation-aware cleanup hook and returns false if
// shutdown has already started.
func (m *Manager) TryRegisterContext(name string, fn ContextShutdownFunc) bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.shuttingDown {
		logger.EnsureSafeLogger(m.Logger).Warning("Lifecycle: Rejecting cleanup hook [%s] registered after shutdown started", name)
		return false
	}
	m.cleanups = append(m.cleanups, cleanupHook{name: name, fn: fn})
	return true
}

// ExecuteCleanups runs all registered cleanup hooks in LIFO order and drains the hook list.
// Subsequent calls after shutdown has started are idempotent no-ops.
func (m *Manager) ExecuteCleanups() {
	m.ExecuteCleanupsWithContext(context.Background())
}

// ExecuteCleanupsWithContext runs all registered cleanup hooks in LIFO order with per-hook
// timeout contexts derived from parentCtx. Idempotent after first invocation.
func (m *Manager) ExecuteCleanupsWithContext(parentCtx context.Context) {
	m.mu.Lock()
	if m.shuttingDown {
		m.mu.Unlock()
		return
	}
	m.shuttingDown = true
	hooks := m.cleanups
	m.cleanups = nil
	timeout := m.HookTimeout
	m.mu.Unlock()

	if parentCtx == nil {
		parentCtx = context.Background()
	}
	log := logger.EnsureSafeLogger(m.Logger)

	for i := len(hooks) - 1; i >= 0; i-- {
		hook := hooks[i]
		log.Info("Lifecycle: Executing cleanup hook [%s]...", hook.name)
		if timeout > 0 {
			hookCtx, cancel := context.WithTimeout(parentCtx, timeout)
			done := make(chan error, 1)
			go func(fn ContextShutdownFunc, ctx context.Context) {
				done <- fn(ctx)
			}(hook.fn, hookCtx)

			select {
			case err := <-done:
				cancel()
				if err != nil {
					log.Error("Lifecycle: Cleanup hook [%s] failed: %v", hook.name, err)
				}
			case <-hookCtx.Done():
				cancel()
				log.Error("Lifecycle: Cleanup hook [%s] timed out after %v; advancing to remaining hooks", hook.name, timeout)
			}
		} else {
			if err := hook.fn(parentCtx); err != nil {
				log.Error("Lifecycle: Cleanup hook [%s] failed: %v", hook.name, err)
			}
		}
	}
	log.Info("Lifecycle: Clean shutdown completed.")
}

// Wait blocks until a SIGINT or SIGTERM is received or context is cancelled,
// then executes all registered cleanups in reverse registration order (LIFO).
func (m *Manager) Wait(ctx context.Context) {
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGINT, syscall.SIGTERM)
	defer signal.Stop(stop)

	select {
	case sig := <-stop:
		m.Logger.Info("Lifecycle: Received signal %v. Initiating graceful shutdown...", sig)
	case <-ctx.Done():
		m.Logger.Info("Lifecycle: Context canceled. Initiating graceful shutdown...")
	}

	m.ExecuteCleanups()
}
