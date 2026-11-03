from __future__ import annotations

import argparse
import configparser
import itertools
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from benchmark.efficiency.metrics import MIB
from benchmark.efficiency.pages import LoopbackSite
from benchmark.efficiency.usage import (
    MacUsageReader,
    browser_pids,
    cpu_percent,
    descendants,
    process_records,
)
from live_web.browser_processes import ProcessRecord
from live_web.firefox_driver import PATCH_GATES
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    TIMING_KEYS,
    RunningBrowser,
    read_displays_asleep,
    run_browser,
)

KeyPath = tuple[str, ...]

TOU_ACCEPTANCE = ("termsofuse.acceptedVersion", "termsofuse.acceptedDate")
TOU_VARIANTS: dict[str, dict[str, object | None]] = {
    "accepted": {},
    "unaccepted": dict.fromkeys(TOU_ACCEPTANCE),
    "version-only": {"termsofuse.acceptedDate": None},
    "bypass": {
        **dict.fromkeys(TOU_ACCEPTANCE),
        "termsofuse.bypassNotification": True,
    },
}
DIALOG_TIMES_MS = (2000, 5000, 10000)
DOWNGRADE_MESSAGE = "last used with a newer version"
IDENTITY_VARIABLES = {
    **PATCH_GATES,
    "MOZ_HEADLESS_WIDTH": "1440",
    "MOZ_HEADLESS_HEIGHT": "900",
    "MOZ_HEADLESS_REFRESH_RATE": "120",
}
IDENTITY_PREFS: dict[str, object | None] = {"layout.css.devPixelsPerPx": "2.0"}
LOAD_SETTLE_SECONDS = 5.0
MEMORY_AFTER_SECONDS = 10.0
MEMORY_SAMPLES = 3
MEMORY_INTERVAL_SECONDS = 1.0
IDLE_WINDOW_SECONDS = 10.0
READY_PAGE = "ready.html"
READY_REPORT = "ready"
CONDITION_PATTERN = "Nightly|camoufox|firefox"
SHARED_APPS = ("T3 Code", "Zen", "/.local/share/live-web/profile")
BROWSER_EXECUTABLE = re.compile(
    r"\.app/Contents/MacOS/(firefox|camoufox|plugin-container)$"
)
QUIET_CLEAR_SECONDS = 30.0
QUIET_POLL_SECONDS = 5.0
QUIET_LIMIT_SECONDS = 1800.0
DETECTION_FIXTURES: dict[str, tuple[str, ...]] = {
    "detect.html": ("detect",),
    "tells.html": ("default-static", "default-dynamic"),
}


def differing_paths(left: Any, right: Any, path: KeyPath = ()) -> set[KeyPath]:
    if isinstance(left, dict) and isinstance(right, dict):
        found: set[KeyPath] = set()
        for key in set(left) | set(right):
            if not path and key in TIMING_KEYS:
                continue
            if key not in left or key not in right:
                found.add((*path, key))
            else:
                found |= differing_paths(left[key], right[key], (*path, key))
        return found
    return set() if left == right else {path}


def value_at(report: Any, path: KeyPath) -> Any:
    for key in path:
        if not isinstance(report, dict) or key not in report:
            return None
        report = report[key]
    return report


def stable_differences(
    left_runs: Sequence[Any], right_runs: Sequence[Any]
) -> list[KeyPath]:
    noisy: set[KeyPath] = set()
    for runs in (left_runs, right_runs):
        for first, second in itertools.combinations(runs, 2):
            noisy |= differing_paths(first, second)
    pairs = [differing_paths(left, right) for left in left_runs for right in right_runs]
    common = set.intersection(*pairs) if pairs else set()
    return sorted(common - noisy)


def unstable_paths(runs: Sequence[Any]) -> list[KeyPath]:
    noisy: set[KeyPath] = set()
    for first, second in itertools.combinations(runs, 2):
        noisy |= differing_paths(first, second)
    return sorted(noisy)


def modal_frames(samples: Sequence[Mapping[str, Any]]) -> list[str]:
    frames: set[str] = set()
    for sample in samples:
        for window in sample.get("windows", ()):
            if window.get("modalOpen"):
                frames.update(str(frame) for frame in window.get("frames", ()))
    return sorted(frames)


