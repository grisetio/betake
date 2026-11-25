from __future__ import annotations

import asyncio
import os
import socket
import tempfile
import unittest
from pathlib import Path

from betake.deadlines import DeadlineExpired
from betake.diagnostics import DiagnosticStage, SanitizedCause
from betake.driver import DriverFailureError
from betake.firefox_channel import (
    FOCUS_MOVED_DETAIL,
    FRAME_HEADER,
    MAX_FRAME_BYTES,
    PROTOCOL_NAME,
    BinaryFrame,
    ChannelListener,
    ChannelProtocolError,
    FirefoxChannel,
    FrameDecoder,
    FrameKind,
    MessageFrame,
    driver_error,
    encode_binary,
    encode_message,
    negotiate_version,
)
from betake.launch_failures import (
    LaunchCheckError,
    LaunchFailureCause,
    classify_launch_failure,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_PAGE,
    NOT_FOUND,
    STALE_REF,
    UNSUPPORTED_OPERATION,
)
from tests.hang_guard import HANG_GUARD_SECONDS

HELLO = {"type": "hello", "protocol": PROTOCOL_NAME, "versions": [1]}
CHECK_CAUSES = (
    LaunchFailureCause.EXPERIMENT_UNAVAILABLE,
    LaunchFailureCause.EXPERIMENTS_DISABLED,
    LaunchFailureCause.UPDATER_ENABLED,
    LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE,
    LaunchFailureCause.AUTOMATION_FLAGGED,
    LaunchFailureCause.NOT_HEADLESS,
    LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
    LaunchFailureCause.BROWSER_VERSION_MISMATCH,
    LaunchFailureCause.CHANNEL_REFUSED,
    LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE,
)


class FramingTests(unittest.TestCase):
    def test_messages_and_binary_frames_survive_arbitrary_splits(self) -> None:
        stream = (
            encode_message({"type": "event", "name": "tab_closed", "tab": "t1"})
            + encode_binary({"type": "frame", "tab": "t1"}, b"\x00\xffpixels")
            + encode_message({"type": "response", "id": 1, "result": "é"})
        )
        decoder = FrameDecoder()

        frames = [frame for byte in stream for frame in decoder.feed(bytes([byte]))]

        self.assertEqual(
            [
                MessageFrame({"type": "event", "name": "tab_closed", "tab": "t1"}),
                BinaryFrame({"type": "frame", "tab": "t1"}, b"\x00\xffpixels"),
                MessageFrame({"type": "response", "id": 1, "result": "é"}),
            ],
            frames,
        )

    def test_an_oversized_frame_is_refused_before_its_body_arrives(self) -> None:
        header = FRAME_HEADER.pack(MAX_FRAME_BYTES + 1, FrameKind.MESSAGE)

        with self.assertRaises(ChannelProtocolError):
            FrameDecoder().feed(header)

    def test_malformed_frames_are_protocol_errors(self) -> None:
        for body, kind in (
            (b"[1]", FrameKind.MESSAGE),
            (b"\xff", FrameKind.MESSAGE),
            (b"\x00\x00", FrameKind.BINARY),
            (b"\x00\x00\x00\x09{}", FrameKind.BINARY),
            (b"{}", 9),
        ):
            with (
                self.subTest(body=body, kind=kind),
                self.assertRaises(ChannelProtocolError),
            ):
                FrameDecoder().feed(FRAME_HEADER.pack(len(body), kind) + body)


class VersionNegotiationTests(unittest.TestCase):
    def test_the_highest_common_version_wins(self) -> None:
        self.assertEqual(1, negotiate_version({**HELLO, "versions": [7, 1, True]}))

    def test_a_hello_without_a_common_version_is_incompatible(self) -> None:
        with self.assertRaises(LaunchCheckError) as caught:
            negotiate_version({**HELLO, "versions": [2, True]})

        self.assertEqual(
            LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE, caught.exception.cause
        )

    def test_a_foreign_hello_is_refused(self) -> None:
        for hello in (
            {**HELLO, "protocol": "juggler"},
            {**HELLO, "type": "welcome"},
            {**HELLO, "versions": 1},
        ):
            with self.subTest(hello=hello):
                with self.assertRaises(LaunchCheckError) as caught:
                    negotiate_version(hello)

                self.assertEqual(
                    LaunchFailureCause.CHANNEL_REFUSED, caught.exception.cause
                )


