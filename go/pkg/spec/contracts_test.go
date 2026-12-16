package spec

import (
	"strings"
	"testing"

	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/reflect/protodesc"
	"google.golang.org/protobuf/types/descriptorpb"

	config_schemas "github.com/Bastien-Antigravity/distributed-config/src/schemas"
)

func TestExtractProtoTextAndCapnpAndRenderProtoIDL(t *testing.T) {
	sampleProto := `syntax = "proto3";
package demo;
service DemoService {
  option (google.api.default_host) = { host: "localhost" };
  rpc Ping (PingReq) returns (PingResp);
  rpc StreamData (stream Req) returns (stream Resp);
}`
	ops := ExtractProtoTextOperations(sampleProto)
	if len(ops) != 2 {
		t.Fatalf("expected 2 RPC operations, got %d", len(ops))
	}
	if ops[0].Kind != "RPC" || ops[0].Target != "demo.DemoService/Ping" {
		t.Fatalf("unexpected first op: %+v", ops[0])
	}
	if ops[1].Kind != "BIDI_STREAM" || ops[1].Input != "stream Req" || ops[1].Output != "stream Resp" {
		t.Fatalf("unexpected streaming op: %+v", ops[1])
	}

	sampleCapnp := `
enum Level {
  info @0;
  error @1;
}
struct Packet {
  id @0 :Text;
  payload @1 :Data;
}`
	capOps := ExtractCapnpOperations(sampleCapnp)
	if len(capOps) != 2 {
		t.Fatalf("expected 2 capnp items, got %d", len(capOps))
	}
	if capOps[0].Kind != "ENUM" || capOps[1].Kind != "STRUCT" {
		t.Fatalf("unexpected capnp operations: %+v", capOps)
	}

	rendered := RenderProtoIDL((&config_schemas.ConfigMsg{}).ProtoReflect().Descriptor().ParentFile())
	if !strings.Contains(rendered, "message ConfigMsg") || !strings.Contains(rendered, "FULL_REFRESH") {
		t.Fatalf("expected rendered ConfigMsg IDL, got: %s", rendered)
	}

	env := NewContractsEnvelope("test_svc", "1.0.0", "unit test", []ExchangeContract{{ID: "rest", Type: "HTTP/REST"}})
	if !env.Reliable || !env.Exhaustive || len(env.Contracts) != 1 {
		t.Fatalf("unexpected envelope: %+v", env)
	}
}

func TestContractsCommentStrippingNestedCapnpDescriptorAndEnvelopeOptions(t *testing.T) {
	commentedProto := `syntax = "proto3";
package demo;
// service IgnoredSvc { rpc Ghost (A) returns (B); }
service RealSvc {
  // rpc CommentedOut (Req) returns (Resp);
  /*
    rpc BlockCommented (Req) returns (Resp);
  */
  rpc LiveCall (PingReq) returns (stream PingResp);
}`
	ops := ExtractProtoTextOperations(commentedProto)
	if len(ops) != 1 || ops[0].Name != "LiveCall" || ops[0].Kind != "SERVER_STREAM" {
		t.Fatalf("expected only LiveCall after stripping comments, got %+v", ops)
	}

	nestedCapnp := `
# struct CommentedStruct { ghost @0 :Text; }
struct OuterPacket {
  id @0 :Text;
  body :union {
    ping @1 :Void;
    pong @2 :Text;
  }
  footer @3 :UInt64;
}`
	capOps := ExtractCapnpOperations(nestedCapnp)
	if len(capOps) != 1 || capOps[0].Name != "OuterPacket" {
		t.Fatalf("expected 1 OuterPacket struct, got %+v", capOps)
	}
	if !strings.Contains(capOps[0].Input, "footer @3 :UInt64") {
		t.Fatalf("expected nested-brace struct to retain fields after inner union, got %q", capOps[0].Input)
	}

	fdp := &descriptorpb.FileDescriptorProto{
		Name:    proto.String("demo.proto"),
		Package: proto.String("demo.v2"),
		Syntax:  proto.String("proto3"),
		MessageType: []*descriptorpb.DescriptorProto{
			{Name: proto.String("Req")},
			{Name: proto.String("Resp")},
		},
		Service: []*descriptorpb.ServiceDescriptorProto{
			{
				Name: proto.String("ControlPlane"),
				Method: []*descriptorpb.MethodDescriptorProto{
					{
						Name:       proto.String("Ping"),
						InputType:  proto.String(".demo.v2.Req"),
						OutputType: proto.String(".demo.v2.Resp"),
					},
					{
						Name:            proto.String("Watch"),
						InputType:       proto.String(".demo.v2.Req"),
						OutputType:      proto.String(".demo.v2.Resp"),
						ClientStreaming: proto.Bool(true),
						ServerStreaming: proto.Bool(true),
					},
				},
			},
		},
	}
	fd, err := protodesc.NewFile(fdp, nil)
	if err != nil {
		t.Fatalf("protodesc.NewFile failed: %v", err)
	}
	descOps := ExtractProtoDescriptorOperations(fd)
	if len(descOps) != 2 || descOps[0].Target != "demo.v2.ControlPlane/Ping" || descOps[1].Kind != "BIDI_STREAM" {
		t.Fatalf("unexpected descriptor ops: %+v", descOps)
	}

	manualEnv := NewContractsEnvelopeWithOptions("partial_svc", "1.0.0", "manual", nil, EnvelopeOptions{
		Reliable:   true,
		Exhaustive: false,
	})
	if !manualEnv.Reliable || manualEnv.Exhaustive {
		t.Fatalf("expected Reliable=true, Exhaustive=false, got %+v", manualEnv)
	}
}
