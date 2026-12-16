// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Ephemeral SafeSocket ("tcp-hello") echo server verifying cross-language wire
// framing and handshake compatibility across Go, Python, Rust, and C++ ManagedConnection clients.
// Failure policy: Fail-Fast on bind failure; per-client bounded read/write echo.
//
// DATA FLOW:
// Ephemeral loopback port allocation -> SafeSocket tcp-hello Listen -> Accept -> ReadMessage -> ECHO:<payload>
//
// KEY PARAMETERS:
// - os.Args[1]: Path to port file written atomically once SafeSocket server is listening.
// -----------------------------------------------------------------------------

package main

import (
	"net"
	"os"
	"time"

	safesocket "github.com/Bastien-Antigravity/safe-socket"
	"github.com/Bastien-Antigravity/safe-socket/src/interfaces"
)

// -----------------------------------------------------------------------------

func handleClient(conn interfaces.TransportConnection) {
	defer func() { _ = conn.Close() }()
	msg, err := conn.ReadMessage()
	if err != nil {
		return
	}
	reply := append([]byte("ECHO:"), msg...)
	_, _ = conn.Write(reply)
}

func main() {
	if len(os.Args) < 2 {
		_, _ = os.Stderr.WriteString("usage: transport_echo_server <port_file>\n")
		os.Exit(1)
	}
	portFile := os.Args[1]

	probe, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		_, _ = os.Stderr.WriteString("probe listen failed: " + err.Error() + "\n")
		os.Exit(1)
	}
	_, port, _ := net.SplitHostPort(probe.Addr().String())
	_ = probe.Close()

	addr := net.JoinHostPort("127.0.0.1", port)
	sock, err := safesocket.CreateWithConfig("tcp-hello:echo_server", addr, safesocket.SocketConfig{
		PublicIP:         "127.0.0.1",
		HandshakeTimeout: 3 * time.Second,
		Deadline:         5 * time.Second,
	}, "server", true)
	if err != nil {
		_, _ = os.Stderr.WriteString("safesocket server create failed: " + err.Error() + "\n")
		os.Exit(1)
	}
	defer func() { _ = sock.Close() }()

	if err := os.WriteFile(portFile, []byte(port), 0600); err != nil {
		_, _ = os.Stderr.WriteString("failed to write port file: " + err.Error() + "\n")
		os.Exit(1)
	}

	for {
		conn, acceptErr := sock.Accept()
		if acceptErr != nil {
			return
		}
		go handleClient(conn)
	}
}
