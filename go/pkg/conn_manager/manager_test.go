// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Manages polyglot inter-service network connections with lifecycle hooks and circuit breakers.
//
// DATA FLOW:
// Service Request -> Connection Pool / ManagedConnection -> Active Inter-service Link
//
// KEY PARAMETERS:
// - connections: Active managed connections map.
// - strategies: Backoff and retry presets.
// -----------------------------------------------------------------------------

package conn_manager

import (
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	distributed_config "github.com/Bastien-Antigravity/distributed-config"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
)

func TestConnectNonBlocking(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(5, 100, 1000, 500, 2.0, 0.0)

	ip := "127.0.0.1"
	port := "9999" // Non-existent port
	publicIP := ""
	profile := "raw"

	start := time.Now()
	mc := nm.ConnectNonBlocking(&ip, &port, &publicIP, profile)
	elapsed := time.Since(start)

	if elapsed > 100*time.Millisecond {
		t.Errorf("ConnectNonBlocking took too long: %v", elapsed)
	}

	if mc == nil {
		t.Error("ConnectNonBlocking returned nil")
	}

	_ = mc.Close()
}

func TestOnErrorUnifiedHook(t *testing.T) {
	errorCount := 0
	lastAttempt := 0

	nm := NewNetworkManagerWithPolicy(2, 10, 100, 50, 1.0, 0.0)
	nm.OnError = func(attempt int, err error, source string, msg string) {
		errorCount++
		lastAttempt = attempt
	}

	ip := "127.0.0.1"
	port := "9999"
	publicIP := ""
	profile := "test"

	_, err := nm.ConnectWithRetry(&ip, &port, &publicIP, profile)

	if err == nil {
		t.Error("Expected connection failure to non-existent port")
	}

	if errorCount != 2 {
		t.Errorf("Expected 2 error callbacks, got %d", errorCount)
	}

	if lastAttempt != 2 {
		t.Errorf("Expected last attempt to be 2, got %d", lastAttempt)
	}
}

func newIsolatedTestDistConf(t *testing.T, caps map[string]interface{}) *distributed_config.Config {
	t.Helper()
	tmpPath := filepath.Join(t.TempDir(), "conn_mgr_test.yaml")
	if err := os.WriteFile(tmpPath, []byte("common:\n  name: conn-mgr-test\n"), 0644); err != nil {
		t.Fatalf("failed to write temp config fixture: %v", err)
	}
	t.Setenv("CONFIG_PATH", tmpPath)
	dConf := distributed_config.New("standalone")
	dConf.ReplaceCapabilities(caps)
	return dConf
}

func TestNetworkManager_ConnectCapability_Resolution(t *testing.T) {
	dConf := newIsolatedTestDistConf(t, map[string]interface{}{
		"log-server": map[string]interface{}{
			"ip":   "127.0.0.1",
			"port": "7070",
		},
	})
	ac := &config.AppConfig{
		Profile: "standalone",
		Config:  dConf,
	}

	nm := NewNetworkManagerWithConfig(ac)
	nm.MaxRetries = 1

	mc, err := nm.ConnectCapability("log-server", ModeNonBlocking)
	if err != nil {
		t.Fatalf("ConnectCapability failed: %v", err)
	}
	if mc == nil {
		t.Fatal("Expected non-nil ManagedConnection")
	}
	defer func() { _ = mc.Close() }()

	ip, port := mc.GetEndpoint()
	if ip != "127.0.0.1" || port != "7070" {
		t.Errorf("Expected 127.0.0.1:7070, got %s:%s", ip, port)
	}
}

func TestNetworkManager_ConnectCapability_LiveConfigRefresh(t *testing.T) {
	dConf := newIsolatedTestDistConf(t, map[string]interface{}{
		"log-server": map[string]interface{}{
			"ip":   "127.0.0.1",
			"port": "5000",
		},
	})
	ac := &config.AppConfig{
		Profile: "standalone",
		Config:  dConf,
	}

	nm := NewNetworkManagerWithConfig(ac)
	nm.MaxRetries = 1
	nm.BaseDelay = 5 * time.Millisecond
	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		return nil, fmt.Errorf("mock dial refused for %s", ep.Address)
	}

	mc, err := nm.ConnectCapability("log-server", ModeNonBlocking)
	if err != nil {
		t.Fatalf("ConnectCapability failed: %v", err)
	}
	defer func() { _ = mc.Close() }()

	// Update capability in LiveConfig simulating config-server broadcast
	_ = dConf.Set(map[string]map[string]string{
		"log-server": {
			"ip":   "10.0.0.99",
			"port": "9999",
		},
	})

	// Next reconnect attempt immediately picks up the updated address from AppConfig
	_ = mc.reconnect()

	ip, port := mc.GetEndpoint()
	if ip != "10.0.0.99" || port != "9999" {
		t.Errorf("Expected endpoint updated to 10.0.0.99:9999 via AppConfig, got %s:%s", ip, port)
	}
}

