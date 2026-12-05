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
	"testing"
	"time"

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
