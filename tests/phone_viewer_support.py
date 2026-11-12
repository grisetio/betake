from __future__ import annotations

import time
from contextlib import ExitStack
from typing import TYPE_CHECKING

from tests.handoff_viewer_support import wait_until

if TYPE_CHECKING:
    from playwright.sync_api import CDPSession, Page, ViewportSize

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
KEYBOARD_SHARE = 0.4
AREA_QUIET_MS = 800
VISUAL_VIEWPORT_RESIZE_SCRIPT = """
() => window.visualViewport.dispatchEvent(new Event("resize"))
"""
DRAG_STEPS = 12
DRAG_STEP_PIXELS = 20
DRAG_STEP_SECONDS = 0.016


class PhoneBrowser:
    page: Page
    cdp: CDPSession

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
        context = browser.new_context(
            **playwright.devices[PHONE], ignore_https_errors=ignore_https_errors
        )
        self.page = context.new_page()
        self.page.goto(url)
        self.until("document.getElementById('stage').getBoundingClientRect().width > 0")
        self.cdp = context.new_cdp_session(self.page)

    def until(self, expression: str) -> None:
        wait_until(lambda: self.page.evaluate(expression), INPUT_TIMEOUT)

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
        points = [] if point is None else [{"x": point[0], "y": point[1]}]
        event: dict[str, object] = {"type": kind, "touchPoints": points}
        if at is not None:
            event["timestamp"] = at
        self.cdp.send("Input.dispatchTouchEvent", event)

    def tap_at(self, point: tuple[float, float]) -> None:
        self.touch("touchStart", point)
        self.touch("touchEnd", None)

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
