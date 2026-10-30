import argparse
import json
import os
import select
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

WINDOW = ("--window-size=1440,900", "--window-position=120,90")
BASE = (
    "--headless",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--password-store=basic",
    "--use-mock-keychain",
    *WINDOW,
)
SCREEN = (
    "--screen-info={3024x1964 devicePixelRatio=2 colorDepth=30 "
    "workAreaTop=74 isInternal=1 label='Built-in Retina Display'"
)
FRAMES = """new Promise(resolve => { const t = []; const tick = now => {
  t.push(now); if (t.length < 121) requestAnimationFrame(tick);
  else resolve(t.slice(1).map((v, i) => v - t[i])); };
  requestAnimationFrame(tick); })"""
DEVICE = """({ colorDepth: screen.colorDepth,
  hdr: matchMedia('(dynamic-range: high)').matches,
  p3: matchMedia('(color-gamut: p3)').matches,
  dpr: devicePixelRatio, ua: navigator.userAgent,
  brands: navigator.userAgentData.brands.map(b => b.brand) })"""

PAGES = {
    "/blank": "<!doctype html><title>blank</title>",
    "/drag": """<!doctype html><style>body{margin:0}
#source{position:absolute;left:100px;top:100px;width:80px;height:80px;background:#48c}
#sink{position:absolute;left:500px;top:300px;width:160px;height:160px;background:#c84}
</style><div id=source draggable=true></div><div id=sink></div><script>
window.log = [];
const keep = e => log.push([e.type, e.clientX, e.clientY, e.screenX, e.screenY]);
for (const type of ['mousemove', 'dragstart', 'dragenter', 'dragover', 'drop'])
  addEventListener(type, keep, true);
sink.addEventListener('dragover', e => e.preventDefault());
sink.addEventListener('drop', e => e.preventDefault());
</script>""",
    "/frame": """<!doctype html><style>body{margin:0}
iframe{position:absolute;left:100px;top:100px;width:300px;height:200px;border:0}
</style><iframe id=child></iframe><script>
window.log = []; window.loaded = false;
addEventListener('message', e => log.push(['child', ...e.data]));
for (const type of ['mousemove', 'mouseup'])
  addEventListener(type, e => log.push(['parent', e.type, e.clientX, e.clientY]));
child.onload = () => { loaded = true; };
child.src = 'http://localhost:' + location.port + '/child';
</script>""",
    "/child": """<!doctype html><style>html,body{margin:0;height:100%;background:#8c4}</style>
<script>for (const type of ['mousedown', 'mousemove', 'mouseup'])
  addEventListener(type, e => parent.postMessage([e.type, e.clientX, e.clientY], '*'));
</script>""",
}


class Pages:
    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                body = PAGES.get(self.path)
                if body is None:
                    self.send_error(404)
                    return
                data = body.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.port = self.server.server_address[1]

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self.port}{path}"


