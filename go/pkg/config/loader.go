// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Loads layered configuration from local YAML, environment variables, and distributed config server.
//
// DATA FLOW:
// YAML File / Env Vars / Remote Server -> Config Parsing -> AppConfig Instance
//
// KEY PARAMETERS:
// - profile: Configuration profile (standalone, test, staging, production).
// - data: In-memory configuration key-value tree.
// -----------------------------------------------------------------------------

package config

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/connectivity"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/version"

	distributed_config "github.com/Bastien-Antigravity/distributed-config"

	"gopkg.in/yaml.v3"
)

// -----------------------------------------------------------------------------

// ConfigMode defines how AppConfig resolves local YAML versus remote config-server authority.
type ConfigMode string

const (
	ConfigModeLocalOnly      ConfigMode = "LOCAL_ONLY"
	ConfigModeRemoteOptional ConfigMode = "REMOTE_OPTIONAL"
	ConfigModeRemoteRequired ConfigMode = "REMOTE_REQUIRED"
)

// RemoteSyncState describes the live synchronization status with config-server.
type RemoteSyncState string

const (
	RemoteSyncConnected RemoteSyncState = "CONNECTED"
	RemoteSyncDegraded  RemoteSyncState = "DEGRADED"
	RemoteSyncDisabled  RemoteSyncState = "DISABLED"
)

// ConfigStatus exposes observable readiness and remote synchronization metadata.
type ConfigStatus struct {
	Ready      bool            `json:"ready"`
	Mode       ConfigMode      `json:"mode"`
	RemoteSync RemoteSyncState `json:"remote_sync"`
	LastSync   time.Time       `json:"last_sync"`
	Source     string          `json:"source"`
}

// ParseConfigMode validates and normalizes an explicit configuration mode string.
func ParseConfigMode(raw string) (ConfigMode, error) {
	switch strings.ToUpper(strings.TrimSpace(raw)) {
	case "LOCAL_ONLY":
		return ConfigModeLocalOnly, nil
	case "REMOTE_OPTIONAL":
		return ConfigModeRemoteOptional, nil
	case "REMOTE_REQUIRED":
		return ConfigModeRemoteRequired, nil
	default:
		return "", fmt.Errorf("invalid config_mode %q: expected LOCAL_ONLY, REMOTE_OPTIONAL, or REMOTE_REQUIRED", raw)
	}
}

func isLocalOnlyProfile(profile string) bool {
	switch strings.ToLower(strings.TrimSpace(profile)) {
	case "", "standalone", "test", "empty", "local", "default":
		return true
	default:
		return false
	}
}

// AppConfig wraps the distributed-config and provides toolbox enhancements.
type AppConfig struct {
	*distributed_config.Config
	Local    map[string]interface{}
	Resolver *connectivity.Resolver
	Profile  string
	Logger   logger.Logger
	Args     *CLIArgs
	Version  string
	status   atomic.Pointer[ConfigStatus]
}

// Status returns the current observable configuration mode and remote synchronization state lock-free.
func (ac *AppConfig) Status() ConfigStatus {
	if ac == nil {
		return ConfigStatus{}
	}
	if st := ac.status.Load(); st != nil {
		return *st
	}
	return ConfigStatus{}
}

func (ac *AppConfig) markRemoteSynced() {
	if ac == nil {
		return
	}
	cur := ac.Status()
	if cur.Mode != ConfigModeLocalOnly {
		next := ConfigStatus{
			Ready:      true,
			Mode:       cur.Mode,
			RemoteSync: RemoteSyncConnected,
			LastSync:   time.Now().UTC(),
			Source:     "distributed_config_remote",
		}
		ac.status.Store(&next)
	}
}

// -----------------------------------------------------------------------------

// LoadConfig loads the configuration with layered priority:
// 1. CLI Flags (Highest)
// 2. Layered Merge (File/Server based on Profile)
// 3. Env Vars (Lowest)
func LoadConfig(profile string, specificFlags []string) (*AppConfig, error) {
	return LoadConfigWithLogger(profile, nil, specificFlags)
}

