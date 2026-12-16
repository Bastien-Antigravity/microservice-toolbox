#!/usr/bin/env python
# coding:utf-8

from types import SimpleNamespace as tSimpleNamespace
from unittest import TestCase as utTestCase, main as utMain

from microservice_toolbox.contracts import (
    ContractOperation,
    ContractPeer,
    ContractsEnvelope,
    ExchangeContract,
    build_contracts_envelope,
    extract_capnp_operations,
    extract_fastapi_operations,
    extract_proto_operations,
)
from microservice_toolbox.spec import build_spec_from_config


class TestContractsHelpers(utTestCase):
    def test_extract_proto_operations_and_envelope(self) -> None:
        proto = """
syntax = "proto3";
package demo_pkg;
service DemoControl {
  option (google.api.default_host) = { host: "localhost" };
  rpc GetStatus(StatusReq) returns (StatusResp);
  rpc Connect(stream ClientMsg) returns (stream ServerCmd);
}
"""
        ops = extract_proto_operations(proto)
        self.assertEqual(len(ops), 2)
        self.assertEqual(ops[0].kind, "RPC")
        self.assertEqual(ops[0].target, "demo_pkg.DemoControl/GetStatus")
        self.assertEqual(ops[1].kind, "BIDI_STREAM")
        self.assertEqual(ops[1].input, "stream ClientMsg")
        self.assertEqual(ops[1].output, "stream ServerCmd")

        capnp = """
enum Level {
  info @0; # info level
  error @1;
}
struct Packet {
  id @0 :Text;
}
"""
        cap_ops = extract_capnp_operations(capnp)
        self.assertEqual(len(cap_ops), 2)
        self.assertEqual(cap_ops[0].kind, "ENUM")
        self.assertEqual(cap_ops[1].kind, "STRUCT")

        contract = ExchangeContract(
            id="grpc",
            type="gRPC / Protobuf",
            tab_label="gRPC Control",
            port=50051,
            peers=[ContractPeer(service="web_interface", role="consumer")],
            operations=ops,
            schema_format="proto3",
            schema=proto,
        )
        env = build_contracts_envelope("demo_service", "1.2.3", "unit_test", [contract])
        self.assertTrue(env["reliable"])
        self.assertTrue(env["exhaustive"])
        self.assertEqual(len(env["contracts"]), 1)
        self.assertEqual(env["contracts"][0]["tabLabel"], "gRPC Control")
        parsed = ContractsEnvelope.from_dict(env)
        self.assertEqual(parsed.service, "demo_service")
        self.assertEqual(parsed.contracts[0].operations[0].name, "GetStatus")

    def test_extract_fastapi_operations_and_spec_forwarding(self) -> None:
        async def status_handler():
            """Returns live daemon health."""
            return {}

        mock_app = tSimpleNamespace(
            routes=[
                tSimpleNamespace(path="/api/v1/status", methods={"GET", "HEAD"}, name="get_status", endpoint=status_handler),
                tSimpleNamespace(path="/openapi.json", methods={"GET"}, name="openapi", endpoint=None),
            ]
        )
        ops = extract_fastapi_operations(mock_app)
        self.assertEqual(len(ops), 1)
        self.assertEqual(ops[0].kind, "GET")
        self.assertEqual(ops[0].target, "/api/v1/status")
        self.assertIn("Returns live daemon health.", ops[0].description)

        mock_cfg = tSimpleNamespace(
            get_version=lambda: "1.0.0",
            get_listen_addr=lambda cap: "127.0.0.1:9000",
            get_rest_addr=lambda cap: "127.0.0.1:9001",
            get_grpc_listen_addr=lambda cap: "",
        )
        spec = build_spec_from_config(
            mock_cfg,
            "demo_cap",
            name="Demo",
            tag="demo-mfe",
            layer="L1",
            category="Base Fleet",
            description="Demo svc",
            doc_link="doc.md",
            protocol="HTTP/REST",
            framing="Port %s REST",
            contracts=[ExchangeContract(id="rest", type="HTTP/REST", operations=ops)],
        )
        d = spec.to_dict()
        self.assertEqual(len(d.get("contracts", [])), 1)
        self.assertEqual(d["contracts"][0]["id"], "rest")

    def test_comment_stripping_and_envelope_truthfulness_flags(self) -> None:
        proto = """
syntax = "proto3";
package demo_pkg;
// service Ignored { rpc Fake(A) returns (B); }
service LiveService {
  // rpc CommentedLine(A) returns (B);
  /* rpc CommentedBlock(A) returns (B); */
  rpc RealOp(Req) returns (stream Resp);
}
"""
        ops = extract_proto_operations(proto)
        self.assertEqual(len(ops), 1)
        self.assertEqual(ops[0].name, "RealOp")
        self.assertEqual(ops[0].kind, "SERVER_STREAM")

        capnp = """
# struct CommentedStruct { ghost @0 :Text; }
struct Outer {
  id @0 :Text;
  payload :union { a @1 :Void; b @2 :Text; }
  tail @3 :UInt64;
}
"""
        cap_ops = extract_capnp_operations(capnp)
        self.assertEqual(len(cap_ops), 1)
        self.assertEqual(cap_ops[0].name, "Outer")
        self.assertIn("tail @3 :UInt64", cap_ops[0].input)

        env = build_contracts_envelope(
            "manual_svc", "1.0.0", "manual", [], reliable=True, exhaustive=False
        )
        self.assertTrue(env["reliable"])
        self.assertFalse(env["exhaustive"])


if __name__ == "__main__":
    utMain()

