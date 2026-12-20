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
	"reflect"
	"strconv"
	"strings"
	"time"

	"github.com/spf13/pflag"
)

// CLIArgs holds the standard microservice arguments.
type CLIArgs struct {
	Name       string
	Host       string
	Port       int
	GRPCHost   string
	GRPCPort   int
	Conf       string
	LogLevel   string
	Key        string
	Profile    string
	ConfigMode string
	Extra      map[string]string
}

// -----------------------------------------------------------------------------

type stdlibBoolFlag interface {
	IsBoolFlag() bool
}

type stdlibShadowValue struct {
	val      string
	isBool   bool
	original flag.Value
}

func (s *stdlibShadowValue) String() string {
	return s.val
}

func (s *stdlibShadowValue) Type() string {
	if s.isBool {
		return "bool"
	}
	return "custom"
}

func (s *stdlibShadowValue) Set(raw string) error {
	if s.original != nil {
		rv := reflect.ValueOf(s.original)
		if rv.Kind() == reflect.Ptr && !rv.IsNil() && rv.Elem().Kind() != reflect.Struct && rv.Elem().Kind() != reflect.Func {
			if clone, ok := reflect.New(rv.Type().Elem()).Interface().(flag.Value); ok {
				if err := clone.Set(raw); err != nil {
					return err
				}
			}
		}
	}
	s.val = raw
	return nil
}

// -----------------------------------------------------------------------------

func expectedStdlibPflagType(gf *flag.Flag) string {
	if g, ok := gf.Value.(flag.Getter); ok {
		switch g.Get().(type) {
		case bool:
			return "bool"
		case int:
			return "int"
		case int64:
			return "int64"
		case uint:
			return "uint"
		case uint64:
			return "uint64"
		case float64:
			return "float64"
		case time.Duration:
			return "duration"
		case string:
			return "string"
		}
	}
	if bf, ok := gf.Value.(stdlibBoolFlag); ok && bf.IsBoolFlag() {
		return "bool"
	}
	return ""
}

// -----------------------------------------------------------------------------

func registerTypedShadowFlag(fs *pflag.FlagSet, gf *flag.Flag, shorthand string) {
	if g, ok := gf.Value.(flag.Getter); ok {
		switch g.Get().(type) {
		case bool:
			def, _ := strconv.ParseBool(gf.DefValue)
			_ = fs.BoolP(gf.Name, shorthand, def, gf.Usage)
			return
		case int:
			def, _ := strconv.Atoi(gf.DefValue)
			_ = fs.IntP(gf.Name, shorthand, def, gf.Usage)
			return
		case int64:
			def, _ := strconv.ParseInt(gf.DefValue, 0, 64)
			_ = fs.Int64P(gf.Name, shorthand, def, gf.Usage)
			return
		case uint:
			u, _ := strconv.ParseUint(gf.DefValue, 0, 64)
			_ = fs.UintP(gf.Name, shorthand, uint(u), gf.Usage)
			return
		case uint64:
			def, _ := strconv.ParseUint(gf.DefValue, 0, 64)
			_ = fs.Uint64P(gf.Name, shorthand, def, gf.Usage)
			return
		case float64:
			def, _ := strconv.ParseFloat(gf.DefValue, 64)
			_ = fs.Float64P(gf.Name, shorthand, def, gf.Usage)
			return
		case time.Duration:
			def, _ := time.ParseDuration(gf.DefValue)
			_ = fs.DurationP(gf.Name, shorthand, def, gf.Usage)
			return
		case string:
			_ = fs.StringP(gf.Name, shorthand, gf.DefValue, gf.Usage)
			return
		}
	}
	bf, ok := gf.Value.(stdlibBoolFlag)
	isBool := ok && bf.IsBoolFlag()
	shadow := &stdlibShadowValue{
		val:      gf.DefValue,
		isBool:   isBool,
		original: gf.Value,
	}
	pf := fs.VarPF(shadow, gf.Name, shorthand, gf.Usage)
	if isBool {
		pf.NoOptDefVal = "true"
	}
}

// -----------------------------------------------------------------------------

// registerStdlibFlags mirrors service-owned flags already registered on Go's
// standard flag.CommandLine (e.g. watchdog-agent -build/-mode or web-interface -https)
// onto fs as read-only typed shadow flags preserving types, defaults, and 1-char
// shorthands without mutating flag.CommandLine values a second time.
func registerStdlibFlags(fs *pflag.FlagSet) error {
	var collisionErr error
	flag.CommandLine.VisitAll(func(gf *flag.Flag) {
		if collisionErr != nil || strings.HasPrefix(gf.Name, "test.") {
			return
		}
		if existing := fs.Lookup(gf.Name); existing != nil {
			expected := expectedStdlibPflagType(gf)
			if expected != "" && existing.Value.Type() != expected {
				collisionErr = fmt.Errorf("stdlib flag %q (type %s) conflicts with reserved toolbox flag (type %s)", gf.Name, expected, existing.Value.Type())
			}
			return
		}
		shorthand := ""
		if len(gf.Name) == 1 && fs.ShorthandLookup(gf.Name) == nil {
			shorthand = gf.Name
		}
		registerTypedShadowFlag(fs, gf, shorthand)
	})
	return collisionErr
}

// -----------------------------------------------------------------------------

// normalizeCLIArgs strips `go test` harness flags (-test.*) and normalizes Go
// stdlib single-dash flags (-build=false, -profile standalone, -https, -v=false, -p=standalone)
// to double-dash form when registered on fs, while preserving fail-fast errors on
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
			eq := strings.IndexByte(rest, '=')
			hasEq := eq >= 0
			name := rest
			if hasEq {
				name = rest[:eq]
			}
			if fs.Lookup(name) != nil && (len(name) > 1 || hasEq) {
				normalized = append(normalized, "--"+rest)
				continue
			}
			if hasEq && len(name) == 1 {
				if sh := fs.ShorthandLookup(name); sh != nil {
					normalized = append(normalized, "--"+sh.Name+rest[eq:])
					continue
				}
			}
		}
		normalized = append(normalized, arg)
	}
	return normalized
}

// -----------------------------------------------------------------------------

// ParseCLIArgsE parses standard and specific command line arguments and returns
// an error on malformed, type-conflicting, or unknown flags (fail-fast cold path).
// Preferred single-parser usage passes service-specific flags via specificFlags
// (e.g. BootstrapService("config-server", "store")). Services that also declare
// stdlib flags on flag.CommandLine MUST call flag.Parse() before LoadConfig/BootstrapService;
// ParseCLIArgsE mirrors those flags as read-only typed shadow flags without re-mutating them.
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
	configMode := fs.String("config_mode", "", "Configuration authority mode (LOCAL_ONLY, REMOTE_OPTIONAL, REMOTE_REQUIRED)")

	// Dynamic flags for extra arguments
	extras := make(map[string]*string)
	for _, f := range specificFlags {
		extras[f] = fs.String(f, "", fmt.Sprintf("Specific flag: %s", f))
	}

	// Mirror service-owned stdlib flag.CommandLine flags as read-only typed shadow flags
	if err := registerStdlibFlags(fs); err != nil {
		return nil, fmt.Errorf("failed to register stdlib CLI flags: %w", err)
	}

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
		Name:       serviceName,
		Conf:       *conf,
		LogLevel:   *logLevel,
		Key:        *key,
		Profile:    *profile,
		ConfigMode: strings.TrimSpace(*configMode),
		Extra:      make(map[string]string),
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
