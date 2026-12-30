package spec

/*
ESSENTIAL PROCESS:
Standardizes self-describing microservice specifications and dynamic
registration with web-interface across the Bastien-Antigravity fleet.
Auto-resolves runtime listen/REST/gRPC addresses, dynamic semver, active
profile, and documentation links from AppConfig.

FAIL-FAST PRINCIPLE:
Zero silent fallbacks, zero default values, and zero dummy placeholders.
Microservices must explicitly declare their own specification metadata
(name, tag, layer, category, description, docLink, protocol, framing).
Configuration addresses (including web_interface) must resolve strictly;
missing capabilities, missing ports, or missing metadata FAIL FAST immediately.

DATA FLOW:
1. Microservice ServiceSpec + Capability Name -> Dynamic AppConfig Lookups
2. Strict Fail-Fast Validation of all required fields & dynamic endpoints
3. POST to /api/v1/register with exponential backoff and randomized jitter

KEY PARAMETERS:
- appConfig: Active AppConfig for capability host/port/version resolution.
- logger: Universal Logger for status logging and retry diagnostics.
- capability: Capability key in AppConfig e.g. "config_server".
- baseSpec: Microservice-provided ServiceSpec containing domain metadata.
*/

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"math/rand"
	"net"
	"net/http"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"

	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	toolbox_lifecycle "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/lifecycle"
	toolbox_logger "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
)

// ProtocolSpec describes a single network protocol and port exposed by a service.
type ProtocolSpec struct {
	Type        string `json:"type"`    // "TCP", "REST", "gRPC", "WebSocket", "SSE", "SQL"
	Port        int    `json:"port"`    // Port number
	Framing     string `json:"framing"` // e.g. "4-byte length prefix (safe-socket)", "HTTP/1.1 JSON", "Protobuf Stream"
	Description string `json:"description"`
}

// DependencySpec represents a declared downstream dependency of a microservice.
type DependencySpec struct {
	Target      string `json:"target"`                // Target capability or service key e.g. "timescale_db", "nats"
	Protocol    string `json:"proto"`                 // Protocol e.g. "sql", "nats", "grpc", "safesocket", "http", "mcp"
	Label       string `json:"label,omitempty"`       // Human-readable wire label e.g. "Order Hypertables"
	ExchangeID  string `json:"exchangeId,omitempty"`  // Associated message exchange schema id
	Description string `json:"description,omitempty"` // Context / description
}

// HealthSpec standardizes declarative health check and reachability probes.
type HealthSpec struct {
	ProbeType string `json:"type,omitempty"`      // "tcp", "http", "rest", "sql", "nats"
	Port      int    `json:"port,omitempty"`      // Explicit port (0 to resolve from config)
	Path      string `json:"path,omitempty"`      // HTTP path e.g. "/healthz", "/varz", "/"
	TimeoutMs int    `json:"timeoutMs,omitempty"` // Probe timeout in milliseconds (default 350)
}

// CanvasSpec declares presentation attributes for the transport SVG mesh canvas and UI tiers.
type CanvasSpec struct {
	Icon          string   `json:"icon,omitempty"`          // FontAwesome icon class e.g. "fa-bolt"
	Color         string   `json:"color,omitempty"`         // Hex accent color e.g. "#38bdf8"
	PreferredSlot string   `json:"preferredSlot,omitempty"` // Suggested slot or tier e.g. "core-top", "domain"
	PreferredX    float64  `json:"preferredX,omitempty"`    // Preferred initial canvas X coordinate
	PreferredY    float64  `json:"preferredY,omitempty"`    // Preferred initial canvas Y coordinate
	ParticleProto []string `json:"particleProto,omitempty"` // Protocols that emit particle telemetry streams
}

