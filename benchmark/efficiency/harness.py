from __future__ import annotations

import asyncio
import os
import platform
import re
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path
from types import TracebackType
from typing import Self
from unittest import mock

from benchmark.efficiency.metrics import (
    MIB,
    REPORT_SCHEMA,
    TIMED_COMMANDS,
    HarnessSettings,
    definitions,
    summarize,
    tabs_per_gib,
    tabs_per_gib_total,
)
from benchmark.efficiency.pages import (
    ADD_BUTTON,
    DOCS_HREF,
    DOCS_LINK,
    FORM_PAGE,
    NAME_FIELD,
    PAGE_SET,
    SEARCH_FIELD,
    LoopbackSite,
)
from benchmark.efficiency.usage import (
    MacUsageReader,
    TreeUsage,
    browser_pids,
    cpu_percent,
    process_records,
)
from benchmark.isolation import refuse_managed_paths
from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.camoufox_driver import (
    CamoufoxDriverConfig,
    create_or_load_identity,
    read_browser_build,
)
from live_web.cli import parse_command
from live_web.client import ClientResult, dispatch
from live_web.private_browsing import camoufox_browsing
from live_web.session import SESSION_ENVIRONMENT_VARIABLE

ROOT_PREFIX = "lwe-"
SESSION_PREFIX = "efficiency-"
SESSION_TAB_LIMIT = 8
ADMIN_PRINCIPAL = "efficiency-administrator"
BROKER_START_TIMEOUT_SECONDS = 10
BROKER_CLOSE_TIMEOUT_SECONDS = 60
ADDON_PATH_ENV = "LIVE_WEB_CAMOUFOX_ADDON_PATH"
TYPED_TEXT = "efficiency"
FILLED_TEXT = "Ada Lovelace"


class HarnessError(RuntimeError):
    pass


def addon_paths_from_environment() -> tuple[Path, ...]:
    value = os.environ.get(ADDON_PATH_ENV, "")
    return tuple(Path(entry) for entry in value.split(os.pathsep) if entry)


def ref_for(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise HarnessError(f"no ref for {label!r} in the observed page")
    return match.group(1)


class RunningBroker:
    def __init__(self, broker: Broker) -> None:
        self._broker = broker
        self._loop = asyncio.new_event_loop()
        self._thread = threading.Thread(target=self._loop.run_forever, daemon=True)

    def __enter__(self) -> Self:
        self._thread.start()
        asyncio.run_coroutine_threadsafe(self._broker.start(), self._loop).result(
            BROKER_START_TIMEOUT_SECONDS
        )
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        try:
            asyncio.run_coroutine_threadsafe(self._broker.close(), self._loop).result(
                BROKER_CLOSE_TIMEOUT_SECONDS
            )
        finally:
            self._loop.call_soon_threadsafe(self._loop.stop)
            self._thread.join(5)
            self._loop.close()


class Workspace:
    def __init__(self, browser_dir: Path, settings: HarnessSettings) -> None:
        self.browser_dir = browser_dir
        self.settings = settings
        self.root = Path(tempfile.mkdtemp(prefix=ROOT_PREFIX)).resolve()
        refuse_managed_paths({"root": self.root, "browser_dir": browser_dir})
        self.profile_dir = self.root / "profile"
        self.socket_path = self.root / "broker.sock"
        self.build = read_browser_build(browser_dir)
        create_or_load_identity(self.profile_dir / "identity.json")

    def broker(self) -> Broker:
        addons = addon_paths_from_environment() if self.settings.addons else ()
        driver = camoufox_browsing(
            CamoufoxDriverConfig(
                profile_dir=self.profile_dir,
                browser_dir=self.browser_dir,
                identity_path=self.profile_dir / "identity.json",
                browser_build=self.build,
                profile_authority_path=self.root / "profile-authority.json",
                addon_paths=addons,
                disable_addons=not self.settings.addons,
            )
        )
        return Broker(
            self.socket_path,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal=ADMIN_PRINCIPAL, credential=os.urandom(16).hex()
                ),
            ),
            driver=driver,
        )

    def close(self) -> None:
        subprocess.run(
            ["pkill", "-f", str(self.root)], capture_output=True, check=False
        )
        shutil.rmtree(self.root, ignore_errors=True)


