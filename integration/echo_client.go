// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Go ManagedConnection SafeSocket echo probe verifying wire-level tcp-hello framing,
// full-duplex Write/Receive roundtrip, and per-connection WireTap SAFESOCKET telemetry.
// Failure policy: Fail-Fast with non-zero exit code on mismatch or missing telemetry.
//
// DATA FLOW:
// CLI port -> ManagedConnection (tcp-hello) -> Write -> Receive -> Close -> Assert WireTap SAFESOCKET edge
//
// KEY PARAMETERS:
// - os.Args[1]: Target loopback port of transport_echo_server.
// -----------------------------------------------------------------------------

package main

import (
	"fmt"
	"os"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/conn_manager"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"
	safesocket "github.com/Bastien-Antigravity/safe-socket"
)

// -----------------------------------------------------------------------------

func main() {
	if len(os.Args) < 2 {
		_, _ = os.Stderr.WriteString("usage: echo_client <port>\n")
		os.Exit(1)
	}
	port := os.Args[1]
	ip := "127.0.0.1"
	pub := "127.0.0.1"

	wiretap.Reset()
	wiretap.SetEnabled(true)
	wiretap.SetLocalService("go-echo-probe")

	nm := conn_manager.NewNetworkManagerWithPolicy(2, 25, 100, 2000, 1.5, 0.0)
	mc, err := nm.ConnectWithRetryEndpoint(conn_manager.NewEndpoint(ip, port, pub, "tcp-hello:go_echo_probe"))
	if err != nil {
		_, _ = os.Stderr.WriteString("Go echo connect failed: " + err.Error() + "\n")
		os.Exit(1)
	}
	if _, err := mc.Write([]byte("hello-from-go")); err != nil {
		_, _ = os.Stderr.WriteString("Go echo write failed: " + err.Error() + "\n")
		os.Exit(1)
	}
	reply, err := mc.Receive()
	if err != nil {
		_, _ = os.Stderr.WriteString("Go echo receive failed: " + err.Error() + "\n")
		os.Exit(1)
	}
	if string(reply) != "ECHO:hello-from-go" {
		_, _ = os.Stderr.WriteString("Go echo mismatch: " + string(reply) + "\n")
		os.Exit(1)
	}
	_ = mc.Close()
	safesocket.FlushTelemetry(500 * time.Millisecond)

	snap := wiretap.Snapshot()
	found := false
	for _, e := range snap {
		if e.Protocol == "SAFESOCKET" && e.TotalFrames >= 2 && e.ActiveConns == 0 {
			found = true
			break
		}
	}
	if !found {
		_, _ = os.Stderr.WriteString(fmt.Sprintf("Go WireTap did not record closed SAFESOCKET edge: %+v\n", snap))
		os.Exit(1)
	}
	_, _ = os.Stderr.WriteString("Go: SafeSocket echo & WireTap OK\n")
}
