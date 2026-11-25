from __future__ import annotations

import asyncio
import itertools
import tempfile
import threading
import time
from collections.abc import Callable, Coroutine, Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from datetime import UTC, datetime
from pathlib import Path
from types import CoroutineType
from typing import cast
from unittest.mock import patch

from betake import handoff as handoff_module
from betake.broker import Broker, _handoff_site
from betake.controllable_clock import ControllableClock
from betake.driver import PAGE_ORIGIN, ForwardedInput
from betake.handoff import Handoff, ViewEntry
from betake.journal import HandoffPhase, SQLiteJournal
from betake.protocol.clock import AdvanceClock, ClockReading, ReadClock
from betake.protocol.errors import BROWSER_UNAVAILABLE, ProtocolError
from betake.registry import (
    HANDOFF_DEFAULT_TIMEOUT_MS,
    HANDOFF_OPERATION,
    TAKE_BACK_OPERATION,
    CommonOption,
    command_for_operation,
)
from betake.session import session_identity
from betake.tab_state import WorkspaceTabKey
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
)
from tests.handoff_viewer_support import ScriptedViewer, StreamedFrame, wait_until

SIGN_IN_URL = "https://accounts.example.com/login"
STARTED_AT = datetime(2026, 11, 14, 12, 0, tzinfo=UTC)
LINK = "<link>"
AGENT = "agent"
HANDOFF_GATE_CODES = frozenset({"tab_handed_over", "browser_state_changed"})


class GatedDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__(url=SIGN_IN_URL)
        self.title = "Sign in"
        self.held_forwards = False
        self.release: asyncio.Event | None = None

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        self.forwarded_inputs.append((tab_id, event))
        if self.held_forwards:
            self.release = asyncio.Event()
            await self.release.wait()


class WatchedViewer:
    def __init__(self, viewer: ScriptedViewer) -> None:
        self.viewer = viewer
        self.messages: list[dict[str, object]] = []
        self.frames = 0
        self.closed = threading.Event()
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self) -> None:
        try:
            while True:
                received = self.viewer.receive()
                if received is None:
                    return
                if isinstance(received, StreamedFrame):
                    self.frames += 1
                else:
                    self.messages.append(received)
        except (ConnectionError, OSError):
            return
        finally:
            self.closed.set()

    def farewell(self) -> dict[str, object]:
        if not self.closed.wait(10):
            raise AssertionError("the viewer was not closed in time")
        self.viewer.close()
        said = [
            message
            for message in self.messages
            if message["type"] in ("ended", "replaced")
        ]
        return {"messages": said, "close": self.viewer.close_code}


