from __future__ import annotations

import contextlib
import math
import os
import signal
import subprocess
import time
import uuid
from collections.abc import Iterator
from dataclasses import dataclass, field
from importlib import resources
from typing import TYPE_CHECKING, Any, Final

from benchmark.viewbench.profiles import DeviceProfile

if TYPE_CHECKING:
    from playwright.sync_api import (
        Browser,
        BrowserContext,
        CDPSession,
        Page,
        Playwright,
    )

PROBE_SOURCE: Final = (resources.files("benchmark.viewbench") / "probe.js").read_text()
DRAINED_KEYS: Final = (
    "sends",
    "frames",
    "stats",
    "status",
    "controls",
    "stills",
    "stillDraws",
    "areas",
    "events",
    "sockets",
    "errors",
    "raf",
)


def pause_until(target: float) -> None:
    while True:
        remaining = target - time.perf_counter()
        if remaining <= 0:
            return
        time.sleep(remaining - 0.0015 if remaining > 0.003 else 0)


@dataclass
class Geometry:
    source_x: float
    source_y: float
    source_width: float
    source_height: float
    frame_width: float
    frame_height: float
    ratio: float

    @classmethod
    def of(cls, message: dict[str, Any]) -> Geometry:
        source, frame = message["source"], message["frame"]
        return cls(
            source["x"],
            source["y"],
            source["width"],
            source["height"],
            frame["width"],
            frame["height"],
            message["device_pixel_ratio"],
        )

    def page_to_frame(self, x: float, y: float) -> tuple[float, float]:
        return (
            (x * self.ratio - self.source_x) * self.frame_width / self.source_width,
            (y * self.ratio - self.source_y) * self.frame_height / self.source_height,
        )

    def frame_to_page(self, x: float, y: float) -> tuple[float, float]:
        return (
            (self.source_x + x * self.source_width / self.frame_width) / self.ratio,
            (self.source_y + y * self.source_height / self.frame_height) / self.ratio,
        )


@dataclass
class Stage:
    left: float
    top: float
    width: float
    height: float


@dataclass
class Recording:
    data: dict[str, list[Any]] = field(
        default_factory=lambda: {key: [] for key in (*DRAINED_KEYS, "dispatches")}
    )
    offsets: list[tuple[float, float]] = field(default_factory=list)


