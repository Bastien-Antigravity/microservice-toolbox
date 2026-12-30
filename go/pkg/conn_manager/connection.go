// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Represents a resilient, auto-reconnecting network connection with exponential backoff.
//
// DATA FLOW:
// Network Events -> Reconnect Loop + Backoff -> Active Socket Connection
//
// KEY PARAMETERS:
// - target: Network endpoint address.
// - backoff: Reconnection retry delay with randomized jitter.
// -----------------------------------------------------------------------------

package conn_manager

import (
	"errors"
	"fmt"
	"io"
	"net"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	safesocket "github.com/Bastien-Antigravity/safe-socket"
)

// -----------------------------------------------------------------------------
// Endpoint holds immutable destination coordinates for a connection.
// Precalculates Address on the cold path to eliminate hot-path formatting and parsing.
type Endpoint struct {
	IP       string
	Port     string
	PublicIP string
	Profile  string
	Address  string // pre-formatted "IP:Port" or "[IPv6]:Port" or SHM path
}

// NewEndpoint builds an immutable Endpoint on the cold path.
func NewEndpoint(ip, port, publicIP, profile string) *Endpoint {
	addr := ip
	if port != "" {
		addr = net.JoinHostPort(strings.Trim(ip, "[]"), port)
	}
	return &Endpoint{
		IP:       ip,
		Port:     port,
		PublicIP: publicIP,
		Profile:  profile,
		Address:  addr,
	}
}

// -----------------------------------------------------------------------------
const reconnectWarnInterval = 30 * time.Second

// ManagedConnection wraps a connection and handles automatic reconnection lock-free.
type ManagedConnection struct {
	endpoint        atomic.Pointer[Endpoint]
	currentConn     atomic.Pointer[io.WriteCloser]
	nm              *NetworkManager
	appConfig       *config.AppConfig
	capability      string
	dialMu          sync.Mutex
	loopMu          sync.Mutex
	bgDone          atomic.Pointer[chan struct{}]
	closed          atomic.Bool
	reconnectingBg  atomic.Bool
	lastWarnNano    atomic.Int64
	suppressedWarns atomic.Int64
	closeOnce       sync.Once
	closing         chan struct{}
}

// NewManagedConnection creates a new connection wrapper with an immutable Endpoint pointer.
func NewManagedConnection(nm *NetworkManager, ep *Endpoint) *ManagedConnection {
	mc := &ManagedConnection{
		nm:      nm,
		closing: make(chan struct{}),
	}
	if ep != nil {
		mc.endpoint.Store(ep)
	}
	if nm != nil {
		mc.appConfig = nm.AppConfig
	}
	return mc
}

func (mc *ManagedConnection) resetReconnectWarnWindow() {
	mc.lastWarnNano.Store(0)
	mc.suppressedWarns.Store(0)
}

func (mc *ManagedConnection) logTransientConnectFailure(addr string, attempt int, err error, delay time.Duration) {
	if mc.nm == nil || mc.nm.Logger == nil {
		return
	}
	now := time.Now().UnixNano()
	last := mc.lastWarnNano.Load()
	if last == 0 || time.Duration(now-last) >= reconnectWarnInterval {
		if mc.lastWarnNano.CompareAndSwap(last, now) {
			suppressed := mc.suppressedWarns.Swap(0)
			if suppressed > 0 {
				mc.nm.Logger.Warning("ManagedConnection: Reconnect to %s failed (attempt %d, %d retries suppressed): %v. Retrying in %v...", addr, attempt, suppressed, err, delay)
			} else {
				mc.nm.Logger.Warning("ManagedConnection: Reconnect to %s failed (attempt %d): %v. Retrying in %v...", addr, attempt, err, delay)
			}
			return
		}
	}
	mc.suppressedWarns.Add(1)
	mc.nm.Logger.Debug("ManagedConnection: Reconnect attempt %d to %s failed: %v (retrying in %v)", attempt, addr, err, delay)
}

// UpdateEndpoint atomically updates the target destination IP and Port.
func (mc *ManagedConnection) UpdateEndpoint(newIP, newPort string) {
	old := mc.endpoint.Load()
	pubIP := ""
	profile := ""
	if old != nil {
		pubIP = old.PublicIP
		profile = old.Profile
	}
	mc.endpoint.Store(NewEndpoint(newIP, newPort, pubIP, profile))
}

