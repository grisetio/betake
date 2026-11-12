from __future__ import annotations

import asyncio
import itertools
import json
import queue
import socket
import sys
import tempfile
import unittest
from collections.abc import Mapping
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from typing import cast

from live_web.broker import Broker
from live_web.driver import MIN_ENCODED_BITRATE, EncodedMessage, KeyPress, TextEntry
from live_web.firefox_channel import (
    BinaryFrame,
    FrameDecoder,
    MessageFrame,
    encode_binary,
    encode_message,
)
from live_web.handoff import Handoff
from live_web.journal import SQLiteJournal
from live_web.tailnet_view import (
    BitrateCaps,
    HelperConnection,
    HelperRefusedError,
    TailnetView,
    helper_spawner,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    open_initial_tab,
    receive_message,
    result_of,
    run_cli,
)
from tests.handoff_viewer_support import RecordingNotifier

GOLDEN_FRAMES = (
    Path(__file__).resolve().parents[1] / "tailnet/internal/pipe/testdata/frames.json"
)
HOST = "view.example.ts.net"
CAPS = BitrateCaps(150_000, 2_500_000, 8_000_000)
HELPER_TIMEOUT = 10.0
SIGN_IN_URL = "https://accounts.example.com/login"


class GoldenFrameTests(unittest.TestCase):
    def test_broker_frames_match_the_helpers_golden_frames(self) -> None:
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


class _Exited:
    returncode: int | None = 0

    async def wait(self) -> int:
        return 0

    def kill(self) -> None:
        pass


class FakeHelper:
    def __init__(self, connection: socket.socket) -> None:
        self.connection = connection
        self.connection.settimeout(HELPER_TIMEOUT)
        self.decoder = FrameDecoder()
        self.frames: list[MessageFrame | BinaryFrame] = []
        self.received: list[MessageFrame | BinaryFrame] = []

    def send(self, message: Mapping[str, object]) -> None:
        self.connection.sendall(encode_message(message))

    def next(self) -> MessageFrame | BinaryFrame | None:
        while not self.frames:
            data = self.connection.recv(65536)
            if not data:
                return None
            self.frames.extend(self.decoder.feed(data))
        frame = self.frames.pop(0)
        self.received.append(frame)
        return frame

    def expect(self, kind: str) -> MessageFrame | BinaryFrame:
        while (frame := self.next()) is not None:
            header = frame.message if isinstance(frame, MessageFrame) else frame.header
            if header.get("type") == kind:
                return frame
        raise AssertionError(f"the helper got no {kind!r} frame")

    def expect_message(self, kind: str) -> Mapping[str, object]:
        frame = self.expect(kind)
        assert isinstance(frame, MessageFrame), frame
        return frame.message

    def expect_media(self) -> BinaryFrame:
        frame = self.expect("media")
        assert isinstance(frame, BinaryFrame), frame
        return frame

    def drain(self) -> None:
        while self.next() is not None:
            pass

    def close(self) -> None:
        self.connection.close()


class InProcessHelpers:
    def __init__(self) -> None:
        self.started: queue.Queue[socket.socket] = queue.Queue()

    async def spawn(self) -> HelperConnection:
        ours, theirs = socket.socketpair()
        self.started.put(theirs)
        reader, writer = await asyncio.open_unix_connection(sock=ours)
        return HelperConnection(reader, writer, _Exited())

    def next(self) -> FakeHelper:
        helper = FakeHelper(self.started.get(timeout=HELPER_TIMEOUT))
        helper.send({"type": "ready", "host": HOST})
        return helper