// ServiceSpec is the canonical declarative specification of a microservice.
// Microservices must explicitly provide their own domain metadata; zero dummy defaults are permitted.
type ServiceSpec struct {
	Name          string                 `json:"name"`
	Tag           string                 `json:"tag"`
	URL           string                 `json:"url"`             // Dynamic if empty (from REST/ListenAddr)
	NavTitle      string                 `json:"navTitle"`        // Defaults to Name if empty
	Layer         string                 `json:"layer"`           // Required: "L1", "L2", "L3"
	Category      string                 `json:"category"`        // Required: "Base Fleet", "Domain Services", "Secure Controls"
	Priority      int                    `json:"priority"`        // Lower number = higher priority
	Icon          string                 `json:"icon"`            // FontAwesome icon class
	Color         string                 `json:"color,omitempty"` // Canvas accent color e.g. "#38bdf8"
	RequiresAuth  bool                   `json:"requiresAuth"`
	Capability    string                 `json:"capability"` // Capability key in AppConfig e.g. "config_server"
	BrainID       string                 `json:"brain_id,omitempty"`
	Description   string                 `json:"desc"`               // Required description
	Protocol      string                 `json:"protocol"`           // Required: e.g. "TCP / SafeSocket, REST & gRPC"
	Framing       string                 `json:"framing"`            // Required: e.g. "Port %s TCP / Port %s REST"
	DocLink       string                 `json:"docLink"`            // Required: Obsidian vault markdown path
	NavRoute      string                 `json:"navRoute,omitempty"` // Dynamic web route e.g. "/mfe/order-processor"
	Health        HealthSpec             `json:"health,omitempty"`
	Canvas        CanvasSpec             `json:"canvas,omitempty"`
	Dependencies  []DependencySpec       `json:"dependencies,omitempty"`
	Protocols     []ProtocolSpec         `json:"protocols,omitempty"`
	Contracts     []ExchangeContract     `json:"contracts,omitempty"`
	DataStructure map[string]interface{} `json:"dataStructure,omitempty"`
	FlowDiagram   []string               `json:"flowDiagram,omitempty"`
	SDKLang       string                 `json:"sdkLang,omitempty"`
	SourceCode    string                 `json:"sourceCode,omitempty"`
}

// -----------------------------------------------------------------------------

func extractPort(addr string) string {
	if addr == "" {
		return ""
	}
	parts := strings.Split(addr, ":")
	if len(parts) >= 2 {
		return parts[len(parts)-1]
	}
	return addr
}

func isDockerInternalHost(host string) bool {
	trimmed := strings.TrimSpace(host)
	if trimmed == "" || trimmed == "0.0.0.0" || trimmed == "::" {
		return true
	}
	if strings.EqualFold(trimmed, "localhost") {
		return false
	}
	if net.ParseIP(trimmed) != nil {
		return false
	}
	return !strings.Contains(trimmed, ".")
}

// ResolveMFEURL rewrites wildcard (0.0.0.0, ::, empty) or single-label Docker DNS hosts
// to a browser-reachable host from HOST_IP or appConfig.GetPublicIP() when DOCKER_ENV=true.
func ResolveMFEURL(appConfig *toolbox_config.AppConfig, rawURL string) string {
	trimmed := strings.TrimSpace(rawURL)
	if trimmed == "" || os.Getenv("DOCKER_ENV") != "true" {
		return rawURL
	}
	parsed, err := url.Parse(trimmed)
	if err != nil {
		return rawURL
	}
	scheme := strings.ToLower(parsed.Scheme)
	if (scheme != "http" && scheme != "https") || parsed.Host == "" {
		return rawURL
	}
	if !isDockerInternalHost(parsed.Hostname()) {
		return rawURL
	}
	publicHost := strings.TrimSpace(os.Getenv("HOST_IP"))
	if publicHost == "" && appConfig != nil {
		publicHost = strings.TrimSpace(appConfig.GetPublicIP())
	}
	if publicHost == "" || publicHost == "0.0.0.0" || publicHost == "::" {
		return rawURL
	}
	port := parsed.Port()
	if port != "" {
		parsed.Host = net.JoinHostPort(publicHost, port)
	} else if strings.Contains(publicHost, ":") && !strings.HasPrefix(publicHost, "[") {
		parsed.Host = "[" + publicHost + "]"
	} else {
		parsed.Host = publicHost
	}
	return parsed.String()
}

