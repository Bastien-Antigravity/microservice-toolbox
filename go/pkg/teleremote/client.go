// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Client facade connecting Go services to the central tele-remote Telegram bot via gRPC.
//
// DATA FLOW:
// Service State -> TeleClient -> gRPC Stream -> TeleRemote Server -> Telegram Bot
//
// KEY PARAMETERS:
// - serviceName: Identifier displayed in Telegram menu.
// - addr: tele-remote server address.
// -----------------------------------------------------------------------------

package teleremote

import (
	"context"
	"crypto/tls"
	"fmt"
	"net"
	"strconv"
	"strings"
	"sync"
	"time"

	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	toolbox_conn "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/conn_manager"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	toolbox_network "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/network"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/teleremote/grpc_client"
	toolbox_utils "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/utils"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"

	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/keepalive"
	"google.golang.org/grpc/metadata"
)

// -----------------------------------------------------------------------------
// TeleClient Implementation
// -----------------------------------------------------------------------------

// TeleClient maintains a resilient gRPC connection to tele-remote
type TeleClient struct {
	componentName string
	targetIP      string
	targetPort    int
	localHost     string
	localPort     int
	logger        logger.Logger

	mu         sync.RWMutex
	sendMu     sync.Mutex
	wg         sync.WaitGroup
	startOnce  sync.Once
	conn       *grpc.ClientConn
	stream     grpc_client.TeleRemoteService_ConnectClient
	cancelFunc context.CancelFunc

	// Automatic UI State
	priority   int
	actions    []Action
	handlers   map[string]func(string) error // payload (label or path) -> callback
	onPowerOff func() error
	cmdChan    chan *grpc_client.BotCommand
	closeCh    chan struct{}
	closed     bool

	// Optional Security & Transport Policy
	authToken  string
	tlsEnabled bool
	tlsMode    string
	tlsConfig  *tls.Config
	localTLS   toolbox_config.LocalTLSConfig
}

type teleRemoteCapability struct {
	TLSEnabled interface{} `json:"tls_enabled"`
	TLSMode    string      `json:"tls_mode"`
	AuthToken  string      `json:"auth_token"`
}

// NewTeleClient initializes a new Tele-Remote client.
// Local endpoint identity defaults to OS hostname and port 0 (overrideable via SetLocalEndpoint or NewTeleClientFromConfig).
func NewTeleClient(componentName, targetIP string, targetPort int, l logger.Logger) *TeleClient {
	return &TeleClient{
		componentName: componentName,
		targetIP:      targetIP,
		targetPort:    targetPort,
		localHost:     toolbox_utils.GetHostname(),
		localPort:     0,
		logger:        logger.EnsureSafeLogger(l),
		cmdChan:       make(chan *grpc_client.BotCommand, 100),
		closeCh:       make(chan struct{}),
		handlers:      make(map[string]func(string) error),
	}
}

// NewTeleClientFromConfig constructs and configures a TeleClient directly from AppConfig,
// resolving tele_remote target address, TLS/auth policy, and the component's own local identity.
func NewTeleClientFromConfig(componentName string, ac *toolbox_config.AppConfig, l logger.Logger) (*TeleClient, error) {
	if ac == nil || ac.Config == nil {
		return nil, fmt.Errorf("TeleClient.NewTeleClientFromConfig requires non-nil AppConfig")
	}
	targetAddr, err := ac.GetListenAddr("tele_remote")
	if err != nil {
		targetAddr, err = ac.GetGRPCListenAddr("tele_remote")
		if err != nil {
			return nil, fmt.Errorf("failed to resolve tele_remote address: %w", err)
		}
	}
	host, portStr, err := net.SplitHostPort(targetAddr)
	if err != nil {
		return nil, fmt.Errorf("invalid tele_remote address %q: %w", targetAddr, err)
	}
	port, err := strconv.Atoi(portStr)
	if err != nil {
		return nil, fmt.Errorf("invalid tele_remote port %q: %w", portStr, err)
	}

	tc := NewTeleClient(componentName, host, port, l)
	svcKey := ac.GetServiceName()
	if err := tc.ConfigureFromAppConfig(ac, svcKey); err != nil {
		return nil, err
	}
	return tc, nil
}

