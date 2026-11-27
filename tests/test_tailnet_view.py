from __future__ import annotations

import asyncio
import itertools
import json
import subprocess
import sys
import tempfile
import time
import unittest
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from typing import cast
from unittest import mock

from betake.broker import Broker
from betake.driver import (
    MIN_ENCODED_BITRATE,
    DriverPoint,
    EncodedMessage,
    HistoryDirection,
    KeyPress,
    LoadState,
    PointerAim,
    TextEntry,
    WindowRoom,
    WindowSize,
)
from betake.firefox_channel import (
    BinaryFrame,
    FrameDecoder,
    MessageFrame,
    encode_binary,
    encode_message,
)
from betake.handoff import Handoff, ViewEntry
from betake.journal import SQLiteJournal
from betake.tailnet_node import NodeState
from betake.tailnet_view import (
    BitrateCaps,
    HelperRefusedError,
    HelperSpawner,
    TailnetView,
    helper_spawner,
)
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
from tests.hang_guard import HANG_GUARD_SECONDS, wait_until
from tests.tailnet_helper_support import (
    HOST,
    FakeHelper,
    InProcessHelpers,
    RecordedSpawns,
    serving,
)

GOLDEN_FRAMES = (
    Path(__file__).resolve().parents[1] / "tailnet/internal/pipe/testdata/frames.json"
)
RUST_GOLDEN_FRAMES = (
    Path(__file__).resolve().parents[1] / "fixtures/tailnet/frames.json"
)
CAPS = BitrateCaps(150_000, 2_500_000, 8_000_000)
SIGN_IN_URL = "https://accounts.example.com/login"
ROOM = WindowRoom(WindowSize(1440, 900), WindowSize(0, 86), 1004)


class GoldenFrameTests(unittest.TestCase):
    def test_broker_frames_match_the_helpers_golden_frames(self) -> None:
        self.assertEqual(GOLDEN_FRAMES.read_bytes(), RUST_GOLDEN_FRAMES.read_bytes())
        for golden in json.loads(GOLDEN_FRAMES.read_text()):
            with self.subTest(type=golden["header"]["type"]):
                header = golden["header"]
                if golden["binary"]:
                    payload = bytes.fromhex(golden["payload_hex"])
                    encoded = encode_binary(header, payload)
                    expected: MessageFrame | BinaryFrame = BinaryFrame(header, payload)
                else:
                    encoded = encode_message(header)
                    expected = MessageFrame(header)
                self.assertEqual(golden["frame_hex"], encoded.hex())
                self.assertEqual([expected], FrameDecoder().feed(encoded))


class TailnetBrokerCase(unittest.TestCase):
    request_ids = itertools.count()
    helpers_class: type[InProcessHelpers] = InProcessHelpers

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self._stack.enter_context(
            mock.patch.object(tempfile, "tempdir", str(self.root))
        )
        self.driver = FakeDriver(url=SIGN_IN_URL)
        self.driver.title = "Sign in"
        self.helpers = self.helpers_class()
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            person_active_seconds=0.0,
            handoff_view=(view := TailnetView(self.driver, self.spawner(), CAPS)),
        )
        self.running = self._stack.enter_context(RunningBroker(self.broker))
        self.helper = self.helpers.next()
        self.addCleanup(self.helper.close)
        wait_until(lambda: view.serving)
        self.tab_id = open_initial_tab(self.broker.socket_path, session="agent")

    def spawner(self) -> HelperSpawner:
        return self.helpers.spawn

    def tearDown(self) -> None:
        self._stack.close()

    def command(
        self, operation: str, arguments: Mapping[str, object] | None = None
    ) -> dict[str, object]:
        with open_command_request(
            self.broker.socket_path,
            session="agent",
            request_id=f"{operation}-{next(self.request_ids)}",
            operation=operation,
            arguments=arguments or {},
            timeout=HANG_GUARD_SECONDS,
        ) as connection:
            first = receive_message(connection)
            if first["type"] != "accepted":
                return first
            return receive_message(connection)

    def begin_handoff(
        self, arguments: Mapping[str, object] | None = None
    ) -> tuple[FakeHelper, Mapping[str, object]]:
        with ThreadPoolExecutor(1) as pool:
            started = pool.submit(
                self.command,
                "tab.handoff",
                {"reason": "Sign in with your password", **(arguments or {})},
            )
            helper = self.helper
            opening = helper.expect_message("open")
            link = f"https://{HOST}/h/{opening['handoff']}/"
            helper.send({"type": "opened", "handoff": opening["handoff"], "link": link})
            self.assertEqual(link, result_of(started.result())["link"])
        return helper, opening

    def take_back(self) -> dict[str, object]:
        terminal = self.command("tab.take_back")
        self.assertEqual("succeeded", terminal.get("status"), terminal)
        return result_of(terminal)

    def stored_files(self) -> list[bytes]:
        return [path.read_bytes() for path in self.root.rglob("*") if path.is_file()]


