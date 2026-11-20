from __future__ import annotations

import dataclasses
import json
import threading
import time
import unittest
from collections.abc import Sequence
from http.server import ThreadingHTTPServer
from typing import cast

from betake.driver import FIXED_OUT_OF_VIEW_DETAIL
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import BrowsingSettings, Platform, engine_neutral, quarantined
from tests.live_support import (
    QuietHandler,
)

LONG = (
    "<html><head><title>Long</title><style>"
    "body{margin:0;height:9000px;font-family:sans-serif}"
    "#editor{position:fixed;left:80px;top:80px;width:520px;height:420px;"
    "background:#fff;border:1px solid #333}"
    "#editor h2{height:60px;margin:0}"
    "#inner{height:340px;overflow:auto}#inner div{height:1400px}"
    "#status{position:fixed;right:10px;bottom:10px}"
    "</style></head><body>"
    '<div id="editor" role="dialog" aria-label="Editor"><h2>Editor</h2>'
    '<div id="inner"><div>inner content</div></div></div>'
    '<p id="status">long ready</p>'
    "<script>"
    "const inner=document.getElementById('inner');"
    "inner.addEventListener('scroll',()=>{"
    "document.getElementById('status').textContent='inner '+inner.scrollTop;});"
    "</script></body></html>"
)

SHORT = (
    "<html><head><title>Short</title><style>body{margin:0}"
    "#locked{width:200px;height:100px;overflow:hidden}#locked div{height:600px}"
    "</style></head><body>"
    '<div id="locked" role="region" aria-label="Locked"><div>locked</div></div>'
    '<p id="status">long ready</p></body></html>'
)

WHEELED = (
    "<!doctype html><html><head><title>Wheeled</title><style>"
    "body{margin:0;height:9000px;font-family:sans-serif}"
    "#pane{position:fixed;left:40px;top:60px;width:300px;height:160px;"
    "overflow:auto;background:#eef}#pane div{height:4000px}"
    "</style></head><body>"
    '<div id="pane" role="region" aria-label="Pane"><div>pane ready</div></div>'
    "<script>(()=>{"
    "let sequence=0,pending=[];"
    "setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];"
    "fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);"
    "const pane=document.getElementById('pane');"
    "const at=()=>({page:scrollY,pane:pane.scrollTop});"
    "window.addEventListener('wheel',event=>pending.push({sequence:sequence++,"
    "type:'wheel',mode:event.deltaMode,dx:event.deltaX,dy:event.deltaY,"
    "inPane:pane.contains(event.target),ratio:devicePixelRatio,...at()}),"
    "{capture:true,passive:true});"
    "window.addEventListener('scroll',()=>pending.push({sequence:sequence++,"
    "type:'scroll',...at()}),{capture:true,passive:true});"
    "})();</script></body></html>"
)
CUT_OFF = (
    "<!doctype html><html><head><title>Cut off</title><style>"
    "body{margin:0;height:9000px;font-family:sans-serif}"
    ".pane{width:240px;height:200px;overflow:auto;background:#eef}"
    ".pane div{height:4000px}"
    "#partly{position:fixed;left:20px;bottom:-60px}"
    "#flowing{position:absolute;left:300px;top:calc(100vh - 80px)}"
    "#below{position:fixed;left:300px;top:calc(100vh + 40px)}"
    "</style></head><body>"
    + "".join(
        f'<div id="{name.lower()}" class="pane" role="region" aria-label="{name}">'
        f"<div>{name.lower()} ready</div></div>"
        for name in ("Partly", "Flowing", "Below")
    )
    + "<script>(()=>{"
    "let sequence=0,pending=[];"
    "setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];"
    "fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);"
    "const panes=[...document.querySelectorAll('.pane')];"
    "const at=()=>({page:scrollY,"
    "panes:Object.fromEntries(panes.map(pane=>[pane.id,pane.scrollTop]))});"
    "window.addEventListener('wheel',event=>pending.push({sequence:sequence++,"
    "type:'wheel',dy:event.deltaY,"
    "pane:(panes.find(pane=>pane.contains(event.target))||{id:null}).id,"
    "...at()}),{capture:true,passive:true});"
    "window.addEventListener('scroll',()=>pending.push({sequence:sequence++,"
    "type:'scroll',...at()}),{capture:true,passive:true});"
    "})();</script></body></html>"
)
TWO_DEVICE_PIXELS = {"layout.css.devPixelsPerPx": "2"}
PIXEL_DELTAS = 0
QUIET_SECONDS = 0.5
REFUSAL_SECONDS = 10.0
RECORD_TIMEOUT_SECONDS = 20.0

