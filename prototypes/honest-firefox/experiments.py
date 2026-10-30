from __future__ import annotations

import argparse
import asyncio
import bisect
import contextlib
import itertools
import json
import statistics
import time
from collections import Counter
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

from honest import (
    HEADLESS_INPUT_PREFS,
    DriverSocket,
    Firefox,
    FixtureServer,
    create_profile,
    footprint_summary,
    percentile,
    usage,
)

SCHEDULES = (("burst", 0), ("4ms", 4), ("8ms", 8), ("16ms", 16))
POINTER_MODES = ("native", "synth", "synth-async")


@contextlib.asynccontextmanager
async def session(
    app: Path,
    work: Path,
    name: str,
    *,
    headless: bool = True,
    extra_prefs: dict[str, object] | None = None,
    extra_xpis: list[Path] = (),
    extra_args: list[str] = (),
) -> AsyncIterator[tuple[DriverSocket, FixtureServer, Firefox]]:
    sock = DriverSocket()
    port = await sock.start()
    with FixtureServer() as server:
        profile = create_profile(
            work / f"profile-{name}",
            driver_port=port,
            downloads=work / f"downloads-{name}",
            extra_prefs={**(HEADLESS_INPUT_PREFS if headless else {}), **(extra_prefs or {})},
            extra_xpis=list(extra_xpis),
        )
        firefox = Firefox(app=app, profile=profile, headless=headless, log_path=work / f"{name}.log",
                          extra_args=list(extra_args))
        firefox.launch()
        try:
            await asyncio.wait_for(sock.connected.wait(), 90)
            yield sock, server, firefox
        finally:
            firefox.stop()
            await sock.stop()


async def fresh_page(sock: DriverSocket, server: FixtureServer, tab_id: int, path: str = "/input.html") -> None:
    await sock.call("navigate", tabId=tab_id, url=server.base_url + path)
    await asyncio.sleep(0.6)
    server.take("input")


async def collect(server: FixtureServer, settle: float = 0.8, timeout: float = 15.0) -> dict[str, Any]:
    await asyncio.sleep(settle)
    mark = time.time() * 1000
    reports: list[Any] = []
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        reports.extend(server.take("input"))
        if any(report.get("sentAt", 0) >= mark for report in reports):
            break
        await asyncio.sleep(0.05)
    lists = ("log", "frames", "mutations", "gaps")
    merged: dict[str, Any] = {key: [] for key in lists}
    for report in reports:
        for key in lists:
            merged[key].extend(report[key])
        merged.update({k: v for k, v in report.items() if k not in lists})
    return merged


def frame_alignment(events: list[dict[str, Any]], frames: list[float]) -> dict[str, Any]:
    frames = sorted(frames)
    if not frames or not events:
        return {}
    distances, per_frame = [], Counter()
    for event in events:
        now = event["handlerNow"]
        index = bisect.bisect_left(frames, now)
        neighbours = [frames[i] for i in (index - 1, index) if 0 <= i < len(frames)]
        distances.append(min(abs(now - frame) for frame in neighbours))
        per_frame[index] += 1
    intervals = [b - a for a, b in itertools.pairwise(frames)]
    return {
        "median_ms_from_nearest_frame": round(statistics.median(distances), 2),
        "share_within_1ms_of_frame": round(sum(d <= 1 for d in distances) / len(distances), 2),
        "max_events_per_frame": max(per_frame.values()),
        "frame_interval_ms": round(statistics.median(intervals), 2) if intervals else None,
    }


def pointer_summary(report: dict[str, Any], sent: int) -> dict[str, Any]:
    moves = [e for e in report["log"] if e["type"] == "pointermove"]
    coalesced = [e["coalesced"] for e in moves if e["coalesced"] is not None]
    return {
        "sent_moves": sent,
        "pointermove_events": len(moves),
        "trusted": all(e["trusted"] for e in moves) if moves else None,
        "coalesced_total": sum(coalesced),
        "coalesced_max": max(coalesced, default=None),
        "share_coalesced_gt1": round(sum(c > 1 for c in coalesced) / len(coalesced), 2) if coalesced else None,
        "movement_nonzero": any(e.get("mx") or e.get("my") for e in moves),
        **frame_alignment(moves, report["frames"]),
    }


def sequence(report: dict[str, Any], types: set[str] | None = None) -> list[str]:
    out = []
    for event in report["log"]:
        if types and event["type"] not in types:
            continue
        label = f"{event['type']}{'' if event['trusted'] else '(untrusted)'}"
        if not out or out[-1] != label:
            out.append(label)
    return out