class TailnetHandoffTests(TailnetBrokerCase):
    def assert_in_no_stored_file(self, *payloads: bytes) -> None:
        stored = self.stored_files()
        self.assertTrue(stored)
        for payload in payloads:
            for content in stored:
                self.assertNotIn(payload, content)

    def test_open_carries_the_handoff_and_the_bitrate_caps(self) -> None:
        helper, opening = self.begin_handoff()
        self.assertEqual(
            {
                "type": "open",
                "site": "example.com",
                "reason": "Sign in with your password",
                "path_points": 128,
                "profile": "constrained-baseline",
                "caps": {"min": 150_000, "initial": 2_500_000, "max": 8_000_000},
            },
            {
                key: opening[key]
                for key in opening
                if key not in {"handoff", "named_keys"}
            },
        )
        self.assertRegex(str(opening["handoff"]), r"^[A-Za-z0-9_-]{43}$")
        self.assertIn("Enter", cast("list[str]", opening["named_keys"]))
        helper.send(input_message(opening, {"type": "cancel"}))
        helper.send(input_message(opening, {"type": "done"}))
        self.assertEqual("tab_handed_over", error_of(self.command("page.read"))["code"])
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual("taken_back", helper.expect_message("close")["outcome"])

    def test_fallback_reaches_the_agent_result_and_input_arrives_in_order(
        self,
    ) -> None:
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "fallback", "handoff": token, "reason": "no_candidates"})
        helper.send({"type": "viewer", "handoff": token, "transport": "websocket"})
        media = helper.expect_media()
        frame = self.driver.streamed_frame
        self.assertEqual(
            {
                "type": "media",
                "handoff": token,
                "media": {
                    "type": "frame",
                    "codec": "jpeg",
                    "width": frame.width,
                    "height": frame.height,
                },
            },
            media.header,
        )
        self.assertEqual(frame.jpeg, media.payload)
        for message in (
            {"type": "aim", "x": 3, "y": 4.5},
            {"type": "aim", "x": -1, "y": 4},
            {"type": "keydown", "key": "Enter"},
            {"type": "keydown", "key": "NotAKey"},
            {"type": "text", "text": "hunter2"},
            {"type": "text", "text": "line\nbreak"},
            {"type": "keyup", "key": "Enter"},
            {"type": "done"},
        ):
            helper.send(input_message(opening, message))
        wait_until(lambda: len(self.driver.forwarded_inputs) == 4)
        repeated = result_of(
            self.command("tab.handoff", {"reason": "Sign in with your password"})
        )
        self.assertEqual(f"https://{HOST}/h/{token}/", repeated["link"])
        self.assertEqual(True, repeated["already_handed_over"])
        self.assertEqual(True, repeated["viewing"])
        self.assertEqual("no_candidates", repeated["view_fallback"])
        result = self.take_back()
        self.assert_in_no_stored_file(frame.jpeg)
        self.assertEqual("taken_back", result["outcome"])
        self.assertEqual("no_candidates", result["view_fallback"])
        self.assertIn("browser blocks WebRTC", str(result["view_fallback_detail"]))
        self.assertTrue(
            str(result["view_fallback_detail"]).endswith(
                "the next time they open a handoff link"
            )
        )
        self.assertTrue(
            str(repeated["view_fallback_detail"]).endswith("once they reload the link")
        )
        self.assertEqual(
            [
                (self.tab_id, PointerAim(DriverPoint(3, 4.5))),
                (self.tab_id, KeyPress("Enter", True)),
                (self.tab_id, TextEntry("hunter2")),
                (self.tab_id, KeyPress("Enter", False)),
            ],
            self.driver.forwarded_inputs,
        )
        self.assertEqual("taken_back", helper.expect_message("close")["outcome"])
        self._stack.close()
        helper.drain()
        self.assertEqual(
            [("start", self.tab_id), ("stop", self.tab_id)], self.driver.stream_events
        )
        for sent in helper.received:
            header = sent.message if isinstance(sent, MessageFrame) else sent.header
            self.assertNotIn("no_candidates", json.dumps(header))

    def test_the_agent_hears_of_a_fallback_while_the_link_still_works(self) -> None:
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "fallback", "handoff": token, "reason": "no_candidates"})
        (handed_over,) = self.broker._handoffs.values()
        wait_until(lambda: handed_over.handoff.view_fallback is not None)
        listed = self.command("tab.list")
        self.assertEqual("succeeded", listed["status"], listed)
        self.assertEqual(
            [
                {
                    "code": "handoff_view_fell_back",
                    "detail": (
                        f"tab {self.tab_id}: the view fell back to frames over its "
                        "WebSocket because the person's browser blocks WebRTC; tell "
                        "them that allowing WebRTC in that browser, in its settings "
                        "or an extension that blocks it, makes the view sharper and "
                        "quicker once they reload the link"
                    ),
                }
            ],
            listed["warnings"],
        )
        self.assertNotIn("warnings", self.command("tab.list"))
        refused = error_of(self.command("page.read"))
        self.assertTrue(
            str(refused["detail"]).endswith("once they reload the link"), refused
        )
        self.assertFalse(handed_over.handoff.ending.done())
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual("taken_back", helper.expect_message("close")["outcome"])

    def test_an_ending_forwards_the_input_already_sent_and_releases_what_is_held(
        self,
    ) -> None:
        helper, opening = self.begin_handoff({"timeout_ms": 1_000})
        token = opening["handoff"]
        helper.send({"type": "viewer", "handoff": token, "transport": "websocket"})
        helper.expect_media()
        self.addCleanup(self.driver.forwarding.set)
        self.driver.forwarding.clear()
        helper.send(input_message(opening, {"type": "keydown", "key": "Shift"}))
        wait_until(lambda: len(self.driver.forwarded_inputs) == 1)
        helper.send(input_message(opening, {"type": "text", "text": "ab"}))
        helper.send(input_message(opening, {"type": "keydown", "key": "c"}))
        wait_until(lambda: self.queued(token) == 2)
        self.assertEqual("timed_out", helper.expect_message("close")["outcome"])
        time.sleep(0.2)
        self.assertEqual(1, len(self.driver.forwarded_inputs))
        self.driver.forwarding.set()
        self.assertEqual("timed_out", self.take_back()["outcome"])
        self.assertEqual(
            [
                KeyPress("Shift", True),
                TextEntry("ab"),
                KeyPress("c", True),
                KeyPress("c", False),
                KeyPress("Shift", False),
            ],
            [event for _, event in self.driver.forwarded_inputs],
        )
        self.assertEqual(("stop", self.tab_id), self.driver.stream_events[-1])

    def queued(self, token: object) -> int:
        view = cast("TailnetView", self.broker._handoff_server)
        viewing = view._viewings.get(str(token))
        return 0 if viewing is None else viewing.pending.qsize()

    def test_webrtc_viewer_gets_encoded_units_and_drives_the_encoder(self) -> None:
        unit = EncodedMessage(
            {"type": "frame", "codec": "h264", "composite": 1, "key": True},
            b"\x00\x00\x00\x01\x67unit",
        )
        self.driver.encoded_messages = [unit]
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "viewer", "handoff": token, "transport": "webrtc"})
        media = helper.expect_media()
        self.assertEqual(
            {"type": "media", "handoff": token, "media": dict(unit.header)},
            media.header,
        )
        self.assertEqual(unit.payload, media.payload)
        self.assertEqual(
            [(self.tab_id, "h264", "constrained-baseline", CAPS.initial)],
            self.driver.encoded_requests,
        )
        helper.send({"type": "keyframe", "handoff": token})
        helper.send({"type": "bitrate", "handoff": token, "bitrate": 900_000})
        helper.send({"type": "bitrate", "handoff": token, "bitrate": True})
        helper.send({"type": "frame_rate", "handoff": token, "max_fps": 15})
        helper.send({"type": "frame_rate", "handoff": token, "max_fps": 0})
        helper.send({"type": "frame_rate", "handoff": token, "max_fps": "15"})
        helper.send({"type": "viewer_gone", "handoff": token})
        wait_until(lambda: len(self.driver.stream_controls) == 3)
        result = self.take_back()
        self.assertEqual("taken_back", result["outcome"])
        self.assertNotIn("view_fallback", result)
        self.assertEqual(
            [
                (self.tab_id, None, None, True),
                (self.tab_id, 900_000, None, False),
                (self.tab_id, None, 15, False),
            ],
            self.driver.stream_controls,
        )
        self.assertEqual(
            [("encoded-start", self.tab_id), ("encoded-stop", self.tab_id)],
            self.driver.stream_events,
        )
        self.assert_in_no_stored_file(unit.payload)

    def test_a_viewer_that_comes_back_gets_a_fresh_stream_and_the_handoff_runs_on(
        self,
    ) -> None:
        unit = EncodedMessage(
            {"type": "frame", "codec": "h264", "composite": 1, "key": True},
            b"\x00\x00\x00\x01\x65key",
        )
        self.driver.encoded_messages = [unit]
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "viewer", "handoff": token, "transport": "webrtc"})
        self.assertEqual(unit.payload, helper.expect_media().payload)
        helper.send({"type": "viewer_gone", "handoff": token})
        wait_until(lambda: ("encoded-stop", self.tab_id) in self.driver.stream_events)
        helper.send(input_message(opening, {"type": "keydown", "key": "a"}))
        helper.send({"type": "viewer", "handoff": token, "transport": "webrtc"})
        self.assertEqual(unit.payload, helper.expect_media().payload)
        helper.send({"type": "keyframe", "handoff": token})
        wait_until(
            lambda: (self.tab_id, None, None, True) in self.driver.stream_controls
        )
        helper.send(input_message(opening, {"type": "keyup", "key": "a"}))
        wait_until(lambda: len(self.driver.forwarded_inputs) == 2)
        self.assertEqual(
            [(self.tab_id, KeyPress("a", True)), (self.tab_id, KeyPress("a", False))],
            self.driver.forwarded_inputs,
        )
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(
            [
                ("encoded-start", self.tab_id),
                ("encoded-stop", self.tab_id),
                ("encoded-start", self.tab_id),
                ("encoded-stop", self.tab_id),
            ],
            self.driver.stream_events,
        )

    def test_back_and_forward_from_the_viewer_traverse_the_handed_over_tab(
        self,
    ) -> None:
        helper, opening = self.begin_handoff()
        for message in (
            {"type": "history", "direction": "back"},
            {"type": "history", "direction": "up"},
            {"type": "history", "direction": "forward"},
            {"type": "keydown", "key": "a"},
        ):
            helper.send(input_message(opening, message))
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
            ("taken_back", SIGN_IN_URL, "Sign in"),
            (result["outcome"], result["url"], result["title"]),
        )
        self.assertEqual("taken_back", helper.expect_message("close")["outcome"])

    def test_a_browser_without_h264_moves_the_viewer_to_frames_and_tells_the_agent(
        self,
    ) -> None:
        self.driver.encodes = False
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "viewer", "handoff": token, "transport": "webrtc"})
        self.assertEqual(
            {"type": "fallback", "handoff": token, "reason": "no_h264"},
            helper.expect_message("fallback"),
        )
        helper.send({"type": "fallback", "handoff": token, "reason": "no_h264"})
        helper.send({"type": "viewer", "handoff": token, "transport": "websocket"})
        media = helper.expect_media()
        self.assertEqual(
            "jpeg", cast("Mapping[str, object]", media.header["media"])["codec"]
        )
        result = self.take_back()
        self.assertEqual("taken_back", result["outcome"])
        self.assertEqual("no_h264", result["view_fallback"])
        self.assertIn("nothing in the person's", str(result["view_fallback_detail"]))
        self.assertEqual([], self.driver.encoded_requests)

    def test_the_cli_prints_the_fallback_for_the_agent(self) -> None:
        with ThreadPoolExecutor(1) as pool:
            started = pool.submit(
                run_cli,
                self.root,
                ("handoff", "Sign in with your password"),
                session="agent",
            )
            helper = self.helper
            opening = helper.expect_message("open")
            token = opening["handoff"]
            helper.send(
                {
                    "type": "opened",
                    "handoff": token,
                    "link": f"https://{HOST}/h/{token}/",
                }
            )
            self.assertEqual(0, started.result().returncode, started.result().stderr)
        helper.send({"type": "fallback", "handoff": token, "reason": "ice_timeout"})
        wait_until(lambda: "view_fallback" in self.repeated_start())
        completed = run_cli(self.root, ("takeback",), session="agent")
        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(
            f"outcome: taken_back\ntab_id: {self.tab_id}\nurl: {SIGN_IN_URL}\n"
            "title: Sign in\nview_fallback: the view fell back to frames over its "
            "WebSocket because the person's browser could not connect over WebRTC "
            "in time, as when a browser setting, extension, firewall or VPN blocks "
            "it; tell them that allowing WebRTC in that browser, in its settings "
            "or an extension that blocks it, makes the view sharper and quicker "
            "the next time they open a handoff link\nNext:\n  betake read\n",
            completed.stdout,
        )
        self.assertNotIn(str(token), completed.stdout + completed.stderr)

    def repeated_start(self) -> Mapping[str, object]:
        return result_of(
            self.command("tab.handoff", {"reason": "Sign in with your password"})
        )

    def test_the_viewers_reported_area_sizes_the_window_until_the_end(
        self,
    ) -> None:
        self.driver.room = ROOM
        helper, opening = self.begin_handoff()
        token = opening["handoff"]
        helper.send({"type": "viewer", "handoff": token, "transport": "webrtc"})
        helper.send(report_message(opening, {"type": "area", "width": 475}))
        helper.send(
            input_message(opening, {"type": "area", "width": 475, "height": 605})
        )
        helper.send(
            report_message(opening, {"type": "area", "width": 475, "height": 605})
        )
        wait_until(lambda: len(self.driver.window_sizes) == 1)
        helper.send({"type": "viewer_gone", "handoff": token})
        helper.send({"type": "viewer", "handoff": token, "transport": "websocket"})
        helper.send(
            report_message(opening, {"type": "area", "width": 840, "height": 700})
        )
        wait_until(lambda: len(self.driver.window_sizes) == 2)
        self.assertEqual("taken_back", self.take_back()["outcome"])
        self.assertEqual(
            [
                (self.tab_id, WindowSize(600, 840)),
                (self.tab_id, WindowSize(840, 760)),
                (self.tab_id, None),
            ],
            self.driver.window_sizes,
        )
        self.assertEqual([], self.driver.forwarded_inputs)

    def test_broker_shutdown_restores_the_normal_window(self) -> None:
        self.driver.room = ROOM
        helper, opening = self.begin_handoff()
        helper.send(
            {"type": "viewer", "handoff": opening["handoff"], "transport": "webrtc"}
        )
        helper.send(
            report_message(opening, {"type": "area", "width": 475, "height": 605})
        )
        wait_until(lambda: len(self.driver.window_sizes) == 1)
        self._stack.close()
        self.assertEqual(
            [(self.tab_id, WindowSize(600, 840)), (self.tab_id, None)],
            self.driver.window_sizes,
        )

    def test_helper_messages_for_another_handoff_are_ignored(self) -> None:
        helper, opening = self.begin_handoff()
        helper.send({"type": "fallback", "handoff": "other", "reason": "ice_timeout"})
        helper.send({"type": "input", "handoff": "other", "message": '{"type":"done"}'})
        helper.send({"type": "fallback", "handoff": opening["handoff"], "reason": "x"})
        helper.send(input_message(opening, {"type": "done"}))
        result = self.take_back()
        self.assertEqual("taken_back", result["outcome"])
        self.assertNotIn("view_fallback", result)
        self.assertEqual([], self.driver.forwarded_inputs)


