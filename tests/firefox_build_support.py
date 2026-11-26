from __future__ import annotations

import functools
import importlib.util
import json
import os
import plistlib
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import zipfile
from collections import defaultdict
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Any, Self

from benchmark.engine.report_paths import TIMING_KEYS
from betake.firefox_driver import DRIVER_PREFS, GPU_PROCESS_PREF
from betake.firefox_identity import DISPLAY_EARLY_FRAMES, EARLY_FRAMES_GATE

REPOSITORY = Path(__file__).resolve().parent.parent
ENGINE_DIR = REPOSITORY / "engine" / "firefox"
PROBE_DIR = Path(__file__).resolve().parent / "firefox_probe"
FIXTURE_DIR = Path(__file__).resolve().parent / "firefox_fixtures"
PROBE_ID = "firefox-probe@betake.invalid"
PATCHED_APP_ENV = "BETAKE_FIREFOX_PATCHED_APP"
MOZILLA_APP_ENV = "BETAKE_FIREFOX_MOZILLA_APP"
LAUNCH_TIMEOUT_SECONDS = 90.0
LOG_TAIL_CHARS = 4000
STOP_TIMEOUT_SECONDS = 15.0
DRIVER_GPU_PROCESS: Mapping[str, object] = {
    GPU_PROCESS_PREF: DRIVER_PREFS[GPU_PROCESS_PREF]
}
IOREG = "/usr/sbin/ioreg"
DISPLAY_COPROCESSORS_COMMAND = (
    IOREG,
    "-a",
    "-r",
    "-c",
    "AppleDCPExpert",
    "-d",
    "1",
)
HID_SYSTEM_COMMAND = (IOREG, "-a", "-r", "-c", "IOHIDSystem", "-d", "1")
NANOSECONDS_PER_SECOND = 1_000_000_000
DISPLAY_COPROCESSOR_OFF = 0

LOOPBACK_ONLY_PREFS: dict[str, object] = {
    "network.proxy.type": 1,
    "network.proxy.http": "127.0.0.1",
    "network.proxy.http_port": 9,
    "network.proxy.ssl": "127.0.0.1",
    "network.proxy.ssl_port": 9,
    "network.proxy.socks": "127.0.0.1",
    "network.proxy.socks_port": 9,
    "network.proxy.no_proxies_on": "",
    "network.proxy.allow_hijacking_localhost": False,
    "network.proxy.failover_direct": False,
    "network.trr.mode": 5,
    "network.captive-portal-service.enabled": False,
    "network.connectivity-service.enabled": False,
    "network.dns.disablePrefetch": True,
    "network.prefetch-next": False,
    "browser.safebrowsing.malware.enabled": False,
    "browser.safebrowsing.phishing.enabled": False,
    "browser.safebrowsing.downloads.enabled": False,
    "services.settings.server": "http://127.0.0.1:9/",
    "extensions.update.enabled": False,
    "extensions.getAddons.cache.enabled": False,
    "app.update.disabledForTesting": True,
    "app.normandy.enabled": False,
    "datareporting.policy.dataSubmissionEnabled": False,
    "datareporting.healthreport.uploadEnabled": False,
    "datareporting.usage.uploadEnabled": False,
    "telemetry.fog.test.localhost_port": -1,
    "toolkit.telemetry.enabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "dom.push.connection.enabled": False,
    "media.gmp-manager.url": "http://127.0.0.1:9/",
    "media.gmp-manager.updateEnabled": False,
    "extensions.systemAddon.update.enabled": False,
    "media.navigator.streams.fake": True,
    "geo.provider.network.url": "",
    "browser.region.network.url": "",
}

QUIET_STARTUP_PREFS: dict[str, object] = {
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "startup.homepage_welcome_url": "",
    "browser.aboutwelcome.enabled": False,
    "browser.startup.page": 0,
    "browser.newtabpage.enabled": False,
    "browser.sessionstore.resume_from_crash": False,
    "browser.tabs.warnOnClose": False,
    "toolkit.startup.max_resumed_crashes": -1,
    "termsofuse.acceptedVersion": 4,
}

PROBE_PREFS: dict[str, object] = {
    "xpinstall.signatures.required": False,
    "extensions.experiments.enabled": True,
    "extensions.autoDisableScopes": 0,
    "extensions.enabledScopes": 15,
}


