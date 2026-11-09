from __future__ import annotations

import json
import re
import threading
import time
from collections.abc import Collection, Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import TracebackType
from typing import Final, Self
from urllib.parse import parse_qs, urlsplit

LOOPBACK: Final = "127.0.0.1"
MAX_REPORT_BYTES: Final = 256 * 1024
DONE: Final = "done"
FRAMES: Final = "frames"
RUN_ID: Final = re.compile(r"[a-f0-9]{8,32}")
REPORT_NAME: Final = re.compile(r"[a-z][a-z0-9-]{0,31}")
CONTENT_SECURITY_POLICY: Final = (
    "default-src 'self' 'unsafe-inline' 'unsafe-eval' blob: data:"
)

ORDER_PAGE: Final = """<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Order seats</title>
<style>
body{{margin:0;font-family:sans-serif;min-height:4200px}}
main{{padding:24px;max-width:720px}}
label{{display:block;margin:10px 0}}
.sizes button,#help,#place-order{{margin-right:8px;padding:6px 14px}}
#tiles{{display:flex;gap:12px;margin:24px 0}}
.tile{{width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;
display:flex;align-items:center;justify-content:center}}
#seats{{display:block;width:480px;height:240px;cursor:crosshair;border:1px solid #333}}
#fingerprint{{width:320px;height:48px;border:0;margin-top:3200px}}
</style>
<script src="/pre.js"></script>
<script src="/bundles/botscent.js"></script>
<script src="/bundles/double-agent.js"></script>
<script src="/bundles/botd.js"></script>
<script src="/bundles/fpscanner.js"></script>
</head><body><main>
<h1>Order seats</h1>
<div class="sizes"><button type="button">Size S</button>
<button type="button">Size M</button><button type="button">Size L</button></div>
<label>Full name <input name="name" autocomplete="off"></label>
<label>Email <input name="email" type="email" autocomplete="off"></label>
<label>Notes <textarea name="notes" rows="3"></textarea></label>
<div><label for="gift">Gift wrap</label><input id="gift" type="checkbox"></div>
<label>Shipping <select name="shipping"><option>Standard</option>
<option>Express</option><option>Pickup</option></select></label>
<p><button type="button" id="help" title="Seats are held for ten minutes">Help</button>
<button type="button" id="place-order">Place order</button></p>
<p id="status">Choose your seats.</p>
<div id="tiles"><div class="tile">Tile A</div>
<div class="tile">Tile B</div>
<div class="tile">Tile C</div></div>
<canvas id="seats" width="480" height="240" role="img" aria-label="Seat map"></canvas>
<iframe id="fingerprint" title="Fingerprint check" src="/creep?run={run}"></iframe>
</main><script src="/glue.js"></script></body></html>
"""

CREEP_PAGE: Final = """<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Fingerprint check</title>
<script src="/creep-pre.js"></script>
<script src="/bundles/creepjs.js" defer></script>
<script src="/creep-glue.js" defer></script>
</head><body><div hidden><div id="fingerprint-data"></div></div></body></html>
"""

POST_SCRIPT: Final = """
const run = new URLSearchParams(location.search).get("run");
const post = (detector, report) => fetch(
  "/report?run=" + encodeURIComponent(run) + "&detector=" + detector,
  {method: "POST", headers: {"Content-Type": "application/json"},
   body: JSON.stringify(report)},
).catch(() => {});
const failed = (detector) => (error) =>
  post(detector, {error: (error && error.name) || "Error"});
const flags = (record, key) => Object.fromEntries(
  Object.entries(record || {}).map(([name, value]) => [name, !!(value && value[key])]));
"""

PRE_SCRIPT: Final = "window.__fpjs_d_m = true;\n"