class TailnetHandoffCredentialTests(TailnetBrokerCase):
    helpers_class = RecordedSpawns

    def spawner(self) -> HelperSpawner:
        self._stack.enter_context(
            mock.patch.object(
                asyncio,
                "create_subprocess_exec",
                cast("RecordedSpawns", self.helpers).create_subprocess_exec,
            )
        )
        return helper_spawner(["betake-tailnet", "serve"])

    def test_the_link_token_is_in_no_journal_log_or_helper_argument(self) -> None:
        helper, opening = self.begin_handoff()
        token = str(opening["handoff"])
        helper.send({"type": "viewer", "handoff": token, "transport": "websocket"})
        helper.expect_media()
        self.take_back()
        logs = [
            self.command("logs.list", {"since_ms": 3_600_000, "full": True}),
            self.command("logs.export", {"since_ms": 3_600_000, "full": True}),
        ]
        for record in logs:
            self.assertEqual("succeeded", record["status"], record)
            self.assertNotIn(token, str(record))
        stored = self.stored_files()
        self.assertTrue(stored)
        for content in stored:
            self.assertNotIn(token.encode(), content)
        commands = cast("RecordedSpawns", self.helpers).commands
        self.assertEqual(1, len(commands))
        for command, options in commands:
            self.assertEqual("betake-tailnet", command[0])
            self.assertEqual(
                [subprocess.DEVNULL] * 3,
                [options[stream] for stream in ("stdin", "stdout", "stderr")],
            )
            for argument in command:
                self.assertNotIn(token, argument)


