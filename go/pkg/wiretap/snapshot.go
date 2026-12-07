// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Provides WireTap point-in-time snapshot extraction, remote edge ingestion merging,
// periodic hub reporting loop, and canonical service/address normalization helpers.
//
// DATA FLOW:
// 1. Input: Observed atomic edge maps, incoming remote EdgeReports, and host:port strings.
// 2. Logic: Materializes sorted snapshots, merges remote batches, and flushes to web-interface.
// 3. Output: Deterministic []EdgeReport slices and canonical normalized mesh service IDs.
//
// KEY PARAMETERS:
// - incoming: Remote []EdgeReport slice merged into the hub topology table.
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
	"time"
)

// -----------------------------------------------------------------------------

// Snapshot returns a point-in-time slice of all observed EdgeReports and their
// segregated channels.
func Snapshot() []EdgeReport {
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

// MergeRemoteSnapshot merges an EdgeReport batch pushed from a remote microservice
// into the local WireTap hub store (used by web-interface).
func MergeRemoteSnapshot(incoming []EdgeReport) {
	if !enabled.Load() {
		return
	}
	nowMs := time.Now().UnixMilli()

	for _, rep := range incoming {
		srcNorm := NormalizeServiceID(rep.Source)
		tgtNorm := NormalizeServiceID(rep.Target)
		protoUpper := strings.ToUpper(strings.TrimSpace(rep.Protocol))
		if srcNorm == "" || tgtNorm == "" || protoUpper == "" {
			continue
		}

		edgeKey := srcNorm + "|" + tgtNorm + "|" + protoUpper
		var edge *atomicEdgeEntry
		if val, ok := edges.Load(edgeKey); ok {
			edge = val.(*atomicEdgeEntry)
		} else {
			newEdge := &atomicEdgeEntry{
				source:   srcNorm,
				target:   tgtNorm,
				protocol: protoUpper,
			}
			actual, _ := edges.LoadOrStore(edgeKey, newEdge)
			edge = actual.(*atomicEdgeEntry)
		}

		if rep.Framing != "" {
			fCopy := rep.Framing
			edge.framing.Store(&fCopy)
		}
		if rep.IsExternal {
			edge.isExternal.Store(true)
		}
		if rep.ActiveConns > 0 {
			edge.activeConns.Store(rep.ActiveConns)
		}
		if rep.TotalFrames > edge.totalFrames.Load() {
			edge.totalFrames.Store(rep.TotalFrames)
		}
		if rep.TotalBytes >= edge.totalBytes.Load() {
			edge.totalBytes.Store(rep.TotalBytes)
		}
		edge.totalErrors.Store(rep.TotalErrors)
		edge.lastSeenMs.Store(nowMs)

		for _, ch := range rep.Channels {
			if ch.Channel == "" {
				continue
			}
			var chEntry *atomicChannelEntry
			if cVal, ok := edge.channels.Load(ch.Channel); ok {
				chEntry = cVal.(*atomicChannelEntry)
			} else {
				newCh := &atomicChannelEntry{
					channel:   ch.Channel,
					category:  ch.Category,
					direction: ch.Direction,
				}
				actualCh, _ := edge.channels.LoadOrStore(ch.Channel, newCh)
				chEntry = actualCh.(*atomicChannelEntry)
			}
			if ch.Frames >= chEntry.frames.Load() {
				chEntry.frames.Store(ch.Frames)
			}
			if ch.Bytes >= chEntry.bytes.Load() {
				chEntry.bytes.Store(ch.Bytes)
			}
			chEntry.errors.Store(ch.Errors)
			if ch.AvgLatMs > 0 {
				chEntry.totalLatUs.Store(uint64(ch.AvgLatMs * 1000.0))
				chEntry.latSamples.Store(1)
			}
			chEntry.lastSeenMs.Store(nowMs)
			if ch.LastPayload != "" {
				pCopy := SanitizePayloadSummary(ch.LastPayload)
				chEntry.lastPayload.Store(&pCopy)
			}
		}
	}
}

// -----------------------------------------------------------------------------

// Reset clears all accumulated edges and channels (useful for tests or manual reset).
func Reset() {
	edges.Range(func(key, _ any) bool {
		edges.Delete(key)
		return true
	})
}

// -----------------------------------------------------------------------------

func reporterLoop() {
	client := &http.Client{Timeout: 1500 * time.Millisecond}
	ticker := time.NewTicker(2 * time.Second)
	defer ticker.Stop()

	for range ticker.C {
		hubPtr := webHubURL.Load()
		if hubPtr == nil || *hubPtr == "" {
			continue
		}

		var currentEdges []EdgeReport
		if enabled.Load() {
			currentEdges = Snapshot()
		}

		payload := IngestPayload{
			Reporter:  GetLocalService(),
			Timestamp: time.Now().UTC().Format(time.RFC3339),
			Enabled:   enabled.Load(),
			Edges:     currentEdges,
		}

		body, err := json.Marshal(payload)
		if err != nil {
			continue
		}

		resp, err := client.Post(*hubPtr+"/api/v1/system/wiretap/ingest", "application/json", bytes.NewReader(body))
		if err != nil {
			continue
		}

		var ingestResp IngestResponse
		if err := json.NewDecoder(resp.Body).Decode(&ingestResp); err == nil && ingestResp.Status != "" {
			if ingestResp.Enabled != enabled.Load() {
				SetEnabled(ingestResp.Enabled)
			}
		}
		_ = resp.Body.Close()
	}
}

// -----------------------------------------------------------------------------

// NormalizeServiceID converts arbitrary service/component names into canonical mesh IDs.
func NormalizeServiceID(raw string) string {
	s := strings.TrimSpace(strings.ToLower(raw))
	s = strings.ReplaceAll(s, "-", "_")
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
