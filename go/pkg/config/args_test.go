// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Parses command-line overrides for service configuration parameters.
//
// DATA FLOW:
// OS Arguments -> Flag Parsing -> Config Overrides Map
//
// KEY PARAMETERS:
// - name: Target service/capability name.
// - host: Host/IP override.
// - port: Port override.
// -----------------------------------------------------------------------------

package config

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/stretchr/testify/assert"
)

func setupIsolatedArgsConfig(t *testing.T) *AppConfig {
	t.Helper()
	yamlPath := filepath.Join(t.TempDir(), "standalone.yaml")
	if err := os.WriteFile(yamlPath, []byte("common:\n  name: args-test\n  public_ip: 127.0.0.1\n"), 0644); err != nil {
		t.Fatalf("failed to write temp config: %v", err)
	}
	t.Setenv("CONFIG_PATH", yamlPath)
	t.Setenv("SHARED_CONFIG_PATH", "")
	oldArgs := os.Args
	t.Cleanup(func() { os.Args = oldArgs })
	os.Args = []string{"test_app"}

	ac, err := LoadConfig("standalone", nil)
	if err != nil {
		t.Fatalf("LoadConfig failed: %v", err)
	}
	return ac
}

func TestDockerGuard(t *testing.T) {
	// Setup Resolver in Docker Mode
	ac := setupIsolatedArgsConfig(t)
	ac.Resolver.IsDocker = true

	// Simulate CLI flags --host 1.2.3.4 --port 9999
	os.Args = []string{"test_app", "--host", "1.2.3.4", "--port", "9999"}

	args := ac.ParseCLIArgs(nil)

	// Verify they are ignored in Docker mode
	assert.Equal(t, "", args.Host, "Host should be ignored in Docker mode")
	assert.Equal(t, 0, args.Port, "Port should be ignored in Docker mode")
}

func TestNativeMode(t *testing.T) {
	// Setup Resolver in Native Mode
	ac := setupIsolatedArgsConfig(t)
	ac.Resolver.IsDocker = false

	// Simulate CLI flags --host 1.2.3.4 --port 9999
	os.Args = []string{"test_app", "--host", "1.2.3.4", "--port", "9999"}

	args := ac.ParseCLIArgs(nil)

	// Verify they are accepted in Native mode
	assert.Equal(t, "1.2.3.4", args.Host)
	assert.Equal(t, 9999, args.Port)
}
