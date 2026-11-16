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
import time
import unittest
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.driver import (
    NO_FOCUSED_FIELD,
    DriverAccessibilityNode,
    DriverBox,
    DriverControlMark,
    DriverElementMatch,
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
from betake.handoff import FAST_POINTER_GAP_MS, MAX_PASTE_CHARS, TOKEN_BYTES
from betake.journal import SQLiteJournal
from betake.page_classifier import registrable_site
from betake.protocol.errors import (
    INVALID_TARGET,
    SITE_COOLING_DOWN,
    WAIT_TIMEOUT,
    ProtocolError,
)
from betake.reference import format_recovery
from betake.site_pacing import SiteBreaker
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
    RecordingNotifier,
    ScriptedViewer,
    StreamedFrame,
    authority_of,
    http_request,
    wait_until,
)
from tests.test_look import blank_png

SIGN_IN_URL = "https://accounts.example.com/login"
COOLDOWN_SECONDS = 5.0
ROOM = WindowRoom(WindowSize(1440, 900), WindowSize(0, 86), 1004)
FOLDED = {"type": "area", "width": 475, "height": 605}
FOLDED_WINDOW = WindowSize(600, 840)
VIEWER_A = "0123456789abcdef0123456789abcdef"
VIEWER_B = "fedcba9876543210fedcba9876543210"


def _gone(url: str) -> bool:
    try:
        return http_request(url).status == 404
    except OSError:
        return True


class _Kept(logging.Handler):
    def __init__(self, level: int) -> None:
        super().__init__(level)
        self.records: list[logging.LogRecord] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.records.append(record)


