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
	"encoding/json"
	"fmt"
	"strings"
	"sync"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/teleremote/grpc_client"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"

	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
	toolbox_conn "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/conn_manager"
	toolbox_network "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/network"

	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/keepalive"
	"google.golang.org/grpc/metadata"
)

// -----------------------------------------------------------------------------
// Metadata Models (Internal for JSON parity)
// -----------------------------------------------------------------------------

type btnDef struct {
	Label       string   `json:"label"`
	Order       int      `json:"order,omitempty"`
	CmdType     int32    `json:"cmd_type,omitempty"`
	Payload     string   `json:"payload,omitempty"`
	InputPrompt string   `json:"input_prompt,omitempty"`
	Menu        []rowDef `json:"menu,omitempty"`
}

type rowDef struct {
	Order   int      `json:"order,omitempty"`
	Buttons []btnDef `json:"buttons"`
}

type menuEnvelope struct {
	Priority int      `json:"priority"`
	Rows     []rowDef `json:"rows"`
}

// -----------------------------------------------------------------------------
// Public Fluent API
// -----------------------------------------------------------------------------

// Action defines a single interactive element in the Telegram UI
type Action struct {
	Label       string
	Order       int
	SubMenu     []Action
	InputPrompt string                   // If set, bot asks user for text input
	Callback    func(input string) error // Handler receives optional user text
}

// -----------------------------------------------------------------------------
// TeleClient Implementation
// -----------------------------------------------------------------------------

