from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import statistics
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Sequence
from datetime import UTC, datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Self

from benchmark.chromium.cdp import Chromium, Event, Page, open_window
from benchmark.chromium.signals import (
    TARGET_SECTION,
    Step,
    drag_plan,
    drag_signals,
    idle_frame_signals,
    mouse_signals,
    pointer_plan,
    pointer_signals,
)
from benchmark.efficiency.__main__ import refuse_trackable_output

LOOPBACK_HOST = "127.0.0.1"
PROBE_PAGE = Path(__file__).with_name("probe.html")
WINDOW_SIZE = (1440, 900)
SEED = 20261030
IDLE_SECONDS = 2.0
SOURCE_ID = "source"
SINK_ID = "sink"
TYPED_TEXT = "probe"
SPIN_SECONDS = 0.012

MOUSE_EVENTS = {
    "move": "mouseMoved",
    "press": "mousePressed",
    "release": "mouseReleased",
}


class ProbeServer:
    def __init__(self) -> None:
        body = PROBE_PAGE.read_bytes()

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer((LOOPBACK_HOST, 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://{LOOPBACK_HOST}:{self._server.server_address[1]}/probe.html"

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()


def _wait_until(deadline: float) -> float:
    while (remaining := deadline - time.perf_counter()) > SPIN_SECONDS:
        time.sleep(remaining - SPIN_SECONDS)
    while time.perf_counter() < deadline:
        pass
    return time.perf_counter() - deadline


def dispatch_plan(
    page: Page, plan: Sequence[Step], force: float | None = None
) -> dict[str, object]:
    held = False
    lateness: list[float] = []
    calls: list[int] = []
    started = time.perf_counter() + 0.05
    for step in plan:
        lateness.append(_wait_until(started + step.at_ms / 1000) * 1000)
        if step.kind == "press":
            held = True
        params: dict[str, object] = {
            "type": MOUSE_EVENTS[step.kind],
            "x": step.x,
            "y": step.y,
            "button": "left" if step.kind != "move" or held else "none",
            "buttons": 1 if held else 0,
        }
        if step.kind != "move":
            params["clickCount"] = 1
        if force is not None and held:
            params["force"] = force
        if step.kind == "release":
            held = False
        calls.append(page.send("Input.dispatchMouseEvent", params))
    answers: list[float] = []
    for identifier in calls:
        page.browser.result(identifier)
        answers.append(page.browser.answer_seconds(identifier) * 1000)
    return {
        "steps": len(plan),
        "lateness_ms_p95": round(sorted(lateness)[int(0.95 * (len(lateness) - 1))], 2),
        "answer_ms_quartiles": [
            round(value, 2) for value in statistics.quantiles(answers, n=4)
        ],
    }


def _section(page: Page, name: str) -> None:
    page.evaluate(f"window.__probe.section = {json.dumps(name)}")


def _center(page: Page, element: str) -> tuple[float, float]:
    box = page.evaluate(
        f"(() => {{ const r = document.getElementById({json.dumps(element)})"
        ".getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()"
    )
    return float(box[0]), float(box[1])


def _intercepted_drag(page: Page, plan: Sequence[Step]) -> dict[str, object]:
    intercepted: list[Event] = []

    def listen(event: Event) -> None:
        if (
            event.method == "Input.dragIntercepted"
            and event.session_id == page.session_id
        ):
            intercepted.append(event)

    page.browser.listeners.append(listen)
    page.call("Input.setInterceptDrags", {"enabled": True})
    try:
        report = dispatch_plan(page, plan)
        time.sleep(0.2)
        if intercepted:
            data = intercepted[0].params["data"]
            end = plan[-1]
            for kind in ("dragEnter", "dragOver", "drop"):
                page.call(
                    "Input.dispatchDragEvent",
                    {"type": kind, "x": end.x, "y": end.y, "data": data},
                )
        report["intercepted"] = len(intercepted)
        return report
    finally:
        page.call("Input.setInterceptDrags", {"enabled": False})
        page.browser.listeners.remove(listen)


def _type(page: Page) -> None:
    field = _center(page, "field")
    dispatch_plan(
        page,
        [
            Step(0.0, "move", *field),
            Step(40.0, "press", *field),
            Step(100.0, "release", *field),
        ],
    )
    for character in TYPED_TEXT:
        page.call(
            "Input.dispatchKeyEvent",
            {
                "type": "keyDown",
                "key": character,
                "code": f"Key{character.upper()}",
                "text": character,
                "windowsVirtualKeyCode": ord(character.upper()),
            },
        )
        page.call(
            "Input.dispatchKeyEvent",
            {
                "type": "keyUp",
                "key": character,
                "code": f"Key{character.upper()}",
                "windowsVirtualKeyCode": ord(character.upper()),
            },
        )


def probe_variant(
    binary: Path,
    switches: Sequence[str],
    targets: int,
    work: Path,
    progress: Callable[[str], None],
    force: float | None = None,
) -> dict[str, object]:
    profile = Path(tempfile.mkdtemp(prefix="lwe-chromium-", dir=work)).resolve()
    try:
        with ProbeServer() as server, Chromium(binary, profile, switches) as browser:
            version = browser.call("Browser.getVersion")
            page = open_window(browser, server.url, *WINDOW_SIZE)
            time.sleep(IDLE_SECONDS)
            device = page.evaluate("window.__device()")
            idle_frames = page.evaluate("window.__probe.frames.slice()")
            width, height = (
                device["window"]["innerWidth"],
                device["window"]["innerHeight"],
            )
            bounds = (60.0, 60.0, width - 60.0, min(height - 60.0, 440.0))
            progress(f"{targets} targets")
            _section(page, TARGET_SECTION)
            pacing = dispatch_plan(page, pointer_plan(SEED, targets, bounds), force)
            _section(page, "idle")
            progress("drag without interception")
            source, sink = _center(page, SOURCE_ID), _center(page, SINK_ID)
            _section(page, "drag-plain")
            plain = dispatch_plan(page, drag_plan(source, sink))
            time.sleep(0.3)
            _section(page, "drag-intercepted")
            progress("drag with interception")
            intercepted = _intercepted_drag(page, drag_plan(source, sink))
            time.sleep(0.3)
            _section(page, "typing")
            _type(page)
            _section(page, "idle")
            record: dict[str, Any] = page.evaluate("window.__probe")
            (profile.parent / f"{profile.name}.record.json").write_text(
                json.dumps(record)
            )
            return {
                "browser": version,
                "switches": list(switches),
                "force": force,
                "device": device,
                "idle": idle_frame_signals(idle_frames),
                "pacing": pacing,
                "pointer": pointer_signals(record),
                "mouse": mouse_signals(record),
                "drag": {
                    "plain": {**drag_signals(record, "drag-plain"), "pacing": plain},
                    "intercepted": {
                        **drag_signals(record, "drag-intercepted"),
                        "pacing": intercepted,
                    },
                },
                "keys": {
                    "events": len(record["keys"]),
                    "trusted": sum(row[4] for row in record["keys"]),
                    "fractional_stamps": sum(
                        1 for row in record["keys"] if row[1] != int(row[1])
                    ),
                },
            }
    finally:
        shutil.rmtree(profile, ignore_errors=True)


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="python -m benchmark.chromium.fidelity")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--targets", type=int, default=60)
    parser.add_argument(
        "--variant",
        action="append",
        nargs=2,
        metavar=("NAME", "SWITCHES"),
        required=True,
    )
    parser.add_argument("--force", type=float)
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    refuse_trackable_output(arguments.out)
    arguments.work.mkdir(parents=True, exist_ok=True)

    def progress(message: str) -> None:
        print(f"fidelity: {message}", file=sys.stderr, flush=True)

    report: dict[str, object] = {
        "measured_at": datetime.now(UTC).isoformat(timespec="seconds"),
        "load_average_1m_at_start": round(os.getloadavg()[0], 2),
        "variants": {},
    }
    variants: dict[str, object] = {}
    for name, switches in arguments.variant:
        progress(name)
        variants[name] = probe_variant(
            arguments.binary.resolve(),
            shlex.split(switches),
            arguments.targets,
            arguments.work.resolve(),
            progress,
            arguments.force,
        )
    report["variants"] = variants
    report["load_average_1m_at_end"] = round(os.getloadavg()[0], 2)
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