class CaseKeepingParser(configparser.ConfigParser):
    def optionxform(self, optionstr: str) -> str:
        return optionstr


def compatibility(profile: Path) -> dict[str, str]:
    parser = CaseKeepingParser(interpolation=None)
    parser.read(profile / "compatibility.ini")
    return dict(parser["Compatibility"]) if parser.has_section("Compatibility") else {}


def profile_outcome(
    before: Mapping[str, str], after: Mapping[str, str], loaded: bool, log_text: str
) -> str:
    if DOWNGRADE_MESSAGE in log_text:
        return "refused-downgrade"
    if not loaded:
        return "failed"
    if before.get("LastVersion") != after.get("LastVersion"):
        return "migrated"
    return "opened"


def summary(values: Sequence[float]) -> dict[str, float | int]:
    return {
        "median": round(statistics.median(values), 3),
        "min": round(min(values), 3),
        "max": round(max(values), 3),
        "n": len(values),
    }


def interleaved(names: Sequence[str], rounds: int) -> Iterator[tuple[int, str]]:
    for round_index in range(rounds):
        offset = round_index % len(names)
        for name in (*names[offset:], *names[:offset]):
            yield round_index, name


def other_browsers(
    records: Sequence[ProcessRecord], own_pid: int, own_markers: Sequence[str]
) -> list[str]:
    excluded = {own_pid} | descendants(records, own_pid)
    for record in records:
        if any(marker in record.command for marker in SHARED_APPS):
            excluded |= {record.pid} | descendants(records, record.pid)
    return [
        f"{record.pid} {record.command}"
        for record in records
        if record.pid not in excluded
        and BROWSER_EXECUTABLE.search(record.command.split(" -", 1)[0].strip())
        and not any(marker in record.command for marker in own_markers)
    ]


def output(*command: str) -> str:
    completed = subprocess.run(command, capture_output=True, text=True, check=False)
    return completed.stdout.strip()


def wait_for_quiet(limit: float) -> float:
    own = (str(Path.cwd()),)
    started = time.monotonic()
    clear_since: float | None = None
    while time.monotonic() - started < limit:
        if other_browsers(process_records(), os.getpid(), own):
            clear_since = None
        elif clear_since is None:
            clear_since = time.monotonic()
        elif time.monotonic() - clear_since >= QUIET_CLEAR_SECONDS:
            break
        time.sleep(QUIET_POLL_SECONDS)
    return round(time.monotonic() - started, 1)


def conditions(quiet_limit: float = QUIET_LIMIT_SECONDS) -> dict[str, object]:
    waited = wait_for_quiet(quiet_limit)
    return {
        "waited_seconds": waited,
        "at": datetime.now(UTC).isoformat(timespec="seconds"),
        "uptime": output("/usr/bin/uptime"),
        "browsers": output("/usr/bin/pgrep", "-fl", CONDITION_PATTERN).splitlines(),
        "displays_asleep": read_displays_asleep(),
    }


@dataclass(frozen=True)
class App:
    name: str
    path: Path


def parse_app(value: str) -> App:
    name, separator, path = value.partition("=")
    if not separator or not name or not path:
        raise argparse.ArgumentTypeError(f"expected NAME=PATH, got {value!r}")
    return App(name, Path(path).resolve())


class Journal:
    def __init__(self, path: Path) -> None:
        self.path = path
        path.parent.mkdir(parents=True, exist_ok=True)

    def write(self, record: Mapping[str, object]) -> None:
        with self.path.open("a") as journal:
            journal.write(json.dumps(record, sort_keys=True) + "\n")
        print(json.dumps(record, sort_keys=True)[:400], flush=True)


def report_without_origin(reports: Mapping[str, Any], name: str, origin: str) -> Any:
    return json.loads(json.dumps(reports[name]).replace(origin, "ORIGIN"))