// TeleClient maintains a resilient gRPC connection to tele-remote
type TeleClient struct {
	componentName string
	targetIP      string
	targetPort    int
	logger        logger.Logger

	mu         sync.RWMutex
	sendMu     sync.Mutex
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

// NewTeleClient initializes a new Tele-Remote client
func NewTeleClient(componentName, targetIP string, targetPort int, l logger.Logger) *TeleClient {
	return &TeleClient{
		componentName: componentName,
		targetIP:      targetIP,
		targetPort:    targetPort,
		logger:        logger.EnsureSafeLogger(l),
		cmdChan:       make(chan *grpc_client.BotCommand, 100),
		closeCh:       make(chan struct{}),
		handlers:      make(map[string]func(string) error),
	}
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

// AddAction registers a new action or sub-menu tree
func (tc *TeleClient) AddAction(a Action) {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.actions = append(tc.actions, a)
	tc.rebuildHandlersLocked()
}

// UpdateActions replaces all current actions and handlers
func (tc *TeleClient) UpdateActions(actions []Action) {
	tc.mu.Lock()
	defer tc.mu.Unlock()
	tc.actions = actions
	tc.rebuildHandlersLocked()
}

func countLeafLabels(actions []Action, counts map[string]int) {
	for _, a := range actions {
		if len(a.SubMenu) == 0 && a.Callback != nil {
			counts[a.Label]++
		}
		if len(a.SubMenu) > 0 {
			countLeafLabels(a.SubMenu, counts)
		}
	}
}

func joinActionPath(prefix, label string) string {
	if prefix == "" {
		return label
	}
	return prefix + "/" + label
}

func (tc *TeleClient) rebuildHandlersLocked() {
	tc.handlers = make(map[string]func(string) error)
	counts := make(map[string]int)
	countLeafLabels(tc.actions, counts)
	for _, a := range tc.actions {
		tc.registerHandlersRecursive(a, "", counts)
	}
}

func (tc *TeleClient) registerHandlersRecursive(a Action, prefix string, counts map[string]int) {
	fullPath := joinActionPath(prefix, a.Label)
	if len(a.SubMenu) == 0 && a.Callback != nil {
		tc.handlers[fullPath] = a.Callback
		if counts[a.Label] <= 1 {
			tc.handlers[a.Label] = a.Callback
		}
	}
	for _, sub := range a.SubMenu {
		tc.registerHandlersRecursive(sub, fullPath, counts)
	}
}

// Start initiates the connection and registration process
func (tc *TeleClient) Start() {
	go tc.connectionManager()
	go tc.commandDispatcher()
}

// GenerateMenuJSON returns the structured JSON representation of the action tree
func (tc *TeleClient) GenerateMenuJSON() string {
	tc.mu.RLock()
	defer tc.mu.RUnlock()

	counts := make(map[string]int)
	countLeafLabels(tc.actions, counts)

	rows := make([]rowDef, 0, len(tc.actions))
	for _, a := range tc.actions {
		btn := tc.convertActionToBtn(a, "", counts)
		row := rowDef{Buttons: []btnDef{btn}}
		if a.Order > 0 {
			row.Order = a.Order
		}
		rows = append(rows, row)
	}

	if tc.priority > 0 {
		data, _ := json.Marshal(menuEnvelope{
			Priority: tc.priority,
			Rows:     rows,
		})
		return string(data)
	}

	data, _ := json.Marshal(rows)
	return string(data)
}

func (tc *TeleClient) convertActionToBtn(a Action, prefix string, counts map[string]int) btnDef {
	fullPath := joinActionPath(prefix, a.Label)
	btn := btnDef{
		Label:       a.Label,
		InputPrompt: a.InputPrompt,
	}
	if a.Order > 0 {
		btn.Order = a.Order
	}

	if len(a.SubMenu) > 0 || a.Callback == nil {
		// Recursive Menu Generation - one button per row
		subRows := make([]rowDef, 0, len(a.SubMenu))
		for _, subA := range a.SubMenu {
			subBtn := tc.convertActionToBtn(subA, fullPath, counts)
			subRow := rowDef{Buttons: []btnDef{subBtn}}
			if subA.Order > 0 {
				subRow.Order = subA.Order
			}
			subRows = append(subRows, subRow)
		}
		btn.Menu = subRows
	} else {
		// Command Leaf: disambiguate colliding leaf labels across submenus via path-qualified payload
		btn.CmdType = 99
		if counts[a.Label] > 1 {
			btn.Payload = fullPath
		} else {
			btn.Payload = a.Label
		}
	}

	return btn
}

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
	addr := fmt.Sprintf("%s:%d", tc.targetIP, tc.targetPort)
	if wiretap.GetLocalService() == "unknown_service" && tc.componentName != "" {
		wiretap.SetLocalService(tc.componentName)
	}
	backoff := toolbox_conn.NewCriticalStrategy(tc.logger)
	attempt := 0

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
				tc.logger.Warning("TeleClient failed to resolve TLS credentials for %s: %v (retrying in %v)", addr, tlsErr, delay)
				if !tc.sleepWithCancel(delay) {
					return
				}
				continue
			}
		}

		tc.logger.Info("TeleClient connecting to %s...", addr)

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
		conn, err := grpc.Dial(addr, dialOpts...)
		if err != nil {
			delay := backoff.GetNextDelay(attempt)
			attempt++
			tc.logger.Warning("TeleClient connection failed: %v (retrying in %v)", err, delay)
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
			tc.logger.Warning("TeleClient stream creation failed: %v (retrying in %v)", err, delay)
			conn.Close()
			cancel()
			if !tc.sleepWithCancel(delay) {
				return
			}
			continue
		}

		tc.mu.Lock()
		tc.conn = conn
		tc.stream = stream
		tc.cancelFunc = cancel
		tc.mu.Unlock()

		connectedAt := time.Now()

		// 1. Initial Registration
		tc.sendRegistration(stream)

		tc.logger.Info("TeleClient successfully registered with tele-remote")

		// 2. Receive loop
		for {
			cmd, err := stream.Recv()
			if err != nil {
				tc.logger.Warning("TeleClient disconnected from tele-remote: %v", err)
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
	regMsg := &grpc_client.ComponentMessage{
		ComponentName: tc.componentName,
		Host:          "127.0.0.1",
		Port:          int32(tc.targetPort),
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
	for cmd := range tc.cmdChan {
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

// Close gracefully stops the client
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
	close(tc.cmdChan)
}