func TestNetworkManager_UnifiedConstructor_And_LockFreeEndpoint(t *testing.T) {
	dConf := newIsolatedTestDistConf(t, map[string]interface{}{
		"log-server": map[string]interface{}{
			"ip":   "127.0.0.1",
			"port": "7070",
		},
	})
	ac := &config.AppConfig{
		Profile: "standalone",
		Config:  dConf,
	}

	// 1. Unified constructor taking both ac and logger pointers in one function
	nm := NewNetworkManager(ac, nil)
	if nm.AppConfig != ac {
		t.Fatal("Expected AppConfig to be bound")
	}
	if nm.Logger == nil {
		t.Fatal("Expected non-nil logger")
	}

	// 2. Direct lock-free Endpoint creation
	ep := NewEndpoint("127.0.0.1", "7070", "1.2.3.4", "test")
	if ep.Address != "127.0.0.1:7070" {
		t.Fatalf("Expected precalculated address 127.0.0.1:7070, got %s", ep.Address)
	}

	mc := NewManagedConnection(nm, ep)
	loadedEP := mc.Endpoint()
	if loadedEP != ep {
		t.Fatal("Expected atomic pointer load to return exact immutable Endpoint pointer")
	}
	if loadedEP.PublicIP != "1.2.3.4" {
		t.Fatalf("Expected PublicIP 1.2.3.4, got %s", loadedEP.PublicIP)
	}

	// 3. Lock-free endpoint update
	mc.UpdateEndpoint("10.0.0.50", "8080")
	updatedEP := mc.Endpoint()
	if updatedEP.Address != "10.0.0.50:8080" {
		t.Fatalf("Expected updated address 10.0.0.50:8080, got %s", updatedEP.Address)
	}
	if updatedEP.PublicIP != "1.2.3.4" {
		t.Fatalf("Expected PublicIP preserved across update, got %s", updatedEP.PublicIP)
	}
}

