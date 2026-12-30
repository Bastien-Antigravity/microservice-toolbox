// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Provides typed AppConfig accessors, LocalTLSConfig resolution, secret decryption,
// live-config callbacks, capability listen/gRPC/REST address getters, and
// startup unique-port validation.
//
// DATA FLOW:
// 1. Input: Capability keys, local dot-paths, ENC(...) secrets, and listener callbacks.
// 2. Logic: Reads pre-validated AppConfig fields verbatim and enforces unique port bindings.
// 3. Output: Typed metadata, TLS config structs, host:port strings, or validation errors.
//
// KEY PARAMETERS:
// - ac: Validated *AppConfig initialized via LoadConfig / LoadConfigWithLogger.
// - capability: Registered ecosystem capability name (e.g. 'config_server', 'web_interface').
// -----------------------------------------------------------------------------

package config

import (
	"fmt"
	"strings"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/version"

	distributed_config "github.com/Bastien-Antigravity/distributed-config"

	"gopkg.in/yaml.v3"
)

// -----------------------------------------------------------------------------

// GetServiceName returns the configured service name, or empty string when unset.
func (ac *AppConfig) GetServiceName() string {
	if ac == nil || ac.Config == nil {
		return ""
	}
	return strings.TrimSpace(ac.Common.Name)
}

// -----------------------------------------------------------------------------

// Lookup retrieves an exact key from distributed-config, distinguishing missing keys (false)
// from present empty-string values (true).
func (ac *AppConfig) Lookup(section, key string) (string, bool) {
	if ac == nil || ac.Config == nil {
		return "", false
	}
	return ac.Config.Lookup(section, key)
}

// -----------------------------------------------------------------------------

// GetVersion returns the dynamic semantic version of the microservice.
func (ac *AppConfig) GetVersion() string {
	if ac != nil && ac.Version != "" {
		return ac.Version
	}
	return version.Get()
}

// -----------------------------------------------------------------------------

// GetPublicIP returns the configured public IP from common.public_ip.
func (ac *AppConfig) GetPublicIP() string {
	if ac == nil || ac.Config == nil {
		return ""
	}
	return strings.TrimSpace(ac.Config.Common.PublicIP)
}

// -----------------------------------------------------------------------------

// SetLogger updates the logger after instantiation and propagates it to distributed-config.
func (ac *AppConfig) SetLogger(l logger.Logger) {
	ac.Logger = logger.EnsureSafeLogger(l)
	if ac.Config != nil {
		ac.Config.SetLogger(ac.Logger)
	}
}

// -----------------------------------------------------------------------------

// GetLocal returns a value from the 'local' configuration section.
// Supports nested lookups using dot notation (e.g., "database.host").
func (ac *AppConfig) GetLocal(key string) interface{} {
	if ac == nil || ac.Local == nil {
		return nil
	}

	parts := strings.Split(key, ".")
	var current interface{} = ac.Local

	for _, part := range parts {
		if m, ok := current.(map[string]interface{}); ok {
			if val, exists := m[part]; exists {
				current = val
			} else {
				return nil
			}
		} else {
			return nil
		}
	}

	return current
}

// -----------------------------------------------------------------------------

// GetLocalString returns a string value from the 'local' configuration section.
// Returns an empty string if the key does not exist or is nil.
func (ac *AppConfig) GetLocalString(key string) string {
	val := ac.GetLocal(key)
	if val == nil {
		return ""
	}
	if s, ok := val.(string); ok {
		return s
	}
	return fmt.Sprintf("%v", val)
}

// -----------------------------------------------------------------------------

// UnmarshalLocal maps the 'local' configuration section into a target struct.
func (ac *AppConfig) UnmarshalLocal(target interface{}) error {
	if ac.Local == nil {
		return fmt.Errorf("no local configuration found")
	}
	data, err := yaml.Marshal(ac.Local)
	if err != nil {
		return err
	}
	return yaml.Unmarshal(data, target)
}

// -----------------------------------------------------------------------------

// LocalTLSConfig holds non-shared, service-private X.509 TLS/mTLS file paths from the local: section.
type LocalTLSConfig struct {
	CertFile     string `yaml:"cert_file" json:"cert_file"`
	KeyFile      string `yaml:"key_file" json:"key_file"`
	CAFile       string `yaml:"ca_file" json:"ca_file"`
	VerifyClient *bool  `yaml:"verify_client,omitempty" json:"verify_client,omitempty"`
}

// ShouldVerifyClient returns true when mTLS client verification is active.
// Defaults to true whenever CAFile is configured and VerifyClient is not explicitly set to false.
func (c LocalTLSConfig) ShouldVerifyClient() bool {
	if c.VerifyClient != nil {
		return *c.VerifyClient
	}
	return strings.TrimSpace(c.CAFile) != ""
}

func (c LocalTLSConfig) isEmpty() bool {
	return c.CertFile == "" && c.KeyFile == "" && c.CAFile == "" && c.VerifyClient == nil
}

// -----------------------------------------------------------------------------

// GetLocalTLSConfig resolves service-private X.509 TLS/mTLS paths strictly from ac.Local.
// Precedence: local.<serviceKey>.tls (exact, then '-'/'_' normalized) -> local.tls.
func (ac *AppConfig) GetLocalTLSConfig(serviceKey string) LocalTLSConfig {
	if ac == nil || ac.Local == nil {
		return LocalTLSConfig{}
	}

	trimmedKey := strings.TrimSpace(serviceKey)
	if trimmedKey != "" {
		candidates := []string{trimmedKey + ".tls"}
		if under := strings.ReplaceAll(trimmedKey, "-", "_"); under != trimmedKey {
			candidates = append(candidates, under+".tls")
		}
		if dash := strings.ReplaceAll(trimmedKey, "_", "-"); dash != trimmedKey {
			candidates = append(candidates, dash+".tls")
		}

		for _, key := range candidates {
			if cfg := extractLocalTLSConfig(ac.GetLocal(key)); !cfg.isEmpty() {
				return cfg
			}
		}
	}

	return extractLocalTLSConfig(ac.GetLocal("tls"))
}