Event = dict[str, object]


class WheelRecord:
    def __init__(self, page: str = WHEELED) -> None:
        self.events: list[Event] = []
        self._arrived = threading.Condition()
        self._last = time.monotonic()
        record = self

        class Handler(QuietHandler):
            def do_GET(self) -> None:
                body = page.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                _ = self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                batch = cast("list[Event]", json.loads(self.rfile.read(length)))
                with record._arrived:
                    record.events.extend(batch)
                    record._last = time.monotonic()
                    record._arrived.notify_all()
                self.send_response(204)
                self.end_headers()

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/wheeled.html"

    def settled(self) -> list[Event]:
        deadline = time.monotonic() + RECORD_TIMEOUT_SECONDS
        with self._arrived:
            while (
                time.monotonic() - self._last < QUIET_SECONDS
                and time.monotonic() < deadline
            ):
                self._arrived.wait(QUIET_SECONDS)
            return sorted(self.events, key=lambda event: cast("int", event["sequence"]))

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


@dataclasses.dataclass(frozen=True)
class Turned:
    report: dict[str, object]
    wheels: list[Event]
    page: float
    pane: float

    @property
    def wheeled(self) -> float:
        return sum(cast("float", wheel["dy"]) for wheel in self.wheels)

    @property
    def modes(self) -> set[object]:
        return {wheel["mode"] for wheel in self.wheels}

    @property
    def ratios(self) -> set[object]:
        return {wheel["ratio"] for wheel in self.wheels}


class RecordedWheels(InProcessLiveHarness):
    page = WHEELED

    def setUp(self) -> None:
        super().setUp()
        self.record = WheelRecord(self.page)
        self.addCleanup(self.record.close)

    def browsing_settings(self) -> BrowsingSettings:
        settings = super().browsing_settings()
        return dataclasses.replace(settings, firefox_prefs=TWO_DEVICE_PIXELS)

    def turned(self, session: str, *command: str) -> Turned:
        start = len(self.record.settled())
        report = self.session_result(session, *command)
        events: Sequence[Event] = self.record.settled()
        last = events[-1] if events else {"page": 0, "pane": 0}
        return Turned(
            report,
            [event for event in events[start:] if event["type"] == "wheel"],
            cast("float", last["page"]),
            cast("float", last["pane"]),
        )


@engine_neutral
class LiveWheelDistanceTests(RecordedWheels, unittest.TestCase):
    @quarantined(572, Platform.LINUX)
    def test_a_wheel_of_n_css_pixels_moves_its_scroller_n_pixels(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.record.url)
            self.session_result(session, "wait", "--text", "pane ready")
            found = self.session_result(session, "find", "role", "region")
            pane = str(cast("list[dict[str, object]]", found["matches"])[0]["ref"])

            in_pane = self.turned(session, "scroll", pane, "down", "300")
            on_page = self.turned(session, "scroll", "down", "600")

        for name, turned, scroller, asked in (
            ("pane", in_pane, in_pane.pane, 300),
            ("page", on_page, on_page.page, 600),
        ):
            with self.subTest(scroller=name):
                self.assertEqual(
                    {"direction": "down", "moved": asked}, turned.report["scroll"]
                )
                self.assertEqual(asked, scroller)
                self.assertTrue(turned.wheels)
                self.assertEqual(
                    [], [w for w in turned.wheels if w["inPane"] != (name == "pane")]
                )
                self.assertEqual({PIXEL_DELTAS}, turned.modes)
                self.assertEqual({2}, turned.ratios)
                self.assertEqual(asked, turned.wheeled)


