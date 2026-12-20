// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Executes the shared polyglot behavioral contract specifications in specs/
// (ownership.yaml and test-vectors/*.json) against the Go microservice-toolbox SDK.
//
// DATA FLOW:
// specs/ownership.yaml + specs/test-vectors/*.json -> Go SDK calls -> Conformance assertions
//
// KEY PARAMETERS:
// - specsRoot: Relative path from go/pkg/bootstrap to repository specs/ directory.
// -----------------------------------------------------------------------------

package bootstrap_test

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/conn_manager"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/lifecycle"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"

	safesocket "github.com/Bastien-Antigravity/safe-socket"

	"gopkg.in/yaml.v3"
)

func specsDir(t *testing.T) string {
	t.Helper()
	p := filepath.Join("..", "..", "..", "specs")
	if _, err := os.Stat(p); err != nil {
		t.Fatalf("specs directory not found at %s: %v", p, err)
	}
	return p
}

// -----------------------------------------------------------------------------

func TestSpecs_OwnershipMapValid(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(specsDir(t), "ownership.yaml"))
	if err != nil {
		t.Fatalf("failed reading specs/ownership.yaml: %v", err)
	}
	var doc struct {
		SchemaVersion    int    `yaml:"schema_version"`
		Architecture     string `yaml:"architecture"`
		Responsibilities map[string]struct {
			Owner                string   `yaml:"owner"`
			ToolboxRole          string   `yaml:"toolbox_role"`
			Layer                int      `yaml:"layer"`
			ForbiddenDuplication []string `yaml:"forbidden_duplication"`
		} `yaml:"responsibilities"`
	}
	if err := yaml.Unmarshal(raw, &doc); err != nil {
		t.Fatalf("invalid ownership.yaml: %v", err)
	}
	if doc.SchemaVersion != 1 || doc.Architecture == "" {
		t.Fatalf("unexpected ownership header: %+v", doc)
	}
	required := []string{
		"tcp_framing_tls_handshake",
		"reliable_udp_delivery",
		"connection_retry_policy",
		"config_resolution_live_sync",
		"lifecycle_shutdown",
		"wiretap_telemetry",
	}
	for _, key := range required {
		entry, ok := doc.Responsibilities[key]
		if !ok {
			t.Fatalf("missing required ownership responsibility %q", key)
		}
		if entry.Owner == "" || entry.ToolboxRole == "" || entry.Layer < 2 || len(entry.ForbiddenDuplication) == 0 {
			t.Fatalf("incomplete ownership entry %q: %+v", key, entry)
		}
	}
	if doc.Responsibilities["tcp_framing_tls_handshake"].Owner != "safe-socket" {
		t.Fatalf("expected safe-socket to own tcp_framing_tls_handshake")
	}
	if doc.Responsibilities["config_resolution_live_sync"].Owner != "distributed-config" {
		t.Fatalf("expected distributed-config to own config_resolution_live_sync")
	}
}

// -----------------------------------------------------------------------------

type partialFailWriteCloser struct {
	writeCalls atomic.Int32
	closed     atomic.Bool
}

func (p *partialFailWriteCloser) Write(_ []byte) (int, error) {
	p.writeCalls.Add(1)
	return 0, &safesocket.WriteDeliveryUnknownError{
		WireBytesWritten: 4,
		Err:              errors.New("simulated mid-frame reset"),
	}
}

func (p *partialFailWriteCloser) Close() error {
	p.closed.Store(true)
	return nil
}

