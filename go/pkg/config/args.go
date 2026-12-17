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
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/spf13/pflag"
)

// CLIArgs holds the standard microservice arguments.
type CLIArgs struct {
	Name     string
	Host     string
	Port     int
	GRPCHost string
	GRPCPort int
	Conf     string
	LogLevel string
	Key      string
	Profile  string
	Extra    map[string]string
}

// -----------------------------------------------------------------------------

type stdlibBoolFlag interface {
	IsBoolFlag() bool
}

// registerStdlibFlags mirrors service-owned flags already registered on Go's
// standard flag.CommandLine (e.g. watchdog-agent -build/-mode or web-interface -https)
// onto fs as shadow flags so pflag validates them without mutating flag.CommandLine.
func registerStdlibFlags(fs *pflag.FlagSet) {
	flag.CommandLine.VisitAll(func(gf *flag.Flag) {
		if strings.HasPrefix(gf.Name, "test.") || fs.Lookup(gf.Name) != nil {
			return
		}
		if bf, ok := gf.Value.(stdlibBoolFlag); ok && bf.IsBoolFlag() {
			_ = fs.Bool(gf.Name, false, gf.Usage)
		} else {
			_ = fs.String(gf.Name, "", gf.Usage)
		}
	})
}

// -----------------------------------------------------------------------------

// normalizeCLIArgs strips `go test` harness flags (-test.*) and normalizes Go
// stdlib single-dash long flags (-build=false, -profile standalone, -https) to
// double-dash form when registered on fs, while preserving fail-fast errors on
// unknown flags or invalid flag values.
func normalizeCLIArgs(raw []string, fs *pflag.FlagSet) []string {
	normalized := make([]string, 0, len(raw))
	afterTerminator := false
	for i := 0; i < len(raw); i++ {
		arg := raw[i]
		if afterTerminator {
			normalized = append(normalized, arg)
			continue
		}
		if arg == "--" {
			afterTerminator = true
			normalized = append(normalized, arg)
			continue
		}
		if strings.HasPrefix(arg, "-test.") || strings.HasPrefix(arg, "--test.") {
			name := strings.TrimLeft(arg, "-")
			if !strings.Contains(name, "=") {
				if gf := flag.CommandLine.Lookup(name); gf != nil {
					if bf, ok := gf.Value.(stdlibBoolFlag); (!ok || !bf.IsBoolFlag()) && i+1 < len(raw) {
						i++
					}
				}
			}
			continue
		}
		if strings.HasPrefix(arg, "-") && !strings.HasPrefix(arg, "--") && len(arg) > 2 {
			rest := arg[1:]
			name := rest
			if eq := strings.IndexByte(rest, '='); eq >= 0 {
				name = rest[:eq]
			}
			if len(name) > 1 && fs.Lookup(name) != nil {
				normalized = append(normalized, "--"+rest)
				continue
			}
		}
		normalized = append(normalized, arg)
	}
	return normalized
}

// -----------------------------------------------------------------------------

// ParseCLIArgsE parses standard and specific command line arguments and returns
// an error on malformed or unknown flags (fail-fast cold path).
// It implements a "Docker Guard": if DOCKER_ENV=true, --host and --port are ignored.
func (ac *AppConfig) ParseCLIArgsE(specificFlags []string) (*CLIArgs, error) {
	fs := pflag.NewFlagSet(os.Args[0], pflag.ContinueOnError)

	// Standard flags
	name := fs.String("name", "", "Service name")
	host := fs.String("host", "", "Binding host IP")
	port := fs.Int("port", 0, "Binding port")
	grpcHost := fs.String("grpc_host", "", "GRPC Binding host IP")
	grpcPort := fs.Int("grpc_port", 0, "GRPC Binding port")
	conf := fs.String("conf", "", "Path to configuration file")
	logLevel := fs.String("log_level", "", "Logging level (DEBUG, INFO, etc.)")
	key := fs.String("key", "", "Path to RSA Public/Private key")
	profile := fs.StringP("profile", "p", "", "Configuration profile (e.g. standalone, production)")

	// Dynamic flags for extra arguments
	extras := make(map[string]*string)
	for _, f := range specificFlags {
		extras[f] = fs.String(f, "", fmt.Sprintf("Specific flag: %s", f))
	}

	// Mirror service-owned stdlib flag.CommandLine flags so services using `flag` + `BootstrapService` pass validation
	registerStdlibFlags(fs)

	// Parse (stripping Go test runner flags and normalizing stdlib single-dash long flags)
	if err := fs.Parse(normalizeCLIArgs(os.Args[1:], fs)); err != nil {
		if err == pflag.ErrHelp {
			os.Exit(0)
		}
		return nil, fmt.Errorf("failed to parse CLI flags: %w", err)
	}

	// Determine name with fallback to binary name
	serviceName := *name
	if serviceName == "" {
		serviceName = filepath.Base(os.Args[0])
	}

	result := &CLIArgs{
		Name:     serviceName,
		Conf:     *conf,
		LogLevel: *logLevel,
		Key:      *key,
		Profile:  *profile,
		Extra:    make(map[string]string),
	}

	// If key provided, set it as ENV override for the decryption engine (Private Key)
	if *key != "" {
		_ = os.Setenv("BASTIEN_PRIVATE_KEY_PATH", *key)
	}

	// Apply Docker Guard
	if ac.Resolver.IsDocker {
		if *host != "" || *port != 0 || *grpcHost != "" || *grpcPort != 0 {
			ac.Logger.Info("Toolbox: Running in Docker. Ignoring CLI overrides for network flags to preserve network-aware resolution.")
		}
		result.Host = ""
		result.Port = 0
		result.GRPCHost = ""
		result.GRPCPort = 0
	} else {
		result.Host = *host
		result.Port = *port
		result.GRPCHost = *grpcHost
		result.GRPCPort = *grpcPort
	}

	result.Conf = *conf
	for k, v := range extras {
		result.Extra[k] = *v
	}

	return result, nil
}

// ParseCLIArgs parses standard and specific command line arguments.
// Retained for direct backward-compatible callers; LoadConfig uses ParseCLIArgsE.
func (ac *AppConfig) ParseCLIArgs(specificFlags []string) *CLIArgs {
	args, err := ac.ParseCLIArgsE(specificFlags)
	if err != nil {
		ac.Logger.Error("Error parsing flags: %v", err)
		return &CLIArgs{
			Name:  filepath.Base(os.Args[0]),
			Extra: make(map[string]string),
		}
	}
	return args
}
