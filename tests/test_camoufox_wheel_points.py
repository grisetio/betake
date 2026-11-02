from __future__ import annotations

import dataclasses
import json
import math
import threading
import time
import unittest
from collections.abc import Sequence
from dataclasses import dataclass
from http.server import ThreadingHTTPServer
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness, QuietHandler
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.live_engines import BrowsingSettings, engine_neutral

FIXED_BUTTONS = ("North", "West", "South", "East", "Up", "Down")
FAR_BUTTONS = ("Far one", "Far two", "Far three")
PAGE = (
    "<!doctype html><html><head><title>Wheel points</title><style>"
    "body{margin:0;height:9000px;font-family:sans-serif}"
    ".fixed{position:fixed;width:100px;height:30px}"
    "#pane{position:fixed;left:24px;top:140px;width:200px;height:120px;"
    "overflow:auto;background:#eef}#pane div{height:4000px}"
    ".far{position:absolute;left:40px;width:150px;height:40px}"
    "</style></head><body>"
    + "".join(
        f'<button class="fixed" style="left:{left}px;top:{top}px">{name}</button>'
        for name, (left, top) in zip(
            FIXED_BUTTONS,
            ((24, 12), (24, 52), (24, 92), (250, 12), (250, 52), (250, 92)),
            strict=True,
        )
    )
    + '<div id="pane" role="region" aria-label="Pane"><div>pane</div></div>'
    + "".join(
        f'<button class="far" style="top:{top}px">{name}</button>'
        for name, top in zip(FAR_BUTTONS, (700, 1400, 2100), strict=True)
    )
    + "<script>(()=>{"
    "let sequence=0,pending=[];"
    "setInterval(()=>{if(!pending.length)return;const batch=pending;pending=[];"
    "fetch('/events',{method:'POST',body:JSON.stringify(batch)});},50);"
    "const pane=document.getElementById('pane');"
    "const record=event=>{const root=document.documentElement;"
    "const box=pane.getBoundingClientRect();pending.push({"
    "sequence:sequence++,type:event.type,x:event.clientX,y:event.clientY,"
    "ratio:devicePixelRatio,inPane:pane.contains(event.target),"
    "view:[root.clientWidth/2,root.clientHeight/2],"
    "pane:[(box.left+box.right)/2,(box.top+box.bottom)/2]});};"
    "for(const type of ['pointermove','mousemove','wheel'])"
    "window.addEventListener(type,record,{capture:true,passive:true});"
    "})();</script></body></html>"
)
TWO_DEVICE_PIXELS = {"layout.css.devPixelsPerPx": "2"}
QUIET_SECONDS = 0.5
RECORD_TIMEOUT_SECONDS = 20.0
CENTRE_CLEARANCE_PX = 4.0
SAME_POSITION_PX = 0.01
ROUNDED_TO_CSS_PIXEL = 0.5

Event = dict[str, object]
Position = tuple[float, float]


class WheelRecord:
    def __init__(self) -> None:
        self.events: list[Event] = []
        self._arrived = threading.Condition()
        self._last = time.monotonic()
        record = self

        class Handler(QuietHandler):
            def do_GET(self) -> None:
                body = PAGE.encode("utf-8")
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
        return f"http://127.0.0.1:{self._server.server_address[1]}/wheel.html"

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


def position(event: Event) -> Position:
    return float(cast("float", event["x"])), float(cast("float", event["y"]))


def same(first: Position, second: Position) -> bool:
    return math.hypot(first[0] - second[0], first[1] - second[1]) < SAME_POSITION_PX


@dataclass(frozen=True)
class Wheel:
    event: Event
    mouse: Position | None
    pointer: Position | None

    @property
    def jumped(self) -> bool:
        at = position(self.event)
        return (
            self.mouse is None
            or self.pointer is None
            or not same(self.mouse, at)
            or max(abs(self.pointer[0] - at[0]), abs(self.pointer[1] - at[1]))
            > ROUNDED_TO_CSS_PIXEL
        )

    @property
    def centred(self) -> bool:
        centres = [cast("list[float]", self.event["view"])]
        if self.event["inPane"]:
            centres.append(cast("list[float]", self.event["pane"]))
        x, y = position(self.event)
        return any(
            math.hypot(x - cx, y - cy) <= CENTRE_CLEARANCE_PX for cx, cy in centres
        )


def seq(event: Event) -> int:
    return cast("int", event["sequence"])


def wheels_of(events: Sequence[Event]) -> list[Wheel]:
    last: dict[object, Position] = {}
    wheels: list[Wheel] = []
    for event in events:
        if event["type"] == "wheel":
            wheels.append(Wheel(event, last.get("mousemove"), last.get("pointermove")))
        else:
            last[event["type"]] = position(event)
    return wheels


def rests(wheels: Sequence[Wheel]) -> list[Position]:
    rested: list[Position] = []
    for wheel in wheels:
        if wheel.pointer is not None and not (
            rested and same(rested[-1], wheel.pointer)
        ):
            rested.append(wheel.pointer)
    return rested


@engine_neutral
class CamoufoxWheelPointTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.record = WheelRecord()
        self.addCleanup(self.record.close)

    def browsing_settings(self) -> BrowsingSettings:
        settings = super().browsing_settings()
        if self.engine.name not in FIREFOX_ENGINES:
            return settings
        return dataclasses.replace(settings, firefox_prefs=TWO_DEVICE_PIXELS)

    def ref_of(self, session: str, role: str, name: str) -> str:
        found = self.session_result(session, "find", "role", role, "--name", name)
        matches = cast("list[dict[str, object]]", found["matches"])
        self.assertEqual(1, len(matches), matches)
        return str(matches[0]["ref"])

    def acted(self, session: str, *command: str) -> list[Position]:
        start = len(self.record.settled())
        self.session_result(session, *command)
        events = self.record.settled()
        return rests([w for w in wheels_of(events) if seq(w.event) >= start])

    def test_wheels_turn_where_the_pointer_rests_without_jumping_there(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.record.url)
            self.session_result(session, "wait", "--text", "pane")
            pane = self.ref_of(session, "region", "Pane")
            fixed = [self.ref_of(session, "button", n) for n in FIXED_BUTTONS]
            far = [self.ref_of(session, "button", n) for n in FAR_BUTTONS]
            turns: list[list[Position]] = []
            for index in range(len(FAR_BUTTONS)):
                self.acted(session, "click", fixed[2 * index])
                turns.append(self.acted(session, "scroll", "down", "300"))
                turns.append(self.acted(session, "scroll", pane, "down", "200"))
                turns.append(self.acted(session, "click", far[index]))
                self.acted(session, "click", fixed[2 * index + 1])
                turns.append(self.acted(session, "scroll", "up", "250"))
            events = self.record.settled()

        wheels = wheels_of(events)
        self.assertTrue(wheels)
        self.assertEqual([], [wheel.event for wheel in wheels if wheel.jumped])
        self.assertEqual([], [wheel.event for wheel in wheels if wheel.centred])
        turned = [point for turn in turns for point in turn]
        self.assertGreaterEqual(len(turned), 3 * len(FAR_BUTTONS), turns)
        self.assertEqual(
            [],
            [
                (first, second)
                for index, first in enumerate(turned)
                for second in turned[index + 1 :]
                if same(first, second)
            ],
        )
        if self.engine.name in FIREFOX_ENGINES:
            self.assertTrue(
                any(coordinate % 1 for point in turned for coordinate in point), turns
            )


if __name__ == "__main__":
    unittest.main()
