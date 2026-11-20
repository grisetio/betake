from __future__ import annotations

import asyncio
import errno
import tempfile
import unittest
from collections.abc import Callable, Mapping
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace
from typing import Any, cast

from betake.broker import Broker, BrowserState
from betake.firefox_releases import ReleaseLine
from betake.machine_setup import MachineSetupError
from betake.protocol import ProtocolError
from betake.protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE
from betake.registry import BROWSER_IDLE_STOP_SECONDS
from betake.security_hold import TOLERANCE, SecurityHold, watch_state_path
from betake.supervision import SupervisionPolicy
from betake.tab_state import WorkspaceTabKey
from tests.broker_test_support import FakeDriver
from tests.core_browser_recorder import MICROS, Recorder, Script, recorded
from tests.core_vectors import assert_recorded
from tests.test_browser_supervision import _ManualClock
from tests.test_security_pause_broker import (
    NEXT_AT,
    RUNNING,
    write_behind,
    write_current,
    write_exploited,
)

MODULE = "tests.test_core_browser_vectors"
ONE = "core-browser-one"
TWO = "core-browser-two"
BACKOFF: Mapping[str, float | int] = {
    "initial_delay": 0.0,
    "backoff_base": 2.0,
    "backoff_factor": 2.0,
    "backoff_cap": 8.0,
    "stable_after": 100.0,
    "watchdog_interval": 15.0,
    "restart_hint": 5.0,
    "probe_timeout": 5.0,
    "probe_attempts": 1,
}
QUIET: Mapping[str, float | int] = {**BACKOFF, "watchdog_interval": 3600.0}
DELAYED: Mapping[str, float | int] = {**QUIET, "initial_delay": 10.0}
FIRST_RESTART_ONLY: Mapping[str, float | int] = {
    "backoff_base": 3600.0,
    "backoff_cap": 3600.0,
    "watchdog_interval": 3600.0,
}
SLOW_PROBE: Mapping[str, float | int] = {**QUIET, "probe_timeout": 200.0}
THREE_LAUNCHES: Mapping[str, float | int] = {**QUIET, "launch_failure_limit": 3}
IDLE = float(BROWSER_IDLE_STOP_SECONDS)
PROBE_POLICIES: tuple[Mapping[str, float | int], ...] = (
    {},
    {"probe_attempts": 1},
    {"probe_attempts": 3, "probe_retry_pause": 0.25, "probe_timeout": 0.0004},
    {"probe_timeout": 0.0125, "drain_timeout": 0.0005},
    {"probe_timeout": 2.5005, "drain_timeout": 0.0015},
)
PROBE_OUTCOMES: tuple[tuple[str, ...], ...] = (
    ("healthy",),
    ("dead",),
    ("unresponsive", "healthy"),
    ("unresponsive", "dead"),
    ("unresponsive", "unresponsive", "healthy"),
    ("unresponsive", "unresponsive", "unresponsive"),
)


def policy(overrides: Mapping[str, float | int]) -> SupervisionPolicy:
    return cast("Callable[..., SupervisionPolicy]", SupervisionPolicy)(**overrides)


def crashed() -> ProtocolError:
    return ProtocolError(BROWSER_CRASHED, "the browser crashed")


def launch_refused() -> RuntimeError:
    return RuntimeError("the fake browser did not launch")


def read_only() -> ProtocolError:
    try:
        raise OSError(errno.EROFS, "Read-only file system", "/private/profile")
    except OSError as error:
        refused = ProtocolError(BROWSER_CRASHED, "the pinned browser failed to start")
        refused.__cause__ = error
        return refused


def machine_refused() -> ProtocolError:
    refused = ProtocolError(
        IDENTITY_INCOMPATIBLE, "this computer's setup record cannot be read"
    )
    refused.__cause__ = MachineSetupError("this computer's setup record cannot be read")
    return refused


def code(response: Mapping[str, object]) -> str | None:
    error = cast("Mapping[str, object] | None", response.get("error"))
    return None if error is None else cast("str", error["code"])


def expect(response: Mapping[str, object], expected: str | None) -> None:
    if code(response) != expected:
        raise AssertionError(f"expected {expected}, got {response!r}")