func TestRealWorld_DynamicFailover_And_3TryReload(t *testing.T) {
	// 1. Setup in-memory net.Pipe pairs for Server 1 and Server 2
	s1Client, s1Server := net.Pipe()
	s1Received := make(chan string, 1)
	go func() {
		buf := make([]byte, 1024)
		n, _ := s1Server.Read(buf)
		if n > 0 {
			s1Received <- string(buf[:n])
		}
	}()

	s2Client, s2Server := net.Pipe()
	s2Received := make(chan string, 1)
	go func() {
		buf := make([]byte, 1024)
		n, _ := s2Server.Read(buf)
		if n > 0 {
			s2Received <- string(buf[:n])
		}
	}()

	server1Port := "9001"
	server2Port := "9002"

	// 2. Configure AppConfig pointing to Server 1 (port 9001)
	dConf := newIsolatedTestDistConf(t, map[string]interface{}{
		"trade-engine": map[string]interface{}{
			"ip":      "127.0.0.1",
			"port":    server1Port,
			"profile": "tcp",
		},
	})
	ac := &config.AppConfig{
		Profile: "standalone",
		Config:  dConf,
	}

	// 3. Initialize NetworkManager with fast retry settings and custom Dialer simulating socket dispatch
	nm := NewNetworkManager(ac, nil)
	nm.MaxRetries = 10
	nm.BaseDelay = 5 * time.Millisecond
	nm.MaxDelay = 20 * time.Millisecond

	var server1Alive atomic.Bool
	server1Alive.Store(true)

	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		if ep.Port == server1Port {
			if !server1Alive.Load() {
				return nil, fmt.Errorf("connection refused: server 1 is dead")
			}
			return s1Client, nil
		}
		if ep.Port == server2Port {
			return s2Client, nil
		}
		return nil, fmt.Errorf("unknown port: %s", ep.Port)
	}

	// 4. Connect capability in NonBlocking mode
	mc, err := nm.ConnectCapability("trade-engine", ModeNonBlocking)
	if err != nil {
		t.Fatalf("ConnectCapability failed: %v", err)
	}
	defer func() { _ = mc.Close() }()

	// Wait for connection to be active
	deadline := time.Now().Add(1 * time.Second)
	for time.Now().Before(deadline) {
		if mc.currentConn.Load() != nil {
			break
		}
		time.Sleep(5 * time.Millisecond)
	}
	if mc.currentConn.Load() == nil {
		t.Fatal("ManagedConnection failed to connect to server 1")
	}

	// 5. Send payload 1 to Server 1
	if _, err := mc.Write([]byte("order-1")); err != nil {
		t.Fatalf("Write to server 1 failed: %v", err)
	}

	select {
	case msg := <-s1Received:
		if msg != "order-1" {
			t.Fatalf("Expected 'order-1', got '%s'", msg)
		}
	case <-time.After(1 * time.Second):
		t.Fatal("Server 1 timed out waiting for payload")
	}

	// 6. Kill Server 1 (simulating crash)
	server1Alive.Store(false)
	_ = s1Server.Close()
	_ = s1Client.Close()
	time.Sleep(10 * time.Millisecond)

	// 7. Update AppConfig capability to point to Server 2 (simulating config-server dynamic capability update / self-registration)
	dConf.SetCapability("trade-engine", map[string]interface{}{
		"ip":      "127.0.0.1",
		"port":    server2Port,
		"profile": "tcp",
	})

	// 8. Write payload 2 to the same ManagedConnection.
	// Since Server 1 is dead, the write fails and triggers hot-path recovery:
	// - Clears dead socket
	// - Starts reconnection loop
	// - Attempt 1 fails (server 1 dead)
	// - Attempt 2 fails (server 1 dead)
	// - Attempt 3 triggers reload from AppConfig!
	// - AppConfig resolves trade-engine at port 9002!
	// - ManagedConnection updates Endpoint atomically to 127.0.0.1:9002
	// - Dials Server 2, establishes connection, and retries the pending write!
	if _, err := mc.Write([]byte("order-2")); err != nil {
		t.Fatalf("Write to server 2 via dynamic 3-try reload failed: %v", err)
	}

	select {
	case msg := <-s2Received:
		if msg != "order-2" {
			t.Fatalf("Expected 'order-2', got '%s'", msg)
		}
	case <-time.After(1 * time.Second):
		t.Fatal("Server 2 timed out waiting for payload after dynamic failover")
	}

	// 9. Verify Endpoint was updated to Server 2
	curIP, curPort := mc.GetEndpoint()
	if curPort != server2Port {
		t.Fatalf("Expected endpoint updated to port %s, got %s:%s", server2Port, curIP, curPort)
	}
}

type trackingWriteCloser struct {
	closed atomic.Bool
}

func (twc *trackingWriteCloser) Write(p []byte) (int, error) {
	if twc.closed.Load() {
		return 0, io.ErrClosedPipe
	}
	return len(p), nil
}

func (twc *trackingWriteCloser) Close() error {
	twc.closed.Store(true)
	return nil
}

func TestManagedConnection_ConcurrentClose_NoPanic(t *testing.T) {
	nm := NewNetworkManager(nil, nil)
	ep := NewEndpoint("127.0.0.1", "9090", "", "tcp")
	mc := NewManagedConnection(nm, ep)

	mockConn := &trackingWriteCloser{}
	var wc io.WriteCloser = mockConn
	mc.currentConn.Store(&wc)

	const goroutines = 100
	var wg sync.WaitGroup
	wg.Add(goroutines)
	start := make(chan struct{})

	for i := 0; i < goroutines; i++ {
		go func() {
			defer wg.Done()
			<-start
			_ = mc.Close()
		}()
	}

	close(start)
	wg.Wait()

	if !mockConn.closed.Load() {
		t.Fatal("Expected underlying connection to be closed")
	}
	if mc.currentConn.Load() != nil {
		t.Fatal("Expected currentConn to be nil after Close()")
	}
}

