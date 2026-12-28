// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Establishes and manages resilient connections to NATS message brokers with
// canonical 12-level lifecycle logging (LOGON on connect/reconnect, WARNING on
// transient disconnect, LOGOUT on graceful close, ERROR only on unexpected drop).
// Failure Policy: Fail-fast on empty server list or missing mTLS certs; retry on transient disconnect.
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
	"sync"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"

	"github.com/nats-io/nats.go"
)

// -----------------------------------------------------------------------------

var gracefulCloseConns sync.Map

// MarkClosing marks nc as undergoing intentional graceful shutdown so its ClosedHandler
// emits canonical LOGOUT instead of an unexpected ERROR incident.
func MarkClosing(nc *nats.Conn) {
	if nc != nil {
		gracefulCloseConns.Store(nc, struct{}{})
	}
}

// CloseGracefully marks nc as intentionally closing and closes it cleanly.
func CloseGracefully(nc *nats.Conn) {
	if nc == nil {
		return
	}
	MarkClosing(nc)
	nc.Close()
}

// DrainGracefully marks nc as intentionally closing and drains it cleanly.
func DrainGracefully(nc *nats.Conn) error {
	if nc == nil {
		return nil
	}
	MarkClosing(nc)
	return nc.Drain()
}

// -----------------------------------------------------------------------------

// Connect establishes a connection to the NATS server using unified configuration options
// and routes NATS lifecycle events to the shared 11-level logger.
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
			_, markedClosing := gracefulCloseConns.LoadAndDelete(nc)
			lastErr := nc.LastError()
			isGraceful := markedClosing || lastErr == nil
			wiretap.RecordNATSDisconnect(cfg.ClientID, !isGraceful)
			if isGraceful {
				log.Logout("[%s] NATS connection closed cleanly", cfg.ClientID)
			} else {
				log.Error("[%s] NATS connection closed unexpectedly: %v", cfg.ClientID, lastErr)
			}
		}),
		nats.DisconnectErrHandler(func(nc *nats.Conn, err error) {
			_, markedClosing := gracefulCloseConns.Load(nc)
			wiretap.RecordNATSDisconnect(cfg.ClientID, err != nil && !markedClosing)
			if markedClosing || err == nil {
				log.Logout("[%s] NATS disconnecting cleanly", cfg.ClientID)
			} else {
				log.Warning("[%s] NATS disconnected, attempting reconnect: %v", cfg.ClientID, err)
			}
		}),
		nats.ReconnectHandler(func(nc *nats.Conn) {
			wiretap.RecordNATSConnect(cfg.ClientID, nc.ConnectedUrl())
			log.Logon("[%s] NATS successfully reconnected to %s", cfg.ClientID, nc.ConnectedUrl())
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
	log.Logon("[%s] Successfully connected to NATS at %s", cfg.ClientID, conn.ConnectedUrl())
	return conn, nil
}