// SetLocalEndpoint sets the advertised component host and port sent in Registration frames.
func (tc *TeleClient) SetLocalEndpoint(host string, port int) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.localHost = strings.TrimSpace(host)
	if port >= 0 && port <= 65535 {
		tc.localPort = port
	}
	return tc
}

// SetPriority configures the OpenMFE menu priority for this component
func (tc *TeleClient) SetPriority(priority int) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.priority = priority
	return tc
}

// SetOnPowerOff registers a callback invoked when tele-remote broadcasts an emergency POWER_OFF command.
func (tc *TeleClient) SetOnPowerOff(fn func() error) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.onPowerOff = fn
	return tc
}

// SetAuthToken configures the shared secret sent in outgoing x-tele-auth gRPC metadata
func (tc *TeleClient) SetAuthToken(token string) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.authToken = strings.TrimSpace(token)
	return tc
}

// SetTLSConfig configures an explicit TLS configuration for the gRPC connection
func (tc *TeleClient) SetTLSConfig(cfg *tls.Config) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.tlsConfig = cfg
	return tc
}

// SetLocalTLS configures service-private X.509 TLS/mTLS file paths from the local: section
func (tc *TeleClient) SetLocalTLS(cfg toolbox_config.LocalTLSConfig) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.localTLS = toolbox_config.LocalTLSConfig{
		CertFile:     strings.TrimSpace(cfg.CertFile),
		KeyFile:      strings.TrimSpace(cfg.KeyFile),
		CAFile:       strings.TrimSpace(cfg.CAFile),
		VerifyClient: cfg.VerifyClient,
	}
	return tc
}

// SetTLSPolicy configures local/remote-aware TLS enforcement
func (tc *TeleClient) SetTLSPolicy(enabled bool, mode string) *TeleClient {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.tlsEnabled = enabled
	tc.tlsMode = toolbox_network.NormalizeTLSMode(mode)
	return tc
}

// ConfigureFromAppConfig loads local X.509 credentials, fleet tele_remote TLS/auth policy,
// and registers a live-configuration callback to refresh them dynamically at runtime.
func (tc *TeleClient) ConfigureFromAppConfig(ac *toolbox_config.AppConfig, serviceKey string) error {
	if ac == nil || ac.Config == nil {
		return fmt.Errorf("TeleClient.ConfigureFromAppConfig requires non-nil AppConfig")
	}

	if err := tc.applyAppConfigPolicy(ac, serviceKey); err != nil {
		return err
	}

	ac.OnLiveConfUpdate(func(_ map[string]interface{}) {
		if err := tc.applyAppConfigPolicy(ac, serviceKey); err != nil {
			tc.logger.Warning("TeleClient live config refresh failed: %v", err)
		}
	})

	return nil
}

func (tc *TeleClient) applyAppConfigPolicy(ac *toolbox_config.AppConfig, serviceKey string) error {
	var trCap teleRemoteCapability
	if err := ac.Config.GetCapability("tele_remote", &trCap); err != nil {
		return err
	}

	tlsEnabled, err := parseCapabilityBool(trCap.TLSEnabled)
	if err != nil {
		return fmt.Errorf("invalid tele_remote.tls_enabled: %w", err)
	}

	authToken := strings.TrimSpace(trCap.AuthToken)
	if authToken != "" {
		decrypted, decErr := ac.DecryptSecret(authToken)
		if decErr != nil {
			return fmt.Errorf("failed to decrypt tele_remote.auth_token: %w", decErr)
		}
		authToken = decrypted
	}

	tc.SetLocalTLS(ac.GetLocalTLSConfig(serviceKey))
	tc.SetTLSPolicy(tlsEnabled, trCap.TLSMode)
	tc.SetAuthToken(authToken)

	// Hydrate advertised component identity from AppConfig (zero hardcoded 127.0.0.1 / targetPort).
	localHost := strings.TrimSpace(ac.GetPublicIP())
	localPort := 0
	if svcKey := strings.TrimSpace(serviceKey); svcKey != "" {
		if ownAddr, err := ac.GetListenAddr(svcKey); err == nil {
			if h, pStr, splitErr := net.SplitHostPort(ownAddr); splitErr == nil {
				if localHost == "" {
					localHost = strings.TrimSpace(h)
				}
				if p, convErr := strconv.Atoi(pStr); convErr == nil && p > 0 {
					localPort = p
				}
			}
		}
	}
	if localHost == "" {
		localHost = toolbox_utils.GetHostname()
	}
	tc.SetLocalEndpoint(localHost, localPort)
	return nil
}

