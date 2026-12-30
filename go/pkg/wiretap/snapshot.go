// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Provides WireTap point-in-time snapshot extraction, per-reporter remote edge
// aggregation with TTL eviction, periodic hub reporting loop with M2M auth,
// and canonical service/address normalization helpers.
//
// DATA FLOW:
// 1. Input: Observed local atomic edge maps, incoming remote IngestPayloads, and host:port strings.
// 2. Logic: Stores isolated per-reporter snapshots with TTL expiration, aggregates
//    local + live remote snapshots accurately across restarts and ActiveConns == 0,
//    and flushes to web-interface with optional M2M Bearer authentication.
// 3. Output: Deterministic []EdgeReport slices and canonical normalized mesh service IDs.
//
// KEY PARAMETERS:
// - remoteReporters: Per-reporter isolated snapshot store keyed by reporter ID.
// - reporterTTLMs: Expiration window for stale remote reporters (default 15s).
// -----------------------------------------------------------------------------

package wiretap

import (
	"bytes"
	"encoding/json"
	"net"
	"net/http"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// -----------------------------------------------------------------------------

type remoteReporterState struct {
	lastSeenMs    int64
	lastSeq       uint64
	lastTimestamp string
	edges         []EdgeReport
}

var (
	remoteReportersMu sync.RWMutex
	remoteReporters   = make(map[string]remoteReporterState)
	reporterTTLMs     atomic.Int64

	reporterLastSuccessMs  atomic.Int64
	reporterLastErrorMs    atomic.Int64
	reporterDroppedReports atomic.Uint64
	reporterLastLatencyMs  atomic.Int64
)

// GetReporterHealth returns atomic health metrics for the background WireTap reporter.
func GetReporterHealth() ReporterHealth {
	return ReporterHealth{
		LastSuccessMs:  reporterLastSuccessMs.Load(),
		LastErrorMs:    reporterLastErrorMs.Load(),
		DroppedReports: reporterDroppedReports.Load(),
		LastLatencyMs:  reporterLastLatencyMs.Load(),
	}
}

// tryReserveEdgeSlot atomically reserves one local edge slot under MaxEdges via CAS,
// evicting the oldest inactive edge when at capacity.
func tryReserveEdgeSlot() bool {
	for {
		cur := edgeCount.Load()
		if cur >= MaxEdges {
			if !evictOldestInactiveEdge() {
				return false
			}
			continue
		}
		if edgeCount.CompareAndSwap(cur, cur+1) {
			return true
		}
	}
}

func init() {
	reporterTTLMs.Store(DefaultReporterTTL.Milliseconds())
}

// SetReporterTTL configures the expiration window for remote reporter snapshots.
// Setting d <= 0 disables TTL expiration.
func SetReporterTTL(d time.Duration) {
	if d <= 0 {
		reporterTTLMs.Store(0)
		return
	}
	reporterTTLMs.Store(d.Milliseconds())
}

// evictOldestInactiveEdge removes one inactive edge (activeConns == 0) with the
// oldest lastSeenMs to keep local edge cardinality bounded by MaxEdges.
func evictOldestInactiveEdge() bool {
	var oldestKey any
	var oldestMs int64 = 1<<62 - 1
	found := false

	edges.Range(func(key, value any) bool {
		edge := value.(*atomicEdgeEntry)
		if edge.activeConns.Load() == 0 {
			ms := edge.lastSeenMs.Load()
			if !found || ms < oldestMs {
				found = true
				oldestMs = ms
				oldestKey = key
			}
		}
		return true
	})

	if found {
		if _, loaded := edges.LoadAndDelete(oldestKey); loaded {
			edgeCount.Add(-1)
		}
		return true
	}
	return false
}

// -----------------------------------------------------------------------------

func localEdgesSnapshot() []EdgeReport {
	var reports []EdgeReport

	edges.Range(func(_, value any) bool {
		edge := value.(*atomicEdgeEntry)
		framing := ""
		if fp := edge.framing.Load(); fp != nil {
			framing = *fp
		}

		var chList []ChannelMetric
		edge.channels.Range(func(_, cVal any) bool {
			ce := cVal.(*atomicChannelEntry)
			avgLat := 0.0
			if samples := ce.latSamples.Load(); samples > 0 {
				avgLat = float64(ce.totalLatUs.Load()) / (1000.0 * float64(samples))
			}
			lastPayload := ""
			if lp := ce.lastPayload.Load(); lp != nil {
				lastPayload = *lp
			}
			lastSeen := ""
			if ms := ce.lastSeenMs.Load(); ms > 0 {
				lastSeen = time.UnixMilli(ms).UTC().Format(time.RFC3339)
			}
			chList = append(chList, ChannelMetric{
				Channel:     ce.channel,
				Category:    ce.category,
				Direction:   ce.direction,
				Frames:      ce.frames.Load(),
				Bytes:       ce.bytes.Load(),
				Errors:      ce.errors.Load(),
				AvgLatMs:    avgLat,
				LastSeenIso: lastSeen,
				LastPayload: lastPayload,
			})
			return true
		})

		sort.Slice(chList, func(i, j int) bool {
			return chList[i].Channel < chList[j].Channel
		})

		lastSeenEdge := ""
		if ms := edge.lastSeenMs.Load(); ms > 0 {
			lastSeenEdge = time.UnixMilli(ms).UTC().Format(time.RFC3339)
		}

		reports = append(reports, EdgeReport{
			Source:      edge.source,
			Target:      edge.target,
			Protocol:    edge.protocol,
			Framing:     framing,
			ActiveConns: edge.activeConns.Load(),
			TotalFrames: edge.totalFrames.Load(),
			TotalBytes:  edge.totalBytes.Load(),
			TotalErrors: edge.totalErrors.Load(),
			LastSeenIso: lastSeenEdge,
			IsExternal:  edge.isExternal.Load(),
			Channels:    chList,
		})
		return true
	})

	return reports
}

// Snapshot returns a point-in-time slice combining locally observed edges and
// all live (non-expired) per-reporter remote snapshots.
func Snapshot() []EdgeReport {
	type chAccum struct {
		metric    ChannelMetric
		latWeight uint64
		latSum    float64
	}
	type edgeAccum struct {
		report   EdgeReport
		channels map[string]*chAccum
	}

	merged := make(map[string]*edgeAccum)
	mergeBatch := func(batch []EdgeReport) {
		for _, rep := range batch {
			key := rep.Source + "|" + rep.Target + "|" + rep.Protocol
			acc, ok := merged[key]
			if !ok {
				acc = &edgeAccum{
					report: EdgeReport{
						Source:      rep.Source,
						Target:      rep.Target,
						Protocol:    rep.Protocol,
						Framing:     rep.Framing,
						ActiveConns: 0,
						LastSeenIso: rep.LastSeenIso,
						IsExternal:  rep.IsExternal,
					},
					channels: make(map[string]*chAccum),
				}
				merged[key] = acc
			}
			if rep.Framing != "" && (acc.report.Framing == "" || acc.report.Framing == "raw") {
				acc.report.Framing = rep.Framing
			}
			if rep.IsExternal {
				acc.report.IsExternal = true
			}
			if rep.ActiveConns > 0 {
				acc.report.ActiveConns += rep.ActiveConns
			}
			acc.report.TotalFrames += rep.TotalFrames
			acc.report.TotalBytes += rep.TotalBytes
			acc.report.TotalErrors += rep.TotalErrors
			if rep.LastSeenIso > acc.report.LastSeenIso {
				acc.report.LastSeenIso = rep.LastSeenIso
			}

			for _, ch := range rep.Channels {
				chName := ch.Channel
				if chName == "" {
					continue
				}
				cAcc, exists := acc.channels[chName]
				if !exists {
					nonOverflow := len(acc.channels)
					if _, hasOverflow := acc.channels[OverflowChannelName]; hasOverflow {
						nonOverflow--
					}
					if chName != OverflowChannelName && nonOverflow >= MaxChannelsPerEdge {
						chName = OverflowChannelName
						cAcc, exists = acc.channels[chName]
					}
					if !exists {
						cAcc = &chAccum{
							metric: ChannelMetric{
								Channel:     chName,
								Category:    ch.Category,
								Direction:   ch.Direction,
								LastSeenIso: ch.LastSeenIso,
								LastPayload: ch.LastPayload,
							},
						}
						acc.channels[chName] = cAcc
					}
				}
				cAcc.metric.Frames += ch.Frames
				cAcc.metric.Bytes += ch.Bytes
				cAcc.metric.Errors += ch.Errors
				if ch.AvgLatMs > 0 {
					w := ch.Frames
					if w == 0 {
						w = 1
					}
					cAcc.latSum += ch.AvgLatMs * float64(w)
					cAcc.latWeight += w
				}
				if ch.LastSeenIso >= cAcc.metric.LastSeenIso {
					if ch.LastSeenIso != "" {
						cAcc.metric.LastSeenIso = ch.LastSeenIso
					}
					if ch.LastPayload != "" {
						cAcc.metric.LastPayload = ch.LastPayload
					}
				}
			}
		}
	}

	mergeBatch(localEdgesSnapshot())

	nowMs := time.Now().UnixMilli()
	ttlMs := reporterTTLMs.Load()

	remoteReportersMu.RLock()
	for _, state := range remoteReporters {
		if ttlMs > 0 && nowMs-state.lastSeenMs > ttlMs {
			continue
		}
		mergeBatch(state.edges)
	}
	remoteReportersMu.RUnlock()

	reports := make([]EdgeReport, 0, len(merged))
	for _, acc := range merged {
		chList := make([]ChannelMetric, 0, len(acc.channels))
		for _, cAcc := range acc.channels {
			if cAcc.latWeight > 0 {
				cAcc.metric.AvgLatMs = cAcc.latSum / float64(cAcc.latWeight)
			}
			chList = append(chList, cAcc.metric)
		}
		sort.Slice(chList, func(i, j int) bool {
			return chList[i].Channel < chList[j].Channel
		})
		acc.report.Channels = chList
		reports = append(reports, acc.report)
	}

	sort.Slice(reports, func(i, j int) bool {
		if reports[i].Source != reports[j].Source {
			return reports[i].Source < reports[j].Source
		}
		if reports[i].Target != reports[j].Target {
			return reports[i].Target < reports[j].Target
		}
		return reports[i].Protocol < reports[j].Protocol
	})

	return reports
}

// -----------------------------------------------------------------------------

func normalizeRemoteEdges(incoming []EdgeReport, nowMs int64) []EdgeReport {
	nowIso := time.UnixMilli(nowMs).UTC().Format(time.RFC3339)

	normalized := make([]EdgeReport, 0, len(incoming))
	for _, rep := range incoming {
		if len(normalized) >= MaxEdges {
			break
		}
		srcNorm := NormalizeServiceID(rep.Source)
		tgtNorm := NormalizeServiceID(rep.Target)
		protoUpper := strings.ToUpper(strings.TrimSpace(rep.Protocol))
		if srcNorm == "" || tgtNorm == "" || protoUpper == "" {
			continue
		}
		framing := rep.Framing
		if framing == "" {
			framing = "raw"
		}
		activeConns := rep.ActiveConns
		if activeConns < 0 {
			activeConns = 0
		}
		edgeLastSeen := rep.LastSeenIso
		if edgeLastSeen == "" {
			edgeLastSeen = nowIso
		}

		chMap := make(map[string]ChannelMetric)
		for _, ch := range rep.Channels {
			chName := ch.Channel
			if chName == "" {
				continue
			}
			if _, exists := chMap[chName]; !exists && len(chMap) >= MaxChannelsPerEdge {
				chName = OverflowChannelName
			}
			sanitizedPayload := ""
			if ch.LastPayload != "" {
				sanitizedPayload = SanitizePayloadSummary(ch.LastPayload)
			}
			chLastSeen := ch.LastSeenIso
			if chLastSeen == "" {
				chLastSeen = nowIso
			}
			if existing, exists := chMap[chName]; exists {
				existing.Frames += ch.Frames
				existing.Bytes += ch.Bytes
				existing.Errors += ch.Errors
				if ch.AvgLatMs > 0 {
					existing.AvgLatMs = ch.AvgLatMs
				}
				existing.LastSeenIso = chLastSeen
				if sanitizedPayload != "" {
					existing.LastPayload = sanitizedPayload
				}
				chMap[chName] = existing
			} else {
				chMap[chName] = ChannelMetric{
					Channel:     chName,
					Category:    ch.Category,
					Direction:   ch.Direction,
					Frames:      ch.Frames,
					Bytes:       ch.Bytes,
					Errors:      ch.Errors,
					AvgLatMs:    ch.AvgLatMs,
					LastSeenIso: chLastSeen,
					LastPayload: sanitizedPayload,
				}
			}
		}

		chList := make([]ChannelMetric, 0, len(chMap))
		for _, cm := range chMap {
			chList = append(chList, cm)
		}
		sort.Slice(chList, func(i, j int) bool {
			return chList[i].Channel < chList[j].Channel
		})

		normalized = append(normalized, EdgeReport{
			Source:      srcNorm,
			Target:      tgtNorm,
			Protocol:    protoUpper,
			Framing:     framing,
			ActiveConns: activeConns,
			TotalFrames: rep.TotalFrames,
			TotalBytes:  rep.TotalBytes,
			TotalErrors: rep.TotalErrors,
			LastSeenIso: edgeLastSeen,
			IsExternal:  rep.IsExternal,
			Channels:    chList,
		})
	}
	return normalized
}

// MergeRemotePayload stores/replaces the authoritative snapshot for a single reporting
// process instance. Keys per unique instance_id (falling back to service_id / reporter),
// enforces MaxReporters eviction, and handles multi-instance summation, restarts, and ActiveConns == 0.
func MergeRemotePayload(payload IngestPayload) {
	if !enabled.Load() {
		return
	}
	logicalService := NormalizeServiceID(payload.ServiceID)
	if logicalService == "" {
		logicalService = NormalizeServiceID(payload.Reporter)
	}
	instanceKey := strings.TrimSpace(payload.InstanceID)
	if instanceKey == "" {
		instanceKey = logicalService
	}
	if instanceKey == "" {
		instanceKey = "_legacy_remote"
	}

	nowMs := time.Now().UnixMilli()
	edgesInput := payload.Edges
	if logicalService != "" {
		edgesInput = make([]EdgeReport, len(payload.Edges))
		copy(edgesInput, payload.Edges)
		for i := range edgesInput {
			if strings.TrimSpace(edgesInput[i].Source) == "" {
				edgesInput[i].Source = logicalService
			}
		}
	}
	normalized := normalizeRemoteEdges(edgesInput, nowMs)

	ttlMs := reporterTTLMs.Load()
	remoteReportersMu.Lock()
	if ttlMs > 0 {
		for repID, st := range remoteReporters {
			if nowMs-st.lastSeenMs > ttlMs {
				delete(remoteReporters, repID)
			}
		}
	}
	if existing, exists := remoteReporters[instanceKey]; exists {
		if payload.Seq > 0 && existing.lastSeq > 0 && payload.Seq < existing.lastSeq {
			remoteReportersMu.Unlock()
			return
		}
		if payload.Seq == 0 && existing.lastSeq == 0 &&
			payload.Timestamp != "" && existing.lastTimestamp != "" &&
			payload.Timestamp < existing.lastTimestamp {
			remoteReportersMu.Unlock()
			return
		}
	}
	if _, exists := remoteReporters[instanceKey]; !exists && len(remoteReporters) >= MaxReporters {
		var oldestKey string
		var oldestMs int64 = 1<<62 - 1
		found := false
		for repID, st := range remoteReporters {
			if !found || st.lastSeenMs < oldestMs {
				found = true
				oldestMs = st.lastSeenMs
				oldestKey = repID
			}
		}
		if found {
			delete(remoteReporters, oldestKey)
		}
	}
	remoteReporters[instanceKey] = remoteReporterState{
		lastSeenMs:    nowMs,
		lastSeq:       payload.Seq,
		lastTimestamp: payload.Timestamp,
		edges:         normalized,
	}
	remoteReportersMu.Unlock()
}

// MergeRemoteSnapshot merges an EdgeReport batch pushed from an anonymous remote caller
// into the "_legacy_remote" bucket, upserting each edge key faithfully (including ActiveConns == 0)
// without wiping unrelated edges pushed in separate legacy calls.
func MergeRemoteSnapshot(incoming []EdgeReport) {
	if !enabled.Load() {
		return
	}
	nowMs := time.Now().UnixMilli()
	normalized := normalizeRemoteEdges(incoming, nowMs)

	remoteReportersMu.Lock()
	existing := remoteReporters["_legacy_remote"]
	byKey := make(map[string]EdgeReport, len(existing.edges)+len(normalized))
	for _, e := range existing.edges {
		byKey[e.Source+"|"+e.Target+"|"+e.Protocol] = e
	}
	for _, e := range normalized {
		byKey[e.Source+"|"+e.Target+"|"+e.Protocol] = e
	}
	merged := make([]EdgeReport, 0, len(byKey))
	for _, e := range byKey {
		if len(merged) >= MaxEdges {
			break
		}
		merged = append(merged, e)
	}
	remoteReporters["_legacy_remote"] = remoteReporterState{
		lastSeenMs: nowMs,
		edges:      merged,
	}
	remoteReportersMu.Unlock()
}

// -----------------------------------------------------------------------------

// Reset clears all accumulated local edges and remote reporter snapshots.
func Reset() {
	edges.Range(func(key, _ any) bool {
		edges.Delete(key)
		return true
	})
	edgeCount.Store(0)

	remoteReportersMu.Lock()
	clear(remoteReporters)
	remoteReportersMu.Unlock()
}

// -----------------------------------------------------------------------------

const reporterWarnInterval = 60 * time.Second

func logReporterPushWarning(lastWarn *time.Time, reason string) {
	now := time.Now()
	if !lastWarn.IsZero() && now.Sub(*lastWarn) < reporterWarnInterval {
		return
	}
	*lastWarn = now
	if lp := reporterLogger.Load(); lp != nil && *lp != nil {
		(*lp).Warning("WireTap: background telemetry push failed (%s); dropped_reports=%d", reason, reporterDroppedReports.Load())
	}
}

func maybeExpireStartupWindow() {
	toggleMu.Lock()
	if startupDeadlineMs > 0 && nowMonoMs() >= startupDeadlineMs {
		startupDeadlineMs = 0
		applyEnabledLocked(configuredEnabled)
	}
	toggleMu.Unlock()
}

func nextReporterWaitDuration() time.Duration {
	const defaultInterval = 2 * time.Second
	toggleMu.Lock()
	deadline := startupDeadlineMs
	toggleMu.Unlock()
	if deadline <= 0 {
		return defaultInterval
	}
	remMs := deadline - nowMonoMs()
	if remMs <= 0 {
		return 10 * time.Millisecond
	}
	rem := time.Duration(remMs) * time.Millisecond
	if rem < defaultInterval {
		if rem < 20*time.Millisecond {
			return 20 * time.Millisecond
		}
		return rem
	}
	return defaultInterval
}

func reporterLoop(stopCh <-chan struct{}, wakeCh <-chan struct{}) {
	client := &http.Client{Timeout: 1500 * time.Millisecond}
	var lastWarn time.Time

	for {
		timer := time.NewTimer(nextReporterWaitDuration())
		select {
		case <-stopCh:
			timer.Stop()
			return
		case <-wakeCh:
			timer.Stop()
			continue
		case <-timer.C:
		}
		hubPtr := webHubURL.Load()
		if hubPtr == nil || *hubPtr == "" {
			maybeExpireStartupWindow()
			continue
		}

		var currentEdges []EdgeReport
		if enabled.Load() {
			currentEdges = localEdgesSnapshot()
		}

		svcID := GetLocalService()
		payload := IngestPayload{
			Reporter:   svcID,
			ServiceID:  svcID,
			InstanceID: GetInstanceID(),
			Seq:        outgoingSeq.Add(1),
			Timestamp:  time.Now().UTC().Format(time.RFC3339),
			Enabled:    enabled.Load(),
			Edges:      currentEdges,
		}

		body, err := json.Marshal(payload)
		if err != nil {
			reporterDroppedReports.Add(1)
			reporterLastErrorMs.Store(time.Now().UnixMilli())
			logReporterPushWarning(&lastWarn, err.Error())
			maybeExpireStartupWindow()
			continue
		}

		req, err := http.NewRequest(http.MethodPost, *hubPtr+"/api/v1/system/wiretap/ingest", bytes.NewReader(body))
		if err != nil {
			reporterDroppedReports.Add(1)
			reporterLastErrorMs.Store(time.Now().UnixMilli())
			logReporterPushWarning(&lastWarn, err.Error())
			maybeExpireStartupWindow()
			continue
		}
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("X-Bastien-Service", svcID)
		if tok := GetAuthToken(); tok != "" {
			req.Header.Set("Authorization", "Bearer "+tok)
		}

		start := time.Now()
		resp, err := client.Do(req)
		if err != nil {
			reporterDroppedReports.Add(1)
			reporterLastErrorMs.Store(time.Now().UnixMilli())
			logReporterPushWarning(&lastWarn, err.Error())
			maybeExpireStartupWindow()
			continue
		}
		reporterLastLatencyMs.Store(time.Since(start).Milliseconds())
		if resp.StatusCode >= 200 && resp.StatusCode < 300 {
			reporterLastSuccessMs.Store(time.Now().UnixMilli())
		} else {
			reporterDroppedReports.Add(1)
			reporterLastErrorMs.Store(time.Now().UnixMilli())
			logReporterPushWarning(&lastWarn, "HTTP "+strconv.Itoa(resp.StatusCode))
		}

		var ingestResp IngestResponse
		syncedFromHub := false
		if err := json.NewDecoder(resp.Body).Decode(&ingestResp); err == nil && ingestResp.Status != "" {
			syncedFromHub = true
			SetEnabled(ingestResp.Enabled)
		}
		_ = resp.Body.Close()

		if !syncedFromHub {
			maybeExpireStartupWindow()
		}
	}
}

// -----------------------------------------------------------------------------

// NormalizeServiceID converts arbitrary service/component names into canonical mesh IDs.
// Fast-path avoids heap allocations when input is already trimmed lowercase ASCII without '-'.
func NormalizeServiceID(raw string) string {
	if raw == "" {
		return ""
	}
	needsTransform := false
	for i := 0; i < len(raw); i++ {
		c := raw[i]
		if c == '-' || (c >= 'A' && c <= 'Z') || c <= ' ' || c > 0x7E {
			needsTransform = true
			break
		}
	}
	s := raw
	if needsTransform {
		s = strings.TrimSpace(strings.ToLower(raw))
		s = strings.ReplaceAll(s, "-", "_")
	}
	switch s {
	case "09_rag_engine", "rag_service", "obsidian_rag":
		return "rag_engine"
	case "08_squad_agent", "squad_agent":
		return "agent_squad"
	case "nats_server", "nats_broker":
		return "nats"
	case "postgres", "postgresql", "timescaledb":
		return "timescale_db"
	case "vector_db":
		return "chromadb"
	}
	return s
}

// -----------------------------------------------------------------------------

// ResolveServiceByAddr inspects a "host:port" address and resolves the canonical service ID.
func ResolveServiceByAddr(addr string) string {
	_, port := splitHostPortSafe(addr)
	if port == "" {
		return ""
	}
	if val, ok := portServiceMap.Load(port); ok {
		return val.(string)
	}
	return ""
}

// -----------------------------------------------------------------------------

func registerAddrPort(addr string, serviceID string) {
	_, port := splitHostPortSafe(addr)
	if port != "" && serviceID != "" {
		portServiceMap.Store(port, serviceID)
	}
}

// -----------------------------------------------------------------------------

func splitHostPortSafe(addr string) (string, string) {
	addr = strings.TrimSpace(addr)
	if addr == "" {
		return "", ""
	}
	if h, p, err := net.SplitHostPort(addr); err == nil {
		return h, p
	}
	if idx := strings.LastIndex(addr, ":"); idx != -1 {
		portCandidate := addr[idx+1:]
		if _, err := strconv.Atoi(portCandidate); err == nil {
			return addr[:idx], portCandidate
		}
	}
	return addr, ""
}