class Browser:
    def __init__(self, binary: Path, switches: list[str], work: Path) -> None:
        self.profile = Path(tempfile.mkdtemp(prefix="e13-", dir=work))
        browser_reads, self.to_browser = os.pipe()
        self.from_browser, browser_writes = os.pipe()
        command = shlex.join(
            [str(binary), f"--user-data-dir={self.profile}", *BASE, *switches]
        )
        self.process = subprocess.Popen(
            ["/bin/sh", "-c", f"exec {command} 3<&{browser_reads} 4>&{browser_writes}"],
            pass_fds=(browser_reads, browser_writes),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        os.close(browser_reads)
        os.close(browser_writes)
        self.buffer = b""
        self.next_id = 0
        self.session = ""
        self.events: list[tuple[float, dict]] = []

    def send(self, method: str, params: dict | None = None, session: bool = True) -> int:
        self.next_id += 1
        message = {"id": self.next_id, "method": method, "params": params or {}}
        if session and self.session:
            message["sessionId"] = self.session
        os.write(self.to_browser, json.dumps(message).encode() + b"\0")
        return self.next_id

    def receive(self, timeout: float | None = None) -> dict | None:
        while b"\0" not in self.buffer:
            if timeout is not None and not select.select([self.from_browser], [], [], timeout)[0]:
                return None
            chunk = os.read(self.from_browser, 1 << 20)
            if not chunk:
                raise RuntimeError("browser closed the pipe")
            self.buffer += chunk
        raw, self.buffer = self.buffer.split(b"\0", 1)
        message = json.loads(raw)
        if "method" in message:
            self.events.append((time.monotonic(), message))
        return message

    def call(self, method: str, params: dict | None = None, session: bool = True) -> dict:
        call_id = self.send(method, params, session)
        while True:
            reply = self.receive()
            if reply.get("id") == call_id:
                if "error" in reply:
                    raise RuntimeError(f"{method}: {reply['error']}")
                return reply["result"]

    def open(self, url: str) -> None:
        initial = [
            info["targetId"]
            for info in self.call("Target.getTargets", session=False)["targetInfos"]
            if info["type"] == "page"
        ]
        target = self.call(
            "Target.createTarget",
            {"url": url, "newWindow": True, "width": 1440, "height": 900},
            session=False,
        )
        for target_id in initial:
            self.call("Target.closeTarget", {"targetId": target_id}, session=False)
        attached = self.call(
            "Target.attachToTarget",
            {"targetId": target["targetId"], "flatten": True},
            session=False,
        )
        self.session = attached["sessionId"]
        self.wait("document.readyState === 'complete'")

    def evaluate(self, expression: str):
        result = self.call(
            "Runtime.evaluate",
            {"expression": expression, "awaitPromise": True, "returnByValue": True},
        )
        return result["result"].get("value")

    def wait(self, expression: str, timeout: float = 10.0) -> None:
        deadline = time.monotonic() + timeout
        while not self.evaluate(expression):
            if time.monotonic() > deadline:
                raise TimeoutError(expression)
            time.sleep(0.05)

    def mouse(self, kind: str, x: float, y: float, pressed: bool) -> None:
        params = {"type": kind, "x": x, "y": y, "button": "left" if kind != "mouseMoved" or pressed else "none"}
        params["buttons"] = 1 if pressed else 0
        if kind != "mouseMoved":
            params["clickCount"] = 1
        if pressed:
            params["force"] = 0.5
        self.call("Input.dispatchMouseEvent", params)

    def glide(self, start: tuple[float, float], end: tuple[float, float], steps: int) -> None:
        for step in range(1, steps + 1):
            x = start[0] + (end[0] - start[0]) * step / steps
            y = start[1] + (end[1] - start[1]) * step / steps
            self.mouse("mouseMoved", x, y, True)
            time.sleep(0.016)

    def close(self) -> None:
        try:
            self.call("Browser.close", session=False)
            self.process.wait(timeout=10)
        except (RuntimeError, OSError, subprocess.TimeoutExpired):
            self.process.kill()
            self.process.wait()
        finally:
            os.close(self.to_browser)
            os.close(self.from_browser)
            shutil.rmtree(self.profile, ignore_errors=True)


def screen(browser: Browser, pages: Pages) -> dict:
    browser.open(pages.url("/blank"))
    time.sleep(1.0)
    intervals = browser.evaluate(FRAMES)
    return {**browser.evaluate(DEVICE), "frame_ms_median": round(statistics.median(intervals), 2)}


def drag(browser: Browser, pages: Pages) -> dict:
    browser.open(pages.url("/drag"))
    browser.mouse("mouseMoved", 140, 140, False)
    browser.mouse("mousePressed", 140, 140, True)
    browser.glide((140, 140), (580, 380), 30)
    browser.mouse("mouseReleased", 580, 380, True)
    time.sleep(0.3)
    log = browser.evaluate("log")
    offsets = {}
    for kind, client_x, client_y, screen_x, screen_y in log:
        offsets.setdefault(kind, set()).add((screen_x - client_x, screen_y - client_y))
    return {kind: sorted(values) for kind, values in offsets.items()}


def frame(browser: Browser, pages: Pages) -> dict:
    browser.open(pages.url("/frame"))
    browser.wait("loaded")
    time.sleep(0.5)
    browser.mouse("mouseMoved", 250, 200, False)
    browser.mouse("mousePressed", 250, 200, True)
    browser.glide((250, 200), (700, 520), 30)
    browser.mouse("mouseReleased", 700, 520, True)
    time.sleep(0.5)
    log = browser.evaluate("log")
    child_outside = [row for row in log if row[0] == "child" and row[1] == "mousemove" and (row[2] > 300 or row[3] > 200)]
    child_up = [row for row in log if row[0] == "child" and row[1] == "mouseup"]
    parent_moves = [row for row in log if row[0] == "parent" and row[1] == "mousemove"]
    return {
        "child_events": len([row for row in log if row[0] == "child"]),
        "child_moves_outside_frame": len(child_outside),
        "child_mouseup": len(child_up),
        "parent_moves_while_pressed": len(parent_moves),
    }


CHECKS = {
    "0001-headless-screen": (
        screen,
        [SCREEN + "}"],
        [
            SCREEN + " refreshRate=120 hdrMaxLuminanceRelative=16}",
            "--enable-features=UseDisplayRefreshRateForTimer",
            "--force-color-profile=display-p3-d65",
        ],
    ),
    "0002-drag-screen-points": (drag, [], ["--enable-features=DevToolsDragScreenPoints"]),
    "0003-mouse-through-input-router": (
        frame,
        [],
        ["--enable-features=DevToolsMouseThroughInputRouter"],
    ),
    "0004-user-agent-as-chrome": (screen, [], ["--enable-features=UserAgentAsChrome"]),
}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("check", nargs="*", default=list(CHECKS))
    arguments = parser.parse_args()
    arguments.work.mkdir(parents=True, exist_ok=True)
    pages = Pages()
    report = {}
    for name in arguments.check:
        probe, off, on = CHECKS[name]
        report[name] = {}
        for gate, switches in (("off", off), ("on", on)):
            browser = Browser(arguments.binary, switches, arguments.work)
            try:
                report[name][gate] = probe(browser, pages)
            finally:
                browser.close()
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