async def run_input(app: Path, work: Path, headless: bool = True) -> dict[str, Any]:
    results: dict[str, Any] = {"headless": headless}
    async with session(app, work, "input", headless=headless) as (sock, server, _):
        opened = await sock.call("open", url=server.base_url + "/input.html")
        tab = opened["tabId"]
        await asyncio.sleep(0.6)
        server.take("input")
        pad = await sock.call("target", tabId=tab, ref=(await sock.call("find", tabId=tab, query="Pad"))[0]["ref"])
        left, top = pad["bounds"][0], pad["bounds"][1]
        moves = 40
        pointer: dict[str, Any] = {}
        for mode in POINTER_MODES:
            for label, spacing in SCHEDULES:
                await fresh_page(sock, server, tab)
                steps = [
                    {"type": "move", "x": left + 20 + 12 * i, "y": top + 20 + 5 * i, "delayMs": spacing}
                    for i in range(moves)
                ]
                await sock.call("mouse", tabId=tab, mode=mode, steps=steps)
                pointer[f"{mode}/{label}"] = pointer_summary(await collect(server), moves)
        results["pointer"] = pointer

        clicks: dict[str, Any] = {}
        for mode in POINTER_MODES:
            await fresh_page(sock, server, tab)
            ref = (await sock.call("find", tabId=tab, query="Press me"))[0]["ref"]
            await sock.call("click", tabId=tab, ref=ref, mode=mode)
            report = await collect(server)
            click = next((e for e in report["log"] if e["type"] == "click"), None)
            clicks[mode] = {
                "sequence": sequence(report, {"pointerdown", "mousedown", "focusin", "pointerup", "mouseup", "click"}),
                "all_trusted": all(e["trusted"] for e in report["log"]),
                "click_user_activation": click and click.get("userActivation"),
                "click_detail": click and click.get("detail"),
                "screen_minus_client": click and [click["sx"] - click["x"], click["sy"] - click["y"]],
                "pointer_type": next((e.get("pointerType") for e in report["log"] if e["type"] == "pointerdown"), None),
            }
        results["click"] = clicks

        await fresh_page(sock, server, tab)
        ref = (await sock.call("find", tabId=tab, query="Press me"))[0]["ref"]
        await sock.call("synthetic", tabId=tab, ref=ref)
        report = await collect(server)
        results["content_script_synthetic"] = {
            "events": len(report["log"]),
            "trusted": Counter(str(e["trusted"]) for e in report["log"]),
            "sequence": sequence(report),
            "traps_after": {k: v for k, v in report.get("traps", {}).items() if v},
        }

        keys: dict[str, Any] = {}
        for mode in ("tip", "native"):
            await fresh_page(sock, server, tab)
            ref = (await sock.call("find", tabId=tab, query="Name"))[0]["ref"]
            await sock.call("click", tabId=tab, ref=ref)
            await collect(server, 0.4)
            try:
                await sock.call("keys", tabId=tab, mode=mode, keys=list("hello"), delayMs=30, timeout=15)
                error = None
            except (RuntimeError, TimeoutError) as exc:
                error = str(exc)
            report = await collect(server)
            state = await sock.call("state", tabId=tab, ref=ref)
            keys[mode] = {
                "error": error,
                "value": state["value"],
                "sequence_first_key": sequence({"log": [e for e in report["log"] if e.get("key") in (None, "h") and e["type"] != "focusin"][:6]}),
                "all_trusted": all(e["trusted"] for e in report["log"]) if report["log"] else None,
                "events": Counter(e["type"] for e in report["log"]),
            }
        results["keys"] = keys

        wheel: dict[str, Any] = {}
        for mode in ("native", "synth"):
            await fresh_page(sock, server, tab)
            try:
                await sock.call("wheel", tabId=tab, mode=mode, x=left + 300, y=top + 150, deltaY=120, steps=5, delayMs=30, timeout=15)
                error = None
            except (RuntimeError, TimeoutError) as exc:
                error = str(exc)
            report = await collect(server)
            wheels = [e for e in report["log"] if e["type"] == "wheel"]
            wheel[mode] = {
                "error": error,
                "wheel_events": len(wheels),
                "trusted": all(e["trusted"] for e in wheels) if wheels else None,
                "delta_mode": sorted({e["deltaMode"] for e in wheels}),
                "delta_y": sorted({round(e["dy"], 1) for e in wheels}),
                "scrollY": report.get("scrollY"),
            }
        results["wheel"] = wheel

        await fresh_page(sock, server, tab)
        source = (await sock.call("find", tabId=tab, query="Drag source"))[0]["ref"]
        target = (await sock.call("find", tabId=tab, query="Drop target"))[0]["ref"]
        await sock.call("drag", tabId=tab, **{"from": source, "to": target})
        report = await collect(server, 1.5)
        results["drag"] = {
            "sequence": sequence(report, {"pointerdown", "dragstart", "dragenter", "dragover", "drop", "dragend", "pointerup", "mouseup", "pointercancel"}),
            "all_trusted": all(e["trusted"] for e in report["log"]),
        }
    return results