func TestSpecs_TransportRetryAndDeliveryOutcomes(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(specsDir(t), "test-vectors", "transport_retry.json"))
	if err != nil {
		t.Fatalf("failed reading transport_retry.json: %v", err)
	}
	var vec struct {
		RetryAttemptCases []struct {
			Name             string `json:"name"`
			MaxAttempts      int    `json:"max_attempts"`
			FailCount        int    `json:"fail_count"`
			ExpectedAttempts int    `json:"expected_attempts"`
			ExpectSuccess    bool   `json:"expect_success"`
		} `json:"retry_attempt_cases"`
		BackoffCeilingCase struct {
			BaseDelayMs     int     `json:"base_delay_ms"`
			MaxDelayMs      int     `json:"max_delay_ms"`
			Multiplier      float64 `json:"multiplier"`
			Jitter          float64 `json:"jitter"`
			MaxProbeAttempt int     `json:"max_probe_attempt"`
		} `json:"backoff_ceiling_case"`
	}
	if err := json.Unmarshal(raw, &vec); err != nil {
		t.Fatalf("invalid transport_retry.json: %v", err)
	}

	for _, tc := range vec.RetryAttemptCases {
		t.Run(tc.Name, func(t *testing.T) {
			var attempts atomic.Int32
			nm := conn_manager.NewNetworkManager(nil, nil)
			nm.MaxRetries = tc.MaxAttempts
			nm.BaseDelay = time.Millisecond
			nm.MaxDelay = 2 * time.Millisecond
			nm.Jitter = 0
			nm.Dialer = func(_ *conn_manager.Endpoint) (io.WriteCloser, error) {
				cur := int(attempts.Add(1))
				if cur <= tc.FailCount {
					return nil, errors.New("dial failed")
				}
				return &partialFailWriteCloser{}, nil
			}

			conn, dialErr := nm.ConnectWithRetryEndpoint(conn_manager.NewEndpoint("127.0.0.1", "1", "", "tcp"))
			if tc.ExpectSuccess {
				if dialErr != nil || conn == nil {
					t.Fatalf("expected success, got err=%v", dialErr)
				}
				_ = conn.Close()
			} else if dialErr == nil {
				t.Fatalf("expected failure, got nil error")
			}
			if int(attempts.Load()) != tc.ExpectedAttempts {
				t.Fatalf("expected %d attempts, got %d", tc.ExpectedAttempts, attempts.Load())
			}
		})
	}

	t.Run("BackoffCeiling", func(t *testing.T) {
		nm := conn_manager.NewNetworkManager(nil, nil)
		nm.BaseDelay = time.Duration(vec.BackoffCeilingCase.BaseDelayMs) * time.Millisecond
		nm.MaxDelay = time.Duration(vec.BackoffCeilingCase.MaxDelayMs) * time.Millisecond
		nm.Backoff = vec.BackoffCeilingCase.Multiplier
		nm.Jitter = vec.BackoffCeilingCase.Jitter
		for attempt := 0; attempt <= vec.BackoffCeilingCase.MaxProbeAttempt; attempt++ {
			d := nm.GetNextDelay(attempt)
			if d > nm.MaxDelay {
				t.Fatalf("attempt %d delay %v exceeded MaxDelay %v", attempt, d, nm.MaxDelay)
			}
		}
	})

	t.Run("DeliveryUnknownForbidsReplay", func(t *testing.T) {
		mockConn := &partialFailWriteCloser{}
		var dials atomic.Int32
		nm := conn_manager.NewNetworkManager(nil, nil)
		nm.MaxRetries = 3
		nm.BaseDelay = time.Millisecond
		nm.MaxDelay = 2 * time.Millisecond
		nm.Dialer = func(_ *conn_manager.Endpoint) (io.WriteCloser, error) {
			dials.Add(1)
			return mockConn, nil
		}
		ip, port, pub := "127.0.0.1", "1", ""
		mc := nm.ConnectBlocking(&ip, &port, &pub, "tcp")
		defer func() { _ = mc.Close() }()

		_, wErr := mc.Write([]byte("non-idempotent-order"))
		if !errors.Is(wErr, conn_manager.ErrDeliveryUnknown) {
			t.Fatalf("expected ErrDeliveryUnknown, got %v", wErr)
		}
		if mockConn.writeCalls.Load() != 1 {
			t.Fatalf("expected exactly 1 write call (0 automatic replays), got %d", mockConn.writeCalls.Load())
		}
		if dials.Load() != 1 {
			t.Fatalf("expected no automatic reconnect after DELIVERY_UNKNOWN, got %d dials", dials.Load())
		}
		if !mockConn.closed.Load() {
			t.Fatal("expected socket to be closed after DELIVERY_UNKNOWN")
		}
	})
}

// -----------------------------------------------------------------------------

