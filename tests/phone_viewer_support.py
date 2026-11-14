from __future__ import annotations

import time
import unittest
from contextlib import ExitStack
from typing import TYPE_CHECKING, Any

from tests.handoff_viewer_support import wait_until

if TYPE_CHECKING:
    from playwright.sync_api import Browser, CDPSession, Page, ViewportSize

PHONE = "Pixel 7"
INPUT_TIMEOUT = 10.0
SURFACE_SCRIPT = """
() => {
  const box = document.getElementById("surface").getBoundingClientRect();
  return {x: box.left, y: box.top, width: box.width, height: box.height};
}
"""
STAGE_SCRIPT = """
() => {
  const box = document.getElementById("stage").getBoundingClientRect();
  return {x: box.left, y: box.top, width: box.width, height: box.height};
}
"""
INPUT_EVENT_SCRIPT = """
(inputType) => document.getElementById("keys").dispatchEvent(
  new InputEvent("beforeinput", {inputType, bubbles: true, cancelable: true})
)
"""
RIPPLE_SCRIPT = """
() => {
  window.__ripples = [];
  new MutationObserver((records) => {
    for (const node of records.flatMap((record) => [...record.addedNodes])) {
      if (node.classList && node.classList.contains("tap-ripple")) {
        const box = node.getBoundingClientRect();
        const x = box.left + box.width / 2;
        const y = box.top + box.height / 2;
        const style = getComputedStyle(node);
        window.__ripples.push({
          x,
          y,
          events: style.pointerEvents,
          animation: style.animationName,
          through: document.elementFromPoint(x, y) !== node,
        });
      }
    }
  }).observe(document.getElementById("surface"), { childList: true });
}
"""
NO_RIPPLE = "document.querySelector('.tap-ripple') === null"
PINCH_HALF_SPAN_PX = 40
PINCH_SPREAD_PX = 80
KEYBOARD_SHARE = 0.4
AREA_QUIET_MS = 800
VISUAL_VIEWPORT_RESIZE_SCRIPT = """
() => window.visualViewport.dispatchEvent(new Event("resize"))
"""
RECORD_SCRIPT = """
(() => {
  const Native = window.WebSocket;
  window.__sockets = [];
  window.__statuses = [];
  window.__away = false;
  window.__fields = 0;
  function counted(event) {
    if (typeof event.data !== "string") {
      return;
    }
    const message = JSON.parse(event.data);
    const field = message.type === "control" ? message.message : message;
    if (field && field.type === "field") {
      setTimeout(() => { window.__fields += 1; });
    }
  }
  function Recorded(url, ...args) {
    const target = window.__away ? String(url).replace("/ws?", "/away?") : url;
    const socket = new Native(target, ...args);
    socket.addEventListener("message", counted);
    window.__sockets.push(socket);
    return socket;
  }
  Recorded.prototype = Native.prototype;
  Object.assign(Recorded, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
  window.WebSocket = Recorded;
  addEventListener("DOMContentLoaded", () => {
    const status = document.getElementById("status");
    new MutationObserver(() => window.__statuses.push(status.textContent)).observe(
      status, { childList: true, characterData: true, subtree: true }
    );
  });
})();
"""
CONNECTED = "document.getElementById('status').textContent.startsWith('Connected')"
CONTROLS_ENABLED = "!document.getElementById('done').disabled"
ENDED = "document.getElementById('status').textContent.startsWith('Ended')"
FITTED = (
    "Math.abs(document.getElementById('stage').getBoundingClientRect().width"
    " - innerWidth) < 2"
)
ENDED_SECONDS = 20.0
DRAG_STEPS = 12
DRAG_STEP_PIXELS = 20
DRAG_STEP_SECONDS = 0.016
FIELD_LINE_PX = 28
FIELD_MARGIN_PX = 12
ZOOMED = (
    "document.getElementById('stage').getBoundingClientRect().width > innerWidth + 1"
)
Box = tuple[float, float, float, float]
FIELD: Box = (400, 300, 300, 40)
CARET: Box = (410, 310, 0, 20)
SCROLLED_FIELD: Box = (400, 100, 300, 40)
SCROLLED_CARET: Box = (410, 110, 0, 20)
OTHER_FIELD: Box = (200, 500, 300, 40)
OTHER_CARET: Box = (210, 510, 0, 20)
TYPED_FIELD: Box = (400, 250, 300, 40)
TYPED_CARET: Box = (650, 260, 0, 20)


