from __future__ import annotations

import argparse
import json
import os
import shlex
import shutil
import sys
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path

from benchmark.chromium.cdp import Chromium, Page, open_window, page_targets
from benchmark.efficiency import harness
from benchmark.efficiency.__main__ import QUICK, refuse_trackable_output
from benchmark.efficiency.metrics import (
    REPORT_SCHEMA,
    HarnessSettings,
    definitions,
    summarize,
    tabs_per_gib,
    tabs_per_gib_total,
)
from benchmark.efficiency.pages import DOCS_HREF, FORM_PAGE, PAGE_SET, LoopbackSite

WINDOW_SIZE = (1440, 900)
TYPED_TEXT = harness.TYPED_TEXT
CHROMIUM_COMMANDS = ("open", "open_input_ready", "get_attribute", "click", "type")
INPUT_READY = (
    "new Promise(resolve => { let seen = 0; const tick = () => {"
    " seen += 1; if (seen >= 4 && performance.now() >= 150) resolve(seen);"
    " else requestAnimationFrame(tick); }; requestAnimationFrame(tick); })"
)
DOCS_ATTRIBUTE = (
    f"(() => {{ const node = document.querySelector('a[href=\"{DOCS_HREF}\"]');"
    " return node ? node.getAttribute('href') : null; })()"
)
CLICK_STEPS = 12
STEP_SECONDS = 0.008
HOLD_SECONDS = 0.06
WORLD = "efficiency"


def _start(
    binary: Path, profile: Path, switches: Sequence[str]
) -> tuple[Chromium, Page]:
    browser = Chromium(binary, profile, switches)
    browser.start()
    browser.call("Browser.getVersion")
    initial = page_targets(browser)
    page = open_window(browser, "about:blank", *WINDOW_SIZE)
    for target in initial:
        browser.call("Target.closeTarget", {"targetId": target})
    return browser, page


def _cold_start(
    binary: Path, profile: Path, switches: Sequence[str], url: str
) -> float:
    started = time.perf_counter()
    browser, page = _start(binary, profile, switches)
    try:
        page.navigate(url)
        return (time.perf_counter() - started) * 1000
    finally:
        browser.close()


def _center(page: Page, world: int, selector: str) -> tuple[float, float]:
    box = page.evaluate(
        f"(() => {{ const r = document.querySelector({json.dumps(selector)})"
        ".getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; })()",
        world,
    )
    return float(box[0]), float(box[1])


def _click(page: Page, target: tuple[float, float]) -> None:
    start = (target[0] - 120.0, target[1] + 60.0)
    for index in range(1, CLICK_STEPS + 1):
        share = index / CLICK_STEPS
        page.call(
            "Input.dispatchMouseEvent",
            {
                "type": "mouseMoved",
                "x": start[0] + (target[0] - start[0]) * share,
                "y": start[1] + (target[1] - start[1]) * share,
            },
        )
        time.sleep(STEP_SECONDS)
    pressed = {"x": target[0], "y": target[1], "button": "left", "clickCount": 1}
    page.call("Input.dispatchMouseEvent", {"type": "mousePressed", **pressed})
    time.sleep(HOLD_SECONDS)
    page.call("Input.dispatchMouseEvent", {"type": "mouseReleased", **pressed})


def _type(page: Page, target: tuple[float, float]) -> None:
    _click(page, target)
    for character in TYPED_TEXT:
        key = {
            "key": character,
            "code": f"Key{character.upper()}",
            "windowsVirtualKeyCode": ord(character.upper()),
        }
        page.call(
            "Input.dispatchKeyEvent", {"type": "keyDown", "text": character, **key}
        )
        page.call("Input.dispatchKeyEvent", {"type": "keyUp", **key})


def _timed(action: Callable[..., object], *arguments: object) -> tuple[float, object]:
    started = time.perf_counter()
    value = action(*arguments)
    return (time.perf_counter() - started) * 1000, value