// LoadConfigWithLogger loads the configuration with an explicit logger and layered priority.
func LoadConfigWithLogger(profile string, l logger.Logger, specificFlags []string) (*AppConfig, error) {
	safeLogger := logger.EnsureSafeLogger(l)

	// Step 0: Preliminary CLI Parse (fail fast on malformed/unknown flags)
	tempAC := &AppConfig{
		Logger:   safeLogger,
		Resolver: connectivity.NewResolver(),
	}
	cliArgs, err := tempAC.ParseCLIArgsE(specificFlags)
	if err != nil {
		return nil, fmt.Errorf("invalid CLI arguments: %w", err)
	}

	for _, envName := range []string{"CONFIG_PATH", "SHARED_CONFIG_PATH"} {
		if explicitPath := strings.TrimSpace(os.Getenv(envName)); explicitPath != "" {
			if _, statErr := os.Stat(explicitPath); statErr != nil {
				return nil, fmt.Errorf("explicit %s %q is unavailable: %w", envName, explicitPath, statErr)
			}
		}
	}

	actualProfile := profile
	if cliArgs.Profile != "" {
		actualProfile = cliArgs.Profile
	}

	var explicitMode ConfigMode
	rawModeHint := strings.TrimSpace(cliArgs.ConfigMode)
	if rawModeHint == "" {
		rawModeHint = strings.TrimSpace(os.Getenv("CONFIG_MODE"))
	}
	if rawModeHint != "" {
		parsedMode, modeErr := ParseConfigMode(rawModeHint)
		if modeErr != nil {
			return nil, modeErr
		}
		explicitMode = parsedMode
	}

	safeLogger.Info("Initializing Config with Profile: %s", actualProfile)

	// Ensure CLI --name is visible to distributed_config.New during Phase 1 handshake
	if cliArgs.Name != "" {
		_ = os.Setenv("NAME", cliArgs.Name)
	}

	// Phase 1: Base Configuration (Initialize Distributed Config)
	// When explicitMode == LOCAL_ONLY, avoid dialing remote config-server even on non-standalone profile names.
	engineProfile := actualProfile
	if explicitMode == ConfigModeLocalOnly && !isLocalOnlyProfile(actualProfile) {
		engineProfile = "standalone"
	}
	dConf, err := distributed_config.NewEWithLogger(engineProfile, safeLogger)
	if err != nil {
		return nil, fmt.Errorf("failed to load distributed config for profile %s: %w", actualProfile, err)
	}
	if dConf == nil {
		return nil, fmt.Errorf("failed to load distributed config for profile: %s", actualProfile)
	}

	ac := &AppConfig{
		Config:   dConf,
		Resolver: connectivity.NewResolver(),
		Profile:  actualProfile,
		Logger:   safeLogger,
		Args:     cliArgs,
		Version:  version.Get(),
	}

	// Phase 2: Local Overrides (Developer-Intent Parity)
	// In standalone mode without an explicit --conf override, distributed-config already
	// loaded and expanded the resolved YAML file (including Local) on the cold path.
	if actualProfile == "standalone" && cliArgs.Conf == "" {
		if len(dConf.Local) > 0 {
			ac.Local = DeepMerge(make(map[string]interface{}), dConf.Local)
		}
	} else {
		overrideFile := actualProfile + ".yaml"
		explicitOverride := false
		if cliArgs.Conf != "" {
			overrideFile = cliArgs.Conf
			explicitOverride = true
		}
		ac.Logger.Info("Applying Local File as Hard Override (Ecosystem Parity): %s", overrideFile)
		if err := ac.applyFileOverride(overrideFile, explicitOverride); err != nil {
			return nil, fmt.Errorf("failed to apply configuration override %q: %w", overrideFile, err)
		}
	}

	// Phase 3: CLI Arguments (Highest Priority)
	if err := ac.applyCLIOverrides(cliArgs); err != nil {
		return nil, err
	}
	if err := ac.applyCLIGRPCOverrides(cliArgs); err != nil {
		return nil, err
	}

	// Inject the manually defined local config from the test if it was set before LoadConfig (though unlikely in prod)
	// but mostly to ensure we don't wipe it out if it was already there.
	if tempAC.Local != nil {
		ac.Local = DeepMerge(ac.Local, tempAC.Local)
	}

	// Ensure the service name is synchronized to the base common config
	if cliArgs.Name != "" {
		ac.Common.Name = cliArgs.Name
	}

	// Phase 4: Remote Sync (Managed by the base Distributed Config)
	// The sync happened in Phase 1, but we ensure consistency here.

	// Phase 5: Security & Keys
	ac.loadPublicKey()

	// If --key flag provided, set it as ENV override for the Private Key (decryption engine)
	if cliArgs.Key != "" {
		_ = os.Setenv("BASTIEN_PRIVATE_KEY_PATH", cliArgs.Key)
	}

	if err := ac.ValidateUniquePorts(); err != nil {
		return nil, fmt.Errorf("configuration validation failed: %w", err)
	}

	// Resolve final ConfigMode & observable ConfigStatus
	resolvedMode := explicitMode
	if resolvedMode == "" {
		if localMode := strings.TrimSpace(ac.GetLocalString("config_mode")); localMode != "" {
			parsedMode, modeErr := ParseConfigMode(localMode)
			if modeErr != nil {
				return nil, modeErr
			}
			resolvedMode = parsedMode
		} else if isLocalOnlyProfile(actualProfile) {
			resolvedMode = ConfigModeLocalOnly
		} else {
			resolvedMode = ConfigModeRemoteOptional
		}
	}

	switch resolvedMode {
	case ConfigModeLocalOnly:
		ac.status.Store(&ConfigStatus{
			Ready:      true,
			Mode:       ConfigModeLocalOnly,
			RemoteSync: RemoteSyncDisabled,
			Source:     "local_yaml",
		})
	case ConfigModeRemoteOptional:
		if isLocalOnlyProfile(engineProfile) {
			ac.status.Store(&ConfigStatus{
				Ready:      true,
				Mode:       ConfigModeRemoteOptional,
				RemoteSync: RemoteSyncDegraded,
				Source:     "local_yaml_degraded",
			})
		} else if syncErr := ac.Config.Sync(); syncErr == nil {
			ac.status.Store(&ConfigStatus{
				Ready:      true,
				Mode:       ConfigModeRemoteOptional,
				RemoteSync: RemoteSyncConnected,
				LastSync:   time.Now().UTC(),
				Source:     "distributed_config_remote",
			})
		} else {
			ac.Logger.Warning("AppConfig: Remote config-server sync unavailable in REMOTE_OPTIONAL mode (%v); operating on local YAML", syncErr)
			ac.status.Store(&ConfigStatus{
				Ready:      true,
				Mode:       ConfigModeRemoteOptional,
				RemoteSync: RemoteSyncDegraded,
				Source:     "local_yaml_degraded",
			})
		}
	case ConfigModeRemoteRequired:
		if isLocalOnlyProfile(engineProfile) {
			return nil, fmt.Errorf("CONFIG_MODE=REMOTE_REQUIRED cannot use local-only profile %q without remote config-server synchronization", actualProfile)
		}
		if syncErr := ac.Config.Sync(); syncErr != nil {
			return nil, fmt.Errorf("CONFIG_MODE=REMOTE_REQUIRED failed remote config-server synchronization for profile %q: %w", actualProfile, syncErr)
		}
		ac.status.Store(&ConfigStatus{
			Ready:      true,
			Mode:       ConfigModeRemoteRequired,
			RemoteSync: RemoteSyncConnected,
			LastSync:   time.Now().UTC(),
			Source:     "distributed_config_remote",
		})
	}

	return ac, nil
}