// GetEndpoint returns the current IP and Port destination coordinates lock-free.
func (mc *ManagedConnection) GetEndpoint() (string, string) {
	ep := mc.endpoint.Load()
	if ep == nil {
		return "", ""
	}
	return ep.IP, ep.Port
}

// Endpoint returns the current immutable Endpoint pointer.
func (mc *ManagedConnection) Endpoint() *Endpoint {
	return mc.endpoint.Load()
}

// currentEndpoint returns the active Endpoint, refreshing from AppConfig's atomic LiveConfig if bound to a capability.
func (mc *ManagedConnection) currentEndpoint() *Endpoint {
	ep := mc.endpoint.Load()
	if mc.appConfig != nil && mc.capability != "" {
		if newAddr, err := mc.appConfig.GetListenAddr(mc.capability); err == nil && (ep == nil || newAddr != ep.Address) {
			if host, port, splitErr := net.SplitHostPort(newAddr); splitErr == nil {
				mc.UpdateEndpoint(host, port)
				ep = mc.endpoint.Load()
			}
		}
	}
	return ep
}

// -----------------------------------------------------------------------------

// invalidateConn atomically removes and closes connPtr if it is still the active socket.
func (mc *ManagedConnection) invalidateConn(connPtr *io.WriteCloser, cause error) {
	if connPtr == nil || *connPtr == nil {
		return
	}
	if mc.currentConn.CompareAndSwap(connPtr, nil) {
		if !mc.isClosing() && mc.nm != nil && mc.nm.Logger != nil {
			addr := ""
			if ep := mc.endpoint.Load(); ep != nil {
				addr = ep.Address
			}
			mc.nm.Logger.Logout("ManagedConnection: Session to %s lost (%v)", addr, cause)
		}
		_ = (*connPtr).Close()
	}
}

func (mc *ManagedConnection) useBackgroundReconnect() bool {
	return mc.nm != nil && mc.nm.EffectiveReconnectMode() == ReconnectBackground
}

func (mc *ManagedConnection) recoverConnection() error {
	if mc.isClosing() {
		return fmt.Errorf("%w: connection closed", ErrNoConnection)
	}
	if mc.useBackgroundReconnect() {
		if mc.reconnectingBg.Load() {
			return fmt.Errorf("%w: background reconnect in progress", ErrNoConnection)
		}
		if _, dErr := mc.dialOnce(); dErr != nil {
			mc.triggerBackgroundReconnect()
			return fmt.Errorf("%w: %v", ErrNoConnection, dErr)
		}
		return nil
	}
	return mc.reconnect()
}

// -----------------------------------------------------------------------------

// writeOnceAndClassify writes p to connPtr and classifies partial/uncertain failures as ErrDeliveryUnknown.
// Returns (bytesWritten, isDeliveryUnknown, err).
func (mc *ManagedConnection) writeOnceAndClassify(connPtr *io.WriteCloser, p []byte) (int, bool, error) {
	n, err := (*connPtr).Write(p)
	if err == nil && n == len(p) {
		return n, false, nil
	}

	// Partial-write / DELIVERY_UNKNOWN guard: if >0 wire or payload bytes already left the
	// process before failing, re-sending full buffer p would corrupt framed protocols or
	// duplicate non-idempotent messages. Close & invalidate without automatic replay.
	if safesocket.IsDeliveryUnknown(err) || n > 0 || (err == nil && n < len(p)) {
		if mc.nm != nil && mc.nm.Logger != nil {
			mc.nm.Logger.Error("ManagedConnection: Partial/uncertain write (%d/%d bytes) failed (%v). Closing stream without replay.", n, len(p), err)
		}
		if mc.currentConn.CompareAndSwap(connPtr, nil) && *connPtr != nil {
			_ = (*connPtr).Close()
		}
		return n, true, fmt.Errorf("%w: %w: partial write (%d/%d bytes) cannot safely auto-retry: %v", ErrDeliveryUnknown, ErrWriteFailed, n, len(p), err)
	}

	mc.invalidateConn(connPtr, err)
	return 0, false, err
}

