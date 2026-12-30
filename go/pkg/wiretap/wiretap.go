// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Provides a distinct, lock-free atomic switchable real-time transport telemetry
// wrapper ("WireTap") across safe-socket, gRPC, NATS, and HTTP/SSE connections.
// Aggregates inter-service connections and segregated information channels in
// memory with zero mutexes on the hot path, and periodically flushes snapshots
// to the web-interface topology hub.
//
// DATA FLOW:
// 1. Input: Transport wrappers (safe-socket hook, gRPC interceptors, NATS/HTTP wrappers).
// 2. Logic: Lock-free atomic.Bool check (`IsEnabled()`). When enabled, updates
//    lock-free sync.Map + atomic counters per (source, target, protocol) edge
//    and segregated channel (RPC method, NATS subject, safe-socket frame type).
// 3. Output: Snapshot []EdgeReport for local inspection and 2s debounced push
//    to web-interface (/api/v1/system/wiretap/ingest), syncing runtime toggle state.
//
// KEY PARAMETERS:
// - enabled: Lock-free atomic.Bool switch modifiable via config or runtime API.
// -----------------------------------------------------------------------------

package wiretap

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"

	safesocket "github.com/Bastien-Antigravity/safe-socket"
)

// -----------------------------------------------------------------------------
// Lock-Free Internal State
// -----------------------------------------------------------------------------

type edgeKey struct {
	source   string
	target   string
	protocol string
}

type safeSocketFramingKey struct {
	transport string
	profile   string
}

var (
	// enabled is the lock-free atomic switch for the entire WireTap subsystem.
	// Defaults to false (opt-in) until ConfigureFromConfig or SetEnabled(true) enables it.
	enabled atomic.Bool

	// localService stores the canonical service ID of the current process.
	localService atomic.Pointer[string]

	// instanceID stores the unique per-process reporter identity (<service>@<host>:<pid>:<nonce>).
	instanceID atomic.Pointer[string]

	// bootNonce is a per-process random hex suffix distinguishing rapid restarts on the same PID.
	bootNonce string

	// webHubURL stores the resolved http(s)://host:port of web-interface.
	webHubURL atomic.Pointer[string]

	// authToken stores the optional M2M bearer token sent on WireTap ingest POSTs.
	authToken atomic.Pointer[string]

	// edges stores observed local edges keyed by edgeKey{source, target, protocol} using lock-free reads.
	edges sync.Map

	// safeSocketFramingCache caches formatted "SafeSocket/<TRANSPORT> (<profile>)" strings.
	safeSocketFramingCache sync.Map

	// edgeCount tracks approximate local edge cardinality for MaxEdges enforcement.
	edgeCount atomic.Int64

	// portServiceMap maps "port" -> canonical capability name for peer identification.
	portServiceMap sync.Map

	// reporterMu coordinates deterministic reporterLoop startup, wakeup, and Shutdown().
	reporterMu      sync.Mutex
	reporterStopCh  chan struct{}
	reporterDoneCh  chan struct{}
	reporterWakeCh  chan struct{}
	reporterRunning bool

	// toggleMu serializes cold-path startup-window deadline and SetEnabled transitions.
	// Hot-path IsEnabled() and RecordEvent* remain strictly lock-free atomic loads.
	toggleMu          sync.Mutex
	startupDeadlineMs int64
	configuredEnabled bool

	// bootMono anchors monotonic millisecond timestamps for startup-window deadlines.
	bootMono = time.Now()

	// reporterLogger stores an optional injected logger for 60s-throttled push failure warnings.
	reporterLogger atomic.Pointer[logger.Logger]

	// sampleCounter provides lock-free power-of-two sampling state.
	sampleCounter atomic.Uint32

	// outgoingSeq increments monotonically for each reported IngestPayload.
	outgoingSeq atomic.Uint64
)

func init() {
	var nonceBytes [4]byte
	_, _ = rand.Read(nonceBytes[:])
	bootNonce = hex.EncodeToString(nonceBytes[:])

	defaultSvc := "unknown_service"
	localService.Store(&defaultSvc)
	defaultInst := buildInstanceID(defaultSvc)
	instanceID.Store(&defaultInst)
	safesocket.SetTelemetryHook(handleSafeSocketEvent)
	SetEnabled(false)
}

