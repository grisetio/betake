from __future__ import annotations

import asyncio
import importlib.util
import os
import shutil
import statistics
import sys
import tempfile
import time
from pathlib import Path
from types import ModuleType
from typing import Any

from benchmark.frame_cadence.analysis import interval_stats, summarise
from benchmark.frame_cadence.engines import (
    FIREFOX_ACCEPTED_TERMS,
    FIREFOX_FAKE_MEDIA,
    WINDOW,
    ChromiumConfig,
    FirefoxConfig,
    firefox_identity,
)
from benchmark.frame_cadence.pacing import pace
from benchmark.frame_cadence.plan import cdp_mouse_params, firefox_steps, mouse_plan
from benchmark.frame_cadence.server import CadenceSite

CPU_WINDOW_S = 10.0
SETTLE_S = 5.0
TABS = 20
MEMORY_SETTLE_S = 10.0
MEMORY_SAMPLES = 3


def load_file(path: Path, name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise ImportError(path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


class Tools:
    def __init__(self, e14: Path, e6: Path) -> None:
        self.cdp = load_file(e14 / "benchmark/engine_gaps/cdp.py", "e16_e14_cdp")
        self.honest = load_file(
            e6 / "prototypes/honest-firefox/honest.py", "e16_e6_honest"
        )
        self.honest.HEADLESS_INPUT_PREFS.clear()


def load_average() -> float:
    return os.getloadavg()[0]


def cpu_percent(tools: Tools, pids_of: Any, seconds: float) -> float:
    before = tools.honest.usage(pids_of())
    started = time.monotonic()
    time.sleep(seconds)
    after = tools.honest.usage(pids_of())
    return 100 * (after.cpu_seconds - before.cpu_seconds) / (time.monotonic() - started)


def footprint_mib(tools: Tools, pids_of: Any) -> float:
    samples = []
    for _ in range(MEMORY_SAMPLES):
        samples.append(tools.honest.usage(pids_of()).footprint_bytes / 2**20)
        time.sleep(1)
    return statistics.median(samples)


def chromium_session(
    tools: Tools, config: ChromiumConfig, work: Path
) -> tuple[Any, Path]:
    profile = Path(tempfile.mkdtemp(prefix="cr-", dir=work))
    switches = (*config.switches, "--disable-updater-scheduler")
    browser = tools.cdp.Browser(config.binary, profile, switches)
    browser.start()
    return browser, profile


def chromium_pids(tools: Tools, browser: Any) -> Any:
    return lambda: tools.honest.process_tree(browser.process.pid)


def chromium_cadence(
    tools: Tools, config: ChromiumConfig, site: CadenceSite, work: Path, run: str
) -> dict[str, Any]:
    browser, profile = chromium_session(tools, config, work)
    result: dict[str, Any] = {"load_start": load_average()}
    try:
        result["version"] = browser.call("Browser.getVersion")["product"]
        tab = tools.cdp.Tab(browser, *WINDOW)
        tab.navigate(site.url(run))
        site.wait_mark(run, "timers-end", 90)
        time.sleep(0.5)
        steps = mouse_plan()
        ids: list[int] = []
        actions = [
            (lambda p=params: ids.append(tab.send("Input.dispatchMouseEvent", p)))
            for params in cdp_mouse_params(steps)
        ]
        paced = pace(actions, [s.delay_ms for s in steps], config.pacer == "realtime")
        for message_id in ids:
            browser.wait(message_id, 60)
        time.sleep(1.5)
        result["sender"] = {
            "policy": paced.policy_result,
            "lateness_median_ms": statistics.median(paced.lateness_ms),
            "lateness_max_ms": max(paced.lateness_ms),
        }
        result["report"] = site.report(run)
    finally:
        browser.close()
        shutil.rmtree(profile, ignore_errors=True)
    result["summary"] = summarise(result["report"])
    return result


def chromium_cpu(
    tools: Tools, config: ChromiumConfig, site: CadenceSite, work: Path, run: str
) -> dict[str, Any]:
    browser, profile = chromium_session(tools, config, work)
    result: dict[str, Any] = {"load_start": load_average()}
    try:
        pids = chromium_pids(tools, browser)
        tab = tools.cdp.Tab(browser, *WINDOW)
        tab.navigate(site.url(f"{run}-static", "static"))
        time.sleep(SETTLE_S)
        result["idle_cpu"] = cpu_percent(tools, pids, CPU_WINDOW_S)
        tab.navigate(site.url(f"{run}-animate", "animate"))
        time.sleep(3)
        result["animate_cpu"] = cpu_percent(tools, pids, CPU_WINDOW_S)
        result["animate_report"] = summarise_frames(site.report(f"{run}-animate"))
    finally:
        browser.close()
        shutil.rmtree(profile, ignore_errors=True)
    return result


def chromium_memory(
    tools: Tools, config: ChromiumConfig, site: CadenceSite, work: Path, run: str
) -> dict[str, Any]:
    browser, profile = chromium_session(tools, config, work)
    result: dict[str, Any] = {"load_start": load_average()}
    try:
        pids = chromium_pids(tools, browser)
        first = tools.cdp.Tab(browser, *WINDOW)
        first.navigate(site.url(f"{run}-0", "static"))
        for index in range(1, TABS):
            browser.call(
                "Target.createTarget",
                {
                    "url": site.url(f"{run}-{index}", "static"),
                    "newWindow": True,
                    "width": WINDOW[0],
                    "height": WINDOW[1],
                },
            )
        time.sleep(MEMORY_SETTLE_S)
        result["footprint_mib"] = footprint_mib(tools, pids)
        result["processes"] = len(pids())
        result["idle_cpu"] = cpu_percent(tools, pids, CPU_WINDOW_S)
    finally:
        browser.close()
        shutil.rmtree(profile, ignore_errors=True)
    return result


def summarise_frames(report: dict[str, Any]) -> dict[str, Any]:
    return interval_stats([row[0] for row in report.get("frames", [])][10:])


def firefox_prefs(
    config: FirefoxConfig, dpr: int = 2
) -> tuple[dict[str, str], dict[str, object]]:
    env, prefs = firefox_identity(dpr)
    terms = {
        **FIREFOX_ACCEPTED_TERMS,
        "termsofuse.acceptedDate": str(int(time.time() * 1000)),
    }
    return {**env, **config.env}, {
        **prefs,
        **FIREFOX_FAKE_MEDIA,
        **terms,
        **config.prefs,
    }


async def firefox_session(
    tools: Tools, config: FirefoxConfig, root: Path
) -> tuple[Any, Any]:
    honest = tools.honest
    sock = honest.DriverSocket()
    port = await sock.start()
    env, prefs = firefox_prefs(config)
    profile = honest.create_profile(
        root / "profile", driver_port=port, downloads=root / "dl", extra_prefs=prefs
    )
    firefox = honest.Firefox(
        app=config.app, profile=profile, env=env, log_path=root / "log.txt"
    )
    firefox.launch()
    await asyncio.wait_for(sock.connected.wait(), 90)
    return sock, firefox


async def firefox_open(sock: Any, url: str) -> int:
    opened = await sock.call("open", url=url, width=WINDOW[0], height=WINDOW[1])
    return int(opened["tabId"])


def firefox_run(
    scenario: str,
    tools: Tools,
    config: FirefoxConfig,
    site: CadenceSite,
    work: Path,
    run: str,
) -> dict[str, Any]:
    root = Path(tempfile.mkdtemp(prefix="ff-", dir=work))
    try:
        return asyncio.run(FIREFOX_SCENARIOS[scenario](tools, config, site, root, run))
    finally:
        shutil.rmtree(root, ignore_errors=True)


async def firefox_cadence(
    tools: Tools, config: FirefoxConfig, site: CadenceSite, root: Path, run: str
) -> dict[str, Any]:
    result: dict[str, Any] = {"load_start": load_average()}
    sock, firefox = await firefox_session(tools, config, root)
    try:
        result["hello"] = sock.hello
        tab = await firefox_open(sock, site.url(run))
        await asyncio.to_thread(site.wait_mark, run, "timers-end", 90)
        await asyncio.sleep(0.5)
        await sock.call("activate", tabId=tab)
        started = time.monotonic()
        await sock.call("mouse", tabId=tab, steps=firefox_steps(mouse_plan()))
        result["sender"] = {"plan_wall_ms": (time.monotonic() - started) * 1000}
        await asyncio.sleep(1.5)
        result["report"] = site.report(run)
    finally:
        firefox.stop()
        await sock.stop()
    result["summary"] = summarise(result["report"])
    return result


async def firefox_cpu(
    tools: Tools, config: FirefoxConfig, site: CadenceSite, root: Path, run: str
) -> dict[str, Any]:
    result: dict[str, Any] = {"load_start": load_average()}
    sock, firefox = await firefox_session(tools, config, root)
    try:
        tab = await firefox_open(sock, site.url(f"{run}-static", "static"))
        await asyncio.sleep(SETTLE_S)
        result["idle_cpu"] = await asyncio.to_thread(
            cpu_percent, tools, firefox.pids, CPU_WINDOW_S
        )
        await sock.call(
            "navigate", tabId=tab, url=site.url(f"{run}-animate", "animate")
        )
        await asyncio.sleep(3)
        result["animate_cpu"] = await asyncio.to_thread(
            cpu_percent, tools, firefox.pids, CPU_WINDOW_S
        )
        result["animate_report"] = summarise_frames(site.report(f"{run}-animate"))
    finally:
        firefox.stop()
        await sock.stop()
    return result


async def firefox_memory(
    tools: Tools, config: FirefoxConfig, site: CadenceSite, root: Path, run: str
) -> dict[str, Any]:
    result: dict[str, Any] = {"load_start": load_average()}
    sock, firefox = await firefox_session(tools, config, root)
    try:
        for index in range(TABS):
            await firefox_open(sock, site.url(f"{run}-{index}", "static"))
        await asyncio.sleep(MEMORY_SETTLE_S)
        result["footprint_mib"] = await asyncio.to_thread(
            footprint_mib, tools, firefox.pids
        )
        result["processes"] = len(firefox.pids())
        result["idle_cpu"] = await asyncio.to_thread(
            cpu_percent, tools, firefox.pids, CPU_WINDOW_S
        )
    finally:
        firefox.stop()
        await sock.stop()
    return result


FIREFOX_SCENARIOS = {
    "cadence": firefox_cadence,
    "cpu": firefox_cpu,
    "memory": firefox_memory,
}
CHROMIUM_SCENARIOS = {
    "cadence": chromium_cadence,
    "cpu": chromium_cpu,
    "memory": chromium_memory,
}


def run_scenario(
    scenario: str,
    tools: Tools,
    config: ChromiumConfig | FirefoxConfig,
    site: CadenceSite,
    work: Path,
    run: str,
) -> dict[str, Any]:
    if isinstance(config, ChromiumConfig):
        return CHROMIUM_SCENARIOS[scenario](tools, config, site, work, run)
    return firefox_run(scenario, tools, config, site, work, run)