// Write sends data over the connection, lock-free on the hot path.
func (mc *ManagedConnection) Write(p []byte) (n int, err error) {
	connPtr := mc.currentConn.Load()
	if connPtr == nil || *connPtr == nil {
		if err := mc.recoverConnection(); err != nil {
			return 0, err
		}
		connPtr = mc.currentConn.Load()
		if connPtr == nil || *connPtr == nil {
			return 0, io.ErrClosedPipe
		}
	}

	n, deliveryUnknown, err := mc.writeOnceAndClassify(connPtr, p)
	if err == nil || deliveryUnknown {
		return n, err
	}

	// Hot-path recovery (n == 0): failed socket already invalidated; fast-retry once or schedule background reconnect
	if mc.isClosing() {
		return 0, fmt.Errorf("%w: connection closed", ErrNoConnection)
	}

	if mc.useBackgroundReconnect() {
		if _, dErr := mc.dialOnce(); dErr != nil {
			mc.triggerBackgroundReconnect()
			return 0, fmt.Errorf("%w: base write error: %v; fast reconnect error: %v", ErrWriteFailed, err, dErr)
		}
	} else {
		if rErr := mc.reconnect(); rErr != nil {
			return 0, fmt.Errorf("%w: base write error: %v; reconnect error: %v", ErrWriteFailed, err, rErr)
		}
	}

	connPtr = mc.currentConn.Load()
	if connPtr == nil || *connPtr == nil {
		return 0, ErrWriteFailed
	}
	retryN, retryUnknown, retryErr := mc.writeOnceAndClassify(connPtr, p)
	if retryErr == nil || retryUnknown {
		return retryN, retryErr
	}
	return 0, fmt.Errorf("%w: retry write error: %v", ErrWriteFailed, retryErr)
}

// Receive reads the next framed message from the active connection without holding
// any lock that could block concurrent Write() or Close() calls. On read failure,
// the failed socket is atomically invalidated and closed, and the original read
// error is returned without silently replaying Receive(); the next call reconnects.
func (mc *ManagedConnection) Receive() ([]byte, error) {
	if mc.isClosing() {
		return nil, fmt.Errorf("%w: connection closed", ErrNoConnection)
	}

	connPtr := mc.currentConn.Load()
	if connPtr == nil || *connPtr == nil {
		if err := mc.recoverConnection(); err != nil {
			return nil, err
		}
		connPtr = mc.currentConn.Load()
		if connPtr == nil || *connPtr == nil {
			return nil, ErrNoConnection
		}
	}

	raw := *connPtr
	var (
		data []byte
		err  error
	)
	if sock, ok := raw.(interface{ Receive() ([]byte, error) }); ok {
		data, err = sock.Receive()
	} else if framed, ok := raw.(interface{ ReadMessage() ([]byte, error) }); ok {
		data, err = framed.ReadMessage()
	} else if rdr, ok := raw.(io.Reader); ok {
		buf := make([]byte, 65536)
		var n int
		n, err = rdr.Read(buf)
		if err == nil {
			data = buf[:n]
		}
	} else {
		return nil, errors.New("ManagedConnection: underlying transport does not support Receive")
	}

	if err != nil {
		mc.invalidateConn(connPtr, err)
		if mc.isClosing() {
			return nil, fmt.Errorf("%w: %v", ErrNoConnection, err)
		}
		return nil, err
	}
	return data, nil
}

func (mc *ManagedConnection) isClosing() bool {
	return mc.closed.Load()
}

// -----------------------------------------------------------------------------

// Close terminates the connection, stops any background reconnection loop, and drains background workers.
func (mc *ManagedConnection) Close() error {
	mc.closed.Store(true)

	mc.closeOnce.Do(func() {
		if mc.closing != nil {
			close(mc.closing)
		}
	})

	var closeErr error
	connPtr := mc.currentConn.Swap(nil)
	if connPtr != nil && *connPtr != nil {
		if mc.nm != nil && mc.nm.Logger != nil {
			addr := ""
			if ep := mc.endpoint.Load(); ep != nil {
				addr = ep.Address
			}
			mc.nm.Logger.Logout("ManagedConnection: Closed session to %s", addr)
		}
		closeErr = (*connPtr).Close()
	}

	if donePtr := mc.bgDone.Load(); donePtr != nil {
		<-*donePtr
	}
	return closeErr
}

// -----------------------------------------------------------------------------

