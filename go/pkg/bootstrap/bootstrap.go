package bootstrap

// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Standardized entrypoint and bootstrap ritual for Go microservices in the
// Bastien-Antigravity fleet. Auto-detects runtime environment (Local vs Docker),
// loads layered distributed configuration, and binds Universal Logger.
//
// DATA FLOW:
// CLI / OS Environment -> LoadConfig() -> unilog.InitWithOptions() -> (AppConfig, Logger)
//
// KEY PARAMETERS:
// - serviceName: Unique identifier for the microservice.
// - specificFlags: Optional CLI arguments passed to configuration loader.
// -----------------------------------------------------------------------------

import (
	"fmt"
	"os"
	"strings"

	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/trace"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"
	unilog "github.com/Bastien-Antigravity/universal-logger/src/bootstrap"
	unilog_config "github.com/Bastien-Antigravity/universal-logger/src/config"
	unilog_interfaces "github.com/Bastien-Antigravity/universal-logger/src/interfaces"
	unilog_utils "github.com/Bastien-Antigravity/universal-logger/src/utils"
)

// BootstrapServiceSafe initializes AppConfig and Universal Logger without calling os.Exit.
// Returns an error if configuration loading fails.
//
// CLI Flag Ownership Contract:
//   - Preferred single-parser pattern: declare service-specific flags via specificFlags
//     (read back from appConfig.Args.Extra) so microservice-toolbox owns CLI parsing alone.
//   - Stdlib compatibility pattern: services declaring flags on Go's flag.CommandLine MUST
//     call flag.Parse() before invoking BootstrapService/BootstrapServiceSafe; ParseCLIArgsE
//     mirrors those flags as read-only typed shadow flags without re-mutating flag.CommandLine.
func BootstrapServiceSafe(serviceName string, specificFlags ...string) (*toolbox_config.AppConfig, unilog_interfaces.Logger, error) {
	profile := "standalone"
	loggerProfile := "standard"

	if os.Getenv("DOCKER_ENV") == "true" {
		profile = "production"
		loggerProfile = "cloud"
	}
	if cp := strings.TrimSpace(os.Getenv("CONFIG_PROFILE")); cp != "" {
		profile = cp
	}
	if lp := os.Getenv("LOGGER_PROFILE"); lp != "" {
		loggerProfile = lp
	}

	appConfig, err := toolbox_config.LoadConfig(profile, specificFlags)
	if err != nil {
		return nil, nil, fmt.Errorf("loading config for service %s: %w", serviceName, err)
	}

	resolvedName := strings.TrimSpace(serviceName)
	if resolvedName == "" {
		resolvedName = strings.TrimSpace(appConfig.GetServiceName())
	}
	if resolvedName == "" {
		return nil, nil, fmt.Errorf("bootstrap requires a non-empty serviceName or common.name in AppConfig")
	}
	if strings.TrimSpace(appConfig.Common.Name) == "" {
		appConfig.Common.Name = resolvedName
	}

	logLevel := os.Getenv("LOG_LEVEL")
	if logLevel == "" {
		logLevel = "INFO"
	}

	useLocalNotif := resolvedName == "notif-server" || resolvedName == "notif_server"

	_, appLogger := unilog.InitWithOptions(unilog.BootstrapOptions{
		Name:             resolvedName,
		ConfigProfile:    appConfig.Profile,
		LoggerProfile:    loggerProfile,
		InitialLogLevel:  unilog_utils.GetLogLevel(logLevel),
		UseLocalNotifier: useLocalNotif,
		ExistingConfig:   &unilog_config.DistConfig{Config: appConfig.Config},
	})
	if appLogger == nil {
		return nil, nil, fmt.Errorf("logger initialization failed for service %s: cannot bootstrap without a valid logger", resolvedName)
	}

	appConfig.SetLogger(appLogger)
	trace.BindFromEnv(appLogger)
	wiretap.ConfigureFromConfigWithLogger(resolvedName, appConfig, appLogger)
	appLogger.Info("%s : Initialized via microservice-toolbox (version: %s)", resolvedName, appConfig.GetVersion())
	return appConfig, appLogger, nil
}

// -----------------------------------------------------------------------------

// BootstrapService provides a standardized 1-line entrypoint for Go microservices.
// It auto-detects environment (DEV vs PROD/Docker), loads AppConfig, and binds Universal Logger.
// For graceful error returns without process exit, use BootstrapServiceSafe.
func BootstrapService(serviceName string, specificFlags ...string) (*toolbox_config.AppConfig, unilog_interfaces.Logger) {
	appConfig, appLogger, err := BootstrapServiceSafe(serviceName, specificFlags...)
	if err != nil {
		fmt.Fprintf(os.Stderr, "Critical Error: %v\n", err)
		os.Exit(1)
	}
	return appConfig, appLogger
}