GLUE_SCRIPT: Final = (
    "(() => {"
    + POST_SCRIPT
    + """
let frames = 0;
const frame = () => { frames += 1; requestAnimationFrame(frame); };
requestAnimationFrame(frame);
const frameRate = () => new Promise((resolve) => {
  const start = frames, began = performance.now();
  setTimeout(() => resolve((frames - start) * 1000 / (performance.now() - began)), 1000);
});

const seats = document.getElementById("seats").getContext("2d");
for (let row = 0; row < 6; row += 1) {
  for (let seat = 0; seat < 12; seat += 1) {
    seats.fillStyle = (row + seat) % 5 ? "#6a6" : "#a66";
    seats.fillRect(12 + seat * 38, 12 + row * 36, 30, 28);
  }
}
const status = document.getElementById("status");
document.getElementById("seats").addEventListener("click", () => {
  status.textContent = "Seat chosen.";
});
const tiles = document.getElementById("tiles");
let held = null;
tiles.addEventListener("pointerdown", (event) => { held = event.target.closest(".tile"); });
document.addEventListener("pointerup", (event) => {
  if (!held) return;
  const below = document.elementFromPoint(event.clientX, event.clientY);
  const over = below && below.closest(".tile");
  if (over && over !== held) tiles.insertBefore(held, over);
  held = null;
});

const engine = DoubleAgentLib.createEngine(window, {profile: "ecommerce"});
const doubleAgent = (verdict) => ({
  class: verdict.class,
  probability: verdict.probability,
  evidence: verdict.evidence || "sufficient",
  signals: engine.payload().signals.map((signal) => ({code: signal.c, llr: signal.l})),
});
engine.ready.then((verdict) => post("double-agent", doubleAgent(verdict)),
  failed("double-agent"));

BotdLib.load({monitoring: false}).then((detector) => {
  const result = detector.detect();
  post("botd", {bot: result.bot, botKind: result.botKind || null,
    detections: flags(detector.getDetections(), "bot")});
}).catch(failed("botd"));

new FpScannerLib.default().collectFingerprint({encrypt: false}).then((print) =>
  post("fpscanner", {detected: flags(print.fastBotDetectionDetails, "detected")}),
).catch(failed("fpscanner"));

document.getElementById("place-order").addEventListener("click", async () => {
  status.textContent = "Order received.";
  await post("botscent", window.botscent.verdict());
  await post("double-agent", doubleAgent(engine.score("checkout")));
  await post("frames", {raf_hz: await frameRate()});
  await post("done", {});
});
})();
"""
)

CREEP_PRE_SCRIPT: Final = """(() => {
const Native = window.RTCPeerConnection;
if (!Native) return;
window.RTCPeerConnection = class extends Native {
  constructor(config, ...rest) { super({...(config || {}), iceServers: []}, ...rest); }
};
})();
"""

CREEP_GLUE_SCRIPT: Final = (
    "(() => {"
    + POST_SCRIPT
    + """
const began = performance.now();
const truthy = (record) => Object.keys(record || {}).filter((key) => record[key] === true);
const poll = () => {
  const print = window.Fingerprint;
  if (print) {
    const headless = print.headless || {};
    post("creepjs", {
      likeHeadlessRating: headless.likeHeadlessRating,
      headlessRating: headless.headlessRating,
      stealthRating: headless.stealthRating,
      likeHeadless: truthy(headless.likeHeadless),
      headless: truthy(headless.headless),
      stealth: truthy(headless.stealth),
      lies: Object.keys((print.lies && print.lies.data) || {}),
    });
    return;
  }
  if (performance.now() - began > 90000) { post("creepjs", {error: "Timeout"}); return; }
  setTimeout(poll, 500);
};
poll();
})();
"""
)

SCRIPTS: Final = {
    "/pre.js": PRE_SCRIPT,
    "/glue.js": GLUE_SCRIPT,
    "/creep-pre.js": CREEP_PRE_SCRIPT,
    "/creep-glue.js": CREEP_GLUE_SCRIPT,
}