func TestSpecs_ConfigModesAndStatus(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(specsDir(t), "test-vectors", "config_modes.json"))
	if err != nil {
		t.Fatalf("failed reading config_modes.json: %v", err)
	}
	var vec struct {
		ModeCases []struct {
			Name               string `json:"name"`
			Profile            string `json:"profile"`
			ConfigMode         string `json:"config_mode"`
			HasLocalYAML       bool   `json:"has_local_yaml"`
			RemoteAvailable    bool   `json:"remote_available"`
			ExpectError        bool   `json:"expect_error"`
			ExpectedMode       string `json:"expected_mode"`
			ExpectedRemoteSync string `json:"expected_remote_sync"`
		} `json:"mode_cases"`
	}
	if err := json.Unmarshal(raw, &vec); err != nil {
		t.Fatalf("invalid config_modes.json: %v", err)
	}

	tmpDir := t.TempDir()
	yamlPath := filepath.Join(tmpDir, "config.yaml")
	// Point config_server at a closed port (127.0.0.1:1) so remote_available=false deterministically.
	yamlContent := `common:
  name: spec-conformance-svc
capabilities:
  config_server:
    ip: "127.0.0.1"
    port: "1"
    protocol: "tcp-hello"
  log_server:
    ip: "127.0.0.1"
    port: "19910"
  spec_conformance_svc:
    ip: "127.0.0.1"
    port: "19911"
local:
  sample_flag: "ok"
`
	if err := os.WriteFile(yamlPath, []byte(yamlContent), 0o600); err != nil {
		t.Fatalf("failed writing temp YAML: %v", err)
	}

	origArgs := os.Args
	t.Cleanup(func() { os.Args = origArgs })
	os.Args = []string{"spec-conformance-test"}

	for _, tc := range vec.ModeCases {
		t.Run(tc.Name, func(t *testing.T) {
			t.Setenv("CONFIG_PATH", yamlPath)
			t.Setenv("CONFIG_MODE", tc.ConfigMode)
			ac, loadErr := config.LoadConfig(tc.Profile, nil)
			if tc.ExpectError {
				if loadErr == nil {
					t.Fatalf("expected error for mode %q, got nil (status=%+v)", tc.ConfigMode, ac.Status())
				}
				return
			}
			if loadErr != nil {
				t.Fatalf("unexpected error for mode %q: %v", tc.ConfigMode, loadErr)
			}
			st := ac.Status()
			if !st.Ready || string(st.Mode) != tc.ExpectedMode || string(st.RemoteSync) != tc.ExpectedRemoteSync {
				t.Fatalf("status mismatch: got %+v, want mode=%s remote_sync=%s", st, tc.ExpectedMode, tc.ExpectedRemoteSync)
			}
		})
	}
}

// -----------------------------------------------------------------------------