func TestManagedConnection_CloseDuringDial_ClosesNewSocketAndLeavesCurrentConnNil(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(3, 10, 50, 50, 1.0, 0.0)
	ep := NewEndpoint("127.0.0.1", "9091", "", "tcp")

	dialStarted := make(chan struct{})
	allowDialReturn := make(chan struct{})
	dialedConn := &trackingWriteCloser{}

	nm.Dialer = func(target *Endpoint) (io.WriteCloser, error) {
		close(dialStarted)
		<-allowDialReturn
		return dialedConn, nil
	}

	mc := NewManagedConnection(nm, ep)

	reconnectDone := make(chan error, 1)
	go func() {
		reconnectDone <- mc.reconnect()
	}()

	// Wait until Dialer is blocked inside EstablishConnection
	<-dialStarted

	// Call Close() while Dialer is blocked
	if err := mc.Close(); err != nil {
		t.Fatalf("Unexpected error on Close(): %v", err)
	}

	// Unblock Dialer so EstablishConnection returns (dialedConn, nil)
	close(allowDialReturn)

	err := <-reconnectDone
	if err == nil {
		t.Fatal("Expected reconnect() to return error when closed during dial")
	}
	if !dialedConn.closed.Load() {
		t.Fatal("Expected newly dialed connection to be immediately closed on shutdown race")
	}
	if mc.currentConn.Load() != nil {
		t.Fatal("Expected currentConn to remain nil after Close() during dial")
	}
}

func TestNetworkManager_WithPolicy_ClampingAndConnectEndpointFailure(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(-5, -100, -50, -10, 0.2, 2.5)
	if nm.MaxRetries != -1 {
		t.Errorf("Expected MaxRetries clamped to -1, got %d", nm.MaxRetries)
	}
	if nm.BaseDelay != 0 {
		t.Errorf("Expected BaseDelay clamped to 0, got %v", nm.BaseDelay)
	}
	if nm.MaxDelay != 0 {
		t.Errorf("Expected MaxDelay clamped to 0, got %v", nm.MaxDelay)
	}
	if nm.ConnectTimeout != 0 {
		t.Errorf("Expected ConnectTimeout clamped to 0, got %v", nm.ConnectTimeout)
	}
	if nm.Backoff != 1.0 {
		t.Errorf("Expected Backoff clamped to 1.0, got %v", nm.Backoff)
	}
	if nm.Jitter != 1.0 {
		t.Errorf("Expected Jitter clamped to 1.0, got %v", nm.Jitter)
	}

	// Verify ModeBlocking in ConnectEndpoint logs warning and triggers OnError when MaxRetries == 0
	var onErrorCount atomic.Int32
	nm.WithPolicy(0, 10, 5, 10, 0.5, -0.5)
	if nm.MaxDelay != nm.BaseDelay {
		t.Errorf("Expected MaxDelay clamped to BaseDelay (%v), got %v", nm.BaseDelay, nm.MaxDelay)
	}
	if nm.Jitter != 0.0 {
		t.Errorf("Expected negative Jitter clamped to 0.0, got %v", nm.Jitter)
	}
	nm.OnError = func(attempt int, err error, source string, msg string) {
		onErrorCount.Add(1)
	}

	ep := NewEndpoint("127.0.0.1", "9999", "", "tcp")
	mc := nm.ConnectEndpoint(ep, ModeBlocking)
	if mc == nil {
		t.Fatal("Expected non-nil ManagedConnection from ConnectEndpoint")
	}
	if onErrorCount.Load() != 1 {
		t.Errorf("Expected OnError to be triggered once on ModeBlocking failure with MaxRetries=0, got %d", onErrorCount.Load())
	}
}

type partialFailWriteCloser struct {
	partialBytes int
	closed       atomic.Bool
}

func (pf *partialFailWriteCloser) Write(p []byte) (int, error) {
	return pf.partialBytes, io.ErrShortWrite
}

func (pf *partialFailWriteCloser) Close() error {
	pf.closed.Store(true)
	return nil
}

type recordingWriteCloser struct {
	writes [][]byte
	closed atomic.Bool
}

func (rw *recordingWriteCloser) Write(p []byte) (int, error) {
	cp := append([]byte(nil), p...)
	rw.writes = append(rw.writes, cp)
	return len(p), nil
}

func (rw *recordingWriteCloser) Close() error {
	rw.closed.Store(true)
	return nil
}