@engine_neutral
class LiveCutOffScrollerTests(RecordedWheels, unittest.TestCase):
    page = CUT_OFF

    def pane(self, session: str, name: str) -> str:
        found = self.session_result(session, "find", "role", "region", "--name", name)
        matches = cast("list[dict[str, object]]", found["matches"])
        self.assertEqual(1, len(matches), matches)
        return str(matches[0]["ref"])

    def recorded(
        self, session: str, *command: str
    ) -> tuple[dict[str, object], list[Event]]:
        start = len(self.record.settled())
        report = self.session_result(session, *command)
        return report, self.record.settled()[start:]

    @quarantined(572, Platform.LINUX)
    def test_a_scroller_cut_off_by_the_viewport_wheels_over_its_visible_part(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.record.url)
            self.session_result(session, "wait", "--text", "partly ready")
            scrolled = {
                name: self.recorded(
                    session, "scroll", self.pane(session, name), "down", "300"
                )
                for name in ("Partly", "Flowing")
            }
            below = self.pane(session, "Below")
            start = len(self.record.settled())
            began = time.monotonic()
            refused = self.session_error(session, "scroll", below, "down", "300")
            refusing = time.monotonic() - began
            after_refusal = self.record.settled()[start:]

        for name, (report, events) in scrolled.items():
            with self.subTest(pane=name):
                wheels = [event for event in events if event["type"] == "wheel"]
                last = events[-1] if events else {}
                self.assertEqual({"direction": "down", "moved": 300}, report["scroll"])
                self.assertTrue(wheels)
                self.assertEqual({name.lower()}, {wheel["pane"] for wheel in wheels})
                self.assertEqual(300, sum(cast("float", w["dy"]) for w in wheels))
                self.assertEqual(
                    300,
                    cast("dict[str, float]", last.get("panes", {})).get(name.lower()),
                )
                self.assertEqual(0, last.get("page"))
        self.assertEqual("invalid_target", refused["code"], refused)
        self.assertEqual(FIXED_OUT_OF_VIEW_DETAIL, refused["detail"])
        self.assertLess(refusing, REFUSAL_SECONDS)
        self.assertEqual([], after_refusal)


@engine_neutral
class LiveScrollTests(InProcessLiveHarness, unittest.TestCase):
    def opened(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/" + name
        self.start_browser()
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", "long ready")
        return session

    def ref_of(self, session: str, role: str, name: str) -> str:
        found = self.session_result(session, "find", "role", role, "--name", name)
        matches = cast("list[dict[str, object]]", found["matches"])
        self.assertEqual(1, len(matches), matches)
        return str(matches[0]["ref"])

    @quarantined(572, Platform.LINUX)
    def test_a_long_scroll_moves_its_whole_distance_and_stops_at_the_top(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("long.html", LONG)

            down = self.session_result(session, "scroll", "down", "3000")
            up = self.session_result(session, "scroll", "up", "4000")
            plain = self.cli(session, "scroll", "up", "500")

        self.assertEqual([0, 3000], down["scrolled"])
        self.assertEqual({"direction": "down", "moved": 3000}, down["scroll"])
        self.assertEqual([0, -3000], up["scrolled"])
        self.assertEqual(
            {"direction": "up", "moved": 3000, "asked": 4000, "stop": "edge"},
            up["scroll"],
        )
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(
            "did not scroll up: already at the top\nno interactive changes\n",
            plain.stdout,
        )

    @quarantined(572, Platform.LINUX)
    def test_a_dialog_scroll_moves_the_inner_area_that_holds_its_content(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("long.html", LONG)
            editor = self.ref_of(session, "dialog", "Editor")

            inner = self.session_result(session, "scroll", editor, "down", "400")
            self.session_result(session, "wait", "--text", "inner 400")
            past_end = self.session_result(session, "scroll", editor, "down", "2000")

        self.assertNotIn("scrolled", inner)
        self.assertEqual({"direction": "down", "moved": 400}, inner["scroll"])
        self.assertNotIn("scrolled", past_end)
        self.assertEqual(
            {"direction": "down", "moved": 660, "asked": 2000, "stop": "edge"},
            past_end["scroll"],
        )

    def test_a_scroll_where_nothing_can_scroll_says_so(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("short.html", SHORT)
            locked = self.ref_of(session, "region", "Locked")

            refused = self.session_result(session, "scroll", locked, "down", "200")

        self.assertEqual(
            {
                "changed": False,
                "scroll": {
                    "direction": "down",
                    "moved": 0,
                    "asked": 200,
                    "stop": "unscrollable",
                },
            },
            refused,
        )


if __name__ == "__main__":
    unittest.main()