func buildInstanceID(serviceID string) string {
	host, err := os.Hostname()
	if err != nil || strings.TrimSpace(host) == "" {
		host = "local"
	}
	return fmt.Sprintf("%s@%s:%d:%s", serviceID, strings.TrimSpace(host), os.Getpid(), bootNonce)
}

// SetInstanceID overrides the per-process WireTap instance identifier.
func SetInstanceID(id string) {
	trimmed := strings.TrimSpace(id)
	if trimmed == "" {
		trimmed = buildInstanceID(GetLocalService())
	}
	instanceID.Store(&trimmed)
}

// GetInstanceID returns the unique per-process WireTap reporter identifier.
func GetInstanceID() string {
	if p := instanceID.Load(); p != nil && *p != "" {
		return *p
	}
	return buildInstanceID(GetLocalService())
}

// SetAuthToken atomically configures the optional M2M Bearer token for WireTap hub ingestion.
func SetAuthToken(token string) {
	trimmed := strings.TrimSpace(token)
	authToken.Store(&trimmed)
}

// GetAuthToken atomically returns the configured M2M Bearer token for WireTap hub ingestion.
func GetAuthToken() string {
	if p := authToken.Load(); p != nil {
		return *p
	}
	return ""
}

// ShouldSample returns true on 1-of-(mask+1) calls when mask is a (2^k - 1) bitmask,
// or always true when mask == 0.
func ShouldSample(mask uint32) bool {
	if mask == 0 {
		return true
	}
	return (sampleCounter.Add(1) & mask) == 0
}

// SetWebHubURL atomically updates the WireTap ingestion hub base URL (e.g. "http://127.0.0.1:5000").
func SetWebHubURL(url string) {
	trimmed := strings.TrimRight(strings.TrimSpace(url), "/")
	webHubURL.Store(&trimmed)
}

// GetWebHubURL atomically returns the configured WireTap ingestion hub base URL.
func GetWebHubURL() string {
	if p := webHubURL.Load(); p != nil {
		return *p
	}
	return ""
}

// -----------------------------------------------------------------------------
// Lock-Free Atomic Switch API
// -----------------------------------------------------------------------------

func nowMonoMs() int64 {
	return time.Since(bootMono).Milliseconds() + 1
}

func applyEnabledLocked(on bool) {
	enabled.Store(on)
	safesocket.SetTelemetryEnabled(on)
}

// SetEnabled atomically switches real-time connection tracking ON or OFF
// across both microservice-toolbox and the underlying safe-socket root library.
// Manual toggles cancel any pending startup discovery window expiry.
func SetEnabled(on bool) {
	toggleMu.Lock()
	startupDeadlineMs = 0
	applyEnabledLocked(on)
	toggleMu.Unlock()
}

// IsEnabled atomically returns whether real-time connection tracking is active.
// Zero mutexes are used.
func IsEnabled() bool {
	return enabled.Load()
}

// SetLocalService atomically sets the canonical service identifier for this process.
func SetLocalService(serviceName string) {
	normalized := NormalizeServiceID(serviceName)
	if normalized == "" {
		normalized = "unknown_service"
	}
	localService.Store(&normalized)
	nextInst := buildInstanceID(normalized)
	instanceID.Store(&nextInst)
}

// GetLocalService atomically reads the canonical service identifier for this process.
func GetLocalService() string {
	if p := localService.Load(); p != nil && *p != "" {
		return *p
	}
	return "unknown_service"
}

// -----------------------------------------------------------------------------
// Configuration & Safe-Socket Bridge Initialization
// -----------------------------------------------------------------------------

// SetLogger binds an optional 11-level Logger for 60s-throttled WireTap background reporter warnings.
func SetLogger(l logger.Logger) {
	if l == nil {
		reporterLogger.Store(nil)
		return
	}
	reporterLogger.Store(&l)
}

// Shutdown deterministically stops the background WireTap reporter goroutine if running.
func Shutdown() {
	reporterMu.Lock()
	if !reporterRunning {
		reporterMu.Unlock()
		return
	}
	stopCh := reporterStopCh
	doneCh := reporterDoneCh
	reporterRunning = false
	reporterStopCh = nil
	reporterDoneCh = nil
	reporterWakeCh = nil
	reporterMu.Unlock()

	if stopCh != nil {
		close(stopCh)
	}
	if doneCh != nil {
		<-doneCh
	}
}