class HandoffBrokerTests(unittest.TestCase):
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
        self.notifier = RecordingNotifier()
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            handoff_notifier=self.notifier,
        )
        self.running = self._stack.enter_context(RunningBroker(self.broker))
        self.tab_id = open_initial_tab(self.broker.socket_path, session="agent")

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

    def begin_handoff(
        self, arguments: dict[str, object] | None = None
    ) -> tuple[socket.socket, str]:
        connection = open_command_request(
            self.broker.socket_path,
            session="agent",
            request_id=f"handoff-{len(self.notifier.notices)}",
            operation="tab.handoff",
            arguments={"reason": "Sign in with your password", **(arguments or {})},
            timeout=15,
        )
        self.addCleanup(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        return connection, self.notifier.wait_for_url(len(self.notifier.notices) + 1)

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

    def test_url_is_loopback_with_a_fresh_long_token_per_handoff(self) -> None:
        connection, url = self.begin_handoff()
        self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
        token = url.split("/")[-2]
        self.assertGreaterEqual(len(token) * 6, 128)
        self.assertGreaterEqual(TOKEN_BYTES * 8, 128)
        self.viewer(url).send({"type": "done"})
        receive_message(connection)
        _, second = self.begin_handoff()
        self.assertNotEqual(token, second.split("/")[-2])

    def test_viewer_page_is_served_only_to_the_token_with_strict_headers(
        self,
    ) -> None:
        _, url = self.begin_handoff()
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
        _, url = self.begin_handoff()
        port = authority_of(url).split(":")[1]
        for host in (
            f"attacker.example:{port}",
            f"localhost:{port}",
            "127.0.0.1",
            f"127.0.0.1:{int(port) + 1}",
        ):
            with self.subTest(host=host):
                self.assertEqual(421, http_request(url, host=host).status)
                self.assertEqual(421, ScriptedViewer.connect(url, host=host))

    def test_websocket_from_another_origin_is_refused(self) -> None:
        _, url = self.begin_handoff()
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
        _, url = self.begin_handoff()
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
        connection, url = self.begin_handoff()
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
        newer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])

    def test_the_same_viewer_resumes_without_being_replaced(self) -> None:
        connection, url = self.begin_handoff()
        earlier = self.viewer(url, VIEWER_A)
        earlier.receive_frame()
        resumed = self.viewer(url, VIEWER_A)
        resumed.receive_message("handoff")
        resumed.receive_frame()
        while (received := earlier.receive()) is not None:
            self.assertNotEqual({"type": "replaced"}, received)
        self.assertNotEqual(4002, earlier.close_code)
        resumed.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])

    def test_a_superseded_viewer_is_refused_without_disturbing_the_current_one(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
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
        newer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])

    def test_a_malformed_viewer_identity_is_refused(self) -> None:
        _, url = self.begin_handoff()
        for viewer in ("short", "A" * 32, "0" * 33, VIEWER_A + "&viewer=" + VIEWER_B):
            with self.subTest(viewer=viewer):
                self.assertEqual(400, ScriptedViewer.connect(url, viewer=viewer))

    def test_a_viewer_returning_after_the_end_finds_the_link_gone(self) -> None:
        _, url = self.begin_handoff()
        viewer = self.viewer(url, VIEWER_A)
        viewer.receive_frame()
        viewer.send({"type": "cancel"})
        self.assertEqual("cancelled", viewer.receive_message("ended")["outcome"])
        wait_until(lambda: _gone(url))
        with contextlib.suppress(OSError):
            self.assertEqual(404, ScriptedViewer.connect(url, viewer=VIEWER_A))

    def test_the_link_opens_the_view_on_loopback_with_no_second_factor(
        self,
    ) -> None:
        _, url = self.begin_handoff()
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
        connection, url = self.begin_handoff()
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
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])

    def test_touch_input_reaches_the_tab_and_the_focused_field_is_reported(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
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
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])

    def test_back_and_forward_traverse_the_tab_and_journal_nothing_new(
        self,
    ) -> None:
        recorded = len(self.journal_types())
        connection, url = self.begin_handoff()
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
        viewer.send({"type": "done"})
        self.assertEqual(
            {"type": "ended", "outcome": "done"}, viewer.receive_message("ended")
        )
        result = result_of(receive_message(connection))
        self.assertEqual(
            ("done", SIGN_IN_URL, "Sign in"),
            (result["outcome"], result["url"], result["title"]),
        )
        self.assertEqual(
            ["handoff.started", "handoff.done"],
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
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send({"type": "history", "direction": "back"})
        wait_until(lambda: len(self.driver.history_calls) == 1)
        viewer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])
        self.assertEqual(((site, cooldown),), self.broker._pacing.open_cooldowns())
        self.assertEqual("succeeded", self.command("page.read")["status"])
        refused = self.command("page.back")
        self.assertEqual(SITE_COOLING_DOWN, error_of(refused)["code"])
        self.assertEqual(1, len(self.driver.history_calls))
        self.assertEqual(((site, cooldown),), self.broker._pacing.open_cooldowns())

    def test_moves_queued_behind_a_slow_forward_go_together_in_order(self) -> None:
        connection, url = self.begin_handoff()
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
            {"type": "done"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        self.assertEqual("succeeded", receive_message(connection)["status"])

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
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_an_aim_still_queued_gives_way_to_the_touch_that_follows_it(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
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
            {"type": "done"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        self.assertEqual("succeeded", receive_message(connection)["status"])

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
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_a_tap_follows_an_aim_that_already_runs(self) -> None:
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        self.driver.forwarding.clear()
        viewer.send({"type": "aim", "x": 10, "y": 20})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        viewer.send({"type": "tap", "x": 10, "y": 20})
        time.sleep(0.2)
        self.driver.forwarding.set()
        wait_until(lambda: len(self.driver.forwarded_inputs) == 2)
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])
        self.assertEqual(
            [PointerAim(DriverPoint(10, 20)), PointerTap(DriverPoint(10, 20))],
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_wheels_queued_behind_a_slow_forward_merge_between_other_input(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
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
            {"type": "done"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        self.assertEqual("succeeded", receive_message(connection)["status"])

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
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        for count in range(1, 6):
            viewer.send({"type": "wheel", "x": 10, "y": 10, "dx": 0, "dy": 48})
            wait_until(lambda sent=count: len(self.driver.forwarded_inputs) == sent)
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])
        self.assertEqual(
            [WheelTurn(DriverPoint(10, 10), DriverPoint(0, 48))] * 5,
            [event for _, event in self.driver.forwarded_inputs],
        )

    def test_a_fill_queued_behind_a_slow_forward_stays_one_input_in_order(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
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
            {"type": "done"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.driver.forwarding.set()
        self.assertEqual("succeeded", receive_message(connection)["status"])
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
        connection, url = self.begin_handoff()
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
            {"type": "done"},
        ):
            viewer.send(message)
        time.sleep(0.2)
        self.driver.forwarding.set()
        self.assertEqual("succeeded", receive_message(connection)["status"])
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
        connection, url = self.begin_handoff()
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
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])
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
        connection, url = self.begin_handoff()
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
        viewer.send({"type": "done"})
        self.assertEqual("succeeded", receive_message(connection)["status"])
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
            connection, url = self.begin_handoff()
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
            self.driver.forward_error = None
            viewer.send({"type": "done"})
            result = receive_message(connection)
            usage = self.command("usage.report", {"since_ms": 86_400_000})
        self.assertEqual("succeeded", result["status"])
        self.assertEqual("succeeded", usage["status"], usage)
        self.assertEqual(
            ["handoff.started", "handoff.done"],
            [event_type for event_type, _ in self.journal_rows()],
        )
        self.assertEqual(
            [False] * 3 + [True] * 3,
            [
                cast("PastedText", event).chord
                for _, event in self.driver.forwarded_inputs
            ],
        )
        stored = b"".join(
            path.read_bytes() for path in self.root.rglob("*") if path.is_file()
        )
        self.assertTrue(stored)
        for form in ("utf-8", "utf-16-le", "utf-16-be"):
            self.assertNotIn(marker.encode(form), stored)
        formatter = logging.Formatter()
        for written in (
            json.dumps(result),
            json.dumps(usage),
            errors.getvalue(),
            repr(self.notifier.notices),
            *(formatter.format(record) for record in records),
        ):
            self.assertNotIn(marker, written)

    def test_done_returns_the_tab_with_stale_refs_and_kills_the_token(
        self,
    ) -> None:
        snapshot = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e1]", str(snapshot["content"]))
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send({"type": "done"})
        self.assertEqual(
            {"type": "ended", "outcome": "done"}, viewer.receive_message("ended")
        )
        terminal = receive_message(connection)
        self.assertEqual("succeeded", terminal["status"], terminal)
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "outcome": "done",
                "url": SIGN_IN_URL,
                "title": "Sign in",
                "recovery": ["betake read"],
            },
            result_of(terminal),
        )
        self.assertNotIn(url.split("/")[-2], str(terminal))
        self.assertTrue(self.notifier.withdrawn.wait(5))
        with self.assertRaises(OSError):
            http_request(url)
        stale = self.command("page.click", {"ref": "@e1"})
        self.assertEqual("stale_ref", error_of(stale)["code"], stale)
        fresh = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e2]", str(fresh["content"]))
        self.assertEqual(
            "succeeded", self.command("page.click", {"ref": "@e2"})["status"]
        )

    def hand_back(self) -> dict[str, object]:
        connection, url = self.begin_handoff()
        self.viewer(url).send({"type": "done"})
        return result_of(receive_message(connection))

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
        connection, url = self.begin_handoff({"tab_id": other_tab})
        self.viewer(url).send({"type": "done"})
        self.assertEqual(
            [f"betake read --tab {other_tab}"],
            result_of(receive_message(connection))["recovery"],
        )

    def test_an_ended_handoffs_token_is_refused_while_another_is_open(
        self,
    ) -> None:
        first, first_url = self.begin_handoff()
        other_tab = cast("str", result_of(self.command("tab.new"))["tab_id"])
        second, second_url = self.begin_handoff({"tab_id": other_tab})
        self.viewer(first_url).send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(first))["outcome"])
        self.assertEqual(404, http_request(first_url).status)
        self.assertEqual(404, ScriptedViewer.connect(first_url))
        self.assertEqual(200, http_request(second_url).status)
        self.viewer(second_url).send({"type": "cancel"})
        self.assertEqual("cancelled", result_of(receive_message(second))["outcome"])

    def test_cancel_and_timeout_end_the_handoff_with_their_outcome(self) -> None:
        connection, url = self.begin_handoff()
        self.viewer(url).send({"type": "cancel"})
        self.assertEqual("cancelled", result_of(receive_message(connection))["outcome"])
        connection, url = self.begin_handoff({"timeout_ms": 2_500})
        self.assertEqual("timed_out", result_of(receive_message(connection))["outcome"])
        self.assertFalse(self.broker_serves(url))
        self.assertEqual(
            [
                "handoff.started",
                "handoff.cancelled",
                "handoff.started",
                "handoff.timed_out",
            ],
            [event_type for event_type, _ in self.journal_rows()],
        )
        self.assertTrue(all(workspace for _, workspace in self.journal_rows()))
        journal_bytes = b"".join(
            path.read_bytes() for path in (self.root / "journal").iterdir()
        )
        for notice in self.notifier.notices:
            self.assertNotIn(notice.url.split("/")[-2].encode(), journal_bytes)

    def test_the_viewers_area_sizes_the_window_until_the_handoff_ends(
        self,
    ) -> None:
        self.driver.room = ROOM
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send(FOLDED)
        wait_until(lambda: len(self.driver.window_sizes) == 1)
        viewer.send({"type": "area", "width": 470, "height": 600})
        viewer.send({"type": "area", "width": 1e9, "height": 600})
        viewer.send({"type": "tap", "x": 1, "y": 1})
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        self.assertEqual([(self.tab_id, FOLDED_WINDOW)], self.driver.window_sizes)
        viewer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])
        self.assertEqual(
            [(self.tab_id, FOLDED_WINDOW), (self.tab_id, None)],
            self.driver.window_sizes,
        )

    def test_every_ending_restores_the_normal_window_before_the_result(
        self,
    ) -> None:
        self.driver.room = ROOM

        def resized(arguments: dict[str, object] | None = None) -> socket.socket:
            connection, url = self.begin_handoff(arguments)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send(FOLDED)
            wait_until(
                lambda: self.driver.window_sizes[-1:] == [(self.tab_id, FOLDED_WINDOW)]
            )
            return connection

        restored = [(self.tab_id, FOLDED_WINDOW), (self.tab_id, None)]
        connection = resized()
        self.viewer(self.notifier.notices[-1].url).send({"type": "cancel"})
        self.assertEqual("cancelled", result_of(receive_message(connection))["outcome"])
        self.assertEqual(restored, self.driver.window_sizes)

        self.driver.window_sizes.clear()
        connection = resized({"timeout_ms": 2_500})
        self.assertEqual("timed_out", result_of(receive_message(connection))["outcome"])
        self.assertEqual(restored, self.driver.window_sizes)

        self.driver.window_sizes.clear()
        connection = resized()
        handler = self.driver.page_closed_handler
        assert handler is not None
        self.running.loop.call_soon_threadsafe(handler, self.tab_id)
        self.assertEqual(
            "browser_state_changed", error_of(receive_message(connection))["code"]
        )
        self.assertEqual(restored, self.driver.window_sizes)

    def test_a_viewer_that_leaves_keeps_the_size_for_a_reconnect(self) -> None:
        self.driver.room = ROOM
        connection, url = self.begin_handoff()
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
        second.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])
        self.assertEqual((self.tab_id, None), self.driver.window_sizes[-1])

    def test_broker_shutdown_restores_the_normal_window(self) -> None:
        self.driver.room = ROOM
        _, url = self.begin_handoff()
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
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        viewer.send(FOLDED)
        viewer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])
        self.assertEqual([], self.driver.window_sizes)

    def broker_serves(self, url: str) -> bool:
        try:
            http_request(url)
        except OSError:
            return False
        return True

    def test_other_tabs_and_sessions_keep_working_during_the_handoff(self) -> None:
        connection, _ = self.begin_handoff()
        refused = self.command("page.read")
        self.assertEqual("tab_handed_over", error_of(refused)["code"])
        self.assertIn(self.tab_id, str(error_of(refused)["detail"]))
        again = self.command("tab.handoff", {"reason": "again"})
        self.assertEqual("tab_handed_over", error_of(again)["code"])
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
        viewer = self.viewer(self.notifier.notices[-1].url)
        viewer.send({"type": "done"})
        self.assertEqual("done", result_of(receive_message(connection))["outcome"])

    def test_a_closed_tab_ends_the_handoff(self) -> None:
        connection, url = self.begin_handoff()
        viewer = self.viewer(url)
        viewer.receive_frame()
        handler = self.driver.page_closed_handler
        assert handler is not None
        self.running.loop.call_soon_threadsafe(handler, self.tab_id)
        self.assertEqual(
            {"type": "ended", "outcome": "closed"}, viewer.receive_message("ended")
        )
        terminal = receive_message(connection)
        self.assertEqual("browser_state_changed", error_of(terminal)["code"])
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
        self.assertEqual([], self.notifier.notices)

    def test_the_cli_waits_for_the_user_and_prints_the_returned_tab(self) -> None:
        with ThreadPoolExecutor(1) as pool:
            done = pool.submit(
                run_cli,
                self.root,
                ("handoff", "Sign in with your password"),
                session="agent",
            )
            self.viewer(self.notifier.wait_for_url()).send({"type": "done"})
            completed = done.result()
            timed_out = pool.submit(
                run_cli,
                self.root,
                ("handoff", "Sign in", "--timeout", "3s"),
                session="agent",
            ).result()
        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(
            f"outcome: done\ntab_id: {self.tab_id}\nurl: {SIGN_IN_URL}\n"
            "title: Sign in\nNext:\n  betake read\n",
            completed.stdout,
        )
        self.assertEqual(0, timed_out.returncode, timed_out.stderr)
        self.assertTrue(timed_out.stdout.startswith("outcome: timed_out\n"))
        for notice in self.notifier.notices:
            token = notice.url.split("/")[-2]
            self.assertNotIn(token, completed.stdout + completed.stderr)
            self.assertNotIn(token, timed_out.stdout + timed_out.stderr)

    def test_challenge_needs_human_suggests_a_handoff(self) -> None:
        self.assertIn(
            "betake handoff REASON",
            format_recovery("challenge_needs_human", "puzzle did not clear"),
        )


if __name__ == "__main__":
    unittest.main()