class Commands:
    def __init__(self, socket_path: Path) -> None:
        self._socket_path = socket_path

    def run(self, session: int, *argv: str) -> tuple[float, ClientResult]:
        parsed = parse_command(list(argv))
        environment = {
            "LIVE_WEB_SOCKET_PATH": str(self._socket_path),
            SESSION_ENVIRONMENT_VARIABLE: f"{SESSION_PREFIX}{session}",
        }
        with mock.patch.dict(os.environ, environment):
            started = time.perf_counter()
            result = dispatch(parsed)
            elapsed_ms = (time.perf_counter() - started) * 1000
        return elapsed_ms, result


class Sampler:
    def __init__(self, browser_dir: Path, settings: HarnessSettings) -> None:
        self._browser_dir = browser_dir
        self._settings = settings
        self._reader = MacUsageReader()

    def tree(self) -> TreeUsage:
        pids = browser_pids(process_records(), os.getpid(), self._browser_dir)
        if not pids:
            raise HarnessError("no browser process is running under the harness")
        return self._reader.read_tree(pids)

    def memory(self) -> dict[str, object]:
        time.sleep(self._settings.settle_seconds)
        readings: list[TreeUsage] = []
        for index in range(self._settings.memory_samples):
            if index:
                time.sleep(self._settings.memory_interval_seconds)
            readings.append(self.tree())
        return {
            "phys_footprint_mib": round(
                statistics.median(r.phys_footprint_bytes for r in readings) / MIB, 1
            ),
            "rss_mib": round(
                statistics.median(r.resident_bytes for r in readings) / MIB, 1
            ),
            "processes": len(readings[-1].processes),
        }

    def idle_cpu_percent(self) -> float:
        before = self.tree().cpu_seconds_by_pid()
        started = time.monotonic()
        time.sleep(self._settings.idle_seconds)
        after = self.tree().cpu_seconds_by_pid()
        return cpu_percent(before, after, time.monotonic() - started)


def _measure_commands(
    commands: Commands, site: LoopbackSite, settings: HarnessSettings
) -> dict[str, dict[str, object]]:
    timings: dict[str, list[float]] = {name: [] for name in TIMED_COMMANDS}
    rounds = settings.command_warmup_rounds + settings.command_iterations
    for round_index in range(rounds):
        sample: dict[str, float] = {}
        sample["open"], _ = commands.run(
            0, "open", site.page_url(FORM_PAGE, round_index)
        )
        sample["observe"], observed = commands.run(0, "read")
        content = str(observed.result.get("content", ""))
        sample["click"], _ = commands.run(0, "click", ref_for(content, ADD_BUTTON))
        sample["fill"], _ = commands.run(
            0, "fill", ref_for(content, NAME_FIELD), FILLED_TEXT
        )
        sample["type"], _ = commands.run(
            0, "type", ref_for(content, SEARCH_FIELD), TYPED_TEXT
        )
        sample["get_attribute"], attribute = commands.run(
            0, "get", "attribute", ref_for(content, DOCS_LINK), "href"
        )
        if attribute.result.get("value") != DOCS_HREF:
            raise HarnessError(f"get attribute returned {attribute.result!r}")
        if round_index >= settings.command_warmup_rounds:
            for name, elapsed in sample.items():
                timings[name].append(elapsed)
    return {name: summarize(samples) for name, samples in timings.items()}


def _open_tabs(
    commands: Commands, site: LoopbackSite, already_open: int, target: int
) -> None:
    for tab in range(already_open, target):
        session, slot = divmod(tab, SESSION_TAB_LIMIT)
        if slot == 0 and session > 0:
            commands.run(session, "open", site.tab_url(tab))
        else:
            commands.run(session, "tab", "new", site.tab_url(tab))


