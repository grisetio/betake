from __future__ import annotations

import itertools
import statistics
from collections import Counter
from collections.abc import Mapping
from typing import Final

from benchmark.input.traces import capture_hops, capture_windows

DEVICE_KEYS: Final = (
    "browser",
    "screen",
    "window",
    "frames",
    "webgl",
    "webgpu",
    "audio",
    "intl",
    "navigator",
    "fonts",
    "media",
    "events",
)
KEY_KINDS: Final = frozenset({"char", "miss", "shift", "backspace", "other", "key"})


def problems(record: Mapping[str, object]) -> list[str]:
    found: list[str] = []
    device = record.get("device")
    if not isinstance(device, dict):
        return ["no device values"]
    found += [f"device value {key} missing" for key in DEVICE_KEYS if key not in device]
    rounds = record.get("rounds")
    if not isinstance(rounds, list) or not rounds:
        found.append("no pointer round")
    targets = record.get("targets")
    if not isinstance(targets, list) or not any(
        entry.get("hitAt") is not None for entry in targets
    ):
        found.append("no target was hit")
    frames = record.get("frames")
    if not isinstance(frames, list) or len(frames) < 10:
        found.append("no frame timeline")
    keys = record.get("keys")
    if not isinstance(keys, list) or not keys:
        found.append("no key timings")
    else:
        for row in keys:
            if len(row) != 7 or row[0] not in {"down", "up"} or row[4] not in KEY_KINDS:
                found.append("a key row has an unexpected shape")
                break
            if any(
                isinstance(value, str) and value not in {"down", "up", *KEY_KINDS}
                for value in row
            ):
                found.append("a key row carries text")
                break
    if not isinstance(record.get("wheel"), list) or not record.get("scroll"):
        found.append("no scroll section")
    return found


def summarise(record: Mapping[str, object]) -> dict[str, object]:
    pointer = record.get("pointer")
    assert isinstance(pointer, list)
    moves = [row for row in pointer if row[0] == "pointermove" and row[15] == "targets"]
    by_round: dict[int, list[list[object]]] = {}
    for row in moves:
        by_round.setdefault(int(row[16]), []).append(row)
    rounds = record.get("rounds")
    assert isinstance(rounds, list)
    devices = {entry["index"]: entry.get("device") for entry in rounds}
    per_round = {}
    for index, rows in by_round.items():
        gaps = [
            float(b[1]) - float(a[1])
            for a, b in itertools.pairwise(rows)
            if 0 < float(b[1]) - float(a[1]) < 100
        ]
        per_round[str(devices.get(index, index))] = {
            "moves": len(rows),
            "coalesced_gt1_share": round(
                sum(1 for row in rows if int(row[5]) > 1) / len(rows), 3
            ),
            "move_interval_median_ms": round(statistics.median(gaps), 2)
            if gaps
            else None,
            "pointer_types": dict(Counter(str(row[9]) for row in rows)),
        }
    device = record.get("device")
    assert isinstance(device, dict)
    wheel = record.get("wheel")
    assert isinstance(wheel, list)
    received = record.get("received")
    browser = device["browser"]
    return {
        "user_agent": browser["userAgent"],
        "user_agent_header": received.get("userAgentHeader")
        if isinstance(received, dict)
        else None,
        "gecko_version": browser["geckoVersion"],
        "frame_interval_ms": device["frames"],
        "screen": device["screen"],
        "device_pixel_ratio": device["window"]["devicePixelRatio"],
        "rounds": per_round,
        "hops": sum(1 for _ in capture_hops(dict(record), "reference", "summary")),
        "key_windows": sum(
            1 for _ in capture_windows(dict(record), "reference", "summary")
        ),
        "wheel_events": len(wheel),
        "wheel_delta_modes": dict(Counter(int(entry[4]) for entry in wheel)),
    }