def input_message(
    opening: Mapping[str, object], message: Mapping[str, object]
) -> dict[str, object]:
    return {
        "type": "input",
        "handoff": opening["handoff"],
        "message": json.dumps(message, separators=(",", ":")),
    }


def report_message(
    opening: Mapping[str, object], message: Mapping[str, object]
) -> dict[str, object]:
    return {**input_message(opening, message), "type": "report"}


class TailnetViewTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_helper_outlives_refused_and_ended_handoffs(self) -> None:
        helpers = InProcessHelpers()
        view = TailnetView(FakeDriver(), helpers.spawn, CAPS)
        view.start()
        helper = await asyncio.to_thread(helpers.next)
        self.addCleanup(helper.close)
        await serving(view)
        refused = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(view.admit(refused))
        opening = await asyncio.to_thread(helper.expect_message, "open")
        self.assertEqual(refused.name, opening["handoff"])
        helper.send(
            {"type": "refused", "handoff": opening["handoff"], "detail": "no profile"}
        )
        with self.assertRaisesRegex(HelperRefusedError, "no profile"):
            await admitted
        self.assertFalse(view.viewing(refused))
        await view.revoke(refused)
        self.assertTrue(view.serving)

        ended = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(view.admit(ended))
        opening = await asyncio.to_thread(helper.expect_message, "open")
        link = f"https://{HOST}/h/{opening['handoff']}/"
        helper.send({"type": "opened", "handoff": opening["handoff"], "link": link})
        self.assertEqual(link, await admitted)
        self.assertEqual(ViewEntry(link, None), view.entry(ended))
        await view.revoke(ended)
        self.assertEqual(
            "close", (await asyncio.to_thread(helper.expect_message, "close"))["type"]
        )
        self.assertTrue(view.serving)
        self.assertTrue(helpers.started.empty())

        await view.close()
        self.assertFalse(view.serving)
        self.assertIsNone(await asyncio.to_thread(helper.next))

    async def test_caps_must_be_ordered(self) -> None:
        for minimum, initial, maximum in (
            (0, 1, 2),
            (MIN_ENCODED_BITRATE - 1, 200_000, 300_000),
            (300_000, 200_000, 400_000),
            (150_000, 500_000, 400_000),
        ):
            with (
                self.subTest(caps=(minimum, initial, maximum)),
                self.assertRaises(ValueError),
            ):
                BitrateCaps(minimum, initial, maximum)

    async def test_spawned_helper_reads_the_inherited_pipe_until_the_broker_closes(
        self,
    ) -> None:
        script = (
            "import os, struct, sys\n"
            "fd = int(sys.argv[sys.argv.index('-pipe-fd') + 1])\n"
            "for body in (\n"
            '    b\'{"type":"node","state":"running","tagged":false}\',\n'
            '    b\'{"type":"ready","host":"' + HOST + "\"}',\n"
            "):\n"
            "    os.write(fd, struct.pack('!IB', len(body), 1) + body)\n"
            "while os.read(fd, 65536):\n"
            "    pass\n"
        )
        view = TailnetView(
            FakeDriver(),
            helper_spawner([sys.executable, "-I", "-c", script, "serve"]),
            CAPS,
        )
        view.start()
        await serving(view)
        self.assertEqual(HOST, view.host)
        self.assertEqual(NodeState.RUNNING, view.report.state)
        await view.close()
        self.assertFalse(view.serving)


if __name__ == "__main__":
    unittest.main()
