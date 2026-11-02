from __future__ import annotations

import time
import unittest

from tests.broker_test_support import RunningBroker, receive_message, result_of
from tests.camoufox_live_support import snapshot_ref
from tests.handoff_live_support import REASON, HandoffLiveHarness
from tests.handoff_viewer_support import (
    ScriptedViewer,
    authority_of,
    http_request,
    wait_until,
)
from tests.live_engines import Engine, engine_neutral, engine_specific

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

DOUBLE_CLICK = (
    "<html><head><title>Rename</title><style>"
    "body{margin:0}"
    "#name{position:absolute;left:100px;top:100px;width:200px;height:60px;"
    "background:#9ad}"
    "</style></head><body><div id='name'></div><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "report('size:'+innerWidth+'x'+innerHeight);"
    "const name=document.getElementById('name');"
    "name.addEventListener('click',(event)=>report('click:'+event.detail));"
    "name.addEventListener('dblclick',(event)=>"
    "report('dblclick:'+event.isTrusted+':'+event.detail));"
    "</script></body></html>"
)


@engine_neutral
class CamoufoxHandoffTests(HandoffLiveHarness, unittest.TestCase):
    def opened_sign_in(self) -> tuple[str, str]:
        return self.opened("sign-in.html", SIGN_IN, "size:")

    @property
    def sign_in_url(self) -> str:
        return self.page_url("sign-in.html")

    def viewport(self) -> str:
        return next(
            event for event in self.pages.input_events() if event.startswith("size:")
        )

    def click(self, viewer: ScriptedViewer, x: int, y: int) -> None:
        viewer.send({"type": "move", "x": x, "y": y})
        for kind in ("down", "up"):
            viewer.send({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1})

    def test_the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened_sign_in()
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
            session, tab_id = self.opened_sign_in()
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


@engine_specific(
    Engine.CAMOUFOX,
    Engine.FIREFOX_PATCHED,
    covered_by="the 0005 behaviour test on Mozilla's build",
)
class HandoffDoubleClickTests(HandoffLiveHarness, unittest.TestCase):
    def test_a_persons_double_click_reaches_the_page_as_one(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _tab_id = self.opened("rename.html", DOUBLE_CLICK, "size:")
            _connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "move", "x": 200, "y": 130})
            for clicks in (1, 2):
                for kind in ("down", "up"):
                    viewer.send(
                        {
                            "type": kind,
                            "x": 200,
                            "y": 130,
                            "button": "left",
                            "clicks": clicks,
                        }
                    )

            self.assert_event("dblclick:true:2")
            self.assertEqual(
                ["click:1", "click:2"],
                [
                    event
                    for event in self.pages.input_events()
                    if event.startswith("click:")
                ],
            )
            viewer.send({"type": "cancel"})
            viewer.receive_message("ended")
