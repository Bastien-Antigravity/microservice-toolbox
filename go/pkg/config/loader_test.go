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
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"encoding/pem"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	distconf "github.com/Bastien-Antigravity/distributed-config"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/connectivity"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/spf13/pflag"
	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestAppConfig_LoadConfigFactory(t *testing.T) {
	yamlContent := `
common:
  name: factory-app
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
`
	yamlPath := filepath.Join(t.TempDir(), "test.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	require.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	ac, err := LoadConfig("test", nil)
	require.NoError(t, err)

	assert.NotNil(t, ac)
	assert.Equal(t, "test", ac.Profile)
}

func TestAppConfig_AddressResolution(t *testing.T) {
	yamlContent := `
common:
  name: test-app
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
  test-service:
    ip: 1.2.3.4
    port: "8080"
    grpc_ip: 1.2.3.5
    grpc_port: "8081"
    rest_ip: 1.2.3.6
    rest_port: "8082"
  fallback-service:
    ip: 1.2.3.7
    port: "9090"
    grpc_port: "9091"
    rest_port: "9092"
`
	yamlPath := filepath.Join(t.TempDir(), "test.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	require.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	ac, err := LoadConfig("test", nil)
	require.NoError(t, err)

	addr, err := ac.GetListenAddr("test-service")
	assert.NoError(t, err)
	assert.Equal(t, "1.2.3.4:8080", addr)

	grpcAddr, err := ac.GetGRPCListenAddr("test-service")
	assert.NoError(t, err)
	assert.Equal(t, "1.2.3.5:8081", grpcAddr)

	restAddr, err := ac.GetRESTAddr("test-service")
	assert.NoError(t, err)
	assert.Equal(t, "1.2.3.6:8082", restAddr)

	// Fallback tests (when grpc_ip / rest_ip are omitted, fallback to ip)
	grpcFallback, err := ac.GetGRPCListenAddr("fallback-service")
	assert.NoError(t, err)
	assert.Equal(t, "1.2.3.7:9091", grpcFallback)

	restFallback, err := ac.GetRESTAddr("fallback-service")
	assert.NoError(t, err)
	assert.Equal(t, "1.2.3.7:9092", restFallback)
}

func TestAppConfig_MissingFileReturnsError(t *testing.T) {
	// No file exists for this profile
	_ = os.Remove("nonexistent.yaml")
	ac, _ := LoadConfig("nonexistent", nil)
	if ac == nil {
		return // LoadConfig returned error — correct
	}
	// Even if it returns an AppConfig, addresses should fail
	_, err := ac.GetListenAddr("anything")
	assert.Error(t, err)
}

func TestDeepMerge(t *testing.T) {
	dst := map[string]interface{}{
		"a": 1,
		"b": map[string]interface{}{
			"c": 2,
		},
	}
	src := map[string]interface{}{
		"b": map[string]interface{}{
			"d": 3,
		},
		"e": 4,
	}

	result := DeepMerge(dst, src)

	assert.Equal(t, 1, result["a"])
	assert.Equal(t, 4, result["e"])

	bMap := result["b"].(map[string]interface{})
	assert.Equal(t, 2, bMap["c"])
	assert.Equal(t, 3, bMap["d"])
}

func TestAppConfig_EnsurePath(t *testing.T) {
	// Initialize ac with a minimal Config using the factory method
	ac := &AppConfig{
		Config:   distconf.New("standalone"),
		Logger:   nil,
		Resolver: nil,
	}

	ac.ensurePath("capabilities.new-service")
	_, ok := ac.LookupCapabilityMap("new-service")
	assert.True(t, ok)
}

func TestAppConfig_Secrets(t *testing.T) {
	// 1. Setup an ephemeral RSA-2048 test key generated at runtime (zero static PEM literals in repo)
	privKey, err := rsa.GenerateKey(rand.Reader, 2048)
	assert.NoError(t, err)
	privPEM := pem.EncodeToMemory(&pem.Block{
		Type:  "RSA PRIVATE KEY",
		Bytes: x509.MarshalPKCS1PrivateKey(privKey),
	})

	tempDir := t.TempDir()
	privPath := filepath.Join(tempDir, "private.pem")
	err = os.WriteFile(privPath, privPEM, 0600)
	assert.NoError(t, err)

	// We'll mock the encrypted value in an isolated temporary test yaml
	yamlContent := `
capabilities:
  db:
    password: ENC(dummy)
`
	configPath := filepath.Join(tempDir, "decrypt_test.yaml")
	err = os.WriteFile(configPath, []byte(yamlContent), 0644)
	assert.NoError(t, err)

	t.Setenv("CONFIG_PATH", configPath)
	t.Setenv("BASTIEN_PRIVATE_KEY_PATH", privPath)

	// Load
	ac, _ := LoadConfig("standalone", nil)
	assert.NotNil(t, ac)

	// Verify it remains encrypted in the raw config
	caps, ok := ac.Config.LookupCapabilityMap("db")
	assert.True(t, ok)
	assert.Equal(t, "ENC(dummy)", caps["password"])

	// For the sake of this unit test, we just want to ensure DecryptSecret can be called.
	// We won't actually decrypt "dummy" as it's not a real ciphertext.
	_, err = ac.DecryptSecret("ENC(dummy)")
	// It might error due to invalid b64 or key mismatch, but the interface exists.
	assert.Error(t, err)
}

func TestAppConfig_KeyFlag(t *testing.T) {
	yamlContent := "common: {name: key-test}"
	yamlPath := filepath.Join(t.TempDir(), "keytest.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	assert.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	// Mock os.Args
	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()
	os.Args = []string{"cmd", "--key", "/tmp/my-key.pem"}

	ac := &AppConfig{
		Config:   distconf.New("keytest"),
		Logger:   logger.EnsureSafeLogger(nil),
		Resolver: connectivity.NewResolver(),
	}
	_, err = ac.ParseCLIArgsE(nil)
	assert.NoError(t, err)

	assert.Equal(t, "/tmp/my-key.pem", os.Getenv("BASTIEN_PRIVATE_KEY_PATH"))
	_ = os.Unsetenv("BASTIEN_PRIVATE_KEY_PATH")
}

func TestAppConfig_AutoLoadPublicKey(t *testing.T) {
	tmpDir := t.TempDir()
	pubPath := filepath.Join(tmpDir, "public.pem")
	keyContent := "test-key-content"
	err := os.WriteFile(pubPath, []byte(keyContent), 0644)
	assert.NoError(t, err)

	yamlPath := filepath.Join(tmpDir, "standalone.yaml")
	err = os.WriteFile(yamlPath, []byte("common:\n  name: pubkey-test\n"), 0644)
	assert.NoError(t, err)

	t.Setenv("CONFIG_PATH", yamlPath)
	t.Setenv("BASTIEN_PUBLIC_KEY_PATH", pubPath)

	// Load config - it should automatically find public.pem
	ac, err := LoadConfig("standalone", nil)
	assert.NoError(t, err)

	// Check if it's in Common.PublicKey
	assert.Equal(t, keyContent, ac.Config.Common.PublicKey)
}

func TestAppConfig_GetLocal(t *testing.T) {
	ac := &AppConfig{
		Config: distconf.New("standalone"),
		Local: map[string]interface{}{
			"local_setting": "value_xyz",
			"nested": map[string]interface{}{
				"val": 123,
				"key": "nested_value",
			},
		},
	}
	val := ac.GetLocal("local_setting")
	if val != "value_xyz" {
		t.Errorf("expected value_xyz, got %v", val)
	}

	nestedVal := ac.GetLocal("nested.val")
	if nestedVal != 123 {
		t.Errorf("expected 123, got %v", nestedVal)
	}

	nestedKey := ac.GetLocal("nested.key")
	if nestedKey != "nested_value" {
		t.Errorf("expected nested_value, got %v", nestedKey)
	}
	assert.Nil(t, ac.GetLocal("nested.missing"))

	// Test GetLocalString
	assert.Equal(t, "value_xyz", ac.GetLocalString("local_setting"))
	assert.Equal(t, "nested_value", ac.GetLocalString("nested.key"))
	assert.Equal(t, "123", ac.GetLocalString("nested.val"))
	assert.Equal(t, "", ac.GetLocalString("nested.missing"))
}

func TestAppConfig_UnmarshalLocal(t *testing.T) {
	ac := &AppConfig{
		Local: map[string]interface{}{
			"local_setting": "value_xyz",
			"item_count":    3,
		},
	}

	type Config struct {
		LocalSetting string `yaml:"local_setting"`
		ItemCount    int    `yaml:"item_count"`
	}

	var cfg Config
	err := ac.UnmarshalLocal(&cfg)
	assert.NoError(t, err)
	assert.Equal(t, "value_xyz", cfg.LocalSetting)
	assert.Equal(t, 3, cfg.ItemCount)
}

func TestAppConfig_GetLocalEmpty(t *testing.T) {
	ac := &AppConfig{
		Config: distconf.New("standalone"),
		Logger: logger.EnsureSafeLogger(nil),
	}
	// Local is nil
	assert.Nil(t, ac.GetLocal("anything"))
}

func TestAppConfig_DecryptPlaintextPassthrough(t *testing.T) {
	ac := &AppConfig{
		Config: distconf.New("standalone"),
		Logger: logger.EnsureSafeLogger(nil),
	}

	// Non-ENC strings pass through unchanged
	val, err := ac.DecryptSecret("normal_pass")
	assert.NoError(t, err)
	assert.Equal(t, "normal_pass", val)

	// Empty string
	val, err = ac.DecryptSecret("")
	assert.NoError(t, err)
	assert.Equal(t, "", val)

	// Missing closing paren — not a valid ENC block
	val, err = ac.DecryptSecret("ENC(no-close")
	assert.NoError(t, err)
	assert.Equal(t, "ENC(no-close", val)

	// Not starting with ENC(
	val, err = ac.DecryptSecret("not-ENC(data)")
	assert.NoError(t, err)
	assert.Equal(t, "not-ENC(data)", val)
}

func TestAppConfig_GRPCMissingReturnsError(t *testing.T) {
	// Create config with no grpc_ip/grpc_port
	yamlContent := `
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
  svc:
    ip: 1.2.3.4
    port: "8080"
`
	yamlPath := filepath.Join(t.TempDir(), "test.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	require.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	ac, err := LoadConfig("test", nil)
	require.NoError(t, err)

	addr, err := ac.GetGRPCListenAddr("svc")
	assert.Error(t, err, "gRPC should return error when grpc_port is missing")
	assert.Empty(t, addr)
}

func TestAppConfig_SetLogger(t *testing.T) {
	ac := &AppConfig{
		Config: distconf.New("standalone"),
		Logger: logger.EnsureSafeLogger(nil),
	}

	// SetLogger(nil) should not panic and should leave a usable logger
	ac.SetLogger(nil)
	assert.NotNil(t, ac.Logger, "SetLogger(nil) should wrap safely")
}

func TestAppConfig_CLIOverrideScope(t *testing.T) {
	yamlContent := `
common:
  name: my-svc
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
  my-svc:
    ip: "0.0.0.0"
    port: "9000"
  other-svc:
    ip: "0.0.0.0"
    port: "9001"
`
	yamlPath := filepath.Join(t.TempDir(), "test.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	require.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()
	os.Args = []string{"cmd", "--name", "my-svc", "--host", "10.0.0.1", "--port", "5555"}

	ac, err := LoadConfig("test", nil)
	require.NoError(t, err)

	// Target capability (my-svc from common.name) should be overridden
	addr, err := ac.GetListenAddr("my-svc")
	assert.NoError(t, err)
	assert.Equal(t, "10.0.0.1:5555", addr)

	// Other capability should NOT be affected
	addr2, err := ac.GetListenAddr("other-svc")
	assert.NoError(t, err)
	assert.Equal(t, "0.0.0.0:9001", addr2)
}

func TestAppConfig_DuplicatePorts(t *testing.T) {
	yamlContent := `
common:
  name: test-app
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
  svc1:
    ip: "127.0.0.1"
    port: "8080"
  svc2:
    ip: "127.0.0.1"
    port: "8080"
`
	yamlPath := filepath.Join(t.TempDir(), "test.yaml")
	err := os.WriteFile(yamlPath, []byte(yamlContent), 0644)
	assert.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlPath)

	_, err = LoadConfig("test", nil)
	assert.Error(t, err)
	assert.Contains(t, err.Error(), "duplicate endpoint detected")

	// Verify IPv6 wildcard collision detection
	yamlV6 := `
common:
  name: test-app-v6
capabilities:
  log_server:
    ip: "127.0.0.2"
    port: "19020"
  config_server:
    ip: "127.0.0.2"
    port: "19306"
  svc1:
    ip: "[::]"
    port: "8090"
  svc2:
    ip: "[::1]"
    port: "8090"
`
	yamlV6Path := filepath.Join(t.TempDir(), "test_v6.yaml")
	err = os.WriteFile(yamlV6Path, []byte(yamlV6), 0644)
	assert.NoError(t, err)
	t.Setenv("CONFIG_PATH", yamlV6Path)

	_, err = LoadConfig("test", nil)
	assert.Error(t, err)
	assert.Contains(t, err.Error(), "duplicate endpoint detected")
}

func TestAppConfig_GetLocalTLSConfig(t *testing.T) {
	boolFalse := false
	boolTrue := true

	t.Run("service key takes precedence over local.tls", func(t *testing.T) {
		ac := &AppConfig{
			Config: distconf.New("standalone"),
			Local: map[string]interface{}{
				"tls": map[string]interface{}{
					"cert_file": "/etc/bastien/certs/default.crt",
					"key_file":  "/etc/bastien/certs/default.key",
					"ca_file":   "/etc/bastien/certs/ca.crt",
				},
				"tele-remote": map[string]interface{}{
					"tls": map[string]interface{}{
						"cert_file":     " /etc/bastien/certs/tele-remote.crt ",
						"key_file":      " /etc/bastien/certs/tele-remote.key ",
						"ca_file":       " /etc/bastien/certs/fleet-ca.crt ",
						"verify_client": "false",
					},
				},
			},
		}

		cfg := ac.GetLocalTLSConfig("tele-remote")
		assert.Equal(t, "/etc/bastien/certs/tele-remote.crt", cfg.CertFile)
		assert.Equal(t, "/etc/bastien/certs/tele-remote.key", cfg.KeyFile)
		assert.Equal(t, "/etc/bastien/certs/fleet-ca.crt", cfg.CAFile)
		if assert.NotNil(t, cfg.VerifyClient) {
			assert.False(t, *cfg.VerifyClient)
		}
		assert.False(t, cfg.ShouldVerifyClient())
	})

	t.Run("normalized dash and underscore service key lookup", func(t *testing.T) {
		ac := &AppConfig{
			Config: distconf.New("standalone"),
			Local: map[string]interface{}{
				"tele_remote": map[string]interface{}{
					"tls": map[string]interface{}{
						"cert_file":     "/certs/tr.crt",
						"key_file":      "/certs/tr.key",
						"ca_file":       "/certs/ca.crt",
						"verify_client": true,
					},
				},
			},
		}

		cfg := ac.GetLocalTLSConfig("tele-remote")
		assert.Equal(t, "/certs/tr.crt", cfg.CertFile)
		assert.Equal(t, "/certs/tr.key", cfg.KeyFile)
		assert.Equal(t, "/certs/ca.crt", cfg.CAFile)
		assert.True(t, cfg.ShouldVerifyClient())
	})

	t.Run("fallback to local.tls when service key missing", func(t *testing.T) {
		ac := &AppConfig{
			Config: distconf.New("standalone"),
			Local: map[string]interface{}{
				"tls": map[string]interface{}{
					"cert_file": "/certs/container.crt",
					"key_file":  "/certs/container.key",
					"ca_file":   "/certs/ca.crt",
				},
			},
		}

		cfg := ac.GetLocalTLSConfig("unknown-service")
		assert.Equal(t, "/certs/container.crt", cfg.CertFile)
		assert.Equal(t, "/certs/container.key", cfg.KeyFile)
		assert.Equal(t, "/certs/ca.crt", cfg.CAFile)
		assert.Nil(t, cfg.VerifyClient)
		assert.True(t, cfg.ShouldVerifyClient())
	})

	t.Run("ignores capabilities section", func(t *testing.T) {
		dist := distconf.New("standalone")
		dist.ReplaceCapabilities(map[string]interface{}{
			"tele-remote": map[string]interface{}{
				"tls": map[string]interface{}{
					"cert_file": "/bad/from-capabilities.crt",
					"key_file":  "/bad/from-capabilities.key",
				},
			},
		})
		ac := &AppConfig{Config: dist}

		cfg := ac.GetLocalTLSConfig("tele-remote")
		assert.Equal(t, LocalTLSConfig{}, cfg)
	})

	t.Run("ShouldVerifyClient defaults and overrides", func(t *testing.T) {
		assert.False(t, (LocalTLSConfig{}).ShouldVerifyClient())
		assert.True(t, (LocalTLSConfig{CAFile: "/certs/ca.crt"}).ShouldVerifyClient())
		assert.False(t, (LocalTLSConfig{CAFile: "/certs/ca.crt", VerifyClient: &boolFalse}).ShouldVerifyClient())
		assert.True(t, (LocalTLSConfig{CAFile: "", VerifyClient: &boolTrue}).ShouldVerifyClient())
	})
}

func TestAppConfig_ScopedSecretDecryptionAndSplitAdvertiseHost(t *testing.T) {
	keysDir := t.TempDir()
	t.Setenv("BASTIEN_PRIVATE_KEY", "")
	t.Setenv("BASTIEN_PRIVATE_KEY_PATH", "")
	t.Setenv("BASTIEN_KEYS_DIR", keysDir)

	notifPub, notifPriv, err := distconf.GenerateEphemeralKeyPair(2048)
	assert.NoError(t, err)
	telePub, telePriv, err := distconf.GenerateEphemeralKeyPair(2048)
	assert.NoError(t, err)

	assert.NoError(t, os.WriteFile(filepath.Join(keysDir, "notif-server.pem"), []byte(notifPriv), 0600))
	assert.NoError(t, os.WriteFile(filepath.Join(keysDir, "tele-remote.pem"), []byte(telePriv), 0600))

	notifCipher, err := distconf.Encrypt("notif-only-token", notifPub)
	assert.NoError(t, err)
	teleCipher, err := distconf.Encrypt("tele-only-token", telePub)
	assert.NoError(t, err)

	// 1. notif-server config resolves own bind_ip and decrypts only notif-server.pem secrets.
	notifYAML := `
common:
  name: notif-server
capabilities:
  notif_server:
    ip: "0.0.0.0"
    bind_ip: "0.0.0.0"
    advertise_ip: "100.64.0.22"
    port: "1026"
    grpc_port: "1027"
    rest_port: "1029"
`
	notifPath := filepath.Join(t.TempDir(), "notif.yaml")
	assert.NoError(t, os.WriteFile(notifPath, []byte(notifYAML), 0644))
	t.Setenv("CONFIG_PATH", notifPath)

	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()
	os.Args = []string{"notif-server"}

	notifAC, err := LoadConfig("standalone", nil)
	assert.NoError(t, err)

	ownAddr, err := notifAC.GetListenAddr("notif_server")
	assert.NoError(t, err)
	assert.Equal(t, "0.0.0.0:1026", ownAddr)

	plainNotif, err := notifAC.DecryptSecret(notifCipher)
	assert.NoError(t, err)
	assert.Equal(t, "notif-only-token", plainNotif)

	_, crossErr := notifAC.DecryptSecret(teleCipher)
	assert.Error(t, crossErr, "notif-server must not decrypt tele-remote ciphertext")

	// 2. Peer web-interface config resolves notif_server via advertise_ip.
	peerYAML := `
common:
  name: web-interface
capabilities:
  notif_server:
    ip: "0.0.0.0"
    bind_ip: "0.0.0.0"
    advertise_ip: "100.64.0.22"
    port: "1026"
    grpc_port: "1027"
    rest_port: "1029"
`
	peerPath := filepath.Join(t.TempDir(), "peer.yaml")
	assert.NoError(t, os.WriteFile(peerPath, []byte(peerYAML), 0644))
	t.Setenv("CONFIG_PATH", peerPath)
	os.Args = []string{"web-interface"}

	peerAC, err := LoadConfig("standalone", nil)
	assert.NoError(t, err)

	peerTCP, err := peerAC.GetListenAddr("notif_server")
	assert.NoError(t, err)
	assert.Equal(t, "100.64.0.22:1026", peerTCP)

	peerGRPC, err := peerAC.GetGRPCListenAddr("notif_server")
	assert.NoError(t, err)
	assert.Equal(t, "100.64.0.22:1027", peerGRPC)

	peerREST, err := peerAC.GetRESTAddr("notif_server")
	assert.NoError(t, err)
	assert.Equal(t, "100.64.0.22:1029", peerREST)
}

func TestAppConfig_ProductionProfileBootAgainstSeededServer_NoPortCollision(t *testing.T) {
	yamlContent := `
common:
  name: web-interface
capabilities:
  log_server:
    ip: "127.0.0.1"
    port: "19020"
  config_server:
    ip: "127.0.0.1"
    port: "13306"
  web_interface:
    ip: "127.0.0.1"
    port: "15000"
  rag_engine:
    ip: "127.0.0.1"
    port: "18090"
`
	yamlPath := filepath.Join(t.TempDir(), "clean.yaml")
	require.NoError(t, os.WriteFile(yamlPath, []byte(yamlContent), 0644))
	t.Setenv("CONFIG_PATH", yamlPath)

	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()
	os.Args = []string{"web-interface"}

	ac, err := LoadConfig("standalone", nil)
	require.NoError(t, err)
	defer func() { _ = ac.Close() }()

	// Adding a bracketed IPv6 wildcard on an already-claimed port must fail via distributed-config delegation.
	ac.Config.SetCapability("svc1", map[string]interface{}{"ip": "[::]", "port": "18090"})
	err = ac.ValidateUniquePorts()
	require.Error(t, err)
	assert.Contains(t, err.Error(), "duplicate endpoint detected")
	assert.NotContains(t, err.Error(), "[[::]]", "bracketed IPv6 host must not be double-bracketed")
}

func TestAppConfig_FailFastOverridesAndInvalidCLI(t *testing.T) {
	tmpDir := t.TempDir()
	validPath := filepath.Join(tmpDir, "standalone.yaml")
	require.NoError(t, os.WriteFile(validPath, []byte("common:\n  name: failfast-app\n"), 0644))

	// 1. Non-existent explicit CONFIG_PATH must fail fast
	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()
	os.Args = []string{"failfast-app"}
	t.Setenv("CONFIG_PATH", filepath.Join(tmpDir, "missing.yaml"))
	_, err := LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "explicit CONFIG_PATH")

	// 2. Invalid CLI flag must fail fast
	t.Setenv("CONFIG_PATH", validPath)
	os.Args = []string{"failfast-app", "--definitely-invalid-flag"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	// 3. Explicit --conf pointing to missing file must fail fast
	os.Args = []string{"failfast-app", "--conf", filepath.Join(tmpDir, "no_such_override.yaml")}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "failed to apply configuration override")

	// 4. Explicit --conf containing malformed YAML must fail fast
	badYAML := filepath.Join(tmpDir, "bad_override.yaml")
	require.NoError(t, os.WriteFile(badYAML, []byte("local:\n  broken: [unterminated\n"), 0644))
	os.Args = []string{"failfast-app", "--conf", badYAML}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "failed to parse YAML override")
}

type repeatableTagFlag []string

func (r *repeatableTagFlag) String() string {
	return strings.Join(*r, ",")
}

func (r *repeatableTagFlag) Set(val string) error {
	if val == "INVALID" {
		return fmt.Errorf("rejected tag %q", val)
	}
	*r = append(*r, val)
	return nil
}

func TestAppConfig_StdlibCommandLineFlagsAndSingleDashCompatibility(t *testing.T) {
	tmpDir := t.TempDir()
	validPath := filepath.Join(tmpDir, "standalone.yaml")
	require.NoError(t, os.WriteFile(validPath, []byte("common:\n  name: watchdog-agent\n"), 0644))
	t.Setenv("CONFIG_PATH", validPath)

	origCmdLine := flag.CommandLine
	defer func() { flag.CommandLine = origCmdLine }()

	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()

	// 1. Reproduce real watchdog-agent startup sequence: flag.CommandLine.Parse() -> LoadConfig()
	testFS := flag.NewFlagSet("watchdog-agent", flag.ContinueOnError)
	buildFlag := testFS.Bool("build", true, "Automatically build binaries on startup")
	modeFlag := testFS.String("mode", "", "Operational mode")
	httpsFlag := testFS.Bool("https", false, "Enable HTTPS mode")
	timeoutFlag := testFS.Duration("timeout", 5*time.Second, "Request timeout")
	workersFlag := testFS.Int("workers", 2, "Worker count")
	verboseFlag := testFS.Bool("v", false, "Verbose logging")
	profileFlag := testFS.String("profile", "standalone", "Configuration profile")
	flag.CommandLine = testFS

	os.Args = []string{
		"watchdog-agent",
		"-build=false",
		"-https",
		"-mode", "supervisor",
		"-timeout=3s",
		"-workers", "6",
		"-v",
		"--profile", "standalone",
	}
	require.NoError(t, flag.CommandLine.Parse(os.Args[1:]))
	ac, err := LoadConfig("production", nil)
	require.NoError(t, err)
	assert.False(t, *buildFlag, "stdlib buildFlag must receive false")
	assert.Equal(t, "supervisor", *modeFlag, "stdlib modeFlag must receive supervisor")
	assert.True(t, *httpsFlag, "stdlib httpsFlag must receive true")
	assert.Equal(t, 3*time.Second, *timeoutFlag, "stdlib timeoutFlag must receive 3s")
	assert.Equal(t, 6, *workersFlag, "stdlib workersFlag must receive 6")
	assert.True(t, *verboseFlag, "stdlib 1-char verboseFlag must receive true")
	assert.Equal(t, "standalone", *profileFlag)
	assert.Equal(t, "standalone", ac.Profile)

	// 2. Single-dash profile= syntax (web-interface / watchdog-agent)
	os.Args = []string{"watchdog-agent", "-https", "-mode", "supervisor", "-profile=standalone"}
	ac, err = LoadConfig("production", nil)
	require.NoError(t, err)
	assert.Equal(t, "standalone", ac.Profile)

	// 3. Invalid boolean value on stdlib flag must still fail fast
	os.Args = []string{"watchdog-agent", "-build=notabool"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	// 4. Unregistered single-dash long flag must still fail fast
	os.Args = []string{"watchdog-agent", "-unknown-flag=false"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")
}

func TestAppConfig_StdlibFlagTypesShorthandsAndCollisionFailFast(t *testing.T) {
	tmpDir := t.TempDir()
	validPath := filepath.Join(tmpDir, "standalone.yaml")
	require.NoError(t, os.WriteFile(validPath, []byte("common:\n  name: cli-guard-svc\n"), 0644))
	t.Setenv("CONFIG_PATH", validPath)

	origCmdLine := flag.CommandLine
	defer func() { flag.CommandLine = origCmdLine }()

	oldArgs := os.Args
	defer func() { os.Args = oldArgs }()

	// 1. Preserve non-bool types, real defaults, 1-char shorthands, and zero custom flag double-mutation
	testFS := flag.NewFlagSet("cli-guard-svc", flag.ContinueOnError)
	testFS.Bool("build", true, "Build toggle")
	testFS.Duration("timeout", 5*time.Second, "Timeout")
	testFS.Int("workers", 2, "Workers")
	testFS.Bool("v", true, "Verbose")
	testFS.Int("n", 1, "Count")
	var tags repeatableTagFlag
	testFS.Var(&tags, "tag", "Repeatable tag")
	flag.CommandLine = testFS

	// Verify shadow FlagSet preserves real DefValue metadata
	probeFS := pflag.NewFlagSet("probe", pflag.ContinueOnError)
	require.NoError(t, registerStdlibFlags(probeFS))
	require.NotNil(t, probeFS.Lookup("build"))
	assert.Equal(t, "true", probeFS.Lookup("build").DefValue)
	require.NotNil(t, probeFS.Lookup("timeout"))
	assert.Equal(t, "5s", probeFS.Lookup("timeout").DefValue)
	assert.Equal(t, "duration", probeFS.Lookup("timeout").Value.Type())
	require.NotNil(t, probeFS.ShorthandLookup("v"))
	require.NotNil(t, probeFS.ShorthandLookup("n"))

	// Invalid non-boolean stdlib flag values must fail fast even before flag.Parse
	os.Args = []string{"cli-guard-svc", "-timeout=not-a-duration"}
	_, err := LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	os.Args = []string{"cli-guard-svc", "-workers=not-an-int"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	// Single-char flags (-v, -v=false, -n 4, -n=4, -p=standalone) succeed; invalid/unknown fail fast
	os.Args = []string{"cli-guard-svc", "-v=false", "-n", "4", "-p=standalone"}
	ac, err := LoadConfig("production", nil)
	require.NoError(t, err)
	assert.Equal(t, "standalone", ac.Profile)

	os.Args = []string{"cli-guard-svc", "-v", "-n=8"}
	_, err = LoadConfig("standalone", nil)
	require.NoError(t, err)

	os.Args = []string{"cli-guard-svc", "-v=notabool"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	os.Args = []string{"cli-guard-svc", "-z"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	// Custom flag.Value: real startup parse + LoadConfig must NOT invoke Set() twice
	os.Args = []string{"cli-guard-svc", "-tag", "alpha"}
	require.NoError(t, flag.CommandLine.Parse(os.Args[1:]))
	_, err = LoadConfig("standalone", nil)
	require.NoError(t, err)
	assert.Equal(t, repeatableTagFlag{"alpha"}, tags, "ParseCLIArgsE must not double-mutate custom flag.Value")

	// Invalid custom flag.Value must fail fast via detached clone validation
	os.Args = []string{"cli-guard-svc", "-tag=INVALID"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "invalid CLI arguments")

	// 2. Type-incompatible collision with reserved toolbox flag (--port is int) must fail fast
	conflictFS := flag.NewFlagSet("conflict-svc", flag.ContinueOnError)
	conflictFS.Bool("port", false, "Conflicting bool port flag")
	flag.CommandLine = conflictFS
	os.Args = []string{"conflict-svc"}
	_, err = LoadConfig("standalone", nil)
	require.Error(t, err)
	assert.Contains(t, err.Error(), "conflicts with reserved toolbox flag")
}

func BenchmarkAppConfig_GetListenAddr(b *testing.B) {
	yamlContent := "common:\n  name: bench-svc\ncapabilities:\n  bench_svc:\n    ip: \"127.0.0.1\"\n    port: \"19123\"\n"
	yamlPath := filepath.Join(b.TempDir(), "standalone.yaml")
	if err := os.WriteFile(yamlPath, []byte(yamlContent), 0600); err != nil {
		b.Fatalf("write yaml: %v", err)
	}
	b.Setenv("CONFIG_PATH", yamlPath)
	oldArgs := os.Args
	os.Args = []string{"bench-svc"}
	defer func() { os.Args = oldArgs }()

	ac, err := LoadConfig("standalone", nil)
	if err != nil {
		b.Fatalf("LoadConfig: %v", err)
	}
	defer func() { _ = ac.Close() }()

	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		addr, aErr := ac.GetListenAddr("bench_svc")
		if aErr != nil || addr == "" {
			b.Fatalf("unexpected GetListenAddr failure: %q %v", addr, aErr)
		}
	}
}

func BenchmarkAppConfig_Status(b *testing.B) {
	yamlContent := "common:\n  name: bench-svc\ncapabilities:\n  bench_svc:\n    ip: \"127.0.0.1\"\n    port: \"19124\"\n"
	yamlPath := filepath.Join(b.TempDir(), "standalone.yaml")
	if err := os.WriteFile(yamlPath, []byte(yamlContent), 0600); err != nil {
		b.Fatalf("write yaml: %v", err)
	}
	b.Setenv("CONFIG_PATH", yamlPath)
	oldArgs := os.Args
	os.Args = []string{"bench-svc"}
	defer func() { os.Args = oldArgs }()

	ac, err := LoadConfig("standalone", nil)
	if err != nil {
		b.Fatalf("LoadConfig: %v", err)
	}
	defer func() { _ = ac.Close() }()

	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if !ac.Status().Ready {
			b.Fatal("expected Ready status")
		}
	}
}