def detect(apps: Sequence[App], runs: int, journal: Journal) -> None:
    collected: dict[str, dict[str, list[Any]]] = {}
    for _, app in interleaved([app.name for app in apps], runs):
        path = next(candidate.path for candidate in apps if candidate.name == app)
        for page, reports in DETECTION_FIXTURES.items():
            before = conditions()

            def remaining(
                running: RunningBrowser, names: Sequence[str] = reports
            ) -> None:
                for name in names[1:]:
                    running.server.wait_for(name, LAUNCH_TIMEOUT_SECONDS)

            result = run_browser(
                path,
                variables={},
                page=page,
                wait_for=reports[0],
                steps=None,
                during=remaining,
            )
            for name in reports:
                collected.setdefault(name, {}).setdefault(app, []).append(
                    report_without_origin(result.reports, name, result.origin)
                )
            journal.write({"case": "detect", "app": app, "page": page, **before})
    for fixture, by_app in collected.items():
        for app, reports in by_app.items():
            journal.write(
                {
                    "case": "detect-noise",
                    "fixture": fixture,
                    "app": app,
                    "unstable": [".".join(p) for p in unstable_paths(reports)],
                }
            )
        for left, right in itertools.combinations(by_app, 2):
            paths = stable_differences(by_app[left], by_app[right])
            journal.write(
                {
                    "case": "detect-diff",
                    "fixture": fixture,
                    "left": left,
                    "right": right,
                    "differences": {
                        ".".join(p): [
                            value_at(by_app[left][0], p),
                            value_at(by_app[right][0], p),
                        ]
                        for p in paths
                    },
                }
            )


def terms_of_use(apps: Sequence[App], journal: Journal) -> None:
    for app in apps:
        for variant, prefs in TOU_VARIANTS.items():
            before = conditions()
            result = run_browser(
                app.path,
                variables={},
                page=READY_PAGE,
                wait_for="dialogs",
                steps=[],
                prefs=prefs,
                probe={"dialogsAt": list(DIALOG_TIMES_MS)},
            )
            samples = result.reports["dialogs"]
            journal.write(
                {
                    "case": "tou",
                    "app": app.name,
                    "variant": variant,
                    "modal": modal_frames(samples),
                    "samples": samples,
                    **before,
                }
            )


def profile_check(
    apps: Sequence[App], template: Path, work: Path, journal: Journal
) -> None:
    for app in apps:
        copy = work / app.name
        if copy.exists():
            shutil.rmtree(copy)
        shutil.copytree(template, copy, symlinks=True)
        before_ini = compatibility(copy)
        before = conditions()
        loaded = True
        log_text = ""
        try:
            result = run_browser(
                app.path,
                variables={},
                page=READY_PAGE,
                wait_for=READY_REPORT,
                steps=None,
                profile=copy,
            )
            log_text = result.log_text
        except TimeoutError as timeout:
            loaded = False
            log_text = str(timeout)
        after_ini = compatibility(copy)
        journal.write(
            {
                "case": "profile",
                "app": app.name,
                "outcome": profile_outcome(before_ini, after_ini, loaded, log_text),
                "before": before_ini,
                "after": after_ini,
                **before,
            }
        )


def usage_sampler(app: Path) -> Callable[[RunningBrowser], dict[str, object]]:
    reader = MacUsageReader()

    def tree() -> Any:
        return reader.read_tree(browser_pids(process_records(), os.getpid(), app))

    def sample(_running: RunningBrowser) -> dict[str, object]:
        loaded = time.monotonic()

        def wait_until(offset: float) -> None:
            time.sleep(max(0.0, loaded + offset - time.monotonic()))

        wait_until(LOAD_SETTLE_SECONDS)
        cpu_before = tree()
        cpu_started = time.monotonic()
        readings: list[Any] = []
        for index in range(MEMORY_SAMPLES):
            wait_until(MEMORY_AFTER_SECONDS + index * MEMORY_INTERVAL_SECONDS)
            readings.append(tree())
        wait_until(LOAD_SETTLE_SECONDS + IDLE_WINDOW_SECONDS)
        cpu_after = tree()
        return {
            "memory_mib": round(
                statistics.median(r.phys_footprint_bytes for r in readings) / MIB, 1
            ),
            "processes": len(readings[-1].processes),
            "cpu_idle_percent": cpu_percent(
                cpu_before.cpu_seconds_by_pid(),
                cpu_after.cpu_seconds_by_pid(),
                time.monotonic() - cpu_started,
            ),
        }

    return sample


