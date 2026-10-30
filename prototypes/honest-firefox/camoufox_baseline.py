from __future__ import annotations

import argparse
import asyncio
import itertools
import json
import statistics
import time
from pathlib import Path
from typing import Any

from experiments import collect, measure_idle, pointer_summary, sequence
from honest import (
    LOOPBACK_ONLY_PREFS,
    FixtureServer,
    footprint_summary,
    percentile,
    process_tree,
    usage,
)

SCHEDULES = ((1, "one-call-40-steps"), (40, "40-calls"))


async def launch(profile: Path) -> Any:
    from camoufox import DefaultAddons
    from camoufox.async_api import AsyncCamoufox

    manager = AsyncCamoufox(
        persistent_context=True,
        user_data_dir=str(profile),
        headless=True,
        exclude_addons=[DefaultAddons.UBO],
        i_know_what_im_doing=True,
        firefox_user_prefs={**LOOPBACK_ONLY_PREFS, "layout.frame_rate": 60},
    )
    context = await manager.__aenter__()
    return manager, context


def browser_pids(manager: Any) -> list[int]:
    from camoufox.utils import driver_pid

    driver = driver_pid(manager)
    return [pid for pid in process_tree(driver) if pid != driver]


async def run_input(work: Path) -> dict[str, Any]:
    results: dict[str, Any] = {}
    with FixtureServer() as server:
        manager, context = await launch(work / "profile-camoufox-input")
        try:
            page = context.pages[0] if context.pages else await context.new_page()
            await page.goto(server.base_url + "/input.html")
            await asyncio.sleep(0.6)
            box = await page.locator("#pad").bounding_box()
            for calls, label in SCHEDULES:
                await page.goto(server.base_url + "/input.html")
                await asyncio.sleep(0.6)
                server.take("input")
                start = (box["x"] + 20, box["y"] + 20)
                end = (box["x"] + 20 + 12 * 39, box["y"] + 20 + 5 * 39)
                await page.mouse.move(*start)
                if calls == 1:
                    await page.mouse.move(*end, steps=40)
                else:
                    for i in range(40):
                        await page.mouse.move(box["x"] + 20 + 12 * i, box["y"] + 20 + 5 * i)
                results[label] = pointer_summary(await collect(server), 40)
            await page.goto(server.base_url + "/input.html")
            await asyncio.sleep(0.6)
            server.take("input")
            await page.click("#btn")
            report = await collect(server)
            click = next((e for e in report["log"] if e["type"] == "click"), None)
            results["click"] = {
                "sequence": sequence(report, {"pointerdown", "mousedown", "focusin", "pointerup", "mouseup", "click"}),
                "all_trusted": all(e["trusted"] for e in report["log"]),
                "click_user_activation": click and click.get("userActivation"),
                "screen_minus_client": click and [click["sx"] - click["x"], click["sy"] - click["y"]],
            }
            results["page_state"] = {
                "visibility": report.get("visibility"),
                "hasFocus": report.get("hasFocus"),
                "webdriver": report.get("webdriver"),
            }
            frames = report["frames"]
            results["raf_interval_ms"] = round(statistics.median([b - a for a, b in itertools.pairwise(frames)]), 2) if len(frames) > 2 else None
        finally:
            await manager.__aexit__(None, None, None)
    return results


async def run_bench(work: Path, tab_counts: list[int], iterations: int) -> dict[str, Any]:
    results: dict[str, Any] = {"name": "camoufox-headless"}
    with FixtureServer() as server:
        started = time.perf_counter()
        manager, context = await launch(work / "profile-camoufox-bench")
        try:
            page = context.pages[0] if context.pages else await context.new_page()
            await page.goto(server.base_url + "/page/0")
            results["cold_start_ms"] = {"first_page_loaded": round((time.perf_counter() - started) * 1000)}
            pages = [page]
            scale = []
            for count in tab_counts:
                while len(pages) < count:
                    extra = await context.new_page()
                    await extra.goto(server.base_url + f"/page/{len(pages)}")
                    pages.append(extra)
                idle = await measure_idle(lambda: browser_pids(manager))
                pids = browser_pids(manager)
                snapshot = usage(pids)
                footprint = footprint_summary(pids)
                scale.append({
                    "tabs": count,
                    "processes": snapshot.processes,
                    "footprint_mib": round((footprint or snapshot.footprint_bytes) / 2**20),
                    "rusage_footprint_mib": round(snapshot.footprint_bytes / 2**20),
                    "summed_rss_mib": round(snapshot.rss_bytes / 2**20),
                    "idle_cpu_percent": idle,
                    "tabs_per_gib": round(count / ((footprint or snapshot.footprint_bytes) / 2**30), 2),
                })
            results["scale"] = scale
            await page.goto(server.base_url + "/input.html")
            snapshot_text = lambda: page.locator("body").aria_snapshot()
            commands = {
                "observe": snapshot_text,
                "find": lambda: page.get_by_role("button", name="Press me").bounding_box(),
                "click": lambda: page.click("#text"),
                "type_10_chars": lambda: page.keyboard.type("abcdefghij"),
                "navigate": lambda: page.goto(server.base_url + "/page/3"),
                "screenshot_jpeg": lambda: page.screenshot(type="jpeg"),
            }
            latency = {}
            for label, command in commands.items():
                samples = []
                for _ in range(iterations):
                    started = time.perf_counter()
                    await command()
                    samples.append((time.perf_counter() - started) * 1000)
                    if label == "navigate":
                        await page.goto(server.base_url + "/input.html")
                latency[label] = {"median_ms": round(statistics.median(samples), 1), "p95_ms": round(percentile(samples, 0.95), 1)}
            results["latency"] = latency
        finally:
            await manager.__aexit__(None, None, None)
    return results


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("experiment", choices=["input", "bench"])
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--tabs", default="1,5,10,20")
    parser.add_argument("--iterations", type=int, default=30)
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    if args.experiment == "input":
        result = asyncio.run(run_input(args.work))
    else:
        result = asyncio.run(run_bench(args.work, [int(n) for n in args.tabs.split(",")], args.iterations))
    args.out.write_text(json.dumps(result, indent=2))
    print(json.dumps(result, indent=2)[:5000])


if __name__ == "__main__":
    main()