func TestManagedConnection_PartialWrite_DoesNotReplayCorruptedFrame(t *testing.T) {
	nm := NewNetworkManager(nil, nil)
	nm.MaxRetries = 3
	nm.BaseDelay = time.Millisecond
	nm.MaxDelay = 5 * time.Millisecond

	freshConn := &recordingWriteCloser{}
	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		return freshConn, nil
	}

	ep := NewEndpoint("127.0.0.1", "9020", "", "tcp")
	mc := NewManagedConnection(nm, ep)

	broken := &partialFailWriteCloser{partialBytes: 4}
	var wc io.WriteCloser = broken
	mc.currentConn.Store(&wc)

	n, err := mc.Write([]byte("frame-001"))
	if err == nil {
		t.Fatal("Expected error on partial write, got nil")
	}
	if n != 4 {
		t.Fatalf("Expected partial byte count 4 returned, got %d", n)
	}
	if !broken.closed.Load() {
		t.Fatal("Expected corrupted socket to be closed after partial write")
	}
	if len(freshConn.writes) != 0 {
		t.Fatalf("Partial write MUST NOT auto-replay buffer on fresh stream, got %d writes", len(freshConn.writes))
	}

	// Next independent frame reconnects cleanly onto freshConn
	n2, err2 := mc.Write([]byte("frame-002"))
	if err2 != nil || n2 != len("frame-002") {
		t.Fatalf("Expected subsequent frame to reconnect cleanly, got n=%d err=%v", n2, err2)
	}
	if len(freshConn.writes) != 1 || string(freshConn.writes[0]) != "frame-002" {
		t.Fatalf("Expected only 'frame-002' on fresh stream, got %q", freshConn.writes)
	}
}

// -----------------------------------------------------------------------------

func TestNewEndpoint_IPv6AndSHMFormatting(t *testing.T) {
	ep4 := NewEndpoint("127.0.0.1", "7070", "", "tcp")
	if ep4.Address != "127.0.0.1:7070" {
		t.Fatalf("expected IPv4 127.0.0.1:7070, got %s", ep4.Address)
	}

	ep6 := NewEndpoint("::1", "7070", "", "tcp")
	if ep6.Address != "[::1]:7070" {
		t.Fatalf("expected bracketed IPv6 [::1]:7070, got %s", ep6.Address)
	}

	ep6Bracketed := NewEndpoint("[::1]", "7070", "", "tcp")
	if ep6Bracketed.Address != "[::1]:7070" {
		t.Fatalf("expected bracketed IPv6 [::1]:7070, got %s", ep6Bracketed.Address)
	}

	epSHM := NewEndpoint("/tmp/bastien_test.shm", "", "", "shm")
	if epSHM.Address != "/tmp/bastien_test.shm" {
		t.Fatalf("expected portless SHM path preserved verbatim, got %s", epSHM.Address)
	}
}

// -----------------------------------------------------------------------------

func TestNetworkManager_DefaultJitterAndNilEndpointSafety(t *testing.T) {
	nm := NewNetworkManager(nil, nil)
	if nm.Jitter != 0.2 {
		t.Fatalf("expected default NetworkManager Jitter 0.2, got %v", nm.Jitter)
	}
	perf := NewPerformanceStrategy(nil)
	if perf.Jitter != 0.1 {
		t.Fatalf("expected PerformanceStrategy Jitter 0.1, got %v", perf.Jitter)
	}
	if _, err := nm.EstablishConnection(nil); !errors.Is(err, ErrNoConnection) {
		t.Fatalf("expected ErrNoConnection for nil Endpoint in EstablishConnection, got %v", err)
	}
	if _, err := nm.ConnectWithRetryEndpoint(nil); !errors.Is(err, ErrNoConnection) {
		t.Fatalf("expected ErrNoConnection for nil Endpoint in ConnectWithRetryEndpoint, got %v", err)
	}
}

// -----------------------------------------------------------------------------

type syncRecordingWriteCloser struct {
	mu     sync.Mutex
	writes []string
	closed atomic.Bool
}

func (sr *syncRecordingWriteCloser) Write(p []byte) (int, error) {
	sr.mu.Lock()
	defer sr.mu.Unlock()
	sr.writes = append(sr.writes, string(p))
	return len(p), nil
}

func (sr *syncRecordingWriteCloser) Close() error {
	sr.closed.Store(true)
	return nil
}