func startReporterIfNeeded() {
	reporterMu.Lock()
	defer reporterMu.Unlock()
	if reporterRunning {
		if reporterWakeCh != nil {
			select {
			case reporterWakeCh <- struct{}{}:
			default:
			}
		}
		return
	}
	stopCh := make(chan struct{})
	doneCh := make(chan struct{})
	wakeCh := make(chan struct{}, 1)
	reporterStopCh = stopCh
	reporterDoneCh = doneCh
	reporterWakeCh = wakeCh
	reporterRunning = true
	go func() {
		defer close(doneCh)
		reporterLoop(stopCh, wakeCh)
	}()
}

// ConfigureFromConfig initializes WireTap from validated AppConfig, registers the lock-free
// safe-socket telemetry hook, populates the port-to-service lookup table from capabilities,
// and starts the background reporter loop.
func ConfigureFromConfig(serviceName string, appConfig *config.AppConfig) {
	ConfigureFromConfigWithLogger(serviceName, appConfig, nil)
}

// ConfigureFromConfigWithLogger initializes WireTap from validated AppConfig and binds
// an optional 11-level Logger for rate-limited background reporter diagnostics.
func ConfigureFromConfigWithLogger(serviceName string, appConfig *config.AppConfig, l logger.Logger) {
	if l != nil {
		SetLogger(l)
	} else if appConfig != nil && appConfig.Logger != nil {
		SetLogger(appConfig.Logger)
	}
	SetLocalService(serviceName)

	rawEnabled := appConfig.GetLocalString("wiretap_enabled")
	if rawEnabled == "" {
		rawEnabled = appConfig.Get("common", "wiretap_enabled")
	}
	targetEnabled := strings.EqualFold(strings.TrimSpace(rawEnabled), "true")

	effectiveWindowMs := DefaultStartupWindow.Milliseconds()
	if rawWin := strings.TrimSpace(appConfig.GetLocalString("wiretap_startup_window_ms")); rawWin != "" {
		if parsed, err := strconv.ParseInt(rawWin, 10, 64); err == nil && parsed >= 0 {
			effectiveWindowMs = parsed
		} else if lp := reporterLogger.Load(); lp != nil && *lp != nil {
			(*lp).Warning("WireTap: invalid local.wiretap_startup_window_ms %q; keeping default %dms", rawWin, effectiveWindowMs)
		}
	}

	for _, capName := range appConfig.Config.CapabilityNames() {
		normCap := NormalizeServiceID(capName)
		if addr, err := appConfig.GetListenAddr(capName); err == nil {
			registerAddrPort(addr, normCap)
		}
		if addr, err := appConfig.GetGRPCListenAddr(capName); err == nil {
			registerAddrPort(addr, normCap)
		}
		if addr, err := appConfig.GetRESTAddr(capName); err == nil {
			registerAddrPort(addr, normCap)
		}
	}

	if customHub := strings.TrimSpace(appConfig.GetLocalString("wiretap_hub_url")); customHub != "" {
		SetWebHubURL(customHub)
	} else if webAddr, err := appConfig.GetListenAddr("web_interface"); err == nil && webAddr != "" {
		trimmed := strings.TrimSpace(webAddr)
		if strings.HasPrefix(strings.ToLower(trimmed), "http://") || strings.HasPrefix(strings.ToLower(trimmed), "https://") {
			SetWebHubURL(trimmed)
		} else {
			SetWebHubURL("http://" + trimmed)
		}
	}

	rawToken := strings.TrimSpace(appConfig.GetLocalString("wiretap_token"))
	if rawToken == "" {
		rawToken = strings.TrimSpace(os.Getenv("BASTIEN_M2M_TOKEN"))
	}
	if rawToken != "" {
		if strings.HasPrefix(rawToken, "ENC(") && strings.HasSuffix(rawToken, ")") {
			if dec, decErr := appConfig.DecryptSecret(rawToken); decErr == nil && dec != "" {
				rawToken = dec
			} else {
				rawToken = ""
			}
		}
		if rawToken != "" {
			SetAuthToken(rawToken)
		}
	}

	safesocket.SetTelemetryHook(handleSafeSocketEvent)

	if GetLocalService() == "web_interface" {
		toggleMu.Lock()
		configuredEnabled = targetEnabled
		startupDeadlineMs = 0
		applyEnabledLocked(targetEnabled)
		toggleMu.Unlock()
	} else {
		toggleMu.Lock()
		configuredEnabled = targetEnabled
		if targetEnabled {
			startupDeadlineMs = 0
			applyEnabledLocked(true)
		} else if effectiveWindowMs > 0 {
			startupDeadlineMs = nowMonoMs() + effectiveWindowMs
			applyEnabledLocked(true)
		} else {
			startupDeadlineMs = 0
			applyEnabledLocked(false)
		}
		toggleMu.Unlock()
		startReporterIfNeeded()
	}
}

