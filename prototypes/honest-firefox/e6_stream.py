from __future__ import annotations

import argparse
import asyncio
import contextlib
import io
import itertools
import json
import random
import resource
import statistics
import struct
import time
from collections import Counter
from collections.abc import AsyncIterator, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from e6_patches import Identity, identity_from_reference
from honest import (
    DriverSocket,
    Firefox,
    FixtureServer,
    create_profile,
    percentile,
    process_tree,
    usage,
)
from PIL import Image

REPORT = "e6stream"
HEADER = struct.Struct("<6d")
PROBE_CSS = 80
PAD_CENTER = (550, 400)
CLICK = [
    {"type": "move", "x": PAD_CENTER[0] - 40, "y": PAD_CENTER[1] - 20, "delayMs": 16},
    {"type": "move", "x": PAD_CENTER[0], "y": PAD_CENTER[1], "delayMs": 16},
    {"type": "down", "x": PAD_CENTER[0], "y": PAD_CENTER[1], "delayMs": 30},
    {"type": "up", "x": PAD_CENTER[0], "y": PAD_CENTER[1]},
]
WARMUP_ATTEMPTS = 5
LAUNCH_ATTEMPTS = 4
METHODS = ("snapshot", "widget", "captureTab")


class InputNeverArrived(RuntimeError):
    pass


@dataclass
class Frame:
    arrived: float
    sequence: int
    width: int
    height: int
    capture_ms: float
    encode_ms: float
    loop_ms: float
    size: int
    lit: bool


