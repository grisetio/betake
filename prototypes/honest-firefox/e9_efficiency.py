from __future__ import annotations

import argparse
import asyncio
import json
import os
import shutil
import sys
import tempfile
import time
from collections.abc import Callable, Sequence
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE), str(ROOT)]

from honest import (
    HEADLESS_INPUT_PREFS,
    DriverSocket,
    Firefox,
    create_profile,
)

from benchmark.efficiency import harness
from benchmark.efficiency.metrics import (
    REPORT_SCHEMA,
    HarnessSettings,
    definitions,
    summarize,
    tabs_per_gib,
    tabs_per_gib_total,
)
from benchmark.efficiency.pages import (
    ADD_BUTTON,
    DOCS_HREF,
    FORM_PAGE,
    PAGE_SET,
    SEARCH_FIELD,
    LoopbackSite,
)

WINDOW_SIZE = (1440, 900)
CONNECT_TIMEOUT_SECONDS = 90
TYPED_TEXT = harness.TYPED_TEXT
HONEST_COMMANDS = (
    "open",
    "open_input_ready",
    "observe",
    "click",
    "type",
    "get_attribute",
)
INPUT_READY = (
    "() => new Promise(resolve => { let seen = 0; const tick = () => {"
    " seen += 1; if (seen >= 4 && performance.now() >= 150) resolve(seen);"
    " else requestAnimationFrame(tick); }; requestAnimationFrame(tick); })"
)
DOCS_ATTRIBUTE = "node => node ? node.getAttribute('href') : null"
ENGINES = ("camoufox", "honest")
HONEST_PREFS: dict[str, object] = {}


class HonestSession:
    def __init__(self, app: Path, profile: Path) -> None:
        self.app = app
        self.profile = profile
        self.socket = DriverSocket()
        self.firefox: Firefox | None = None
        self.tab_id = 0

    async def start(self, fresh: bool) -> None:
        port = await self.socket.start()
        if fresh:
            create_profile(
                self.profile,
                driver_port=port,
                downloads=self.profile.parent / "downloads",
                extra_prefs={**HEADLESS_INPUT_PREFS, **HONEST_PREFS},
            )
        else:
            prefs = self.profile / "user.js"
            lines = [
                line
                for line in prefs.read_text().splitlines()
                if '"honestfirefox.driver.port"' not in line
            ]
            lines.append(f'user_pref("honestfirefox.driver.port", {port});')
            prefs.write_text("\n".join(lines) + "\n")
        self.firefox = Firefox(app=self.app, profile=self.profile, headless=True)
        self.firefox.launch()
        await asyncio.wait_for(self.socket.connected.wait(), CONNECT_TIMEOUT_SECONDS)
        initial = await self.socket.call("windows")
        width, height = WINDOW_SIZE
        opened = await self.socket.call("open", width=width, height=height)
        self.tab_id = opened["tabId"]
        for window in initial:
            for tab in window["tabs"]:
                await self.socket.call("close", tabId=tab)

    async def call(self, method: str, **params: Any) -> tuple[float, Any]:
        started = time.perf_counter()
        result = await self.socket.call(method, **params)
        return (time.perf_counter() - started) * 1000, result

    async def stop(self) -> None:
        if self.firefox is not None:
            self.firefox.stop()
        await self.socket.stop()


async def _cold_start(app: Path, profile: Path, url: str, fresh: bool) -> float:
    session = HonestSession(app, profile)
    started = time.perf_counter()
    try:
        await session.start(fresh)
        await session.socket.call(
            "navigate", tabId=session.tab_id, url=url, settle=False
        )
        return (time.perf_counter() - started) * 1000
    finally:
        await session.stop()


async def _ref(session: HonestSession, query: str) -> str:
    _, found = await session.call("find", tabId=session.tab_id, query=query)
    if not found:
        raise RuntimeError(f"no element labelled {query!r}")
    return str(found[0]["ref"])


