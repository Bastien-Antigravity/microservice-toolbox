#!/usr/bin/env python
# coding:utf-8

"""
ESSENTIAL PROCESS:
Manages the application lifecycle and coordinates graceful shutdown procedures.
Captures OS signals and executes registered cleanup handlers in reverse order (LIFO).

DATA FLOW:
1. Components register cleanup functions with the manager.
2. Manager blocks until a termination signal (SIGINT, SIGTERM) or shutdown request.
3. Registered handlers are executed in LIFO order, ensuring resources are released cleanly.

KEY PARAMETERS:
- ShutdownFunc: A callable that returns None, used for cleanup operations.
"""

from signal import (
    SIGINT as sigSIGINT,
    SIGTERM as sigSIGTERM,
    Signals as sigSignals,
    signal as sigSignal,
)
from threading import Event as threadingEvent, Lock as threadingLock, Thread as threadingThread
from typing import (
    Callable as typeCallable,
    List as typeList,
    Optional as typeOptional,
    Tuple as typeTuple,
)

from ..logger import Logger, ensure_safe_logger

# -----------------------------------------------------------------------------------------------

ShutdownFunc = typeCallable[[], None]
CancelShutdownFunc = typeCallable[[threadingEvent], None]

# -----------------------------------------------------------------------------------------------


class LifecycleManager:
    """
    LifecycleManager handles application lifecycle and graceful shutdown.
    Captures signals (SIGINT, SIGTERM) and executes registered cleanup functions in LIFO order
    with cooperative cancellation tokens on per-hook timeout.
    """

    Name = "LifecycleManager"
    DEFAULT_HOOK_TIMEOUT = 10.0

    # -----------------------------------------------------------------------------------------------

    def __init__(self, logger: typeOptional[Logger] = None, hook_timeout: float = DEFAULT_HOOK_TIMEOUT):
        self._lock = threadingLock()
        self._cleanups: typeList[typeTuple[str, CancelShutdownFunc]] = []
        self._shutting_down: bool = False
        self._done_event = threadingEvent()
        self.logger = ensure_safe_logger(logger)
        self._shutdown_event = threadingEvent()
        self.hook_timeout = hook_timeout

    # -----------------------------------------------------------------------------------------------

    def register(self, name: str, fn: ShutdownFunc) -> bool:
        """Adds a cleanup function to the shutdown list safely under lock."""
        return self.register_with_cancel(name, lambda _cancel_ev: fn())

    # -----------------------------------------------------------------------------------------------

    def register_with_cancel(self, name: str, fn: CancelShutdownFunc) -> bool:
        """Registers a cooperative cancellation-aware cleanup hook receiving a threading.Event.
        Returns False and logs WARNING if shutdown has already started.
        """
        with self._lock:
            if self._shutting_down:
                self.logger.warning(
                    "{0} : Rejecting cleanup hook '{1}' registered after shutdown started".format(self.Name, name)
                )
                return False
            self._cleanups.append((name, fn))
            return True

    # -----------------------------------------------------------------------------------------------

    def request_shutdown(self) -> None:
        """Signals Wait() to wake up and execute registered cleanups."""
        self._shutdown_event.set()

    # -----------------------------------------------------------------------------------------------

    def wait(self) -> None:
        """Blocks until SIGINT, SIGTERM, or request_shutdown(), then executes cleanups."""

        def signal_handler(sig, frame):
            sig_name = sigSignals(sig).name
            self.logger.info("{0} : Received signal {1}. Initiating graceful shutdown...".format(self.Name, sig_name))
            self._shutdown_event.set()

        sigSignal(sigSIGINT, signal_handler)
        sigSignal(sigSIGTERM, signal_handler)

        try:
            while not self._shutdown_event.is_set():
                self._shutdown_event.wait(timeout=1.0)
        except (KeyboardInterrupt, SystemExit) as exc:
            self.logger.info(
                "{0} : Interrupted ({1}). Initiating graceful shutdown...".format(self.Name, type(exc).__name__)
            )

        self.execute_cleanups()

    # -----------------------------------------------------------------------------------------------

    def execute_cleanups(self) -> None:
        """Executes registered cleanups in reverse order (LIFO) with cooperative cancel tokens.
        Idempotent: concurrent callers wait until the active cleanup sequence completes.
        """
        with self._lock:
            if self._shutting_down:
                already_running = True
            else:
                already_running = False
                self._shutting_down = True
                hooks = list(self._cleanups)
                self._cleanups.clear()
                timeout = self.hook_timeout

        if already_running:
            self._done_event.wait()
            return

        failed_count = 0
        timed_out_count = 0
        try:
            for name, fn in reversed(hooks):
                self.logger.info("{0} : Running cleanup '{1}'...".format(self.Name, name))
                cancel_event = threadingEvent()
                if timeout and timeout > 0:
                    err_holder: typeList[BaseException] = []

                    def _run_hook(
                        target_fn: CancelShutdownFunc = fn,
                        ev: threadingEvent = cancel_event,
                        holder: typeList[BaseException] = err_holder,
                    ) -> None:
                        try:
                            target_fn(ev)
                        except BaseException as exc:
                            holder.append(exc)

                    worker = threadingThread(target=_run_hook, daemon=True)
                    worker.start()
                    worker.join(timeout=timeout)
                    if worker.is_alive():
                        cancel_event.set()
                        timed_out_count += 1
                        self.logger.error(
                            "{0} : Cleanup '{1}' timed out after {2}s; cancellation signaled, advancing to remaining hooks".format(
                                self.Name, name, timeout
                            )
                        )
                    elif err_holder:
                        failed_count += 1
                        self.logger.error("{0} : Cleanup '{1}' failed: {2}".format(self.Name, name, err_holder[0]))
                else:
                    try:
                        fn(cancel_event)
                    except BaseException as e:
                        failed_count += 1
                        self.logger.error("{0} : Cleanup '{1}' failed: {2}".format(self.Name, name, e))

            if failed_count > 0 or timed_out_count > 0:
                self.logger.warning(
                    "{0} : Shutdown completed with {1} failed and {2} timed-out hook(s); timed-out workers may still be running.".format(
                        self.Name, failed_count, timed_out_count
                    )
                )
            else:
                self.logger.info("{0} : Clean shutdown completed.".format(self.Name))
        finally:
            self._done_event.set()

    _execute_cleanups = execute_cleanups


# -----------------------------------------------------------------------------------------------


# compat:reexport
def new_manager(hook_timeout: float = LifecycleManager.DEFAULT_HOOK_TIMEOUT) -> LifecycleManager:
    """Creates a new lifecycle manager with default logging and bounded hook timeout."""
    return LifecycleManager(hook_timeout=hook_timeout)


# -----------------------------------------------------------------------------------------------


# compat:reexport
def new_manager_with_logger(
    logger: Logger, hook_timeout: float = LifecycleManager.DEFAULT_HOOK_TIMEOUT
) -> LifecycleManager:
    """Creates a new lifecycle manager with an explicit logger and bounded hook timeout."""
    return LifecycleManager(logger=logger, hook_timeout=hook_timeout)