func cachedSafeSocketFraming(transport, profile string) string {
	k := safeSocketFramingKey{transport: transport, profile: profile}
	if val, ok := safeSocketFramingCache.Load(k); ok {
		return val.(string)
	}
	formatted := fmt.Sprintf("SafeSocket/%s (%s)", strings.ToUpper(transport), profile)
	actual, _ := safeSocketFramingCache.LoadOrStore(k, formatted)
	return actual.(string)
}

func handleSafeSocketEvent(ev safesocket.TelemetryEvent) {
	if !enabled.Load() {
		return
	}

	self := GetLocalService()
	peer := NormalizeServiceID(ev.PeerName)
	if peer == "" || peer == "unknown" || peer == "unknown_service" {
		peer = ResolveServiceByAddr(ev.RemoteAddr)
	}
	if peer == "" || peer == "unknown_service" {
		// If we are client dialing a known local port, RemoteAddr has the server port.
		// If we are server accepting a connection, LocalAddr has our server port.
		if ev.Role == "server" {
			peer = "safesocket_client"
		} else {
			peer = ResolveServiceByAddr(ev.LocalAddr)
			if peer == "" {
				peer = "safesocket_server"
			}
		}
	}
	if peer == "" || peer == self {
		return
	}

	source := self
	target := peer
	direction := "outbound"
	if ev.Role == "server" {
		source = peer
		target = self
		direction = "inbound"
	}

	category := "frame"
	if strings.HasSuffix(ev.Channel, ":heartbeat") {
		category = "heartbeat"
	} else if strings.HasSuffix(ev.Channel, ":lifecycle") {
		category = "lifecycle"
	}

	framing := cachedSafeSocketFraming(ev.Transport, ev.ProfileName)
	connDelta := int64(0)
	if ev.EventType == safesocket.TelemetryEventConnect || ev.EventType == safesocket.TelemetryEventAccept {
		connDelta = 1
	} else if ev.EventType == safesocket.TelemetryEventDisconnect {
		connDelta = -1
	}

	RecordEventWithConnDelta(
		source,
		target,
		"SAFESOCKET",
		framing,
		ev.Channel,
		category,
		direction,
		string(ev.EventType),
		ev.Bytes,
		0,
		ev.HasError,
		false,
		connDelta,
	)
}

// -----------------------------------------------------------------------------
// Lock-Free Hot-Path Event Recording
// -----------------------------------------------------------------------------

// RecordEvent records a transport interaction and its segregated channel metrics
// if and only if the atomic switch is enabled.
func RecordEvent(
	source string,
	target string,
	protocol string,
	framing string,
	channel string,
	category string,
	direction string,
	payloadSummary string,
	bytesCount int,
	latencyMs float64,
	isErr bool,
	isExternal bool,
) {
	RecordEventWithConnDelta(
		source,
		target,
		protocol,
		framing,
		channel,
		category,
		direction,
		payloadSummary,
		bytesCount,
		latencyMs,
		isErr,
		isExternal,
		0,
	)
}

