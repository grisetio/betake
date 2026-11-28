from __future__ import annotations

import contextlib
import socket
import threading
import time
import unittest

from tests.handoff_viewer_support import (
    FRAME_HEADER,
    ScriptedViewer,
    http_request,
)


def _broker_serves(url: str) -> bool:
    try:
        http_request(url)
    except OSError:
        return False
    return True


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


if __name__ == "__main__":
    unittest.main()