func TestManagedConnection_InfiniteRetriesWriteDoesNotBlockCallerAndRecoversInBackground(t *testing.T) {
	nm := NewNetworkManager(nil, nil)
	nm.MaxRetries = -1
	nm.BaseDelay = 10 * time.Millisecond
	nm.MaxDelay = 20 * time.Millisecond
	nm.Jitter = 0.0

	var peerHealthy atomic.Bool
	var dialAttempts atomic.Int32
	healthyConn := &syncRecordingWriteCloser{}

	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		dialAttempts.Add(1)
		if !peerHealthy.Load() {
			return nil, errors.New("peer unreachable")
		}
		return healthyConn, nil
	}

	ep := NewEndpoint("127.0.0.1", "9099", "", "tcp")
	mc := NewManagedConnection(nm, ep)
	defer func() { _ = mc.Close() }()

	// 20 concurrent Write calls during outage must fail fast (< 50ms total) and deduplicate background reconnect
	start := time.Now()
	var wg sync.WaitGroup
	var errCount atomic.Int32
	for i := 0; i < 20; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if _, err := mc.Write([]byte("during-outage")); err != nil {
				errCount.Add(1)
			}
		}()
	}
	wg.Wait()
	elapsed := time.Since(start)

	if errCount.Load() != 20 {
		t.Fatalf("expected all 20 writes during outage to return error without hanging, got %d errors", errCount.Load())
	}
	if elapsed > 100*time.Millisecond {
		t.Fatalf("expected non-blocking fast-fail Write under MaxRetries=-1, took %v", elapsed)
	}

	// Recover peer and await background reconnect
	peerHealthy.Store(true)
	deadline := time.Now().Add(1 * time.Second)
	for time.Now().Before(deadline) {
		if ptr := mc.currentConn.Load(); ptr != nil && *ptr != nil {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if ptr := mc.currentConn.Load(); ptr == nil || *ptr == nil {
		t.Fatalf("expected background reconnect to restore connection after peer recovery (dials=%d)", dialAttempts.Load())
	}

	n, wErr := mc.Write([]byte("after-recovery"))
	if wErr != nil || n != len("after-recovery") {
		t.Fatalf("expected Write to succeed after recovery, got n=%d err=%v", n, wErr)
	}
	healthyConn.mu.Lock()
	defer healthyConn.mu.Unlock()
	if len(healthyConn.writes) != 1 || healthyConn.writes[0] != "after-recovery" {
		t.Fatalf("expected 'after-recovery' delivered cleanly, got %v", healthyConn.writes)
	}
}

// -----------------------------------------------------------------------------

type duplexMockConn struct {
	id         int
	recvFn     func() ([]byte, error)
	writeFn    func([]byte) (int, error)
	closed     atomic.Bool
	closeCh    chan struct{}
	closeOnce  sync.Once
	recvCalls  atomic.Int32
	writeCalls atomic.Int32
}

func newDuplexMockConn(id int, recvFn func() ([]byte, error), writeFn func([]byte) (int, error)) *duplexMockConn {
	return &duplexMockConn{
		id:      id,
		recvFn:  recvFn,
		writeFn: writeFn,
		closeCh: make(chan struct{}),
	}
}

func (d *duplexMockConn) Receive() ([]byte, error) {
	d.recvCalls.Add(1)
	if d.closed.Load() {
		return nil, io.ErrClosedPipe
	}
	if d.recvFn != nil {
		return d.recvFn()
	}
	return []byte("ok"), nil
}

func (d *duplexMockConn) Write(p []byte) (int, error) {
	d.writeCalls.Add(1)
	if d.closed.Load() {
		return 0, io.ErrClosedPipe
	}
	if d.writeFn != nil {
		return d.writeFn(p)
	}
	return len(p), nil
}

func (d *duplexMockConn) Close() error {
	d.closed.Store(true)
	d.closeOnce.Do(func() { close(d.closeCh) })
	return nil
}

func TestManagedConnection_ReceiveFailureInvalidatesAndReconnectsWithoutStaleReuse(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(3, 5, 20, 50, 1.0, 0.0)

	var dialCount atomic.Int32
	var conn1, conn2 *duplexMockConn

	conn1 = newDuplexMockConn(1, func() ([]byte, error) {
		return nil, io.EOF
	}, nil)
	conn2 = newDuplexMockConn(2, func() ([]byte, error) {
		return []byte("recovered-frame"), nil
	}, nil)

	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		if dialCount.Add(1) == 1 {
			return conn1, nil
		}
		return conn2, nil
	}

	ep := NewEndpoint("127.0.0.1", "9100", "", "tcp")
	mc, err := nm.ConnectWithRetryEndpoint(ep)
	if err != nil {
		t.Fatalf("initial connect failed: %v", err)
	}
	defer func() { _ = mc.Close() }()

	// First Receive fails with remote EOF: must return original error (no silent retry),
	// close conn1, and clear currentConn so conn1 is never reused.
	if _, rErr := mc.Receive(); !errors.Is(rErr, io.EOF) {
		t.Fatalf("expected original io.EOF error from Receive, got %v", rErr)
	}
	if !conn1.closed.Load() {
		t.Fatal("expected failed socket conn1 to be closed on Receive error")
	}
	if mc.currentConn.Load() != nil {
		t.Fatal("expected currentConn to be invalidated to nil after Receive error")
	}
	if dialCount.Load() != 1 {
		t.Fatalf("expected Receive failure NOT to silently reconnect inline, got %d dials", dialCount.Load())
	}

	// Next Receive reconnects onto conn2 and reads cleanly without touching conn1 again.
	data, rErr2 := mc.Receive()
	if rErr2 != nil {
		t.Fatalf("expected subsequent Receive to reconnect cleanly, got %v", rErr2)
	}
	if string(data) != "recovered-frame" {
		t.Fatalf("expected 'recovered-frame', got %q", string(data))
	}
	if dialCount.Load() != 2 {
		t.Fatalf("expected exactly 2 dials total, got %d", dialCount.Load())
	}
	if conn1.recvCalls.Load() != 1 {
		t.Fatalf("stale socket conn1 must not be reused, got %d recv calls", conn1.recvCalls.Load())
	}
}