async def run_detect(app: Path, work: Path, name: str, *, with_driver: bool = True, headless: bool = True) -> dict[str, Any]:
    if not with_driver:
        sock = None
        with FixtureServer() as server:
            profile = create_profile(work / f"profile-{name}", driver_port=None, downloads=work / f"downloads-{name}")
            firefox = Firefox(app=app, profile=profile, headless=headless, log_path=work / f"{name}.log")
            firefox.launch(server.base_url + "/detect.html")
            try:
                reports = server.wait_for("detect", 120)
            finally:
                firefox.stop()
        return reports[0] if reports else {}
    async with session(app, work, name, headless=headless) as (sock, server, _):
        await sock.call("open", url=server.base_url + "/detect.html")
        reports = server.wait_for("detect", 120)
        detect = reports[0] if reports else {}
        opened = await sock.call("open", url=server.base_url + "/input.html")
        tab = opened["tabId"]
        await asyncio.sleep(0.8)
        baseline = await collect(server, 0.4)
        traps_before = dict(baseline.get("traps", {}))
        started = time.perf_counter()
        observation = await sock.call("observe", tabId=tab)
        found = await sock.call("find", tabId=tab, query="Name")
        await sock.call("target", tabId=tab, ref=found[0]["ref"])
        observe_ms = (time.perf_counter() - started) * 1000
        after = await collect(server, 0.8)
        await sock.call("type", tabId=tab, ref=found[0]["ref"], text="abc")
        typed = await collect(server, 0.8)
        detect["observation_side_effects"] = {
            "observe_round_trip_ms": round(observe_ms, 1),
            "observe_in_page_ms": round(observation["ms"], 2),
            "trap_calls_during_observe": {k: after["traps"][k] - traps_before.get(k, 0) for k in after.get("traps", {}) if after["traps"][k] != traps_before.get(k, 0)},
            "mutations_during_observe": after["mutations"],
            "mutations_during_type": [m for m in typed["mutations"] if m["target"] not in ("INPUT",)],
            "main_thread_gaps_over_20ms": after["gaps"],
            "extension_urls_visible": after.get("extensionUrls"),
            "webdriver": after.get("webdriver"),
            "untrusted_events_during_type": [e["type"] for e in typed["log"] if not e["trusted"]],
        }
        return detect


def diff_environment(left: dict[str, Any], right: dict[str, Any], prefix: str = "") -> list[str]:
    differences = []
    for key in sorted(set(left) | set(right)):
        if key in ("observation_side_effects", "stackSample"):
            continue
        a, b = left.get(key), right.get(key)
        if key in ("globals", "navigatorProps") and isinstance(a, list) and isinstance(b, list):
            only_a, only_b = sorted(set(a) - set(b)), sorted(set(b) - set(a))
            if only_a or only_b:
                differences.append(f"{prefix}{key}: only left {only_a[:20]}, only right {only_b[:20]}")
            continue
        if isinstance(a, dict) and isinstance(b, dict):
            differences.extend(diff_environment(a, b, f"{prefix}{key}."))
        elif a != b:
            differences.append(f"{prefix}{key}: {json.dumps(a)[:160]} != {json.dumps(b)[:160]}")
    return differences