async def _measure_commands(
    session: HonestSession, site: LoopbackSite, settings: HarnessSettings
) -> tuple[dict[str, dict[str, object]], dict[str, object]]:
    timings: dict[str, list[float]] = {name: [] for name in HONEST_COMMANDS}
    observed_sizes: list[int] = []
    tab = session.tab_id
    rounds = settings.command_warmup_rounds + settings.command_iterations
    for round_index in range(rounds):
        sample: dict[str, float] = {}
        url = site.page_url(FORM_PAGE, round_index)
        sample["open"], _ = await session.call(
            "navigate", tabId=tab, url=url, settle=False
        )
        ready_ms, _ = await session.call(
            "query", tabId=tab, selector="html", fn=INPUT_READY
        )
        sample["open_input_ready"] = sample["open"] + ready_ms
        sample["observe"], observed = await session.call("observe", tabId=tab)
        observed_sizes.append(len(str(observed["text"]).encode()))
        add = await _ref(session, ADD_BUTTON)
        sample["click"], _ = await session.call("click", tabId=tab, ref=add)
        search = await _ref(session, SEARCH_FIELD)
        sample["type"], _ = await session.call(
            "type", tabId=tab, ref=search, text=TYPED_TEXT
        )
        sample["get_attribute"], href = await session.call(
            "query", tabId=tab, selector=f'a[href="{DOCS_HREF}"]', fn=DOCS_ATTRIBUTE
        )
        if href != DOCS_HREF:
            raise RuntimeError(f"get attribute returned {href!r}")
        if round_index >= settings.command_warmup_rounds:
            for name, elapsed in sample.items():
                timings[name].append(elapsed)
    observe_output = {
        "bytes_median": sorted(observed_sizes)[len(observed_sizes) // 2],
        "lines": observed["lines"],
    }
    return {
        name: summarize(samples) for name, samples in timings.items()
    }, observe_output


async def honest_run(
    app: Path,
    settings: HarnessSettings,
    progress: Callable[[str], None] = lambda _message: None,
) -> dict[str, object]:
    load_at_start = os.getloadavg()[0]
    root = Path(tempfile.mkdtemp(prefix="lwe-honest-")).resolve()
    profile = root / "profile"
    try:
        with LoopbackSite() as site:
            first = site.page_url(PAGE_SET[0])
            progress("cold start on a fresh profile")
            fresh_ms = await _cold_start(app, profile, first, fresh=True)
            cold: list[float] = []
            for index in range(settings.cold_start_samples):
                progress(f"cold start {index + 1}/{settings.cold_start_samples}")
                cold.append(await _cold_start(app, profile, first, fresh=False))
            session = HonestSession(app, profile)
            await session.start(fresh=False)
            try:
                sampler = harness.Sampler(app, settings)
                progress("command timings")
                command_ms, observe_output = await _measure_commands(
                    session, site, settings
                )
                await session.call(
                    "navigate", tabId=session.tab_id, url=site.tab_url(0)
                )
                width, height = WINDOW_SIZE
                tabs: list[dict[str, object]] = []
                opened = 1
                for count in settings.tab_counts:
                    progress(f"{count} tabs")
                    for tab in range(opened, count):
                        await session.call(
                            "open", url=site.tab_url(tab), width=width, height=height
                        )
                    opened = count
                    row: dict[str, object] = {
                        "tabs": count,
                        **await asyncio.to_thread(sampler.memory),
                    }
                    row["idle_cpu_percent"] = await asyncio.to_thread(
                        sampler.idle_cpu_percent
                    )
                    tabs.append(row)
            finally:
                await session.stop()
        footprints = {
            int(str(r["tabs"])): float(str(r["phys_footprint_mib"])) for r in tabs
        }
        return {
            "schema": REPORT_SCHEMA,
            "definitions": definitions(),
            "environment": {
                "browser_build": _firefox_build(app),
                "browser_dir": str(app),
                "engine": "honest-firefox",
                "prefs": dict(HONEST_PREFS),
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
            "observe_output": observe_output,
        }
    finally:
        shutil.rmtree(root, ignore_errors=True)


def _firefox_build(app: Path) -> str:
    ini = (app / "Contents" / "Resources" / "application.ini").read_text()
    fields = dict(line.split("=", 1) for line in ini.splitlines() if "=" in line)
    return f"{fields['Version']}-{fields['BuildID']}"


def live_web_read_bytes(browser_dir: Path) -> dict[str, object]:
    workspace = harness.Workspace(browser_dir, HarnessSettings())
    try:
        with LoopbackSite() as site, harness.RunningBroker(workspace.broker()):
            commands = harness.Commands(workspace.socket_path)
            commands.run(0, "open", site.page_url(FORM_PAGE, 0))
            _, observed = commands.run(0, "read")
            content = str(observed.result.get("content", ""))
            return {"bytes": len(content.encode()), "lines": content.count("\n") + 1}
    finally:
        workspace.close()


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="e9_efficiency")
    parser.add_argument("--firefox-app", type=Path, required=True)
    parser.add_argument("--camoufox-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--engine", action="append", choices=ENGINES)
    parser.add_argument(
        "--honest-pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    parser.add_argument("--honest-label", default="honest")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    from benchmark.efficiency.__main__ import QUICK, refuse_trackable_output

    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    refuse_trackable_output(arguments.out_dir / "report.json")
    arguments.out_dir.mkdir(parents=True, exist_ok=True)
    settings = QUICK if arguments.quick else HarnessSettings()
    engines = arguments.engine or list(ENGINES)
    HONEST_PREFS.update(
        {name: json.loads(value) for name, value in arguments.honest_pref}
    )

    def progress(message: str) -> None:
        print(f"e9: {message}", file=sys.stderr, flush=True)

    if (
        "camoufox" in engines
        and not (arguments.out_dir / "live-web-read.json").exists()
    ):
        (arguments.out_dir / "live-web-read.json").write_text(
            json.dumps(live_web_read_bytes(arguments.camoufox_dir))
        )
    for round_index in range(arguments.rounds):
        order = engines if round_index % 2 == 0 else list(reversed(engines))
        for engine in order:
            progress(f"round {round_index + 1}: {engine}")
            if engine == "honest":
                report = asyncio.run(
                    honest_run(arguments.firefox_app, settings, progress)
                )
            else:
                report = harness.run(arguments.camoufox_dir, settings, progress)
            label = arguments.honest_label if engine == "honest" else engine
            path = arguments.out_dir / f"{label}-{round_index + 1}.json"
            path.write_text(json.dumps(report, indent=2) + "\n")
            print(
                json.dumps(
                    {"engine": engine, "round": round_index + 1, "path": str(path)}
                ),
                flush=True,
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