func resolveCapabilityString(appConfig *toolbox_config.AppConfig, capName, key string) string {
	if appConfig == nil || appConfig.Config == nil {
		return ""
	}
	rawCap, ok := appConfig.LookupCapabilityRaw(capName)
	if !ok || rawCap == nil {
		return ""
	}
	switch m := rawCap.(type) {
	case map[string]interface{}:
		if val, exists := m[key]; exists && val != nil {
			if s, ok := val.(string); ok {
				return strings.TrimSpace(s)
			}
		}
	case map[string]string:
		if val, exists := m[key]; exists {
			return strings.TrimSpace(val)
		}
	}
	return ""
}

// -----------------------------------------------------------------------------

// BuildSpecFromConfig validates and enriches a ServiceSpec using dynamic parameters
// from AppConfig. ZERO SILENT FALLBACK: Fails fast immediately if any required field
// or capability address is missing.
func BuildSpecFromConfig(appConfig *toolbox_config.AppConfig, capability string, baseSpec ServiceSpec) (ServiceSpec, error) {
	// 1. Validate AppConfig strictly (FAIL-FAST)
	if appConfig == nil {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: appConfig is strictly required (nil provided) (FAIL-FAST)")
	}

	// 2. Validate Capability strictly (FAIL-FAST)
	capability = strings.TrimSpace(capability)
	if capability == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: capability name is strictly required (empty provided) (FAIL-FAST)")
	}

	s := baseSpec
	s.Capability = capability
	if strings.TrimSpace(s.BrainID) == "" {
		if brainID := resolveCapabilityString(appConfig, "squad_agent", "target_brain_id"); brainID != "" {
			s.BrainID = brainID
		} else if brainID := resolveCapabilityString(appConfig, "watchdog_agent", "brain_id"); brainID != "" {
			s.BrainID = brainID
		} else if brainID := strings.TrimSpace(os.Getenv("BRAIN_ID")); brainID != "" {
			s.BrainID = brainID
		} else if targetBrainID := strings.TrimSpace(os.Getenv("TARGET_BRAIN_ID")); targetBrainID != "" {
			s.BrainID = targetBrainID
		}
	} else {
		s.BrainID = strings.TrimSpace(s.BrainID)
	}

	// 3. Validate Microservice-provided metadata (FAIL-FAST: ZERO DUMMY FALLBACKS)
	if strings.TrimSpace(s.Name) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Name' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Tag) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Tag' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Layer) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Layer' (L1|L2|L3) is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Category) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Category' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Description) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Description' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.DocLink) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'DocLink' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Protocol) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Protocol' is strictly required for capability %q (FAIL-FAST)", capability)
	}
	if strings.TrimSpace(s.Framing) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: 'Framing' is strictly required for capability %q (FAIL-FAST)", capability)
	}

	if s.NavTitle == "" {
		s.NavTitle = s.Name
	}

	// 4. Resolve URL and endpoints from AppConfig if not provided directly
	tcpAddr, _ := appConfig.GetListenAddr(capability)
	restAddr, _ := appConfig.GetRESTAddr(capability)
	grpcAddr, _ := appConfig.GetGRPCListenAddr(capability)

	tcpPort := extractPort(tcpAddr)
	restPort := extractPort(restAddr)
	grpcPort := extractPort(grpcAddr)

	if s.URL == "" {
		if restAddr != "" {
			s.URL = "http://" + restAddr
		} else if tcpAddr != "" {
			s.URL = "http://" + tcpAddr
		} else {
			return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: unable to resolve URL for capability %q from configuration (FAIL-FAST)", capability)
		}
	}
	s.URL = ResolveMFEURL(appConfig, s.URL)

	// 5. Framing interpolation: If caller provided format string with %s, populate available ports
	if strings.Contains(s.Framing, "%s") {
		var available []interface{}
		for _, p := range []string{tcpPort, restPort, grpcPort} {
			if p != "" {
				available = append(available, p)
			}
		}
		count := strings.Count(s.Framing, "%s")
		if len(available) < count {
			return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: framing %q requires %d port(s), but only %d available for capability %q (FAIL-FAST)", s.Framing, count, len(available), capability)
		}
		switch count {
		case 3:
			s.Framing = fmt.Sprintf(s.Framing, available[0], available[1], available[2])
		case 2:
			s.Framing = fmt.Sprintf(s.Framing, available[0], available[1])
		case 1:
			s.Framing = fmt.Sprintf(s.Framing, available[0])
		}
	}

	// 6. Dynamic Semver Resolution (FAIL-FAST)
	ver := appConfig.GetVersion()
	if strings.TrimSpace(ver) == "" {
		return ServiceSpec{}, fmt.Errorf("spec.BuildSpecFromConfig: dynamic version resolution returned empty string (FAIL-FAST)")
	}

	// 7. Populate DataStructure dynamically
	if s.DataStructure == nil {
		s.DataStructure = make(map[string]interface{})
	}
	s.DataStructure["version"] = ver
	s.DataStructure["capability"] = capability
	ports := make(map[string]string)
	if tcpPort != "" {
		ports["tcp"] = tcpPort
	}
	if restPort != "" {
		ports["rest"] = restPort
	}
	if grpcPort != "" {
		ports["grpc"] = grpcPort
	}
	if len(ports) > 0 {
		s.DataStructure["ports"] = ports
	}
	if host, err := os.Hostname(); err == nil {
		s.DataStructure["node"] = host
	}

	// 8. Auto-populate NavRoute, Canvas, and Health defaults if not explicitly set
	if strings.TrimSpace(s.NavRoute) == "" {
		s.NavRoute = "/mfe/" + s.Name
	}
	if s.Color == "" && s.Canvas.Color != "" {
		s.Color = s.Canvas.Color
	}
	if s.Canvas.Color == "" && s.Color != "" {
		s.Canvas.Color = s.Color
	}
	if s.Canvas.Icon == "" && s.Icon != "" {
		s.Canvas.Icon = s.Icon
	}
	if s.Health.ProbeType == "" {
		s.Health.ProbeType = "tcp"
	}
	if s.Health.Port == 0 {
		for _, pStr := range []string{restPort, tcpPort, grpcPort} {
			if n, err := strconv.Atoi(pStr); err == nil && n > 0 {
				s.Health.Port = n
				break
			}
		}
	}
	if s.Health.TimeoutMs == 0 {
		s.Health.TimeoutMs = 350
	}

	return s, nil
}