func (ac *AppConfig) loadPublicKey() {
	path := strings.TrimSpace(os.Getenv("BASTIEN_PUBLIC_KEY_PATH"))
	if path == "" {
		candidates := []string{"/etc/bastien/public.pem"}
		if !strings.EqualFold(strings.TrimSpace(os.Getenv("APP_ENV")), "production") {
			candidates = append(candidates, "./public.pem")
		}
		for _, c := range candidates {
			if _, err := os.Stat(c); err == nil {
				path = c
				break
			}
		}
	}

	if path != "" {
		if content, err := os.ReadFile(path); err == nil {
			ac.Config.Common.PublicKey = string(content)
		}
	}
}

func (ac *AppConfig) applyFileOverride(filename string, explicit bool) error {
	// Build search candidates (matches distributed-config logic).
	// When explicit (--conf), use the caller-provided path verbatim with zero fallback.
	path := filename
	if !explicit {
		targetName := strings.TrimSuffix(filename, filepath.Ext(filename))
		path = distributed_config.ResolveConfigPath(targetName)
	}

	data, err := os.ReadFile(path)
	if err != nil {
		if !explicit && errors.Is(err, os.ErrNotExist) {
			return nil
		}
		return fmt.Errorf("failed to read override file %q: %w", path, err)
	}

	var root yaml.Node
	if err := yaml.Unmarshal(data, &root); err != nil {
		return fmt.Errorf("failed to parse YAML override %q: %w", path, err)
	}

	// Expand Environment Variables and force types using Distributed Config's logic
	distributed_config.ProcessNode(&root)

	// Decode into a generic map to extract sections
	var raw map[string]interface{}
	if err := root.Decode(&raw); err != nil {
		return fmt.Errorf("failed to decode YAML override %q: %w", path, err)
	}

	// Extract sections
	isSeedFallback := (ac.Profile == "production" || ac.Profile == "staging") &&
		(ac.Args == nil || ac.Args.Conf == "") &&
		filepath.Base(path) == "standalone.yaml"

	if caps, ok := raw["capabilities"].(map[string]interface{}); ok {
		if isSeedFallback {
			// Preserve server-synced scalar values as authoritative while hydrating any missing nested sub-maps
			ac.Config.MergeCapabilitiesDefaults(caps)
		} else {
			ac.Config.MergeCapabilities(caps)
		}
	}
	if comm, ok := raw["common"].(map[string]interface{}); ok {
		if name, ok := comm["name"].(string); ok && (!isSeedFallback || ac.Config.Common.Name == "") {
			ac.Config.Common.Name = name
		}
		if pubIP, ok := comm["public_ip"].(string); ok && strings.TrimSpace(pubIP) != "" && (!isSeedFallback || ac.Config.Common.PublicIP == "") {
			ac.Config.Common.PublicIP = strings.TrimSpace(pubIP)
		}
	}
	if priv, ok := raw["local"].(map[string]interface{}); ok {
		if ac.Local == nil {
			ac.Local = make(map[string]interface{})
		}
		ac.Local = DeepMerge(ac.Local, priv)
	}
	return nil
}

