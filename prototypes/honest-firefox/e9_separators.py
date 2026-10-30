from __future__ import annotations

import argparse
import itertools
import json
import statistics
import sys
from collections import Counter
from collections.abc import Sequence
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(ROOT)]

from benchmark.input.traces import load_record, sapimouse_intervals

MOVE_GAP_CEILING_MS = 100.0


def _rows(value: object) -> list[Any]:
    if value is None:
        return []
    assert isinstance(value, list)
    return value


def _quartiles(values: Sequence[float]) -> list[float] | None:
    if len(values) < 5:
        return None
    return [round(value, 2) for value in statistics.quantiles(values, n=4)]


def _fractional_share(values: Sequence[float]) -> float | None:
    if not values:
        return None
    return round(sum(1 for value in values if value != int(value)) / len(values), 4)


def engine_signals(directory: Path) -> dict[str, object]:
    move_gaps: list[float] = []
    coalesced: Counter[int] = Counter()
    coalesced_gaps: list[float] = []
    frame_gaps: list[float] = []
    phases: list[float] = []
    moves_per_frame: Counter[int] = Counter()
    raw_updates = 0
    moves = 0
    offsets: Counter[tuple[float, float]] = Counter()
    pointer_types: Counter[str] = Counter()
    sources: Counter[int] = Counter()
    pressure_down: Counter[float] = Counter()
    buttons_down: Counter[int] = Counter()
    pressure_move: Counter[float] = Counter()
    widths: Counter[tuple[float, float]] = Counter()
    trusted: Counter[int] = Counter()
    pointer_stamps: list[float] = []
    key_stamps: list[float] = []
    frame_stamps: list[float] = []
    wheel: Counter[tuple[int, float]] = Counter()
    device_frames: list[float] = []
    runs = 0
    for path in sorted(directory.glob("*/*Z.json")):
        record = load_record(path)
        runs += 1
        frames = [float(value) for value in _rows(record["frames"])]
        frame_stamps.extend(frames)
        frame_gaps.extend(b - a for a, b in itertools.pairwise(frames))
        device = record["device"]
        assert isinstance(device, dict)
        device_frames.append(float(device["frames"]["medianMs"]))
        pointer = record["pointer"]
        assert isinstance(pointer, list)
        coalesced_lists = {
            index: items for index, items in _rows(record.get("coalesced"))
        }
        previous_move: float | None = None
        frame_index = 0
        per_frame: Counter[int] = Counter()
        for index, row in enumerate(pointer):
            trusted[row[11]] += 1
            pointer_stamps.append(float(row[1]))
            if row[15] != "targets":
                previous_move = None
                continue
            offsets[(row[12], row[13])] += 1
            pointer_types[row[9]] += 1
            sources[row[10]] += 1
            if row[0] == "pointermove":
                moves += 1
                coalesced[min(int(row[5]), 9)] += 1
                pressure_move[row[6]] += 1
                widths[(row[7], row[8])] += 1
                if (
                    previous_move is not None
                    and 0 < row[1] - previous_move < MOVE_GAP_CEILING_MS
                ):
                    move_gaps.append(row[1] - previous_move)
                previous_move = row[1]
                items = coalesced_lists.get(index)
                if items:
                    coalesced_gaps.extend(
                        b[0] - a[0] for a, b in itertools.pairwise(items) if b[0] > a[0]
                    )
                while (
                    frame_index + 1 < len(frames) and frames[frame_index + 1] <= row[1]
                ):
                    frame_index += 1
                if frames and frames[frame_index] <= row[1]:
                    phases.append(row[1] - frames[frame_index])
                    per_frame[frame_index] += 1
            elif row[0] == "pointerrawupdate":
                raw_updates += 1
            elif row[0] == "pointerdown":
                pressure_down[row[6]] += 1
                buttons_down[row[4]] += 1
        moves_per_frame.update(min(count, 9) for count in per_frame.values())
        for entry in _rows(record.get("wheel")):
            wheel[(int(entry[4]), abs(float(entry[2])))] += 1
        key_stamps.extend(float(row[1]) for row in _rows(record["keys"]))
    return {
        "runs": runs,
        "pointermoves": moves,
        "move_interval_ms_quartiles": _quartiles(move_gaps),
        "coalesced_per_move": dict(sorted(coalesced.items())),
        "coalesced_gt1_share": round(
            sum(count for size, count in coalesced.items() if size > 1) / moves, 3
        )
        if moves
        else None,
        "coalesced_sample_interval_ms_quartiles": _quartiles(coalesced_gaps),
        "pointerrawupdate_per_move": round(raw_updates / moves, 3) if moves else None,
        "raf_interval_ms_quartiles": _quartiles(frame_gaps),
        "device_raf_median_ms_per_run": device_frames,
        "move_after_frame_ms_quartiles": _quartiles(phases),
        "moves_per_frame": dict(sorted(moves_per_frame.items())),
        "screen_minus_client": [[*key, count] for key, count in offsets.most_common(3)],
        "pointer_type": dict(pointer_types),
        "moz_input_source": dict(sources),
        "pressure_on_down": dict(pressure_down.most_common(3)),
        "buttons_on_down": dict(buttons_down.most_common(3)),
        "pressure_on_move": dict(pressure_move.most_common(3)),
        "width_height_on_move": [[*key, count] for key, count in widths.most_common(2)],
        "trusted": dict(trusted),
        "timestamp_fractional_share": {
            "pointer": _fractional_share(pointer_stamps),
            "keys": _fractional_share(key_stamps),
            "raf": _fractional_share(frame_stamps),
        },
        "wheel_mode_delta_top": [[*key, count] for key, count in wheel.most_common(3)],
    }


def sapimouse_rates(root: Path) -> dict[str, object]:
    medians = sorted(sapimouse_intervals(root).values())
    buckets = Counter(
        "<=9 ms"
        if value <= 9
        else "9-13 ms"
        if value <= 13
        else "13-20 ms"
        if value <= 20
        else ">20 ms"
        for value in medians
    )
    return {
        "sessions": len(medians),
        "session_median_interval_ms_quartiles": _quartiles(medians),
        "buckets": dict(buckets),
    }


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="e9_separators")
    parser.add_argument(
        "--engine", action="append", nargs=2, metavar=("NAME", "DIR"), default=[]
    )
    parser.add_argument("--sapimouse", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    report: dict[str, object] = {
        name: engine_signals(Path(directory)) for name, directory in arguments.engine
    }
    if arguments.sapimouse:
        report["sapimouse"] = sapimouse_rates(arguments.sapimouse)
    arguments.output.write_text(json.dumps(report, indent=2))
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