def _measure_commands(
    page: Page, site: LoopbackSite, settings: HarnessSettings
) -> dict[str, dict[str, object]]:
    timings: dict[str, list[float]] = {name: [] for name in CHROMIUM_COMMANDS}
    rounds = settings.command_warmup_rounds + settings.command_iterations
    for round_index in range(rounds):
        sample: dict[str, float] = {}
        url = site.page_url(FORM_PAGE, round_index)
        sample["open"], _ = _timed(page.navigate, url)
        ready_ms, _ = _timed(page.evaluate, INPUT_READY)
        sample["open_input_ready"] = sample["open"] + ready_ms
        world = page.isolated_world(WORLD)
        sample["get_attribute"], href = _timed(page.evaluate, DOCS_ATTRIBUTE, world)
        if href != DOCS_HREF:
            raise RuntimeError(f"get attribute returned {href!r}")
        sample["click"], _ = _timed(_click, page, _center(page, world, "#add"))
        search = _center(page, world, 'input[name="q"]')
        sample["type"], _ = _timed(_type, page, search)
        if round_index >= settings.command_warmup_rounds:
            for name, elapsed in sample.items():
                timings[name].append(elapsed)
    return {name: summarize(samples) for name, samples in timings.items()}


def chromium_run(
    binary: Path,
    app: Path,
    switches: Sequence[str],
    settings: HarnessSettings,
    work: Path,
    progress: Callable[[str], None] = lambda _message: None,
) -> dict[str, object]:
    load_at_start = os.getloadavg()[0]
    root = Path(tempfile.mkdtemp(prefix="lwe-chromium-", dir=work)).resolve()
    profile = root / "profile"
    try:
        with LoopbackSite() as site:
            first = site.page_url(PAGE_SET[0])
            progress("cold start on a fresh profile")
            fresh_ms = _cold_start(binary, profile, switches, first)
            cold: list[float] = []
            for index in range(settings.cold_start_samples):
                progress(f"cold start {index + 1}/{settings.cold_start_samples}")
                cold.append(_cold_start(binary, profile, switches, first))
            browser, page = _start(binary, profile, switches)
            try:
                version = browser.call("Browser.getVersion")["product"]
                sampler = harness.Sampler(app, settings)
                progress("command timings")
                command_ms = _measure_commands(page, site, settings)
                page.navigate(site.tab_url(0))
                page.detach()
                tabs: list[dict[str, object]] = []
                opened = 1
                for count in settings.tab_counts:
                    progress(f"{count} tabs")
                    for tab in range(opened, count):
                        open_window(browser, site.tab_url(tab), *WINDOW_SIZE).detach()
                    opened = count
                    row: dict[str, object] = {"tabs": count, **sampler.memory()}
                    row["idle_cpu_percent"] = sampler.idle_cpu_percent()
                    tabs.append(row)
            finally:
                browser.close()
        footprints = {
            int(str(r["tabs"])): float(str(r["phys_footprint_mib"])) for r in tabs
        }
        return {
            "schema": REPORT_SCHEMA,
            "definitions": definitions(),
            "environment": {
                "browser_build": version,
                "browser_dir": str(app),
                "engine": "chromium-cdp-pipe",
                "switches": list(switches),
                "measured_at": datetime.now(UTC).isoformat(timespec="seconds"),
                "host": {
                    "cpus": os.cpu_count(),
                    "load_average_1m_at_start_and_end": [
                        round(load_at_start, 2),
                        round(os.getloadavg()[0], 2),
                    ],
                },
            },
            "settings": asdict(settings),
            "page_set": list(PAGE_SET),
            "cold_start_fresh_profile_ms": round(fresh_ms, 1),
            "cold_start_ms": summarize(cold),
            "tabs": tabs,
            "tabs_per_gib": tabs_per_gib(footprints),
            "tabs_per_gib_total": tabs_per_gib_total(footprints),
            "command_ms": command_ms,
        }
    finally:
        shutil.rmtree(root, ignore_errors=True)


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="python -m benchmark.chromium.efficiency")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--label", default="chromium")
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--quick", action="store_true")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    refuse_trackable_output(arguments.out_dir / "report.json")
    arguments.out_dir.mkdir(parents=True, exist_ok=True)
    arguments.work.mkdir(parents=True, exist_ok=True)
    settings = QUICK if arguments.quick else HarnessSettings()

    def progress(message: str) -> None:
        print(f"chromium: {message}", file=sys.stderr, flush=True)

    for round_index in range(arguments.rounds):
        progress(f"round {round_index + 1}")
        report = chromium_run(
            arguments.binary.resolve(),
            arguments.app.resolve(),
            shlex.split(arguments.switches),
            settings,
            arguments.work.resolve(),
            progress,
        )
        path = arguments.out_dir / f"{arguments.label}-{round_index + 1}.json"
        path.write_text(json.dumps(report, indent=2) + "\n")
        for label, value in harness.report_rows(report):
            print(f"{label}: {value}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
