from __future__ import annotations

import json
import time
import unittest
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Final, cast
from unittest import mock

from betake.firefox_driver import FirefoxDriver
from tests.broker_test_support import RunningBroker
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.handoff_live_support import EVENT_TIMEOUT, HandoffLiveHarness
from tests.handoff_viewer_support import ScriptedViewer, wait_until
from tests.live_engines import engine_neutral, engine_specific

PAGE_PREFIX: Final = "touch:"
TOUCH: Final = (
    "<html><head><title>Touch</title><style>"
    "body{margin:0;height:8000px;background:linear-gradient(#eee,#9ad)}"
    "#field{position:fixed;left:60px;top:80px;width:240px;height:64px;"
    "box-sizing:border-box;font:16px/20px monospace;padding:4px;"
    "border:1px solid #333}"
    "#secret{position:fixed;left:60px;top:180px;width:240px;height:32px}"
    "#pad{position:fixed;left:400px;top:80px;width:200px;height:120px;"
    "background:#9ad}"
    "</style></head><body>"
    '<textarea id="field"></textarea><input id="secret" type="password">'
    '<div id="pad"></div>'
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "const batch=[];let sent=0;let moves=0;let dragged=0;let wheels=[0,0,true];"
    "const push=(...entry)=>batch.push(entry);"
    "addEventListener('mousemove',(event)=>{moves+=1;"
    "if(event.buttons&1)dragged+=1;},true);"
    "addEventListener('mousedown',(event)=>{dragged=0;"
    "push('down',event.isTrusted,event.button,event.target.id);},true);"
    "addEventListener('mouseup',(event)=>push('up',event.isTrusted,event.button,"
    "dragged),true);"
    "addEventListener('click',(event)=>{push('click',event.isTrusted,"
    "event.target.id,event.detail,moves);moves=0;},true);"
    "addEventListener('dblclick',(event)=>push('dblclick',event.isTrusted,"
    "event.target.id),true);"
    "addEventListener('contextmenu',(event)=>{event.preventDefault();"
    "push('contextmenu',event.isTrusted,event.target.id);},true);"
    "addEventListener('wheel',(event)=>{wheels[0]+=event.deltaX;"
    "wheels[1]+=event.deltaY;wheels[2]=wheels[2]&&event.isTrusted;},"
    "{passive:true,capture:true});"
    "addEventListener('keydown',(event)=>push('key',event.isTrusted,event.key),"
    "true);"
    "const field=document.getElementById('field');"
    "field.addEventListener('input',()=>push('value',field.value));"
    "const changed=(what)=>push('viewport',what,visualViewport.width,"
    "visualViewport.height,visualViewport.scale,visualViewport.offsetLeft,"
    "visualViewport.offsetTop,innerWidth,innerHeight,scrollX,scrollY);"
    "addEventListener('resize',()=>changed('resize'));"
    "visualViewport.addEventListener('resize',()=>changed('visual-resize'));"
    "visualViewport.addEventListener('scroll',()=>changed('visual-scroll'));"
    "for(const query of ['(orientation: portrait)','(max-width: 800px)',"
    "'(pointer: coarse)','(hover: none)','(min-resolution: 2dppx)',"
    "'(prefers-reduced-motion: reduce)'])"
    "matchMedia(query).addEventListener('change',()=>changed(query));"
    "addEventListener('pagehide',()=>report('pagehide'));"
    "let shown='';"
    "setInterval(()=>{const now=[scrollX,scrollY,wheels[0],wheels[1],wheels[2]]"
    ".join(',');if(now!==shown){shown=now;push('scroll',scrollX,scrollY,"
    "wheels[0],wheels[1],wheels[2]);}"
    "if(batch.length){"
    f"report('{PAGE_PREFIX}'+(sent++)+':'+JSON.stringify(batch.splice(0)));}}}},20);"
    "setTimeout(()=>report('ready:'+innerWidth+'x'+innerHeight),1000);"
    "</script></body></html>"
)
PAD: Final = {"x": 500, "y": 140}
FIELD: Final = (60.0, 80.0, 240.0, 64.0)
PAN_POINT: Final = {"x": 700, "y": 400}
DRAG_PIXELS: Final = 400.0
DRAG_UPDATES: Final = 20
MOMENTUM_DECAY: Final = 0.9
MOMENTUM_UPDATES: Final = 30
SIDEWAYS_PIXELS: Final = 300.0
UPDATE_SECONDS: Final = 1 / 60
DRAG_FRAMES: Final = 30
RECT_TOLERANCE_PX: Final = 1.5
SETTLE_SECONDS: Final = 1.0