// -----------------------------------------------------------------------------

// Publish validates service specification synchronously (FAIL-FAST) and publishes
// to web-interface in a non-blocking background goroutine with exponential backoff.
func Publish(appConfig *toolbox_config.AppConfig, logger toolbox_logger.Logger, capability string, s ServiceSpec) error {
	return PublishWithLifecycle(appConfig, logger, nil, capability, s)
}

// -----------------------------------------------------------------------------

func resolveSpecM2MToken(appConfig *toolbox_config.AppConfig, capability string) string {
	var raw string
	if appConfig != nil {
		if capability != "" {
			raw = strings.TrimSpace(appConfig.GetLocalString(capability + ".m2m_token"))
		}
		if raw == "" {
			raw = strings.TrimSpace(appConfig.GetLocalString("m2m_token"))
		}
	}
	if raw == "" {
		raw = strings.TrimSpace(os.Getenv("BASTIEN_M2M_TOKEN"))
	}
	if raw == "" || strings.HasPrefix(raw, "${") {
		return ""
	}
	if appConfig != nil {
		dec, err := appConfig.DecryptSecret(raw)
		if err != nil {
			return ""
		}
		return strings.TrimSpace(dec)
	}
	return raw
}

// -----------------------------------------------------------------------------

// PublishWithLifecycle binds dynamic spec publishing to the service's Lifecycle Manager,
// validating synchronously (FAIL-FAST) and registering the background worker context cancellation with lm.
func PublishWithLifecycle(appConfig *toolbox_config.AppConfig, logger toolbox_logger.Logger, lm *toolbox_lifecycle.Manager, capability string, s ServiceSpec) error {
	// 1. Synchronous validation (FAIL-FAST)
	if appConfig == nil {
		if logger != nil {
			logger.Critical("spec.PublishWithLifecycle: appConfig is strictly required (nil provided) (FAIL-FAST)")
		}
		return fmt.Errorf("spec.PublishWithLifecycle: appConfig is strictly required (nil provided) (FAIL-FAST)")
	}
	webAddr, err := appConfig.GetListenAddr("web_interface")
	if err != nil || strings.TrimSpace(webAddr) == "" {
		if logger != nil {
			logger.Critical("spec.PublishWithLifecycle: Capability 'web_interface' is unresolvable from configuration: %v (FAIL-FAST)", err)
		}
		return fmt.Errorf("spec.PublishWithLifecycle: capability 'web_interface' is unresolvable: %w (FAIL-FAST)", err)
	}

	if _, err := BuildSpecFromConfig(appConfig, capability, s); err != nil {
		if logger != nil {
			logger.Critical("spec.PublishWithLifecycle: Specification validation failed for %q: %v (FAIL-FAST)", capability, err)
		}
		return err
	}

	ctx, cancel := context.WithCancel(context.Background())
	if lm != nil {
		lm.Register("OpenMFEPublisher_"+capability, func() error {
			cancel()
			return nil
		})
	}
	go func() {
		defer cancel()
		client := &http.Client{Timeout: 3 * time.Second}
		delay := 500 * time.Millisecond
		const maxDelay = 30 * time.Second
		needsInfoLog := true

		for {
			select {
			case <-ctx.Done():
				return
			default:
			}

			enriched, buildErr := BuildSpecFromConfig(appConfig, capability, s)
			if buildErr != nil {
				if logger != nil {
					logger.Error("spec.PublishWithLifecycle: Failed to refresh spec for %q: %v", capability, buildErr)
				}
				return
			}
			payloadBytes, marshalErr := json.Marshal(enriched)
			if marshalErr != nil {
				if logger != nil {
					logger.Error("spec.PublishWithLifecycle: Failed to serialize spec for %s: %v", enriched.Name, marshalErr)
				}
				return
			}

			liveWebAddr := webAddr
			if resolvedAddr, addrErr := appConfig.GetListenAddr("web_interface"); addrErr == nil && strings.TrimSpace(resolvedAddr) != "" {
				liveWebAddr = resolvedAddr
			}
			regURL := fmt.Sprintf("http://%s/api/v1/register", liveWebAddr)

			registered := false
			req, reqErr := http.NewRequestWithContext(ctx, http.MethodPost, regURL, bytes.NewBuffer(payloadBytes))
			if reqErr == nil {
				req.Header.Set("Content-Type", "application/json")
				if m2mToken := resolveSpecM2MToken(appConfig, capability); m2mToken != "" {
					req.Header.Set("Authorization", "Bearer "+m2mToken)
				}
				resp, doErr := client.Do(req)
				if doErr == nil && resp != nil {
					if resp.StatusCode == http.StatusOK || resp.StatusCode == http.StatusCreated {
						resp.Body.Close()
						registered = true
						if logger != nil {
							if needsInfoLog {
								logger.Info("spec: Service '%s' registered with web-interface at %s", enriched.Name, regURL)
							} else {
								logger.Debug("spec: Heartbeat for '%s' accepted by web-interface at %s", enriched.Name, regURL)
							}
						}
						needsInfoLog = false
						delay = 500 * time.Millisecond
					} else {
						resp.Body.Close()
						needsInfoLog = true
						if logger != nil {
							logger.Warning("spec: Registration for '%s' returned status %d. Retrying...", enriched.Name, resp.StatusCode)
						}
					}
				} else {
					needsInfoLog = true
					if logger != nil {
						logger.Debug("spec: Waiting for web-interface at %s (%v). Retrying in %v...", regURL, doErr, delay)
					}
				}
			}

			var sleepDuration time.Duration
			if registered {
				sleepDuration = 30*time.Second + time.Duration(rand.Int63n(int64(3*time.Second)))
			} else {
				jitter := time.Duration(rand.Int63n(int64(delay/2) + 1))
				sleepDuration = delay + jitter
				if sleepDuration > maxDelay {
					sleepDuration = maxDelay
				}
				delay *= 2
				if delay > maxDelay {
					delay = maxDelay
				}
			}

			select {
			case <-ctx.Done():
				return
			case <-time.After(sleepDuration):
			}
		}
	}()
	return nil
}

