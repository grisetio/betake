from __future__ import annotations

import asyncio
import re
import socket
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import cast
from unittest import mock
from urllib.parse import quote, unquote

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral, parallel_live
from tests.live_support import LiveHarness

CHALLENGE = (
    "<html><body><p id=prompt>Pick every tile</p><div id=tiles>"
    + "".join(f"<button type=button>Tile {index}</button>" for index in range(1, 4))
    + "<button type=button id=redraw>Redraw</button>"
    "<button type=button id=next>Next challenge</button>"
    "<button type=button id=finish>Finish</button></div><script>"
    "const tiles=document.getElementById('tiles');"
    "document.addEventListener('click',event=>{const id=event.target.id;"
    "if(id==='redraw'){tiles.innerHTML=tiles.innerHTML;"
    "document.getElementById('prompt').textContent='Pick every redrawn tile';}"
    "if(id==='next')location.href='frame.html?round=2';"
    "if(id==='finish')location.href='frame-done.html';});"
    "</script></body></html>"
)
RANGE = (
    "<html><body style='margin:0'><label style='display:block;margin:20px'>Volume "
    "<input id=volume type=range min=0 max=100 value=0 "
    "style='width:200px;margin:0;padding:0'></label><p id=state>volume 0</p><script>"
    "const volume=document.getElementById('volume');"
    "volume.addEventListener('input',()=>{"
    "document.getElementById('state').textContent='volume '+volume.value;});"
    "</script></body></html>"
)
KNOB = (
    "<html><head><style>body{margin:0}"
    "#track{position:relative;width:300px;height:40px;background:#ddd;margin:20px}"
    "#knob{position:absolute;left:0;top:0;width:40px;height:40px;background:#36c;"
    "cursor:pointer}</style></head><body><div id=track><div id=knob></div></div>"
    "<p id=state>slide to verify</p><button type=button>Refresh</button><script>"
    "const knob=document.getElementById('knob');let from=null;"
    "knob.addEventListener('pointerdown',event=>{"
    "from=event.clientX-knob.offsetLeft;knob.setPointerCapture(event.pointerId);});"
    "knob.addEventListener('pointermove',event=>{if(from===null)return;"
    "knob.style.left=Math.max(0,Math.min(260,event.clientX-from))+'px';});"
    "knob.addEventListener('pointerup',()=>{from=null;"
    "document.getElementById('state').textContent='slid to '+knob.style.left;});"
    "</script></body></html>"
)
DONE = "<html><body><p>Verified</p><button type=button>Done</button></body></html>"
WATCHED = (
    "<html><body><p id=state>waiting</p><button type=button>Probe</button><script>"
    "const before=new Set(Object.getOwnPropertyNames(window));"
    "document.querySelector('button').addEventListener('click',()=>setTimeout(()=>{"
    "const added=Object.getOwnPropertyNames(window).filter(name=>!before.has(name));"
    "document.getElementById('state').textContent="
    "'added: '+(added.join(' ')||'none');},50));"
    "</script></body></html>"
)
HELD_RESPONSE_SECONDS = 10.0
EARLY_SETTLE_SHARE = 0.5
PREVENT = "navigation.addEventListener('navigate',event=>event.preventDefault());"
INTERCEPT = (
    "navigation.addEventListener('navigate',event=>event.intercept("
    "{handler:()=>new Promise(done=>setTimeout(done,100))}));"
)


def on_go(action: str) -> str:
    return f"document.getElementById('go').addEventListener('click',()=>{{{action}}});"


def go_link(href: str, script: str = "") -> tuple[str, str]:
    return f'<a id=go href="{href}">Go</a>', script


def go_button(action: str) -> tuple[str, str]:
    return "<button type=button id=go>Go</button>", on_go(action)


