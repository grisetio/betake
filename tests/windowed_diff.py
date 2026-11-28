from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import signal
import stat
import statistics
import subprocess
import sys
import tempfile
import time
import zipfile
from collections import Counter
from collections.abc import Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import asdict, dataclass
from datetime import UTC, datetime
from enum import StrEnum
from fnmatch import fnmatchcase
from pathlib import Path
from types import FrameType
from typing import Any, Final

from benchmark.efficiency.metrics import MIB
from benchmark.efficiency.usage import MacUsageReader
from benchmark.engine.builds import (
    EXECUTABLE_IN_APP,
    RESOURCES_IN_APP,
    BenchmarkError,
    find_app,
)
from tests.firefox_build_support import (
    LOG_TAIL_CHARS,
    LOOPBACK_ONLY_PREFS,
    PROBE_ID,
    PROBE_PREFS,
    FixtureServer,
    cadence_steps,
    held_button_steps,
    pref_line,
    process_group_members,
    read_displays_asleep,
    stop_process_group,
    write_probe_xpi,
)
from tests.live_adapter import adapter_program
from tests.live_engines import app_copy_home_for, release_line
from tests.presented_device import offset_problems, window_problems

type Identity = Mapping[str, Any]

RUN_LIMIT_SECONDS: Final = 90
WATCHDOG_GRACE_SECONDS: Final = 10
SCRATCH_PREFIX: Final = "betake-windowed-"
RUNS_FILE: Final = "runs.jsonl"
SUMMARY_FILE: Final = "summary.json"
SCRATCH_TREE: Final = ".work"
ABSENT: Final = "<absent>"
ORIGIN: Final = "ORIGIN"
FRAME_SHARE: Final = 0.95
REFRESH_TOLERANCE_HZ: Final = 1
POINTER_MOVES: Final = 12
HISTORY_FLOODING_PAGE: Final = "tells.html"
REPOSITORY: Final = Path(__file__).resolve().parent.parent
EXPERIMENT_DIR: Final = REPOSITORY / "src" / "betake" / "firefox_experiment"
EXPERIMENT_SUFFIXES: Final = frozenset({".js", ".json", ".mjs"})
EXPERIMENT_XPI: Final = "driver@betake.invalid.xpi"
PATCHED_ENGINE: Final = "firefox-patched"
CHANNEL_ENV: Final = "BETAKE_FIREFOX_CHANNEL"
WINDOW_ENV: Final = "BETAKE_FIREFOX_WINDOW"
INERT_CHANNEL: Final = "inert-channel"
HEADLESS_ARGUMENT: Final = "-headless"
HDR_QUERY: Final = "(video-dynamic-range: high)"
DISTRIBUTION_IN_APP: Final = RESOURCES_IN_APP / "distribution"
POLICIES_FILE: Final = "policies.json"
APP_COPY: Final = "app"
APP_COPY_SOURCE: Final = "app.source"
CLONE_COMMAND: Final = ("/bin/cp", "-c", "-R")
OWNER_ONLY_DIRECTORY: Final = 0o700
GROUP_OR_OTHER_ACCESS: Final = 0o077
DISPLAYS_COMMAND: Final = ("/usr/sbin/system_profiler", "SPDisplaysDataType", "-json")
LOCAL_TIME: Final = Path("/etc/localtime")
ZONE_MARKER: Final = "zoneinfo/"
MAIN_DISPLAY: Final = "spdisplays_yes"
DISPLAY_SIZE: Final = re.compile(r"(\d+) x (\d+)")
DISPLAY_RATE: Final = re.compile(r"@ ([\d.]+)Hz")
WINDOWED_PREFS: Final[Mapping[str, object]] = {
    "browser.link.open_newwindow": 3,
    "browser.link.open_newwindow.restriction": 0,
}
WATCHDOG: Final = """
parent=$1 group=$2 limit=$3 scratch=$4
end=$(( $(/bin/date +%s) + limit ))
while /bin/kill -0 "$parent" 2>/dev/null \\
    && /usr/bin/pgrep -g "$group" >/dev/null \\
    && [ "$(/bin/date +%s)" -lt "$end" ]; do
  /bin/sleep 0.5
done
/usr/bin/pkill -TERM -g "$group" 2>/dev/null
waited=0
while /usr/bin/pgrep -g "$group" >/dev/null && [ "$waited" -lt 20 ]; do
  /bin/sleep 0.5
  waited=$((waited + 1))
done
/usr/bin/pkill -KILL -g "$group" 2>/dev/null
if ! /bin/kill -0 "$parent" 2>/dev/null; then
  case "$(/usr/bin/basename "$scratch")" in
    betake-windowed-*) /bin/chmod -RN "$scratch" 2>/dev/null; /bin/rm -rf "$scratch" ;;
  esac
fi
"""


class Mode(StrEnum):
    HEADLESS = "headless"
    WINDOWED = "windowed"