func TestManagedConnection_ConcurrentReceiveWriteAndCloseInterruptsBlockedReceive(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(2, 5, 20, 50, 1.0, 0.0)

	recvEntered := make(chan struct{})
	var conn *duplexMockConn
	conn = newDuplexMockConn(1, func() ([]byte, error) {
		select {
		case <-recvEntered:
		default:
			close(recvEntered)
		}
		<-conn.closeCh
		return nil, io.ErrClosedPipe
	}, func(p []byte) (int, error) {
		return len(p), nil
	})

	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		return conn, nil
	}

	ep := NewEndpoint("127.0.0.1", "9101", "", "tcp")
	mc, err := nm.ConnectWithRetryEndpoint(ep)
	if err != nil {
		t.Fatalf("initial connect failed: %v", err)
	}

	recvDone := make(chan error, 1)
	go func() {
		_, rErr := mc.Receive()
		recvDone <- rErr
	}()

	// Wait until Receive is blocked inside underlying transport
	<-recvEntered

	// Concurrent Write must proceed without being blocked by Receive
	if n, wErr := mc.Write([]byte("concurrent-write")); wErr != nil || n != len("concurrent-write") {
		t.Fatalf("concurrent Write during blocked Receive failed: n=%d err=%v", n, wErr)
	}

	// Close() must immediately interrupt the blocked Receive()
	start := time.Now()
	if cErr := mc.Close(); cErr != nil {
		t.Fatalf("Close failed: %v", cErr)
	}

	select {
	case rErr := <-recvDone:
		if !errors.Is(rErr, ErrNoConnection) {
			t.Fatalf("expected ErrNoConnection after Close during blocked Receive, got %v", rErr)
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("Close() did not interrupt blocked Receive() within 500ms")
	}
	if elapsed := time.Since(start); elapsed > 300*time.Millisecond {
		t.Fatalf("Close() during blocked Receive took too long: %v", elapsed)
	}
	if !conn.closed.Load() || mc.currentConn.Load() != nil {
		t.Fatal("expected underlying socket closed and currentConn nil after Close()")
	}
}