func extractLocalTLSConfig(raw interface{}) LocalTLSConfig {
	if raw == nil {
		return LocalTLSConfig{}
	}

	switch typed := raw.(type) {
	case LocalTLSConfig:
		typed.CertFile = strings.TrimSpace(typed.CertFile)
		typed.KeyFile = strings.TrimSpace(typed.KeyFile)
		typed.CAFile = strings.TrimSpace(typed.CAFile)
		return typed
	case *LocalTLSConfig:
		if typed == nil {
			return LocalTLSConfig{}
		}
		return LocalTLSConfig{
			CertFile:     strings.TrimSpace(typed.CertFile),
			KeyFile:      strings.TrimSpace(typed.KeyFile),
			CAFile:       strings.TrimSpace(typed.CAFile),
			VerifyClient: typed.VerifyClient,
		}
	case map[string]interface{}:
		return extractLocalTLSFromMap(typed)
	case map[interface{}]interface{}:
		normalized := make(map[string]interface{}, len(typed))
		for k, v := range typed {
			if ks, ok := k.(string); ok {
				normalized[ks] = v
			}
		}
		return extractLocalTLSFromMap(normalized)
	default:
		return LocalTLSConfig{}
	}
}

func extractLocalTLSFromMap(m map[string]interface{}) LocalTLSConfig {
	cfg := LocalTLSConfig{
		CertFile: extractTrimmedString(m["cert_file"]),
		KeyFile:  extractTrimmedString(m["key_file"]),
		CAFile:   extractTrimmedString(m["ca_file"]),
	}

	if rawVerify, exists := m["verify_client"]; exists && rawVerify != nil {
		switch v := rawVerify.(type) {
		case bool:
			b := v
			cfg.VerifyClient = &b
		case string:
			switch strings.ToLower(strings.TrimSpace(v)) {
			case "true":
				b := true
				cfg.VerifyClient = &b
			case "false":
				b := false
				cfg.VerifyClient = &b
			}
		}
	}

	return cfg
}

func extractTrimmedString(raw interface{}) string {
	if s, ok := raw.(string); ok {
		return strings.TrimSpace(s)
	}
	return ""
}

// -----------------------------------------------------------------------------

// DecryptSecret decrypts a single ENC(...) ciphertext string.
// If the string does not start with ENC(...), it is returned as-is (plaintext fallback).
// If it is an ENC(...) block but decryption fails, an error is returned.
func (ac *AppConfig) DecryptSecret(ciphertext string) (string, error) {
	if !strings.HasPrefix(ciphertext, "ENC(") || !strings.HasSuffix(ciphertext, ")") {
		return ciphertext, nil
	}
	return distributed_config.DecryptForService(ciphertext, ac.Common.Name)
}

// -----------------------------------------------------------------------------

// OnLiveConfUpdate registers a callback for live configuration updates.
func (ac *AppConfig) OnLiveConfUpdate(cb func(map[string]interface{})) {
	ac.Config.OnLiveConfUpdate(func(data map[string]map[string]string) {
		ac.markRemoteSynced()
		generic := make(map[string]interface{})
		for k, v := range data {
			inner := make(map[string]interface{})
			for ik, iv := range v {
				inner[ik] = iv
			}
			generic[k] = inner
		}
		if cb != nil {
			cb(generic)
		}
	})
}

// -----------------------------------------------------------------------------

// OnRegistryUpdate registers a callback for service registry changes.
func (ac *AppConfig) OnRegistryUpdate(cb func(map[string]interface{})) {
	ac.Config.OnRegistryUpdate(func(data map[string][]string) {
		generic := make(map[string]interface{})
		for k, v := range data {
			generic[k] = v
		}
		cb(generic)
	})
}

// -----------------------------------------------------------------------------

// ShareConfig shares service configuration with the ecosystem.
func (ac *AppConfig) ShareConfig(payload map[string]interface{}) error {
	return ac.Config.ShareConfig(payload)
}

// -----------------------------------------------------------------------------

// GetListenAddr returns the configured TCP listen address for a capability.
func (ac *AppConfig) GetListenAddr(capability string) (string, error) {
	return ac.Config.GetAddress(capability)
}

// -----------------------------------------------------------------------------

// GetGRPCListenAddr returns the configured gRPC listen address for a capability.
func (ac *AppConfig) GetGRPCListenAddr(capability string) (string, error) {
	return ac.Config.GetGRPCAddress(capability)
}

// -----------------------------------------------------------------------------

// GetRESTAddr returns the address for the REST management interface.
func (ac *AppConfig) GetRESTAddr(capability string) (string, error) {
	return ac.Config.GetRESTAddress(capability)
}

// -----------------------------------------------------------------------------

// ValidateUniquePorts enforces that no two configured ecosystem capabilities collide on the same IP:Port.
// Delegates to distributed-config's canonical core.Config.ValidateUniquePorts implementation.
func (ac *AppConfig) ValidateUniquePorts() error {
	if ac == nil || ac.Config == nil {
		return nil
	}
	return ac.Config.ValidateUniquePorts()
}
