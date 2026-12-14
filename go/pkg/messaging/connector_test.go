// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Unit test suite for NATS messaging connector and TLS configuration.
//
// DATA FLOW:
// Test NatsConfig -> Connect -> Validation
//
// KEY PARAMETERS:
// - NatsConfig: Evaluates error handling and TLS parameter parsing.
// -----------------------------------------------------------------------------

package messaging

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	distributed_config "github.com/Bastien-Antigravity/distributed-config"
	dcore "github.com/Bastien-Antigravity/distributed-config/src/core"
	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestNatsConfig_TLSValidation(t *testing.T) {
	cfg := &NatsConfig{
		ClientID:       "test-client",
		Servers:        []string{},
		ConnectTimeout: 1 * time.Second,
		TLS: &TLSConfig{
			Enabled:            true,
			CertFile:           "/path/to/cert.pem",
			KeyFile:            "/path/to/key.pem",
			CAFile:             "/path/to/ca.pem",
			InsecureSkipVerify: true,
		},
	}

	// Should error out when no servers configured without panicking on TLS setup
	conn, err := Connect(cfg, nil)
	assert.Error(t, err)
	assert.Nil(t, conn)
	assert.Contains(t, err.Error(), "no nats servers configured")
}

func TestNatsConfig_TLSSchemeDetection(t *testing.T) {
	cfg := &NatsConfig{
		ClientID:       "test-client",
		Servers:        []string{"tls://127.0.0.1:4222"},
		ConnectTimeout: 100 * time.Millisecond,
	}

	// Proves option parsing activates TLS (Secure option set)
	conn, err := Connect(cfg, nil)
	assert.NoError(t, err)
	if assert.NotNil(t, conn) {
		defer conn.Close()
		assert.True(t, conn.Opts.Secure, "Connection options must have Secure: true for tls:// scheme")
		assert.Equal(t, -1, conn.Opts.MaxReconnect, "Zero-value MaxReconnects must normalize to -1 (infinite reconnects)")
		assert.Equal(t, 1*time.Second, conn.Opts.ReconnectWait)
		assert.Equal(t, 30*time.Second, conn.Opts.PingInterval)
		assert.Equal(t, 3, conn.Opts.MaxPingsOut)
	}
}

func TestNatsConfig_EffectiveSettingsAndDisableReconnect(t *testing.T) {
	zeroCfg := &NatsConfig{}
	ct, rw, rj, ft, pi, mr, mp := zeroCfg.EffectiveSettings()
	assert.Equal(t, 5*time.Second, ct)
	assert.Equal(t, 1*time.Second, rw)
	assert.Equal(t, 500*time.Millisecond, rj)
	assert.Equal(t, 5*time.Second, ft)
	assert.Equal(t, 30*time.Second, pi)
	assert.Equal(t, -1, mr)
	assert.Equal(t, 3, mp)

	disabledCfg := &NatsConfig{
		DisableReconnect: true,
		PingInterval:     120 * time.Second,
		MaxPingsOut:      5,
	}
	_, _, _, _, pi2, mr2, mp2 := disabledCfg.EffectiveSettings()
	assert.Equal(t, 120*time.Second, pi2)
	assert.Equal(t, 0, mr2)
	assert.Equal(t, 5, mp2)
}

func TestNatsConfig_JSONUnmarshalNativeYAMLShapes(t *testing.T) {
	rawJSON := `{
		"ip": "127.0.0.1",
		"port": "4222",
		"client_id": "watchdog-agent",
		"subject_prefix": "bastien-antigravity",
		"ping_interval": "120s",
		"ping_max": 3,
		"jetstream": {
			"enabled": true,
			"max_msg_size": 1048576
		},
		"tls": {
			"enabled": "false",
			"verify": "false"
		}
	}`
	var cfg NatsConfig
	require.NoError(t, json.Unmarshal([]byte(rawJSON), &cfg))
	assert.Equal(t, []string{"nats://127.0.0.1:4222"}, cfg.Servers)
	assert.Equal(t, 120*time.Second, cfg.PingInterval)
	assert.Equal(t, 3, cfg.MaxPingsOut)
	require.NotNil(t, cfg.JetStream)
	assert.True(t, cfg.JetStream.Enabled)
	assert.Equal(t, int32(1048576), cfg.JetStream.MaxMsgSize)
	require.NotNil(t, cfg.TLS)
	assert.False(t, cfg.TLS.Enabled)
}

func TestResolveNatsConfig_LocalPlaintextVsRemoteAutoMTLS(t *testing.T) {
	tmpDir := t.TempDir()
	caPath := filepath.Join(tmpDir, "ca.crt")
	certPath := filepath.Join(tmpDir, "watchdog-agent.crt")
	keyPath := filepath.Join(tmpDir, "watchdog-agent.key")
	for _, p := range []string{caPath, certPath, keyPath} {
		require.NoError(t, os.WriteFile(p, []byte("dummy-pem"), 0o600))
	}

	// 1. Local 127.0.0.1 target with tls.enabled=false remains plaintext even when cert files exist.
	localCore := dcore.NewConfigWithCapabilities(map[string]interface{}{
		"nats": map[string]interface{}{
			"ip":      "127.0.0.1",
			"port":    "4222",
			"servers": []string{"nats://127.0.0.1:4222"},
			"tls":     map[string]interface{}{"enabled": false},
		},
	})
	localCore.Common = dcore.CommonConfig{Name: "watchdog-agent"}
	localAC := &toolbox_config.AppConfig{
		Config: &distributed_config.Config{
			Config: localCore,
		},
		Local: map[string]interface{}{
			"watchdog_agent": map[string]interface{}{
				"tls": map[string]interface{}{
					"ca_file":   caPath,
					"cert_file": certPath,
					"key_file":  keyPath,
				},
			},
		},
	}
	localCfg, err := ResolveNatsConfig(localAC, "watchdog-agent")
	require.NoError(t, err)
	require.NotNil(t, localCfg.TLS)
	assert.False(t, localCfg.TLS.Enabled, "127.0.0.1 native dev must stay plaintext when tls.enabled=false")
	assert.Equal(t, certPath, localCfg.TLS.CertFile)

	// 2. Non-loopback Docker/Mesh target auto-activates mTLS when service-private certs exist on disk.
	remoteCore := dcore.NewConfigWithCapabilities(map[string]interface{}{
		"nats": map[string]interface{}{
			"ip":      "nats-server",
			"port":    "4222",
			"servers": []string{"nats://nats-server:4222"},
		},
	})
	remoteCore.Common = dcore.CommonConfig{Name: "watchdog-agent"}
	remoteAC := &toolbox_config.AppConfig{
		Config: &distributed_config.Config{
			Config: remoteCore,
		},
		Local: map[string]interface{}{
			"tls": map[string]interface{}{
				"ca_file":   caPath,
				"cert_file": certPath,
				"key_file":  keyPath,
			},
		},
	}
	remoteCfg, err := ResolveNatsConfig(remoteAC, "watchdog-agent")
	require.NoError(t, err)
	require.NotNil(t, remoteCfg.TLS)
	assert.True(t, remoteCfg.TLS.Enabled, "non-127.0.0.1 target must auto-enable mTLS when certs exist on disk")
	assert.True(t, remoteCfg.TLS.VerifyClient)
	assert.Equal(t, caPath, remoteCfg.TLS.CAFile)
	assert.Equal(t, certPath, remoteCfg.TLS.CertFile)
	assert.Equal(t, keyPath, remoteCfg.TLS.KeyFile)
}