func parseCapabilityBool(raw interface{}) (bool, error) {
	if raw == nil {
		return false, nil
	}
	switch v := raw.(type) {
	case bool:
		return v, nil
	case string:
		trimmed := strings.ToLower(strings.TrimSpace(v))
		switch trimmed {
		case "", "false":
			return false, nil
		case "true":
			return true, nil
		default:
			return false, fmt.Errorf("expected boolean or \"true\"/\"false\", got %q", v)
		}
	default:
		return false, fmt.Errorf("expected boolean or string, got %T", raw)
	}
}

// -----------------------------------------------------------------------------

// Start initiates the connection and registration process deterministically once.
func (tc *TeleClient) Start() {
	tc.startOnce.Do(func() {
		tc.wg.Add(2)
		go func() {
			defer tc.wg.Done()
			tc.connectionManager()
		}()
		go func() {
			defer tc.wg.Done()
			tc.commandDispatcher()
		}()
	})
}

// -----------------------------------------------------------------------------

// PushMenuUpdate manually triggers the background transmission of the current UI state.
// This is typically called by microservices after updating their Actions or internal state.
func (tc *TeleClient) PushMenuUpdate() {
	tc.mu.RLock()
	stream := tc.stream
	tc.mu.RUnlock()

	if stream != nil {
		go tc.sendRegistration(stream)
	}
}

// SendTelemetry streams an arbitrary text message to the Telegram admin chat
func (tc *TeleClient) SendTelemetry(msg string) error {
	tc.mu.RLock()
	stream := tc.stream
	tc.mu.RUnlock()

	if stream == nil {
		return fmt.Errorf("not connected to tele-remote")
	}

	payload := &grpc_client.ComponentMessage{
		ComponentName: tc.componentName,
		Payload: &grpc_client.ComponentMessage_Telemetry{
			Telemetry: msg,
		},
	}

	tc.sendMu.Lock()
	defer tc.sendMu.Unlock()
	err := stream.Send(payload)
	if wiretap.IsEnabled() {
		wiretap.RecordEvent(
			tc.componentName,
			"tele_remote",
			"GRPC",
			"HTTP/2 Protobuf (Stream)",
			"teleremote:telemetry",
			"telemetry",
			"outbound",
			msg,
			len(msg),
			0,
			err != nil,
			false,
		)
	}
	return err
}

func (tc *TeleClient) sleepWithCancel(d time.Duration) bool {
	tc.mu.RLock()
	if tc.closed {
		tc.mu.RUnlock()
		return false
	}
	ch := tc.closeCh
	tc.mu.RUnlock()

	if ch == nil {
		time.Sleep(d)
		return true
	}
	select {
	case <-ch:
		return false
	case <-time.After(d):
		return true
	}
}