async def started(recorder: Recorder, session: str = ONE) -> None:
    asked = recorder.ask(session)
    await recorder.finish("start")
    await recorder.settle(asked.done)
    expect(asked.result(), None)


async def crash(recorder: Recorder, session: str = ONE) -> asyncio.Task[Any]:
    recorder.driver.title_failure = crashed()
    recorder.driver.title_kills_browser = True
    asked = recorder.ask(session, "page.get_title")
    await recorder.settle(
        lambda: recorder.broker._browser_state is not BrowserState.RUNNING
    )
    return asked


async def crash_and_fail_recovery(recorder: Recorder) -> None:
    asked = await crash(recorder)
    await recorder.finish("recover", launch_refused())
    await recorder.settle(asked.done)
    expect(asked.result(), BROWSER_CRASHED)


async def backoff_to_the_cap(recorder: Recorder) -> None:
    await started(recorder)
    await crash_and_fail_recovery(recorder)
    for when in (2.0, 6.0, 14.0, 22.0, 30.0):
        await recorder.advance(when - 1.0)
        refused = await recorder.answer(ONE)
        if code(refused) not in {"browser_unavailable", "browser_cannot_start"}:
            raise AssertionError(f"the browser answered while down: {refused!r}")
        await recorder.advance(when)
        await recorder.finish("recover", launch_refused())
    await recorder.advance(38.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def stability_window(recorder: Recorder) -> None:
    await started(recorder)
    asked = await crash(recorder)
    await recorder.finish("recover")
    await recorder.settle(asked.done)
    await recorder.advance(50.0)
    asked = await crash(recorder)
    await recorder.settle()
    expect(await recorder.answer(TWO), "browser_unavailable")
    await recorder.advance(52.0)
    await recorder.finish("recover")
    await recorder.settle(asked.done)
    await recorder.advance(152.0)
    asked = await crash(recorder)
    await recorder.finish("recover")
    await recorder.settle(asked.done)
    expect(await recorder.answer(ONE), None)


async def watchdog(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(15.0)
    await recorder.advance(20.0)
    expect(await recorder.answer(ONE), None)
    recorder.driver.crash()
    await recorder.advance(30.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def fail_fast_while_down(recorder: Recorder) -> None:
    await started(recorder)
    asked = await crash(recorder)
    expect(await recorder.answer(TWO), "browser_unavailable")
    await recorder.finish("recover", launch_refused())
    await recorder.settle(asked.done)
    expect(await recorder.answer(TWO), "browser_unavailable")
    await recorder.advance(1800.0)
    expect(await recorder.answer(TWO), "browser_unavailable")


async def engine_error_with_a_live_browser(recorder: Recorder) -> None:
    await started(recorder)
    recorder.driver.title_failure = crashed()
    expect(await recorder.answer(ONE, "page.get_title"), BROWSER_CRASHED)
    expect(await recorder.answer(ONE), None)


async def concurrent_failures(recorder: Recorder) -> None:
    await started(recorder)
    await started_tab(recorder, TWO)
    driver = recorder.driver
    driver.title_failure = crashed()
    driver.title_kills_browser = True
    driver.title_barrier = asyncio.Event()
    driver.title_barrier_size = 2
    first = recorder.ask(ONE, "page.get_title")
    second = recorder.ask(TWO, "page.get_title")
    await recorder.settle(
        lambda: recorder.broker._browser_state is not BrowserState.RUNNING
    )
    await recorder.finish("recover")
    await recorder.settle(lambda: first.done() and second.done())


async def started_tab(recorder: Recorder, session: str) -> None:
    expect(await recorder.answer(session), None)


async def exploited_flaw_refuses_without_a_launch(recorder: Recorder) -> None:
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    await started(recorder)


async def pause_stops_the_running_browser(recorder: Recorder) -> None:
    await started(recorder)
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    expect(await recorder.answer(TWO), "security_update_pending")
    await recorder.finish("stop")
    expect(await recorder.answer(ONE), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    await recorder.advance(40.0)
    await started(recorder)


async def watchdog_stops_at_seven_days(recorder: Recorder) -> None:
    write_behind(recorder.data_dir, NEXT_AT)
    await started(recorder)
    recorder.wall.now = NEXT_AT + TOLERANCE - timedelta(seconds=1)
    await recorder.advance(15.0)
    recorder.wall.now = NEXT_AT + TOLERANCE
    await recorder.advance(30.0)
    await recorder.finish("stop")
    expect(await recorder.answer(ONE), "security_update_pending")


async def failed_browser_is_stopped_not_recovered(recorder: Recorder) -> None:
    await started(recorder)
    asked = await crash(recorder)
    await recorder.settle(asked.done)
    write_exploited(recorder.data_dir, NEXT_AT)
    await recorder.advance(10.0)
    await recorder.finish("stop")
    expect(await recorder.answer(ONE), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    await started(recorder)
    asked = await crash(recorder)
    await recorder.settle(asked.done)
    expect(await recorder.answer(TWO), "browser_unavailable")


async def immediate_restart_meets_the_hold(recorder: Recorder) -> None:
    await started(recorder)
    recorder.driver.title_failure = crashed()
    recorder.driver.title_kills_browser = True
    recorder.driver.title_gate = asyncio.Event()
    asked = recorder.ask(ONE, "page.get_title")
    await recorder.settle(lambda: recorder.broker._active_browser_requests == 1)
    write_exploited(recorder.data_dir, NEXT_AT)
    recorder.driver.title_gate.set()
    await recorder.finish("stop")
    await recorder.settle(asked.done)
    expect(await recorder.answer(ONE), "security_update_pending")


async def security_stop_that_fails(recorder: Recorder) -> None:
    await started(recorder)
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    await recorder.finish("stop", launch_refused())
    write_current(recorder.data_dir, NEXT_AT)
    await recorder.advance(3600.0)
    expect(await recorder.answer(ONE), "not_running")


async def concurrent_first_commands(recorder: Recorder) -> None:
    first = recorder.ask(ONE)
    await recorder.settle(lambda: "start" in recorder.driver.pending)
    second = recorder.ask(TWO)
    await recorder.settle()
    await recorder.finish("start")
    await recorder.settle(lambda: first.done() and second.done())
    expect(first.result(), None)
    expect(second.result(), None)


async def failed_first_launch(recorder: Recorder) -> None:
    asked = recorder.ask(ONE)
    await recorder.finish("start", launch_refused())
    await recorder.settle(asked.done)
    expect(asked.result(), "browser_unavailable")
    await recorder.advance(1.0)
    expect(await recorder.answer(ONE), "browser_unavailable")
    await recorder.advance(2.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def request_during_a_stop(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(IDLE)
    waiting = recorder.ask(ONE)
    await recorder.settle()
    await recorder.finish("stop")
    await recorder.finish("start")
    await recorder.settle(waiting.done)
    expect(waiting.result(), None)


async def idle_stop_and_return(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(IDLE - 60.0)
    expect(await recorder.answer(ONE, "tab.list"), None)
    await recorder.advance(IDLE)
    await recorder.advance(2 * IDLE - 60.0)
    await recorder.finish("stop")
    await recorder.advance(3 * IDLE)
    await started(recorder)


async def idle_stop_waits_for_the_request_and_the_person(recorder: Recorder) -> None:
    await started(recorder)
    recorder.driver.title_gate = asyncio.Event()
    held = recorder.ask(ONE, "page.get_title")
    await recorder.settle(lambda: recorder.broker._active_browser_requests == 1)
    await recorder.advance(IDLE)
    cast("dict[object, object]", recorder.broker._handoffs)[
        WorkspaceTabKey("core-browser-person", "tab-1")
    ] = SimpleNamespace(handoff=SimpleNamespace(view_fallback=None))
    await recorder.advance(IDLE + 3600.0)
    recorder.driver.title_gate.set()
    await recorder.settle(held.done)
    await recorder.advance(2 * IDLE + 7200.0)
    recorder.broker._handoffs.clear()
    await recorder.advance(3 * IDLE + 10800.0)
    await recorder.finish("stop")


async def idle_reached_during_a_slow_probe(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(100.0)
    expect(await recorder.answer(ONE, "tab.list"), None)
    recorder.driver.health_hold = asyncio.Event()
    await recorder.advance(IDLE)
    await recorder.advance(IDLE + 150.0)
    recorder.driver.health_hold.set()
    await recorder.finish("stop")


async def pause_seen_while_starting(recorder: Recorder) -> None:
    asked = recorder.ask(ONE)
    await recorder.settle(lambda: "start" in recorder.driver.pending)
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(TWO), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    await recorder.finish("start")
    await recorder.settle(asked.done)
    expect(asked.result(), None)
    asked = await crash(recorder)
    await recorder.settle(asked.done)
    await recorder.advance(3600.0)
    expect(await recorder.answer(ONE), "not_running")
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    await recorder.finish("stop")
    write_current(recorder.data_dir, NEXT_AT)
    await started(recorder)
    asked = await crash(recorder)
    await recorder.finish("recover")
    await recorder.settle(asked.done)


async def pause_seen_while_recovering(recorder: Recorder) -> None:
    await started(recorder)
    asked = await crash(recorder)
    await recorder.settle(lambda: "recover" in recorder.driver.pending)
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(TWO), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(TWO), "not_running")
    await recorder.finish("recover", launch_refused())
    await recorder.settle(asked.done)
    await recorder.advance(3600.0)
    expect(await recorder.answer(TWO), "not_running")


async def pause_seen_during_an_idle_stop(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(IDLE)
    await recorder.settle(lambda: "stop" in recorder.driver.pending)
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    write_current(recorder.data_dir, NEXT_AT)
    await recorder.finish("stop", launch_refused())
    await recorder.advance(IDLE + 3600.0)
    expect(await recorder.answer(ONE), "not_running")


async def unconfirmed_idle_stop(recorder: Recorder) -> None:
    await started(recorder)
    await recorder.advance(IDLE)
    await recorder.finish("stop", launch_refused())
    expect(await recorder.answer(ONE), "browser_unavailable")
    await recorder.advance(IDLE + 2.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def launch_failures_reach_the_limit(recorder: Recorder) -> None:
    asked = recorder.ask(ONE)
    await recorder.finish("start", read_only())
    await recorder.settle(asked.done)
    expect(asked.result(), "browser_unavailable")
    await recorder.advance(2.0)
    await recorder.finish("recover", read_only())
    expect(await recorder.answer(ONE), "browser_unavailable")
    await recorder.advance(6.0)
    await recorder.finish("recover", read_only())
    expect(await recorder.answer(ONE), "browser_cannot_start")
    await recorder.advance(14.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def launch_count_survives_a_stop(recorder: Recorder) -> None:
    asked = recorder.ask(ONE)
    await recorder.finish("start", read_only())
    await recorder.settle(asked.done)
    await recorder.advance(2.0)
    await recorder.finish("recover", read_only())
    write_exploited(recorder.data_dir, NEXT_AT)
    expect(await recorder.answer(ONE), "security_update_pending")
    await recorder.finish("stop")
    write_current(recorder.data_dir, NEXT_AT)
    asked = recorder.ask(ONE)
    await recorder.finish("start", read_only())
    await recorder.settle(asked.done)
    expect(asked.result(), "browser_cannot_start")


async def machine_setup_refusal(recorder: Recorder) -> None:
    asked = recorder.ask(ONE)
    await recorder.finish("start", machine_refused())
    await recorder.settle(asked.done)
    expect(asked.result(), IDENTITY_INCOMPATIBLE)
    await recorder.advance(2.0)
    await recorder.finish("recover")
    expect(await recorder.answer(ONE), None)


async def first_command_starts_the_browser(recorder: Recorder) -> None:
    await started(recorder)


SCENARIOS: tuple[tuple[Script, Mapping[str, float | int], bool], ...] = (
    (backoff_to_the_cap, QUIET, False),
    (stability_window, QUIET, False),
    (watchdog, BACKOFF, False),
    (fail_fast_while_down, FIRST_RESTART_ONLY, False),
    (engine_error_with_a_live_browser, QUIET, False),
    (concurrent_failures, QUIET, False),
    (exploited_flaw_refuses_without_a_launch, QUIET, True),
    (pause_stops_the_running_browser, QUIET, True),
    (watchdog_stops_at_seven_days, BACKOFF, True),
    (failed_browser_is_stopped_not_recovered, DELAYED, True),
    (immediate_restart_meets_the_hold, QUIET, True),
    (security_stop_that_fails, QUIET, True),
    (concurrent_first_commands, QUIET, False),
    (failed_first_launch, QUIET, False),
    (request_during_a_stop, QUIET, False),
    (idle_stop_and_return, QUIET, False),
    (idle_stop_waits_for_the_request_and_the_person, QUIET, False),
    (idle_reached_during_a_slow_probe, SLOW_PROBE, False),
    (pause_seen_while_starting, QUIET, True),
    (pause_seen_while_recovering, QUIET, True),
    (pause_seen_during_an_idle_stop, QUIET, True),
    (unconfirmed_idle_stop, QUIET, False),
    (launch_failures_reach_the_limit, THREE_LAUNCHES, False),
    (launch_count_survives_a_stop, THREE_LAUNCHES, True),
    (machine_setup_refusal, QUIET, False),
    (first_command_starts_the_browser, QUIET, False),
)


def hold(data_dir: Path) -> SecurityHold:
    write_current(data_dir, NEXT_AT)
    return SecurityHold(watch_state_path(data_dir), RUNNING, ReleaseLine.RAPID)


def scenario(
    script: Script, overrides: Mapping[str, float | int], held: bool
) -> dict[str, object]:
    return {
        "name": script.__name__,
        "policy": dict(overrides),
        "calls": recorded(script, policy(overrides), hold if held else None),
    }


class _ScriptedHealth(FakeDriver):
    def __init__(self, outcomes: tuple[str, ...]) -> None:
        super().__init__("https://example.test/")
        self.outcomes = list(outcomes)

    async def check_health(self) -> None:
        outcome = self.outcomes.pop(0)
        if outcome == "unresponsive":
            await asyncio.Event().wait()
        if outcome == "dead":
            raise ProtocolError(BROWSER_CRASHED, "the browser failed its probe")


async def _waited(clock: _ManualClock, work: asyncio.Future[Any]) -> list[int]:
    waits: list[int] = []
    for _ in range(1000):
        for _ in range(20):
            await asyncio.sleep(0)
        if work.done():
            return waits
        deadline = min(item[0] for item in clock._waiters)
        waits.append(round((deadline - clock.now) * MICROS))
        await clock.advance_to(deadline)
    raise AssertionError("the wait never ended")


def probe(
    overrides: Mapping[str, float | int], outcomes: tuple[str, ...]
) -> dict[str, object]:
    async def run(root: Path) -> dict[str, object]:
        clock = _ManualClock()
        driver = _ScriptedHealth(outcomes)
        broker = Broker(
            root / "broker.sock",
            driver=driver,
            supervision=policy(overrides),
            clock=clock,
        )
        probing = asyncio.ensure_future(broker._probe_browser())
        waits = await _waited(clock, probing)
        return {
            "outcomes": outcomes[: len(outcomes) - len(driver.outcomes)],
            "healthy": probing.result(),
            "waits_us": waits,
        }

    with tempfile.TemporaryDirectory() as directory:
        return asyncio.run(run(Path(directory)))


def drain_us(overrides: Mapping[str, float | int]) -> int:
    async def run(root: Path) -> int:
        clock = _ManualClock()
        broker = Broker(
            root / "broker.sock",
            driver=FakeDriver("https://example.test/"),
            supervision=policy(overrides),
            clock=clock,
        )
        broker._browser_requests_idle.clear()
        draining = asyncio.ensure_future(broker._drain_browser_requests())
        (waited,) = await _waited(clock, draining)
        return waited

    with tempfile.TemporaryDirectory() as directory:
        return asyncio.run(run(Path(directory)))


def waits(overrides: Mapping[str, float | int]) -> dict[str, object]:
    return {
        "policy": dict(overrides),
        "drain_us": drain_us(overrides),
        "probes": [probe(overrides, outcomes) for outcomes in PROBE_OUTCOMES],
    }


def vectors() -> dict[str, object]:
    return {
        "idle_stop_us": BROWSER_IDLE_STOP_SECONDS * MICROS,
        "scenarios": [scenario(*entry) for entry in SCENARIOS],
        "waits": [waits(overrides) for overrides in PROBE_POLICIES],
    }


class CoreBrowserVectorTests(unittest.TestCase):
    def test_the_recorded_lifecycles_are_what_python_decides(self) -> None:
        assert_recorded(self, "browser.json", MODULE, vectors())


if __name__ == "__main__":
    unittest.main()