class Kind(StrEnum):
    EXPECTED = "expected, because a window exists"
    PREF = "fixable by a pref"
    PATCH = "needs a patch"
    DRIVER = "caused by the driver"
    UNEXPLAINED = "unexplained"


@dataclass(frozen=True)
class Rule:
    patterns: tuple[str, ...]
    kind: Kind
    reason: str


RULES: Final[tuple[Rule, ...]] = (
    Rule(
        ("window.events.*", "input.page.log.*", "input.driver.*"),
        Kind.DRIVER,
        "the plan drives input only when headless, because windowed native"
        " synthesis warps the person's cursor",
    ),
    Rule(
        ("tells.static.historyFlood.*", "tells.static.href"),
        Kind.DRIVER,
        "Firefox counts the plan's own tab loads against its navigation rate"
        " limit (dom.navigation.navigationRateLimit, 200 a tab in 10 s), so the"
        " budget left to the page follows how long the earlier pages took",
    ),
    Rule(
        ("tells.static.webgpu", "tells.static.webgpu.*"),
        Kind.PATCH,
        "headless disables the GPU process, and WebGPU runs nowhere else on"
        " macOS (#388)",
    ),
    Rule(
        (
            "tells.dynamic.events.*",
            "tells.dynamic.activation",
            "tells.dynamic.hovered",
        ),
        Kind.EXPECTED,
        "neither mode sends input to this page, so any event is the person's"
        " own pointer crossing the window",
    ),
    Rule(
        (
            "*.screenX",
            "*.screenY",
            "*.screenLeft",
            "*.screenTop",
            "*.mozInnerScreenX",
            "*.mozInnerScreenY",
            "tells.dynamic.geometry",
        ),
        Kind.EXPECTED,
        "the window manager places a real window, and a headless window sits"
        " at the screen origin",
    ),
    Rule(
        (
            "*.outerWidth",
            "*.outerHeight",
            "*.innerWidth",
            "*.innerHeight",
            "*.visualViewport",
        ),
        Kind.EXPECTED,
        "a person sizes a real window freely; the consistency checks test that"
        " it fits the available screen",
    ),
    Rule(
        (
            "*.hasFocus",
            "*.visibilityState",
            "*.hidden",
            "window.focus.*",
            "tells.dynamic.activeElement",
        ),
        Kind.EXPECTED,
        "focus and visibility follow which window the person is using",
    ),
    Rule(
        ("harness.*",),
        Kind.EXPECTED,
        "not visible to pages; recorded for the engine score (#305)",
    ),
    Rule(
        (
            "*.devicePixelRatio",
            "*.dpr",
            "*(resolution: *",
            "*(min-resolution: 2dppx)",
        ),
        Kind.PREF,
        "layout.css.devPixelsPerPx, set from the identity",
    ),
    Rule(
        ("*.screen.width", "*.screen.height"),
        Kind.PREF,
        "MOZ_HEADLESS_WIDTH and MOZ_HEADLESS_HEIGHT, set from the identity",
    ),
    Rule(
        ("*.availWidth", "*.availHeight", "*.availLeft", "*.availTop"),
        Kind.PREF,
        "stock baseline protection (ScreenAvailToResolution) derives it from"
        " the screen size, which MOZ_HEADLESS_WIDTH and MOZ_HEADLESS_HEIGHT set",
    ),
    Rule(
        (
            "*.colorDepth",
            "*.pixelDepth",
            "*(color: *",
            "*(dynamic-range: high)",
            "*(video-dynamic-range: high)",
            "input.page.display.*",
        ),
        Kind.PREF,
        "MOZ_HEADLESS_COLOR_DEPTH and MOZ_HEADLESS_HDR (patch 0002), set from"
        " the identity",
    ),
    Rule(
        (
            "window.frames.*",
            "detect.rafMedianMs",
            "tells.dynamic.rafQuartiles",
            "input.page.idleFrames.*",
        ),
        Kind.PREF,
        "MOZ_HEADLESS_REFRESH_RATE, set from the identity, and"
        " MOZ_HEADLESS_VSYNC_EARLY (patch 0004)",
    ),
    Rule(
        ("*.timeZone", "detect.timezoneOffset"),
        Kind.PREF,
        "TZ, set from the identity",
    ),
    Rule(
        ("*.languages", "*.language"),
        Kind.PREF,
        "intl.accept_languages, set from the identity",
    ),
    Rule(
        ("*(prefers-color-scheme: dark)",),
        Kind.PREF,
        "the system appearance; ui.systemUsesDarkTheme sets it",
    ),
    Rule(
        (
            "*(prefers-reduced-motion: reduce)",
            "*(prefers-reduced-transparency: reduce)",
            "*(inverted-colors: inverted)",
            "*(forced-colors: active)",
        ),
        Kind.PREF,
        "a system accessibility setting; ui.prefersReducedMotion,"
        " ui.prefersReducedTransparency, ui.invertedColors or"
        " ui.useAccessibilityTheme sets it",
    ),
)