def metrics(
    apps: Sequence[App],
    rounds: int,
    tab_counts: Sequence[int],
    work: Path,
    journal: Journal,
    quiet_limit: float = QUIET_LIMIT_SECONDS,
) -> None:
    by_name = {app.name: app for app in apps}
    collected: dict[tuple[str, str], list[float]] = {}

    def record(app: str, metric: str, value: float) -> None:
        collected.setdefault((app, metric), []).append(value)

    for app in apps:
        reused = work / f"reused-{app.name}"
        if reused.exists():
            shutil.rmtree(reused)
        reused.mkdir(parents=True)
        run_browser(
            app.path,
            variables=IDENTITY_VARIABLES,
            page=READY_PAGE,
            wait_for=READY_REPORT,
            steps=None,
            prefs=IDENTITY_PREFS,
            profile=reused,
        )
    with LoopbackSite() as site:
        for round_index, name in interleaved(list(by_name), rounds):
            app = by_name[name]
            for case, profile in (
                ("cold_start_fresh", None),
                ("cold_start_reused", work / f"reused-{name}"),
            ):
                before = conditions(quiet_limit)
                result = run_browser(
                    app.path,
                    variables=IDENTITY_VARIABLES,
                    page=READY_PAGE,
                    wait_for=READY_REPORT,
                    steps=None,
                    prefs=IDENTITY_PREFS,
                    profile=profile,
                )
                record(name, case, result.ready_seconds)
                journal.write(
                    {
                        "case": case,
                        "app": name,
                        "round": round_index,
                        "seconds": round(result.ready_seconds, 3),
                        **before,
                    }
                )
            for tabs in tab_counts:
                before = conditions(quiet_limit)
                result = run_browser(
                    app.path,
                    variables=IDENTITY_VARIABLES,
                    page=READY_PAGE,
                    wait_for="tabs",
                    steps=[],
                    prefs=IDENTITY_PREFS,
                    probe={"tabs": [site.tab_url(tab) for tab in range(tabs)]},
                    during=usage_sampler(app.path),
                )
                observed = result.observed
                assert isinstance(observed, dict)
                record(name, f"memory_{tabs}", float(observed["memory_mib"]))
                record(name, f"cpu_idle_{tabs}", float(observed["cpu_idle_percent"]))
                journal.write(
                    {
                        "case": f"tabs_{tabs}",
                        "app": name,
                        "round": round_index,
                        "opened": result.reports["tabs"],
                        **observed,
                        **before,
                    }
                )
    for (app, metric), values in sorted(collected.items()):
        journal.write(
            {"case": "summary", "app": app, "metric": metric, **summary(values)}
        )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m tests.firefox_lines")
    parser.add_argument("--journal", type=Path, required=True)
    commands = parser.add_subparsers(dest="command", required=True)
    detect_parser = commands.add_parser("detect")
    detect_parser.add_argument("--app", type=parse_app, action="append", required=True)
    detect_parser.add_argument("--runs", type=int, default=2)
    tou_parser = commands.add_parser("tou")
    tou_parser.add_argument("--app", type=parse_app, action="append", required=True)
    profile_parser = commands.add_parser("profile")
    profile_parser.add_argument("--app", type=parse_app, action="append", required=True)
    profile_parser.add_argument("--template", type=Path, required=True)
    profile_parser.add_argument("--work", type=Path, required=True)
    metrics_parser = commands.add_parser("metrics")
    metrics_parser.add_argument("--app", type=parse_app, action="append", required=True)
    metrics_parser.add_argument("--rounds", type=int, default=3)
    metrics_parser.add_argument("--tabs", type=int, action="append", required=True)
    metrics_parser.add_argument("--work", type=Path, required=True)
    metrics_parser.add_argument(
        "--quiet-limit", type=float, default=QUIET_LIMIT_SECONDS
    )
    arguments = parser.parse_args(argv)
    journal = Journal(arguments.journal)
    if arguments.command == "detect":
        detect(arguments.app, arguments.runs, journal)
    elif arguments.command == "tou":
        terms_of_use(arguments.app, journal)
    elif arguments.command == "profile":
        profile_check(arguments.app, arguments.template, arguments.work, journal)
    else:
        metrics(
            arguments.app,
            arguments.rounds,
            arguments.tabs,
            arguments.work,
            journal,
            arguments.quiet_limit,
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