// -----------------------------------------------------------------------------

// PublishSync builds the dynamic spec from AppConfig and executes registration with web-interface
// with infinite retries and exponential backoff until success or context cancellation.
// FAIL-FAST: If appConfig is nil, web_interface is not resolvable, or spec validation fails,
// returns error immediately.
func PublishSync(ctx context.Context, appConfig *toolbox_config.AppConfig, logger toolbox_logger.Logger, capability string, s ServiceSpec) error {
	// 1. Validate AppConfig strictly (FAIL-FAST)
	if appConfig == nil {
		if logger != nil {
			logger.Critical("spec.PublishSync: appConfig is strictly required (nil provided) (FAIL-FAST)")
		}
		return fmt.Errorf("spec.PublishSync: appConfig is strictly required (nil provided) (FAIL-FAST)")
	}

	// 2. Resolve web-interface address dynamically (FAIL-FAST, ZERO SILENT FALLBACK)
	webAddr, err := appConfig.GetListenAddr("web_interface")
	if err != nil || strings.TrimSpace(webAddr) == "" {
		if logger != nil {
			logger.Critical("spec.PublishSync: Capability 'web_interface' is unresolvable from configuration: %v (FAIL-FAST)", err)
		}
		return fmt.Errorf("spec.PublishSync: capability 'web_interface' is unresolvable: %w (FAIL-FAST)", err)
	}
	regURL := fmt.Sprintf("http://%s/api/v1/register", webAddr)

	// 3. Build & validate dynamic ServiceSpec from AppConfig (FAIL-FAST)
	enriched, err := BuildSpecFromConfig(appConfig, capability, s)
	if err != nil {
		if logger != nil {
			logger.Critical("spec.PublishSync: Failed to build spec for %q: %v (FAIL-FAST)", capability, err)
		}
		return err
	}

	// 4. Serialize payload
	payloadBytes, err := json.Marshal(enriched)
	if err != nil {
		if logger != nil {
			logger.Error("spec.PublishSync: Failed to serialize service spec for %s: %v", enriched.Name, err)
		}
		return err
	}

	client := &http.Client{Timeout: 3 * time.Second}
	delay := 500 * time.Millisecond
	maxDelay := 30 * time.Second

	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		default:
		}

		req, err := http.NewRequestWithContext(ctx, http.MethodPost, regURL, bytes.NewBuffer(payloadBytes))
		if err == nil {
			req.Header.Set("Content-Type", "application/json")
			if m2mToken := resolveSpecM2MToken(appConfig, capability); m2mToken != "" {
				req.Header.Set("Authorization", "Bearer "+m2mToken)
			}
			resp, err := client.Do(req)
			if err == nil && resp != nil {
				if resp.StatusCode == http.StatusOK || resp.StatusCode == http.StatusCreated {
					resp.Body.Close()
					if logger != nil {
						logger.Info("spec.PublishSync: Service '%s' successfully published spec to %s", enriched.Name, regURL)
					}
					return nil
				}
				resp.Body.Close()
				if logger != nil {
					logger.Warning("spec.PublishSync: Registration for '%s' returned status %d. Retrying...", enriched.Name, resp.StatusCode)
				}
			} else {
				if logger != nil {
					logger.Debug("spec.PublishSync: Waiting for web-interface at %s (%v). Retrying in %v...", regURL, err, delay)
				}
			}
		}

		// Exponential backoff with randomized jitter (clamped to maxDelay)
		jitter := time.Duration(rand.Int63n(int64(delay/2) + 1))
		sleepDuration := delay + jitter
		if sleepDuration > maxDelay {
			sleepDuration = maxDelay
		}

		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(sleepDuration):
		}

		delay *= 2
		if delay > maxDelay {
			delay = maxDelay
		}
	}
}