func (tc *TeleClient) connectionManager() {
	const reconnectWarnInterval = 30 * time.Second
	addr := fmt.Sprintf("%s:%d", tc.targetIP, tc.targetPort)
	if wiretap.GetLocalService() == "unknown_service" && tc.componentName != "" {
		wiretap.SetLocalService(tc.componentName)
	}
	backoff := toolbox_conn.NewCriticalStrategy(tc.logger)
	attempt := 0
	var lastWarn time.Time
	suppressedWarns := 0

	logRetryWarning := func(msg string) {
		now := time.Now()
		if lastWarn.IsZero() || now.Sub(lastWarn) >= reconnectWarnInterval {
			lastWarn = now
			if suppressedWarns > 0 {
				tc.logger.Warning("%s (suppressed %d intermediate retry warnings)", msg, suppressedWarns)
				suppressedWarns = 0
			} else {
				tc.logger.Warning("%s", msg)
			}
			return
		}
		suppressedWarns++
		tc.logger.Debug("%s", msg)
	}

	for {
		tc.mu.RLock()
		if tc.closed {
			tc.mu.RUnlock()
			return
		}
		explicitTLS := tc.tlsConfig
		tlsEnabled := tc.tlsEnabled
		tlsMode := tc.tlsMode
		localTLS := tc.localTLS
		targetIP := tc.targetIP
		authToken := tc.authToken
		tc.mu.RUnlock()

		var transportCreds credentials.TransportCredentials
		if explicitTLS != nil {
			transportCreds = credentials.NewTLS(explicitTLS)
		} else {
			var tlsErr error
			transportCreds, tlsErr = toolbox_network.DialTransportCredentials(localTLS, targetIP, tlsEnabled, tlsMode)
			if tlsErr != nil {
				delay := backoff.GetNextDelay(attempt)
				attempt++
				logRetryWarning(fmt.Sprintf("TeleClient failed to resolve TLS credentials for %s: %v (retrying in %v)", addr, tlsErr, delay))
				if !tc.sleepWithCancel(delay) {
					return
				}
				continue
			}
		}

		if attempt == 0 {
			tc.logger.Info("TeleClient connecting to %s...", addr)
		} else {
			tc.logger.Debug("TeleClient reconnecting to %s (attempt %d)...", addr, attempt+1)
		}

		dialOpts := append(
			[]grpc.DialOption{
				grpc.WithTransportCredentials(transportCreds),
				grpc.WithKeepaliveParams(keepalive.ClientParameters{
					Time:                30 * time.Second,
					Timeout:             10 * time.Second,
					PermitWithoutStream: true,
				}),
			},
			wiretap.ClientDialOptions("tele_remote")...,
		)
		conn, err := grpc.NewClient(addr, dialOpts...)
		if err != nil {
			delay := backoff.GetNextDelay(attempt)
			attempt++
			logRetryWarning(fmt.Sprintf("TeleClient connection failed: %v (retrying in %v)", err, delay))
			if !tc.sleepWithCancel(delay) {
				return
			}
			continue
		}

		client := grpc_client.NewTeleRemoteServiceClient(conn)
		ctx, cancel := context.WithCancel(context.Background())
		if authToken != "" {
			ctx = metadata.NewOutgoingContext(ctx, metadata.Pairs("x-tele-auth", authToken))
		}

		stream, err := client.Connect(ctx)
		if err != nil {
			delay := backoff.GetNextDelay(attempt)
			attempt++
			logRetryWarning(fmt.Sprintf("TeleClient stream creation failed: %v (retrying in %v)", err, delay))
			conn.Close()
			cancel()
			if !tc.sleepWithCancel(delay) {
				return
			}
			continue
		}

		tc.mu.Lock()
		if tc.closed {
			tc.mu.Unlock()
			cancel()
			_ = conn.Close()
			return
		}
		tc.conn = conn
		tc.stream = stream
		tc.cancelFunc = cancel
		tc.mu.Unlock()

		connectedAt := time.Now()
		lastWarn = time.Time{}
		suppressedWarns = 0

		// 1. Initial Registration
		tc.sendRegistration(stream)

		tc.logger.Logon("TeleClient successfully registered with tele-remote (%s)", addr)

		// 2. Receive loop
		for {
			cmd, err := stream.Recv()
			if err != nil {
				tc.mu.RLock()
				closing := tc.closed
				tc.mu.RUnlock()
				if closing {
					tc.logger.Logout("TeleClient disconnected cleanly from tele-remote")
				} else {
					tc.logger.Logout("TeleClient session to %s lost (%v)", addr, err)
				}
				break
			}

			if wiretap.IsEnabled() && cmd != nil {
				wiretap.RecordEvent(
					"tele_remote",
					tc.componentName,
					"GRPC",
					"HTTP/2 Protobuf (Stream)",
					"teleremote:command",
					"command",
					"inbound",
					cmd.CustomPayload,
					len(cmd.CustomPayload)+len(cmd.Input),
					0,
					false,
					false,
				)
			}

			if cmd.CommandType == grpc_client.BotCommand_REFRESH_MENU {
				tc.logger.Info("TeleClient received REFRESH_MENU request")
				select {
				case <-tc.closeCh:
					break
				case tc.cmdChan <- cmd:
				default:
					tc.sendRegistration(stream)
				}
				continue
			}

			tc.mu.RLock()
			isClosed := tc.closed
			tc.mu.RUnlock()

			if isClosed {
				break
			}

			select {
			case <-tc.closeCh:
			case tc.cmdChan <- cmd:
			default:
				tc.logger.Warning("TeleClient command channel full, dropping command")
			}
		}

		tc.disconnect()
		if time.Since(connectedAt) >= 5*time.Second {
			attempt = 0
		}
		delay := backoff.GetNextDelay(attempt)
		attempt++
		if !tc.sleepWithCancel(delay) {
			return
		}
	}
}