func TestManagedConnection_ReconnectModeBlockingVsBackgroundAndCloseCancellation(t *testing.T) {
	// 1. Explicit ReconnectBlocking with MaxRetries == -1 blocks until peer comes online
	nmBlocking := NewNetworkManager(nil, nil).WithReconnectMode(ReconnectBlocking)
	nmBlocking.MaxRetries = -1
	nmBlocking.BaseDelay = 10 * time.Millisecond
	nmBlocking.MaxDelay = 20 * time.Millisecond
	nmBlocking.Jitter = 0.0

	if nmBlocking.EffectiveReconnectMode() != ReconnectBlocking {
		t.Fatalf("expected ReconnectBlocking, got %v", nmBlocking.EffectiveReconnectMode())
	}

	var attempts atomic.Int32
	recovered := &syncRecordingWriteCloser{}
	nmBlocking.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		if attempts.Add(1) < 3 {
			return nil, errors.New("still starting")
		}
		return recovered, nil
	}

	mc := NewManagedConnection(nmBlocking, NewEndpoint("127.0.0.1", "9102", "", "tcp"))
	defer func() { _ = mc.Close() }()

	if n, err := mc.Write([]byte("after-blocking-wait")); err != nil || n != len("after-blocking-wait") {
		t.Fatalf("expected blocking Write to succeed after 3 attempts, got n=%d err=%v", n, err)
	}
	if attempts.Load() != 3 {
		t.Fatalf("expected exactly 3 dial attempts under ReconnectBlocking, got %d", attempts.Load())
	}

	// 2. Explicit ReconnectBlocking with MaxRetries == -1 respects Close() cancellation during retry sleep
	nmCancel := NewNetworkManager(nil, nil).WithReconnectMode(ReconnectBlocking)
	nmCancel.MaxRetries = -1
	nmCancel.BaseDelay = 2 * time.Second
	nmCancel.MaxDelay = 2 * time.Second
	nmCancel.Jitter = 0.0
	firstDialDone := make(chan struct{})
	nmCancel.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		select {
		case <-firstDialDone:
		default:
			close(firstDialDone)
		}
		return nil, errors.New("offline")
	}

	mcCancel := NewManagedConnection(nmCancel, NewEndpoint("127.0.0.1", "9103", "", "tcp"))
	writeDone := make(chan error, 1)
	go func() {
		_, wErr := mcCancel.Write([]byte("cancel-me"))
		writeDone <- wErr
	}()
	<-firstDialDone
	time.Sleep(15 * time.Millisecond)

	cancelStart := time.Now()
	_ = mcCancel.Close()
	select {
	case wErr := <-writeDone:
		if wErr == nil {
			t.Fatal("expected Write to fail when cancelled by Close()")
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("ReconnectBlocking Write did not abort promptly on Close()")
	}
	if time.Since(cancelStart) > 300*time.Millisecond {
		t.Fatalf("Close() cancellation took too long: %v", time.Since(cancelStart))
	}

	// 3. Explicit ReconnectBackground with finite MaxRetries bounds background retries
	nmBgFinite := NewNetworkManagerWithPolicy(2, 10, 20, 50, 1.0, 0.0).WithReconnectMode(ReconnectBackground)
	var bgDials atomic.Int32
	nmBgFinite.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		bgDials.Add(1)
		return nil, errors.New("offline")
	}
	mcBg := NewManagedConnection(nmBgFinite, NewEndpoint("127.0.0.1", "9104", "", "tcp"))
	defer func() { _ = mcBg.Close() }()

	if _, err := mcBg.Write([]byte("bg-fast-fail")); !errors.Is(err, ErrNoConnection) {
		t.Fatalf("expected ErrNoConnection under ReconnectBackground, got %v", err)
	}
	time.Sleep(100 * time.Millisecond)
	// 1 fast dialOnce + 2 background retries == 3 total dials
	if got := bgDials.Load(); got != 3 {
		t.Fatalf("expected 1 fast dial + 2 finite background retries = 3 dials, got %d", got)
	}
}

func TestManagedConnection_RetryWritePartial_ReturnsDeliveryUnknownAndInvalidates(t *testing.T) {
	nm := NewNetworkManagerWithPolicy(3, 1, 5, 50, 1.0, 0.0)

	initialFail := &partialFailWriteCloser{partialBytes: 0}
	retryPartial := &partialFailWriteCloser{partialBytes: 5}
	nm.Dialer = func(ep *Endpoint) (io.WriteCloser, error) {
		return retryPartial, nil
	}

	mc := NewManagedConnection(nm, NewEndpoint("127.0.0.1", "9105", "", "tcp"))
	defer func() { _ = mc.Close() }()

	var wc io.WriteCloser = initialFail
	mc.currentConn.Store(&wc)

	n, err := mc.Write([]byte("order-retry-partial"))
	if !errors.Is(err, ErrDeliveryUnknown) {
		t.Fatalf("expected ErrDeliveryUnknown on partial retry write, got %v", err)
	}
	if n != 5 {
		t.Fatalf("expected partial byte count 5, got %d", n)
	}
	if !initialFail.closed.Load() {
		t.Fatal("expected initial broken socket closed")
	}
	if !retryPartial.closed.Load() {
		t.Fatal("expected retry partially-written socket closed")
	}
	if mc.currentConn.Load() != nil {
		t.Fatal("expected currentConn invalidated to nil after partial retry write")
	}
}