// -----------------------------------------------------------------------------

func (ac *AppConfig) applyCLIOverrides(args *CLIArgs) error {
	if args.Name != "" {
		ac.Config.Common.Name = args.Name
	}

	if args.Host == "" && args.Port == 0 {
		return nil
	}

	target := strings.TrimSpace(args.Name)
	if target == "" {
		target = strings.TrimSpace(ac.Config.Common.Name)
	}
	if target == "" {
		return fmt.Errorf("cannot apply CLI --host/--port override without service name (common.name or --name)")
	}

	ac.ensurePath("capabilities." + target)
	capMap, _ := ac.Config.LookupCapabilityMap(target)
	if capMap == nil {
		capMap = make(map[string]interface{})
	}
	updates := make(map[string]string)
	if args.Host != "" {
		capMap["ip"] = args.Host
		updates["ip"] = args.Host
	}
	if args.Port != 0 {
		portStr := fmt.Sprintf("%d", args.Port)
		capMap["port"] = portStr
		updates["port"] = portStr
	}
	ac.Config.SetCapability(target, capMap)
	if err := ac.Config.Set(map[string]map[string]string{target: updates}); err != nil {
		// Process-local CLI overrides must still take effect locally during offline cloud boot
		_, _ = ac.Config.SetLocalOnly(map[string]map[string]string{target: updates})
	}
	return nil
}

func (ac *AppConfig) applyCLIGRPCOverrides(args *CLIArgs) error {
	if args.GRPCHost == "" && args.GRPCPort == 0 {
		return nil
	}

	target := strings.TrimSpace(args.Name)
	if target == "" {
		target = strings.TrimSpace(ac.Config.Common.Name)
	}
	if target == "" {
		return fmt.Errorf("cannot apply CLI --grpc_host/--grpc_port override without service name (common.name or --name)")
	}

	ac.ensurePath("capabilities." + target)
	capMap, _ := ac.Config.LookupCapabilityMap(target)
	if capMap == nil {
		capMap = make(map[string]interface{})
	}
	updates := make(map[string]string)
	if args.GRPCHost != "" {
		capMap["grpc_ip"] = args.GRPCHost
		updates["grpc_ip"] = args.GRPCHost
	}
	if args.GRPCPort != 0 {
		portStr := fmt.Sprintf("%d", args.GRPCPort)
		capMap["grpc_port"] = portStr
		updates["grpc_port"] = portStr
	}
	ac.Config.SetCapability(target, capMap)
	if err := ac.Config.Set(map[string]map[string]string{target: updates}); err != nil {
		// Process-local CLI gRPC overrides must still take effect locally during offline cloud boot
		_, _ = ac.Config.SetLocalOnly(map[string]map[string]string{target: updates})
	}
	return nil
}

func (ac *AppConfig) ensurePath(path string) {
	if ac.Config == nil {
		return
	}
	parts := strings.Split(path, ".")
	if len(parts) < 2 {
		return
	}
	// Currently we only support capabilities.NAME
	if parts[0] == "capabilities" {
		target := parts[1]
		if _, ok := ac.Config.LookupCapabilityMap(target); !ok {
			ac.Config.SetCapability(target, make(map[string]interface{}))
		}
	}
}
