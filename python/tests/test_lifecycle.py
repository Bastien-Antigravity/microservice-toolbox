#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Unit tests for Python LifecycleManager LIFO execution and shutdown signaling.
"""

from microservice_toolbox.lifecycle import new_manager


def test_lifecycle_lifo_execution():
    lm = new_manager()
    order = []
    lm.register("first", lambda: order.append("first"))
    lm.register("second", lambda: order.append("second"))
    lm.execute_cleanups()
    assert order == ["second", "first"]
    # Second call should be a no-op since hooks drained cleanly
    lm.execute_cleanups()
    assert order == ["second", "first"]


def test_lifecycle_hook_timeout_continues_lifo():
    import threading
    import time

    lm = new_manager(hook_timeout=0.05)
    assert lm.hook_timeout == 0.05
    release = threading.Event()
    executed = []

    lm.register("first_surviving", lambda: executed.append("first_surviving"))
    lm.register("second_hung", lambda: (executed.append("second_hung_started"), release.wait(2.0)))
    lm.register("third_fast", lambda: executed.append("third_fast"))

    start = time.monotonic()
    lm.execute_cleanups()
    elapsed = time.monotonic() - start
    release.set()

    assert elapsed < 0.5
    assert executed == ["third_fast", "second_hung_started", "first_surviving"]


def test_lifecycle_pre_wait_request_shutdown():
    lm = new_manager()
    done = []
    lm.register("cleanup", lambda: done.append(True))
    lm.request_shutdown()
    lm.wait()
    assert done == [True]