func TestSpecs_WireTapMultiInstanceAndBounds(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(specsDir(t), "test-vectors", "wiretap_aggregation.json"))
	if err != nil {
		t.Fatalf("failed reading wiretap_aggregation.json: %v", err)
	}
	var vec struct {
		MultiInstanceCase struct {
			ServiceID string `json:"service_id"`
			Target    string `json:"target"`
			Protocol  string `json:"protocol"`
			Framing   string `json:"framing"`
			Instances []struct {
				InstanceID  string `json:"instance_id"`
				ActiveConns int64  `json:"active_conns"`
				TotalFrames uint64 `json:"total_frames"`
				TotalBytes  uint64 `json:"total_bytes"`
				TotalErrors uint64 `json:"total_errors"`
			} `json:"instances"`
			ExpectedInitial struct {
				ActiveConns int64  `json:"active_conns"`
				TotalFrames uint64 `json:"total_frames"`
				TotalBytes  uint64 `json:"total_bytes"`
				TotalErrors uint64 `json:"total_errors"`
			} `json:"expected_initial"`
			RestartUpdate struct {
				InstanceID  string `json:"instance_id"`
				ActiveConns int64  `json:"active_conns"`
				TotalFrames uint64 `json:"total_frames"`
				TotalBytes  uint64 `json:"total_bytes"`
				TotalErrors uint64 `json:"total_errors"`
			} `json:"restart_update"`
			ExpectedAfterRestart struct {
				ActiveConns int64  `json:"active_conns"`
				TotalFrames uint64 `json:"total_frames"`
				TotalBytes  uint64 `json:"total_bytes"`
				TotalErrors uint64 `json:"total_errors"`
			} `json:"expected_after_restart"`
		} `json:"multi_instance_case"`
		MaxReportersCase struct {
			MaxReporters        int `json:"max_reporters"`
			InsertCount         int `json:"insert_count"`
			ExpectedMaxRetained int `json:"expected_max_retained"`
		} `json:"max_reporters_case"`
	}
	if err := json.Unmarshal(raw, &vec); err != nil {
		t.Fatalf("invalid wiretap_aggregation.json: %v", err)
	}

	wiretap.Reset()
	wiretap.SetEnabled(true)
	wiretap.SetReporterTTL(15 * time.Second)
	defer wiretap.Reset()

	mc := vec.MultiInstanceCase
	for _, inst := range mc.Instances {
		wiretap.MergeRemotePayload(wiretap.IngestPayload{
			Reporter:   mc.ServiceID,
			ServiceID:  mc.ServiceID,
			InstanceID: inst.InstanceID,
			Timestamp:  time.Now().UTC().Format(time.RFC3339),
			Enabled:    true,
			Edges: []wiretap.EdgeReport{{
				Source:      mc.ServiceID,
				Target:      mc.Target,
				Protocol:    mc.Protocol,
				Framing:     mc.Framing,
				ActiveConns: inst.ActiveConns,
				TotalFrames: inst.TotalFrames,
				TotalBytes:  inst.TotalBytes,
				TotalErrors: inst.TotalErrors,
			}},
		})
	}

	snap := wiretap.Snapshot()
	if len(snap) != 1 {
		t.Fatalf("expected 1 aggregated logical edge, got %d", len(snap))
	}
	if snap[0].ActiveConns != mc.ExpectedInitial.ActiveConns ||
		snap[0].TotalFrames != mc.ExpectedInitial.TotalFrames ||
		snap[0].TotalBytes != mc.ExpectedInitial.TotalBytes ||
		snap[0].TotalErrors != mc.ExpectedInitial.TotalErrors {
		t.Fatalf("initial aggregation mismatch: got %+v, want %+v", snap[0], mc.ExpectedInitial)
	}

	ru := mc.RestartUpdate
	wiretap.MergeRemotePayload(wiretap.IngestPayload{
		Reporter:   mc.ServiceID,
		ServiceID:  mc.ServiceID,
		InstanceID: ru.InstanceID,
		Timestamp:  time.Now().UTC().Format(time.RFC3339),
		Enabled:    true,
		Edges: []wiretap.EdgeReport{{
			Source:      mc.ServiceID,
			Target:      mc.Target,
			Protocol:    mc.Protocol,
			Framing:     mc.Framing,
			ActiveConns: ru.ActiveConns,
			TotalFrames: ru.TotalFrames,
			TotalBytes:  ru.TotalBytes,
			TotalErrors: ru.TotalErrors,
		}},
	})
	snapAfter := wiretap.Snapshot()
	if snapAfter[0].ActiveConns != mc.ExpectedAfterRestart.ActiveConns ||
		snapAfter[0].TotalFrames != mc.ExpectedAfterRestart.TotalFrames ||
		snapAfter[0].TotalBytes != mc.ExpectedAfterRestart.TotalBytes ||
		snapAfter[0].TotalErrors != mc.ExpectedAfterRestart.TotalErrors {
		t.Fatalf("post-restart aggregation mismatch: got %+v, want %+v", snapAfter[0], mc.ExpectedAfterRestart)
	}

	// MaxReporters cap test
	wiretap.Reset()
	for i := 0; i < vec.MaxReportersCase.InsertCount; i++ {
		wiretap.MergeRemotePayload(wiretap.IngestPayload{
			Reporter:   "worker_pool",
			ServiceID:  "worker_pool",
			InstanceID: fmt.Sprintf("worker_pool@host:%d:nonce", i),
			Timestamp:  time.Now().UTC().Format(time.RFC3339),
			Enabled:    true,
			Edges: []wiretap.EdgeReport{{
				Source:      fmt.Sprintf("src_%d", i),
				Target:      "db",
				Protocol:    "TCP",
				ActiveConns: 1,
				TotalFrames: 1,
			}},
		})
	}
	if got := len(wiretap.Snapshot()); got > vec.MaxReportersCase.ExpectedMaxRetained {
		t.Fatalf("expected <= %d retained reporters, got %d edges", vec.MaxReportersCase.ExpectedMaxRetained, got)
	}

	// Concurrent atomic CAS edge capacity test
	wiretap.Reset()
	var wg sync.WaitGroup
	for g := 0; g < 16; g++ {
		wg.Add(1)
		go func(worker int) {
			defer wg.Done()
			for i := 0; i < 60; i++ {
				wiretap.RecordEventWithConnDelta(
					fmt.Sprintf("svc_%d_%d", worker, i),
					"target_db",
					"TCP",
					"raw",
					"ch",
					"data",
					"outbound",
					"",
					10,
					0,
					false,
					false,
					1,
				)
			}
		}(g)
	}
	wg.Wait()
	if got := len(wiretap.Snapshot()); got > wiretap.MaxEdges {
		t.Fatalf("atomic CAS reservation breached MaxEdges (%d): got %d", wiretap.MaxEdges, got)
	}
}

