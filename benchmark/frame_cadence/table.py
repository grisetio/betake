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

from benchmark.frame_cadence.analysis import summarise


def dig(record: dict[str, Any], dotted: str) -> Any:
    value: Any = record
    for part in dotted.split("."):
        if not isinstance(value, dict):
            return None
        value = value.get(part)
    return value


CADENCE_COLUMNS = (
    ("rAF p50", "summary.idle_raf.median"),
    ("rAF p95", "summary.idle_raf.p95"),
    ("jitter", "summary.idle_raf.jitter"),
    ("8.3±1", "summary.idle_raf.near_120hz"),
    ("timer10 p50", "summary.timer.median"),
    ("moves", "summary.input.pointermove"),
    ("raw", "summary.input.pointerrawupdate"),
    ("coal>1", "summary.input.coalesced_over_one"),
    ("coal max", "summary.input.coalesced_max"),
    ("1/frame", "summary.input.moves_per_frame.1"),
    ("0/frame", "summary.input.moves_per_frame.0"),
    ("rAF input p50", "summary.input.raf_during_input.median"),
    ("raw gap p50", "summary.input.rawupdate_spacing.median"),
    ("raw gap p95", "summary.input.rawupdate_spacing.p95"),
    ("load", "load_start"),
)
CPU_COLUMNS = (
    ("idle CPU %", "idle_cpu"),
    ("animating CPU %", "animate_cpu"),
    ("animating rAF p50", "animate_report.median"),
    ("load", "load_start"),
)
MEMORY_COLUMNS = (
    ("20 tabs MiB", "footprint_mib"),
    ("processes", "processes"),
    ("20-tab idle CPU %", "idle_cpu"),
    ("load", "load_start"),
)
COLUMNS = {"cadence": CADENCE_COLUMNS, "cpu": CPU_COLUMNS, "memory": MEMORY_COLUMNS}


def fmt(values: list[float]) -> str:
    if not values:
        return "—"
    middle = statistics.median(values)
    if len(values) == 1:
        return f"{middle:.3g}"
    return f"{middle:.3g} ({min(values):.3g}–{max(values):.3g})"


def table(records: list[dict[str, Any]], scenario: str) -> str:
    columns = COLUMNS[scenario]
    grouped: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for record in records:
        if "report" in record and record.get("scenario") == "cadence":
            record["summary"] = summarise(record["report"])
        if record.get("scenario") == scenario and "error" not in record:
            grouped[record["label"]].append(record)
    lines = [
        "| Config | Runs | Asleep | " + " | ".join(name for name, _ in columns) + " |",
        "| --- " * (len(columns) + 3) + "|",
    ]
    for label, runs in grouped.items():
        asleep = sum(
            bool(r.get("display_asleep_start")) and bool(r.get("display_asleep_end"))
            for r in runs
        )
        cells = []
        for _, path in columns:
            values = [
                v
                for r in runs
                if isinstance(v := dig(r, path), (int, float)) and not math.isnan(v)
            ]
            cells.append(fmt([float(v) for v in values]))
        lines.append(
            f"| {label} | {len(runs)} | {asleep} | " + " | ".join(cells) + " |"
        )
    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.frame_cadence.table")
    parser.add_argument("directory", type=Path, nargs="+")
    parser.add_argument("--scenario", default="cadence", choices=tuple(COLUMNS))
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    records = [
        json.loads(path.read_text())
        for directory in arguments.directory
        for path in sorted(directory.glob("*.json"))
    ]
    print(table(records, arguments.scenario))
    errors = [r for r in records if "error" in r]
    for record in errors:
        print(
            f"error {record['label']} {record['scenario']} r{record['round']}: {record['error']}",
            file=sys.stderr,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
