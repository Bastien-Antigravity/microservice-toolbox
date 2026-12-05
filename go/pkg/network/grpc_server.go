// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Configures and launches gRPC servers with Docker Guard address binding rules.
//
// DATA FLOW:
// Listen Address -> Docker Guard Resolver -> gRPC Listener
//
// KEY PARAMETERS:
// - addr: Configured host:port listen string.
// -----------------------------------------------------------------------------

package network

import (
	"fmt"
	"net"
	"time"

	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/connectivity"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/logger"
	"github.com/Bastien-Antigravity/microservice-toolbox/go/pkg/wiretap"
	"google.golang.org/grpc"
	"google.golang.org/grpc/keepalive"
	"google.golang.org/grpc/reflection"
)

// GRPCServer is a standardized wrapper for gRPC servers in the toolbox.
type GRPCServer struct {
	Server *grpc.Server
	Addr   string
	Logger logger.Logger
}

// NewGRPCServer creates a new gRPC server wrapper with default logging.
func NewGRPCServer(addr string, opts ...grpc.ServerOption) *GRPCServer {
	return NewGRPCServerWithLogger(addr, nil, opts...)
}

// NewGRPCServerWithLogger creates a new gRPC server wrapper with an explicit logger.
// It automatically applies the "Docker Guard" policy to the binding address.
func NewGRPCServerWithLogger(addr string, l logger.Logger, opts ...grpc.ServerOption) *GRPCServer {
	safeLogger := logger.EnsureSafeLogger(l)

	// Validate and preserve configured bind address (no silent fallback)
	resolver := connectivity.NewResolver()
	resolvedAddr, err := resolver.ResolveFullBindAddr(addr)
	if err != nil {
		safeLogger.Error("Toolbox: Invalid gRPC bind address %q: %v", addr, err)
		panic(fmt.Sprintf("network.NewGRPCServerWithLogger: invalid configured gRPC bind address %q: %v", addr, err))
	}

	keepaliveOpts := []grpc.ServerOption{
		grpc.KeepaliveEnforcementPolicy(keepalive.EnforcementPolicy{
			MinTime:             10 * time.Second,
			PermitWithoutStream: true,
		}),
		grpc.KeepaliveParams(keepalive.ServerParameters{
			Time:    60 * time.Second,
			Timeout: 20 * time.Second,
		}),
	}
	allOpts := append(keepaliveOpts, wiretap.ServerOptions()...)
	allOpts = append(allOpts, opts...)
	s := grpc.NewServer(allOpts...)
	reflection.Register(s) // Enable reflection by default for debugging
	return &GRPCServer{
		Server: s,
		Addr:   resolvedAddr,
		Logger: safeLogger,
	}
}

// Start begins listening and serving.
func (s *GRPCServer) Start() error {
	lis, err := net.Listen("tcp", s.Addr)
	if err != nil {
		return fmt.Errorf("failed to listen: %v", err)
	}
	s.Logger.Info("Toolbox: GRPC Server listening on %s", s.Addr)
	return s.Server.Serve(lis)
}

// Stop performs a graceful shutdown.
func (s *GRPCServer) Stop() {
	s.Logger.Info("Toolbox: Stopping GRPC Server...")
	s.Server.GracefulStop()
}