@dataclass(frozen=True)
class PlannedPage:
    page: str
    reports: tuple[str, ...]
    ready: str | None = None
    driver: str | None = None
    steps: tuple[Mapping[str, object], ...] = ()


@dataclass(frozen=True)
class Difference:
    path: str
    kind: Kind
    reason: str
    windowed: object
    headless: tuple[object, ...]


@dataclass(frozen=True)
class IdentityCheck:
    value: str
    identity: object
    machine: object
    agrees: bool | None


class Interrupted(Exception):
    pass


class PlanError(RuntimeError):
    pass


def pointer_steps() -> list[dict[str, object]]:
    return [
        {"type": "move", "x": 100 + 20 * index, "y": 300, "delayMs": 16}
        for index in range(POINTER_MOVES)
    ]


def page_plan(mode: Mode) -> tuple[PlannedPage, ...]:
    driven = mode is Mode.HEADLESS
    return (
        PlannedPage(
            "window.html",
            ("window",),
            ready="window-ready",
            driver="driver-window",
            steps=tuple(pointer_steps()) if driven else (),
        ),
        PlannedPage("detect.html", ("detect",)),
        PlannedPage(
            "input.html",
            ("page",),
            ready="ready",
            driver="driver",
            steps=tuple(held_button_steps() + cadence_steps()) if driven else (),
        ),
        PlannedPage(HISTORY_FLOODING_PAGE, ("default-static", "default-dynamic")),
    )


def probe_config(base_url: str, mode: Mode, identity: Identity) -> dict[str, Any]:
    return {
        "server": base_url,
        "identityFonts": list(identity["fonts"]),
        "pages": [
            {
                "url": f"{base_url}/{page.page}",
                "reports": list(page.reports),
                "ready": page.ready,
                "driver": page.driver,
                "steps": list(page.steps),
            }
            for page in page_plan(mode)
        ],
    }


def adapter_config(
    app: Path,
    scratch: Path,
    identity: Identity,
    probe: Mapping[str, object],
) -> dict[str, object]:
    return {
        "data_dir": str(scratch / "data"),
        "runtime_dir": str(scratch / "runtime"),
        "browser_dir": str(app),
        "addon_paths": [],
        "disable_addons": True,
        "phishing_list": None,
        "engine": PATCHED_ENGINE,
        "release_line": release_line(),
        "firefox_prefs": {
            **LOOPBACK_ONLY_PREFS,
            **PROBE_PREFS,
            **WINDOWED_PREFS,
            "betake.probe.config": json.dumps(probe),
        },
        "refuse_nonlocal_connections": True,
        "machine_identity": dict(identity),
        "profile_dir": str(scratch / "profile"),
        "profile_authority_path": str(scratch / "profile-authority.json"),
    }


ZONEINFO: Final = (
    Path(__file__).resolve().parent.parent / "fixtures" / "machine" / "zoneinfo"
)


