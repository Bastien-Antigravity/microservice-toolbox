// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Configuration parameters for message broker connectors (NATS, JetStream).
//
// DATA FLOW:
// Config YAML -> NatsConfig -> Broker Client Connection
//
// KEY PARAMETERS:
// - servers: List of broker cluster server URLs.
// - cluster_id: Optional cluster identifier.
// -----------------------------------------------------------------------------

package messaging

import (
	"encoding/json"
	"fmt"
	"net"
	"net/url"
	"os"
	"strconv"
	"strings"
	"time"

	toolbox_config "github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/config"
)

// NatsConfig holds configuration for the NATS client connection.
type NatsConfig struct {
	Servers   []string `yaml:"servers" json:"servers"`
	IP        string   `yaml:"ip" json:"ip"`
	Port      string   `yaml:"port" json:"port"`
	Subject   string   `yaml:"subject" json:"subject"`
	ClusterID string   `yaml:"cluster_id" json:"cluster_id"`
	ClientID  string   `yaml:"client_id" json:"client_id"`

	// Connection tuning & liveness
	ConnectTimeout   time.Duration `yaml:"connect_timeout" json:"connect_timeout"`
	ReconnectWait    time.Duration `yaml:"reconnect_wait" json:"reconnect_wait"`
	ReconnectJitter  time.Duration `yaml:"reconnect_jitter" json:"reconnect_jitter"`
	MaxReconnects    int           `yaml:"max_reconnects" json:"max_reconnects"`
	DisableReconnect bool          `yaml:"disable_reconnect" json:"disable_reconnect"`
	FlushTimeout     time.Duration `yaml:"flush_timeout" json:"flush_timeout"`
	PingInterval     time.Duration `yaml:"ping_interval" json:"ping_interval"`
	MaxPingsOut      int           `yaml:"ping_max" json:"ping_max"`

	SubjectPrefix string `yaml:"subject_prefix" json:"subject_prefix"`

	// JetStream Configuration
	JetStream *JetStreamConfig `yaml:"jetstream" json:"jetstream"`

	// TLS Configuration (wire encryption for external / remote nodes)
	TLS *TLSConfig `yaml:"tls" json:"tls"`
}

// TLSConfig holds settings for encrypted wire transport (TLS / mTLS).
type TLSConfig struct {
	Enabled            bool   `yaml:"enabled" json:"enabled"`
	CertFile           string `yaml:"cert_file" json:"cert_file"`
	KeyFile            string `yaml:"key_file" json:"key_file"`
	CAFile             string `yaml:"ca_file" json:"ca_file"`
	VerifyClient       bool   `yaml:"verify_client" json:"verify_client"`
	InsecureSkipVerify bool   `yaml:"insecure_skip_verify" json:"insecure_skip_verify"`
}

// JetStreamConfig holds specific settings for stream creation and publishing.
type JetStreamConfig struct {
	Enabled    bool   `yaml:"enabled" json:"enabled"`
	StreamName string `yaml:"stream_name" json:"stream_name"`

	// Stream configuration
	Subjects        []string      `yaml:"subjects" json:"subjects"`
	RetentionPolicy string        `yaml:"retention" json:"retention"`
	Storage         string        `yaml:"storage" json:"storage"`
	Replicas        int           `yaml:"replicas" json:"replicas"`
	MaxAge          time.Duration `yaml:"max_age" json:"max_age"`
	MaxMsgs         int64         `yaml:"max_msgs" json:"max_msgs"`
	MaxBytes        int64         `yaml:"max_bytes" json:"max_bytes"`
	MaxMsgSize      int32         `yaml:"max_msg_size" json:"max_msg_size"`

	// Consumer configuration
	DurableConsumer string        `yaml:"durable_consumer" json:"durable_consumer"`
	AckWait         time.Duration `yaml:"ack_wait" json:"ack_wait"`
}

func parseFlexDuration(raw json.RawMessage) (time.Duration, error) {
	if len(raw) == 0 || string(raw) == "null" {
		return 0, nil
	}
	var num int64
	if err := json.Unmarshal(raw, &num); err == nil {
		return time.Duration(num), nil
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		s = strings.TrimSpace(s)
		if s == "" {
			return 0, nil
		}
		if d, dErr := time.ParseDuration(s); dErr == nil {
			return d, nil
		}
		if sec, iErr := strconv.ParseInt(s, 10, 64); iErr == nil {
			return time.Duration(sec) * time.Second, nil
		}
		return 0, fmt.Errorf("invalid duration %q", s)
	}
	return 0, fmt.Errorf("unsupported duration JSON value %s", string(raw))
}

