from __future__ import annotations

import os
import socket
import time
import unittest
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from typing import cast
from unittest import mock

from live_web.broker import Broker
from live_web.driver import DriverFrame, FrameHandler
from tests.broker_test_support import (
    RunningBroker,
    open_command_request,
    receive_message,
    result_of,
    seed_credential_file,
)
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref
from tests.handoff_viewer_support import (
    RecordingNotifier,
    ScriptedViewer,
    authority_of,
    http_request,
    wait_until,
)

SIGN_IN = (
    "<html><head><title>Sign in</title><style>"
    "body{margin:0;font-family:sans-serif}"
    "#code{position:absolute;left:40px;top:40px;width:200px;height:30px}"
    "#pad{position:absolute;left:300px;top:200px;width:200px;height:120px;"
    "background:#9ad}"
    "#spinner{position:absolute;left:40px;top:120px;width:40px;height:40px;"
    "background:#d9a;animation:spin 0.5s linear infinite}"
    "@keyframes spin{to{transform:rotate(360deg)}}"
    "#go{position:absolute;left:40px;top:400px}"
    "</style></head><body>"
    '<input id="code" aria-label="Code"><div id="pad"></div><div id="spinner"></div>'
    '<button id="go" type="button">Continue</button>'
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "report('size:'+innerWidth+'x'+innerHeight);"
    "addEventListener('resize',()=>report('resize'));"
    "document.getElementById('pad').addEventListener('click',(event)=>"
    "report('click:'+event.isTrusted+':'+event.clientX+','+event.clientY));"
    "const code=document.getElementById('code');"
    "code.addEventListener('input',(event)=>"
    "report('input:'+event.isTrusted+':'+code.value));"
    "code.addEventListener('keydown',(event)=>{"
    "if(event.key==='Enter')report('enter:'+event.isTrusted);});"
    "</script></body></html>"
)
EVENT_TIMEOUT = 10.0
REASON = "Enter the code we texted you"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox handoff tests",
)
class CamoufoxHandoffTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.notifier = RecordingNotifier()
        self.handoff_notifier = self.notifier
        self.frames: list[DriverFrame] = []

    def counted_broker(self) -> Broker:
        broker = self.broker()
        stream_tab = broker._driver.stream_tab

        @asynccontextmanager
        async def counted(tab_id: str, on_frame: FrameHandler) -> AsyncIterator[None]:
            def count(frame: DriverFrame) -> None:
                self.frames.append(frame)
                on_frame(frame)

            async with stream_tab(tab_id, count):
                yield

        patcher = mock.patch.object(broker._driver, "stream_tab", counted)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.running = broker
        return broker

    @property
    def sign_in_url(self) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/sign-in.html"

    def opened(self) -> tuple[str, str]:
        (self.root / "fixture-pages" / "sign-in.html").write_text(
            SIGN_IN, encoding="utf-8"
        )
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        self.start_browser(admin_path)
        session = self.session_name()
        opened = self.session_result(session, "tab", "new", self.sign_in_url)
        wait_until(
            lambda: any(
                event.startswith("size:") for event in self.pages.input_events()
            ),
            EVENT_TIMEOUT,
        )
        return session, cast("str", opened["tab_id"])

    def viewport(self) -> str:
        return next(
            event for event in self.pages.input_events() if event.startswith("size:")
        )

    def begin_handoff(
        self, session: str, arguments: dict[str, object] | None = None
    ) -> tuple[socket.socket, str]:
        count = len(self.notifier.notices) + 1
        connection = open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"handoff-{count}",
            operation="tab.handoff",
            arguments={"reason": REASON, **(arguments or {})},
            timeout=60,
        )
        self.addCleanup(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        return connection, self.notifier.wait_for_url(count)

    def viewer(self, url: str) -> ScriptedViewer:
        viewer = ScriptedViewer.connect(url)
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        return viewer

    def viewing(self) -> bool:
        server = self.running._handoff_server
        return any(
            server.viewing(handoff) for handoff in self.running._handoffs.values()
        )

    def click(self, viewer: ScriptedViewer, x: int, y: int) -> None:
        viewer.send({"type": "move", "x": x, "y": y})
        for kind in ("down", "up"):
            viewer.send({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1})

    def assert_event(self, event: str) -> None:
        self.assertTrue(
            self.pages.wait_for_input_event(event, EVENT_TIMEOUT),
            self.pages.input_events(),
        )

    def test_the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened()
            snapshot = self.session_result(session, "snapshot", "-i")
            stale = snapshot_ref(str(snapshot["content"]), "Continue")
            connection, url = self.begin_handoff(session)
            token = url.split("/")[-2]
            port = authority_of(url).rsplit(":", 1)[1]

            self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
            self.assertEqual(200, http_request(url).status)
            self.assertEqual(404, http_request(url.replace(token, "A" * 43)).status)
            for host in (f"attacker.example:{port}", f"localhost:{port}"):
                with self.subTest(host=host):
                    self.assertEqual(421, http_request(url, host=host).status)
                    self.assertEqual(421, ScriptedViewer.connect(url, host=host))
            for origin in ("http://attacker.example", f"http://localhost:{port}"):
                with self.subTest(origin=origin):
                    self.assertEqual(403, ScriptedViewer.connect(url, origin=origin))
            self.assertEqual(403, ScriptedViewer.connect(url, origin=None))

            self.assertEqual(
                "tab_handed_over",
                self.session_error(session, "read", "--tab", tab_id)["code"],
            )
            other = self.session_result(session, "tab", "new", self.pages.index_url)
            self.assertNotEqual(tab_id, other["tab_id"])
            self.assertIn("index", str(self.session_result(session, "read")["content"]))
            elsewhere = self.session_name("other")
            self.session_result(elsewhere, "open", self.pages.index_url)
            self.assertIn(
                "index", str(self.session_result(elsewhere, "read")["content"])
            )
            self.assertEqual([], self.frames)

            viewer = self.viewer(url)
            self.assertEqual(409, ScriptedViewer.connect(url))
            handoff = viewer.receive_message("handoff")
            self.assertEqual(REASON, handoff["reason"])
            self.assertEqual("127.0.0.1", handoff["site"])
            frame = viewer.receive_frame()
            self.assertEqual(f"size:{frame.width}x{frame.height}", self.viewport())
            self.assertEqual(b"\xff\xd8", frame.jpeg[:2])

            self.click(viewer, 400, 260)
            self.assert_event("click:true:400,260")
            self.click(viewer, 140, 55)
            viewer.send({"type": "text", "text": "otp 4821"})
            self.assert_event("input:true:otp 4821")
            viewer.send({"type": "keydown", "key": "Enter"})
            viewer.send({"type": "keyup", "key": "Enter"})
            self.assert_event("enter:true")

            viewer.close()
            wait_until(lambda: not self.viewing())
            streamed = len(self.frames)
            time.sleep(1)
            self.assertEqual(streamed, len(self.frames))
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "done"})
            self.assertEqual(
                {"type": "ended", "outcome": "done"}, viewer.receive_message("ended")
            )

            terminal = receive_message(connection)
            self.assertEqual(
                {
                    "tab_id": tab_id,
                    "outcome": "done",
                    "url": self.sign_in_url,
                    "title": "Sign in",
                },
                result_of(terminal),
            )
            self.assertNotIn(token, str(terminal))
            self.assertTrue(self.notifier.withdrawn.wait(5))
            with self.assertRaises(OSError):
                http_request(url)
            self.assertNotIn("resize", self.pages.input_events())

            self.assertEqual(
                "stale_ref",
                self.session_error(session, "click", f"@{stale}", "--tab", tab_id)[
                    "code"
                ],
            )
            fresh = self.session_result(session, "snapshot", "-i", "--tab", tab_id)
            self.assertNotEqual(stale, snapshot_ref(str(fresh["content"]), "Continue"))
            self.session_result(session, "tab", "select", tab_id)

    def test_cancel_and_timeout_return_the_tab_and_end_the_token(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened()
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "cancel"})
            self.assertEqual(
                {"type": "ended", "outcome": "cancelled"},
                viewer.receive_message("ended"),
            )
            cancelled = result_of(receive_message(connection))
            self.assertEqual(
                ("cancelled", tab_id), (cancelled["outcome"], cancelled["tab_id"])
            )
            with self.assertRaises(OSError):
                http_request(url)

            connection, url = self.begin_handoff(session, {"timeout_ms": 3_000})
            timed_out = receive_message(connection)
            self.assertEqual("timed_out", result_of(timed_out)["outcome"], timed_out)
            self.assertEqual(tab_id, result_of(timed_out)["tab_id"])
            with self.assertRaises(OSError):
                http_request(url)
            self.assertEqual(
                "Sign in", self.session_result(session, "get", "title")["title"]
            )