class EndingNavigations:
    def __init__(self) -> None:
        self.released = threading.Event()
        with socket.socket() as closed:
            closed.bind(("127.0.0.1", 0))
            self.refused_port = cast("int", closed.getsockname()[1])
        self.frames: dict[str, tuple[str, str]] = {}
        served = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                served.serve(self)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def frame_url(self, label: str, go: tuple[str, str]) -> str:
        control, script = go
        self.frames[label] = (
            control.replace("REFUSED_PORT", str(self.refused_port)),
            script,
        )
        port = self._server.server_address[1]
        return f"http://localhost:{port}/frame/{quote(label)}"

    def serve(self, handler: BaseHTTPRequestHandler) -> None:
        path = handler.path
        html = ("Content-Type", "text/html; charset=utf-8")
        if path.startswith("/frame/"):
            label = unquote(path.removeprefix("/frame/"))
            control, script = self.frames[label]
            page = (
                f"<html><body><p>Frame {label} ready</p>{control}"
                f"<script>{script}</script></body></html>"
            )
            self.respond(handler, 200, page.encode(), html)
        elif path == "/next":
            self.respond(handler, 200, b"<html><body>Next page</body></html>", html)
        elif path in {"/status/204", "/status/205"}:
            self.respond(handler, int(path.removeprefix("/status/")), b"")
        elif path == "/attachment":
            self.respond(
                handler,
                200,
                b"attachment body",
                ("Content-Type", "text/plain"),
                ("Content-Disposition", 'attachment; filename="ending.txt"'),
            )
        elif path == "/held":
            self.released.wait(HELD_RESPONSE_SECONDS)
            self.respond(handler, 200, b"<html><body>Held page</body></html>", html)
        elif path == "/x-frame-options":
            self.respond(
                handler,
                200,
                b"<html><body>Denied</body></html>",
                html,
                ("X-Frame-Options", "DENY"),
            )
        elif path == "/frame-ancestors":
            self.respond(
                handler,
                200,
                b"<html><body>Denied</body></html>",
                html,
                ("Content-Security-Policy", "frame-ancestors 'none'"),
            )
        else:
            self.respond(handler, 404, b"")

    @staticmethod
    def respond(
        handler: BaseHTTPRequestHandler,
        status: int,
        body: bytes,
        *headers: tuple[str, str],
    ) -> None:
        try:
            handler.send_response(status)
            for name, value in headers:
                handler.send_header(name, value)
            handler.send_header("Content-Length", str(len(body)))
            handler.end_headers()
            _ = handler.wfile.write(body)
        except OSError:
            pass

    def close(self) -> None:
        self.released.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def marker_ref(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise AssertionError(f"no marker for {label!r} in {content!r}")
    return match.group(1)


@parallel_live
@engine_neutral
class LiveFrameChangeTests(LiveHarness, unittest.TestCase):
    shared_broker = True

    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def open_gate(self, frame: str, ready: str) -> str:
        frame_url = self.fixture_url("frame.html", frame).replace(
            "//127.0.0.1:", "//localhost:"
        )
        gate_url = self.fixture_url(
            "gate.html",
            "<html><head><title>Gate</title></head><body style='margin:0'>"
            "<h1>Gate</h1><button type=button>Outer</button><br>"
            f'<iframe width="480" height="240" src="{frame_url}"></iframe>'
            "</body></html>",
        )
        session = self.session_name()
        self.session_result(session, "tab", "new", gate_url)
        self.session_result(session, "wait", "--text", ready)
        return session

    def test_a_control_a_navigated_frame_shows_keeps_its_ref(self) -> None:
        self.fixture_url("frame-done.html", DONE)
        with self.broker():
            session = self.open_gate(CHALLENGE, "Pick every tile")
            content = str(self.session_result(session, "read")["content"])

            report = self.session_result(
                session, "click", marker_ref(content, "Finish")
            )

            appeared = cast("list[dict[str, str]]", report["appeared"])
            self.assertEqual(
                [("button", "Done")], [(row["role"], row["name"]) for row in appeared]
            )
            done_ref = appeared[0]["ref"]
            read = str(self.session_result(session, "read")["content"])
            self.assertEqual(done_ref, marker_ref(read, "Done"))
            snapshot = str(self.session_result(session, "snapshot", "-i")["content"])
            self.assertIn(f'button "Done" [ref={done_ref.removeprefix("@")}]', snapshot)

    def test_a_point_drag_on_a_slider_in_a_frame_is_not_called_ineffective(
        self,
    ) -> None:
        with self.broker():
            session = self.open_gate(RANGE, "volume 0")
            looked = self.session_result(session, "look")
            slider = next(
                row
                for row in cast("list[dict[str, object]]", looked["refs"])
                if row["role"] == "slider"
            )
            x, y, _width, height = cast("list[int]", slider["box"])

            report = self.session_result(
                session, "drag", "--from", f"{x + 4},{y + height // 2}", "--by", "90,0"
            )

            self.assertNotIn("no_effect", report)
            self.assertNotIn("volume 0", str(self.session_result(session, "read")))

    def test_a_drag_of_a_frame_slider_without_a_role_reports_it_moved(self) -> None:
        with self.broker():
            session = self.open_gate(KNOB, "slide to verify")
            looked = self.session_result(session, "look")
            knob = next(
                row
                for row in cast("list[dict[str, object]]", looked["refs"])
                if row["role"] == "clickable"
            )
            x, y, width, height = cast("list[int]", knob["box"])

            report = self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{y + height // 2}",
                "--by",
                "120,0",
            )

            self.assertNotIn("no_effect", report)
            moved = cast("list[dict[str, object]]", report["moved"])
            self.assertEqual([knob["ref"]], [row["ref"] for row in moved])
            self.assertIn("slid to", str(self.session_result(session, "read")))

    def test_a_click_that_replaces_a_frames_controls_reports_it(self) -> None:
        replaced = {"changed": True, "replaced": [{"frame": 1, "controls": 6}]}
        with self.broker():
            session = self.open_gate(CHALLENGE, "Pick every tile")
            content = str(self.session_result(session, "read")["content"])

            redrawn = self.session_result(
                session, "click", marker_ref(content, "Redraw")
            )
            self.session_result(session, "wait", "--text", "redrawn tile")
            content = str(self.session_result(session, "read")["content"])
            reloaded = self.session_result(
                session, "click", marker_ref(content, "Next challenge")
            )

        self.assertEqual(replaced, redrawn)
        self.assertEqual(replaced, reloaded)

    def test_the_page_cannot_see_the_navigation_watch(self) -> None:
        with self.broker():
            session = self.open_gate(WATCHED, "waiting")
            content = str(self.session_result(session, "read")["content"])

            self.session_result(session, "click", marker_ref(content, "Probe"))
            self.session_result(session, "wait", "--text", "added:")

            self.assertIn(
                "added: none", str(self.session_result(session, "read")["content"])
            )


@parallel_live
@engine_neutral
class LiveFrameNavigationEndTests(InProcessLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    @contextmanager
    def timed_settles(self) -> Iterator[list[tuple[float, float]]]:
        driver = self.in_process._driver
        settle = driver.settle
        timings: list[tuple[float, float]] = []

        async def timed(tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
            loop = asyncio.get_running_loop()
            began = loop.time()
            try:
                await settle(tab_id, quiet_ms=quiet_ms, timeout_ms=timeout_ms)
            finally:
                timings.append((loop.time() - began, timeout_ms / 1000))

        with mock.patch.object(driver, "settle", timed):
            yield timings

    def click_ending_navigations(
        self, cases: dict[str, tuple[str, str]]
    ) -> dict[str, tuple[dict[str, object], str]]:
        navigations = EndingNavigations()
        self.addCleanup(navigations.close)
        outcomes: dict[str, tuple[dict[str, object], str]] = {}
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            opening = ("tab", "new")
            for label, go in cases.items():
                frame_url = navigations.frame_url(label, go)
                gate_url = self.fixture_url(
                    "gate.html",
                    "<html><body style='margin:0'><h1>Gate</h1>"
                    f'<iframe width="480" height="240" src="{frame_url}"></iframe>'
                    "</body></html>",
                )
                self.session_result(session, *opening, gate_url)
                opening = ("open",)
                self.session_result(session, "wait", "--text", f"Frame {label} ready")
                content = str(self.session_result(session, "read")["content"])

                with self.timed_settles() as timings:
                    report = self.session_result(
                        session, "click", marker_ref(content, "Go")
                    )

                with self.subTest(label):
                    self.assertTrue(timings)
                    for spent, timeout in timings:
                        self.assertLess(spent, timeout * EARLY_SETTLE_SHARE)
                read = str(self.session_result(session, "read")["content"])
                outcomes[label] = (report, read)
        return outcomes

    def test_a_navigation_the_frame_cancels_or_handles_itself_ends_the_wait(
        self,
    ) -> None:
        outcomes = self.click_ending_navigations(
            {
                "prevented first": go_link("/next", PREVENT),
                "prevented last": go_link("/next", on_go(PREVENT)),
                "intercepted first": go_link("/next", INTERCEPT),
                "intercepted last": go_link("/next", on_go(INTERCEPT)),
            }
        )

        for label, (_report, read) in outcomes.items():
            self.assertIn(f"Frame {label} ready", read)

    def test_a_navigation_whose_response_keeps_the_document_ends_the_wait(
        self,
    ) -> None:
        outcomes = self.click_ending_navigations(
            {
                "no content": go_link("/status/204"),
                "reset content": go_link("/status/205"),
                "attachment": go_link("/attachment"),
            }
        )

        for label, (_report, read) in outcomes.items():
            self.assertIn(f"Frame {label} ready", read)
        self.assertIn("downloads", outcomes["attachment"][0])

    def test_a_stopped_or_superseded_navigation_ends_the_wait(self) -> None:
        outcomes = self.click_ending_navigations(
            {
                "stopped": go_button(
                    "location.href='/held';setTimeout(()=>window.stop(),100);"
                ),
                "superseded": go_button(
                    "location.href='/held';"
                    "setTimeout(()=>{location.href='/status/204';},100);"
                ),
            }
        )

        for label, (_report, read) in outcomes.items():
            self.assertIn(f"Frame {label} ready", read)

    def test_a_navigation_that_fails_into_an_error_page_ends_the_wait(self) -> None:
        outcomes = self.click_ending_navigations(
            {
                "refused": go_link("http://127.0.0.1:REFUSED_PORT/"),
                "x-frame-options": go_link("/x-frame-options"),
                "frame-ancestors": go_link("/frame-ancestors"),
            }
        )

        for label, (_report, read) in outcomes.items():
            self.assertNotIn(f"Frame {label} ready", read)


if __name__ == "__main__":
    unittest.main()