class PhoneBrowser:
    page: Page
    cdp: CDPSession
    browser: Browser
    context_options: dict[str, Any]
    frame_width: float

    def place_field(self, box: Box, caret: Box) -> None:
        raise NotImplementedError

    def answer(self, kind: str) -> None:
        raise NotImplementedError

    def open_phone(
        self,
        stack: ExitStack,
        url: str,
        *,
        arguments: tuple[str, ...] = (),
        ignore_https_errors: bool = False,
    ) -> None:
        from playwright.sync_api import sync_playwright

        playwright = stack.enter_context(sync_playwright())
        browser = playwright.chromium.launch(
            channel="chrome", headless=True, args=list(arguments)
        )
        stack.callback(browser.close)
        self.browser = browser
        self.context_options = {
            **playwright.devices[PHONE],
            "ignore_https_errors": ignore_https_errors,
        }
        self.page = self.new_page(url)
        context = self.page.context
        self.until("document.getElementById('stage').getBoundingClientRect().width > 0")
        self.cdp = context.new_cdp_session(self.page)

    def new_page(self, url: str) -> Page:
        context = self.browser.new_context(**self.context_options)
        context.add_init_script(RECORD_SCRIPT)
        page = context.new_page()
        page.goto(url)
        return page

    def until(self, expression: str, page: Page | None = None) -> None:
        shown = page or self.page
        wait_until(lambda: shown.evaluate(expression), INPUT_TIMEOUT)

    def drop_socket_and_reconnect(self) -> list[str]:
        self.until(CONNECTED)
        sockets = self.page.evaluate("window.__sockets.length")
        self.page.evaluate("window.__statuses.length = 0")
        self.page.evaluate("window.__sockets.at(-1).close()")
        self.until(f"window.__sockets.length > {sockets}")
        self.until(CONNECTED)
        self.until(CONTROLS_ENABLED)
        return self.page.evaluate("window.__statuses")

    def lose_socket_and_stay_away(self) -> tuple[str, bool]:
        self.until(CONNECTED)
        sockets = self.page.evaluate("window.__sockets.length")
        self.page.evaluate("window.__away = true")
        self.page.evaluate("window.__sockets.at(-1).close()")
        self.until(f"window.__sockets.length > {sockets + 2}")
        return (
            str(self.page.evaluate("document.getElementById('status').textContent")),
            bool(self.page.evaluate(CONTROLS_ENABLED)),
        )

    def stage(self) -> dict[str, float]:
        return self.page.evaluate(STAGE_SCRIPT)

    def surface(self) -> dict[str, float]:
        return self.page.evaluate(SURFACE_SCRIPT)

    def surface_point(self, fx: float, fy: float) -> tuple[float, float]:
        stage = self.stage()
        return (
            stage["x"] + stage["width"] * fx,
            stage["y"] + stage["height"] * fy,
        )

    def touch(
        self, kind: str, point: tuple[float, float] | None, at: float | None = None
    ) -> None:
        self.fingers(kind, () if point is None else (point,), at)

    def fingers(
        self,
        kind: str,
        points: tuple[tuple[float, float], ...],
        at: float | None = None,
    ) -> None:
        event: dict[str, object] = {
            "type": kind,
            "touchPoints": [{"x": x, "y": y} for x, y in points],
        }
        if at is not None:
            event["timestamp"] = at
        self.cdp.send("Input.dispatchTouchEvent", event)

    def tap_at(self, point: tuple[float, float]) -> None:
        self.touch("touchStart", point)
        self.touch("touchEnd", None)

    def pinch_out(self, center: tuple[float, float]) -> None:
        x, y = center
        near, far = PINCH_HALF_SPAN_PX, PINCH_HALF_SPAN_PX + PINCH_SPREAD_PX
        self.fingers("touchStart", ((x - near, y),))
        self.fingers("touchStart", ((x - near, y), (x + near, y)))
        self.fingers("touchMove", ((x - far, y), (x + far, y)))
        self.fingers("touchEnd", ())

    def ripple_of_tap(self, point: tuple[float, float]) -> dict[str, Any]:
        count = self.page.evaluate("window.__ripples.length")
        self.tap_at(point)
        self.until(f"window.__ripples.length > {count}")
        return self.page.evaluate("window.__ripples.at(-1)")

    def assert_taps_ripple_under_the_finger(self, case: unittest.TestCase) -> None:
        self.page.evaluate(RIPPLE_SCRIPT)
        surface = self.surface()
        center = (
            surface["x"] + surface["width"] / 2,
            surface["y"] + surface["height"] / 2,
        )
        self.pinch_out(center)
        self.until(
            "document.getElementById('stage').getBoundingClientRect().width"
            " > innerWidth * 1.5"
        )
        point = (center[0] - 30, center[1] + 50)
        ripple = self.ripple_of_tap(point)
        case.assertAlmostEqual(point[0], ripple["x"], delta=1)
        case.assertAlmostEqual(point[1], ripple["y"], delta=1)
        case.assertEqual("none", ripple["events"])
        case.assertTrue(ripple["through"])
        case.assertEqual("tap-ripple", ripple["animation"])
        self.until(NO_RIPPLE)
        self.page.emulate_media(reduced_motion="reduce")
        faded = self.ripple_of_tap((center[0] + 60, center[1] - 60))
        case.assertEqual("tap-fade", faded["animation"])
        self.until(NO_RIPPLE)

    def drag_up(self, start: tuple[float, float]) -> float:
        x, y = start
        began = time.time()
        self.touch("touchStart", (x, y), began)
        for step in range(1, DRAG_STEPS + 1):
            at = began + step * DRAG_STEP_SECONDS
            self.touch("touchMove", (x, y - step * DRAG_STEP_PIXELS), at)
        self.touch("touchEnd", None, began + (DRAG_STEPS + 1) * DRAG_STEP_SECONDS)
        return DRAG_STEPS * DRAG_STEP_PIXELS

    def android_type(self, text: str) -> None:
        unidentified = {"key": "Unidentified", "windowsVirtualKeyCode": 229}
        self.cdp.send("Input.dispatchKeyEvent", {"type": "rawKeyDown", **unidentified})
        self.cdp.send("Input.insertText", {"text": text})
        self.cdp.send("Input.dispatchKeyEvent", {"type": "keyUp", **unidentified})

    def input_event(self, input_type: str) -> None:
        self.page.evaluate(INPUT_EVENT_SCRIPT, input_type)

    def portrait(self) -> ViewportSize:
        size = self.page.viewport_size
        assert size is not None
        return size

    def open_keyboard_resizing_the_page(self) -> ViewportSize:
        portrait = self.portrait()
        self.page.click("#keyboard")
        self.page.set_viewport_size(
            {
                "width": portrait["width"],
                "height": round(portrait["height"] * (1 - KEYBOARD_SHARE)),
            }
        )
        self.page.evaluate(VISUAL_VIEWPORT_RESIZE_SCRIPT)
        self.page.wait_for_timeout(AREA_QUIET_MS)
        return portrait

    def close_keyboard(self, portrait: ViewportSize) -> None:
        self.page.set_viewport_size(portrait)
        self.page.evaluate("document.getElementById('keys').blur()")
        self.page.wait_for_timeout(AREA_QUIET_MS)

    def rotate(self, portrait: ViewportSize) -> None:
        self.page.set_viewport_size(
            {"width": portrait["height"], "height": portrait["width"]}
        )

    def keyboard_focused(self) -> bool:
        return bool(self.page.evaluate("document.activeElement.id === 'keys'"))

    def reported(self, count: int) -> None:
        self.until(f"window.__fields >= {count}")

    def middle(self, fy: float = 0.5) -> tuple[float, float]:
        surface = self.surface()
        return (
            surface["x"] + surface["width"] / 2,
            surface["y"] + surface["height"] * fy,
        )

    def scale(self) -> float:
        return self.stage()["width"] / self.frame_width

    def on_screen(self, box: Box) -> dict[str, float]:
        stage = self.stage()
        scale = self.scale()
        x, y, width, height = box
        return {
            "x": stage["x"] + x * scale,
            "y": stage["y"] + y * scale,
            "width": width * scale,
            "height": height * scale,
        }

    def zoom_to_a_tapped_field(self) -> None:
        self.place_field(FIELD, CARET)
        self.page.click("#keyboard")
        self.tap_at(self.middle())
        self.answer("tap")
        self.reported(1)
        self.until(ZOOMED)

    def scroll_the_tab(self, reports: int) -> None:
        self.place_field(SCROLLED_FIELD, SCROLLED_CARET)
        self.drag_up(self.middle(0.8))
        self.answer("pan")
        self.reported(reports)

    def assert_same_view(
        self, case: unittest.TestCase, before: dict[str, float]
    ) -> None:
        after = self.stage()
        for name in ("x", "y", "width", "height"):
            case.assertAlmostEqual(before[name], after[name], delta=1, msg=name)

    def assert_a_scroll_leaves_the_zoom_alone(self, case: unittest.TestCase) -> None:
        self.zoom_to_a_tapped_field()
        before = self.stage()
        self.scroll_the_tab(2)
        case.assertTrue(self.keyboard_focused())
        self.assert_same_view(case, before)

    def assert_a_tap_after_a_scroll_zooms_to_the_field(
        self, case: unittest.TestCase
    ) -> None:
        self.zoom_to_a_tapped_field()
        before = self.stage()
        self.scroll_the_tab(2)
        self.assert_same_view(case, before)
        self.place_field(OTHER_FIELD, OTHER_CARET)
        self.tap_at(self.middle(0.3))
        self.answer("tap")
        self.reported(3)
        case.assertAlmostEqual(FIELD_LINE_PX / OTHER_CARET[3], self.scale(), delta=0.01)
        shown = self.on_screen(OTHER_FIELD)
        surface = self.surface()
        case.assertGreaterEqual(shown["y"], surface["y"])
        case.assertLessEqual(
            shown["y"] + shown["height"], surface["y"] + surface["height"]
        )
        case.assertGreaterEqual(shown["x"], surface["x"])

    def assert_typing_follows_the_caret_at_the_chosen_zoom(
        self, case: unittest.TestCase
    ) -> None:
        self.zoom_to_a_tapped_field()
        self.pinch_out(self.middle())
        self.page.wait_for_timeout(200)
        chosen = self.scale()
        case.assertGreater(chosen, FIELD_LINE_PX / CARET[3] + 0.1)
        self.place_field(TYPED_FIELD, TYPED_CARET)
        self.android_type("hello")
        self.answer("text")
        self.reported(2)
        case.assertAlmostEqual(chosen, self.scale(), delta=0.01)
        caret = self.on_screen(TYPED_CARET)
        surface = self.surface()
        case.assertGreaterEqual(caret["x"], surface["x"] + FIELD_MARGIN_PX - 1)
        case.assertLessEqual(
            caret["x"], surface["x"] + surface["width"] - FIELD_MARGIN_PX + 1
        )
        case.assertGreaterEqual(caret["y"], surface["y"])
        case.assertLessEqual(
            caret["y"] + caret["height"], surface["y"] + surface["height"]
        )