class Viewer:
    def __init__(
        self,
        playwright: Playwright,
        device: DeviceProfile,
        host: str,
        port: int,
        strips: dict[str, Any],
        headed: bool = True,
        no_fit: bool = False,
    ) -> None:
        self.device = device
        self.no_fit = no_fit
        self.recording = Recording()
        self._strips = strips
        self._sibling = (playwright, device, host, port, strips, headed, no_fit)
        self._instance = uuid.uuid4().hex
        self._stopped: list[int] = []
        self.browser: Browser = playwright.chromium.launch(
            channel="chrome",
            headless=not headed,
            args=[
                f"--viewbench-instance={self._instance}",
                f"--host-resolver-rules=MAP {host}:443 127.0.0.1:{port}",
                "--allow-loopback-in-peer-connection",
                "--disable-features=WebRtcHideLocalIpsWithMdns",
            ],
        )
        self.context: BrowserContext = self.browser.new_context(
            **self._context_options(playwright),
            ignore_https_errors=True,
            bypass_csp=True,
        )
        self.context.add_init_script(f"window.__vbLayout = {_json(strips)};")
        if no_fit:
            self.context.add_init_script("window.__vbNoFit = true;")
        self.context.add_init_script(PROBE_SOURCE)
        self.page: Page = self.context.new_page()
        self.cdp: CDPSession = self.context.new_cdp_session(self.page)

    def sibling(self) -> Viewer:
        return Viewer(*self._sibling)

    def processes(self) -> list[int]:
        listing = subprocess.run(
            ["ps", "-axo", "pid=,ppid=,command="],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        rows: list[tuple[int, int, str]] = []
        for line in listing.splitlines():
            fields = line.split(None, 2)
            if len(fields) == 3 and fields[0].isdigit() and fields[1].isdigit():
                rows.append((int(fields[0]), int(fields[1]), fields[2]))
        found = {
            pid
            for pid, _, command in rows
            if f"--viewbench-instance={self._instance}" in command
        }
        grew = True
        while grew:
            children = {pid for pid, parent, _ in rows if parent in found} - found
            grew = bool(children)
            found |= children
        return sorted(found)

    def suspend(self) -> int:
        self._stopped = self.processes()
        for pid in self._stopped:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGSTOP)
        return len(self._stopped)

    def resume(self) -> None:
        for pid in self._stopped:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGCONT)
        self._stopped = []

    def transport(self) -> str:
        return str(
            self.page.evaluate(
                "() => document.getElementById('frames').hidden ? (document.getElementById('video').srcObject ? 'webrtc' : 'none') : 'websocket'"
            )
        )

    def _context_options(self, playwright: Playwright) -> dict[str, Any]:
        device = self.device
        if device.playwright_device is not None:
            options = dict(playwright.devices[device.playwright_device])
            options.pop("default_browser_type", None)
            return options
        options: dict[str, Any] = {
            "viewport": {"width": device.width, "height": device.height},
            "screen": {"width": device.width, "height": device.height},
            "device_scale_factor": device.scale,
            "is_mobile": device.mobile,
            "has_touch": device.touch,
        }
        if device.user_agent is not None:
            options["user_agent"] = device.user_agent
        return options

    def open(self, link: str) -> float:
        started = time.time() * 1000
        self.page.goto(link, wait_until="commit")
        return started

    def reload(self) -> float:
        self.drain()
        started = time.time() * 1000
        self.page.reload(wait_until="commit")
        return started

    def close(self) -> None:
        self.resume()
        with contextlib.suppress(Exception):
            self.context.close()
        with contextlib.suppress(Exception):
            self.browser.close()

    def drain(self) -> None:
        try:
            drained = self.page.evaluate(
                "() => window.__vb ? window.__vb.drain() : null"
            )
        except Exception:  # noqa: BLE001
            return
        if not drained:
            return
        for key in DRAINED_KEYS:
            self.recording.data[key].extend(drained.get(key, []))
        self.recording.offsets.append((drained["now"], drained["offset"]))

    def evaluate(self, expression: str) -> Any:
        return self.page.evaluate(expression)

    def status_text(self) -> str:
        with contextlib.suppress(Exception):
            return str(
                self.page.evaluate("document.getElementById('status').textContent")
            )
        return ""

    def geometry(self) -> Geometry | None:
        message = self.page.evaluate("() => window.__vb && window.__vb.geometry")
        return Geometry.of(message) if message else None

    def stage(self) -> Stage:
        box = self.page.evaluate(
            "() => { const b = document.getElementById('stage').getBoundingClientRect();"
            " return [b.left, b.top, b.width, b.height]; }"
        )
        return Stage(*box)

    def view_state(self) -> dict[str, Any]:
        state = self.page.evaluate(
            """() => {
              const rect = (id) => {
                const element = document.getElementById(id);
                if (!element) {
                  return null;
                }
                const b = element.getBoundingClientRect();
                return { left: b.left, top: b.top, width: b.width, height: b.height };
              };
              const root = document.documentElement;
              const surface = rect("surface");
              const top = surface ? surface.top + window.scrollY : 0;
              return {
                stage: rect("stage"),
                surface,
                usable: { left: 0, top, width: root.clientWidth, height: root.clientHeight - top },
                viewport: [innerWidth, innerHeight, devicePixelRatio],
                geometry: window.__vb ? window.__vb.geometry : null,
              };
            }"""
        )
        return state if isinstance(state, dict) else {}

    def page_to_viewer(self, x: float, y: float) -> tuple[float, float]:
        geometry = self.geometry()
        stage = self.stage()
        if geometry is None:
            raise RuntimeError("no geometry yet")
        fx, fy = geometry.page_to_frame(x, y)
        return (
            stage.left + fx * stage.width / geometry.frame_width,
            stage.top + fy * stage.height / geometry.frame_height,
        )

    def viewer_px_per_page_px(self) -> float:
        geometry = self.geometry()
        stage = self.stage()
        if geometry is None:
            raise RuntimeError("no geometry yet")
        return (
            stage.width
            / geometry.frame_width
            * geometry.frame_width
            / geometry.source_width
            * geometry.ratio
        )

    def touch(self, kind: str, point: tuple[float, float] | None) -> None:
        points = [] if point is None else [{"x": point[0], "y": point[1]}]
        self.cdp.send("Input.dispatchTouchEvent", {"type": kind, "touchPoints": points})

    def mouse(self, kind: str, point: tuple[float, float], **extra: Any) -> None:
        self.cdp.send(
            "Input.dispatchMouseEvent",
            {"type": kind, "x": point[0], "y": point[1], **extra},
        )

    def key(self, kind: str, **extra: Any) -> None:
        self.cdp.send("Input.dispatchKeyEvent", {"type": kind, **extra})

    def tap(self, point: tuple[float, float], hold: float = 0.06) -> None:
        self.touch("touchStart", point)
        time.sleep(hold)
        self.touch("touchEnd", None)

    def drag(
        self,
        path: list[tuple[float, float]],
        rate_hz: float,
        hold_seconds: float = 0.0,
    ) -> None:
        began = time.perf_counter()
        step = 1 / rate_hz
        times: list[float] = []
        self.touch("touchStart", path[0])
        for index, point in enumerate(path[1:], start=1):
            pause_until(began + index * step)
            times.append(time.time() * 1000)
            self.touch("touchMove", point)
        self.dispatched("touchMove", rate_hz, times)
        if hold_seconds:
            pause_until(began + len(path) * step + hold_seconds)
        else:
            pause_until(began + len(path) * step)
        self.touch("touchEnd", None)

    def mouse_path(
        self, path: list[tuple[float, float]], rate_hz: float, buttons: int = 0
    ) -> None:
        began = time.perf_counter()
        step = 1 / rate_hz
        extra: dict[str, Any] = {"buttons": buttons}
        if buttons:
            extra["button"] = "left"
        times: list[float] = []
        for index, point in enumerate(path):
            pause_until(began + index * step)
            times.append(time.time() * 1000)
            self.mouse("mouseMoved", point, **extra)
        self.dispatched("mouseMoved", rate_hz, times)

    def wheel_burst(
        self, point: tuple[float, float], deltas: list[float], rate_hz: float
    ) -> None:
        began = time.perf_counter()
        times: list[float] = []
        for index, delta in enumerate(deltas):
            pause_until(began + index / rate_hz)
            times.append(time.time() * 1000)
            self.wheel(point, delta)
        self.dispatched("mouseWheel", rate_hz, times)

    def dispatched(self, kind: str, rate_hz: float, times: list[float]) -> None:
        self.recording.data["dispatches"].append(
            {"kind": kind, "requested_hz": rate_hz, "t": times}
        )

    def click(self, point: tuple[float, float], hold: float = 0.08) -> None:
        self.mouse("mousePressed", point, button="left", buttons=1, clickCount=1)
        time.sleep(hold)
        self.mouse("mouseReleased", point, button="left", buttons=0, clickCount=1)

    def wheel(self, point: tuple[float, float], dy: float, dx: float = 0.0) -> None:
        self.mouse("mouseWheel", point, deltaX=dx, deltaY=dy)

    def android_type(self, text: str) -> None:
        unidentified = {"key": "Unidentified", "windowsVirtualKeyCode": 229}
        self.key("rawKeyDown", **unidentified)
        self.cdp.send("Input.insertText", {"text": text})
        self.key("keyUp", **unidentified)

    def type_key(self, character: str, shift: bool = False, hold: float = 0.04) -> None:
        modifiers = 8 if shift else 0
        if shift:
            self.key(
                "rawKeyDown",
                key="Shift",
                code="ShiftLeft",
                windowsVirtualKeyCode=16,
                modifiers=8,
            )
        code = f"Key{character.upper()}" if character.isalpha() else ""
        virtual = ord(character.upper()) if character.isalnum() else ord(character)
        self.key(
            "keyDown",
            key=character,
            code=code,
            text=character,
            unmodifiedText=character.lower(),
            windowsVirtualKeyCode=virtual,
            modifiers=modifiers,
        )
        time.sleep(hold)
        self.key(
            "keyUp",
            key=character,
            code=code,
            windowsVirtualKeyCode=virtual,
            modifiers=modifiers,
        )
        if shift:
            self.key("keyUp", key="Shift", code="ShiftLeft", windowsVirtualKeyCode=16)