func parseFlexInt64(raw json.RawMessage) (int64, error) {
	if len(raw) == 0 || string(raw) == "null" {
		return 0, nil
	}
	var num int64
	if err := json.Unmarshal(raw, &num); err == nil {
		return num, nil
	}
	var f float64
	if err := json.Unmarshal(raw, &f); err == nil {
		return int64(f), nil
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		s = strings.TrimSpace(s)
		if s == "" {
			return 0, nil
		}
		return strconv.ParseInt(s, 10, 64)
	}
	return 0, fmt.Errorf("unsupported integer JSON value %s", string(raw))
}

func parseFlexBool(raw json.RawMessage) (bool, error) {
	if len(raw) == 0 || string(raw) == "null" {
		return false, nil
	}
	var b bool
	if err := json.Unmarshal(raw, &b); err == nil {
		return b, nil
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		switch strings.ToLower(strings.TrimSpace(s)) {
		case "", "false", "0":
			return false, nil
		case "true", "1":
			return true, nil
		default:
			return false, fmt.Errorf("invalid bool %q", s)
		}
	}
	return false, fmt.Errorf("unsupported bool JSON value %s", string(raw))
}

// UnmarshalJSON decodes TLSConfig from mixed YAML/env-interpolated JSON booleans and strings.
func (t *TLSConfig) UnmarshalJSON(data []byte) error {
	var raw struct {
		Enabled            json.RawMessage `json:"enabled"`
		CertFile           string          `json:"cert_file"`
		KeyFile            string          `json:"key_file"`
		CAFile             string          `json:"ca_file"`
		VerifyClient       json.RawMessage `json:"verify_client"`
		Verify             json.RawMessage `json:"verify"`
		InsecureSkipVerify json.RawMessage `json:"insecure_skip_verify"`
	}
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	var err error
	if t.Enabled, err = parseFlexBool(raw.Enabled); err != nil {
		return err
	}
	if t.VerifyClient, err = parseFlexBool(raw.VerifyClient); err != nil {
		return err
	}
	if !t.VerifyClient && len(raw.Verify) > 0 {
		if t.VerifyClient, err = parseFlexBool(raw.Verify); err != nil {
			return err
		}
	}
	if t.InsecureSkipVerify, err = parseFlexBool(raw.InsecureSkipVerify); err != nil {
		return err
	}
	t.CertFile = raw.CertFile
	t.KeyFile = raw.KeyFile
	t.CAFile = raw.CAFile
	return nil
}

// UnmarshalJSON decodes JetStreamConfig from both native JSON numbers/bools and YAML string forms.
func (j *JetStreamConfig) UnmarshalJSON(data []byte) error {
	var raw struct {
		Enabled         json.RawMessage `json:"enabled"`
		StreamName      string          `json:"stream_name"`
		Subjects        []string        `json:"subjects"`
		RetentionPolicy string          `json:"retention"`
		Storage         string          `json:"storage"`
		Replicas        json.RawMessage `json:"replicas"`
		MaxAge          json.RawMessage `json:"max_age"`
		MaxMsgs         json.RawMessage `json:"max_msgs"`
		MaxBytes        json.RawMessage `json:"max_bytes"`
		MaxMsgSize      json.RawMessage `json:"max_msg_size"`
		DurableConsumer string          `json:"durable_consumer"`
		AckWait         json.RawMessage `json:"ack_wait"`
	}
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	var err error
	if j.Enabled, err = parseFlexBool(raw.Enabled); err != nil {
		return err
	}
	rep, err := parseFlexInt64(raw.Replicas)
	if err != nil {
		return err
	}
	j.Replicas = int(rep)
	if j.MaxAge, err = parseFlexDuration(raw.MaxAge); err != nil {
		return err
	}
	if j.MaxMsgs, err = parseFlexInt64(raw.MaxMsgs); err != nil {
		return err
	}
	if j.MaxBytes, err = parseFlexInt64(raw.MaxBytes); err != nil {
		return err
	}
	ms, err := parseFlexInt64(raw.MaxMsgSize)
	if err != nil {
		return err
	}
	j.MaxMsgSize = int32(ms)
	if j.AckWait, err = parseFlexDuration(raw.AckWait); err != nil {
		return err
	}
	j.StreamName = raw.StreamName
	j.Subjects = raw.Subjects
	j.RetentionPolicy = raw.RetentionPolicy
	j.Storage = raw.Storage
	j.DurableConsumer = raw.DurableConsumer
	return nil
}

