// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Establishes and manages resilient connections to NATS message brokers.
//
// DATA FLOW:
// NatsConfig -> Connection Pool -> NATS Client Instance
//
// KEY PARAMETERS:
// - servers: Connection addresses for broker failover.
// -----------------------------------------------------------------------------

package messaging

import (
	"crypto/tls"
	"fmt"
	"strings"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"
	"github.com/nats-io/nats.go"
)

// Connect establishes a connection to the NATS server using unified configuration options
// and routes NATS lifecycle events to the shared logger.
func Connect(cfg *NatsConfig, l logger.Logger) (*nats.Conn, error) {
	log := logger.EnsureSafeLogger(l)

	if cfg == nil || len(cfg.Servers) == 0 {
		return nil, fmt.Errorf("no nats servers configured")
	}

	connectTimeout, reconnectWait, reconnectJitter, flushTimeout, pingInterval, maxReconnects, maxPingsOut := cfg.EffectiveSettings()

	opts := []nats.Option{
		nats.Name(cfg.ClientID),
		nats.Timeout(connectTimeout),
		nats.ReconnectWait(reconnectWait),
		nats.ReconnectJitter(reconnectJitter, reconnectJitter*4),
		nats.MaxReconnects(maxReconnects),
		nats.FlusherTimeout(flushTimeout),
		nats.PingInterval(pingInterval),
		nats.MaxPingsOutstanding(maxPingsOut),
		nats.RetryOnFailedConnect(true),

		// Standardized Connection Event Handlers
		nats.ClosedHandler(func(nc *nats.Conn) {
			wiretap.RecordNATSDisconnect(cfg.ClientID, true)
			log.Error("[%s] NATS connection closed unexpectedly", cfg.ClientID)
		}),
		nats.DisconnectErrHandler(func(nc *nats.Conn, err error) {
			wiretap.RecordNATSDisconnect(cfg.ClientID, err != nil)
			log.Warning("[%s] NATS disconnected, attempting reconnect: %v", cfg.ClientID, err)
		}),
		nats.ReconnectHandler(func(nc *nats.Conn) {
			wiretap.RecordNATSConnect(cfg.ClientID, nc.ConnectedUrl())
			log.Info("[%s] NATS successfully reconnected to %s", cfg.ClientID, nc.ConnectedUrl())
		}),
	}

	// Wire Encryption / TLS configuration (for remote nodes or when explicitly configured)
	hasTLSScheme := false
	for _, s := range cfg.Servers {
		if strings.HasPrefix(strings.ToLower(s), "tls://") {
			hasTLSScheme = true
			break
		}
	}

	if (cfg.TLS != nil && cfg.TLS.Enabled) || hasTLSScheme {
		if cfg.TLS != nil {
			if cfg.TLS.VerifyClient && !cfg.TLS.InsecureSkipVerify {
				for label, path := range map[string]string{
					"ca_file":   cfg.TLS.CAFile,
					"cert_file": cfg.TLS.CertFile,
					"key_file":  cfg.TLS.KeyFile,
				} {
					if strings.TrimSpace(path) != "" && !fileExists(path) {
						return nil, fmt.Errorf("nats mTLS %s not found on disk: %s", label, path)
					}
				}
			}
			if cfg.TLS.CAFile != "" {
				opts = append(opts, nats.RootCAs(cfg.TLS.CAFile))
			}
			if cfg.TLS.CertFile != "" && cfg.TLS.KeyFile != "" {
				opts = append(opts, nats.ClientCert(cfg.TLS.CertFile, cfg.TLS.KeyFile))
			}
			if cfg.TLS.InsecureSkipVerify {
				opts = append(opts, nats.Secure(&tls.Config{InsecureSkipVerify: true}))
			} else if cfg.TLS.CAFile == "" && (cfg.TLS.CertFile == "" || cfg.TLS.KeyFile == "") {
				opts = append(opts, nats.Secure(nil))
			}
		} else {
			opts = append(opts, nats.Secure(nil))
		}
	}

	serverList := strings.Join(cfg.Servers, ",")
	conn, err := nats.Connect(serverList, opts...)
	if err != nil {
		return nil, fmt.Errorf("nats connection failed: %w", err)
	}

	wiretap.RecordNATSConnect(cfg.ClientID, conn.ConnectedUrl())
	log.Info("[%s] Successfully connected to NATS at %s", cfg.ClientID, conn.ConnectedUrl())
	return conn, nil
}