def momentum() -> list[float]:
    speed = DRAG_PIXELS / DRAG_UPDATES
    return [speed * MOMENTUM_DECAY ** (index + 1) for index in range(MOMENTUM_UPDATES)]


def page_entries(events: list[str]) -> list[list[object]]:
    batches: dict[int, list[list[object]]] = {}
    for event in events:
        if event.startswith(PAGE_PREFIX):
            number, batch = event.removeprefix(PAGE_PREFIX).split(":", 1)
            batches[int(number)] = json.loads(batch)
    return [entry for number in sorted(batches) for entry in batches[number]]


@dataclass(frozen=True)
class Scroll:
    x: float
    y: float
    wheel_x: float
    wheel_y: float
    trusted: bool


class TouchHandoff:
    def __init__(self, harness: HandoffLiveHarness, viewer: ScriptedViewer) -> None:
        self.harness = harness
        self.viewer = viewer
        self.settled_viewport = len(self.kinds("viewport"))

    def viewport_changes(self) -> list[list[object]]:
        return self.kinds("viewport")[self.settled_viewport :]

    def entries(self) -> list[list[object]]:
        return page_entries(self.harness.pages.input_events())

    def kinds(self, kind: str) -> list[list[object]]:
        return [entry[1:] for entry in self.entries() if entry[0] == kind]

    def wait_for(self, kind: str, count: int = 1) -> list[list[object]]:
        wait_until(lambda: len(self.kinds(kind)) >= count, EVENT_TIMEOUT)
        return self.kinds(kind)

    def scroll(self) -> Scroll:
        scrolls = self.kinds("scroll")
        if not scrolls:
            return Scroll(0, 0, 0, 0, True)
        x, y, wheel_x, wheel_y, trusted = scrolls[-1]
        return Scroll(
            float(cast("float", x)),
            float(cast("float", y)),
            float(cast("float", wheel_x)),
            float(cast("float", wheel_y)),
            bool(trusted),
        )

    def settled_scroll(self) -> Scroll:
        while True:
            before = len(self.harness.pages.input_events())
            time.sleep(SETTLE_SECONDS)
            if len(self.harness.pages.input_events()) == before:
                return self.scroll()

    def tap(self, point: Mapping[str, float], clicks: int = 1, button: str = "left"):
        self.viewer.send({"type": "tap", **point, "button": button, "clicks": clicks})

    def field(self, **expected: object) -> dict[str, object]:
        deadline = time.monotonic() + EVENT_TIMEOUT
        while time.monotonic() < deadline:
            message = self.viewer.receive_message("field")
            if all(message.get(key) == value for key, value in expected.items()):
                return message
        raise AssertionError(f"no field report with {expected}")

    def caret(self, below: float = -1.0) -> dict[str, float]:
        deadline = time.monotonic() + EVENT_TIMEOUT
        while time.monotonic() < deadline:
            caret = self.field(editable=True)["caret"]
            if isinstance(caret, dict) and caret["y"] > below:
                return cast("dict[str, float]", caret)
        raise AssertionError(f"no caret report below {below}")

    def pan(self, deltas: list[tuple[float, float]]) -> None:
        self.viewer.send(
            {"type": "pan", "phase": "begin", **PAN_POINT, "dx": 0, "dy": 0}
        )
        for dx, dy in deltas:
            time.sleep(UPDATE_SECONDS)
            self.viewer.send(
                {"type": "pan", "phase": "update", **PAN_POINT, "dx": dx, "dy": dy}
            )
        self.viewer.send({"type": "pan", "phase": "end", **PAN_POINT, "dx": 0, "dy": 0})


