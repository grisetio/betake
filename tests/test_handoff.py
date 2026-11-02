from __future__ import annotations

import itertools
import socket
import sqlite3
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
from typing import cast

from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverPoint,
    DriverSnapshotDocument,
    KeyPress,
    PointerButton,
    PointerMove,
    PointerPress,
    TextEntry,
    WheelTurn,
)
from live_web.handoff import TOKEN_BYTES
from live_web.handoff_notice import HandoffAnswer
from live_web.journal import SQLiteJournal
from live_web.reference import format_recovery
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

SIGN_IN_URL = "https://accounts.example.com/login"


class HandoffBrokerTests(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self._stack = ExitStack()
        self.root = Path(self._stack.enter_context(tempfile.TemporaryDirectory()))
        self.driver = FakeDriver(url=SIGN_IN_URL)
        self.driver.title = "Sign in"
        self.driver.page_snapshot = DriverPageSnapshot(
            url=SIGN_IN_URL,
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Continue", target=object(), interactive=True
                    ),
                )
            ),
        )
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
        arguments: dict[str, object] | None = None,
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
            receive_message(connection)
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

    def viewer(self, url: str) -> ScriptedViewer:
        viewer = ScriptedViewer.connect(url)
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
        self.assertIn(f"connect-src ws://{authority_of(url)}", policy)
        self.assertIn("frame-ancestors 'none'", policy)
        for asset in ("viewer.js", "viewer.css"):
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
            self.assertEqual(409, ScriptedViewer.connect(url))
        wait_until(lambda: ("stop", self.tab_id) in self.driver.stream_events)
        with self.viewer(url) as second:
            second.receive_frame()
        wait_until(lambda: len(self.driver.stream_events) == 4)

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
            },
            result_of(terminal),
        )
        self.assertNotIn(url.split("/")[-2], str(terminal))
        self.assertTrue(self.notifier.withdrawn.wait(5))
        with self.assertRaises(OSError):
            http_request(url)
        stale = self.command("page.click", {"ref": "@e1"})
        self.assertEqual("failed", stale["status"], stale)
        self.assertIn(error_of(stale)["code"], {"stale_ref", "browser_state_changed"})
        fresh = result_of(self.command("page.snapshot", {"interactive": True}))
        self.assertIn("[ref=e2]", str(fresh["content"]))
        self.assertEqual(
            "succeeded", self.command("page.click", {"ref": "@e2"})["status"]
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

    def test_declining_the_alert_ends_the_handoff_at_once_as_cancelled(
        self,
    ) -> None:
        connection, url = self.begin_handoff()
        token = url.split("/")[-2]
        self.notifier.answer(HandoffAnswer.DECLINED)
        terminal = receive_message(connection)
        self.assertEqual(
            {
                "tab_id": self.tab_id,
                "outcome": "cancelled",
                "url": SIGN_IN_URL,
                "title": "Sign in",
            },
            result_of(terminal),
        )
        self.assertNotIn(token, str(terminal))
        self.assertFalse(self.broker_serves(url))
        self.assertEqual([], self.driver.stream_events)
        self.assertEqual(
            ["handoff.started", "handoff.cancelled"],
            [event_type for event_type, _ in self.journal_rows()],
        )
        journal_bytes = b"".join(
            path.read_bytes() for path in (self.root / "journal").iterdir()
        )
        self.assertNotIn(token.encode(), journal_bytes)
        logs = self.command("logs.list")
        self.assertEqual("succeeded", logs["status"], logs)
        self.assertIn("handoff.cancelled", str(logs))
        self.assertNotIn(token, str(logs))

    def test_the_cli_reports_a_declined_alert_without_the_token(self) -> None:
        arguments = ("handoff", "Sign in with your password")
        with ThreadPoolExecutor(1) as pool:
            declined = pool.submit(run_cli, self.root, arguments, session="agent")
            token = self.notifier.wait_for_url().split("/")[-2]
            self.notifier.answer(HandoffAnswer.DECLINED)
            completed = declined.result()
        self.assertEqual(0, completed.returncode, completed.stderr)
        self.assertEqual(
            f"outcome: cancelled\ntab_id: {self.tab_id}\nurl: {SIGN_IN_URL}\n"
            "title: Sign in\n",
            completed.stdout,
        )
        self.assertNotIn(token, completed.stdout + completed.stderr)
        self.assertNotIn(token, " ".join(arguments))

    def test_an_opened_or_unanswered_alert_leaves_the_handoff_to_the_page(
        self,
    ) -> None:
        for answer in (HandoffAnswer.OPENED, HandoffAnswer.UNANSWERED):
            with self.subTest(answer=answer):
                self.notifier.withdrawn.clear()
                connection, url = self.begin_handoff()
                self.notifier.answer(answer)
                self.assertTrue(self.notifier.withdrawn.wait(5))
                self.assertEqual(200, http_request(url).status)
                self.viewer(url).send({"type": "done"})
                self.assertEqual(
                    "done", result_of(receive_message(connection))["outcome"]
                )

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
            "title: Sign in\n",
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
            "live-web handoff REASON",
            format_recovery("challenge_needs_human", "puzzle did not clear"),
        )


if __name__ == "__main__":
    unittest.main()