// RecordEventWithConnDelta records an event and atomically adjusts the active connection counter.
func RecordEventWithConnDelta(
	source string,
	target string,
	protocol string,
	framing string,
	channel string,
	category string,
	direction string,
	payloadSummary string,
	bytesCount int,
	latencyMs float64,
	isErr bool,
	isExternal bool,
	connDelta int64,
) {
	if !enabled.Load() {
		return
	}

	srcNorm := NormalizeServiceID(source)
	tgtNorm := NormalizeServiceID(target)
	if srcNorm == "" || tgtNorm == "" {
		return
	}
	protoUpper := normalizeProtoUpper(protocol)
	if channel == "" {
		channel = strings.ToLower(protoUpper) + ":default"
	}
	if category == "" {
		category = "data"
	}
	if direction == "" {
		direction = "outbound"
	}

	key := edgeKey{source: srcNorm, target: tgtNorm, protocol: protoUpper}
	nowMs := time.Now().UnixMilli()

	if framing == "" {
		framing = "raw"
	}

	var edge *atomicEdgeEntry
	if val, ok := edges.Load(key); ok {
		edge = val.(*atomicEdgeEntry)
		if framing != "" && framing != "raw" {
			if cur := edge.framing.Load(); cur == nil || *cur != framing {
				fCopy := framing
				edge.framing.Store(&fCopy)
			}
		}
	} else {
		if !tryReserveEdgeSlot() {
			return
		}
		fCopy := framing
		newEdge := &atomicEdgeEntry{
			source:   srcNorm,
			target:   tgtNorm,
			protocol: protoUpper,
		}
		newEdge.framing.Store(&fCopy)
		actual, loaded := edges.LoadOrStore(key, newEdge)
		edge = actual.(*atomicEdgeEntry)
		if loaded {
			// Another goroutine inserted key concurrently; release our reserved slot.
			edgeCount.Add(-1)
			if framing != "" && framing != "raw" {
				if cur := edge.framing.Load(); cur == nil || *cur != framing {
					fUpdate := framing
					edge.framing.Store(&fUpdate)
				}
			}
		}
	}
	if isExternal {
		edge.isExternal.Store(true)
	}
	if connDelta != 0 {
		newCount := edge.activeConns.Add(connDelta)
		if newCount < 0 {
			edge.activeConns.Store(0)
		}
	} else if edge.activeConns.Load() == 0 {
		edge.activeConns.Store(1)
	}

	edge.totalFrames.Add(1)
	if bytesCount > 0 {
		edge.totalBytes.Add(uint64(bytesCount))
	}
	if isErr {
		edge.totalErrors.Add(1)
	}
	edge.lastSeenMs.Store(nowMs)

	// Segregated channel entry update (lock-free, bounded by MaxChannelsPerEdge)
	var chEntry *atomicChannelEntry
	if cVal, ok := edge.channels.Load(channel); ok {
		chEntry = cVal.(*atomicChannelEntry)
	} else {
		targetChName := channel
		if edge.channelCount.Load() >= MaxChannelsPerEdge {
			targetChName = OverflowChannelName
			if ovVal, ovOk := edge.channels.Load(targetChName); ovOk {
				chEntry = ovVal.(*atomicChannelEntry)
			}
		}
		if chEntry == nil {
			newCh := &atomicChannelEntry{
				channel:   targetChName,
				category:  category,
				direction: direction,
			}
			actualCh, loaded := edge.channels.LoadOrStore(targetChName, newCh)
			chEntry = actualCh.(*atomicChannelEntry)
			if !loaded {
				edge.channelCount.Add(1)
			}
		}
	}

	chEntry.frames.Add(1)
	if bytesCount > 0 {
		chEntry.bytes.Add(uint64(bytesCount))
	}
	if isErr {
		chEntry.errors.Add(1)
	}
	if latencyMs > 0 {
		chEntry.totalLatUs.Add(uint64(latencyMs * 1000.0))
		chEntry.latSamples.Add(1)
	}
	chEntry.lastSeenMs.Store(nowMs)
	if payloadSummary != "" {
		pSan := SanitizePayloadSummary(payloadSummary)
		if cur := chEntry.lastPayload.Load(); cur == nil || *cur != pSan {
			pCopy := pSan
			chEntry.lastPayload.Store(&pCopy)
		}
	}
}

func normalizeProtoUpper(raw string) string {
	switch raw {
	case "SAFESOCKET", "GRPC", "NATS", "HTTP", "HTTPS", "TCP", "SSE", "SQL", "UDP", "RUDP", "SHM":
		return raw
	case "":
		return "TCP"
	}
	upper := strings.ToUpper(strings.TrimSpace(raw))
	if upper == "" {
		return "TCP"
	}
	return upper
}
