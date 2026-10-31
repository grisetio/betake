from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from benchmark.efficiency.harness import Sampler
from benchmark.efficiency.metrics import HarnessSettings
from benchmark.efficiency.pages import LoopbackSite
from benchmark.real_chrome.launch import app_of
from benchmark.real_chrome.pipe import Browser, ProtocolError, Tab

TABS = 20
WATCH = (
    "(() => { if (!window.e15Seen) { window.e15Seen = {};"
    " for (const type of ['freeze', 'resume', 'visibilitychange', 'pagehide', 'pageshow'])"
    " document.addEventListener(type, e => { e15Seen[e.type] = (e15Seen[e.type] || 0) + 1; }, true);"
    " window.e15Collected = 0; window.e15Registry = new FinalizationRegistry(() => { e15Collected += 1; });"
    " for (let i = 0; i < 8; i++) e15Registry.register({ i }, i); }"
    " return true; })()"
)
SEEN = (
    "JSON.stringify([window.e15Seen || null, document.visibilityState,"
    " document.wasDiscarded, window.e15Collected])"
)

DISCARD = (
    "(async () => { const m = await import('chrome://discards/discards.js');"
    " const p = m.getOrCreateDetailsProvider(); const {infos} = await p.getTabDiscardsInfo();"
    " const done = []; for (const i of infos) {"
    " if (i.tabUrl === FIRST || i.tabUrl.startsWith('chrome:')) continue;"
    " await p.discardById(i.id, 1); done.push(i.id); }"
    " const after = (await p.getTabDiscardsInfo()).infos;"
    " return {tabs: infos.length, discarded: done.length,"
    " states: after.map(i => [i.state, i.visibility, i.discardCount, i.canDiscard, i.cannotDiscardReasons.join('; ').slice(0, 120), i.tabUrl.slice(0, 40)])}; })()"
)

SETUPS: dict[str, frozenset[str]] = {
    "attached": frozenset(),
    "page-enable": frozenset({"page-enable"}),
    "detach": frozenset({"detach"}),
    "page-enable-detach": frozenset({"page-enable", "detach"}),
    "blank-navigate": frozenset({"blank-navigate"}),
    "stepped": frozenset({"stepped"}),
    "e11": frozenset({"page-enable", "detach", "blank-navigate", "stepped"}),
    "late": frozenset({"late"}),
}
STEPS = (5, 10)
LATE_SECONDS = 60.0


def enables_page(setup: str) -> bool:
    return "page-enable" in SETUPS[setup]


def detaches(setup: str) -> bool:
    return "detach" in SETUPS[setup]


def navigates_from_blank(setup: str) -> bool:
    return "blank-navigate" in SETUPS[setup]


def steps(setup: str) -> tuple[int, ...]:
    return STEPS if "stepped" in SETUPS[setup] else ()


def delay(setup: str) -> float:
    return LATE_SECONDS if "late" in SETUPS[setup] else 0.0