def launch_plan(
    config: Mapping[str, object], environ: Mapping[str, str] = os.environ
) -> dict[str, Any]:
    channel = Path(str(config["profile_dir"])) / INERT_CHANNEL
    env = dict(environ)
    existing_tzpath = env.get("BETAKE_TZPATH")
    env["BETAKE_TZPATH"] = (
        f"{existing_tzpath}:{ZONEINFO}"
        if existing_tzpath
        else f"{ZONEINFO}:/usr/share/zoneinfo:/etc/zoneinfo"
    )
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "adapter-config.json"
        path.write_text(json.dumps(config))
        completed = subprocess.run(
            [
                str(adapter_program()),
                "plan",
                "--config",
                str(path),
                "--channel",
                str(channel),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
    if completed.returncode != 0:
        raise PlanError(completed.stderr.strip())
    planned: dict[str, Any] = json.loads(completed.stdout)
    if existing_tzpath is None:
        planned["environment"].pop("BETAKE_TZPATH", None)
    else:
        planned["environment"]["BETAKE_TZPATH"] = existing_tzpath
    return planned


def launch_variables(plan: Mapping[str, Any]) -> dict[str, str]:
    environment = dict(plan["environment"])
    for name in (CHANNEL_ENV, WINDOW_ENV):
        environment.pop(name, None)
    return environment


def launch_arguments(planned: Sequence[str], mode: Mode) -> list[str]:
    executable, *rest = (
        argument for argument in planned if argument != HEADLESS_ARGUMENT
    )
    return [
        executable,
        *((HEADLESS_ARGUMENT,) if mode is Mode.HEADLESS else ()),
        *rest,
    ]


def install_of(executable: Path) -> Path:
    return executable.parents[len(EXECUTABLE_IN_APP.parts) - 1]


def owner_writable(tree: Path) -> None:
    for directory, _, _ in os.walk(tree):
        Path(directory).chmod(OWNER_ONLY_DIRECTORY)


def removed(tree: Path) -> None:
    if tree.exists():
        owner_writable(tree)
        shutil.rmtree(tree)


def cloned(source: Path, target: Path) -> None:
    clone = subprocess.run(
        [*CLONE_COMMAND, str(source), str(target)], capture_output=True, check=False
    )
    if clone.returncode != 0:
        removed(target)
        shutil.copytree(source, target, symlinks=True)
    owner_writable(target)


def app_identity(app: Path) -> str:
    executable = (app / EXECUTABLE_IN_APP).stat()
    return json.dumps(
        [
            str(app.resolve()),
            executable.st_ino,
            executable.st_size,
            executable.st_mtime_ns,
        ]
    )


def install_source(app: Path) -> Path:
    copy_home = app_copy_home_for(app)
    if copy_home is None:
        return app
    copy, record = copy_home / APP_COPY, copy_home / APP_COPY_SOURCE
    identity = app_identity(app)
    if not (copy.is_dir() and record.is_file() and record.read_text() == identity):
        removed(copy)
        cloned(app, copy)
        record.write_text(identity)
    return copy


def prepare_install(
    app: Path, executable: Path, policies: Mapping[str, object]
) -> Path:
    install = install_of(executable)
    install.parent.mkdir(parents=True, exist_ok=True)
    removed(install)
    cloned(install_source(app), install)
    distribution = install / DISTRIBUTION_IN_APP
    distribution.mkdir(parents=True, exist_ok=True)
    (distribution / POLICIES_FILE).write_text(
        json.dumps(policies, indent=2, sort_keys=True) + "\n"
    )
    return executable


def experiment_archive(destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(destination, "w", zipfile.ZIP_DEFLATED) as archive:
        for path in sorted(EXPERIMENT_DIR.iterdir()):
            if path.suffix in EXPERIMENT_SUFFIXES:
                info = zipfile.ZipInfo(path.name, date_time=(1980, 1, 1, 0, 0, 0))
                info.compress_type = zipfile.ZIP_DEFLATED
                archive.writestr(info, path.read_bytes())


def prepare_profile(profile: Path, prefs: Mapping[str, object]) -> None:
    profile.mkdir()
    write_probe_xpi(profile / "extensions" / f"{PROBE_ID}.xpi")
    experiment_archive(profile / "extensions" / EXPERIMENT_XPI)
    (profile / "user.js").write_text(
        "".join(f"{pref_line(name, value)}\n" for name, value in prefs.items())
    )


def start_watchdog(group: int, limit: float, scratch: Path) -> subprocess.Popen[bytes]:
    return subprocess.Popen(
        [
            "/bin/sh",
            "-c",
            WATCHDOG,
            "betake-windowed-watchdog",
            str(os.getpid()),
            str(group),
            str(math.ceil(limit + WATCHDOG_GRACE_SECONDS)),
            str(scratch),
        ],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )


def tree_usage(group: int) -> dict[str, object]:
    usage = MacUsageReader().read_tree(process_group_members(group))
    return {
        "processes": len(usage.processes),
        "memoryMib": round(usage.phys_footprint_bytes / MIB),
    }


def output(*command: str) -> str:
    completed = subprocess.run(command, capture_output=True, text=True, check=False)
    return completed.stdout.strip()


def expected_reports(mode: Mode) -> list[str]:
    names: list[str] = []
    for page in page_plan(mode):
        if page.ready is not None:
            names.append(page.ready)
        names += page.reports
    return [*names, "plan"]


def await_reports(
    server: FixtureServer, mode: Mode, deadline: float, started: float
) -> dict[str, float]:
    arrivals: dict[str, float] = {}
    for name in expected_reports(mode):
        server.wait_for(name, max(0.0, deadline - time.monotonic()))
        arrivals[name] = round(time.monotonic() - started, 1)
    return arrivals


def without_origin(value: object, origin: str) -> Any:
    return json.loads(json.dumps(value).replace(origin, ORIGIN))


def run_once(
    app: Path,
    mode: Mode,
    identity: Identity,
    label: str,
    limit: float = RUN_LIMIT_SECONDS,
) -> dict[str, Any]:
    scratch = Path(tempfile.mkdtemp(prefix=SCRATCH_PREFIX))
    try:
        with FixtureServer() as server:
            config = adapter_config(
                app, scratch, identity, probe_config(server.base_url, mode, identity)
            )
            launch = launch_plan(config)
            profile = Path(str(config["profile_dir"]))
            environment = launch_variables(launch)
            Path(environment["TMPDIR"]).mkdir(parents=True)
            prepare_profile(profile, launch["prefs"])
            arguments = launch_arguments(launch["arguments"], mode)
            prepare_install(app, Path(arguments[0]), launch["policies"])
            log_path = scratch / "browser.log"
            asleep_before = read_displays_asleep()
            started = time.monotonic()
            with log_path.open("wb") as log:
                process = subprocess.Popen(
                    arguments,
                    env=environment,
                    stdin=subprocess.DEVNULL,
                    stdout=log,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
                watchdog = start_watchdog(process.pid, limit, scratch)
                try:
                    arrivals = await_reports(server, mode, started + limit, started)
                    plan = server.wait_for("plan", 0)
                    seconds = time.monotonic() - started
                    harness = tree_usage(process.pid)
                except TimeoutError as timeout:
                    with server.condition:
                        received = sorted(n for n, v in server.reports.items() if v)
                    tail = log_path.read_text(errors="replace")[-LOG_TAIL_CHARS:]
                    raise TimeoutError(
                        f"{timeout}; received {received}; exit {process.poll()};"
                        f" log tail:\n{tail}"
                    ) from timeout
                finally:
                    try:
                        stop_process_group(process)
                    finally:
                        watchdog.terminate()
                        watchdog.wait()
            if "error" in plan:
                raise RuntimeError(f"the probe plan failed: {plan['error']}")
            with server.condition:
                reports = {
                    name: values[0] for name, values in server.reports.items() if values
                }
            return {
                "label": label,
                "mode": mode.value,
                "conditions": {
                    "at": datetime.now(UTC).isoformat(timespec="seconds"),
                    "uptime": output("/usr/bin/uptime"),
                    "displaysAsleep": [asleep_before, read_displays_asleep()],
                    "seconds": round(seconds, 1),
                    "arrivals": arrivals,
                },
                "reports": without_origin(reports, server.base_url),
                "harness": harness,
            }
    finally:
        subprocess.run(["/bin/chmod", "-RN", str(scratch)], check=False)
        shutil.rmtree(scratch, ignore_errors=True)


def frame_summary(intervals: Sequence[float]) -> dict[str, object]:
    if not intervals:
        return {"refreshRate": None, "p95Ms": None}
    ordered = sorted(intervals)
    median = statistics.median(ordered)
    return {
        "refreshRate": round(1000 / median) if median > 0 else None,
        "p95Ms": round(ordered[math.ceil(len(ordered) * FRAME_SHARE) - 1], 1),
    }


def event_summary(events: Sequence[Mapping[str, Any]]) -> dict[str, object]:
    return {
        "counts": dict(sorted(Counter(str(event["type"]) for event in events).items())),
        "trusted": sorted({bool(event.get("trusted")) for event in events}),
        "pressed": sorted(
            {
                f"{event.get('buttons')}/{event.get('pressure')}"
                for event in events
                if event["type"] == "pointerdown"
            }
        ),
        "offsets": sorted(
            {
                f"{offset[0]},{offset[1]}"
                for event in events
                if (offset := screen_offset(event)) is not None
            }
        ),
    }


def screen_offset(event: Mapping[str, Any]) -> tuple[object, object] | None:
    if {"screenX", "clientX", "screenY", "clientY"} <= event.keys():
        return (
            event["screenX"] - event["clientX"],
            event["screenY"] - event["clientY"],
        )
    if {"offsetX", "offsetY"} <= event.keys():
        return event["offsetX"], event["offsetY"]
    return None


def shaped_window(report: Mapping[str, Any]) -> dict[str, Any]:
    window = report["window"]
    return {
        **report,
        "window": {
            **window,
            "chrome": [
                window["outerWidth"] - window["innerWidth"],
                window["outerHeight"] - window["innerHeight"],
            ],
        },
        "focus": {
            **report["focus"],
            "timeline": [
                ":".join(map(str, entry)) for entry in report["focus"]["timeline"]
            ],
        },
        "frames": frame_summary(report["frames"]),
        "timers": {"medianMs": round(statistics.median(report["timers"]), 1)},
        "events": event_summary(report["events"]),
    }


def rounded(value: float | None, digits: int) -> float | None:
    return None if value is None else round(value, digits)


def shaped_detect(report: Mapping[str, Any]) -> dict[str, Any]:
    return {**report, "rafMedianMs": rounded(report["rafMedianMs"], 1)}


def shaped_static(report: Mapping[str, Any]) -> dict[str, Any]:
    timing = report["timing"]
    return {
        **report,
        "firstScriptMs": rounded(report["firstScriptMs"], 0),
        "timing": {
            "shallowMs": rounded(timing.get("shallowMs"), 1),
            "deepMs": rounded(timing.get("deepMs"), 1),
            "ratio": rounded(timing.get("ratio"), 1),
            "nowStep": rounded(timing.get("nowStep"), 3),
        },
    }


def shaped_dynamic(report: Mapping[str, Any]) -> dict[str, Any]:
    return {
        **report,
        "events": event_summary(report["events"]),
        "mutations": len(report["mutations"]),
        "inspectorHits": dict(
            sorted(Counter(str(hit["kind"]) for hit in report["inspectorHits"]).items())
        ),
        "stackHits": sorted(
            {frame for hit in report["stackHits"] for frame in hit["foreign"]}
        ),
        "debuggerPauses": len(report["debuggerPauses"]),
        "rafQuartiles": [rounded(value, 1) for value in report["rafQuartiles"]],
    }


def shaped_page(report: Mapping[str, Any]) -> dict[str, Any]:
    log = report["log"]
    return {
        **report,
        "idleFrames": frame_summary(report["idleFrames"]),
        "log": {
            **event_summary(log),
            "coalesced": sum(
                int(entry.get("coalesced", 0))
                for entry in log
                if entry["type"] == "pointermove"
            ),
        },
    }


SHAPES: Final = {
    "window": ("window", shaped_window),
    "detect": ("detect", shaped_detect),
    "default-static": ("tells.static", shaped_static),
    "default-dynamic": ("tells.dynamic", shaped_dynamic),
    "page": ("input.page", shaped_page),
    "driver": ("input.driver", dict),
    "plan": ("plan", dict),
}


def flatten(value: object, prefix: str) -> dict[str, object]:
    if isinstance(value, Mapping) and value:
        flat: dict[str, object] = {}
        for key, item in value.items():
            flat.update(flatten(item, f"{prefix}.{key}"))
        return flat
    return {prefix: value}


def comparable(record: Mapping[str, Any]) -> dict[str, object]:
    flat: dict[str, object] = {}
    for name, (prefix, shape) in SHAPES.items():
        report = record["reports"].get(name)
        if report is not None:
            flat.update(flatten(shape(report), prefix))
    flat.update(flatten(record["harness"], "harness"))
    return flat


def classify(path: str) -> tuple[Kind, str]:
    for rule in RULES:
        if any(fnmatchcase(path, pattern) for pattern in rule.patterns):
            return rule.kind, rule.reason
    return Kind.UNEXPLAINED, "no rule explains it"


def _number(value: object) -> float | None:
    if isinstance(value, int | float) and not isinstance(value, bool):
        return float(value)
    return None


def differs(candidate: object, references: Sequence[object]) -> bool:
    if all(reference == references[0] for reference in references):
        return candidate != references[0]
    value = _number(candidate)
    numbers = [_number(reference) for reference in references]
    known = [number for number in numbers if number is not None]
    if value is None or len(known) != len(numbers):
        return False
    low, high = min(known), max(known)
    spread = high - low
    return not low - spread <= value <= high + spread


def _values(runs: Sequence[Mapping[str, object]], path: str) -> list[object]:
    return [run.get(path, ABSENT) for run in runs]


def differences(
    headless: Sequence[Mapping[str, object]], candidate: Mapping[str, object]
) -> list[Difference]:
    found: list[Difference] = []
    for path in sorted(set(candidate).union(*headless)):
        references = _values(headless, path)
        value = candidate.get(path, ABSENT)
        if differs(value, references):
            kind, reason = classify(path)
            found.append(Difference(path, kind, reason, value, tuple(references)))
    return found


def unstable(runs: Sequence[Mapping[str, object]]) -> dict[str, list[object]]:
    varying: dict[str, list[object]] = {}
    for path in sorted(set().union(*runs)):
        values = _values(runs, path)
        if any(value != values[0] for value in values):
            varying[path] = values
    return varying


def uncompared(headless: Sequence[Mapping[str, object]]) -> list[str]:
    return [
        path
        for path, values in unstable(headless).items()
        if any(_number(value) is None for value in values)
    ]


def noise_floor(
    headless: Sequence[Mapping[str, object]],
) -> list[list[str]]:
    return [
        [
            difference.path
            for difference in differences(
                [run for other, run in enumerate(headless) if other != index],
                candidate,
            )
        ]
        for index, candidate in enumerate(headless)
    ]


def main_display(profile: Mapping[str, Any]) -> dict[str, object] | None:
    for adapter in profile.get("SPDisplaysDataType", ()):
        for display in adapter.get("spdisplays_ndrvs", ()):
            if display.get("spdisplays_main") != MAIN_DISPLAY:
                continue
            pixels = DISPLAY_SIZE.search(str(display.get("_spdisplays_pixels", "")))
            resolution = str(display.get("_spdisplays_resolution", ""))
            points = DISPLAY_SIZE.search(resolution)
            rate = DISPLAY_RATE.search(resolution)
            if pixels is None or points is None:
                return None
            return {
                "pixels": [int(pixels[1]), int(pixels[2])],
                "points": [int(points[1]), int(points[2])],
                "pixelRatio": round(int(pixels[1]) / int(points[1])),
                "refreshHz": None if rate is None else float(rate[1]),
            }
    return None


def zone_name(target: str) -> str | None:
    _, marker, zone = target.partition(ZONE_MARKER)
    return zone if marker and zone else None


def machine_values() -> dict[str, object]:
    try:
        display = main_display(json.loads(output(*DISPLAYS_COMMAND) or "{}"))
    except json.JSONDecodeError:
        display = None
    try:
        zone = zone_name(os.readlink(LOCAL_TIME))
    except OSError:
        zone = None
    return {"display": display, "timeZone": zone}


def _agrees(identity: object, machine: object) -> bool | None:
    if machine is None or (isinstance(machine, list) and None in machine):
        return None
    return identity == machine


def _within(identity: int, measured: object) -> bool | None:
    value = _number(measured)
    return None if value is None else abs(identity - value) <= REFRESH_TOLERANCE_HZ


def identity_checks(
    identity: Identity,
    windowed: Mapping[str, object],
    machine: Mapping[str, Any],
) -> list[IdentityCheck]:
    screen, area = identity["screen"], identity["available"]
    display: Mapping[str, object] = machine.get("display") or {}
    reported = identity.get("graphics")
    graphics = None if reported is None else [reported["vendor"], reported["renderer"]]
    exact: list[tuple[str, object, object]] = [
        (
            "screen",
            [screen["width"], screen["height"]],
            [windowed.get("window.screen.width"), windowed.get("window.screen.height")],
        ),
        (
            "available screen",
            [area["left"], area["top"], area["width"], area["height"]],
            [
                windowed.get("window.screen.availLeft"),
                windowed.get("window.screen.availTop"),
                windowed.get("window.screen.availWidth"),
                windowed.get("window.screen.availHeight"),
            ],
        ),
        ("pixel ratio", identity["pixel_ratio"], display.get("pixelRatio")),
        (
            "colour depth",
            identity["colour_depth"],
            windowed.get("window.screen.colorDepth"),
        ),
        ("HDR", identity["hdr"], windowed.get(f"window.media.{HDR_QUERY}")),
        (
            "graphics",
            graphics,
            [
                windowed.get("detect.webgl.unmaskedVendor"),
                windowed.get("detect.webgl.unmaskedRenderer"),
            ],
        ),
        (
            "logical cores",
            identity["logical_cores"],
            windowed.get("detect.navigator.hardwareConcurrency"),
        ),
        ("time zone", identity["time_zone"], machine.get("timeZone")),
    ]
    checks = [
        IdentityCheck(name, ours, theirs, _agrees(ours, theirs))
        for name, ours, theirs in exact
    ]
    page_rate = windowed.get("window.frames.refreshRate")
    display_rate = display.get("refreshHz")
    missing = windowed.get("window.fonts.missing")
    refresh_rate: int = identity["refresh_rate"]
    checks += [
        IdentityCheck(
            "refresh rate",
            refresh_rate,
            page_rate,
            _within(refresh_rate, page_rate),
        ),
        IdentityCheck(
            "display refresh rate",
            refresh_rate,
            display_rate,
            _within(refresh_rate, display_rate),
        ),
        IdentityCheck(
            "fonts missing on this machine",
            len(identity["fonts"]),
            missing,
            not missing if isinstance(missing, list) else None,
        ),
    ]
    return checks


def consistency(record: Mapping[str, Any]) -> dict[str, list[str]]:
    report = record["reports"].get("window")
    if report is None:
        return {"window": ["no window report"]}
    return {
        "window": window_problems(report),
        "offsets": offset_problems(report),
    }


def summary(
    records: Sequence[Mapping[str, Any]],
    identity: Identity,
    machine: Mapping[str, Any],
) -> dict[str, Any]:
    headless_records = [r for r in records if r["mode"] == Mode.HEADLESS]
    windowed_records = [r for r in records if r["mode"] == Mode.WINDOWED]
    headless = [comparable(record) for record in headless_records]
    result: dict[str, Any] = {
        "runs": [
            {"label": r["label"], "mode": r["mode"], **r["conditions"]} for r in records
        ],
        "consistency": {r["label"]: consistency(r) for r in records},
        "noise": {
            "unstable": unstable(headless),
            "uncompared": uncompared(headless),
            "leaveOneOut": (
                {
                    record["label"]: paths
                    for record, paths in zip(
                        headless_records, noise_floor(headless), strict=True
                    )
                }
                if len(headless) > 1
                else {}
            ),
        },
        "machine": machine,
    }
    if windowed_records:
        windowed = comparable(windowed_records[-1])
        result["differences"] = (
            [
                {**asdict(difference), "kind": difference.kind.value}
                for difference in differences(headless, windowed)
            ]
            if headless
            else None
        )
        result["identity"] = [
            asdict(check) for check in identity_checks(identity, windowed, machine)
        ]
    return result


def render(result: Mapping[str, Any]) -> str:
    lines = [
        f"{run['label']}: {run['mode']}, {run['seconds']} s, displays asleep"
        f" {run['displaysAsleep']}"
        for run in result["runs"]
    ]
    noise = result["noise"]
    lines.append(
        f"noise: {len(noise['unstable'])} paths vary between headless runs,"
        f" {len(noise['uncompared'])} of them not numeric and so not compared"
    )
    for label, paths in noise["leaveOneOut"].items():
        lines.append(f"  {label} against the other headless runs: {len(paths)} {paths}")
    for label, problems in result["consistency"].items():
        lines.append(f"consistency {label}: {problems}")
    if result.get("differences") is not None:
        found = result["differences"]
        counts = Counter(difference["kind"] for difference in found)
        lines.append(f"differences: {len(found)} {dict(counts)}")
        lines += [
            f"  [{difference['kind']}] {difference['path']}:"
            f" windowed {json.dumps(difference['windowed'])[:160]},"
            f" headless {json.dumps(difference['headless'])[:160]}"
            f" ({difference['reason']})"
            for difference in found
        ]
    if "identity" in result:
        lines += [
            f"identity {check['value']}: {check['identity']} against"
            f" {check['machine']}, agrees {check['agrees']}"
            for check in result["identity"]
        ]
    return "\n".join(lines)


def read_runs(out: Path) -> list[dict[str, Any]]:
    path = out / RUNS_FILE
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line]


def append_run(out: Path, record: Mapping[str, object]) -> None:
    with (out / RUNS_FILE).open("a") as runs:
        runs.write(json.dumps(record, sort_keys=True) + "\n")


def source_repository() -> Path | None:
    return next(
        (
            parent
            for parent in Path(__file__).resolve().parents
            if (parent / ".git").exists()
        ),
        None,
    )


def checked_out(value: str) -> Path:
    path = Path(value).resolve()
    repository = source_repository()
    if (
        repository is not None
        and path.is_relative_to(repository)
        and not path.is_relative_to((repository / SCRATCH_TREE).resolve())
    ):
        raise argparse.ArgumentTypeError(
            f"keep run data out of git: use a directory outside the tree or"
            f" under {SCRATCH_TREE}/"
        )
    return path


def browser_app(value: str) -> Path:
    try:
        return find_app(Path(value).resolve())
    except BenchmarkError as error:
        raise argparse.ArgumentTypeError(str(error)) from error


def owner_only(path: Path) -> bool:
    status = path.lstat()
    return (
        not stat.S_ISLNK(status.st_mode)
        and status.st_uid == os.getuid()
        and not status.st_mode & GROUP_OR_OTHER_ACCESS
    )


def load_identity(path: Path) -> dict[str, Any]:
    try:
        safe = owner_only(path.parent) and owner_only(path)
        record = json.loads(path.read_text(encoding="utf-8")) if safe else None
    except (OSError, UnicodeError, json.JSONDecodeError):
        record = None
    if not isinstance(record, dict):
        raise SystemExit(
            f"{path} is not an identity record that only you can read, in a"
            " directory only you can open"
        )
    return record


def identity_from(arguments: argparse.Namespace) -> Identity:
    if arguments.synthetic_identity:
        from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

        return SYNTHETIC_IDENTITY
    return load_identity(arguments.identity)


def _interrupt(signum: int, frame: FrameType | None) -> None:
    raise Interrupted(signal.Signals(signum).name)


@contextmanager
def interruptible() -> Iterator[None]:
    previous = {
        signum: signal.signal(signum, _interrupt)
        for signum in (signal.SIGTERM, signal.SIGHUP)
    }
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def say(message: str) -> None:
    print(
        f"{datetime.now().astimezone().strftime('%H:%M:%S')} {message}",
        file=sys.stderr,
        flush=True,
    )


def session(arguments: argparse.Namespace, identity: Identity) -> None:
    out: Path = arguments.out
    out.mkdir(parents=True, exist_ok=True)
    if not arguments.headless_only and read_displays_asleep():
        raise SystemExit(
            "the displays are asleep, and the windowed run never wakes them"
        )
    plan: list[tuple[str, Mode]] = [
        (f"headless-before-{index + 1}", Mode.HEADLESS)
        for index in range(arguments.before)
    ]
    if not arguments.headless_only:
        plan.append(("windowed", Mode.WINDOWED))
    plan += [
        (f"headless-after-{index + 1}", Mode.HEADLESS)
        for index in range(arguments.after)
    ]
    for label, mode in plan:
        if mode is Mode.WINDOWED:
            say(f"opening one Firefox window for at most {RUN_LIMIT_SECONDS} s")
        else:
            say(f"{label}: headless run")
        record = run_once(arguments.app, mode, identity, label)
        append_run(out, record)
        say(f"{label}: done in {record['conditions']['seconds']} s")
        if mode is Mode.WINDOWED:
            say("the window is closed")


def write_summary(out: Path, identity: Identity) -> None:
    result = summary(read_runs(out), identity, machine_values())
    (out / SUMMARY_FILE).write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(render(result))


def parser() -> argparse.ArgumentParser:
    root = argparse.ArgumentParser(prog="python -m tests.windowed_diff")
    commands = root.add_subparsers(dest="command", required=True)
    for name in ("run", "diff"):
        command = commands.add_parser(name)
        command.add_argument("--out", type=checked_out, required=True)
        source = command.add_mutually_exclusive_group(required=True)
        source.add_argument("--identity", type=Path)
        source.add_argument("--synthetic-identity", action="store_true")
        if name == "run":
            command.add_argument("--app", type=browser_app, required=True)
            command.add_argument("--before", type=int, default=2)
            command.add_argument("--after", type=int, default=2)
            command.add_argument("--headless-only", action="store_true")
    return root


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parser().parse_args(argv)
    identity = identity_from(arguments)
    with interruptible():
        if arguments.command == "run":
            session(arguments, identity)
        write_summary(arguments.out, identity)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
