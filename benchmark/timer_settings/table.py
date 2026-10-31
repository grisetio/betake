from __future__ import annotations

import argparse
import json
import math
import statistics
import sys
from collections import defaultdict
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from benchmark.timer_settings.timing import callback_timing

PROBE_COLUMNS = (
    ("kqueue p50", "probe.waits.kqueue.median"),
    ("kqueue p95", "probe.waits.kqueue.p95"),
    ("kqueue max", "probe.waits.kqueue.max"),
    ("condvar p50", "probe.waits.condvar.median"),
    ("condvar max", "probe.waits.condvar.max"),
    ("run loop p50", "probe.waits.runloop.median"),
    ("run loop max", "probe.waits.runloop.max"),
    ("strict dispatch p50", "probe.waits.dispatch-strict.median"),
    ("time-constraint p50", "probe.waits.realtime.median"),
    ("load", "load_start"),
)
CADENCE_COLUMNS = (
    ("rAF p50", "summary.idle_raf.median"),
    ("rAF p95", "summary.idle_raf.p95"),
    ("rAF ±1 ms", "summary.idle_raf.near_120hz"),
    ("callback p50", "callback.interval.median"),
    ("callback p95", "callback.interval.p95"),
    ("callback ±1 ms", "callback.interval.near_120hz"),
    ("late p50", "callback.lateness.median"),
    ("late p95", "callback.lateness.p95"),
    ("moves", "summary.input.pointermove"),
    ("1/frame", "summary.input.moves_per_frame.1"),
    ("coal>1", "summary.input.coalesced_over_one"),
    ("rAF moving", "summary.input.raf_during_input.median"),
    ("plan ms", "sender.plan_wall_ms"),
    ("timer10 p50", "summary.timer.median"),
    ("load", "load_start"),
)
CPU_COLUMNS = (
    ("idle CPU %", "idle_cpu"),
    ("animating CPU %", "animate_cpu"),
    ("animating rAF p50", "animate_report.median"),
    ("load", "load_start"),
)
COLUMNS = {"probe": PROBE_COLUMNS, "cadence": CADENCE_COLUMNS, "cpu": CPU_COLUMNS}


def dig(record: dict[str, Any], dotted: str) -> Any:
    value: Any = record
    for part in dotted.split("."):
        if not isinstance(value, dict):
            return None
        value = value.get(part)
    return value


SHARE_SUFFIXES = ("near_120hz", "moves_per_frame.1", "coalesced_over_one")


def number(value: float, share: bool) -> str:
    if share:
        return f"{100 * value:.3g}%"
    return f"{value:.0f}" if abs(value) >= 1000 else f"{value:.3g}"


def fmt(values: list[float], share: bool = False) -> str:
    if not values:
        return "—"
    middle = number(statistics.median(values), share)
    if len(values) == 1 or min(values) == max(values):
        return middle
    return f"{middle} ({number(min(values), share)}–{number(max(values), share)})"


def usable(record: dict[str, Any], max_load: float | None = None) -> bool:
    loaded = (
        max_load is not None
        and max(record.get("load_start", 0.0), record.get("load_end", 0.0)) > max_load
    )
    return bool(record.get("valid")) and "error" not in record and not loaded


def enrich(record: dict[str, Any]) -> dict[str, Any]:
    if "report" in record:
        record["callback"] = callback_timing(record["report"])
    return record


def table(
    records: list[dict[str, Any]],
    scenario: str,
    labels: Sequence[str] = (),
    max_load: float | None = None,
) -> str:
    columns = COLUMNS[scenario]
    grouped: dict[str, list[dict[str, Any]]] = defaultdict(list)
    discarded: dict[str, int] = defaultdict(int)
    for record in records:
        if record.get("scenario") != scenario:
            continue
        if usable(record, max_load):
            grouped[record["label"]].append(enrich(record))
        else:
            discarded[record["label"]] += 1
    order = list(labels) or list(grouped)
    lines = [
        "| Config | Runs | " + " | ".join(name for name, _ in columns) + " |",
        "| --- " * (len(columns) + 2) + "|",
    ]
    for label in order:
        runs = grouped.get(label, [])
        if not runs:
            continue
        cells = []
        for _, path in columns:
            values = [
                float(v)
                for r in runs
                if isinstance(v := dig(r, path), (int, float)) and not math.isnan(v)
            ]
            cells.append(fmt(values, path.endswith(SHARE_SUFFIXES)))
        count = f"{len(runs)}" + (
            f" (+{discarded[label]} discarded)" if discarded[label] else ""
        )
        lines.append(f"| {label} | {count} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def load(directories: Sequence[Path]) -> list[dict[str, Any]]:
    return [
        json.loads(path.read_text())
        for directory in directories
        for path in sorted(directory.glob("*.json"))
    ]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.timer_settings.table")
    parser.add_argument("directory", type=Path, nargs="+")
    parser.add_argument("--scenario", default="cadence", choices=tuple(COLUMNS))
    parser.add_argument("--label", action="append", default=[])
    parser.add_argument("--max-load", type=float)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    records = load(arguments.directory)
    print(table(records, arguments.scenario, arguments.label, arguments.max_load))
    for record in records:
        if not usable(record, arguments.max_load):
            print(
                f"unused {record['label']} {record['scenario']} r{record['round']}:"
                f" valid={record.get('valid')} error={record.get('error')}"
                f" load={record.get('load_start')}/{record.get('load_end')}",
                file=sys.stderr,
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
