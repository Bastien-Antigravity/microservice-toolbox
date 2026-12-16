#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Python ManagedConnection SafeSocket echo probe verifying wire-level tcp-hello framing,
Write/Receive roundtrip, and per-connection WireTap SAFESOCKET telemetry lifecycle.
Failure policy: Fail-Fast with non-zero exit status on wire or telemetry mismatch.

DATA FLOW:
CLI port -> NetworkManager.connect_with_retry -> write -> receive -> close -> Assert WireTap snapshot

KEY PARAMETERS:
- sysArgv[1]: Loopback TCP port of the Go SafeSocket echo server.
"""

from os.path import abspath as osPathAbspath, dirname as osPathDirname, join as osPathJoin
from sys import argv as sysArgv, exit as sysExit, path as sysPath, stderr as sysStderr

sysPath.insert(0, osPathAbspath(osPathJoin(osPathDirname(__file__), "..", "python")))

from microservice_toolbox import wiretap
from microservice_toolbox.conn_manager.manager import NetworkManager


# -----------------------------------------------------------------------------------------------
def main() -> int:
    if len(sysArgv) < 2:
        sysStderr.write("usage: echo_client.py <port>\n")
        return 1
    port = sysArgv[1]

    wiretap.reset()
    wiretap.set_enabled(True)
    wiretap.set_local_service("python-echo-probe")

    nm = NetworkManager(2, 25, 100, 2000, 1.5, 0.0)
    mc = nm.connect_with_retry("127.0.0.1", port, "127.0.0.1", "tcp-hello")
    mc.write(b"hello-from-python")
    reply = mc.receive(4096)
    if reply != b"ECHO:hello-from-python":
        sysStderr.write(f"Python echo mismatch: {reply!r}\n")
        return 1
    mc.close()

    snap = wiretap.snapshot()
    matched = [
        e for e in snap
        if e.get("protocol") == "SAFESOCKET"
        and int(e.get("total_frames", 0)) >= 2
        and int(e.get("active_conns", -1)) == 0
    ]
    if not matched:
        sysStderr.write(f"Python WireTap missing closed SAFESOCKET edge: {snap!r}\n")
        return 1

    sysStderr.write("Python: SafeSocket echo & WireTap OK\n")
    return 0


if __name__ == "__main__":
    sysExit(main())
