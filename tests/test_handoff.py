from __future__ import annotations

import asyncio
import contextlib
import io
import itertools
import json
import logging
import re
import socket
import sqlite3
import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from datetime import UTC, datetime
from pathlib import Path
from typing import cast
from unittest import mock
from urllib.parse import urlsplit

from betake.broker import Broker
from betake.deadlines import DeadlineClock
from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverAccessibilityNode,
    DriverBox,
    DriverControlMark,
    DriverElementMatch,
    DriverFrame,
    DriverPageSnapshot,
    DriverPoint,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    FilledLogin,
    FocusedField,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LoadState,
    PanGesture,
    PanPhase,
    PastedText,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    TextEntry,
    WheelTurn,
    WindowRoom,
    WindowSize,
)
from betake.firefox_handoff import NOT_PASTED_DETAIL
from betake.handoff import FAST_POINTER_GAP_MS, MAX_PASTE_CHARS, TOKEN_BYTES, Handoff
from betake.journal import SQLiteJournal
from betake.page_classifier import AbckState, PageSignals, registrable_site
from betake.protocol.errors import (
    INVALID_TARGET,
    SITE_COOLING_DOWN,
    WAIT_TIMEOUT,
    ProtocolError,
)
from betake.reference import format_recovery
from betake.registry import (
    HANDOFF_DEFAULT_TIMEOUT_MS,
    HANDOFF_MAX_TIMEOUT_MS,
    HANDOFF_PERSON_ACTIVE_SECONDS,
)
from betake.site_pacing import SiteBreaker
from betake.tailnet_node import NODE_NOT_SET_UP
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    error_of,
    open_command_request,
    open_initial_tab,
    receive_message,
    result_of,
    run_cli,
)
from tests.handoff_viewer_support import (
    FRAME_HEADER,
    ScriptedViewer,
    StreamedFrame,
    authority_of,
    http_request,
    wait_until,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_look import blank_png

SIGN_IN_URL = "https://accounts.example.com/login"
COOLDOWN_SECONDS = 5.0
ROOM = WindowRoom(WindowSize(1440, 900), WindowSize(0, 86), 1004)
FOLDED = {"type": "area", "width": 475, "height": 605}
FOLDED_WINDOW = WindowSize(600, 840)
TYPED_KEY = "CapsLock"
VIEWER_A = "0123456789abcdef0123456789abcdef"
VIEWER_B = "fedcba9876543210fedcba9876543210"
STARTED_AT = datetime(2026, 11, 14, 12, 0, tzinfo=UTC)
STALLED_FRAME_BYTES = 32 * 1024 * 1024
STALLED_TAKE_BACK_SECONDS = 9.0
ORDINARY_PAGES = (
    ("https://accounts.example.com/consent", "Allow access"),
    ("https://www.example.com/home", "Your account"),
)


def _gone(url: str) -> bool:
    try:
        return http_request(url).status == 404
    except OSError:
        return True


def _broker_serves(url: str) -> bool:
    try:
        http_request(url)
    except OSError:
        return False
    return True


class _Kept(logging.Handler):
    def __init__(self, level: int) -> None:
        super().__init__(level)
        self.records: list[logging.LogRecord] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.records.append(record)


class HandoffBrokerCase(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.driver = FakeDriver(url=SIGN_IN_URL)
        self.driver.title = "Sign in"
        self.button = object()
        self.driver.page_snapshot = DriverPageSnapshot(
            url=SIGN_IN_URL,
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Continue", target=self.button, interactive=True
                    ),
                )
            ),
        )
        self.driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Continue"), DriverControlMark(self.button))
        )
        self.driver.label_matches = (
            DriverElementMatch("button", "Continue", self.button),
        )
        self.driver.view_png = blank_png(320, 200)
        self.driver.view_size = (320, 200)
        self.driver.mark_boxes = {self.button: DriverBox(40, 60, 80, 20)}
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            wall_clock=lambda: STARTED_AT,
            clock=self.broker_clock(),
            person_active_seconds=self.person_active_seconds,
            serve_view_on_loopback=self.serve_view_on_loopback,
        )
        self.running = self._stack.enter_context(RunningBroker(self.broker))
        self.tab_id = open_initial_tab(self.broker.socket_path, session="agent")

    person_active_seconds = 0.0
    serve_view_on_loopback = True

    def broker_clock(self) -> DeadlineClock | None:
        return None

    def tearDown(self) -> None:
        self._stack.close()

    def command(
        self,
        operation: str,
        arguments: Mapping[str, object] | None = None,
        *,
        session: str = "agent",
    ) -> dict[str, object]:
        with open_command_request(
            self.broker.socket_path,
            session=session,
            request_id=f"{operation}-{next(self.request_ids)}",
            operation=operation,
            arguments=arguments or {},
        ) as connection:
            first = receive_message(connection)
            if first["type"] != "accepted":
                return first
            return receive_message(connection)

    def start_handoff(
        self, arguments: Mapping[str, object] | None = None
    ) -> dict[str, object]:
        terminal = self.command(
            "tab.handoff",
            {"reason": "Sign in with your password", **(arguments or {})},
        )
        self.assertEqual("succeeded", terminal.get("status"), terminal.get("error"))
        return result_of(terminal)

    def begin_handoff(self, arguments: Mapping[str, object] | None = None) -> str:
        return cast("str", self.start_handoff(arguments)["link"])

    def take_back(
        self, arguments: Mapping[str, object] | None = None
    ) -> dict[str, object]:
        terminal = self.command("tab.take_back", arguments)
        self.assertEqual("succeeded", terminal.get("status"), terminal)
        return result_of(terminal)

    def viewer(self, url: str, identity: str | None = None) -> ScriptedViewer:
        viewer = ScriptedViewer.connect(url, viewer=identity)
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        return viewer

    def journal_rows(self) -> list[tuple[str, str | None]]:
        with sqlite3.connect(
            self.root / "journal" / "operational-journal.sqlite3"
        ) as database:
            return database.execute(
                "SELECT event_type, workspace_id FROM journal_events "
                "WHERE event_type LIKE 'handoff.%' ORDER BY sequence"
            ).fetchall()

    def journal_types(self) -> list[str]:
        with sqlite3.connect(
            self.root / "journal" / "operational-journal.sqlite3"
        ) as database:
            return [
                event_type
                for (event_type,) in database.execute(
                    "SELECT event_type FROM journal_events ORDER BY sequence"
                )
            ]


class ScriptedViewerTests(unittest.TestCase):
    def test_waiting_for_a_message_gives_up_while_frames_keep_arriving(
        self,
    ) -> None:
        ours, theirs = socket.socketpair()
        self.addCleanup(ours.close)
        streaming = threading.Event()
        streaming.set()
        payload = FRAME_HEADER.pack(1, 1) + b"jpeg"
        frame = bytes([0x82, len(payload)]) + payload

        def stream() -> None:
            with theirs, contextlib.suppress(OSError):
                while streaming.is_set():
                    theirs.sendall(frame)
                    time.sleep(0.01)

        streamer = threading.Thread(target=stream)
        streamer.start()
        self.addCleanup(streamer.join, 5)
        self.addCleanup(streaming.clear)
        with self.assertRaises(TimeoutError):
            ScriptedViewer(ours, b"").receive_message("ended", 0.2)


class ClosedWithoutReplyTests(unittest.TestCase):
    def setUp(self) -> None:
        listener = socket.create_server(("127.0.0.1", 0))
        self.addCleanup(listener.close)
        listener.settimeout(0.05)
        self.url = f"http://127.0.0.1:{listener.getsockname()[1]}/"
        serving = threading.Event()
        serving.set()

        def close_without_reply() -> None:
            while serving.is_set():
                try:
                    connection, _ = listener.accept()
                except TimeoutError:
                    continue
                with connection:
                    received = b""
                    while b"\r\n\r\n" not in received:
                        chunk = connection.recv(4096)
                        if not chunk:
                            break
                        received += chunk

        server = threading.Thread(target=close_without_reply)
        server.start()
        self.addCleanup(server.join, 5)
        self.addCleanup(serving.clear)

    def test_a_request_the_server_closes_unanswered_raises_connection_error(
        self,
    ) -> None:
        with self.assertRaisesRegex(ConnectionError, "before a complete status line"):
            http_request(self.url)

    def test_a_server_that_closes_unanswered_no_longer_serves(self) -> None:
        self.assertFalse(_broker_serves(self.url))

    def test_a_viewer_handshake_the_server_closes_unanswered_raises_connection_error(
        self,
    ) -> None:
        with self.assertRaisesRegex(ConnectionError, "before a complete status line"):
            ScriptedViewer.connect(self.url)