// -----------------------------------------------------------------------------

func TestSpecs_LifecycleShutdownContract(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join(specsDir(t), "test-vectors", "lifecycle_shutdown.json"))
	if err != nil {
		t.Fatalf("failed reading lifecycle_shutdown.json: %v", err)
	}
	var vec struct {
		LifoOrderCase struct {
			RegisterOrder          []string `json:"register_order"`
			ExpectedExecutionOrder []string `json:"expected_execution_order"`
		} `json:"lifo_order_case"`
		CooperativeTimeoutCase struct {
			HookTimeoutMs                int  `json:"hook_timeout_ms"`
			BlockingHookSleepMs          int  `json:"blocking_hook_sleep_ms"`
			ExpectCancelSignaled         bool `json:"expect_cancel_signaled"`
			ExpectSubsequentHookExecuted bool `json:"expect_subsequent_hook_executed"`
		} `json:"cooperative_timeout_case"`
	}
	if err := json.Unmarshal(raw, &vec); err != nil {
		t.Fatalf("invalid lifecycle_shutdown.json: %v", err)
	}

	t.Run("LIFOAndIdempotentAndPostShutdownRejection", func(t *testing.T) {
		lm := lifecycle.NewManager()
		var order []string
		for _, name := range vec.LifoOrderCase.RegisterOrder {
			n := name
			if !lm.TryRegisterContext(n, func(_ context.Context) error {
				order = append(order, n)
				return nil
			}) {
				t.Fatalf("expected registration %q to succeed before shutdown", n)
			}
		}
		lm.ExecuteCleanups()
		lm.ExecuteCleanups() // idempotent second call
		if len(order) != len(vec.LifoOrderCase.ExpectedExecutionOrder) {
			t.Fatalf("expected %v, got %v", vec.LifoOrderCase.ExpectedExecutionOrder, order)
		}
		for i, want := range vec.LifoOrderCase.ExpectedExecutionOrder {
			if order[i] != want {
				t.Fatalf("LIFO mismatch at %d: want %q, got %q", i, want, order[i])
			}
		}
		if lm.TryRegisterContext("late_hook", func(_ context.Context) error { return nil }) {
			t.Fatal("expected post-shutdown hook registration to be rejected")
		}
	})

	t.Run("CooperativeCancellationOnTimeout", func(t *testing.T) {
		lm := lifecycle.NewManager()
		lm.HookTimeout = time.Duration(vec.CooperativeTimeoutCase.HookTimeoutMs) * time.Millisecond
		var cancelSeen atomic.Bool
		var nextRan atomic.Bool

		lm.RegisterContext("first_registered_runs_second", func(_ context.Context) error {
			nextRan.Store(true)
			return nil
		})
		lm.RegisterContext("blocking_hook", func(ctx context.Context) error {
			select {
			case <-ctx.Done():
				cancelSeen.Store(true)
			case <-time.After(time.Duration(vec.CooperativeTimeoutCase.BlockingHookSleepMs) * time.Millisecond):
			}
			return nil
		})

		lm.ExecuteCleanups()
		// Allow brief scheduler yield for canceled goroutine to observe ctx.Done()
		deadline := time.Now().Add(200 * time.Millisecond)
		for !cancelSeen.Load() && time.Now().Before(deadline) {
			time.Sleep(5 * time.Millisecond)
		}
		if vec.CooperativeTimeoutCase.ExpectCancelSignaled && !cancelSeen.Load() {
			t.Fatal("expected context cancellation to be signaled to timed-out hook")
		}
		if vec.CooperativeTimeoutCase.ExpectSubsequentHookExecuted && !nextRan.Load() {
			t.Fatal("expected subsequent LIFO hook to run after timeout")
		}
	})
}