class Stage:
    request_ids = itertools.count()

    def __init__(
        self, *, tailnet_not_set_up: bool = False, wall: datetime = STARTED_AT
    ) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.driver = GatedDriver()
        self.clock = ControllableClock(wall)
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            clock_control=self.clock,
            serve_view_on_loopback=not tailnet_not_set_up,
        )
        self.running = self._stack.enter_context(RunningBroker(self.broker))
        self.steps: list[dict[str, object]] = []
        self.effects: list[str] = []
        self.viewers: dict[str, WatchedViewer] = {}
        self.links: dict[str, str] = {}
        self.deadlines: dict[str, int] = {}
        self.entry: ViewEntry | None = None
        self.entry_instead: ViewEntry | None = None
        self.admit_fails = False
        self.target: str | None = None
        self.returning = False
        self.return_gate: asyncio.Event | None = None
        self.farewell_gate: asyncio.Event | None = None
        self.sessions = {AGENT: session_identity(AGENT).workspace_id}
        self.tabs: dict[str, list[str]] = {
            AGENT: [open_initial_tab(self.broker.socket_path, session=AGENT)]
        }
        self._watch()

    def close(self) -> None:
        for watched in self.viewers.values():
            watched.viewer.close()
        for gate in (self.return_gate, self.farewell_gate):
            if gate is not None:
                self.call_on_loop(gate.set)
        self._stack.close()

    def _watch(self) -> None:
        broker = self.broker
        server = broker._handoff_server
        record, admit, revoke = broker._record_handoff, server.admit, server.revoke
        forget, entry = broker._return_handed_over_tab, server.entry
        timer, activity = broker._return_after_handoff, broker._note_session_activity
        target = broker._handoff_target
        socket = handoff_module._ViewerSocket
        send = socket.send_text

        def recorded(phase: HandoffPhase, base: object, workspace_id: str) -> None:
            self.effects.append(f"journal:{phase.value}")
            self.returning = False
            record(phase, cast("None", base), workspace_id)

        async def admitted(handoff: Handoff) -> str | None:
            self.effects.append("open_view")
            if self.admit_fails:
                raise ProtocolError(BROWSER_UNAVAILABLE, "the view could not open")
            return await admit(handoff)

        async def revoked(handoff: Handoff) -> None:
            self.effects.append("revoke_view")
            try:
                if self.return_gate is not None:
                    await self.return_gate.wait()
                await revoke(handoff)
            finally:
                self.returning = True

        def forgotten(key: WorkspaceTabKey) -> None:
            self.effects.append("forget_observations")
            forget(key)

        def entered(handoff: Handoff) -> ViewEntry:
            self.entry = self.entry_instead or entry(handoff)
            return self.entry

        def timed(
            key: WorkspaceTabKey, handoff: Handoff, seconds: float
        ) -> CoroutineType[object, object, None]:
            self.effects.append(f"arm_timer:{round(seconds * 1_000_000)}")
            return timer(key, handoff, seconds)

        def active() -> None:
            if self.returning:
                self.effects.append("session_active")
            activity()

        def targeted(workspace_id: str, requested: object | None) -> WorkspaceTabKey:
            key = target(workspace_id, requested)
            self.target = key.tab_id
            return key

        async def sent(
            viewer: handoff_module._ViewerSocket, message: dict[str, object]
        ) -> None:
            if message["type"] == "ended" and (gate := self.farewell_gate) is not None:
                await gate.wait()
            await send(viewer, message)

        self._stack.enter_context(patch.object(socket, "send_text", sent))
        broker._record_handoff = recorded  # type: ignore[method-assign]
        server.admit = admitted  # type: ignore[method-assign]
        server.revoke = revoked  # type: ignore[method-assign]
        broker._return_handed_over_tab = forgotten  # type: ignore[method-assign]
        server.entry = entered  # type: ignore[method-assign]
        broker._return_after_handoff = timed  # type: ignore[method-assign]
        broker._note_session_activity = active  # type: ignore[method-assign]
        broker._handoff_target = targeted  # type: ignore[method-assign]

    def on_loop[Result](
        self, work: Callable[[], Coroutine[object, object, Result]]
    ) -> Result:
        return asyncio.run_coroutine_threadsafe(work(), self.running.loop).result(15)

    def call_on_loop(self, work: Callable[[], object]) -> None:
        async def called() -> None:
            work()

        self.on_loop(called)

    def reading(self) -> ClockReading:
        return self.on_loop(lambda: self.clock.answer(ReadClock()))

    def key(self, tab: str, session: str = AGENT) -> WorkspaceTabKey:
        return WorkspaceTabKey(self.sessions[session], tab)

    def current(self, session: str = AGENT) -> str | None:
        return self.broker._tabs.current_tab_id(self.sessions[session])

    def handed_over(self, tab: str) -> Handoff:
        return self.broker._handoffs[self.key(tab)].handoff

    def custody(self, session: str, tab: str) -> dict[str, object]:
        broker = self.broker
        key = self.key(tab, session)
        handed_over = broker._handoffs.get(key)
        ended = broker._ended_handoffs.get(key)
        state: dict[str, object] = {
            "ended": None if ended is None else ended.outcome.value
        }
        if handed_over is None:
            state["with"] = "agent"
            state["seen"] = key not in broker._handed_back_tabs
        else:
            handoff = handed_over.handoff
            state["with"] = "person"
            state["ending"] = (
                handoff.ending.result().value if handoff.ending.done() else None
            )
            state["viewing"] = broker._handoff_server.viewing(handoff)
            state["armed"] = self.deadlines[tab] in self.reading().waits_us
        return state

    def record(self, step: dict[str, object]) -> dict[str, object]:
        step["effects"], self.effects = self.effects, []
        step["tabs"] = {
            f"{session}/{tab}": self.custody(session, tab)
            for session, tabs in self.tabs.items()
            for tab in tabs
        }
        self.steps.append(step)
        return step

    def request(
        self, operation: str, arguments: Mapping[str, object], session: str
    ) -> dict[str, object]:
        with open_command_request(
            self.broker.socket_path,
            session=session,
            request_id=f"{operation}-{next(self.request_ids)}",
            operation=operation,
            arguments=arguments,
            timeout=15,
        ) as connection:
            first = receive_message(connection)
            if first["type"] != "accepted":
                return first
            return receive_message(connection)

    def outcome(self, terminal: Mapping[str, object]) -> dict[str, object]:
        outcome: dict[str, object] = {}
        if terminal.get("status") == "succeeded":
            result = dict(cast("dict[str, object]", terminal["result"]))
            if "link" in result:
                result["link"] = LINK
            outcome["result"] = result
        else:
            outcome["error"] = terminal["error"]
        outcome["warnings"] = [
            warning
            for warning in cast("list[dict[str, object]]", terminal.get("warnings", []))
            if warning["code"] == "handoff_view_fell_back"
        ]
        return outcome

    def settle(self) -> None:
        self.reading()

    def hand_over(
        self,
        *,
        tab: str | None = None,
        reason: str = "Sign in with your password",
        timeout_ms: int | None = None,
    ) -> dict[str, object]:
        current = self.current()
        target = current if tab is None else tab
        assert target is not None
        arguments: dict[str, object] = {"reason": reason}
        if tab is not None:
            arguments["tab_id"] = tab
        if timeout_ms is not None:
            arguments["timeout_ms"] = timeout_ms
        timeout_us = 1_000 * (
            HANDOFF_DEFAULT_TIMEOUT_MS if timeout_ms is None else timeout_ms
        )
        before = self.reading()
        already = self.key(target) in self.broker._handoffs
        self.entry = None
        terminal = self.request(HANDOFF_OPERATION, arguments, AGENT)
        self.settle()
        if not already and self.key(target) in self.broker._handoffs:
            self.deadlines[target] = before.monotonic_us + timeout_us
            link = cast("dict[str, object]", terminal["result"]).get("link")
            if isinstance(link, str):
                self.links[target] = link
        entry = self.entry
        return self.record(
            {
                "do": "hand_over",
                "tab": target,
                "current": target == current,
                "reason": reason,
                "timeout_us": timeout_us,
                "site": _handoff_site(str(self.driver.url)),
                "mono_us": before.monotonic_us,
                "wall_us": before.wall_us,
                "view_refusal": self.broker._handoff_server.refusal(),
                "pointer_held": self.driver.held_pointer(target) is not None,
                "view_opens": not self.admit_fails,
                "entry": None
                if entry is None
                else {
                    "link": None if entry.link is None else LINK,
                    "unavailable": entry.unavailable,
                    "warning": entry.warning,
                },
                **self.outcome(terminal),
            }
        )

    def command(
        self,
        operation: str,
        arguments: Mapping[str, object] | None = None,
        *,
        session: str = AGENT,
    ) -> dict[str, object]:
        arguments = dict(arguments or {})
        command = command_for_operation(operation)
        assert command is not None
        if session not in self.sessions:
            self.sessions[session] = session_identity(session).workspace_id
            self.tabs[session] = []
        requested = arguments.get("tab_id")
        current = self.current(session)
        if requested is None and CommonOption.TAB in command.accepted_common_options:
            requested = current
        before = self.reading()
        terminal = self.request(operation, arguments, session)
        self.settle()
        result = terminal.get("result")
        made = result.get("tab_id") if isinstance(result, dict) else None
        if operation == "tab.new" and isinstance(made, str):
            self.tabs[session].append(made)
        if not self.tabs[session] and (first := self.current(session)) is not None:
            self.tabs[session].append(first)
            requested = first if requested is None and current is None else requested
        outcome = self.outcome(terminal)
        error = cast("dict[str, object] | None", outcome.get("error"))
        if error is not None and error["code"] not in HANDOFF_GATE_CODES:
            outcome["error"] = {"code": error["code"]}
        outcome.pop("result", None)
        return self.record(
            {
                "do": "command",
                "session": session,
                "operation": operation,
                "arguments": arguments,
                "tab": requested,
                "current": requested is not None and requested == self.current(session),
                "acts_blind": command.targets_existing_tab
                and command.blocked_after_handoff(arguments),
                "shows_page": command.lifts_handoff_block(arguments),
                "succeeded": terminal.get("status") == "succeeded",
                "mono_us": before.monotonic_us,
                "wall_us": before.wall_us,
                **outcome,
            }
        )

    def take_back(
        self, *, tab: str | None = None, session: str = AGENT, waits: bool = False
    ) -> dict[str, object]:
        if session not in self.sessions:
            self.sessions[session] = session_identity(session).workspace_id
            self.tabs[session] = []
        current = self.current(session)
        before = self.reading()
        self.target = None
        arguments = {} if tab is None else {"tab_id": tab}
        if waits:
            gate = self.return_gate
            assert gate is not None
            with ThreadPoolExecutor(1) as pool:
                asked = pool.submit(
                    self.request, TAKE_BACK_OPERATION, arguments, session
                )
                wait_until(lambda: self.target is not None)
                time.sleep(0.2)
                assert not asked.done()
                self.call_on_loop(gate.set)
                self.return_gate = None
                terminal = asked.result(15)
        else:
            terminal = self.request(TAKE_BACK_OPERATION, arguments, session)
        self.settle()
        target = self.target
        return self.record(
            {
                "do": "take_back",
                "session": session,
                "requested": tab,
                "current_tab": current,
                "target": target or None,
                "current": bool(target) and target == self.current(session),
                "waits": waits,
                "mono_us": before.monotonic_us,
                "wall_us": before.wall_us,
                "farewells": self.farewells(),
                **self.outcome(terminal),
            }
        )

    def farewells(self) -> dict[str, object]:
        said: dict[str, object] = {}
        for name, watched in tuple(self.viewers.items()):
            if self._serving(name):
                continue
            said[name] = watched.farewell()
            del self.viewers[name]
        return said

    def _serving(self, name: str) -> bool:
        watched = self.viewers[name]
        return not watched.closed.wait(0.3)

    def advance(self, us: int) -> dict[str, object]:
        before = self.reading()
        due = [
            tab
            for tab, deadline in self.deadlines.items()
            if self.key(tab) in self.broker._handoffs
            and not self.handed_over(tab).ending.done()
            and deadline <= before.monotonic_us + us
        ]
        self.on_loop(lambda: self.clock.answer(AdvanceClock(us)))
        if self.return_gate is None:
            wait_until(
                lambda: all(self.key(tab) not in self.broker._handoffs for tab in due)
            )
        else:
            wait_until(lambda: all(self.handed_over(tab).ending.done() for tab in due))
        self.settle()
        after = self.reading()
        return self.record(
            {
                "do": "advance",
                "us": us,
                "mono_us": after.monotonic_us,
                "wall_us": after.wall_us,
                "farewells": self.farewells(),
            }
        )

    def viewer_connects(
        self, name: str, *, tab: str | None = None, identity: str | None = None
    ) -> dict[str, object]:
        target = tab or self.tabs[AGENT][0]
        earlier = [
            other
            for other, watched in self.viewers.items()
            if not watched.closed.is_set()
        ]
        connected: ScriptedViewer | int
        try:
            connected = ScriptedViewer.connect(self.links[target], viewer=identity)
        except ConnectionRefusedError:
            connected = 404
        step: dict[str, object] = {
            "do": "viewer_connects",
            "viewer": name,
            "tab": target,
            "identity": identity,
        }
        if isinstance(connected, int):
            step["arrival"] = {400: "bad_identity", 404: "no_link", 409: "ending"}[
                connected
            ]
        else:
            watched = WatchedViewer(connected)
            self.viewers[name] = watched
            wait_until(lambda: bool(watched.messages) or watched.closed.is_set())
            first = watched.messages[0]
            if first["type"] == "handoff":
                wait_until(lambda: watched.frames > 0)
                step["arrival"] = "admitted"
                step["greeting"] = first
            else:
                step["arrival"] = "superseded"
        self.settle()
        step["farewells"] = {
            other: self.viewers.pop(other).farewell()
            for other in (*earlier, name)
            if other in self.viewers
            and (other != name or step["arrival"] == "superseded")
            and not self._serving(other)
        }
        return self.record(step)

    def viewer_leaves(self, name: str, *, tab: str | None = None) -> dict[str, object]:
        target = tab or self.tabs[AGENT][0]
        watched = self.viewers.pop(name)
        handoff = self.handed_over(target)
        streams = len(self.driver.stream_events)
        was_current = self.broker._handoff_server.viewing(handoff)
        watched.viewer.close()
        if was_current:
            wait_until(lambda: not self.broker._handoff_server.viewing(handoff))
            wait_until(lambda: len(self.driver.stream_events) > streams)
        before = self.reading()
        return self.record(
            {
                "do": "viewer_leaves",
                "viewer": name,
                "tab": target,
                "mono_us": before.monotonic_us,
            }
        )

    def person_types(self, name: str, *, tab: str | None = None) -> dict[str, object]:
        target = tab or self.tabs[AGENT][0]
        handoff = self.handed_over(target)
        sent = len(self.driver.forwarded_inputs)
        before = self.reading()
        self.viewers[name].viewer.send({"type": "text", "text": "ab"})
        wait_until(lambda: len(self.driver.forwarded_inputs) > sent)
        if self.driver.held_forwards:
            wait_until(lambda: handoff.forwarding)
        else:
            wait_until(lambda: not handoff.forwarding)
        self.settle()
        return self.record(
            {
                "do": "forward_begins" if self.driver.held_forwards else "person_types",
                "tab": target,
                "mono_us": before.monotonic_us,
            }
        )

    def hold_forwards(self) -> None:
        self.driver.held_forwards = True

    def forward_ends(self, *, tab: str | None = None) -> dict[str, object]:
        target = tab or self.tabs[AGENT][0]
        handoff = self.handed_over(target)
        self.driver.held_forwards = False
        before = self.reading()
        release = self.driver.release
        assert release is not None
        self.call_on_loop(release.set)
        wait_until(lambda: not handoff.forwarding)
        self.settle()
        return self.record(
            {"do": "forward_ends", "tab": target, "mono_us": before.monotonic_us}
        )

    def person_steps_back(
        self, name: str, *, tab: str | None = None
    ) -> dict[str, object]:
        target = tab or self.tabs[AGENT][0]
        steps = len(self.driver.history_calls)
        before = self.reading()
        self.viewers[name].viewer.send({"type": "history", "direction": "back"})
        wait_until(lambda: len(self.driver.history_calls) > steps)
        self.settle()
        return self.record(
            {"do": "person_steps_back", "tab": target, "mono_us": before.monotonic_us}
        )

    def viewer_says(
        self, name: str, message: Mapping[str, object]
    ) -> dict[str, object]:
        watched = self.viewers[name]
        heard = len(watched.messages)
        watched.viewer.send(message)
        watched.viewer.send({"type": "ping"})
        wait_until(lambda: len(watched.messages) > heard)
        self.settle()
        return self.record({"do": "viewer_says", "message": dict(message)})

    def view_falls_back(self, fallback: str, *, tab: str | None = None) -> None:
        target = tab or self.tabs[AGENT][0]
        handoff = self.handed_over(target)

        def fell_back() -> None:
            handoff.view_fallback = fallback

        self.call_on_loop(fell_back)
        self.record({"do": "view_falls_back", "tab": target, "fallback": fallback})

    def tab_closes(self, tab: str) -> dict[str, object]:
        handler = self.driver.page_closed_handler
        assert handler is not None
        key = self.key(tab)
        before = self.reading()
        handed_over = self.broker._handoffs.get(key)
        self.call_on_loop(lambda: handler(tab))
        if self.return_gate is None or handed_over is None:
            wait_until(lambda: key not in self.broker._handoffs)
        else:
            wait_until(handed_over.handoff.ending.done)
        wait_until(lambda: self.current() != tab)
        self.settle()
        for made in self.driver.tabs:
            if made not in self.tabs[AGENT] and self.current() == made:
                self.tabs[AGENT].append(made)
        return self.record(
            {
                "do": "tab_closes",
                "tab": tab,
                "mono_us": before.monotonic_us,
                "farewells": self.farewells(),
            }
        )

    def browser_stops(self) -> dict[str, object]:
        before = self.reading()
        self.running.stop_browser()
        self.settle()
        return self.record(
            {
                "do": "browser_stops",
                "mono_us": before.monotonic_us,
                "farewells": self.farewells(),
            }
        )

    def session_forgotten(self) -> dict[str, object]:
        self.call_on_loop(lambda: self.broker._drop_session_state(self.sessions[AGENT]))
        self.tabs[AGENT] = []
        return self.record({"do": "session_forgotten", "session": AGENT})

    def hold_pointer(self, tab: str) -> None:
        self.driver.held_pointers[tab] = PAGE_ORIGIN

    def release_pointer(self, tab: str) -> None:
        del self.driver.held_pointers[tab]

    def hold_return(self) -> None:
        def held() -> None:
            self.return_gate = asyncio.Event()

        self.call_on_loop(held)
        self.record({"do": "hold_return"})

    def hold_farewells(self) -> None:
        def held() -> None:
            self.farewell_gate = asyncio.Event()

        self.call_on_loop(held)
        self.record({"do": "hold_farewells"})

    def send_farewells(self) -> dict[str, object]:
        gate = self.farewell_gate
        assert gate is not None
        server = self.broker._handoff_server
        ending = [
            handed_over.handoff
            for handed_over in self.broker._handoffs.values()
            if handed_over.handoff.ending.done()
        ]
        self.call_on_loop(gate.set)
        self.farewell_gate = None
        wait_until(lambda: not any(server.viewing(handoff) for handoff in ending))
        self.settle()
        return self.record({"do": "farewells_sent", "farewells": self.farewells()})

    def release_return(self) -> dict[str, object]:
        gate = self.return_gate
        assert gate is not None
        returning = [
            key
            for key, handed_over in self.broker._handoffs.items()
            if handed_over.handoff.ending.done()
        ]
        before = self.reading()
        self.call_on_loop(gate.set)
        self.return_gate = None
        wait_until(lambda: all(key not in self.broker._handoffs for key in returning))
        self.settle()
        return self.record(
            {
                "do": "return_completes",
                "tabs_returned": [key.tab_id for key in returning],
                "mono_us": before.monotonic_us,
                "farewells": self.farewells(),
            }
        )
