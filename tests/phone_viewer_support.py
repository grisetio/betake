from __future__ import annotations

import time
import unittest
from contextlib import ExitStack
from typing import TYPE_CHECKING, Any

from tests.handoff_viewer_support import wait_until

if TYPE_CHECKING:
    from playwright.sync_api import Browser, CDPSession, Page, ViewportSize

PHONE = "Pixel 7"
DESKTOP = {"width": 1280, "height": 800}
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
PASTE_SCRIPT = """
([text, inputType]) => {
  const transfer = new DataTransfer();
  transfer.setData("text/plain", text);
  const keys = document.getElementById("keys");
  return keys.dispatchEvent(
    inputType === null
      ? new ClipboardEvent("paste", {
          clipboardData: transfer, bubbles: true, cancelable: true
        })
      : new InputEvent("beforeinput", {
          inputType, dataTransfer: transfer, bubbles: true, cancelable: true
        })
  );
}
"""
LOGIN_SCRIPT = """
() => {
  const keys = document.getElementById("keys");
  const form = keys.form;
  const shown = (input) => ({
    name: input === keys ? "keys" : input.name,
    type: input.type,
    autocomplete: input.getAttribute("autocomplete"),
    enabled: !input.disabled,
    hidden: input.getAttribute("aria-hidden") === "true",
    value: input.value,
  });
  return {
    form: form === null ? null : form.localName,
    focused: document.activeElement === keys,
    fields: form === null ? [shown(keys)] : [...form.elements].map(shown),
  };
}
"""
FILL_SCRIPT = """
([values, inputType]) => {
  const keys = document.getElementById("keys");
  for (const [name, value] of values) {
    const input = name === "keys" ? keys : keys.form.elements.namedItem(name);
    const focused = document.activeElement === input;
    const fire = (type) => input.dispatchEvent(new Event(type, { bubbles: true }));
    if (!focused) {
      fire("focus");
    }
    fire("keydown");
    input.value = value;
    input.dispatchEvent(
      inputType === null
        ? new Event("input", { bubbles: true })
        : new InputEvent("input", { inputType, data: value, bubbles: true })
    );
    fire("change");
    fire("keyup");
    if (!focused) {
      fire("blur");
    }
  }
}
"""
SHORTCUT_SCRIPT = """
(modifier) => document.getElementById("keys").dispatchEvent(
  new KeyboardEvent("keydown", {
    key: "v", code: "KeyV", [modifier]: true, bubbles: true, cancelable: true
  })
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
  function Recorded(url, ...args) {
    const target = window.__away ? String(url).replace("/ws?", "/away?") : url;
    const socket = new Native(target, ...args);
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
TOUCH_MOUSE_SCRIPT = """
([x, y]) => {
  const under = document.elementFromPoint(x, y);
  const at = {clientX: x, clientY: y, button: 0, detail: 1, bubbles: true, cancelable: true};
  return ["mousedown", "mouseup", "click"].map(
    (type) => under.dispatchEvent(new MouseEvent(type, at))
  );
}
"""
FIELD_WANTED = "document.getElementById('keyboard').classList.contains('wanted')"
LONG_PRESS_SECONDS = 0.7
REFOCUS_SCRIPT = """
() => {
  const keys = document.getElementById("keys");
  keys.blur();
  window.dispatchEvent(new Event("blur"));
  window.dispatchEvent(new Event("focus"));
  keys.focus();
}
"""
FIELD_INPUT_SCRIPT = """
() => {
  const keys = document.getElementById("keys");
  const box = keys.getBoundingClientRect();
  const rect = (input) => {
    const shown = input.getBoundingClientRect();
    return [shown.left, shown.top, shown.width, shown.height];
  };
  return {
    rect: rect(keys),
    over: keys.classList.contains("over"),
    hit: document.elementFromPoint(
      box.left + box.width / 2, box.top + box.height / 2
    ) === keys,
    partners: [...keys.form.elements]
      .filter((input) => input !== keys && !input.disabled)
      .map(rect),
  };
}
"""
NATIVE_EVENTS_SCRIPT = """
() => {
  window.__native = [];
  for (const type of ["pointerdown", "mousedown"]) {
    addEventListener(type, (event) => window.__native.push(
      [type, event.target.id || event.target.name, event.defaultPrevented]
    ));
  }
}
"""
KEYBOARD_PRESSED = "document.getElementById('keyboard').getAttribute('aria-pressed')"
DRAG_STEPS = 12
DRAG_STEP_PIXELS = 20
DRAG_STEP_SECONDS = 0.016


class PhoneBrowser:
    page: Page
    cdp: CDPSession
    browser: Browser
    context_options: dict[str, Any]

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

    def touch_mouse(self, point: tuple[float, float]) -> list[bool]:
        return self.page.evaluate(TOUCH_MOUSE_SCRIPT, list(point))

    def hold_clipboard(self, text: str) -> None:
        self.page.context.grant_permissions(["clipboard-read", "clipboard-write"])
        self.page.evaluate("(text) => navigator.clipboard.writeText(text)", text)

    def surface_middle(self) -> tuple[float, float]:
        surface = self.surface()
        return (
            surface["x"] + surface["width"] / 2,
            surface["y"] + surface["height"] / 2,
        )

    def hand_focus_back_unasked(self) -> None:
        self.page.evaluate(REFOCUS_SCRIPT)

    def assert_the_keyboard_is_shown_closed_until_reopened(
        self, case: unittest.TestCase
    ) -> None:
        case.assertFalse(self.keyboard_focused())
        case.assertEqual("false", self.page.evaluate(KEYBOARD_PRESSED))
        case.assertTrue(self.page.evaluate(FIELD_WANTED))
        self.page.click("#keyboard")
        case.assertTrue(self.keyboard_focused())
        case.assertEqual("true", self.page.evaluate(KEYBOARD_PRESSED))
        self.input_event("deleteContentBackward")

    def field_input(self) -> dict[str, Any]:
        return self.page.evaluate(FIELD_INPUT_SCRIPT)

    def field_on_screen(
        self, box: tuple[float, float, float, float], frame_width: int
    ) -> list[float]:
        stage = self.stage()
        scale = stage["width"] / frame_width
        x, y, width, height = box
        return [
            stage["x"] + x * scale,
            stage["y"] + y * scale,
            width * scale,
            height * scale,
        ]

    def assert_field_input_over(
        self,
        case: unittest.TestCase,
        box: tuple[float, float, float, float],
        frame_width: int,
    ) -> dict[str, Any]:
        def placed() -> bool:
            shown = self.field_input()
            surface = self.surface()
            x, y, width, height = self.field_on_screen(box, frame_width)
            left = max(x, surface["x"])
            top = max(y, surface["y"])
            right = min(x + width, surface["x"] + surface["width"])
            bottom = min(y + height, surface["y"] + surface["height"])
            expected = [left, top, right - left, bottom - top]
            return shown["over"] and all(
                abs(got - want) < 1 for got, want in zip(shown["rect"], expected)
            )

        wait_until(placed, INPUT_TIMEOUT)
        shown = self.field_input()
        case.assertTrue(shown["hit"])
        return shown

    def assert_field_input_idle(self, case: unittest.TestCase) -> None:
        surface = self.surface()
        wait_until(lambda: not self.field_input()["over"], INPUT_TIMEOUT)
        for want, got in zip(
            [surface["x"], surface["y"], 1, 1], self.field_input()["rect"]
        ):
            case.assertAlmostEqual(want, got, delta=0.5)

    def record_native_events(self) -> None:
        self.page.evaluate(NATIVE_EVENTS_SCRIPT)

    def native_events(self) -> list[list[Any]]:
        return self.page.evaluate("window.__native")

    def field_point(self, fx: float, fy: float) -> tuple[float, float]:
        x, y, width, height = self.field_input()["rect"]
        return (x + width * fx, y + height * fy)

    def long_press(self, start: tuple[float, float], dragged: float = 0) -> None:
        x, y = start
        began = time.time()
        self.touch("touchStart", (x, y), began)
        self.page.wait_for_timeout(LONG_PRESS_SECONDS * 1000)
        held = began + LONG_PRESS_SECONDS
        self.touch("touchMove", (x + 3, y + 3), held)
        if dragged:
            for step in range(1, DRAG_STEPS + 1):
                at = held + step * DRAG_STEP_SECONDS
                self.touch("touchMove", (x, y - step * dragged / DRAG_STEPS), at)
        self.touch("touchEnd", None, held + (DRAG_STEPS + 1) * DRAG_STEP_SECONDS)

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

    def paste(self, text: str, input_type: str | None = None) -> bool:
        return bool(self.page.evaluate(PASTE_SCRIPT, [text, input_type]))

    def login_surface(self) -> dict[str, Any]:
        return self.page.evaluate(LOGIN_SCRIPT)

    def fill(
        self, values: list[tuple[str, str]], input_type: str | None = None
    ) -> None:
        self.page.evaluate(FILL_SCRIPT, [values, input_type])

    def compose(self, steps: tuple[str, ...]) -> None:
        for text in steps[:-1]:
            self.cdp.send(
                "Input.imeSetComposition",
                {"text": text, "selectionStart": len(text), "selectionEnd": len(text)},
            )
        self.cdp.send("Input.insertText", {"text": steps[-1]})

    def open_desktop(self, url: str) -> None:
        self.page.context.close()
        self.context_options = {"viewport": DESKTOP}
        self.page = self.new_page(url)
        self.until("document.getElementById('stage').getBoundingClientRect().width > 0")
        self.cdp = self.page.context.new_cdp_session(self.page)

    def paste_shortcut(self, modifier: str) -> bool:
        return bool(self.page.evaluate(SHORTCUT_SCRIPT, modifier))

    def keyboard_focused(self) -> bool:
        return bool(self.page.evaluate("document.activeElement.id === 'keys'"))
