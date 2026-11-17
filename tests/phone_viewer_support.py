from __future__ import annotations

import time
import unittest
from collections.abc import Callable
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
([units, inputType]) => {
  const text = String.fromCharCode(...units);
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
KEY_SCRIPT = """
([type, key, modifiers]) => document.getElementById("keys").dispatchEvent(
  new KeyboardEvent(type, {key, ...modifiers, bubbles: true, cancelable: true})
)
"""
NOTICE_SCRIPT = """
() => {
  const notice = document.getElementById("notice");
  return notice.hidden ? null : notice.textContent;
}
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
ENDING_CONTROLS = (
    "['done', 'cancel'].some((id) => document.getElementById(id) !== null)"
)
TAKEN_BACK = (
    "document.getElementById('status').textContent"
    ".startsWith('The agent took the tab back')"
)
ENDED = "document.getElementById('status').textContent.startsWith('Ended')"
SIZED = "document.getElementById('stage').getBoundingClientRect().width > 0"
FITTED = (
    "Math.abs(document.getElementById('stage').getBoundingClientRect().width"
    " - innerWidth) < 2"
)
ENDED_SECONDS = 20.0
PARKED = (
    "history.state !== null && history.state.handoffAt === history.state.handoffMiddle"
)
ARMED = f"{PARKED} && history.state.handoffArmed === true"
UNARMED = f"{PARKED} && history.state.handoffArmed === false"
INACTIVE = "!navigator.userActivation.isActive"
AT_FIRST_ENTRY = "history.state !== null && history.state.handoffAt === 0"
REPLACED = (
    "document.getElementById('status').textContent.startsWith('Opened in another')"
)
CHAT_URL = "data:text/html,<title>Chat</title><p>chat</p>"
RAPID_STEPS = 3
HISTORY_ENTRIES = 8
BURST_STEPS = 40
STALL_MS = 800
STALLED_PRESSES = 7
JUMPS = (-7, 3, -2)
STALL_SCRIPT = """
(ms) => setTimeout(() => {
  const until = performance.now() + ms;
  while (performance.now() < until) {}
}, 0)
"""
QUIET_SECONDS = 0.5
DESKTOP: ViewportSize = {"width": 1440, "height": 900}
HISTORY_CHORD_SCRIPT = """
(() => {
  window.__chords = [];
  addEventListener("keydown", (event) => {
    if (event.key === "[" || event.key === "ArrowLeft") {
      window.__chords.push(event.defaultPrevented);
    }
  });
})();
"""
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
FIELD_LINE_PX = 28
DOUBLE_TAP_MS = 400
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
SMALL_CARET: Box = (210, 510, 0, 10)
TYPED_FIELD: Box = (400, 250, 300, 40)
TYPED_CARET: Box = (650, 260, 0, 20)


def failing_history(pushes: int) -> str:
    return f"""
(() => {{
  const push = History.prototype.pushState;
  let left = {pushes};
  History.prototype.pushState = function (...args) {{
    if (left === 0) {{
      throw new DOMException("too many history entries", "SecurityError");
    }}
    left -= 1;
    return push.apply(this, args);
  }};
}})();
"""


class PhoneBrowser:
    page: Page
    cdp: CDPSession
    browser: Browser
    context_options: dict[str, Any]
    url: str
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
        self.until(SIZED)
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
        return self.page.evaluate("window.__statuses")

    def lose_socket_and_stay_away(self) -> tuple[str, bool]:
        self.until(CONNECTED)
        sockets = self.page.evaluate("window.__sockets.length")
        self.page.evaluate("window.__away = true")
        self.page.evaluate("window.__sockets.at(-1).close()")
        self.until(f"window.__sockets.length > {sockets + 2}")
        return (
            str(self.page.evaluate("document.getElementById('status').textContent")),
            bool(
                self.page.evaluate("document.body.classList.contains('reconnecting')")
            ),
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

    def assert_browser_history_steps_the_tab(
        self,
        case: unittest.TestCase,
        directions: Callable[[], list[str]],
        page: Page | None = None,
    ) -> None:
        shown = page or self.page
        self.until(CONNECTED, shown)
        self.until(PARKED, shown)
        url = shown.url
        armed_length = shown.evaluate("history.length")
        expected: list[str] = []

        def stepped(step: Callable[[], object], direction: str) -> None:
            step()
            expected.append(direction)
            wait_until(lambda: directions() == expected, INPUT_TIMEOUT)
            self.until(PARKED, shown)
            case.assertEqual(url, shown.url)
            case.assertEqual(armed_length, shown.evaluate("history.length"))

        stepped(lambda: shown.go_back(wait_until="commit"), "back")
        stepped(lambda: shown.go_forward(wait_until="commit"), "forward")
        stepped(lambda: shown.evaluate("history.back()"), "back")
        stepped(lambda: shown.evaluate("history.forward()"), "forward")
        for _ in range(RAPID_STEPS):
            shown.evaluate("history.back()")
        expected.extend(["back"] * RAPID_STEPS)
        wait_until(lambda: directions() == expected, INPUT_TIMEOUT)
        self.until(PARKED, shown)
        time.sleep(QUIET_SECONDS)
        case.assertEqual(expected, directions())
        case.assertEqual(armed_length, shown.evaluate("history.length"))
        shown.reload()
        self.until(CONNECTED, shown)
        self.until(PARKED, shown)
        case.assertEqual(armed_length, shown.evaluate("history.length"))
        stepped(lambda: shown.go_back(wait_until="commit"), "back")

    def reopen_after_chat(
        self, *scripts: str, viewport: ViewportSize | None = None
    ) -> Page:
        options = (
            self.context_options
            if viewport is None
            else {
                "viewport": viewport,
                "ignore_https_errors": self.context_options["ignore_https_errors"],
            }
        )
        context = self.browser.new_context(**options)
        for script in (RECORD_SCRIPT, *scripts):
            context.add_init_script(script)
        page = context.new_page()
        page.goto(CHAT_URL)
        page.goto(self.url)
        self.page = page
        self.cdp = context.new_cdp_session(page)
        self.until(SIZED)
        return page

    def assert_back_returns_to_the_chat(self, case: unittest.TestCase) -> None:
        self.until(AT_FIRST_ENTRY)
        self.page.go_back(wait_until="commit")
        case.assertEqual(CHAT_URL, self.page.url)

    def assert_back_leaves_the_view_once_the_handoff_ends(
        self, case: unittest.TestCase, end: Callable[[], object]
    ) -> None:
        self.reopen_after_chat()
        self.until(CONNECTED)
        self.arm_history_with_a_tap()
        end()
        self.until(TAKEN_BACK)
        self.assert_back_returns_to_the_chat(case)

    def assert_back_leaves_a_replaced_desktop_view(
        self, case: unittest.TestCase
    ) -> None:
        page = self.reopen_after_chat(viewport=DESKTOP)
        self.until(CONNECTED)
        self.until(PARKED)
        box = page.evaluate(SURFACE_SCRIPT)
        page.mouse.click(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
        self.until(ARMED)
        second = self.new_page(self.url)
        self.until(CONNECTED, second)
        self.until(REPLACED)
        self.assert_back_returns_to_the_chat(case)

    def assert_a_view_whose_history_fails_still_works(
        self, case: unittest.TestCase, pushes: int, taps: Callable[[], int]
    ) -> None:
        self.reopen_after_chat(failing_history(pushes))
        self.until(CONNECTED)
        tapped = taps()
        self.tap_at(self.surface_point(0.5, 0.5))
        wait_until(lambda: taps() > tapped, INPUT_TIMEOUT)
        self.assert_back_returns_to_the_chat(case)

    def press(self, delta: int) -> None:
        history = self.cdp.send("Page.getNavigationHistory")
        entries = history["entries"]
        index = history["currentIndex"] + delta
        if 0 <= index < len(entries):
            self.cdp.send(
                "Page.navigateToHistoryEntry", {"entryId": entries[index]["id"]}
            )

    def assert_bursts_stay_in_the_view_and_never_overstep(
        self, case: unittest.TestCase, directions: Callable[[], list[str]]
    ) -> None:
        self.arm_history_with_a_tap()
        url = self.page.url
        self.page.evaluate("window.__view = true")

        def stepped(burst: Callable[[], object], direction: str, most: int) -> None:
            before = len(directions())
            burst()
            wait_until(lambda: len(directions()) > before, INPUT_TIMEOUT)
            self.until(PARKED)
            time.sleep(QUIET_SECONDS)
            self.until(PARKED)
            sent = directions()[before:]
            case.assertEqual([direction] * len(sent), sent)
            case.assertLessEqual(len(sent), most)
            case.assertEqual(url, self.page.url)
            case.assertIs(True, self.page.evaluate("window.__view"))

        def presses(expression: str) -> Callable[[], None]:
            def burst() -> None:
                for _ in range(BURST_STEPS):
                    self.page.evaluate(expression)

            return burst

        stepped(presses("history.back()"), "back", BURST_STEPS)
        stepped(presses("history.forward()"), "forward", BURST_STEPS)

        def stalled(delta: int) -> Callable[[], None]:
            def burst() -> None:
                self.page.evaluate(STALL_SCRIPT, STALL_MS)
                for _ in range(STALLED_PRESSES):
                    self.press(delta)

            return burst

        stepped(stalled(-1), "back", STALLED_PRESSES)
        stepped(stalled(1), "forward", STALLED_PRESSES)
        for jump in JUMPS:
            stepped(
                lambda jump=jump: self.page.evaluate(f"history.go({jump})"),
                "back" if jump < 0 else "forward",
                abs(jump),
            )

    def without_a_gesture(self, expression: str, page: Page) -> object:
        cdp = page.context.new_cdp_session(page)
        try:
            reply = cdp.send(
                "Runtime.evaluate", {"expression": expression, "returnByValue": True}
            )
        finally:
            cdp.detach()
        return reply["result"].get("value")

    def until_without_a_gesture(self, expression: str, page: Page) -> None:
        wait_until(
            lambda: self.without_a_gesture(expression, page) is True, INPUT_TIMEOUT
        )

    def request_close(self, page: Page, count: int = 1) -> None:
        for _ in range(count):
            page.keyboard.press("Escape")

    def assert_close_requests_step_the_tab_until_the_first_touch(
        self, case: unittest.TestCase, directions: Callable[[], list[str]]
    ) -> None:
        self.until_without_a_gesture(f"{CONNECTED} && {UNARMED}", self.page)
        url = self.page.url
        length = self.without_a_gesture("history.length", self.page)
        expected: list[str] = []

        def closed(count: int) -> None:
            self.until_without_a_gesture(f"{UNARMED} && {INACTIVE}", self.page)
            self.request_close(self.page, count)
            expected.extend(["back"] * count)
            wait_until(lambda: directions() == expected, INPUT_TIMEOUT)
            time.sleep(QUIET_SECONDS)
            case.assertEqual(expected, directions())
            case.assertIs(True, self.without_a_gesture(UNARMED, self.page))
            case.assertEqual(url, self.page.url)
            case.assertEqual(
                length, self.without_a_gesture("history.length", self.page)
            )

        closed(1)
        closed(2)
        self.arm_history_with_a_tap()
        self.page.evaluate("document.activeElement.blur()")
        self.request_close(self.page)
        time.sleep(QUIET_SECONDS)
        case.assertEqual(expected, directions())
        self.page.go_back(wait_until="commit")
        expected.append("back")
        wait_until(lambda: directions() == expected, INPUT_TIMEOUT)
        self.until(ARMED)
        time.sleep(QUIET_SECONDS)
        case.assertEqual(expected, directions())
        case.assertEqual(url, self.page.url)

    def assert_a_jump_before_the_first_touch_is_one_step(
        self, case: unittest.TestCase, directions: Callable[[], list[str]]
    ) -> None:
        self.until_without_a_gesture(f"{CONNECTED} && {UNARMED}", self.page)
        length = self.without_a_gesture("history.length", self.page)
        expected: list[str] = []
        for jump, direction in ((3, "forward"), (-2, "back")):
            self.without_a_gesture(f"history.go({jump})", self.page)
            expected.append(direction)
            wait_until(lambda: directions() == expected, INPUT_TIMEOUT)
            self.until_without_a_gesture(UNARMED, self.page)
            time.sleep(QUIET_SECONDS)
            case.assertEqual(expected, directions())
        case.assertEqual(length, self.without_a_gesture("history.length", self.page))

    def assert_a_desktop_close_request_steps_nothing(
        self, case: unittest.TestCase, directions: Callable[[], list[str]]
    ) -> None:
        context = self.browser.new_context(
            viewport=DESKTOP,
            ignore_https_errors=self.context_options["ignore_https_errors"],
        )
        page = context.new_page()
        page.goto(self.page.url)
        self.until_without_a_gesture(f"{CONNECTED} && {UNARMED} && {INACTIVE}", page)
        seen = list(directions())
        self.request_close(page)
        time.sleep(QUIET_SECONDS)
        case.assertEqual(seen, directions())
        self.until(UNARMED, page)

    def arm_history_with_a_tap(self) -> None:
        self.until(PARKED)
        self.tap_at(self.surface_point(0.5, 0.5))
        self.until(ARMED)

    def open_desktop(self) -> Page:
        context = self.browser.new_context(
            viewport=DESKTOP,
            ignore_https_errors=self.context_options["ignore_https_errors"],
        )
        context.add_init_script(RECORD_SCRIPT)
        context.add_init_script(HISTORY_CHORD_SCRIPT)
        page = context.new_page()
        page.goto(self.page.url)
        self.until(CONNECTED, page)
        self.until(PARKED, page)
        self.until(SIZED, page)
        box = page.evaluate(SURFACE_SCRIPT)
        page.mouse.click(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
        self.until(ARMED, page)
        return page

    def press_history_chord(self, page: Page) -> list[bool]:
        apple = page.evaluate("/Mac|iPhone|iPad|iPod/.test(navigator.platform)")
        page.keyboard.press("Meta+BracketLeft" if apple else "Alt+ArrowLeft")
        wait_until(lambda: page.evaluate("window.__chords.length") > 0, INPUT_TIMEOUT)
        return page.evaluate("window.__chords")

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
        encoded = text.encode("utf-16-le", "surrogatepass")
        units = [
            int.from_bytes(encoded[index : index + 2], "little")
            for index in range(0, len(encoded), 2)
        ]
        return bool(self.page.evaluate(PASTE_SCRIPT, [units, input_type]))

    def key_event(self, kind: str, key: str, **modifiers: bool) -> bool:
        return bool(self.page.evaluate(KEY_SCRIPT, [kind, key, modifiers]))

    def notice(self) -> str | None:
        shown = self.page.evaluate(NOTICE_SCRIPT)
        return None if shown is None else str(shown)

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

    def switch_to_desktop(self, url: str) -> None:
        self.page.context.close()
        self.context_options = {"viewport": DESKTOP}
        self.page = self.new_page(url)
        self.until("document.getElementById('stage').getBoundingClientRect().width > 0")
        self.cdp = self.page.context.new_cdp_session(self.page)

    def paste_shortcut(self, modifier: str) -> bool:
        return bool(self.page.evaluate(SHORTCUT_SCRIPT, modifier))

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

    def assert_typing_after_a_tap_that_changed_nothing_follows_the_caret(
        self, case: unittest.TestCase
    ) -> None:
        self.zoom_to_a_tapped_field()
        zoomed = self.scale()
        self.tap_at(self.middle(0.8))
        self.answer("tap")
        self.reported(2)
        self.place_field(OTHER_FIELD, SMALL_CARET)
        self.android_type("x")
        self.answer("text")
        self.reported(3)
        case.assertAlmostEqual(zoomed, self.scale(), delta=0.01)
        caret = self.on_screen(SMALL_CARET)
        surface = self.surface()
        case.assertGreaterEqual(caret["x"], surface["x"])
        case.assertGreaterEqual(caret["y"], surface["y"])
        case.assertLessEqual(
            caret["y"] + caret["height"], surface["y"] + surface["height"]
        )

    def assert_the_keyboard_a_tap_on_the_field_opens_zooms_to_it(
        self, case: unittest.TestCase
    ) -> None:
        self.place_field(FIELD, CARET)
        self.tap_at(self.middle())
        self.answer("tap")
        self.reported(1)
        self.assert_field_input_over(case, FIELD, round(self.frame_width))
        case.assertFalse(self.keyboard_focused())
        self.page.wait_for_timeout(DOUBLE_TAP_MS)
        self.tap_at(self.field_point(0.5, 0.5))
        self.answer("tap")
        self.reported(2)
        case.assertTrue(self.keyboard_focused())
        case.assertFalse(self.page.evaluate(ZOOMED))
        self.page.evaluate(VISUAL_VIEWPORT_RESIZE_SCRIPT)
        case.assertAlmostEqual(FIELD_LINE_PX / CARET[3], self.scale(), delta=0.01)

    def assert_a_resize_keeps_the_zoom_the_person_chose(
        self, case: unittest.TestCase
    ) -> None:
        self.zoom_to_a_tapped_field()
        self.pinch_out(self.middle())
        self.page.wait_for_timeout(200)
        chosen = self.scale()
        case.assertGreater(chosen, FIELD_LINE_PX / CARET[3] + 0.1)
        self.page.evaluate(VISUAL_VIEWPORT_RESIZE_SCRIPT)
        case.assertTrue(self.keyboard_focused())
        case.assertAlmostEqual(chosen, self.scale(), delta=0.01)
        caret = self.on_screen(CARET)
        surface = self.surface()
        case.assertGreaterEqual(caret["y"], surface["y"])
        case.assertLessEqual(
            caret["y"] + caret["height"], surface["y"] + surface["height"]
        )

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
