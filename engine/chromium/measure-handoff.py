import argparse
import base64
import ctypes
import importlib.util
import itertools
import json
import os
import shlex
import statistics
import subprocess
import sys
import time
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "check_patches", Path(__file__).with_name("check-patches.py")
)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

QUALITY = 70
VIEWERS = {"viewer-1920x1080": (1920, 1080), "viewer-1280x800": (1280, 800)}
STEP = 200
OBSERVER = """<script>
window.seen = {events: {}, longtasks: 0};
const count = e => { seen.events[e.type] = (seen.events[e.type] || 0) + 1; };
for (const type of ['visibilitychange', 'freeze', 'resume'])
  document.addEventListener(type, count, true);
for (const type of ['focus', 'blur', 'resize', 'pagehide', 'pageshow', 'scroll'])
  addEventListener(type, count, true);
new PerformanceObserver(list => { seen.longtasks += list.getEntries().length; })
  .observe({type: 'longtask'});
</script>"""
check.PAGES["/animate"] = f"""<!doctype html><style>body{{margin:0}}canvas{{display:block}}</style>
<canvas id=c></canvas>{OBSERVER}<script>
c.width = innerWidth * devicePixelRatio; c.height = innerHeight * devicePixelRatio;
const g = c.getContext('2d'); let n = 0;
const draw = () => {{ n += 1; g.fillStyle = `hsl(${{n % 360}} 70% 50%)`;
  g.fillRect(0, 0, c.width, c.height); g.fillStyle = '#fff'; g.font = '200px sans-serif';
  g.fillText(String(n), 100, 400); requestAnimationFrame(draw); }};
requestAnimationFrame(draw);
</script>"""
check.PAGES["/static"] = f"""<!doctype html><style>body{{margin:0;font:24px sans-serif}}
main{{height:40000px;background:repeating-linear-gradient(#eee 0 100px,#ccd 100px 200px)}}</style>
<main>static</main>{OBSERVER}<script>
window.presses = 0;
const step = () => {{ presses += 1; document.scrollingElement.scrollTop = presses * {STEP};
  document.body.style.background = presses % 2 ? '#fdd' : '#dfd'; }};
addEventListener('mousedown', step); addEventListener('keydown', step);
</script>"""
OBSERVE = """new Promise(resolve => { const t = []; const tick = now => {
  t.push(now); if (t.length < 121) requestAnimationFrame(tick); else resolve({
    raf: t.slice(1).map((v, i) => v - t[i]),
    visibility: document.visibilityState, focused: document.hasFocus(),
    inner: [innerWidth, innerHeight], outer: [outerWidth, outerHeight],
    screen_xy: [screenX, screenY], dpr: devicePixelRatio,
    events: seen.events, longtasks: seen.longtasks }); };
  requestAnimationFrame(tick); })"""


class RusageInfoV2(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16), ("user", ctypes.c_uint64), ("system", ctypes.c_uint64)] + [
        (f"rest{index}", ctypes.c_uint64) for index in range(16)
    ]


libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")


class Timebase(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]


timebase = Timebase()
libc.mach_timebase_info(ctypes.byref(timebase))


def tree_cpu_seconds(root: int) -> float:
    listing = subprocess.run(["ps", "-axo", "pid=,ppid="], capture_output=True, text=True, check=True).stdout
    children: dict[int, list[int]] = {}
    for line in listing.splitlines():
        pid, parent = map(int, line.split())
        children.setdefault(parent, []).append(pid)
    pending, total = [root], 0.0
    while pending:
        pid = pending.pop()
        pending.extend(children.get(pid, []))
        info = RusageInfoV2()
        if libc.proc_pid_rusage(pid, 2, ctypes.byref(info)) == 0:
            total += (info.user + info.system) * timebase.numer / timebase.denom / 1e9
    return total


def jpeg_size(data: bytes) -> tuple[int, int]:
    index = 2
    while index < len(data):
        marker, length = data[index + 1], int.from_bytes(data[index + 2 : index + 4], "big")
        if marker in (0xC0, 0xC1, 0xC2):
            return int.from_bytes(data[index + 7 : index + 9], "big"), int.from_bytes(data[index + 5 : index + 7], "big")
        index += 2 + length
    return (0, 0)


class StreamingBrowser(check.Browser):
    def receive(self, timeout: float | None = None) -> dict | None:
        message = super().receive(timeout)
        if message and message.get("method") == "Page.screencastFrame":
            self.send("Page.screencastFrameAck", {"sessionId": message["params"]["sessionId"]})
        return message

    def pump(self, seconds: float) -> None:
        deadline = time.monotonic() + seconds
        while (left := deadline - time.monotonic()) > 0:
            self.receive(left)

    def frames(self, since: float = 0.0, until: float = float("inf")) -> list[tuple[float, dict]]:
        return [(at, event["params"]) for at, event in self.events if event["method"] == "Page.screencastFrame" and since <= at < until]

    def start(self, viewer: tuple[int, int]) -> None:
        self.call("Page.startScreencast", {"format": "jpeg", "quality": QUALITY, "maxWidth": viewer[0], "maxHeight": viewer[1]})

    def stop(self) -> None:
        self.call("Page.stopScreencast")


