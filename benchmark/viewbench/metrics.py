from __future__ import annotations

import base64
import bisect
import math
import statistics
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from itertools import pairwise
from typing import Any, Final

from benchmark.viewbench import strips

STALL_MS: Final = 100.0
PICTURE_AGE_STEP_MS: Final = 20.0
PAN_SLOP_PX: Final = 10.0
SETTLE_STABLE_MS: Final = 500.0


def quantile(values: Sequence[float], q: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return math.nan
    position = q * (len(ordered) - 1)
    low = math.floor(position)
    high = math.ceil(position)
    return ordered[low] + (ordered[high] - ordered[low]) * (position - low)


def summary(values: Iterable[float | None]) -> dict[str, float | int | None]:
    kept = [float(v) for v in values if v is not None and math.isfinite(v)]
    if not kept:
        return {"p50": None, "p95": None, "max": None, "n": 0}
    return {
        "p50": round(quantile(kept, 0.5), 2),
        "p95": round(quantile(kept, 0.95), 2),
        "max": round(max(kept), 2),
        "n": len(kept),
    }


@dataclass(frozen=True)
class Frame:
    shown: float
    received: float | None
    rtp: int | None
    clock: int | None
    scroll: int | None
    event: int | None
    width: int
    height: int
    stage: tuple[float, float] | None = None

    @property
    def unmapped(self) -> bool:
        return self.stage is not None and self.stage == (0.0, 0.0)

    @property
    def mismapped(self) -> bool:
        return (
            self.stage is not None
            and not self.unmapped
            and (round(self.stage[0]), round(self.stage[1]))
            != (self.width, self.height)
        )


def stage_of(record: Mapping[str, Any]) -> tuple[float, float] | None:
    width, height = record.get("sw"), record.get("sh")
    if not isinstance(width, (int, float)) or not isinstance(height, (int, float)):
        return None
    return float(width), float(height)


def decode_levels(encoded: str | None, rows: int, cells: int) -> list[int | None]:
    if not encoded:
        return [None] * rows
    levels = base64.b64decode(encoded)
    if len(levels) != rows * cells:
        return [None] * rows
    return [
        strips.decode(list(levels[row * cells : (row + 1) * cells]))
        for row in range(rows)
    ]


def decode_frames(
    records: Sequence[Mapping[str, Any]], rows: int = 3, cells: int = strips.CELLS
) -> list[Frame]:
    frames: list[Frame] = []
    for record in records:
        clock, scroll, event = decode_levels(record.get("lv"), rows, cells)
        frames.append(
            Frame(
                float(record["shown"]),
                record.get("received"),
                record.get("rtp"),
                clock,
                scroll,
                event,
                int(record.get("w") or 0),
                int(record.get("h") or 0),
                stage_of(record),
            )
        )
    frames.sort(key=lambda frame: frame.shown)
    return frames


def wrapped_ms(later: float, clock: int) -> float:
    delta = strips.clock_delta_ms(later, clock)
    return delta - strips.MODULUS if delta > strips.MODULUS / 2 else delta


def glass_to_glass(frames: Sequence[Frame]) -> list[float]:
    return [
        wrapped_ms(frame.shown, frame.clock)
        for frame in frames
        if frame.clock is not None
    ]


def picture_age(frames: Sequence[Frame], start: float, end: float) -> list[float]:
    dated = [frame for frame in frames if frame.clock is not None]
    times = [frame.shown for frame in dated]
    ages: list[float] = []
    at = start
    while at <= end:
        index = bisect.bisect_right(times, at) - 1
        if index >= 0 and (clock := dated[index].clock) is not None:
            ages.append(wrapped_ms(dated[index].shown, clock) + at - dated[index].shown)
        at += PICTURE_AGE_STEP_MS
    return ages


def first_frame_after(
    frames: Sequence[Frame], at: float, test: Callable[[Frame], bool]
) -> Frame | None:
    start = bisect.bisect_left([frame.shown for frame in frames], at)
    for frame in frames[start:]:
        if test(frame):
            return frame
    return None


def intervals(frames: Sequence[Frame], start: float, end: float) -> list[float]:
    times = [frame.shown for frame in frames if start <= frame.shown <= end]
    return [b - a for a, b in pairwise(times)]


def video_window(frames: Sequence[Frame], start: float, end: float) -> dict[str, Any]:
    gaps = intervals(frames, start, end)
    shown = [frame for frame in frames if start <= frame.shown <= end]
    seconds = max((end - start) / 1000, 1e-9)
    return {
        "presented_fps": round(len(shown) / seconds, 2),
        "frame_interval_ms": summary(gaps),
        "stalls_over_100ms": sum(gap > STALL_MS for gap in gaps),
        "longest_gap_ms": round(max(gaps), 1) if gaps else None,
    }


def stat_deltas(
    samples: Sequence[Mapping[str, Any]], start: float, end: float
) -> dict[str, Any]:
    window = [s for s in samples if start <= s["t"] <= end and s.get("video")]
    if len(window) < 2:
        return {}
    first, last = window[0]["video"], window[-1]["video"]
    span = (window[-1]["t"] - window[0]["t"]) / 1000

    def delta(name: str) -> float | None:
        a, b = first.get(name), last.get(name)
        return None if a is None or b is None else b - a

    emitted = delta("jitter_buffer_emitted")
    decoded = delta("decoded")
    buffer = delta("jitter_buffer_delay")
    decode_time = delta("decode_time")
    received_bytes = delta("bytes")
    rtts = [
        s["pair"]["rtt"] * 1000
        for s in window
        if s.get("pair") and s["pair"].get("rtt") is not None
    ]
    bitrates = []
    for a, b in pairwise(window):
        if (
            a["video"].get("bytes") is not None
            and b["video"].get("bytes") is not None
            and b["t"] > a["t"]
        ):
            bitrates.append(
                (b["video"]["bytes"] - a["video"]["bytes"]) * 8 / (b["t"] - a["t"])
            )
    return {
        "jitter_buffer_ms_per_frame": round(buffer / emitted * 1000, 2)
        if emitted and buffer is not None
        else None,
        "decode_ms_per_frame": round(decode_time / decoded * 1000, 2)
        if decoded and decode_time is not None
        else None,
        "received_kbps": round(received_bytes * 8 / span / 1000, 1)
        if received_bytes is not None and span
        else None,
        "received_kbps_500ms": summary(bitrates),
        "decoded_fps": round(decoded / span, 2)
        if decoded is not None and span
        else None,
        "frames_dropped": delta("dropped"),
        "freezes": delta("freezes"),
        "freeze_seconds": delta("freeze_duration"),
        "nack": delta("nack"),
        "pli": delta("pli"),
        "packets_lost": delta("lost"),
        "keyframes": delta("keyframes"),
        "encoded_resolution": f"{last.get('width')}x{last.get('height')}",
        "decoder": last.get("decoder"),
        "rtt_ms": summary(rtts),
    }


def clock_offsets(offsets: Sequence[tuple[float, float]]) -> float:
    return statistics.median(offset for _, offset in offsets) if offsets else 0.0