def near(rect: object, expected: tuple[float, float, float, float]) -> bool:
    if not isinstance(rect, dict):
        return False
    shown = (rect["x"], rect["y"], rect["width"], rect["height"])
    return all(
        abs(float(value) - want) <= RECT_TOLERANCE_PX
        for value, want in zip(shown, expected, strict=True)
    )


class TouchHarness(HandoffLiveHarness):
    @contextmanager
    def touch_handoff(self) -> Iterator[TouchHandoff]:
        with RunningBroker(self.counted_broker(), start_browser=False):
            (self.root / "fixture-pages" / "touch.html").write_text(
                TOUCH, encoding="utf-8"
            )
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.index_url)
            self.session_result(session, "open", self.page_url("touch.html"))
            wait_until(
                lambda: any(
                    event.startswith("ready:") for event in self.pages.input_events()
                ),
                EVENT_TIMEOUT,
            )
            _connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_message("handoff")
            viewer.receive_frame()
            try:
                yield TouchHandoff(self, viewer)
            finally:
                viewer.send({"type": "cancel"})
            viewer.receive_message("ended")


@engine_neutral
class HandoffTouchTests(TouchHarness, unittest.TestCase):
    def test_each_gesture_reaches_the_page_as_trusted_mouse_and_scroll_input(
        self,
    ) -> None:
        with self.touch_handoff() as touch:
            touch.tap(PAD)
            [click] = touch.wait_for("click")
            trusted, target, detail, moves = click
            self.assertEqual([True, "pad", 1], [trusted, target, detail], click)
            self.assertGreater(cast("int", moves), 1, click)

            touch.tap(PAD)
            touch.tap(PAD, clicks=2)
            self.assertEqual([[True, "pad"]], touch.wait_for("dblclick"))

            touch.tap(PAD, button="right")
            self.assertIn([True, 2, "pad"], touch.wait_for("down", 4))
            ups = len(touch.wait_for("up", 4))
            touch.viewer.send({"type": "down", **PAD, "button": "left", "clicks": 1})
            points: list[dict[str, float]] = []
            for frame in range(1, DRAG_FRAMES + 1):
                time.sleep(UPDATE_SECONDS)
                points = [
                    {"x": PAD["x"] - step * 2, "y": PAD["y"] + step, "t": step * 8}
                    for step in (2 * frame - 1, 2 * frame)
                ]
                touch.viewer.send({"type": "moves", "points": points})
            touch.viewer.send(
                {"type": "up", **points[-1], "button": "left", "clicks": 1}
            )
            up = touch.wait_for("up", ups + 1)[-1]
            self.assertEqual([True, 0], up[:2], up)
            self.assertGreaterEqual(cast("int", up[2]), DRAG_FRAMES // 2, up)

            self.assertEqual([], touch.viewport_changes())

    def test_a_one_finger_drag_scrolls_by_its_distance_and_momentum_and_never_navigates(
        self,
    ) -> None:
        with self.touch_handoff() as touch:
            glide = momentum()
            step = DRAG_PIXELS / DRAG_UPDATES
            touch.pan([(0.0, step)] * DRAG_UPDATES + [(0.0, each) for each in glide])
            scrolled = touch.settled_scroll()
            expected = DRAG_PIXELS + sum(glide)
            self.assertAlmostEqual(expected, scrolled.y, delta=1.0)
            self.assertAlmostEqual(expected, scrolled.wheel_y, delta=1.0)
            self.assertTrue(scrolled.trusted)

            touch.pan([(-SIDEWAYS_PIXELS / DRAG_UPDATES, 0.0)] * DRAG_UPDATES)
            touch.pan([(SIDEWAYS_PIXELS / DRAG_UPDATES, 0.0)] * DRAG_UPDATES)
            sideways = touch.settled_scroll()
            self.assertEqual(0, sideways.x)
            self.assertAlmostEqual(expected, sideways.y, delta=1.0)
            self.assertNotIn("pagehide", self.pages.input_events())
            self.assertEqual([], touch.viewport_changes())

    def test_typing_reaches_the_tapped_field_and_its_report_follows_the_caret(
        self,
    ) -> None:
        with self.touch_handoff() as touch:
            touch.tap({"x": 180, "y": 110})
            empty = touch.field(editable=True, password=False)
            self.assertTrue(near(empty["rect"], FIELD), empty)

            touch.viewer.send({"type": "text", "text": "hello"})
            wait_until(lambda: ["hello"] in touch.kinds("value"), EVENT_TIMEOUT)
            first = touch.caret()
            touch.viewer.send({"type": "key", "key": "Backspace"})
            touch.viewer.send({"type": "key", "key": "Enter"})
            touch.viewer.send({"type": "text", "text": "x"})
            wait_until(lambda: ["hell\nx"] in touch.kinds("value"), EVENT_TIMEOUT)
            keys = [entry for entry in touch.kinds("key") if entry[1] != "Shift"]
            self.assertIn([True, "Backspace"], keys)
            self.assertIn([True, "Enter"], keys)
            self.assertTrue(all(entry[0] is True for entry in keys), keys)
            second = touch.caret(below=first["y"])
            self.assertTrue(near(empty["rect"], FIELD), second)

            touch.tap({"x": 180, "y": 196})
            self.assertTrue(touch.field(editable=True, password=True)["password"])
            touch.tap(PAD)
            touch.field(editable=False)
            self.assertEqual([], touch.viewport_changes())


@engine_specific(
    *FIREFOX_ENGINES,
    covered_by="tests.test_firefox_handoff.TouchPlanTests",
)
class HandoffNativePanTests(TouchHarness, unittest.TestCase):
    def test_a_drag_runs_as_a_native_touchpad_pan_and_a_tap_glides_then_clicks(
        self,
    ) -> None:
        runs: list[list[dict[str, object]]] = []
        call = FirefoxDriver._call

        async def recorded(
            driver: FirefoxDriver,
            method: str,
            params: Mapping[str, object] | None = None,
        ) -> object:
            if method == "input_run" and params is not None:
                runs.append(list(cast("list[dict[str, object]]", params["steps"])))
            return await call(driver, method, params)

        with (
            mock.patch.object(FirefoxDriver, "_call", recorded),
            self.touch_handoff() as touch,
        ):
            touch.tap(PAD)
            touch.wait_for("click")
            kinds = [step["kind"] for step in runs[-1]]
            self.assertEqual(["down", "up"], kinds[-2:])
            self.assertGreater(kinds.count("move"), 1)
            start = len(runs)
            touch.pan([(0.0, DRAG_PIXELS / DRAG_UPDATES)] * DRAG_UPDATES)
            scrolled = touch.settled_scroll()
            self.assertAlmostEqual(DRAG_PIXELS, scrolled.y, delta=1.0)
            pans = [
                step for run in runs[start:] for step in run if step["kind"] != "move"
            ]
            self.assertEqual({"pan"}, {step["kind"] for step in pans})
            self.assertEqual("begin", pans[0]["phase"])
            self.assertEqual("end", pans[-1]["phase"])
            self.assertAlmostEqual(
                DRAG_PIXELS, sum(cast("float", step["dy"]) for step in pans)
            )


if __name__ == "__main__":
    unittest.main()