@dataclass
class Viewer:
    css_width: float
    css_height: float
    frames: list[Frame] = field(default_factory=list)
    flipped: asyncio.Event = field(default_factory=asyncio.Event)
    want_lit: bool | None = None

    def receive(self, payload: bytes, arrived: float) -> None:
        sequence, width, height, capture_ms, encode_ms, loop_ms = HEADER.unpack_from(
            payload
        )
        jpeg = payload[HEADER.size :]
        image = Image.open(io.BytesIO(jpeg))
        image.draft("L", (image.width // 8, image.height // 8))
        image = image.convert("L")
        x = int(PROBE_CSS / self.css_width * image.width)
        y = int(PROBE_CSS / self.css_height * image.height)
        lit = image.getpixel((x, y)) > 128
        self.frames.append(
            Frame(
                arrived,
                int(sequence),
                int(width) or image.width * 8,
                int(height) or image.height * 8,
                capture_ms,
                encode_ms,
                loop_ms,
                len(jpeg),
                lit,
            )
        )
        if self.want_lit is not None and lit == self.want_lit:
            self.flipped.set()


@contextlib.asynccontextmanager
async def stream_session(
    app: Path, work: Path, name: str, *, env: dict[str, str], prefs: dict[str, object]
) -> AsyncIterator[tuple[DriverSocket, FixtureServer, Firefox]]:
    sock = DriverSocket()
    port = await sock.start()
    with FixtureServer() as server:
        profile = create_profile(
            work / f"profile-{name}",
            driver_port=port,
            downloads=work / f"downloads-{name}",
            extra_prefs=prefs,
        )
        firefox = Firefox(
            app=app,
            profile=profile,
            headless=True,
            log_path=work / f"{name}.log",
            env=env,
        )
        firefox.launch()
        try:
            await asyncio.wait_for(sock.connected.wait(), 90)
            yield sock, server, firefox
        finally:
            firefox.stop()
            await sock.stop()


def summary(values: list[float]) -> dict[str, float] | None:
    if not values:
        return None
    return {
        "n": len(values),
        "median": round(statistics.median(values), 2),
        "p95": round(percentile(values, 0.95), 2),
        "max": round(max(values), 2),
    }


def page_window(
    reports: list[dict[str, Any]], start: float, end: float
) -> dict[str, Any]:
    def inside(rows: list[Any]) -> list[Any]:
        return [row for row in rows if start <= row[0] < end]

    raf = sorted(t for report in reports for t in report["raf"] if start <= t < end)
    ticks = inside([row for report in reports for row in report["ticks"]])
    tasks = inside([row for report in reports for row in report["tasks"]])
    events = inside([row for report in reports for row in report["events"]])
    observed = inside([row for report in reports for row in report["observed"]])
    seconds = (end - start) / 1000
    return {
        "raf_hz": round(len(raf) / seconds, 1),
        "raf_interval_ms": summary([b - a for a, b in itertools.pairwise(raf)]),
        "timer_lateness_ms": summary([row[1] for row in ticks]),
        "longtasks": len(tasks),
        "longtask_ms": round(sum(row[1] for row in tasks), 1),
        "events": dict(Counter(row[1] for row in events)),
        "observers": dict(Counter(row[1] for row in observed)),
    }


def cpu_percent(firefox: Firefox, seconds: float, before: float) -> float:
    after = usage(process_tree(firefox.process.pid)).cpu_seconds
    return round((after - before) / seconds * 100, 1)


def self_cpu() -> float:
    own = resource.getrusage(resource.RUSAGE_SELF)
    return own.ru_utime + own.ru_stime


async def measure_method(
    app: Path,
    work: Path,
    identity: Identity,
    method: str,
    *,
    run: int,
    quiet_s: float,
    stream_s: float,
    clicks: int,
    interval_ms: float,
    quality: int,
    scale: float,
    extra_prefs: dict[str, object],
) -> dict[str, Any]:
    name = f"stream-{method}-{run}"
    prefs = {**identity.prefs(), **extra_prefs}
    async with stream_session(
        app, work, name, env=identity.environment(), prefs=prefs
    ) as (sock, server, firefox):
        opened = await sock.call(
            "open",
            url=server.base_url + "/e6-stream.html",
            width=identity.window_width,
            height=identity.window_height,
            left=identity.window_left,
            top=identity.window_top,
        )
        tab = opened["tabId"]
        first: list[dict[str, Any]] = []
        warmups = 0
        while warmups < WARMUP_ATTEMPTS and not any(
            report["downs"] for report in first
        ):
            warmups += 1
            await sock.call("activate", tabId=tab)
            await sock.call("mouse", tabId=tab, steps=CLICK)
            await asyncio.sleep(1)
            first.extend(server.wait_for(REPORT))
        if not any(report["downs"] for report in first):
            raise InputNeverArrived(name)
        state = first[-1]["state"]
        viewer = Viewer(state["innerWidth"], state["innerHeight"])
        reports: list[dict[str, Any]] = []
        width = round(state["innerWidth"] * scale)
        result: dict[str, Any] = {
            "method": method,
            "run": run,
            "warmup_clicks": warmups,
            "width": width,
            "quality": quality,
            "interval_ms": interval_ms,
            "prefs": prefs,
            "longtask_supported": first[-1]["longtask"],
            "state_before": state,
        }

        idle_start = time.time() * 1000
        cpu_before = usage(process_tree(firefox.process.pid)).cpu_seconds
        await asyncio.sleep(quiet_s)
        result["cpu_idle_percent"] = cpu_percent(firefox, quiet_s, cpu_before)
        idle_end = time.time() * 1000

        sock.on_binary = viewer.receive
        await sock.call(
            "streamStart",
            tabId=tab,
            capture=method,
            width=width,
            quality=quality,
            intervalMs=interval_ms,
        )
        await asyncio.sleep(1)
        viewer.frames.clear()
        stream_start = time.time() * 1000
        cpu_before = usage(process_tree(firefox.process.pid)).cpu_seconds
        own_before = self_cpu()
        await asyncio.sleep(stream_s)
        result["cpu_stream_percent"] = cpu_percent(firefox, stream_s, cpu_before)
        result["viewer_cpu_percent"] = round(
            (self_cpu() - own_before) / stream_s * 100, 1
        )
        stream_end = time.time() * 1000
        quiet_frames = list(viewer.frames)

        latencies, down_to_frame = [], []
        arrivals: list[float | None] = []
        misses = 0
        epoch_offset = time.time() * 1000 - time.perf_counter() * 1000
        for _ in range(clicks):
            lit = not viewer.frames[-1].lit
            viewer.want_lit = lit
            viewer.flipped.clear()
            sent = time.perf_counter()
            await sock.call("mouse", tabId=tab, steps=CLICK)
            try:
                await asyncio.wait_for(viewer.flipped.wait(), 2)
                arrival = next(
                    frame.arrived
                    for frame in viewer.frames
                    if frame.arrived >= sent and frame.lit == lit
                )
                latencies.append((arrival - sent) * 1000)
                arrivals.append(arrival * 1000 + epoch_offset)
            except TimeoutError:
                misses += 1
                arrivals.append(None)
            await asyncio.sleep(random.uniform(0.3, 0.5))
        viewer.want_lit = None
        stopped = await sock.call("streamStop", tabId=tab)
        sock.on_binary = None
        await asyncio.sleep(1)
        reports.extend(first)
        reports.extend(server.take(REPORT))
        reports.extend(server.wait_for(REPORT, 2))

        downs = sorted(
            row[0]
            for report in reports
            for row in report["downs"]
            if row[0] >= stream_end
        )
        if len(downs) == len(arrivals):
            down_to_frame = [
                arrival - down
                for arrival, down in zip(arrivals, downs)
                if arrival is not None
            ]
        result["page_downs"] = len(downs)

        seconds = (
            (quiet_frames[-1].arrived - quiet_frames[0].arrived)
            if len(quiet_frames) > 1
            else 0
        )
        gaps = [
            (b.arrived - a.arrived) * 1000 for a, b in itertools.pairwise(quiet_frames)
        ]
        result.update(
            {
                "fps": round((len(quiet_frames) - 1) / seconds, 1) if seconds else 0,
                "frame_gap_ms": summary(gaps),
                "capture_ms": summary([frame.capture_ms for frame in quiet_frames]),
                "encode_ms": summary([frame.encode_ms for frame in quiet_frames]),
                "loop_ms": summary([frame.loop_ms for frame in quiet_frames]),
                "frame_bytes": summary([float(frame.size) for frame in quiet_frames]),
                "frame_size": [quiet_frames[0].width, quiet_frames[0].height]
                if quiet_frames
                else None,
                "latency_ms": summary(latencies),
                "down_to_frame_ms": summary(down_to_frame),
                "latency_misses": misses,
                "stream": stopped,
                "page_idle": page_window(reports, idle_start, idle_end),
                "page_stream": page_window(reports, stream_start, stream_end),
                "state_after": reports[-1]["state"],
            }
        )
        return result


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="e6_stream")
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--method", choices=METHODS, action="append")
    parser.add_argument("--runs", type=int, default=1)
    parser.add_argument("--quiet", type=float, default=6.0)
    parser.add_argument("--stream", type=float, default=10.0)
    parser.add_argument("--clicks", type=int, default=20)
    parser.add_argument("--interval", type=float, default=0.0)
    parser.add_argument("--quality", type=int, default=70)
    parser.add_argument("--scale", type=float, default=1.0)
    parser.add_argument(
        "--pref", action="append", nargs=2, metavar=("NAME", "JSON"), default=[]
    )
    return parser.parse_args(argv)


async def run_all(arguments: argparse.Namespace) -> list[dict[str, Any]]:
    identity = identity_from_reference(arguments.reference)
    results = []
    for run in range(arguments.runs):
        for method in arguments.method or METHODS:
            for launch in range(LAUNCH_ATTEMPTS):
                try:
                    result = await measure_method(
                        arguments.app,
                        arguments.work,
                        identity,
                        method,
                        run=run,
                        quiet_s=arguments.quiet,
                        stream_s=arguments.stream,
                        clicks=arguments.clicks,
                        interval_ms=arguments.interval,
                        quality=arguments.quality,
                        scale=arguments.scale,
                        extra_prefs={
                            name: json.loads(value) for name, value in arguments.pref
                        },
                    )
                except InputNeverArrived:
                    continue
                result["failed_launches"] = launch
                results.append(result)
                print(json.dumps(result, default=str), flush=True)
                break
    return results


def main(argv: Sequence[str] | None = None) -> int:
    import sys

    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    arguments.work.mkdir(parents=True, exist_ok=True)
    results = asyncio.run(run_all(arguments))
    arguments.out.write_text(json.dumps(results, indent=2, default=str))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