def summarize_observation(observation: dict) -> dict:
    raf = observation.pop("raf")
    return {**observation, "raf_median_ms": round(statistics.median(raf), 2), "raf_max_ms": round(max(raf), 2)}


def frame_stats(frames: list[tuple[float, dict]], seconds: float) -> dict:
    if not frames:
        return {"frames": 0, "fps": 0.0}
    sizes = {jpeg_size(base64.b64decode(params["data"])) for _, params in frames[-5:]}
    gaps = [b[0] - a[0] for a, b in itertools.pairwise(frames)]
    return {
        "frames": len(frames),
        "fps": round(len(frames) / seconds, 1),
        "gap_median_ms": round(statistics.median(gaps) * 1000, 1) if gaps else None,
        "gap_p95_ms": round(sorted(gaps)[int(len(gaps) * 0.95)] * 1000, 1) if gaps else None,
        "jpeg_kib_median": round(statistics.median(len(params["data"]) * 3 / 4 for _, params in frames) / 1024, 1),
        "jpeg_px": sorted(sizes),
        "device_css_px": sorted({(params["metadata"]["deviceWidth"], params["metadata"]["deviceHeight"]) for _, params in frames}),
    }


def animate(binary: Path, switches: list[str], work: Path, pages, seconds: float) -> dict:
    browser = StreamingBrowser(binary, switches, work)
    try:
        browser.open(pages.url("/animate"))
        browser.pump(2.0)
        before = summarize_observation(browser.evaluate(OBSERVE))
        cpu = tree_cpu_seconds(browser.process.pid)
        browser.pump(seconds)
        idle_cpu = (tree_cpu_seconds(browser.process.pid) - cpu) / seconds * 100
        result = {"before": before, "cpu_percent_without_stream": round(idle_cpu, 1), "viewers": {}}
        for name, viewer in VIEWERS.items():
            browser.start(viewer)
            browser.pump(1.0)
            started, cpu = time.monotonic(), tree_cpu_seconds(browser.process.pid)
            browser.pump(seconds)
            streaming_cpu = (tree_cpu_seconds(browser.process.pid) - cpu) / seconds * 100
            frames = frame_stats(browser.frames(started, time.monotonic()), seconds)
            during = summarize_observation(browser.evaluate(OBSERVE))
            browser.stop()
            result["viewers"][name] = {
                **frames,
                "cpu_percent": round(streaming_cpu, 1),
                "during": during,
            }
        browser.pump(1.0)
        result["after"] = summarize_observation(browser.evaluate(OBSERVE))
        return result
    finally:
        browser.close()


def latency(binary: Path, switches: list[str], work: Path, pages, trials: int) -> dict:
    browser = StreamingBrowser(binary, switches, work)
    try:
        browser.open(pages.url("/static"))
        browser.start(VIEWERS["viewer-1920x1080"])
        browser.pump(1.0)
        idle_from = time.monotonic()
        browser.pump(5.0)
        idle = len(browser.frames(idle_from))
        results: dict[str, list[float]] = {"mouse": [], "key": []}
        for trial in range(1, 2 * trials + 1):
            kind = "mouse" if trial % 2 else "key"
            sent = time.monotonic()
            if kind == "mouse":
                for event in ("mousePressed", "mouseReleased"):
                    browser.send("Input.dispatchMouseEvent", {"type": event, "x": 700, "y": 450, "button": "left", "buttons": 1 if event == "mousePressed" else 0, "clickCount": 1, "force": 0.5 if event == "mousePressed" else 0})
            else:
                for event in ("keyDown", "keyUp"):
                    browser.send("Input.dispatchKeyEvent", {"type": event, "key": "a", "code": "KeyA", "windowsVirtualKeyCode": 65, **({"text": "a"} if event == "keyDown" else {})})
            target, deadline = trial * STEP, sent + 2.0
            seen = None
            while seen is None and time.monotonic() < deadline:
                browser.receive(0.05)
                seen = next((at for at, params in browser.frames(sent) if abs(params["metadata"]["scrollOffsetY"] - target) < 1), None)
            if seen is not None:
                results[kind].append((seen - sent) * 1000)
            browser.pump(0.25 + 0.05 * (trial % 3))
        browser.stop()
        return {
            "idle_frames_per_5s": idle,
            **{
                kind: {"trials": len(values), "median_ms": round(statistics.median(values), 1), "p90_ms": round(sorted(values)[int(len(values) * 0.9)], 1), "max_ms": round(max(values), 1)}
                for kind, values in results.items() if values
            },
            "presses_seen_by_page": browser.evaluate("presses"),
        }
    finally:
        browser.close()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--switches", default="")
    parser.add_argument("--seconds", type=float, default=10.0)
    parser.add_argument("--trials", type=int, default=20)
    arguments = parser.parse_args()
    arguments.work.mkdir(parents=True, exist_ok=True)
    switches = shlex.split(arguments.switches)
    pages = check.Pages()
    report = {
        "measured_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "load_1m_at_start": round(os.getloadavg()[0], 2),
        "switches": switches,
        "animate": animate(arguments.binary, switches, arguments.work, pages, arguments.seconds),
        "latency": latency(arguments.binary, switches, arguments.work, pages, arguments.trials),
        "load_1m_at_end": round(os.getloadavg()[0], 2),
    }
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