// UnmarshalJSON decodes NatsConfig from AppConfig capability maps containing mixed string/number durations and ints.
func (cfg *NatsConfig) UnmarshalJSON(data []byte) error {
	var raw struct {
		Servers          []string         `json:"servers"`
		IP               string           `json:"ip"`
		Port             json.RawMessage  `json:"port"`
		Subject          string           `json:"subject"`
		ClusterID        string           `json:"cluster_id"`
		ClientID         string           `json:"client_id"`
		ConnectTimeout   json.RawMessage  `json:"connect_timeout"`
		ReconnectWait    json.RawMessage  `json:"reconnect_wait"`
		ReconnectJitter  json.RawMessage  `json:"reconnect_jitter"`
		MaxReconnects    json.RawMessage  `json:"max_reconnects"`
		DisableReconnect json.RawMessage  `json:"disable_reconnect"`
		FlushTimeout     json.RawMessage  `json:"flush_timeout"`
		PingInterval     json.RawMessage  `json:"ping_interval"`
		MaxPingsOut      json.RawMessage  `json:"ping_max"`
		SubjectPrefix    string           `json:"subject_prefix"`
		JetStream        *JetStreamConfig `json:"jetstream"`
		TLS              *TLSConfig       `json:"tls"`
	}
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	cfg.Servers = raw.Servers
	cfg.IP = strings.TrimSpace(raw.IP)
	if len(raw.Port) > 0 && string(raw.Port) != "null" {
		var pStr string
		if json.Unmarshal(raw.Port, &pStr) == nil {
			cfg.Port = strings.TrimSpace(pStr)
		} else if pNum, pErr := parseFlexInt64(raw.Port); pErr == nil && pNum > 0 {
			cfg.Port = strconv.FormatInt(pNum, 10)
		}
	}
	if len(cfg.Servers) == 0 && cfg.IP != "" && cfg.Port != "" {
		cfg.Servers = []string{"nats://" + net.JoinHostPort(cfg.IP, cfg.Port)}
	}
	cfg.Subject = raw.Subject
	cfg.ClusterID = raw.ClusterID
	cfg.ClientID = raw.ClientID
	cfg.SubjectPrefix = raw.SubjectPrefix
	cfg.JetStream = raw.JetStream
	cfg.TLS = raw.TLS

	var err error
	if cfg.ConnectTimeout, err = parseFlexDuration(raw.ConnectTimeout); err != nil {
		return err
	}
	if cfg.ReconnectWait, err = parseFlexDuration(raw.ReconnectWait); err != nil {
		return err
	}
	if cfg.ReconnectJitter, err = parseFlexDuration(raw.ReconnectJitter); err != nil {
		return err
	}
	mr, err := parseFlexInt64(raw.MaxReconnects)
	if err != nil {
		return err
	}
	cfg.MaxReconnects = int(mr)
	if cfg.DisableReconnect, err = parseFlexBool(raw.DisableReconnect); err != nil {
		return err
	}
	if cfg.FlushTimeout, err = parseFlexDuration(raw.FlushTimeout); err != nil {
		return err
	}
	if cfg.PingInterval, err = parseFlexDuration(raw.PingInterval); err != nil {
		return err
	}
	mp, err := parseFlexInt64(raw.MaxPingsOut)
	if err != nil {
		return err
	}
	cfg.MaxPingsOut = int(mp)
	return nil
}