def loaded(tab: Tab, timeout: float = 30.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            if tab.read("document.readyState") == "complete":
                return
        except ProtocolError:
            pass
        time.sleep(0.1)
    raise TimeoutError("page never finished loading")


def open_tab(browser: Browser, url: str, new_window: bool, setup: str) -> Tab:
    if not navigates_from_blank(setup):
        return Tab(browser, url, new_window=new_window, close_others=False)
    tab = Tab(browser, new_window=new_window, close_others=False)
    if enables_page(setup):
        tab.call("Page.enable")
    tab.navigate(url)
    loaded(tab)
    return tab


LOCAL_STATE: dict[str, dict[str, object]] = {
    "discard": {"internal_only_uis_enabled": True},
}


def each(
    tabs: Sequence[Tab], method: str, params: Mapping[str, object] | None = None
) -> list[Any]:
    ids = [tab.send(method, params) for tab in tabs]
    out = []
    for tab, message_id in zip(tabs, ids):
        try:
            out.append(tab.browser.wait(message_id, 60))
        except (ProtocolError, TimeoutError) as error:
            out.append({"error": str(error)[:200]})
    return out


def discard(browser: Browser, tabs: list[Tab]) -> Any:
    first = browser.call("Target.getTargetInfo", {"targetId": tabs[0].target})
    page = Tab(browser, "chrome://discards", new_window=True, close_others=False)
    time.sleep(1)
    try:
        return page.evaluate(
            DISCARD.replace("FIRST", json.dumps(first["targetInfo"]["url"]))
        )
    finally:
        browser.call("Target.closeTarget", {"targetId": page.target})
        time.sleep(3)


def reload_sampled(browser: Browser, tabs: list[Tab]) -> Any:
    out = each(sampled(tabs), "Page.reload")
    time.sleep(3)
    return out


def sampled(tabs: list[Tab]) -> list[Tab]:
    return tabs[1:3] + tabs[-1:]


TIMELINE_SECONDS = (0, 15, 30, 60, 120)


def timeline(sampler: Sampler) -> list[dict[str, Any]]:
    started = time.monotonic()
    out = []
    for at in TIMELINE_SECONDS:
        time.sleep(max(0.0, started + at - time.monotonic()))
        kinds = by_kind(sampler)
        out.append(
            {
                "seconds": at,
                "mib": round(sum(row["mib"] for row in kinds.values()), 1),
                "by_kind": kinds,
            }
        )
    return out


ACTIONS: dict[str, Callable[[Browser, list[Tab]], Any]] = {
    "none": lambda browser, tabs: None,
    "freeze": lambda browser, tabs: each(
        tabs[1:], "Page.setWebLifecycleState", {"state": "frozen"}
    ),
    "pressure": lambda browser, tabs: each(
        tabs, "Memory.simulatePressureNotification", {"level": "critical"}
    ),
    "purge": lambda browser, tabs: each(tabs, "Memory.forciblyPurgeJavaScriptMemory"),
    "gc": lambda browser, tabs: each(tabs, "HeapProfiler.collectGarbage"),
    "discard": discard,
}
RESTORE: dict[str, Callable[[Browser, list[Tab]], Any]] = {
    "freeze": lambda browser, tabs: each(
        tabs[1:], "Page.setWebLifecycleState", {"state": "active"}
    ),
    "discard": reload_sampled,
}


def process_kind(command: str) -> str:
    kind = re.search(r"--type=([\w-]+)", command)
    if kind is None:
        return "crashpad" if "crashpad_handler" in command else "browser"
    service = re.search(r"--utility-sub-type=([\w.]+)", command)
    if kind.group(1) == "utility" and service is not None:
        return "utility:" + service.group(1).rsplit(".", 1)[-1]
    return kind.group(1)


def by_kind(sampler: Sampler) -> dict[str, dict[str, float]]:
    out: dict[str, dict[str, float]] = {}
    for process in sampler.tree().processes:
        command = subprocess.run(
            ["ps", "-p", str(process.pid), "-o", "command="],
            capture_output=True,
            text=True,
            check=False,
        ).stdout
        row = out.setdefault(process_kind(command), {"processes": 0, "mib": 0.0})
        row["processes"] += 1
        row["mib"] = round(row["mib"] + process.phys_footprint_bytes / 2**20, 1)
    return dict(sorted(out.items()))


def delta(before: Mapping[str, Any], after: Mapping[str, Any]) -> float:
    return round(
        float(after["phys_footprint_mib"]) - float(before["phys_footprint_mib"]), 1
    )


def tuning_run(
    binary: Path,
    switches: Sequence[str],
    environment: Mapping[str, str],
    action: str,
    settings: HarnessSettings,
    work: Path,
    new_window: bool,
    setup: str = "attached",
) -> dict[str, Any]:
    root = Path(tempfile.mkdtemp(prefix="tune-", dir=work))
    load = os.getloadavg()[0]
    try:
        if action in LOCAL_STATE:
            (root / "profile").mkdir()
            (root / "profile" / "Local State").write_text(
                json.dumps(LOCAL_STATE[action])
            )
        with LoopbackSite() as site:
            launched = time.perf_counter()
            browser = Browser(binary, root / "profile", switches, environment)
            browser.start()
            try:
                tabs = [Tab(browser, site.tab_url(0))]
                tabs[0].read(WATCH)
                startup_ms = (time.perf_counter() - launched) * 1000
                version = browser.call("Browser.getVersion")["product"]
                sampler = Sampler(app_of(binary), settings)
                time.sleep(delay(setup))
                for index in range(1, TABS):
                    if index in steps(setup):
                        sampler.memory()
                        sampler.idle_cpu_percent()
                    tabs.append(
                        open_tab(browser, site.tab_url(index), new_window, setup)
                    )
                for tab in tabs:
                    if enables_page(setup):
                        tab.call("Page.enable")
                    tab.read(WATCH)
                if detaches(setup):
                    for tab in tabs[1:]:
                        tab.detach()
                line = timeline(sampler) if action == "timeline" else None
                before = sampler.memory()
                before["idle_cpu_percent"] = sampler.idle_cpu_percent()
                before["by_kind"] = by_kind(sampler)
                started = time.perf_counter()
                outcome = line or ACTIONS[action](browser, tabs)
                action_ms = (time.perf_counter() - started) * 1000
                after = sampler.memory()
                after["idle_cpu_percent"] = sampler.idle_cpu_percent()
                after["by_kind"] = by_kind(sampler)
                if detaches(setup):
                    for tab in tabs[1:]:
                        tab.reattach()
                if action in RESTORE:
                    RESTORE[action](browser, tabs)
                seen = []
                for tab in sampled(tabs):
                    try:
                        seen.append(json.loads(tab.read(SEEN)))
                    except (ProtocolError, TimeoutError) as error:
                        seen.append(str(error)[:120])
                listed = outcome if isinstance(outcome, list) else []
                errors = [o for o in listed if isinstance(o, dict) and "error" in o]
            finally:
                browser.close()
        return {
            "action": action,
            "switches": list(switches),
            "new_window": new_window,
            "setup": setup,
            "browser_build": version,
            "measured_at": datetime.now(UTC).isoformat(timespec="seconds"),
            "load_average_1m_at_start_and_end": [
                round(load, 2),
                round(os.getloadavg()[0], 2),
            ],
            "before": before,
            "after": after,
            "delta_mib": delta(before, after),
            "action_ms": round(action_ms, 1),
            "startup_ms": round(startup_ms, 1),
            "page_seen": seen,
            "outcome": outcome if action in ("discard", "timeline") else None,
            "errors": errors[:3],
        }
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.real_chrome.tuning")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--switches", default="--headless")
    parser.add_argument("--env", action="append", nargs=2, default=[])
    parser.add_argument("--action", choices=(*ACTIONS, "timeline"), required=True)
    parser.add_argument("--one-window", action="store_true")
    parser.add_argument("--setup", choices=list(SETUPS), default="attached")
    parser.add_argument("--round", type=int, default=1)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    arguments.out.mkdir(parents=True, exist_ok=True)
    settings = replace(HarnessSettings(), idle_seconds=10.0)
    result = tuning_run(
        arguments.binary,
        shlex.split(arguments.switches),
        dict(arguments.env),
        arguments.action,
        settings,
        arguments.work.resolve(),
        new_window=not arguments.one_window,
        setup=arguments.setup,
    )
    result["label"] = arguments.label
    path = arguments.out / f"{arguments.label}-{arguments.round}.json"
    path.write_text(json.dumps(result, indent=1) + "\n")
    print(
        json.dumps(
            {
                "label": arguments.label,
                "before": result["before"]["phys_footprint_mib"],
                "after": result["after"]["phys_footprint_mib"],
                "delta": result["delta_mib"],
                "startup_ms": result["startup_ms"],
                "seen": result["page_seen"][:1],
            }
        ),
        flush=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