def linear_path(
    start: tuple[float, float], end: tuple[float, float], steps: int
) -> list[tuple[float, float]]:
    return [
        (
            start[0] + (end[0] - start[0]) * i / steps,
            start[1] + (end[1] - start[1]) * i / steps,
        )
        for i in range(steps + 1)
    ]


def eased_path(
    start: tuple[float, float], end: tuple[float, float], steps: int
) -> list[tuple[float, float]]:
    def ease(u: float) -> float:
        return 0.5 - math.cos(math.pi * u) / 2

    bow = 0.08 * math.hypot(end[0] - start[0], end[1] - start[1])
    nx, ny = -(end[1] - start[1]), end[0] - start[0]
    length = math.hypot(nx, ny) or 1.0
    return [
        (
            start[0]
            + (end[0] - start[0]) * ease(i / steps)
            + nx / length * bow * math.sin(math.pi * i / steps),
            start[1]
            + (end[1] - start[1]) * ease(i / steps)
            + ny / length * bow * math.sin(math.pi * i / steps),
        )
        for i in range(steps + 1)
    ]


def _json(value: object) -> str:
    import json

    return json.dumps(value)


@contextlib.contextmanager
def playwright_session() -> Iterator[Playwright]:
    from playwright.sync_api import sync_playwright

    with sync_playwright() as playwright:
        yield playwright