class _OffsetClock:
    def __init__(self) -> None:
        self.offset = 0.0
        self._frozen: float | None = None

    def freeze(self) -> None:
        self._frozen = 1000.0

    def time(self) -> float:
        base = (
            asyncio.get_running_loop().time() if self._frozen is None else self._frozen
        )
        return base + self.offset

    async def sleep_until(self, deadline: float) -> None:
        await asyncio.sleep(max(0.0, deadline - self.time()))


class TakeBackGuardTests(HandoffBrokerCase):
    person_active_seconds = HANDOFF_PERSON_ACTIVE_SECONDS

    def broker_clock(self) -> DeadlineClock | None:
        self.clock = _OffsetClock()
        return self.clock

    def refused_take_back(self) -> dict[str, object]:
        terminal = self.command("tab.take_back")
        self.assertEqual("failed", terminal.get("status"), terminal)
        return error_of(terminal)

    def handed_over(self) -> Handoff:
        (handed_over,) = self.broker._handoffs.values()
        return handed_over.handoff

    def test_take_back_is_refused_while_the_person_is_using_the_tab(self) -> None:
        self.clock.freeze()
        viewer = self.viewer(self.begin_handoff())
        viewer.receive_frame()
        viewer.send({"type": "text", "text": "ab"})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        refused = self.refused_take_back()
        self.assertEqual(
            {
                "code": "tab_handed_over",
                "detail": (
                    f"the person is still using tab {self.tab_id}: they sent input "
                    f"to it in the last {HANDOFF_PERSON_ACTIVE_SECONDS:g} seconds; "
                    "do not take it back now and do not retry; end your turn and "
                    "wait for their reply in chat, then take it back once"
                ),
            },
            refused,
        )
        hint = format_recovery(str(refused["code"]), str(refused["detail"]))
        self.assertNotIn("Try:", hint)
        self.assertEqual("tab_handed_over", error_of(self.command("page.read"))["code"])
        self.clock.offset += HANDOFF_PERSON_ACTIVE_SECONDS - 0.5
        self.assertEqual("tab_handed_over", self.refused_take_back()["code"])
        self.clock.offset += 0.5
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_take_back_is_refused_while_the_persons_input_is_still_forwarded(
        self,
    ) -> None:
        viewer = self.viewer(self.begin_handoff())
        viewer.receive_frame()
        self.addCleanup(self.driver.forwarding.set)
        self.driver.forwarding.clear()
        viewer.send({"type": "text", "text": "a long paste"})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        self.clock.offset += 10 * HANDOFF_PERSON_ACTIVE_SECONDS
        self.assertEqual("tab_handed_over", self.refused_take_back()["code"])
        handoff = self.handed_over()
        self.driver.forwarding.set()
        wait_until(lambda: not handoff.forwarding)
        self.clock.offset += HANDOFF_PERSON_ACTIVE_SECONDS
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_a_handoff_nobody_touched_is_taken_back_at_once(self) -> None:
        viewer = self.viewer(self.begin_handoff())
        viewer.receive_frame()
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_the_timeout_ends_a_handoff_the_person_is_using(self) -> None:
        viewer = self.viewer(self.begin_handoff({"timeout_ms": 500}))
        viewer.receive_frame()
        viewer.send({"type": "text", "text": "ab"})
        self.assertEqual("timed_out", viewer.receive_message("ended")["outcome"])
        self.assertEqual("timed_out", self.take_back()["outcome"])


class TailnetNotSetUpTests(HandoffBrokerCase):
    serve_view_on_loopback = False

    def test_handoff_refuses_in_one_line_and_keeps_the_tab(self) -> None:
        snapshot = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e1]", str(snapshot["content"]))

        refused = run_cli(
            self.root, ("handoff", "Sign in with your password"), session="agent"
        )

        self.assertEqual(1, refused.returncode)
        self.assertEqual("", refused.stdout)
        self.assertEqual(f"unsupported_operation: {NODE_NOT_SET_UP}\n", refused.stderr)
        self.assertEqual({}, self.broker._handoffs)
        self.assertEqual([], self.journal_rows())
        left = self.command("tab.take_back")
        self.assertEqual("not_found", error_of(left)["code"], left)
        self.assertEqual(
            "succeeded", self.command("page.click", {"ref": "@e1"})["status"]
        )

    def test_view_status_says_the_person_must_run_setup(self) -> None:
        status = run_cli(self.root, ("view", "status"), session="agent")

        self.assertEqual(0, status.returncode, status.stderr)
        self.assertEqual(
            f"mode: tailnet\nnode: not_set_up\nunavailable: {NODE_NOT_SET_UP}\n",
            status.stdout,
        )