// EffectiveSettings normalizes zero/unset YAML fields into resilient production defaults
// so unmarshaled capabilities never accidentally set MaxReconnects=0 or 0s timeouts.
func (cfg *NatsConfig) EffectiveSettings() (
	connectTimeout time.Duration,
	reconnectWait time.Duration,
	reconnectJitter time.Duration,
	flushTimeout time.Duration,
	pingInterval time.Duration,
	maxReconnects int,
	maxPingsOut int,
) {
	connectTimeout = cfg.ConnectTimeout
	if connectTimeout <= 0 {
		connectTimeout = 5 * time.Second
	}
	reconnectWait = cfg.ReconnectWait
	if reconnectWait <= 0 {
		reconnectWait = 1 * time.Second
	}
	reconnectJitter = cfg.ReconnectJitter
	if reconnectJitter <= 0 {
		reconnectJitter = 500 * time.Millisecond
	}
	flushTimeout = cfg.FlushTimeout
	if flushTimeout <= 0 {
		flushTimeout = 5 * time.Second
	}
	pingInterval = cfg.PingInterval
	if pingInterval <= 0 {
		pingInterval = 30 * time.Second
	}
	maxPingsOut = cfg.MaxPingsOut
	if maxPingsOut <= 0 {
		maxPingsOut = 3
	}
	switch {
	case cfg.DisableReconnect:
		maxReconnects = 0
	case cfg.MaxReconnects == 0:
		maxReconnects = -1
	default:
		maxReconnects = cfg.MaxReconnects
	}
	return
}

// -----------------------------------------------------------------------------

func fileExists(path string) bool {
	trimmed := strings.TrimSpace(path)
	if trimmed == "" {
		return false
	}
	info, err := os.Stat(trimmed)
	return err == nil && !info.IsDir()
}

func extractNatsHost(rawServer string) string {
	trimmed := strings.TrimSpace(rawServer)
	if trimmed == "" {
		return ""
	}
	if strings.Contains(trimmed, "://") {
		if u, err := url.Parse(trimmed); err == nil {
			return strings.TrimSpace(u.Hostname())
		}
	}
	if host, _, err := net.SplitHostPort(trimmed); err == nil {
		return strings.TrimSpace(host)
	}
	return trimmed
}

func isLocalDevPlaintextHost(host string) bool {
	h := strings.ToLower(strings.TrimSpace(host))
	return h == "127.0.0.1" || h == "localhost" || h == "::1"
}

// ResolveNatsConfig loads capabilities.nats from AppConfig, merges service-private
// local.<svc>.tls / local.tls X.509 paths, and activates mTLS automatically when
// explicitly enabled, using tls://, or targeting a non-127.0.0.1 broker with provisioned certs.
func ResolveNatsConfig(appConfig *toolbox_config.AppConfig, defaultClientID string) (NatsConfig, error) {
	if appConfig == nil {
		return NatsConfig{}, fmt.Errorf("validated AppConfig is required to resolve nats configuration")
	}

	var cfg NatsConfig
	if err := appConfig.GetCapability("nats", &cfg); err != nil {
		return NatsConfig{}, fmt.Errorf("failed to resolve nats capability: %w", err)
	}
	if strings.TrimSpace(cfg.ClientID) == "" {
		cfg.ClientID = defaultClientID
	}

	serviceKey := strings.TrimSpace(appConfig.GetServiceName())
	if serviceKey == "" {
		serviceKey = defaultClientID
	}
	localTLS := appConfig.GetLocalTLSConfig(serviceKey)

	if cfg.TLS == nil && (localTLS.CAFile != "" || localTLS.CertFile != "" || localTLS.KeyFile != "") {
		cfg.TLS = &TLSConfig{}
	}
	if cfg.TLS != nil {
		if strings.TrimSpace(cfg.TLS.CAFile) == "" {
			cfg.TLS.CAFile = localTLS.CAFile
		}
		if strings.TrimSpace(cfg.TLS.CertFile) == "" {
			cfg.TLS.CertFile = localTLS.CertFile
		}
		if strings.TrimSpace(cfg.TLS.KeyFile) == "" {
			cfg.TLS.KeyFile = localTLS.KeyFile
		}
	}

	hasTLSScheme := false
	hasNonLocalhostTarget := false
	for _, s := range cfg.Servers {
		if strings.HasPrefix(strings.ToLower(strings.TrimSpace(s)), "tls://") {
			hasTLSScheme = true
		}
		if host := extractNatsHost(s); host != "" && !isLocalDevPlaintextHost(host) {
			hasNonLocalhostTarget = true
		}
	}

	if hasTLSScheme && cfg.TLS != nil {
		cfg.TLS.Enabled = true
	} else if hasNonLocalhostTarget && cfg.TLS != nil && !cfg.TLS.Enabled {
		if fileExists(cfg.TLS.CAFile) && fileExists(cfg.TLS.CertFile) && fileExists(cfg.TLS.KeyFile) {
			cfg.TLS.Enabled = true
			cfg.TLS.VerifyClient = true
		}
	}

	return cfg, nil
}