class RunState:
    def __init__(self) -> None:
        self.headers: dict[str, str] | None = None
        self.reports: dict[str, object] = {}


class DetectorServer:
    def __init__(self, bundles: Mapping[str, Path]) -> None:
        self._bundles = {
            f"/bundles/{name}.js": path.read_bytes() for name, path in bundles.items()
        }
        self._runs: dict[str, RunState] = {}
        self._lock = threading.Condition()
        self._server = ThreadingHTTPServer((LOOPBACK, 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://{LOOPBACK}:{self._server.server_address[1]}"

    def expect(self, run: str) -> None:
        if not RUN_ID.fullmatch(run):
            raise ValueError("a run id is 8 to 32 lowercase hex digits")
        with self._lock:
            self._runs[run] = RunState()

    def forget(self, run: str) -> None:
        with self._lock:
            self._runs.pop(run, None)

    def headers(self, run: str) -> dict[str, str] | None:
        with self._lock:
            state = self._runs.get(run)
            return (
                None if state is None or state.headers is None else dict(state.headers)
            )

    def reports(self, run: str) -> dict[str, object]:
        with self._lock:
            state = self._runs.get(run)
            return {} if state is None else dict(state.reports)

    def wait(
        self, run: str, expected: Collection[str], timeout: float
    ) -> dict[str, object]:
        deadline = time.monotonic() + timeout
        with self._lock:
            while True:
                state = self._runs.get(run)
                have = set() if state is None else set(state.reports)
                remaining = deadline - time.monotonic()
                if {DONE, *expected} <= have or remaining <= 0:
                    return {} if state is None else dict(state.reports)
                self._lock.wait(remaining)

    def _record(self, run: str, name: str, report: object) -> bool:
        with self._lock:
            state = self._runs.get(run)
            if state is None:
                return False
            state.reports[name] = report
            self._lock.notify_all()
            return True

    def _visit(self, run: str, headers: Mapping[str, str]) -> bool:
        with self._lock:
            state = self._runs.get(run)
            if state is None:
                return False
            if state.headers is None:
                state.headers = dict(headers)
            return True

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, kind: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Security-Policy", CONTENT_SECURITY_POLICY)
                self.end_headers()
                self.wfile.write(body)

            def _target(self) -> tuple[str, Mapping[str, list[str]]]:
                parts = urlsplit(self.path)
                return parts.path, parse_qs(parts.query)

            def do_GET(self) -> None:
                path, query = self._target()
                run = query.get("run", [""])[0]
                if (
                    path == "/order"
                    and RUN_ID.fullmatch(run)
                    and server._visit(run, dict(self.headers.items()))
                ):
                    page = ORDER_PAGE.format(run=run).encode()
                    self._send(200, page, "text/html; charset=utf-8")
                    return
                if path == "/creep" and RUN_ID.fullmatch(run):
                    self._send(200, CREEP_PAGE.encode(), "text/html; charset=utf-8")
                    return
                if path in SCRIPTS:
                    self._send(200, SCRIPTS[path].encode(), "text/javascript")
                    return
                if path in server._bundles:
                    self._send(200, server._bundles[path], "text/javascript")
                    return
                self._send(404, b"", "text/plain")

            def do_POST(self) -> None:
                path, query = self._target()
                run = query.get("run", [""])[0]
                name = query.get("detector", [""])[0]
                length = int(self.headers.get("Content-Length", "0") or 0)
                if (
                    path != "/report"
                    or not RUN_ID.fullmatch(run)
                    or not REPORT_NAME.fullmatch(name)
                    or length > MAX_REPORT_BYTES
                ):
                    self._send(400, b"", "text/plain")
                    return
                try:
                    report = json.loads(self.rfile.read(length) or b"null")
                except ValueError:
                    self._send(400, b"", "text/plain")
                    return
                accepted = server._record(run, name, report)
                self._send(204 if accepted else 404, b"", "text/plain")

        return Handler

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()