class TailnetHandoffTests(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.driver = FakeDriver(url=SIGN_IN_URL)
        self.driver.title = "Sign in"
        self.notifier = RecordingNotifier()
        self.helpers = InProcessHelpers()
        self.broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            handoff_notifier=self.notifier,
            handoff_view=TailnetView(self.driver, self.helpers.spawn, CAPS),
        )
        self.running = self._stack.enter_context(RunningBroker(self.broker))
        self.tab_id = open_initial_tab(self.broker.socket_path, session="agent")

    def tearDown(self) -> None:
        self._stack.close()

    def begin_handoff(self) -> tuple[socket.socket, FakeHelper, Mapping[str, object]]:
        connection = open_command_request(
            self.broker.socket_path,
            session="agent",
            request_id=f"handoff-{next(self.request_ids)}",
            operation="tab.handoff",
            arguments={"reason": "Sign in with your password"},
            timeout=15,
        )
        self.addCleanup(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        helper = self.helpers.next()
        self.addCleanup(helper.close)
        opening = helper.expect_message("open")
        link = f"https://{HOST}/h/{opening['handoff']}/"
        helper.send({"type": "opened", "handoff": opening["handoff"], "link": link})
        self.assertEqual(
            link, self.notifier.wait_for_url(len(self.notifier.notices) + 1)
        )
        return connection, helper, opening

    def test_open_carries_the_handoff_and_the_bitrate_caps(self) -> None:
        connection, helper, opening = self.begin_handoff()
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
        self.assertEqual("cancelled", result_of(receive_message(connection))["outcome"])
        self.assertEqual("cancelled", helper.expect_message("close")["outcome"])

    def test_fallback_reaches_the_agent_result_and_input_arrives_in_order(
        self,
    ) -> None:
        connection, helper, opening = self.begin_handoff()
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
            {"type": "keydown", "key": "Enter"},
            {"type": "keydown", "key": "NotAKey"},
            {"type": "text", "text": "hunter2"},
            {"type": "text", "text": "line\nbreak"},
            {"type": "keyup", "key": "Enter"},
            {"type": "done"},
        ):
            helper.send(input_message(opening, message))
        result = result_of(receive_message(connection))
        self.assertEqual("done", result["outcome"])
        self.assertEqual("no_candidates", result["view_fallback"])
        self.assertEqual(
            [
                (self.tab_id, KeyPress("Enter", True)),
                (self.tab_id, TextEntry("hunter2")),
                (self.tab_id, KeyPress("Enter", False)),
            ],
            self.driver.forwarded_inputs,
        )
        self.assertEqual("done", helper.expect_message("close")["outcome"])
        self._stack.close()
        helper.drain()
        self.assertEqual(
            [("start", self.tab_id), ("stop", self.tab_id)], self.driver.stream_events
        )
        for sent in helper.received:
            header = sent.message if isinstance(sent, MessageFrame) else sent.header
            self.assertNotIn("no_candidates", json.dumps(header))

    def test_webrtc_viewer_gets_encoded_units_and_drives_the_encoder(self) -> None:
        unit = EncodedMessage(
            {"type": "frame", "codec": "h264", "composite": 1, "key": True},
            b"\x00\x00\x00\x01\x67unit",
        )
        self.driver.encoded_messages = [unit]
        connection, helper, opening = self.begin_handoff()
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
        helper.send({"type": "viewer_gone", "handoff": token})
        helper.send(input_message(opening, {"type": "done"}))
        result = result_of(receive_message(connection))
        self.assertEqual("done", result["outcome"])
        self.assertNotIn("view_fallback", result)
        self.assertEqual(
            [(self.tab_id, None, True), (self.tab_id, 900_000, False)],
            self.driver.stream_controls,
        )
        self.assertEqual(
            [("encoded-start", self.tab_id), ("encoded-stop", self.tab_id)],
            self.driver.stream_events,
        )

    def test_a_browser_without_h264_moves_the_viewer_to_frames_and_tells_the_agent(
        self,
    ) -> None:
        self.driver.encodes = False
        connection, helper, opening = self.begin_handoff()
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
        helper.send(input_message(opening, {"type": "done"}))
        result = result_of(receive_message(connection))
        self.assertEqual("done", result["outcome"])
        self.assertEqual("no_h264", result["view_fallback"])
        self.assertEqual([], self.driver.encoded_requests)

    def test_the_cli_prints_the_fallback_for_the_agent(self) -> None:
        with ThreadPoolExecutor(1) as pool:
            done = pool.submit(
                run_cli,
                self.root,
                ("handoff", "Sign in with your password"),
                session="agent",
            )
            helper = self.helpers.next()
            self.addCleanup(helper.close)
            opening = helper.expect_message("open")
            token = opening["handoff"]
            helper.send(
                {
                    "type": "opened",
                    "handoff": token,
                    "link": f"https://{HOST}/h/{token}/",
                }
            )
            helper.send({"type": "fallback", "handoff": token, "reason": "ice_timeout"})
            helper.send(input_message(opening, {"type": "done"}))
            completed = done.result()
        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(
            f"outcome: done\ntab_id: {self.tab_id}\nurl: {SIGN_IN_URL}\n"
            "title: Sign in\nview_fallback: ice_timeout\n",
            completed.stdout,
        )
        self.assertNotIn(str(token), completed.stdout + completed.stderr)

    def test_helper_messages_for_another_handoff_are_ignored(self) -> None:
        connection, helper, opening = self.begin_handoff()
        helper.send({"type": "fallback", "handoff": "other", "reason": "ice_timeout"})
        helper.send({"type": "input", "handoff": "other", "message": '{"type":"done"}'})
        helper.send({"type": "fallback", "handoff": opening["handoff"], "reason": "x"})
        helper.send(input_message(opening, {"type": "done"}))
        result = result_of(receive_message(connection))
        self.assertNotIn("view_fallback", result)
        self.assertEqual([], self.driver.forwarded_inputs)


def input_message(
    opening: Mapping[str, object], message: Mapping[str, object]
) -> dict[str, object]:
    return {
        "type": "input",
        "handoff": opening["handoff"],
        "message": json.dumps(message, separators=(",", ":")),
    }


class TailnetViewTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_helper_outlives_refused_and_ended_handoffs(self) -> None:
        helpers = InProcessHelpers()
        view = TailnetView(FakeDriver(), helpers.spawn, CAPS)
        refused = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(view.admit(refused))
        helper = await asyncio.to_thread(helpers.next)
        self.addCleanup(helper.close)
        opening = await asyncio.to_thread(helper.expect_message, "open")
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
            'body = b\'{"type":"ready","host":"' + HOST + "\"}'\n"
            "os.write(fd, struct.pack('!IB', len(body), 1) + body)\n"
            "while os.read(fd, 65536):\n"
            "    pass\n"
        )
        view = TailnetView(
            FakeDriver(),
            helper_spawner([sys.executable, "-I", "-c", script, "serve"]),
            CAPS,
        )
        handoff = Handoff("tab-1", "example.com", "Sign in")
        admitted = asyncio.ensure_future(view.admit(handoff))
        with self.assertRaises(TimeoutError):
            await asyncio.wait_for(asyncio.shield(admitted), 0.5)
        self.assertEqual(HOST, view.host)
        self.assertTrue(view.serving)
        admitted.cancel()
        await asyncio.gather(admitted, return_exceptions=True)
        await view.close()
        self.assertFalse(view.serving)


if __name__ == "__main__":
    unittest.main()