def _cold_start(workspace: Workspace, site: LoopbackSite) -> float:
    with RunningBroker(workspace.broker()):
        elapsed, _ = Commands(workspace.socket_path).run(
            0, "open", site.page_url(PAGE_SET[0])
        )
    return elapsed


def run(
    browser_dir: Path,
    settings: HarnessSettings,
    progress: Callable[[str], None] = lambda _message: None,
) -> dict[str, object]:
    load_at_start = os.getloadavg()[0]
    workspace = Workspace(browser_dir, settings)
    try:
        with LoopbackSite() as site:
            progress("cold start on a fresh profile")
            fresh_profile_ms = _cold_start(workspace, site)
            cold_samples: list[float] = []
            for index in range(settings.cold_start_samples):
                progress(f"cold start {index + 1}/{settings.cold_start_samples}")
                cold_samples.append(_cold_start(workspace, site))
            with RunningBroker(workspace.broker()):
                commands = Commands(workspace.socket_path)
                sampler = Sampler(browser_dir, settings)
                progress("command timings")
                command_ms = _measure_commands(commands, site, settings)
                commands.run(0, "open", site.tab_url(0))
                tabs: list[dict[str, object]] = []
                opened = 1
                for count in settings.tab_counts:
                    progress(f"{count} tabs")
                    _open_tabs(commands, site, opened, count)
                    opened = count
                    row: dict[str, object] = {"tabs": count, **sampler.memory()}
                    row["idle_cpu_percent"] = sampler.idle_cpu_percent()
                    tabs.append(row)
        footprints = {
            int(str(row["tabs"])): float(str(row["phys_footprint_mib"])) for row in tabs
        }
        return {
            "schema": REPORT_SCHEMA,
            "definitions": definitions(),
            "environment": _environment(
                workspace.build, browser_dir, (load_at_start, os.getloadavg()[0])
            ),
            "settings": asdict(settings),
            "page_set": list(PAGE_SET),
            "cold_start_fresh_profile_ms": round(fresh_profile_ms, 1),
            "cold_start_ms": summarize(cold_samples),
            "tabs": tabs,
            "tabs_per_gib": tabs_per_gib(footprints),
            "tabs_per_gib_total": tabs_per_gib_total(footprints),
            "command_ms": command_ms,
        }
    finally:
        workspace.close()


def _environment(
    build: str, browser_dir: Path, load_average: tuple[float, float]
) -> dict[str, object]:
    return {
        "browser_build": build,
        "browser_dir": str(browser_dir),
        "engine": "camoufox",
        "measured_at": datetime.now(UTC).isoformat(timespec="seconds"),
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "cpus": os.cpu_count(),
            "load_average_1m_at_start_and_end": [
                round(value, 2) for value in load_average
            ],
        },
    }


def report_rows(report: Mapping[str, object]) -> Sequence[tuple[str, str]]:
    rows: list[tuple[str, str]] = [
        ("build", str(_mapping(report["environment"])["browser_build"])),
        ("cold start, fresh profile (ms)", str(report["cold_start_fresh_profile_ms"])),
        ("cold start, median (ms)", str(_mapping(report["cold_start_ms"])["median"])),
    ]
    for row in report["tabs"] if isinstance(report["tabs"], list) else ():
        tabs = _mapping(row)
        rows.append(
            (
                f"{tabs['tabs']} tabs: footprint / RSS (MiB), idle CPU (%)",
                f"{tabs['phys_footprint_mib']} / {tabs['rss_mib']}, {tabs['idle_cpu_percent']}",
            )
        )
    rows.append(("tabs per GiB, marginal", str(report["tabs_per_gib"])))
    rows.append(("tabs per GiB, total", str(report["tabs_per_gib_total"])))
    for name, summary in _mapping(report["command_ms"]).items():
        values = _mapping(summary)
        rows.append(
            (f"{name} median / p95 (ms)", f"{values['median']} / {values['p95']}")
        )
    return rows


def _mapping(value: object) -> Mapping[str, object]:
    if not isinstance(value, Mapping):
        raise HarnessError("the report is malformed")
    return value