class DriverErrorMappingTests(unittest.TestCase):
    def test_navigation_statuses_map_to_navigation_failures(self) -> None:
        for status, reason in (
            ("NS_ERROR_UNKNOWN_HOST", "name_not_resolved"),
            ("NS_ERROR_CONNECTION_REFUSED", "connection_refused"),
            ("NS_ERROR_NET_TIMEOUT", "connection_timed_out"),
            ("SSL_ERROR_BAD_CERT_DOMAIN", "tls_failed"),
            ("SEC_ERROR_UNKNOWN_ISSUER", "tls_failed"),
            ("NS_ERROR_NET_ON_RESOLVED", "connection_failed"),
            ("NS_BINDING_RETARGETED", "download_started"),
            ("0x80004005", "failed"),
            (None, "failed"),
        ):
            with self.subTest(status=status):
                error = driver_error({"class": "navigation_failed", "status": status})

                self.assertIsInstance(error, DriverFailureError)
                assert isinstance(error, DriverFailureError)
                self.assertEqual(DiagnosticStage.NAVIGATION, error.stage)
                self.assertEqual(SanitizedCause.NAVIGATION_FAILURE, error.cause)
                self.assertEqual(f"navigation failed: {reason}", error.detail)

    def test_request_errors_keep_their_own_classes(self) -> None:
        invalid = driver_error({"class": "invalid_url"})
        missing = driver_error({"class": "no_tab"})
        unsupported = driver_error({"class": "unsupported"})

        assert isinstance(invalid, DriverFailureError)
        self.assertEqual(SanitizedCause.INVALID_TARGET, invalid.cause)
        assert isinstance(missing, ProtocolError)
        self.assertEqual(NOT_FOUND, missing.code)
        assert isinstance(unsupported, ProtocolError)
        self.assertEqual(UNSUPPORTED_OPERATION, unsupported.code)
        self.assertIsInstance(driver_error({"class": "timeout"}), DeadlineExpired)

    def test_keys_stopped_by_a_new_page_or_focus_keep_stable_codes(self) -> None:
        page = driver_error({"class": "focus_changed", "document": True})
        focus = driver_error({"class": "focus_changed", "document": False})

        assert isinstance(page, ProtocolError)
        self.assertEqual(STALE_REF, page.code)
        assert isinstance(focus, DriverFailureError)
        self.assertEqual(SanitizedCause.INVALID_TARGET, focus.cause)

    def test_focus_that_moved_off_the_field_before_the_keys_is_an_invalid_target(
        self,
    ) -> None:
        moved = driver_error({"class": "focus_moved"})

        assert isinstance(moved, DriverFailureError)
        self.assertEqual(SanitizedCause.INVALID_TARGET, moved.cause)
        self.assertEqual(FOCUS_MOVED_DETAIL, moved.detail)

    def test_a_page_closed_to_content_scripts_is_a_browser_page(self) -> None:
        error = driver_error(
            {
                "class": "content_unavailable",
                "detail": "Missing host permission for the tab",
            }
        )

        assert isinstance(error, ProtocolError)
        self.assertEqual(BROWSER_PAGE, error.code)

    def test_unknown_errors_are_page_failures(self) -> None:
        for payload in (
            {"class": "internal"},
            {"class": "content_failed"},
            "boom",
            None,
        ):
            with self.subTest(payload=payload):
                error = driver_error(payload)

                assert isinstance(error, DriverFailureError)
                self.assertEqual(DiagnosticStage.TRANSPORT, error.stage)
                self.assertEqual(SanitizedCause.ENGINE_PAGE_FAILURE, error.cause)
                self.assertEqual(BROWSER_CRASHED, error.code)

    def test_launch_check_errors_classify_by_their_cause(self) -> None:
        for cause in CHECK_CAUSES:
            with self.subTest(cause=cause):
                try:
                    raise RuntimeError("wrapped") from LaunchCheckError(cause, "check")
                except RuntimeError as error:
                    self.assertIs(cause, classify_launch_failure(error))


class ChannelListenerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.parent = Path(directory.name)

    def test_the_socket_is_private_to_its_owner(self) -> None:
        listener = ChannelListener.open(self.parent)
        self.addCleanup(listener.close)

        self.assertEqual(0o700, listener.directory.stat().st_mode & 0o777)
        self.assertEqual(0o600, listener.path.stat().st_mode & 0o777)

    async def test_one_connection_is_accepted_and_the_path_disappears(self) -> None:
        listener = ChannelListener.open(self.parent)
        self.addCleanup(listener.close)
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(client.close)
        client.connect(os.fspath(listener.path))

        connection = await listener.accept(os.getpid())
        self.addCleanup(connection.close)
        listener.close()

        self.assertFalse(listener.listening)
        self.assertFalse(listener.directory.exists())
        second = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(second.close)
        with self.assertRaises(OSError):
            second.connect(os.fspath(listener.path))

    async def test_a_connection_from_another_process_is_refused(self) -> None:
        listener = ChannelListener.open(self.parent)
        self.addCleanup(listener.close)
        client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(client.close)
        client.connect(os.fspath(listener.path))

        with self.assertRaises(LaunchCheckError) as caught:
            await listener.accept(os.getpid() + 1)

        self.assertEqual(LaunchFailureCause.CHANNEL_REFUSED, caught.exception.cause)
        self.assertFalse(listener.listening)
        with self.assertRaises(LaunchCheckError):
            await listener.accept(os.getpid())


class FirefoxChannelTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        broker, browser = socket.socketpair()
        self.addCleanup(browser.close)
        self.browser_reader, self.browser_writer = await asyncio.open_connection(
            sock=browser
        )
        self.addCleanup(self.browser_writer.close)
        self.broker_socket = broker

    async def browser_frame(self) -> MessageFrame:
        header = await self.browser_reader.readexactly(FRAME_HEADER.size)
        length, kind = FRAME_HEADER.unpack(header)
        frames = FrameDecoder().feed(
            header + await self.browser_reader.readexactly(length)
        )
        self.assertEqual(FrameKind.MESSAGE, kind)
        frame = frames[0]
        assert isinstance(frame, MessageFrame)
        return frame

    async def connected(self) -> FirefoxChannel:
        self.browser_writer.write(encode_message(HELLO))
        channel = await FirefoxChannel.handshake(self.broker_socket)
        self.addAsyncCleanup(channel.close)
        welcome = await self.browser_frame()
        self.assertEqual({"type": "welcome", "version": 1}, welcome.message)
        return channel

    async def test_an_incompatible_hello_is_answered_with_a_refusal(self) -> None:
        self.browser_writer.write(encode_message({**HELLO, "versions": [9]}))

        with self.assertRaises(LaunchCheckError) as caught:
            await FirefoxChannel.handshake(self.broker_socket)

        self.assertEqual(
            LaunchFailureCause.DRIVER_PROTOCOL_INCOMPATIBLE, caught.exception.cause
        )
        refusal = await self.browser_frame()
        self.assertEqual("refused", refusal.message["type"])

    async def test_a_hello_in_a_binary_frame_is_refused(self) -> None:
        self.browser_writer.write(encode_binary(HELLO, b""))

        with self.assertRaises(LaunchCheckError) as caught:
            await FirefoxChannel.handshake(self.broker_socket)

        self.assertEqual(LaunchFailureCause.CHANNEL_REFUSED, caught.exception.cause)

    async def test_requests_resolve_by_id_and_events_reach_the_handler(self) -> None:
        channel = await self.connected()
        events: list[object] = []
        binaries: list[BinaryFrame] = []
        channel.set_event_handler(events.append)
        channel.set_binary_handler(binaries.append)

        call = asyncio.ensure_future(
            channel.call("describe_tab", {"tab": "t1"}, timeout=HANG_GUARD_SECONDS)
        )
        request = (await self.browser_frame()).message
        self.browser_writer.write(
            encode_message({"type": "event", "name": "tab_closed", "tab": "t2"})
            + encode_binary({"type": "frame"}, b"\x01")
            + encode_message(
                {"type": "response", "id": request["id"], "result": {"url": "u"}}
            )
        )

        self.assertEqual({"url": "u"}, await call)
        self.assertEqual(
            {"type": "request", "id": request["id"], "method": "describe_tab"},
            {key: request[key] for key in ("type", "id", "method")},
        )
        self.assertEqual({"tab": "t1"}, request["params"])
        self.assertEqual([{"type": "event", "name": "tab_closed", "tab": "t2"}], events)
        self.assertEqual([BinaryFrame({"type": "frame"}, b"\x01")], binaries)

    async def test_an_error_response_raises_its_mapped_class(self) -> None:
        channel = await self.connected()

        call = asyncio.ensure_future(
            channel.call("navigate", timeout=HANG_GUARD_SECONDS)
        )
        request = (await self.browser_frame()).message
        self.browser_writer.write(
            encode_message(
                {
                    "type": "response",
                    "id": request["id"],
                    "error": {
                        "class": "navigation_failed",
                        "status": "NS_ERROR_UNKNOWN_HOST",
                    },
                }
            )
        )

        with self.assertRaises(DriverFailureError) as caught:
            await call
        self.assertEqual(
            "navigation failed: name_not_resolved", caught.exception.detail
        )

    async def test_a_closed_channel_fails_pending_and_later_requests(self) -> None:
        channel = await self.connected()

        call = asyncio.ensure_future(channel.call("ping", timeout=HANG_GUARD_SECONDS))
        await self.browser_frame()
        self.browser_writer.close()

        with self.assertRaises(DriverFailureError) as pending:
            await call
        await channel.closed.wait()
        with self.assertRaises(DriverFailureError) as later:
            await channel.call("ping", timeout=HANG_GUARD_SECONDS)
        for caught in (pending, later):
            self.assertEqual(
                SanitizedCause.ENGINE_TRANSPORT_FAILURE, caught.exception.cause
            )

    async def test_an_unanswered_request_expires(self) -> None:
        channel = await self.connected()

        with self.assertRaises(DeadlineExpired):
            await channel.call("ping", timeout=0.05)


if __name__ == "__main__":
    unittest.main()