async def run_parity(app: Path, work: Path, xpis: list[Path]) -> dict[str, Any]:
    results: dict[str, Any] = {}
    upload = (work / "upload-fixture.txt").resolve()
    upload.write_text("upload fixture\n")
    async with session(app, work, "parity", extra_xpis=xpis) as (sock, server, firefox):
        timings: dict[str, float] = {}

        async def timed(label: str, coro: Any) -> Any:
            started = time.perf_counter()
            result = await coro
            timings[label] = round((time.perf_counter() - started) * 1000, 1)
            return result

        opened = await timed("open+load", sock.call("open", url=server.base_url + "/input.html"))
        tab = opened["tabId"]
        await timed("navigate+load", sock.call("navigate", tabId=tab, url=server.base_url + "/input.html"))
        observation = await timed("observe", sock.call("observe", tabId=tab))
        results["observe_lines"] = observation["lines"]
        name = (await timed("find", sock.call("find", tabId=tab, query="Name")))[0]["ref"]
        results["bounds"] = await timed("bounds", sock.call("target", tabId=tab, ref=name))
        await timed("type", sock.call("type", tabId=tab, ref=name, text="filled"))
        results["fill_value"] = (await sock.call("state", tabId=tab, ref=name))["value"]
        notes = (await sock.call("find", tabId=tab, query="Notes"))[0]["ref"]
        await sock.call("click", tabId=tab, ref=notes)
        await sock.call("keys", tabId=tab, keys=list("x"))
        results["second_field_value"] = (await sock.call("state", tabId=tab, ref=notes))["value"]
        await timed("wheel", sock.call("wheel", tabId=tab, x=300, y=200, deltaY=120, steps=3))
        await asyncio.sleep(0.5)
        results["scrolled_report"] = (await collect(server, 0.4)).get("scrollY")
        await sock.call("navigate", tabId=tab, url=server.base_url + "/input.html")

        file_ref = (await sock.call("find", tabId=tab, query="Upload"))[0]["ref"]
        await sock.call("uploadFiles", paths=[str(upload)])
        await sock.call("click", tabId=tab, ref=file_ref)
        await asyncio.sleep(1.0)
        results["upload_files"] = (await sock.call("state", tabId=tab, ref=file_ref))["files"]
        results["picker_opened"] = await sock.call("uploadFiles", paths=[])
        await sock.call("click", tabId=tab, ref=file_ref)
        await asyncio.sleep(1.0)
        report = await collect(server, 0.4)
        results["unanswered_picker_events"] = [e["type"] for e in report["log"] if e["type"] in ("change", "cancel", "input")]

        await sock.call("navigate", tabId=tab, url=server.base_url + "/input.html")
        await sock.call("dialogPolicy", policy="dismiss")
        dialog_ref = (await sock.call("find", tabId=tab, query="Open dialog"))[0]["ref"]
        await sock.call("click", tabId=tab, ref=dialog_ref)
        await asyncio.sleep(1.5)
        results["dialogs_seen"] = await sock.call("dialogPolicy", policy="accept")
        report = await collect(server, 0.4)
        results["dialog_page_view"] = {"alertResult": report.get("alertResult"), "confirm": report.get("confirm")}

        link = (await sock.call("find", tabId=tab, query="Download report"))[0]["ref"]
        await sock.call("click", tabId=tab, ref=link)
        await asyncio.sleep(2.0)
        results["downloads"] = [
            {"state": d["state"], "file": Path(d["filename"]).name, "bytes": d["bytesReceived"]}
            for d in await sock.call("downloads")
        ]

        await sock.call("captureBodies", tabId=tab)
        await sock.call("navigate", tabId=tab, url=server.base_url + "/page/2")
        await asyncio.sleep(0.5)
        results["bodies"] = await sock.call("takeBodies")

        full = await timed("screenshot_full", sock.call("capture", tabId=tab, format="png"))
        region = await timed("screenshot_region", sock.call("capture", tabId=tab, format="jpeg", rect={"x": 0, "y": 0, "width": 400, "height": 300}))
        results["screenshots"] = {"full_png_bytes": full["bytes"], "region_jpeg_bytes": region["bytes"]}
        frames = []
        started = time.perf_counter()
        while time.perf_counter() - started < 3:
            await sock.call("capture", tabId=tab, format="jpeg", scale=0.5)
            frames.append(time.perf_counter())
        results["capture_fps_jpeg_half"] = round(len(frames) / 3, 1)

        second = await sock.call("open", url=server.base_url + "/page/0")
        private = await sock.call("open", url=server.base_url + "/page/1", incognito=True)
        results["windows"] = await sock.call("windows")
        results["private_observe_title"] = (await sock.call("observe", tabId=private["tabId"]))["title"]
        results["parallel_tabs_observe"] = [
            o["title"] for o in await asyncio.gather(*(sock.call("observe", tabId=t) for t in (tab, second["tabId"], private["tabId"])))
        ]
        results["process_info"] = await sock.call("processInfo")
        results["timings_ms"] = timings
        results["installed_xpis"] = sorted(p.name for p in (firefox.profile / "extensions").iterdir())
        results["fixture_requests_seen"] = sorted({r.split("?")[0] for r in server.requests})[:20]
    return results


