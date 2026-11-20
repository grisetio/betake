from __future__ import annotations

import asyncio
import struct
import tempfile
from collections.abc import AsyncIterator, Awaitable, Callable, Mapping
from contextlib import asynccontextmanager
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, cast

from betake.broker import Broker, BrowserState
from betake.journal import BrowserPhase
from betake.launch_failures import classify_launch_failure
from betake.machine_setup import MachineSetupError
from betake.protocol import ProtocolError, decode_payload, encode_frame
from betake.protocol.errors import BROWSER_CRASHED
from betake.registry import Command, Gate
from betake.security_hold import SecurityHold
from betake.supervision import SupervisionPolicy
from tests.test_browser_supervision import _FailingDriver, _ManualClock

MICROS = 1_000_000
QUIET_PASSES = 40
PATIENCE_PASSES = 20_000
WALL_START = datetime(2026, 10, 30, 2, 0, 0, tzinfo=UTC)
_LENGTH_PREFIX = struct.Struct(">I")
_TRANSITIONS = {
    BrowserState.STARTING: "start",
    BrowserState.RECOVERING: "recover",
    BrowserState.STOPPED: "stop",
}

type Record = dict[str, Any]


def micros(seconds: float) -> int:
    whole = round(seconds * MICROS)
    if abs(whole - seconds * MICROS) > 1e-3:
        raise AssertionError(f"{seconds} is not a whole number of microseconds")
    return whole


class WallClock:
    def __init__(self) -> None:
        self.now = WALL_START

    def __call__(self) -> datetime:
        return self.now


class ScriptedDriver(_FailingDriver):
    def __init__(self, log: Callable[[object], None]) -> None:
        super().__init__()
        self._log = log
        self.title_gate: asyncio.Event | None = None
        self.health_hold: asyncio.Event | None = None
        self.pending: dict[str, asyncio.Future[None]] = {}
        self.unattended = False
        self.stop_shown: Callable[[], object] = lambda: "stop"

    async def _outcome(self, kind: str) -> None:
        if self.unattended:
            return
        outcome: asyncio.Future[None] = asyncio.get_running_loop().create_future()
        self.pending[kind] = outcome
        try:
            await outcome
        finally:
            del self.pending[kind]

    def finish(self, kind: str, error: BaseException | None = None) -> None:
        outcome = self.pending[kind]
        if error is None:
            outcome.set_result(None)
        else:
            outcome.set_exception(error)

    async def get_title(self, tab_id: str) -> str:
        if self.title_gate is not None:
            await self.title_gate.wait()
        return await super().get_title(tab_id)

    async def check_health(self) -> None:
        if self.health_hold is not None:
            await self.health_hold.wait()
        await super().check_health()

    async def start(self) -> None:
        self._log("launch")
        await self._outcome("start")
        await super().start()

    async def recover(self) -> None:
        self._log("recover")
        await self._outcome("recover")
        await super().recover()

    async def stop(self) -> None:
        self._log(self.stop_shown())
        await self._outcome("stop")
        await super().stop()