class HandoffBrokerTests(HandoffBrokerCase):
    def test_url_is_on_loopback_with_a_fresh_long_token_per_handoff(self) -> None:
        url = self.begin_handoff()
        self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
        token = url.split("/")[-2]
        self.assertGreaterEqual(len(token) * 6, 128)
        self.assertGreaterEqual(TOKEN_BYTES * 8, 128)
        self.take_back()
        second = self.begin_handoff()
        self.assertNotEqual(token, second.split("/")[-2])

    def test_viewer_page_is_served_only_to_the_token_with_strict_headers(
        self,
    ) -> None:
        url = self.begin_handoff()
        page = http_request(url)
        self.assertEqual(200, page.status)
        self.assertIn(b'src="viewer.js"', page.body)
        self.assertEqual("no-store", page.headers["cache-control"])
        self.assertEqual("no-referrer", page.headers["referrer-policy"])
        self.assertEqual("DENY", page.headers["x-frame-options"])
        policy = page.headers["content-security-policy"]
        self.assertIn("default-src 'none'", policy)
        self.assertIn("script-src 'self'", policy)
        self.assertIn(f"connect-src 'self' ws://{authority_of(url)}", policy)
        self.assertIn("frame-ancestors 'none'", policy)
        self.assertIn(b'src="input.js"', page.body)
        for asset in ("viewer.js", "input.js", "viewer.css"):
            self.assertEqual(200, http_request(url + asset).status)
        token = url.split("/")[-2]
        for wrong in (
            url.replace(token, token[:-1] + ("A" if token[-1] != "A" else "B")),
            url.replace(token, token[:-1]),
            url.replace(token, "x"),
            url + "../",
            url[:-1],
            url + "other.js",
        ):
            with self.subTest(wrong=wrong):
                self.assertEqual(404, http_request(wrong).status)
        self.assertEqual(405, http_request(url, method="POST").status)

    def test_wrong_host_is_refused_against_dns_rebinding(self) -> None:
        url = self.begin_handoff()
        port = authority_of(url).split(":")[1]
        for host in (
            f"attacker.example:{port}",
            f"localhost:{port}",
            f"[::1]:{port}",
            "127.0.0.1",
            f"127.0.0.1:{int(port) + 1}",
        ):
            with self.subTest(host=host):
                self.assertEqual(421, http_request(url, host=host).status)
                self.assertEqual(421, ScriptedViewer.connect(url, host=host))

    def test_a_listener_on_the_other_loopback_family_never_receives_the_link(
        self,
    ) -> None:
        url = self.begin_handoff()
        parts = urlsplit(url)
        self.assertEqual("127.0.0.1", parts.hostname)
        assert parts.port is not None
        with socket.socket(socket.AF_INET6) as other:
            try:
                other.bind(("::1", parts.port))
            except OSError:
                self.skipTest("this machine has no IPv6 loopback")
            other.listen()
            other.setblocking(False)
            self.assertEqual(200, http_request(url).status)
            with self.assertRaises(BlockingIOError):
                other.accept()

    def test_websocket_from_another_origin_is_refused(self) -> None:
        url = self.begin_handoff()
        port = authority_of(url).split(":")[1]
        for origin in (
            None,
            "null",
            "http://attacker.example",
            f"http://localhost:{port}",
            f"https://127.0.0.1:{port}",
            f"http://127.0.0.1:{int(port) + 1}",
        ):
            with self.subTest(origin=origin):
                self.assertEqual(403, ScriptedViewer.connect(url, origin=origin))
        self.assertEqual([], self.driver.stream_events)

    def test_one_viewer_at_a_time_and_frames_only_while_connected(self) -> None:
        url = self.begin_handoff()
        self.assertEqual([], self.driver.stream_events)
        with self.viewer(url) as first:
            opening = first.receive_message("handoff")
            self.assertEqual("example.com", opening["site"])
            self.assertEqual("Sign in with your password", opening["reason"])
            frame = first.receive_frame()
            self.assertEqual(
                StreamedFrame(1440, 814, self.driver.streamed_frame.jpeg), frame
            )
            self.assertEqual([("start", self.tab_id)], self.driver.stream_events)
        wait_until(lambda: ("stop", self.tab_id) in self.driver.stream_events)
        with self.viewer(url) as second:
            second.receive_frame()
        wait_until(lambda: len(self.driver.stream_events) == 4)

    def test_a_newer_viewer_replaces_the_earlier_one(self) -> None:
        url = self.begin_handoff()
        earlier = self.viewer(url)
        earlier.receive_frame()
        newer = self.viewer(url)
        self.assertEqual({"type": "replaced"}, earlier.receive_message("replaced"))
        while earlier.receive() is not None:
            pass
        newer.receive_message("handoff")
        newer.receive_frame()
        self.assertEqual(
            [
                ("start", self.tab_id),
                ("stop", self.tab_id),
                ("start", self.tab_id),
            ],
            self.driver.stream_events,
        )
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_the_same_viewer_resumes_without_being_replaced(self) -> None:
        url = self.begin_handoff()
        earlier = self.viewer(url, VIEWER_A)
        earlier.receive_frame()
        resumed = self.viewer(url, VIEWER_A)
        resumed.receive_message("handoff")
        resumed.receive_frame()
        while (received := earlier.receive()) is not None:
            self.assertNotEqual({"type": "replaced"}, received)
        self.assertNotEqual(4002, earlier.close_code)
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_a_superseded_viewer_is_refused_without_disturbing_the_current_one(
        self,
    ) -> None:
        url = self.begin_handoff()
        earlier = self.viewer(url, VIEWER_A)
        earlier.receive_frame()
        newer = self.viewer(url, VIEWER_B)
        self.assertEqual({"type": "replaced"}, earlier.receive_message("replaced"))
        newer.receive_frame()
        streams = len(self.driver.stream_events)
        stale = self.viewer(url, VIEWER_A)
        self.assertEqual({"type": "replaced"}, stale.receive_message("replaced"))
        self.assertIsNone(stale.receive())
        self.assertEqual(4002, stale.close_code)
        self.assertEqual(streams, len(self.driver.stream_events))
        newer.send({"type": "ping"})
        newer.receive_message("pong")
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_a_malformed_viewer_identity_is_refused(self) -> None:
        url = self.begin_handoff()
        for viewer in ("short", "A" * 32, "0" * 33, VIEWER_A + "&viewer=" + VIEWER_B):
            with self.subTest(viewer=viewer):
                self.assertEqual(400, ScriptedViewer.connect(url, viewer=viewer))

    def test_a_viewer_returning_after_the_end_finds_the_link_gone(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url, VIEWER_A)
        viewer.receive_frame()
        self.take_back()
        self.assertEqual("taken_back", viewer.receive_message("ended")["outcome"])
        wait_until(lambda: _gone(url))
        with contextlib.suppress(OSError):
            self.assertEqual(404, ScriptedViewer.connect(url, viewer=VIEWER_A))

    def test_the_link_opens_the_view_on_loopback_with_no_second_factor(
        self,
    ) -> None:
        url = self.begin_handoff()
        self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
        page = http_request(url)
        self.assertEqual(200, page.status)
        self.assertIn(b'src="viewer.js"', page.body)
        self.assertNotIn("set-cookie", page.headers)
        for removed in ("release", "options", "assert", "devices"):
            with self.subTest(removed=removed):
                self.assertEqual(404, http_request(url + removed).status)
        self.assertEqual(404, http_request(f"http://{authority_of(url)}/add").status)
        opening = self.viewer(url).receive_message("handoff")
        self.assertNotIn("release", opening)
        status = result_of(self.command("view.status"))
        self.assertEqual({"mode": "local", "report": "mode: local"}, status)

    def test_viewer_input_reaches_the_handed_over_tab(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        for message in (
            {"type": "move", "x": 900, "y": 119},
            {"type": "down", "x": 900, "y": 119, "button": "left", "clicks": 1},
            {"type": "up", "x": 900, "y": 119, "button": "left", "clicks": 1},
            {"type": "keydown", "key": "a"},
            {"type": "keyup", "key": "a"},
            {"type": "keydown", "key": "Unidentified"},
            {"type": "text", "text": "123 456"},
            {"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 100},
        ):
            viewer.send(message)
        wait_until(lambda: len(self.driver.forwarded_inputs) == 7)
        point = DriverPoint(900, 119)
        self.assertEqual(
            [
                (self.tab_id, PointerMove(point)),
                (self.tab_id, PointerPress(point, PointerButton.LEFT, True)),
                (self.tab_id, PointerPress(point, PointerButton.LEFT, False)),
                (self.tab_id, KeyPress("a", True)),
                (self.tab_id, KeyPress("a", False)),
                (self.tab_id, TextEntry("123 456")),
                (
                    self.tab_id,
                    WheelTurn(DriverPoint(10, 10), DriverPoint(0, 100)),
                ),
            ],
            self.driver.forwarded_inputs,
        )
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_touch_input_reaches_the_tab_and_the_focused_field_is_reported(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.focused = FocusedField(
            True, True, DriverBox(10, 20, 300, 40), DriverBox(12, 30, 0, 18)
        )
        viewer.send({"type": "tap", "x": 50, "y": 40})
        self.assertEqual(
            {
                "type": "field",
                "editable": True,
                "password": True,
                "rect": {"x": 10, "y": 20, "width": 300, "height": 40},
                "caret": {"x": 12, "y": 30, "width": 0, "height": 18},
                "login": "none",
                "paired": False,
                "pressed": True,
            },
            viewer.receive_message("field"),
        )
        for message in (
            {"type": "pan", "phase": "begin", "x": 5, "y": 6, "dx": 0, "dy": 0},
            {"type": "pan", "phase": "update", "x": 5, "y": 6, "dx": 0, "dy": 30},
            {"type": "pan", "phase": "end", "x": 5, "y": 6, "dx": 0, "dy": 0},
            {"type": "key", "key": "Backspace", "count": 2},
        ):
            viewer.send(message)
        wait_until(lambda: len(self.driver.forwarded_inputs) == 5)
        self.driver.focused = NO_FOCUSED_FIELD
        viewer.send({"type": "tap", "x": 500, "y": 40, "clicks": 2})
        self.assertFalse(viewer.receive_message("field")["editable"])
        wait_until(lambda: len(self.driver.forwarded_inputs) == 6)
        point = DriverPoint(5, 6)
        self.assertEqual(
            [
                PointerTap(DriverPoint(50, 40)),
                PanGesture(point, PanPhase.BEGIN, DriverPoint(0, 0)),
                PanGesture(point, PanPhase.UPDATE, DriverPoint(0, 30)),
                PanGesture(point, PanPhase.END, DriverPoint(0, 0)),
                KeyStroke("Backspace", 2),
                PointerTap(DriverPoint(500, 40), clicks=2),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )
        self.assertTrue(set(self.driver.field_queries) <= {self.tab_id})
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_back_and_forward_traverse_the_tab_and_journal_nothing_new(
        self,
    ) -> None:
        recorded = len(self.journal_types())
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        for message in (
            {"type": "history", "direction": "back"},
            {"type": "history", "direction": "sideways"},
            {"type": "history"},
            {"type": "history", "direction": "forward"},
            {"type": "tap", "x": 5, "y": 6},
        ):
            viewer.send(message)
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        self.assertEqual(
            [
                (self.tab_id, HistoryDirection.BACK, LoadState.DOM_CONTENT_LOADED),
                (self.tab_id, HistoryDirection.FORWARD, LoadState.DOM_CONTENT_LOADED),
            ],
            self.driver.history_calls,
        )
        result = self.take_back()
        self.assertEqual(
            {"type": "ended", "outcome": "taken_back"},
            viewer.receive_message("ended"),
        )
        self.assertEqual(
            ("taken_back", SIGN_IN_URL, "Sign in"),
            (result["outcome"], result["url"], result["title"]),
        )
        self.assertEqual(
            ["handoff.started", "handoff.taken_back"],
            [
                event_type
                for event_type in self.journal_types()[recorded:]
                if not event_type.startswith("request.")
            ],
        )

    def test_a_step_from_the_view_is_the_persons_and_leaves_the_cooldown_as_it_was(
        self,
    ) -> None:
        site = registrable_site(SIGN_IN_URL)
        assert site is not None

        async def challenged() -> SiteBreaker:
            assert site is not None
            return self.broker._pacing.challenged(site)

        cooldown = asyncio.run_coroutine_threadsafe(
            challenged(), self.running.loop
        ).result(COOLDOWN_SECONDS)
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send({"type": "history", "direction": "back"})
        wait_until(lambda: len(self.driver.history_calls) == 1)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(((site, cooldown),), self.broker._pacing.open_cooldowns())
        self.assertEqual("succeeded", self.command("page.read")["status"])
        refused = self.command("page.back")
        self.assertEqual(SITE_COOLING_DOWN, error_of(refused)["code"])
        self.assertEqual(1, len(self.driver.history_calls))
        self.assertEqual(((site, cooldown),), self.broker._pacing.open_cooldowns())

    def test_moves_queued_behind_a_slow_forward_go_together_in_order(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "move", "x": 1, "y": 5})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        path = [{"x": 7, "y": 5, "t": 100.0}, {"x": 8, "y": 5, "t": 104.0}]
        for message in (
            {"type": "move", "x": 2, "y": 5},
            {"type": "moves", "points": [{"x": 3, "y": 5, "t": 0}]},
            {"type": "move", "x": 4, "y": 5},
            {"type": "down", "x": 4, "y": 5, "button": "left", "clicks": 1},
            {"type": "move", "x": 5, "y": 5},
            {"type": "up", "x": 5, "y": 5, "button": "left", "clicks": 1},
            {"type": "keydown", "key": "a"},
            {"type": "moves", "points": path},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 7)
        self.take_back()

        def at(x: float, at_ms: float) -> PathPoint:
            return PathPoint(DriverPoint(x, 5), at_ms)

        gap = FAST_POINTER_GAP_MS

        self.assertEqual(
            [
                PointerMove(DriverPoint(1, 5)),
                PointerPath((at(2, 0.0), at(3, gap), at(4, 2 * gap))),
                PointerPress(DriverPoint(4, 5), PointerButton.LEFT, True),
                PointerMove(DriverPoint(5, 5)),
                PointerPress(DriverPoint(5, 5), PointerButton.LEFT, False),
                KeyPress("a", True),
                PointerPath((at(7, 0.0), at(8, 4.0))),
                KeyPress("a", False),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_an_aim_still_queued_gives_way_to_the_touch_that_follows_it(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "move", "x": 1, "y": 5})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)

        def at(kind: str, x: float, **fields: object) -> dict[str, object]:
            return {"type": kind, "x": x, "y": x, **fields}

        def pan(phase: str, x: float) -> dict[str, object]:
            return at("pan", x, phase=phase, dx=0, dy=0)

        for message in (
            at("aim", 10),
            at("tap", 10),
            at("aim", 30),
            at("aim", 31),
            pan("begin", 31),
            pan("end", 31),
            at("aim", 50),
            {"type": "keydown", "key": "a"},
            at("aim", 60),
            at("down", 60, button="left", clicks=1),
            at("up", 60, button="left", clicks=1),
            at("aim", 70),
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 9)
        self.take_back()

        def point(x: float) -> DriverPoint:
            return DriverPoint(x, x)

        self.assertEqual(
            [
                PointerMove(DriverPoint(1, 5)),
                PointerTap(point(10)),
                PanGesture(point(31), PanPhase.BEGIN, DriverPoint(0, 0)),
                PanGesture(point(31), PanPhase.END, DriverPoint(0, 0)),
                PointerAim(point(50)),
                KeyPress("a", True),
                PointerPress(point(60), PointerButton.LEFT, True),
                PointerPress(point(60), PointerButton.LEFT, False),
                PointerAim(point(70)),
                KeyPress("a", False),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_a_tap_follows_an_aim_that_already_runs(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "aim", "x": 10, "y": 20})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        viewer.send({"type": "tap", "x": 10, "y": 20})
        time.sleep(0.2)
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 2)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(
            [PointerAim(DriverPoint(10, 20)), PointerTap(DriverPoint(10, 20))],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_wheels_queued_behind_a_slow_forward_merge_between_other_input(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 1})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)

        def wheel(x: float, dy: float, dx: float = 0) -> dict[str, object]:
            return {"type": "wheel", "x": x, "y": 10, "dx": dx, "dy": dy}

        def press(kind: str) -> dict[str, object]:
            return {"type": kind, "x": 10, "y": 10, "button": "left", "clicks": 1}

        for message in (
            *[wheel(10, 0.1, -0.3)] * 10,
            wheel(20, 4),
            wheel(20, 5),
            {"type": "move", "x": 20, "y": 10},
            wheel(20, 6),
            {"type": "moves", "points": [{"x": 10, "y": 10, "t": 0}]},
            {"type": "move", "x": 10, "y": 10},
            press("down"),
            wheel(10, 7),
            press("up"),
            wheel(10, 8),
            wheel(10, -2),
            {"type": "keydown", "key": "a"},
            wheel(10, 9),
            {"type": "keyup", "key": "a"},
            wheel(10, 10),
            {"type": "text", "text": "b"},
            wheel(10, 11),
            wheel(10, 12),
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 16)
        self.take_back()

        def turn(x: float, dy: float, dx: float = 0) -> WheelTurn:
            return WheelTurn(DriverPoint(x, 10), DriverPoint(dx, dy))

        point = DriverPoint(10, 10)
        gap = FAST_POINTER_GAP_MS
        self.assertEqual(
            [
                turn(10, 1),
                turn(10, 1.0, -3.0),
                turn(20, 9),
                PointerMove(DriverPoint(20, 10)),
                turn(20, 6),
                PointerPath((PathPoint(point, 0.0), PathPoint(point, gap))),
                PointerPress(point, PointerButton.LEFT, True),
                turn(10, 7),
                PointerPress(point, PointerButton.LEFT, False),
                turn(10, 6),
                KeyPress("a", True),
                turn(10, 9),
                KeyPress("a", False),
                turn(10, 10),
                TextEntry("b"),
                turn(10, 23),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_wheels_sent_while_no_forward_is_running_go_one_by_one(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        for count in range(1, 6):
            viewer.send({"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 48})
            wait_until(lambda sent=count: len(self.driver.forwarded_inputs) == sent)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(
            [WheelTurn(DriverPoint(10, 10), DriverPoint(0, 48))] * 5,
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_a_fill_queued_behind_a_slow_forward_stays_one_input_in_order(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 1})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        for message in (
            {"type": "aim", "x": 10, "y": 20},
            {"type": "fill", "username": "ada@example.com", "password": "hunter2"},
            {"type": "tap", "x": 10, "y": 20},
            {"type": "fill", "password": "hunter3"},
            {"type": "fill", "password": "hunter4"},
            {"type": "paste", "text": "hunter5"},
            {"type": "key", "key": "Enter"},
            {"type": "fill", "password": "bad\x00"},
            {"type": "fill", "selector": "#password"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 8)
        self.take_back()
        self.assertEqual(
            [
                WheelTurn(DriverPoint(10, 10), DriverPoint(0, 1)),
                PointerAim(DriverPoint(10, 20)),
                FilledLogin("ada@example.com", "hunter2"),
                PointerTap(DriverPoint(10, 20)),
                FilledLogin(password="hunter3"),
                FilledLogin(password="hunter4"),
                PastedText("hunter5"),
                KeyStroke("Enter"),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )
        journal_bytes = b"".join(
            path.read_bytes() for path in (self.root / "journal").iterdir()
        )
        for secret in (b"ada@example.com", b"hunter2", b"hunter3", b"hunter4"):
            self.assertNotIn(secret, journal_bytes)

    def test_a_paste_queued_behind_a_slow_forward_stays_one_input_in_order(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 1})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        for message in (
            {"type": "aim", "x": 10, "y": 20},
            {"type": "paste", "text": "first\nsecond"},
            {"type": "tap", "x": 10, "y": 20},
            {"type": "paste", "text": "hunter2"},
            {"type": "paste", "text": "hunter3"},
            {"type": "key", "key": "Enter"},
            {"type": "text", "text": "a"},
            {"type": "paste", "text": "x\x00"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 8)
        self.take_back()
        self.assertEqual(
            [
                WheelTurn(DriverPoint(10, 10), DriverPoint(0, 1)),
                PointerAim(DriverPoint(10, 20)),
                PastedText("first\nsecond"),
                PointerTap(DriverPoint(10, 20)),
                PastedText("hunter2"),
                PastedText("hunter3"),
                KeyStroke("Enter"),
                TextEntry("a"),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_a_paste_a_step_and_a_refused_paste_sent_together_land_once_in_order(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        for message in (
            {"type": "paste", "text": "hunter2"},
            {"type": "history", "direction": "back"},
            {"type": "paste", "text": "x\x00"},
        ):
            viewer.send(message)
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        time.sleep(0.2)
        self.assertEqual([], self.driver.history_calls)
        self.driver.forwarding.set()
        self.assertEqual(
            {"type": "paste_missed", "reason": "characters"},
            viewer.receive_message("paste_missed"),
        )
        self.assertEqual(
            [(self.tab_id, HistoryDirection.BACK, LoadState.DOM_CONTENT_LOADED)],
            self.driver.history_calls,
        )
        self.take_back()
        later: list[object] = []
        while (received := viewer.receive()) is not None:
            if isinstance(received, dict):
                later.append(received["type"])
                if received["type"] == "ended":
                    break
        self.assertNotIn("paste_missed", later)
        self.assertEqual(
            [PastedText("hunter2")],
            [event for _, event in self.driver.forwarded_inputs],
        )
        self.assertEqual(1, len(self.driver.history_calls))

    def test_a_refused_or_lost_paste_tells_the_viewer_why_and_nothing_more(
        self,
    ) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        for text, reason in (
            ("x" * (MAX_PASTE_CHARS + 1), "too_long"),
            ("form\x0cfeed", "characters"),
            ("lone\ud800", "characters"),
        ):
            with self.subTest(reason=reason):
                viewer.send({"type": "paste", "text": text})
                self.assertEqual(
                    {"type": "paste_missed", "reason": reason},
                    viewer.receive_message("paste_missed"),
                )
        self.assertEqual([], self.driver.forwarded_inputs)
        self.driver.forward_error = ProtocolError(INVALID_TARGET, NOT_PASTED_DETAIL)
        viewer.send({"type": "paste", "text": "hunter2"})
        self.assertEqual(
            {"type": "paste_missed", "reason": "not_taken"},
            viewer.receive_message("paste_missed"),
        )
        self.driver.forward_error = None
        viewer.send({"type": "paste", "text": "hunter3"})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 2)
        self.take_back()
        self.assertEqual(
            [PastedText("hunter2"), PastedText("hunter3")],
            [event for _, event in self.driver.forwarded_inputs],
        )
        self.assertEqual("ended", viewer.receive_message("ended")["type"])

    def test_a_pasted_text_reaches_no_log_journal_usage_record_or_result(
        self,
    ) -> None:
        marker = "Kq9pasted7f3"
        handler = _Kept(logging.DEBUG)
        records = handler.records
        root = logging.getLogger()
        self.addCleanup(root.setLevel, root.level)
        self.addCleanup(root.removeHandler, handler)
        root.addHandler(handler)
        root.setLevel(logging.DEBUG)
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors):
            url = self.begin_handoff()
            viewer = self.viewer(url)
            viewer.receive_frame()
            for chord in (False, True):
                self.driver.forward_error = None
                viewer.send(
                    {"type": "paste", "text": f"{marker} delivered", "chord": chord}
                )
                wait_until(
                    lambda chord=chord: (
                        len(self.driver.forwarded_inputs) == 1 + 3 * chord
                    )
                )
                for text in (
                    marker + "x" * MAX_PASTE_CHARS,
                    f"{marker}\x1b[2J",
                    f"{marker}\ud800",
                ):
                    viewer.send({"type": "paste", "text": text, "chord": chord})
                    viewer.receive_message("paste_missed")
                self.driver.forward_error = ProtocolError(
                    INVALID_TARGET, NOT_PASTED_DETAIL
                )
                viewer.send({"type": "paste", "text": f"{marker} lost", "chord": chord})
                viewer.receive_message("paste_missed")
                self.driver.forward_error = RuntimeError("engine failed")
                viewer.send(
                    {"type": "paste", "text": f"{marker} failed", "chord": chord}
                )
                viewer.receive_message("paste_missed")
            for failure in (None, RuntimeError("engine failed")):
                self.driver.forward_error = failure
                typed: list[dict[str, object]] = [
                    {"type": "text", "text": f"{marker} typed"},
                    {"type": "keydown", "key": marker},
                    {"type": "key", "key": marker, "count": 2},
                ]
                for key in (*marker, TYPED_KEY):
                    typed.extend(
                        {"type": kind, "key": key} for kind in ("keydown", "keyup")
                    )
                    typed.append({"type": "key", "key": key, "count": 2})
                sent = len(self.driver.forwarded_inputs)
                for message in typed:
                    viewer.send(message)
                wait_until(
                    lambda sent=sent: (
                        len(self.driver.forwarded_inputs)
                        == sent + 1 + 3 * (len(marker) + 1)
                    )
                )
            self.driver.forward_error = None
            result = self.command("tab.take_back")
            usage = self.command("usage.report", {"since_ms": 86_400_000})
        self.assertEqual("succeeded", result["status"])
        self.assertEqual("succeeded", usage["status"], usage)
        self.assertEqual(
            ["handoff.started", "handoff.taken_back"],
            [event_type for event_type, _ in self.journal_rows()],
        )
        self.assertEqual(
            [False] * 3 + [True] * 3,
            [
                cast("PastedText", event).chord
                for _, event in self.driver.forwarded_inputs
                if isinstance(event, PastedText)
            ],
        )
        self.assertEqual(
            [TextEntry(f"{marker} typed")] * 2,
            [
                event
                for _, event in self.driver.forwarded_inputs
                if isinstance(event, TextEntry)
            ],
        )
        stored = b"".join(
            path.read_bytes() for path in self.root.rglob("*") if path.is_file()
        )
        self.assertTrue(stored)
        formatter = logging.Formatter()
        written = (
            json.dumps(result),
            json.dumps(usage),
            errors.getvalue(),
            *(formatter.format(record) for record in records),
        )
        for secret in (marker, TYPED_KEY):
            for form in ("utf-8", "utf-16-le", "utf-16-be"):
                self.assertNotIn(secret.encode(form), stored)
            for text in written:
                self.assertNotIn(secret, text)

    def test_taking_back_an_open_view_returns_the_tab_with_stale_refs_and_kills_the_token(
        self,
    ) -> None:
        snapshot = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e1]", str(snapshot["content"]))
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        returned = self.take_back()
        self.assertEqual(
            {"type": "ended", "outcome": "taken_back"},
            viewer.receive_message("ended"),
        )
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "outcome": "taken_back",
                "url": SIGN_IN_URL,
                "title": "Sign in",
                "recovery": ["betake read"],
            },
            returned,
        )
        rows = self.journal_rows()
        self.assertEqual(
            ["handoff.started", "handoff.taken_back"], [row for row, _ in rows]
        )
        self.assertTrue(all(workspace for _, workspace in rows))
        self.assertNotIn(url.split("/")[-2], str(returned))
        with self.assertRaises(OSError):
            http_request(url)
        stale = self.command("page.click", {"ref": "@e1"})
        self.assertEqual("stale_ref", error_of(stale)["code"], stale)
        fresh = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e2]", str(fresh["content"]))
        self.assertEqual(
            "succeeded", self.command("page.click", {"ref": "@e2"})["status"]
        )

    def test_a_viewer_that_stops_reading_does_not_hold_up_the_take_back(
        self,
    ) -> None:
        self.driver.streamed_frame = DriverFrame(
            b"\xff\xd8" + bytes(STALLED_FRAME_BYTES) + b"\xff\xd9", 1440, 814
        )
        viewer = self.viewer(self.begin_handoff())
        wait_until(lambda: ("start", self.tab_id) in self.driver.stream_events)
        with open_command_request(
            self.broker.socket_path,
            session="agent",
            request_id="stalled-take-back",
            operation="tab.take_back",
            arguments={},
            timeout=STALLED_TAKE_BACK_SECONDS,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            terminal = receive_message(connection)
        self.assertEqual("taken_back", result_of(terminal)["outcome"])
        viewer.close()

    def test_an_ending_forwards_the_input_already_sent_and_releases_what_is_held(
        self,
    ) -> None:
        viewer = self.viewer(self.begin_handoff({"timeout_ms": 1_000}))
        viewer.receive_frame()
        self.addCleanup(self.driver.forwarding.set)
        self.driver.forwarding.clear()
        viewer.send({"type": "keydown", "key": "Shift"})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        for message in (
            {"type": "text", "text": "ab"},
            {"type": "down", "x": 4, "y": 5, "button": "left", "clicks": 1},
            {"type": "keydown", "key": "c"},
        ):
            viewer.send(message)
        (handed_over,) = self.broker._handoffs.values()
        wait_until(handed_over.handoff.ending.done)
        time.sleep(0.2)
        self.assertFalse(handed_over.returned.done())
        self.driver.forwarding.set()
        self.assertEqual("timed_out", self.take_back()["outcome"])
        point = DriverPoint(4, 5)
        self.assertEqual(
            [
                KeyPress("Shift", True),
                TextEntry("ab"),
                PointerPress(point, PointerButton.LEFT, True),
                KeyPress("c", True),
                KeyPress("c", False),
                KeyPress("Shift", False),
                PointerPress(point, PointerButton.LEFT, False),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )
        self.assertEqual(("stop", self.tab_id), self.driver.stream_events[-1])

    def test_the_tab_returns_even_when_revoking_its_view_fails(self) -> None:
        server = self.broker._handoff_server
        revoke = server.revoke

        async def failing(handoff: Handoff) -> None:
            await revoke(handoff)
            raise OSError("the window could not be restored")

        with mock.patch.object(server, "revoke", failing):
            url = self.begin_handoff()
            self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertTrue(_gone(url))
        self.assertEqual({}, self.broker._handoffs)
        self.assertEqual("succeeded", self.command("page.read")["status"])
        self.assertEqual(
            ["handoff.started", "handoff.taken_back"],
            [row for row, _ in self.journal_rows()],
        )

    def hand_back(self) -> dict[str, object]:
        self.begin_handoff()
        return self.take_back()

    def observed_ref(self, operation: str, arguments: Mapping[str, object]) -> str:
        result = result_of(self.command(operation, arguments))
        if operation == "page.look":
            return str(cast("list[dict[str, object]]", result["refs"])[0]["ref"])
        if operation.startswith("page.find_"):
            return str(cast("list[dict[str, object]]", result["matches"])[0]["ref"])
        found = re.search(r"\[@?(?:ref=)?(e\d+)\]", str(result["content"]))
        assert found is not None, result
        return "@" + found[1]

    def test_a_ref_from_any_observation_after_a_handoff_acts_and_an_older_one_is_stale(
        self,
    ) -> None:
        held = self.observed_ref("page.read", {})
        for operation, arguments in (
            ("page.read", {}),
            ("page.find_label", {"label": "Continue"}),
            ("page.look", {}),
            ("page.snapshot", {"interactive": True}),
        ):
            with self.subTest(operation=operation):
                self.hand_back()
                stale = self.command("page.click", {"ref": held})
                self.assertEqual("stale_ref", error_of(stale)["code"], stale)
                held = self.observed_ref(operation, arguments)
                clicked = self.command("page.click", {"ref": held})
                self.assertEqual("succeeded", clicked["status"], clicked)

    def refused_after_handoff(
        self, operation: str, arguments: Mapping[str, object]
    ) -> bool:
        terminal = self.command(operation, arguments)
        if terminal.get("status") == "succeeded":
            return False
        self.assertEqual(
            "browser_state_changed", error_of(terminal)["code"], (operation, terminal)
        )
        return True

    def test_an_action_without_a_ref_waits_for_a_whole_page_view(self) -> None:
        refless: tuple[tuple[str, dict[str, object]], ...] = (
            ("page.press", {"key": "Enter"}),
            ("page.scroll", {"direction": "down", "pixels": 300}),
            ("page.click", {"at": [10, 10]}),
            ("page.click", {"ref": "@e1", "at": [10, 10]}),
            ("page.reload", {}),
            ("page.back", {}),
            ("page.forward", {}),
        )
        for operation, arguments in (
            ("page.read", {}),
            ("page.snapshot", {}),
            ("page.snapshot", {"interactive": True}),
            ("page.look", {}),
        ):
            with self.subTest(lifted_by=operation, arguments=arguments):
                self.hand_back()
                for refused, refused_arguments in refless:
                    self.assertTrue(
                        self.refused_after_handoff(refused, refused_arguments),
                        refused,
                    )
                found = self.observed_ref("page.find_label", {"label": "Continue"})
                self.assertTrue(self.refused_after_handoff("page.press", {"key": "a"}))
                self.assertFalse(
                    self.refused_after_handoff("page.press", {"ref": found, "key": "a"})
                )
                self.assertTrue(self.refused_after_handoff("page.press", {"key": "a"}))
                for scoped, scoped_arguments in (
                    ("page.read", {"ref": found}),
                    ("page.snapshot", {"ref": found}),
                    ("page.look", {"ref": found}),
                ):
                    self.assertEqual(
                        "succeeded",
                        self.command(scoped, scoped_arguments)["status"],
                    )
                    self.assertTrue(
                        self.refused_after_handoff("page.press", {"key": "a"}), scoped
                    )
                self.assertEqual(
                    "succeeded", self.command(operation, arguments)["status"]
                )
                self.assertFalse(self.refused_after_handoff("page.press", {"key": "a"}))

    def test_open_replaces_a_handed_back_page_without_a_view(self) -> None:
        self.hand_back()
        opened = self.command("page.open", {"url": "https://other.example/"})
        self.assertEqual("succeeded", opened["status"], opened)
        self.assertFalse(self.refused_after_handoff("page.press", {"key": "a"}))

    def test_waiting_for_a_download_needs_no_view_after_a_handoff(self) -> None:
        self.hand_back()
        waited = error_of(
            self.command("page.wait_download", {"download": True, "timeout_ms": 200})
        )
        self.assertEqual(WAIT_TIMEOUT, waited["code"])
        self.assertTrue(self.refused_after_handoff("page.press", {"key": "a"}))

    def test_the_handed_back_tab_names_read_as_the_next_step(self) -> None:
        returned = self.hand_back()
        self.assertEqual(["betake read"], returned["recovery"])
        refused = error_of(self.command("page.press", {"key": "Enter"}))
        self.assertIn("betake read", str(refused["detail"]))
        hint = format_recovery(str(refused["code"]), str(refused["detail"]))
        self.assertEqual("betake read", hint.split("Try:\n  ")[1].splitlines()[0])
        self.assertNotIn("snapshot", hint)
        other_tab = cast("str", result_of(self.command("tab.new"))["tab_id"])
        self.command("tab.select", {"tab_id": self.tab_id})
        started = self.start_handoff({"tab_id": other_tab})
        self.assertEqual(f"betake takeback --tab {other_tab}", started["take_back"])
        self.assertNotIn("recovery", started)
        self.assertEqual(
            [f"betake read --tab {other_tab}"],
            self.take_back({"tab_id": other_tab})["recovery"],
        )

    def test_an_ended_handoffs_token_is_refused_while_another_is_open(
        self,
    ) -> None:
        first_url = self.begin_handoff()
        other_tab = cast("str", result_of(self.command("tab.new"))["tab_id"])
        second_url = self.begin_handoff({"tab_id": other_tab})
        self.assertEqual(
            "taken_back", self.take_back({"tab_id": self.tab_id})["outcome"]
        )
        self.assertEqual(404, http_request(first_url).status)
        self.assertEqual(404, ScriptedViewer.connect(first_url))
        self.assertEqual(200, http_request(second_url).status)
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_the_start_returns_at_once_with_the_link_end_time_and_take_back(
        self,
    ) -> None:
        started = self.start_handoff()
        link = cast("str", started.pop("link"))
        self.assertRegex(link, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "ends_at": "2026-11-14T13:00:00Z",
                "ends": "at 2026-11-14T13:00:00Z, in 60 minutes",
                "viewing": False,
                "next": (
                    "put the link in your reply with what the person must do "
                    "there, then end your turn and wait for their reply in chat; "
                    "take the tab back only after they reply"
                ),
                "take_back": "betake takeback",
            },
            started,
        )
        self.assertEqual(["handoff.started"], [row for row, _ in self.journal_rows()])

    def test_the_default_timeout_is_the_longest_and_a_shorter_one_holds(
        self,
    ) -> None:
        self.assertEqual(HANDOFF_MAX_TIMEOUT_MS, HANDOFF_DEFAULT_TIMEOUT_MS)
        self.assertEqual(60 * 60_000, HANDOFF_DEFAULT_TIMEOUT_MS)
        self.assertEqual("2026-11-14T13:00:00Z", self.start_handoff()["ends_at"])
        self.take_back()
        shorter = self.start_handoff({"timeout_ms": 5 * 60_000})
        self.assertEqual("2026-11-14T12:05:00Z", shorter["ends_at"])
        self.assertEqual("at 2026-11-14T12:05:00Z, in 5 minutes", shorter["ends"])

    def test_a_repeated_start_returns_the_same_handoff_and_starts_nothing(
        self,
    ) -> None:
        first = self.start_handoff({"timeout_ms": 20 * 60_000})
        viewer = self.viewer(cast("str", first["link"]))
        viewer.receive_frame()
        streams = list(self.driver.stream_events)
        again = self.start_handoff({"reason": "Something else", "timeout_ms": 1_000})
        self.assertEqual({**first, "viewing": True, "already_handed_over": True}, again)
        self.assertEqual(streams, self.driver.stream_events)
        self.assertEqual(["handoff.started"], [row for row, _ in self.journal_rows()])
        time.sleep(1.5)
        self.assertEqual("tab_handed_over", error_of(self.command("page.read"))["code"])
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_the_link_appears_only_in_the_start_result(self) -> None:
        started = self.start_handoff()
        token = cast("str", started["link"]).split("/")[-2]
        viewer = self.viewer(cast("str", started["link"]))
        viewer.receive_frame()
        refused = self.command("page.read")
        returned = self.take_back()
        records = [
            self.command("logs.list", {"since_ms": 3_600_000, "full": True}),
            self.command("logs.export", {"since_ms": 3_600_000, "full": True}),
        ]
        for record in (refused, returned, *records):
            self.assertNotIn(token, str(record))
        journal_bytes = b"".join(
            path.read_bytes() for path in (self.root / "journal").iterdir()
        )
        self.assertNotIn(token.encode(), journal_bytes)

    def test_no_viewer_message_or_leaving_the_view_ends_a_handoff(self) -> None:
        url = self.begin_handoff()
        for message in (
            {"type": "done"},
            {"type": "cancel"},
            {"type": "ended", "outcome": "taken_back"},
            {"type": "close"},
        ):
            with self.viewer(url) as viewer:
                viewer.receive_frame()
                viewer.send(message)
                viewer.send({"type": "ping"})
                viewer.receive_message("pong")
        wait_until(lambda: self.driver.stream_events[-1:] == [("stop", self.tab_id)])
        self.assertEqual("tab_handed_over", error_of(self.command("page.read"))["code"])
        self.assertEqual(200, http_request(url).status)
        self.assertEqual(["handoff.started"], [row for row, _ in self.journal_rows()])
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_a_page_that_looks_ordinary_again_ends_nothing(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()

        async def ordinary(_: object) -> PageSignals:
            return PageSignals(
                str(self.driver.url),
                self.driver.title,
                200,
                (),
                (),
                AbckState.ABSENT,
                "Welcome back",
                12,
            )

        self.driver.page_signals = ordinary
        self.driver.current_signals = ordinary
        for step, (page_url, title) in enumerate(ORDINARY_PAGES, start=1):
            self.driver.url = page_url
            self.driver.title = title
            self.running.loop.call_soon_threadsafe(
                self.driver.emit_navigation, self.tab_id, page_url
            )
            self.running.loop.call_soon_threadsafe(
                self.driver.emit_document_changed, self.tab_id
            )
            viewer.send({"type": "history", "direction": "forward"})
            wait_until(lambda step=step: len(self.driver.history_calls) == step)
            viewer.send({"type": "ping"})
            viewer.receive_message("pong")
            refused = error_of(self.command("page.read"))
            self.assertEqual("tab_handed_over", refused["code"])
        self.assertEqual([("start", self.tab_id)], self.driver.stream_events)
        self.assertEqual(200, http_request(url).status)
        self.assertEqual(["handoff.started"], [row for row, _ in self.journal_rows()])
        result = self.take_back()
        self.assertEqual(
            ("taken_back", *ORDINARY_PAGES[-1]),
            (result["outcome"], result["url"], result["title"]),
        )

    def test_the_timeout_ends_a_handoff_no_view_opened_and_take_back_reports_it(
        self,
    ) -> None:
        url = self.begin_handoff({"timeout_ms": 500})
        wait_until(lambda: not _broker_serves(url))
        wait_until(lambda: bool(self.broker._ended_handoffs))
        self.assertTrue(self.refused_after_handoff("page.press", {"key": "a"}))
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "outcome": "timed_out",
                "url": SIGN_IN_URL,
                "title": "Sign in",
                "recovery": ["betake read"],
            },
            self.take_back(),
        )
        gone = error_of(self.command("tab.take_back"))
        self.assertEqual("not_found", gone["code"])
        self.assertEqual(
            ["handoff.started", "handoff.timed_out"],
            [event_type for event_type, _ in self.journal_rows()],
        )
        self.assertTrue(all(workspace for _, workspace in self.journal_rows()))

    def test_a_forgotten_session_drops_the_ended_handoff(self) -> None:
        self.begin_handoff({"timeout_ms": 500})
        wait_until(lambda: bool(self.broker._ended_handoffs))
        (workspace,) = {key.workspace_id for key in self.broker._ended_handoffs}
        self.running.loop.call_soon_threadsafe(
            self.broker._drop_session_state, workspace
        )
        wait_until(lambda: not self.broker._ended_handoffs)
        self.assertEqual("not_found", error_of(self.command("tab.take_back"))["code"])

    def test_take_back_finds_the_sessions_one_handoff_from_another_tab(
        self,
    ) -> None:
        other_tab = cast("str", result_of(self.command("tab.new"))["tab_id"])
        self.start_handoff({"tab_id": self.tab_id})
        self.assertEqual(self.tab_id, self.take_back()["tab_id"])
        missing = error_of(self.command("tab.take_back", {"tab_id": other_tab}))
        self.assertEqual("not_found", missing["code"])

    def test_the_viewers_area_sizes_the_window_until_the_handoff_ends(
        self,
    ) -> None:
        self.driver.room = ROOM
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send(FOLDED)
        wait_until(lambda: len(self.driver.window_sizes) == 1)
        viewer.send({"type": "area", "width": 470, "height": 600})
        viewer.send({"type": "area", "width": 1e9, "height": 600})
        viewer.send({"type": "tap", "x": 1, "y": 1})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        self.assertEqual([(self.tab_id, FOLDED_WINDOW)], self.driver.window_sizes)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(
            [(self.tab_id, FOLDED_WINDOW), (self.tab_id, None)],
            self.driver.window_sizes,
        )

    def test_every_ending_restores_the_normal_window_before_the_result(
        self,
    ) -> None:
        self.driver.room = ROOM

        def resized(arguments: dict[str, object] | None = None) -> None:
            url = self.begin_handoff(arguments)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send(FOLDED)
            wait_until(
                lambda: self.driver.window_sizes[-1:] == [(self.tab_id, FOLDED_WINDOW)]
            )

        restored = [(self.tab_id, FOLDED_WINDOW), (self.tab_id, None)]
        resized()
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(restored, self.driver.window_sizes)

        self.driver.window_sizes.clear()
        resized({"timeout_ms": 2_500})
        wait_until(lambda: self.driver.window_sizes == restored)
        self.assertEqual("timed_out", self.take_back()["outcome"])

        self.driver.window_sizes.clear()
        resized()
        handler = self.driver.page_closed_handler
        assert handler is not None
        self.running.loop.call_soon_threadsafe(handler, self.tab_id)
        wait_until(lambda: self.driver.window_sizes == restored)
        self.assertEqual("closed", self.take_back()["outcome"])

    def test_a_viewer_that_leaves_keeps_the_size_for_a_reconnect(self) -> None:
        self.driver.room = ROOM
        url = self.begin_handoff()
        with self.viewer(url) as first:
            first.receive_frame()
            first.send(FOLDED)
            wait_until(lambda: len(self.driver.window_sizes) == 1)
        wait_until(lambda: ("stop", self.tab_id) in self.driver.stream_events)
        second = self.viewer(url)
        second.receive_frame()
        second.send({"type": "area", "width": 840, "height": 700})
        wait_until(lambda: len(self.driver.window_sizes) == 2)
        self.assertEqual(
            [(self.tab_id, FOLDED_WINDOW), (self.tab_id, WindowSize(840, 760))],
            self.driver.window_sizes,
        )
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual((self.tab_id, None), self.driver.window_sizes[-1])

    def test_broker_shutdown_restores_the_normal_window(self) -> None:
        self.driver.room = ROOM
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send(FOLDED)
        wait_until(lambda: len(self.driver.window_sizes) == 1)
        self._stack.close()
        self.assertEqual(
            [(self.tab_id, FOLDED_WINDOW), (self.tab_id, None)],
            self.driver.window_sizes,
        )

    def test_a_browser_that_keeps_its_window_is_never_resized(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send(FOLDED)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual([], self.driver.window_sizes)

    def test_tab_handed_over_names_the_end_time_and_the_take_back(self) -> None:
        self.start_handoff({"timeout_ms": 30 * 60_000})
        refused = error_of(self.command("page.read"))
        self.assertEqual(
            {
                "code": "tab_handed_over",
                "detail": (
                    f"tab {self.tab_id} is with the person until you take it back, "
                    "or until its timeout ends the handoff at "
                    "2026-11-14T12:30:00Z, in 30 minutes; if you have not yet given "
                    "them its link, run handoff again for it, then end your turn "
                    "and wait for their reply in chat; take the tab back with "
                    "betake takeback only after they reply, and work in another "
                    "tab meanwhile"
                ),
            },
            refused,
        )
        hint = format_recovery(str(refused["code"]), str(refused["detail"]))
        self.assertNotIn("Try:", hint)
        other_tab = cast("str", result_of(self.command("tab.new"))["tab_id"])
        elsewhere = error_of(self.command("page.read", {"tab_id": self.tab_id}))
        self.assertIn(
            f"with betake takeback --tab {self.tab_id} only after they reply",
            str(elsewhere["detail"]),
        )
        self.assertEqual(
            "succeeded", self.command("page.read", {"tab_id": other_tab})["status"]
        )

    def test_other_tabs_and_sessions_keep_working_during_the_handoff(self) -> None:
        url = self.begin_handoff()
        refused = self.command("page.read")
        self.assertEqual("tab_handed_over", error_of(refused)["code"])
        self.assertIn(self.tab_id, str(error_of(refused)["detail"]))
        for operation in ("tab.select", "tab.close"):
            refused = self.command(operation, {"tab_id": self.tab_id})
            self.assertEqual("tab_handed_over", error_of(refused)["code"])
        opened = result_of(self.command("tab.new", {"url": "https://other.example/"}))
        other_tab = cast("str", opened["tab_id"])
        self.assertEqual(
            "succeeded",
            self.command("page.get_url", {"tab_id": other_tab})["status"],
        )
        self.assertEqual(
            "succeeded", self.command("page.read", {"tab_id": other_tab})["status"]
        )
        self.assertEqual(
            "succeeded", self.command("tab.list", session="other-agent")["status"]
        )
        self.assertEqual(
            "succeeded", self.command("page.read", session="other-agent")["status"]
        )
        self.assertEqual([], self.driver.stream_events)
        foreign = error_of(self.command("tab.take_back", session="other-agent"))
        self.assertEqual("not_found", foreign["code"])
        self.assertEqual(200, http_request(url).status)
        self.assertEqual("taken_back", self.take_back()["outcome"])

    def test_a_closed_tab_ends_the_handoff(self) -> None:
        url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        handler = self.driver.page_closed_handler
        assert handler is not None
        self.running.loop.call_soon_threadsafe(handler, self.tab_id)
        self.assertEqual(
            {"type": "ended", "outcome": "closed"}, viewer.receive_message("ended")
        )
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "outcome": "closed",
                "detail": "the tab closed or the browser stopped during the handoff",
                "recovery": ["betake tab list"],
            },
            self.take_back(),
        )
        self.assertEqual(
            ["handoff.started", "handoff.closed"],
            [event_type for event_type, _ in self.journal_rows()],
        )

    def test_reason_and_timeout_are_bounded(self) -> None:
        for arguments in (
            {"reason": ""},
            {"reason": "   "},
            {"reason": "x" * 201},
            {"reason": "ok", "timeout_ms": 3_600_001},
        ):
            with (
                self.subTest(arguments=arguments),
                open_command_request(
                    self.broker.socket_path,
                    session="agent",
                    request_id="bounded",
                    operation="tab.handoff",
                    arguments=arguments,
                ) as connection,
            ):
                refused = receive_message(connection)
                self.assertEqual("protocol_violation", error_of(refused)["code"])
                self.assertRegex(str(error_of(refused)), "REASON|--timeout")
        self.assertEqual([], self.journal_rows())

    def test_the_cli_prints_the_link_at_once_and_takeback_prints_the_tab(
        self,
    ) -> None:
        started = run_cli(
            self.root, ("handoff", "Sign in with your password"), session="agent"
        )
        self.assertEqual(0, started.returncode, started.stderr)
        link = re.search(r"^link: (\S+)$", started.stdout, re.MULTILINE)
        assert link is not None, started.stdout
        self.assertEqual(
            f"tab_id: {self.tab_id}\nlink: {link[1]}\n"
            "ends: at 2026-11-14T13:00:00Z, in 60 minutes\nview open: no\n"
            "Next: put the link in your reply with what the person must do there, "
            "then end your turn and wait for their reply in chat; take the tab "
            "back only after they reply.\n"
            "Only after the person replies: betake takeback\n",
            started.stdout,
        )
        again = run_cli(self.root, ("handoff", "Sign in"), session="agent")
        self.assertEqual(
            "already handed over: this is that handoff; nothing new started\n"
            + started.stdout,
            again.stdout,
        )
        returned = run_cli(self.root, ("takeback",), session="agent")
        self.assertEqual(0, returned.returncode, returned.stderr)
        self.assertEqual(
            f"outcome: taken_back\ntab_id: {self.tab_id}\nurl: {SIGN_IN_URL}\n"
            "title: Sign in\nNext:\n  betake read\n",
            returned.stdout,
        )
        timed_out = run_cli(
            self.root, ("handoff", "Sign in", "--timeout", "500ms"), session="agent"
        )
        self.assertEqual(0, timed_out.returncode, timed_out.stderr)
        wait_until(lambda: not self.broker._handoffs)
        late = run_cli(self.root, ("takeback",), session="agent")
        self.assertTrue(late.stdout.startswith("outcome: timed_out\n"), late.stdout)
        token = link[1].split("/")[-2]
        for output in (returned, timed_out, late):
            self.assertNotIn(token, output.stdout + output.stderr)

    def test_a_handoff_and_its_take_back_leave_a_sites_cooldown_as_it_was(
        self,
    ) -> None:
        def challenge() -> list[tuple[str, int]]:
            async def challenged() -> list[tuple[str, int]]:
                self.broker._pacing.challenged("example.com")
                return cooldowns()

            return asyncio.run_coroutine_threadsafe(
                challenged(), self.running.loop
            ).result(HANG_GUARD_SECONDS)

        def cooldowns() -> list[tuple[str, int]]:
            return [
                (site, breaker.reopens_at)
                for site, breaker in self.broker._pacing.open_cooldowns()
            ]

        before = challenge()
        self.assertEqual(["example.com"], [site for site, _ in before])
        viewer = self.viewer(self.begin_handoff())
        viewer.receive_frame()
        viewer.send({"type": "text", "text": "4821"})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        self.assertEqual(before, cooldowns())
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(before, cooldowns())
        refused = error_of(self.command("page.open", {"url": SIGN_IN_URL}))
        self.assertEqual("site_cooling_down", refused["code"])
        self.assertEqual(before, cooldowns())

    def test_a_take_back_racing_the_timeout_reports_the_timeout_once(self) -> None:
        server = self.broker._handoff_server
        revoke = server.revoke
        revoking = threading.Event()
        released = threading.Event()
        self.addCleanup(released.set)

        async def held(handoff: Handoff) -> None:
            revoking.set()
            await asyncio.to_thread(released.wait, 10)
            await revoke(handoff)

        with mock.patch.object(server, "revoke", held):
            self.begin_handoff({"timeout_ms": 300})
            self.assertTrue(revoking.wait(HANG_GUARD_SECONDS))
            with ThreadPoolExecutor(1) as pool:
                taken_back = pool.submit(self.take_back)
                time.sleep(0.2)
                self.assertFalse(taken_back.done())
                released.set()
                self.assertEqual(
                    "timed_out", taken_back.result(HANG_GUARD_SECONDS)["outcome"]
                )
        self.assertEqual("not_found", error_of(self.command("tab.take_back"))["code"])
        self.assertEqual(
            ["handoff.started", "handoff.timed_out"],
            [row for row, _ in self.journal_rows()],
        )

    def test_challenge_needs_human_suggests_a_handoff(self) -> None:
        self.assertIn(
            "betake handoff REASON",
            format_recovery("challenge_needs_human", "puzzle did not clear"),
        )


if __name__ == "__main__":
    unittest.main()