async def measure_idle(pids_fn: Any, seconds: float = 10.0, settle: float = 4.0) -> float:
    await asyncio.sleep(settle)
    before = usage(pids_fn()).cpu_seconds
    await asyncio.sleep(seconds)
    after = usage(pids_fn()).cpu_seconds
    return round((after - before) / seconds * 100, 1)


async def run_bench(app: Path, work: Path, name: str, *, headless: bool, tab_counts: list[int], iterations: int,
                    window_size: tuple[int, int] = (1280, 800)) -> dict[str, Any]:
    results: dict[str, Any] = {"name": name, "headless": headless}
    launch_started = time.perf_counter()
    async with session(app, work, name, headless=headless) as (sock, server, firefox):
        connected = time.perf_counter()
        first = await sock.call("open", url=server.base_url + "/page/0", width=window_size[0], height=window_size[1])
        results["cold_start_ms"] = {
            "extension_connected": round((connected - launch_started) * 1000),
            "first_page_loaded": round((time.perf_counter() - launch_started) * 1000),
        }
        tabs = [first["tabId"]]
        scale: list[dict[str, Any]] = []
        for count in tab_counts:
            while len(tabs) < count:
                opened = await sock.call("open", url=server.base_url + f"/page/{len(tabs)}", width=window_size[0], height=window_size[1])
                tabs.append(opened["tabId"])
            idle = await measure_idle(firefox.pids)
            pids = firefox.pids()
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
        tab = tabs[0]
        await sock.call("navigate", tabId=tab, url=server.base_url + "/input.html")
        await asyncio.sleep(0.5)
        name_ref = (await sock.call("find", tabId=tab, query="Name"))[0]["ref"]
        commands = {
            "observe": lambda: sock.call("observe", tabId=tab),
            "find": lambda: sock.call("find", tabId=tab, query="Press me"),
            "click": lambda: sock.call("click", tabId=tab, ref=name_ref),
            "type_10_chars": lambda: sock.call("keys", tabId=tab, keys=list("abcdefghij")),
            "navigate": lambda: sock.call("navigate", tabId=tab, url=server.base_url + "/page/3"),
            "navigate_load_only": lambda: sock.call("navigate", tabId=tab, url=server.base_url + "/page/3", settle=False),
            "screenshot_jpeg": lambda: sock.call("capture", tabId=tab, format="jpeg"),
        }
        latency: dict[str, Any] = {}
        for label, command in commands.items():
            samples = []
            for _ in range(iterations):
                started = time.perf_counter()
                await command()
                samples.append((time.perf_counter() - started) * 1000)
                if label.startswith("navigate"):
                    await sock.call("navigate", tabId=tab, url=server.base_url + "/input.html")
                    name_ref = (await sock.call("find", tabId=tab, query="Name"))[0]["ref"]
            latency[label] = {"median_ms": round(statistics.median(samples), 1), "p95_ms": round(percentile(samples, 0.95), 1)}
        results["latency"] = latency
        results["process_info"] = await sock.call("processInfo")
    return results


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("experiment", choices=["input", "detect", "parity", "bench"])
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--baseline-app", type=Path)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--xpi", type=Path, action="append", default=[])
    parser.add_argument("--tabs", default="1,5,10,20")
    parser.add_argument("--iterations", type=int, default=30)
    args = parser.parse_args()
    args.work.mkdir(parents=True, exist_ok=True)
    if args.experiment == "input":
        result = asyncio.run(run_input(args.app, args.work))
    elif args.experiment == "detect":
        async def both() -> dict[str, Any]:
            driven = await run_detect(args.app, args.work, "detect-driven")
            stock = await run_detect(args.app, args.work, "detect-stock", with_driver=False)
            out: dict[str, Any] = {"driven": driven, "stock_same_build": stock,
                                   "diff_driven_vs_stock": diff_environment(driven, stock)}
            if args.baseline_app:
                release = await run_detect(args.baseline_app, args.work, "detect-release", with_driver=False)
                out["release"] = release
                out["diff_stock_vs_release"] = diff_environment(stock, release)
            return out
        result = asyncio.run(both())
    elif args.experiment == "parity":
        result = asyncio.run(run_parity(args.app, args.work, args.xpi))
    else:
        counts = [int(n) for n in args.tabs.split(",")]
        result = asyncio.run(run_bench(args.app, args.work, "bench-headless", headless=True, tab_counts=counts, iterations=args.iterations))
    args.out.write_text(json.dumps(result, indent=2, default=str))
    print(json.dumps(result, indent=2, default=str)[:6000])


if __name__ == "__main__":
    main()