def load_patchset() -> ModuleType:
    spec = importlib.util.spec_from_file_location(
        "betake_engine_patchset", ENGINE_DIR / "patchset.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def app_from_environment(name: str) -> Path | None:
    value = os.environ.get(name)
    return Path(value) if value else None


def displays_asleep(ioreg_plist: bytes) -> bool:
    if not ioreg_plist.strip():
        return False
    coprocessors = plistlib.loads(ioreg_plist)
    states = [coprocessor.get("DCPPowerState") for coprocessor in coprocessors]
    return bool(states) and all(state == DISPLAY_COPROCESSOR_OFF for state in states)


def read_displays_asleep() -> bool:
    completed = subprocess.run(
        DISPLAY_COPROCESSORS_COMMAND, capture_output=True, check=False
    )
    return completed.returncode == 0 and displays_asleep(completed.stdout)


def input_idle_seconds(ioreg_plist: bytes) -> float | None:
    if not ioreg_plist.strip():
        return None
    idle = [
        system["HIDIdleTime"]
        for system in plistlib.loads(ioreg_plist)
        if isinstance(system.get("HIDIdleTime"), int)
    ]
    return min(idle) / NANOSECONDS_PER_SECOND if idle else None


def read_input_idle_seconds() -> float | None:
    completed = subprocess.run(HID_SYSTEM_COMMAND, capture_output=True, check=False)
    if completed.returncode != 0:
        return None
    return input_idle_seconds(completed.stdout)


class FixtureServer:
    def __init__(self) -> None:
        self.reports: dict[str, list[Any]] = defaultdict(list)
        self.requests: list[tuple[str, dict[str, str]]] = []
        self.condition = threading.Condition()
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    def wait_for(self, name: str, timeout: float) -> Any:
        deadline = time.monotonic() + timeout
        with self.condition:
            while not self.reports[name]:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError(f"no {name} report within {timeout:.0f} s")
                self.condition.wait(remaining)
            return self.reports[name][0]

    def latest(self, name: str) -> Any:
        with self.condition:
            return self.reports[name][0] if self.reports[name] else None

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                path = self.path.split("?", 1)[0]
                with server.condition:
                    server.requests.append((self.path, dict(self.headers.items())))
                if path.startswith("/await/"):
                    value = server.latest(path.removeprefix("/await/"))
                    if value is None:
                        self._send(204, b"", "text/plain")
                    else:
                        self._send(200, json.dumps(value).encode(), "application/json")
                    return
                fixture = FIXTURE_DIR / path.lstrip("/")
                if path.endswith(".html") and fixture.is_file():
                    self._send(200, fixture.read_bytes(), "text/html; charset=utf-8")
                    return
                self._send(404, b"not found", "text/plain")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length") or 0)
                body = self.rfile.read(length)
                path = self.path.split("?", 1)[0]
                if path.startswith("/report/"):
                    with server.condition:
                        server.reports[path.removeprefix("/report/")].append(
                            json.loads(body or b"null")
                        )
                        server.condition.notify_all()
                self._send(204, b"", "text/plain")

        return Handler


def pref_line(name: str, value: object) -> str:
    return f"user_pref({json.dumps(name)}, {json.dumps(value)});"


def write_probe_xpi(destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(PROBE_DIR.rglob("*")):
            if path.is_file():
                archive.write(path, path.relative_to(PROBE_DIR).as_posix())


def launch_environment(scratch: Path, variables: Mapping[str, str]) -> dict[str, str]:
    home = scratch / "home"
    temporary = scratch / "tmp"
    home.mkdir()
    temporary.mkdir()
    environment = {
        key: value for key, value in os.environ.items() if not key.startswith("MOZ_")
    }
    environment.update(
        {
            "HOME": str(home),
            "CFFIXED_USER_HOME": str(home),
            "TMPDIR": str(temporary),
            "MOZ_CRASHREPORTER_DISABLE": "1",
            "MOZ_DISABLE_SAFE_MODE_KEY": "1",
        }
    )
    environment.update(variables)
    return environment


def process_group_members(group: int) -> list[int]:
    listed = subprocess.run(
        ["pgrep", "-g", str(group)],
        capture_output=True,
        text=True,
        check=False,
    )
    return [int(pid) for pid in listed.stdout.split()]


def stop_process_group(process: subprocess.Popen[bytes]) -> None:
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except (ProcessLookupError, PermissionError):
        pass
    try:
        process.wait(timeout=STOP_TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=STOP_TIMEOUT_SECONDS)
    deadline = time.monotonic() + STOP_TIMEOUT_SECONDS
    while members := process_group_members(process.pid):
        if time.monotonic() > deadline:
            raise AssertionError(f"browser processes {members} outlived their launch")
        for pid in members:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        time.sleep(0.2)


@dataclass(frozen=True)
class BrowserRun:
    reports: dict[str, Any]
    origin: str
    log_text: str = field(repr=False)
    ready_seconds: float = 0.0
    observed: object = None


@dataclass(frozen=True)
class RunningBrowser:
    app: Path
    process: subprocess.Popen[bytes]
    profile: Path
    server: FixtureServer


def launch_prefs(
    base_url: str,
    url: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool,
    probe: Mapping[str, object],
    overrides: Mapping[str, object | None],
) -> dict[str, object]:
    prefs: dict[str, object] = {
        **LOOPBACK_ONLY_PREFS,
        **QUIET_STARTUP_PREFS,
        "termsofuse.acceptedDate": str(int(time.time() * 1000)),
    }
    if steps is not None:
        prefs.update(PROBE_PREFS)
        prefs["betake.probe.config"] = json.dumps(
            {
                **probe,
                "server": base_url,
                "url": url,
                "steps": list(steps),
                "capture": capture,
            }
        )
    for name, value in overrides.items():
        if value is None:
            prefs.pop(name, None)
        else:
            prefs[name] = value
    return prefs


def run_browser(
    app: Path,
    *,
    variables: Mapping[str, str],
    page: str,
    wait_for: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool = False,
    prefs: Mapping[str, object | None] | None = None,
    probe: Mapping[str, object] | None = None,
    profile: Path | None = None,
    during: Callable[[RunningBrowser], object] | None = None,
) -> BrowserRun:
    scratch = Path(tempfile.mkdtemp(prefix="betake-firefox-"))
    try:
        return _run_browser(
            scratch,
            app,
            variables,
            page,
            wait_for,
            steps,
            capture,
            prefs or {},
            probe or {},
            profile,
            during,
        )
    finally:
        subprocess.run(["/bin/chmod", "-RN", str(scratch)], check=False)
        shutil.rmtree(scratch)


def _run_browser(
    scratch: Path,
    app: Path,
    variables: Mapping[str, str],
    page: str,
    wait_for: str,
    steps: Sequence[Mapping[str, object]] | None,
    capture: bool,
    overrides: Mapping[str, object | None],
    probe: Mapping[str, object],
    kept_profile: Path | None,
    during: Callable[[RunningBrowser], object] | None,
) -> BrowserRun:
    with FixtureServer() as server:
        profile = kept_profile or scratch / "profile"
        profile.mkdir(exist_ok=True)
        url = f"{server.base_url}/{page}"
        prefs = launch_prefs(server.base_url, url, steps, capture, probe, overrides)
        arguments = [
            str(app / "Contents" / "MacOS" / "firefox"),
            "-headless",
            "-no-remote",
            "-profile",
            str(profile),
        ]
        if steps is None:
            arguments.append(url)
        else:
            write_probe_xpi(profile / "extensions" / f"{PROBE_ID}.xpi")
        (profile / "user.js").write_text(
            "\n".join(pref_line(name, value) for name, value in prefs.items()) + "\n"
        )
        log_path = scratch / "browser.log"
        observed: object = None
        with log_path.open("wb") as log:
            started = time.monotonic()
            process = subprocess.Popen(
                arguments,
                env=launch_environment(scratch, variables),
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            try:
                server.wait_for(wait_for, LAUNCH_TIMEOUT_SECONDS)
                ready_seconds = time.monotonic() - started
                if during is not None:
                    observed = during(RunningBrowser(app, process, profile, server))
            except TimeoutError as timeout:
                with server.condition:
                    received = sorted(n for n, v in server.reports.items() if v)
                log_tail = log_path.read_text(errors="replace")[-LOG_TAIL_CHARS:]
                raise TimeoutError(
                    f"{timeout}; received {received}; exit {process.poll()};"
                    f" log tail:\n{log_tail}"
                ) from timeout
            finally:
                stop_process_group(process)
        with server.condition:
            reports = {
                name: values[0] for name, values in server.reports.items() if values
            }
        return BrowserRun(
            reports,
            server.base_url,
            log_path.read_text(errors="replace"),
            ready_seconds,
            observed,
        )


def segments_from_dragstart(
    log: Sequence[Mapping[str, Any]],
) -> list[list[Mapping[str, Any]]]:
    segments: list[list[Mapping[str, Any]]] = []
    for entry in log:
        if entry["type"] == "dragstart":
            segments.append([])
        if segments:
            segments[-1].append(entry)
    return segments


def held_button_problems(report: Mapping[str, Any]) -> list[str]:
    log = report["page"]["log"]
    downs = [e for e in log if e["type"] == "pointerdown"]
    if not downs:
        return ["no pointerdown reached the page"]
    problems: list[str] = []
    down = downs[0]
    if down["buttons"] != 1 or down["pressure"] != 0.5:
        problems.append(
            f"pointerdown reported buttons {down['buttons']} pressure {down['pressure']}"
        )
    start = log.index(down)
    end = next(
        (i for i in range(start, len(log)) if log[i]["type"] == "pointerup"), len(log)
    )
    held = [e for e in log[start:end] if e["type"] == "pointermove"]
    if not held:
        problems.append("no pointermove while held")
    wrong = [e for e in held if e["buttons"] != 1 or e["pressure"] != 0.5]
    if wrong:
        problems.append(
            f"{len(wrong)} of {len(held)} held moves reported buttons"
            f" {wrong[0]['buttons']} pressure {wrong[0]['pressure']}"
        )
    return problems


def colour_problems(report: Mapping[str, Any]) -> list[str]:
    display = report["page"]["display"]
    problems: list[str] = []
    if display["colorDepth"] != 30:
        problems.append(f"screen.colorDepth is {display['colorDepth']}")
    if display["videoDynamicRangeHigh"] is not True:
        problems.append("(video-dynamic-range: high) does not match")
    if display["dynamicRangeHigh"] is not False:
        problems.append("(dynamic-range: high) matches, which no Firefox build reports")
    return problems


def drag_problems(report: Mapping[str, Any]) -> list[str]:
    segments = segments_from_dragstart(report["page"]["log"])
    if len(segments) != 2:
        return [f"expected 2 drags, saw {len(segments)} dragstart"]
    problems: list[str] = []
    accepted, refused = segments
    drops = [e for e in accepted if e["type"] == "drop" and e["target"] == "accept"]
    if not drops or drops[0].get("data") != "payload":
        problems.append("the accepting target got no drop with the payload")
    accepted_end = next((e for e in accepted if e["type"] == "dragend"), None)
    if accepted_end is None or accepted_end.get("dropEffect") != "move":
        problems.append(
            "the accepted drag ended with dropEffect"
            f" {accepted_end and accepted_end.get('dropEffect')}"
        )
    target_events = [
        e["type"]
        for e in refused
        if e["target"] == "refuse"
        and e["type"] in {"dragenter", "dragover", "dragleave", "drop"}
    ]
    if not target_events or target_events[-1] != "dragleave":
        problems.append(
            f"the refusing target saw {target_events[-3:] or 'no drag events'}"
        )
    return problems


def click_count_problems(report: Mapping[str, Any]) -> list[str]:
    log = report["page"]["log"]
    problems: list[str] = []
    for kind in ("mousedown", "click"):
        details = [e["detail"] for e in log if e["type"] == kind]
        if details != CLICK_COUNT_DETAILS:
            problems.append(f"{kind} details {details}")
    double = [e for e in log if e["type"] == "dblclick"]
    if [(e["trusted"], e["detail"]) for e in double] != [(True, 2)]:
        problems.append(
            f"dblclick events {[(e['trusted'], e['detail']) for e in double]}"
        )
    return problems


def double_clicks(report: Mapping[str, Any]) -> list[Mapping[str, Any]]:
    return [e for e in report["page"]["log"] if e["type"] == "dblclick"]


def frame_capture_problems(
    report: Mapping[str, Any], *, gpu_process: bool = False
) -> list[str]:
    capture = report.get("capture")
    if capture is None:
        return ["no capture report"]
    if "error" in capture:
        return [f"capture failed: {capture['error']}"]
    problems: list[str] = []
    if capture["gpuProcess"] != gpu_process:
        problems.append(f"GPU process running: {capture['gpuProcess']}")
    if capture["frame"] != capture["box"]:
        problems.append(f"frame {capture['frame']} for a {capture['box']} box")
    for name, expected in CAPTURE_COLOURS.items():
        pixel = capture["pixels"][name]
        if max(abs(a - b) for a, b in zip(pixel, expected, strict=True)) > (
            CAPTURE_COLOUR_TOLERANCE
        ):
            problems.append(f"{name} pixel {pixel}, expected {list(expected)}")
    return problems


def still_problems(encode: Mapping[str, Any]) -> list[str]:
    still = encode.get("still")
    if still is None:
        return ["no still after the page settled"]
    problems: list[str] = []
    if still["reference"]["differing"]:
        problems.append(
            f"still differs from drawSnapshot in {still['reference']['differing']}"
            f" pixels, by up to {still['reference']['largest']}"
        )
    if still["pattern"] != {"checked": ENCODED_PATTERN_PIXELS, "differing": 0}:
        problems.append(f"still pattern {still['pattern']}")
    if still["bitmap"] != still["rect"][2:]:
        problems.append(f"still PNG {still['bitmap']} for a {still['rect']} rect")
    for name, colour in still["flat"].items():
        if colour["pixel"] != colour["expected"]:
            problems.append(f"still {name} {colour['pixel']}, not {colour['expected']}")
    return problems


def encoded_problems(
    report: Mapping[str, Any], *, gpu_process: bool = False
) -> list[str]:
    encode = report.get("encode")
    if encode is None:
        return ["no encode report"]
    if "error" in encode:
        return [f"encoding failed: {encode['error']}"]
    problems = still_problems(encode)
    if encode["gpuProcess"] != gpu_process:
        problems.append(f"GPU process running: {encode['gpuProcess']}")
    interval_ms = 1000 / ENCODED_REFRESH_RATE + ENCODED_TIMING_SLACK_MS
    units = encode["units"]
    if not encode["firstKey"] or not encode["parameterSets"]:
        problems.append("a key unit lacks its leading SPS and PPS, or comes late")
    if not encode["timestampsIncrease"]:
        problems.append("unit timestamps do not increase")
    if encode["sizes"] != [f"{encode['frame'][0] & ~1}x{encode['frame'][1] & ~1}"]:
        problems.append(f"unit sizes {encode['sizes']} for frame {encode['frame']}")
    if any(not constrained_baseline(profile) for profile in encode["profiles"]):
        problems.append(f"profiles {encode['profiles']} are not Constrained Baseline")
    still = encode.get("still")
    if still is not None and units and still["composite"] != units[-1]["composite"]:
        problems.append(
            f"still composite {still['composite']}, last unit {units[-1]['composite']}"
        )
    decode = encode["decode"]
    if "error" in decode or decode["failure"] or decode["output"] != decode["fed"]:
        problems.append(f"decoding {decode}")
    else:
        if decode["againstStill"]["psnr"] is not None and (
            decode["againstStill"]["psnr"] < ENCODED_MINIMUM_PSNR
        ):
            problems.append(
                f"decoded frame against the still: {decode['againstStill']}"
            )
        for name, colour in decode["flat"].items():
            if max(
                abs(a - b)
                for a, b in zip(colour["pixel"], colour["expected"], strict=True)
            ) > (CAPTURE_COLOUR_TOLERANCE):
                problems.append(
                    f"decoded {name} {colour['pixel']}, not {colour['expected']}"
                )
    key = encode["keyRequest"]
    if key["key"] is None or key["capturedAfterMs"] > interval_ms:
        problems.append(
            f"keyframe request took effect after {key['capturedAfterMs']} ms"
        )
    rate = encode["rateChange"]
    if rate["after"] is None or rate["capturedAfterMs"] > interval_ms:
        problems.append(
            f"bitrate change took effect after {rate['capturedAfterMs']} ms"
        )
    elif rate["after"]["size"] > ENCODED_NEXT_UNIT_DROP * min(rate["before"]) or (
        rate["following"][-1] > ENCODED_SETTLED_DROP * statistics.median(rate["before"])
    ):
        problems.append(
            f"units after the bitrate drop are {rate['following']} bytes,"
            f" before {rate['before']}"
        )
    if still is not None and not any(
        unit["key"] and unit["composite"] == still["composite"]
        for unit in encode["reencoded"]
    ):
        problems.append(f"no key re-encode of composite {still['composite']}")
    return problems


def lossless_problems(report: Mapping[str, Any]) -> list[str]:
    encode = report.get("encode")
    if encode is None:
        return ["no encode report"]
    if "error" in encode:
        return [f"encoding failed: {encode['error']}"]
    problems = still_problems(encode)
    if "units" in encode:
        problems.append("the lossless preset sent video units")
    if not any(still["at"] < encode["settledAt"] for still in encode["stills"]):
        problems.append("no still while the page kept changing")
    if encode["late"]:
        problems.append(f"{encode['late']} messages after the page settled")
    return problems


def constrained_baseline(profile: str) -> bool:
    return profile[:2] == "42" and bool(int(profile[2:4], 16) & 0x40)


def cadence_problems(report: Mapping[str, Any]) -> list[str]:
    idle = report["page"]["idleFrames"]
    moves = sum(
        entry["coalesced"]
        for entry in report["page"]["log"]
        if entry["type"] == "pointermove"
    )
    problems: list[str] = []
    if not idle:
        problems.append("no idle rAF interval")
    else:
        median = statistics.median(idle)
        share = sum(
            abs(interval - CADENCE_INTERVAL_MS) <= CADENCE_INTERVAL_TOLERANCE_MS
            for interval in idle
        ) / len(idle)
        if abs(median - CADENCE_INTERVAL_MS) > CADENCE_MEDIAN_TOLERANCE_MS:
            problems.append(f"idle rAF median {median:.2f} ms")
        if share < CADENCE_MINIMUM_SHARE:
            problems.append(
                f"{share:.0%} of {len(idle)} idle rAF intervals within"
                f" {CADENCE_INTERVAL_TOLERANCE_MS} ms of {CADENCE_INTERVAL_MS:.2f} ms"
            )
        short = sum(
            interval < CADENCE_INTERVAL_MS - CADENCE_EARLY_MS for interval in idle
        )
        if short < CADENCE_MINIMUM_SHORT:
            problems.append(
                f"{short} idle rAF intervals over {CADENCE_EARLY_MS} ms short"
            )
    if moves != CADENCE_MOVES:
        problems.append(f"{moves} coalesced pointer moves for {CADENCE_MOVES} moves")
    return problems


CLICK_COUNT_INTERVAL_MS = 500
DEVICE_PIXELS_PREF = "layout.css.devPixelsPerPx"
ENCODED_PAGE = "encoded.html"
ENCODED_RATIO = 2
ENCODED_REFRESH_RATE = 60
ENCODED_PATTERN_PIXELS = 256 * 128
ENCODED_MINIMUM_PSNR = 30.0
ENCODED_NEXT_UNIT_DROP = 0.9
ENCODED_TIMING_SLACK_MS = 2.0
ENCODED_SETTLED_DROP = 0.5
ENCODED_PLAN: Mapping[str, object] = {
    "codec": "h264",
    "stills": True,
    "profile": "constrained-baseline",
    "bitrate": 20_000_000,
    "lowBitrate": 300_000,
    "warmupMs": 300,
    "keyAtMs": 800,
    "rateAtMs": 1300,
    "durationMs": 1500,
}
LOSSLESS_PLAN: Mapping[str, object] = {
    "codec": "png",
    "stills": True,
    "warmupMs": 0,
    "durationMs": 1500,
}
CLICK_COUNT_DETAILS = [1, 2, 1, 1, 1, 1]
CAPTURE_COLOURS: dict[str, tuple[int, int, int]] = {
    "source": (0x99, 0xCC, 0xFF),
    "accept": (0x99, 0xFF, 0x99),
    "page": (0xFF, 0xFF, 0xFF),
}
CAPTURE_COLOUR_TOLERANCE = 16
CADENCE_MOVES = 71
CADENCE_INTERVAL_MS = 1000 / 120
CADENCE_MEDIAN_TOLERANCE_MS = 0.2
CADENCE_INTERVAL_TOLERANCE_MS = 1.0
CADENCE_MINIMUM_SHARE = 0.9
CADENCE_EARLY_MS = 0.4
CADENCE_MINIMUM_SHORT = 3
CADENCE_RATE_VARIABLES = {"MOZ_HEADLESS_REFRESH_RATE": "120"}
STOCK_CADENCE_FOLLOWS_THE_DISPLAY = (
    "a display is awake or its state is unknown, and stock headless Firefox"
    " then takes vsync from it, so it may reach the patched cadence"
)


def held_button_steps() -> list[dict[str, object]]:
    steps: list[dict[str, object]] = [
        {"type": "move", "x": 100, "y": 450, "delayMs": 30},
        {"type": "down", "x": 100, "y": 450, "delayMs": 30},
    ]
    steps += [
        {"type": "move", "x": 100 + 8 * i, "y": 450 + 2 * i, "delayMs": 16}
        for i in range(1, 11)
    ]
    steps.append({"type": "up", "x": 180, "y": 470, "delayMs": 16})
    return steps


def drag_to(x: int, y: int, pause_ms: int) -> list[dict[str, object]]:
    start_x, start_y = 100, 70
    steps: list[dict[str, object]] = [
        {"type": "move", "x": start_x, "y": start_y, "delayMs": pause_ms},
        {"type": "down", "x": start_x, "y": start_y, "delayMs": 30},
    ]
    count = 20
    steps += [
        {
            "type": "move",
            "x": start_x + (x - start_x) * i // count,
            "y": start_y + (y - start_y) * i // count,
            "delayMs": 16,
        }
        for i in range(1, count + 1)
    ]
    steps.append({"type": "up", "x": x, "y": y, "delayMs": 30})
    return steps


def drag_steps() -> list[dict[str, object]]:
    return drag_to(400, 100, 30) + drag_to(400, 300, 800)


def press_at(x: int, y: int, pause_ms: int) -> list[dict[str, object]]:
    return [
        {"type": "down", "x": x, "y": y, "delayMs": pause_ms},
        {"type": "up", "x": x, "y": y, "delayMs": 30},
    ]


def click_count_steps() -> list[dict[str, object]]:
    settle = CLICK_COUNT_INTERVAL_MS + 300
    return [
        {"type": "move", "x": 100, "y": 450, "delayMs": 30},
        *press_at(100, 450, 30),
        *press_at(100, 450, 120),
        {"type": "move", "x": 300, "y": 450, "delayMs": settle},
        *press_at(300, 450, 30),
        *press_at(300, 450, 670),
        {"type": "move", "x": 500, "y": 450, "delayMs": settle},
        *press_at(500, 450, 30),
        {"type": "move", "x": 510, "y": 450, "delayMs": 60},
        *press_at(510, 450, 60),
    ]


def cadence_steps() -> list[dict[str, object]]:
    return [
        {"type": "move", "x": 60 + 8 * i, "y": 420 + (i % 20) * 4, "delayMs": 8}
        for i in range(CADENCE_MOVES)
    ]


@dataclass(frozen=True)
class Behaviour:
    patch_number: str
    variables: Mapping[str, str]
    steps: Callable[[], list[dict[str, object]]]
    problems: Callable[[Mapping[str, Any]], list[str]]
    stock_follows_the_display: bool = False
    capture: bool = False
    prefs: Mapping[str, object] = field(default_factory=dict)
    page: str = "input.html"
    wait_for: str = "page"
    probe: Mapping[str, object] = field(default_factory=dict)

    def report(self, app: Path, *, enabled: bool) -> dict[str, Any]:
        result = run_browser(
            app,
            variables=self.variables if enabled else {},
            page=self.page,
            wait_for=self.wait_for,
            steps=self.steps(),
            capture=self.capture,
            prefs=self.prefs,
            probe=self.probe,
        )
        if "error" in result.reports.get("driver", {}):
            raise AssertionError(f"probe failed: {result.reports['driver']['error']}")
        return result.reports

    def run(self, app: Path, *, enabled: bool) -> list[str]:
        return self.problems(self.report(app, enabled=enabled))


CADENCE_BEHAVIOUR = Behaviour(
    "0004",
    {**CADENCE_RATE_VARIABLES, EARLY_FRAMES_GATE: DISPLAY_EARLY_FRAMES.gate},
    cadence_steps,
    cadence_problems,
    stock_follows_the_display=True,
)
CLICK_COUNT_BEHAVIOUR = Behaviour(
    "0005",
    {"MOZ_HEADLESS_CLICK_COUNT": str(CLICK_COUNT_INTERVAL_MS)},
    click_count_steps,
    click_count_problems,
)
FRAME_CAPTURE_BEHAVIOUR = Behaviour(
    "0006",
    {"MOZ_HEADLESS_FRAME_CAPTURE": "1"},
    list,
    frame_capture_problems,
    capture=True,
)
GPU_PROCESS_FRAME_CAPTURE_BEHAVIOUR = replace(
    FRAME_CAPTURE_BEHAVIOUR,
    problems=functools.partial(frame_capture_problems, gpu_process=True),
    prefs=DRIVER_GPU_PROCESS,
)
ENCODED_BEHAVIOUR = Behaviour(
    "0006",
    {
        "MOZ_HEADLESS_FRAME_CAPTURE": "1",
        "MOZ_HEADLESS_REFRESH_RATE": str(ENCODED_REFRESH_RATE),
    },
    list,
    encoded_problems,
    prefs={DEVICE_PIXELS_PREF: str(ENCODED_RATIO)},
    page=ENCODED_PAGE,
    wait_for="driver",
    probe={"encode": ENCODED_PLAN},
)
GPU_PROCESS_ENCODED_BEHAVIOUR = replace(
    ENCODED_BEHAVIOUR,
    problems=functools.partial(encoded_problems, gpu_process=True),
    prefs={**ENCODED_BEHAVIOUR.prefs, **DRIVER_GPU_PROCESS},
)
LOSSLESS_BEHAVIOUR = replace(
    ENCODED_BEHAVIOUR,
    problems=lossless_problems,
    probe={"encode": LOSSLESS_PLAN},
)
BEHAVIOURS: tuple[Behaviour, ...] = (
    Behaviour(
        "0001",
        {"MOZ_HEADLESS_MOUSE_BUTTONS": "1"},
        held_button_steps,
        held_button_problems,
    ),
    Behaviour(
        "0002",
        {"MOZ_HEADLESS_COLOR_DEPTH": "30", "MOZ_HEADLESS_HDR": "1"},
        list,
        colour_problems,
    ),
    Behaviour("0003", {"MOZ_HEADLESS_DRAG": "1"}, drag_steps, drag_problems),
    CADENCE_BEHAVIOUR,
    CLICK_COUNT_BEHAVIOUR,
    FRAME_CAPTURE_BEHAVIOUR,
    GPU_PROCESS_FRAME_CAPTURE_BEHAVIOUR,
    ENCODED_BEHAVIOUR,
    GPU_PROCESS_ENCODED_BEHAVIOUR,
    LOSSLESS_BEHAVIOUR,
)


SERIAL_BLOCKED_PATCH = "0007"
SERIAL_BLOCKED_VARIABLES = {"MOZ_HEADLESS_SERIAL_BLOCKED": "1"}
SERIAL_LOG_VARIABLES = {"MOZ_LOG": "WebSerial:5"}
SERIAL_BLOCKED_MARKER = "blocked by MOZ_HEADLESS_SERIAL_BLOCKED"
SERIAL_HARDWARE_MARKERS = ("InitializeMacOS", "OnDeviceAdded", "EnumeratePorts")
SERIAL_NOT_REQUESTED = "no port was requested"
SERIAL_MARKER_MISSING = "the WebSerial log lacks the block marker"
STOCK_SERIAL_DENIAL_MS = 3000


@dataclass(frozen=True)
class SerialRun:
    present: bool
    request: Mapping[str, Any] | None
    log_text: str = field(repr=False)


def carries_patch(app: Path, number: str) -> bool:
    manifest = load_patchset().manifest_path(app)
    if not manifest.is_file():
        return False
    patches = json.loads(manifest.read_text())["patches"]
    return any(patch["name"].startswith(f"{number}-") for patch in patches)


def serial_run(app: Path, *, gated: bool) -> SerialRun:
    requests = gated and carries_patch(app, SERIAL_BLOCKED_PATCH)
    result = run_browser(
        app,
        variables={
            **SERIAL_LOG_VARIABLES,
            **(SERIAL_BLOCKED_VARIABLES if gated else {}),
        },
        page="serial-blocked.html",
        wait_for="serial" if requests else "ready",
        steps=press_at(140, 90, 100) if requests else None,
    )
    if "error" in result.reports.get("driver", {}):
        raise AssertionError(f"probe failed: {result.reports['driver']['error']}")
    return SerialRun(
        result.reports["ready"]["present"],
        result.reports.get("serial"),
        result.log_text,
    )


def serial_blocked_problems(run: SerialRun) -> list[str]:
    problems: list[str] = []
    if not run.present:
        problems.append("navigator.serial is absent")
    if run.request is None:
        problems.append(SERIAL_NOT_REQUESTED)
    else:
        if not run.request.get("activated"):
            problems.append("the request had no user activation")
        if run.request.get("name") != "NotFoundError":
            problems.append(f"the request settled with {dict(run.request)}")
        if run.request.get("elapsedMs", 0) < STOCK_SERIAL_DENIAL_MS:
            problems.append(
                f"the request settled after {run.request.get('elapsedMs')} ms,"
                f" before the stock {STOCK_SERIAL_DENIAL_MS} ms denial delay"
            )
    if SERIAL_BLOCKED_MARKER not in run.log_text:
        problems.append(SERIAL_MARKER_MISSING)
    problems.extend(
        f"the WebSerial log shows {marker}"
        for marker in SERIAL_HARDWARE_MARKERS
        if marker in run.log_text
    )
    return problems


def detection_report(
    app: Path, prefs: Mapping[str, object] | None = None
) -> dict[str, Any]:
    result = run_browser(
        app,
        variables={},
        page="detect.html",
        wait_for="detect",
        steps=None,
        prefs=prefs,
    )
    return json.loads(
        json.dumps(result.reports["detect"]).replace(result.origin, "ORIGIN")
    )


def environment_differences(left: Any, right: Any, prefix: str = "") -> list[str]:
    if isinstance(left, dict) and isinstance(right, dict):
        differences: list[str] = []
        for key in sorted(set(left) | set(right)):
            if not prefix and key in TIMING_KEYS:
                continue
            if key not in left or key not in right:
                differences.append(f"{prefix}{key}: present in one build only")
                continue
            differences.extend(
                environment_differences(left[key], right[key], f"{prefix}{key}.")
            )
        return differences
    if left != right:
        return [
            f"{prefix.rstrip('.')}: {json.dumps(left)[:120]} != {json.dumps(right)[:120]}"
        ]
    return []