class Recorder:
    def __init__(
        self,
        root: Path,
        policy: SupervisionPolicy,
        *,
        hold: SecurityHold | None = None,
    ) -> None:
        self.records: list[Record] = []
        self.clock = _ManualClock()
        self.wall = WallClock()
        self.driver = ScriptedDriver(self._engine_effect)
        self._origin: Record | None = None
        self.socket_path = root / "broker.sock"
        self.data_dir = root / "data"
        self.broker = Broker(
            self.socket_path,
            driver=self.driver,
            supervision=policy,
            clock=self.clock,
            wall_clock=self.wall,
            security_hold=hold,
        )
        self._gates: dict[asyncio.Task[Any], Record] = {}
        self._start_gate: Record | None = None
        self._announced = False
        self._marking = False
        self._watchdog_fired = False
        self._watchdog_probe = False
        self._restarting: Record | None = None
        self._releasing = False
        self._stop_from_running = False
        self._requests = 0
        self._install()

    def now_us(self) -> int:
        return micros(self.clock.time())

    def hold(self) -> dict[str, str] | None:
        hold = self.broker._security_hold
        if hold is None:
            return None
        standing = hold.standing(self.wall())
        if standing.pause is None:
            return None
        return {"newest": str(standing.newest), "reason": standing.pause.value}

    def snapshot(self) -> dict[str, object]:
        broker = self.broker
        state = broker._browser_state
        failure = broker._launch_failure
        launches = 0 if failure is None else failure.consecutive_failures
        shown: dict[str, object] = {
            "state": state.value,
            "generation": broker._browser_generation,
            "in_use": broker._active_browser_requests,
            "failed_launches": launches,
        }
        if state is BrowserState.RUNNING:
            if launches or broker._running_since is None:
                raise AssertionError("a running browser carries a launch failure")
            shown["running"] = {
                "since_us": micros(broker._running_since),
                "streak": broker._failure_streak,
                "last_activity_us": micros(broker._last_session_activity),
            }
        if state in {
            BrowserState.STARTING,
            BrowserState.RUNNING,
            BrowserState.RECOVERING,
        }:
            shown["desired"] = broker._desired_running
        if state in {BrowserState.FAILED, BrowserState.RECOVERING}:
            shown["launch_cause"] = None if failure is None else failure.cause.value
        if state is BrowserState.RECOVERING:
            shown["streak"] = broker._failure_streak
        if state is BrowserState.FAILED:
            shown["restart"] = (
                {
                    "streak": broker._failure_streak,
                    "at_us": micros(broker._next_restart_at),
                }
                if broker._desired_running
                else None
            )
        return shown

    def begin(self, call: str, **fields: object) -> Record:
        self._seal()
        record: Record = {"call": call, **fields, "effects": []}
        self.records.append(record)
        return record

    def _seal(self) -> None:
        if self.records and "after" not in self.records[-1]:
            self.records[-1]["after"] = self.snapshot()

    def effect(self, effect: object) -> None:
        self.records[-1]["effects"].append(effect)

    def _engine_effect(self, effect: object) -> None:
        origin = self.records[-1] if self._origin is None else self._origin
        origin["effects"].append(effect)

    def _install(self) -> None:
        broker = cast("Any", self.broker)
        originals = {
            name: getattr(broker, name)
            for name in (
                "_browser_request_turn",
                "_start_browser_on_demand",
                "_start_browser",
                "_transition_browser",
                "_announce_restart",
                "_record_browser_transition",
                "_end_handoffs",
                "_mark_browser_unhealthy",
                "_await_immediate_restart",
                "_attempt_restart",
                "_sleep_or_wake",
                "_stop_idle_browser",
                "_probe_running_browser",
                "_browser_is_healthy",
                "_note_session_activity",
                "_stop_browser_for_close",
                "_reap_sessions",
            )
        }

        @asynccontextmanager
        async def turn(
            command: Command, workspace_id: str | None = None
        ) -> AsyncIterator[None]:
            if Gate.BROWSER_RUNNING not in command.gates:
                async with originals["_browser_request_turn"](command, workspace_id):
                    yield
                return
            task = cast("asyncio.Task[Any]", asyncio.current_task())
            self._gates[task] = self._gate()
            admitted = False
            try:
                async with originals["_browser_request_turn"](command, workspace_id):
                    admitted = True
                    generation = self.broker._browser_generation
                    self._gates.pop(task)["verdict"] = {"admit": generation}
                    try:
                        yield
                    finally:
                        self.begin("release", admitted=generation, now_us=self.now_us())
                        self._releasing = True
            except ProtocolError as error:
                if admitted:
                    raise
                self._gates.pop(task)["verdict"] = {
                    "refuse": {"code": error.code, "detail": error.detail}
                }
                raise

        async def start_on_demand() -> None:
            task = cast("asyncio.Task[Any]", asyncio.current_task())
            pending = self.broker._on_demand_start
            waits = (
                pending is not None and not pending.done()
            ) or self.broker._browser_state is BrowserState.STOPPED
            if waits:
                self._gates[task]["verdict"] = "wait"
                if pending is None or pending.done():
                    self._start_gate = self._gates[task]
            await originals["_start_browser_on_demand"]()
            if waits:
                self._gates[task] = self._gate()

        async def start_browser(event_context: object) -> None:
            if self._start_gate is not self.records[-1]:
                if self.hold() is not None:
                    raise AssertionError("the scenario races the hold against a start")
                self._gate()["verdict"] = "wait"
            self._start_gate = None
            await originals["_start_browser"](event_context)

        async def transition(**arguments: Any) -> None:
            kind = _TRANSITIONS[arguments["transition_state"]]
            body = cast("Callable[[], Awaitable[None]]", arguments["body"])
            self._stop_from_running = self.broker._browser_state is BrowserState.RUNNING
            self._origin = self.records[-1]

            async def recorded() -> None:
                self._announced = False
                try:
                    await body()
                except Exception as error:
                    self._finished(kind, error)
                    raise
                self._finished(kind, None)

            await originals["_transition_browser"](**{**arguments, "body": recorded})

        async def announce_restart() -> None:
            self._announced = self._announced or self.broker._restart_pending
            await originals["_announce_restart"]()

        def record_transition(
            phase: BrowserPhase, base: object, **details: Any
        ) -> None:
            if self._marking:
                if not self.broker._driver_possibly_open:
                    raise AssertionError("a failed browser's engine is known closed")
                self.effect("abandon")
            previous = details.get("previous_state")
            self.effect(
                {
                    "record": {
                        "phase": phase.value,
                        "generation": details["generation"],
                        "previous_state": None if previous is None else previous.value,
                        "error_code": details.get("error_code"),
                    }
                }
            )
            originals["_record_browser_transition"](phase, base, **details)

        def end_handoffs(*arguments: Any) -> None:
            if self._marking:
                self.effect("end_handoffs")
            originals["_end_handoffs"](*arguments)

        def mark_unhealthy(
            event_context: object, cause_code: str, expected_generation: int
        ) -> bool:
            record = self.begin(
                "unhealthy",
                generation=expected_generation,
                error=cause_code,
                now_us=self.now_us(),
            )
            self._marking = True
            try:
                marked = cast(
                    "bool",
                    originals["_mark_browser_unhealthy"](
                        event_context, cause_code, expected_generation
                    ),
                )
            finally:
                self._marking = False
            record["marked"] = marked
            return marked

        async def await_immediate_restart(
            event_context: object, operation: str
        ) -> None:
            record = self.begin(
                "restart_if_due", now_us=self.now_us(), hold=self.hold()
            )
            if self.broker._browser_state is BrowserState.RECOVERING:
                record["verdict"] = "in_flight"
            else:
                record["verdict"] = "not_due"
                self._restarting = record
            try:
                await originals["_await_immediate_restart"](event_context, operation)
            finally:
                if self._restarting is record:
                    self._restarting = None

        async def attempt_restart(*arguments: Any) -> None:
            if self._restarting is not None:
                self._restarting["verdict"] = "begun"
                self._restarting = None
            await originals["_attempt_restart"](*arguments)

        async def sleep_or_wake(
            until: float | None, event: asyncio.Event | None = None
        ) -> bool:
            if event is not None:
                return cast("bool", await originals["_sleep_or_wake"](until, event))
            self._watchdog_fired = False
            state = self.broker._browser_state
            watch = (
                "change"
                if until is None
                else "restart"
                if state is BrowserState.FAILED
                else "watchdog"
            )
            self.begin(
                "supervise",
                now_us=self.now_us(),
                handoff_open=bool(self.broker._handoffs),
                plan={
                    "watch": watch,
                    "until_us": None if until is None else micros(until),
                },
            )
            timed_out = cast("bool", await originals["_sleep_or_wake"](until))
            self.begin(
                "woke",
                timed_out=timed_out,
                now_us=self.now_us(),
                hold=self.hold(),
                handoff_open=bool(self.broker._handoffs),
            )
            self._watchdog_fired = timed_out and watch == "watchdog"
            return timed_out

        async def stop_idle_browser() -> None:
            if not self._watchdog_fired:
                self.begin(
                    "supervise",
                    now_us=self.now_us(),
                    handoff_open=bool(self.broker._handoffs),
                    plan="act",
                )
            self._watchdog_fired = False
            await originals["_stop_idle_browser"]()

        async def probe_running_browser() -> None:
            self._watchdog_fired = False
            self._watchdog_probe = True
            try:
                await originals["_probe_running_browser"]()
            finally:
                self._watchdog_probe = False

        async def browser_is_healthy() -> bool:
            if self._watchdog_probe:
                self._watchdog_probe = False
                self.effect({"probe": {"generation": self.broker._browser_generation}})
            return cast("bool", await originals["_browser_is_healthy"]())

        def note_session_activity() -> None:
            if self._releasing:
                self._releasing = False
            else:
                self.begin("activity", now_us=self.now_us())
            originals["_note_session_activity"]()

        async def stop_browser_for_close() -> Exception | None:
            self.begin("shut_down")
            return cast(
                "Exception | None", await originals["_stop_browser_for_close"]()
            )

        async def reap_sessions() -> None:
            return None

        self.driver.stop_shown = lambda: {"stop": {"engine": self._stop_from_running}}
        broker._browser_request_turn = turn
        broker._start_browser_on_demand = start_on_demand
        broker._start_browser = start_browser
        broker._transition_browser = transition
        broker._announce_restart = announce_restart
        broker._record_browser_transition = record_transition
        broker._end_handoffs = end_handoffs
        broker._mark_browser_unhealthy = mark_unhealthy
        broker._await_immediate_restart = await_immediate_restart
        broker._attempt_restart = attempt_restart
        broker._sleep_or_wake = sleep_or_wake
        broker._stop_idle_browser = stop_idle_browser
        broker._probe_running_browser = probe_running_browser
        broker._browser_is_healthy = browser_is_healthy
        broker._note_session_activity = note_session_activity
        broker._stop_browser_for_close = stop_browser_for_close
        broker._reap_sessions = reap_sessions

    def _gate(self) -> Record:
        return self.begin("gate", now_us=self.now_us(), hold=self.hold())

    def _finished(self, kind: str, error: Exception | None) -> None:
        if kind == "stop":
            self.begin(
                "stopped",
                now_us=self.now_us(),
                result=None if error is None else _code(error),
            )
            return
        result: dict[str, object] | None = None
        if error is not None:
            machine = isinstance(error, ProtocolError) and isinstance(
                error.__cause__, MachineSetupError
            )
            result = {
                "code": _code(error),
                "cause": classify_launch_failure(error).value,
                "machine": (
                    {
                        "code": cast("ProtocolError", error).code,
                        "detail": cast("ProtocolError", error).detail,
                    }
                    if machine
                    else None
                ),
            }
        record = self.begin("launched", now_us=self.now_us(), result=result)
        if self._announced and error is None:
            record["effects"].append("announce_restart")

    async def settle(self, until: Callable[[], bool] | None = None) -> None:
        if until is not None:
            for _ in range(PATIENCE_PASSES):
                if until():
                    break
                await asyncio.sleep(0)
            else:
                raise AssertionError("the awaited condition was not reached")
        quiet = 0
        seen = self._progress()
        while quiet < QUIET_PASSES:
            await asyncio.sleep(0)
            progress = self._progress()
            quiet = quiet + 1 if progress == seen else 0
            seen = progress
        self._seal()

    def _progress(self) -> tuple[int, int, int]:
        effects = len(self.records[-1]["effects"]) if self.records else 0
        return len(self.records), effects, len(self.driver.pending)

    async def advance(self, seconds: float) -> None:
        await self.clock.advance_to(seconds)
        await self.settle()

    def ask(
        self,
        session: str,
        operation: str = "page.get_url",
        arguments: Mapping[str, object] | None = None,
    ) -> asyncio.Task[dict[str, object]]:
        self._requests += 1
        return asyncio.ensure_future(
            self._request(
                session, f"request-{self._requests}", operation, dict(arguments or {})
            )
        )

    async def answer(
        self,
        session: str,
        operation: str = "page.get_url",
        arguments: Mapping[str, object] | None = None,
    ) -> dict[str, object]:
        asked = self.ask(session, operation, arguments)
        await self.settle(asked.done)
        return asked.result()

    async def finish(self, kind: str, error: BaseException | None = None) -> None:
        await self.settle(lambda: kind in self.driver.pending)
        self.driver.finish(kind, error)
        await self.settle(lambda: kind not in self.driver.pending)

    async def _request(
        self,
        session: str,
        request_id: str,
        operation: str,
        arguments: dict[str, object],
    ) -> dict[str, object]:
        reader, writer = await asyncio.open_unix_connection(str(self.socket_path))
        try:
            writer.write(
                encode_frame(
                    {
                        "type": "hello",
                        "protocol": {"major": 1, "minors": [0]},
                        "role": "command",
                        "session": session,
                    }
                )
            )
            welcome = await _read(reader)
            if welcome.get("type") != "welcome":
                raise AssertionError(f"the broker refused the connection: {welcome!r}")
            writer.write(
                encode_frame(
                    {
                        "type": "request",
                        "request_id": request_id,
                        "operation": operation,
                        "arguments": arguments,
                    }
                )
            )
            accepted = await _read(reader)
            if accepted.get("type") != "accepted":
                raise AssertionError(f"the broker refused the request: {accepted!r}")
            return await _read(reader)
        finally:
            writer.close()
            await writer.wait_closed()

    async def close(self) -> None:
        self.driver.unattended = True
        for outcome in tuple(self.driver.pending.values()):
            if not outcome.done():
                outcome.set_result(None)
        await self.broker.close()
        self._seal()


def _code(error: Exception) -> str:
    return error.code if isinstance(error, ProtocolError) else BROWSER_CRASHED


async def _read(reader: asyncio.StreamReader) -> dict[str, object]:
    (length,) = _LENGTH_PREFIX.unpack(await reader.readexactly(_LENGTH_PREFIX.size))
    return decode_payload(await reader.readexactly(length))


type Script = Callable[[Recorder], Awaitable[None]]


def recorded(
    script: Script,
    policy: SupervisionPolicy,
    hold: Callable[[Path], SecurityHold] | None = None,
) -> list[Record]:
    async def run(root: Path) -> list[Record]:
        recorder = Recorder(
            root, policy, hold=None if hold is None else hold(root / "data")
        )
        await recorder.broker.start()
        try:
            await recorder.settle()
            await script(recorder)
            await recorder.settle()
        finally:
            await recorder.close()
        return recorder.records

    with tempfile.TemporaryDirectory() as directory:
        return asyncio.run(run(Path(directory)))