func (mc *ManagedConnection) syncAppConfig() {
	if mc.appConfig == nil || mc.appConfig.Config == nil {
		return
	}
	st := mc.appConfig.Status()
	if st.Mode == config.ConfigModeLocalOnly || st.RemoteSync == config.RemoteSyncDisabled {
		return
	}
	if err := mc.appConfig.Config.Sync(); err != nil && mc.nm != nil && mc.nm.Logger != nil {
		mc.nm.Logger.Debug("ManagedConnection: 3-strike AppConfig sync notice: %v", err)
	}
}

func (mc *ManagedConnection) dialOnce() (*Endpoint, error) {
	// safe:ignore — serializes network EstablishConnection I/O across concurrent callers.
	mc.dialMu.Lock()
	defer mc.dialMu.Unlock()

	if connPtr := mc.currentConn.Load(); connPtr != nil && *connPtr != nil {
		return mc.endpoint.Load(), nil
	}
	if mc.isClosing() {
		return nil, fmt.Errorf("connection closed")
	}

	ep := mc.currentEndpoint()
	if ep == nil {
		return nil, ErrNoConnection
	}
	if mc.nm == nil {
		return ep, ErrNoConnection
	}

	conn, err := mc.nm.EstablishConnection(ep)
	if err != nil {
		return ep, err
	}

	if mc.isClosing() {
		_ = conn.Close()
		return nil, fmt.Errorf("connection closed")
	}
	mc.resetReconnectWarnWindow()
	if mc.nm.Logger != nil {
		mc.nm.Logger.Logon("ManagedConnection: Connected to %s (profile=%s)", ep.Address, ep.Profile)
	}
	old := mc.currentConn.Swap(&conn)
	if old != nil && *old != nil {
		_ = (*old).Close()
	}
	if mc.isClosing() {
		if swapped := mc.currentConn.Swap(nil); swapped != nil && *swapped != nil {
			_ = (*swapped).Close()
		}
		return nil, fmt.Errorf("connection closed")
	}
	return ep, nil
}

func (mc *ManagedConnection) triggerBackgroundReconnect() {
	if mc.closed.Load() {
		return
	}
	if !mc.reconnectingBg.CompareAndSwap(false, true) {
		return
	}
	done := make(chan struct{})
	mc.bgDone.Store(&done)
	if mc.closed.Load() {
		close(done)
		mc.reconnectingBg.Store(false)
		return
	}
	limit := -1
	if mc.nm != nil {
		limit = mc.nm.MaxRetries
	}

	go func() {
		defer mc.reconnectingBg.Store(false)
		defer close(done)
		_ = mc.reconnectWithLimit(limit)
	}()
}

func (mc *ManagedConnection) reconnect() error {
	if mc.nm == nil {
		return ErrNoConnection
	}
	return mc.reconnectWithLimit(mc.nm.MaxRetries)
}

func (mc *ManagedConnection) reconnectWithLimit(maxRetries int) error {
	if mc.nm == nil {
		return ErrNoConnection
	}

	mc.loopMu.Lock()
	defer mc.loopMu.Unlock()

	nm := mc.nm
	var lastErr error

	for i := 0; (maxRetries == -1) || (i < maxRetries); i++ {
		if mc.isClosing() {
			return fmt.Errorf("connection closed")
		}

		attempt := i + 1
		ep, err := mc.dialOnce()
		if err == nil {
			return nil
		}
		if mc.isClosing() || (ep == nil && errors.Is(err, ErrNoConnection)) {
			return err
		}
		lastErr = err

		if nm.OnError != nil {
			nm.OnError(attempt, err, "NetworkManager", fmt.Sprintf("Failed to recover connection to %s", ep.Address))
		}

		if attempt%3 == 0 {
			mc.syncAppConfig()
		}

		if maxRetries != -1 && i+1 >= maxRetries {
			break
		}

		delay := nm.GetNextDelay(i)
		mc.logTransientConnectFailure(ep.Address, attempt, err, delay)

		select {
		case <-mc.closing:
			return fmt.Errorf("connection closed during retry sleep")
		case <-time.After(delay):
		}
	}

	addr := ""
	if ep := mc.currentEndpoint(); ep != nil {
		addr = ep.Address
	}
	if nm.Logger != nil {
		nm.Logger.Error("ManagedConnection: Reached max retries %d for %s (last error: %v)", maxRetries, addr, lastErr)
	}
	return fmt.Errorf("%w: reached max retries %d for %s (last error: %v)", ErrMaxRetriesReached, maxRetries, addr, lastErr)
}