func (tc *TeleClient) sendRegistration(stream grpc_client.TeleRemoteService_ConnectClient) {
	menu := tc.GenerateMenuJSON()
	tc.mu.RLock()
	localHost := tc.localHost
	localPort := tc.localPort
	tc.mu.RUnlock()

	regMsg := &grpc_client.ComponentMessage{
		ComponentName: tc.componentName,
		Host:          localHost,
		Port:          int32(localPort),
		Payload: &grpc_client.ComponentMessage_Registration{
			Registration: &grpc_client.Registration{
				MenuJson: menu,
			},
		},
	}

	tc.sendMu.Lock()
	defer tc.sendMu.Unlock()
	err := stream.Send(regMsg)
	if wiretap.IsEnabled() {
		wiretap.RecordEvent(
			tc.componentName,
			"tele_remote",
			"GRPC",
			"HTTP/2 Protobuf (Stream)",
			"teleremote:registration",
			"registration",
			"outbound",
			"menu_sync",
			len(menu),
			0,
			err != nil,
			false,
		)
	}
	if err != nil {
		tc.logger.Error("TeleClient failed to send registration: %v", err)
	}
}

func (tc *TeleClient) commandDispatcher() {
	for {
		var cmd *grpc_client.BotCommand
		select {
		case <-tc.closeCh:
			return
		case c := <-tc.cmdChan:
			cmd = c
		}
		if cmd == nil {
			continue
		}

		if cmd.CommandType == grpc_client.BotCommand_REFRESH_MENU {
			tc.mu.RLock()
			stream := tc.stream
			tc.mu.RUnlock()
			if stream != nil {
				tc.sendRegistration(stream)
			}
			continue
		}

		if cmd.CommandType == grpc_client.BotCommand_POWER_OFF {
			tc.mu.RLock()
			powerOffFn := tc.onPowerOff
			if powerOffFn == nil {
				if h, ok := tc.handlers["__POWER_OFF__"]; ok && h != nil {
					powerOffFn = func() error { return h(cmd.Input) }
				}
			}
			tc.mu.RUnlock()

			tc.logger.Info("TeleClient received POWER_OFF emergency command")
			if powerOffFn != nil {
				if err := powerOffFn(); err != nil {
					tc.logger.Error("Tele-Remote POWER_OFF handler failed: %v", err)
					_ = tc.SendTelemetry(fmt.Sprintf("❌ [%s] Power-off failed: %v", tc.componentName, err))
				}
			}
			continue
		}

		tc.mu.RLock()
		handler, ok := tc.handlers[cmd.CustomPayload]
		tc.mu.RUnlock()

		if ok && handler != nil {
			tc.logger.Info("Executing automatic Tele-Remote command: %s (Input: %s)", cmd.CustomPayload, cmd.Input)
			if err := handler(cmd.Input); err != nil {
				tc.logger.Error("Tele-Remote command handler failed: %v", err)
				_ = tc.SendTelemetry(fmt.Sprintf("❌ [%s] Command '%s' failed: %v", tc.componentName, cmd.CustomPayload, err))
			}
		} else {
			tc.logger.Warning("No handler registered for command payload: %s", cmd.CustomPayload)
		}
	}
}

func (tc *TeleClient) disconnect() {
	tc.mu.Lock()
	defer tc.mu.Unlock()

	if tc.cancelFunc != nil {
		tc.cancelFunc()
		tc.cancelFunc = nil
	}
	if tc.conn != nil {
		tc.conn.Close()
		tc.conn = nil
	}
	tc.stream = nil
}

// Close gracefully stops the client and awaits background goroutine completion without channel-close races.
func (tc *TeleClient) Close() {
	tc.mu.Lock()
	if tc.closed {
		tc.mu.Unlock()
		return
	}
	tc.closed = true
	if tc.closeCh != nil {
		close(tc.closeCh)
	}
	tc.mu.Unlock()

	tc.disconnect()
	tc.wg.Wait()
}
