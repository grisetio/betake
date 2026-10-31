from __future__ import annotations

import argparse
import json
import re
import statistics
import sys
from collections import defaultdict
from collections.abc import Iterable, Sequence
from pathlib import Path
from typing import Any

RUN_NAME = re.compile(r"^(?P<config>.+)-(?P<round>\d+)-\d+\.json$")


def config_of(path: Path) -> str | None:
    match = RUN_NAME.match(path.name)
    return match.group("config") if match else None


def footprints(
    runs: Iterable[tuple[str, dict[str, Any]]],
) -> dict[str, dict[int, list[float]]]:
    table: dict[str, dict[int, list[float]]] = defaultdict(lambda: defaultdict(list))
    for config, run in runs:
        for row in run.get("tabs", []):
            table[config][row["tabs"]].append(row["phys_footprint_mib"])
    return {config: dict(counts) for config, counts in table.items()}


def summarise(
    table: dict[str, dict[int, list[float]]],
) -> dict[str, dict[int, dict[str, float]]]:
    return {
        config: {
            tabs: {
                "n": len(values),
                "median": round(statistics.median(values), 1),
                "min": min(values),
                "max": max(values),
            }
            for tabs, values in sorted(counts.items())
        }
        for config, counts in sorted(table.items())
    }


def collect(root: Path) -> list[tuple[str, dict[str, Any]]]:
    runs = []
    for path in sorted(root.rglob("*.json")):
        config = config_of(path)
        if config is None:
            continue
        data = json.loads(path.read_text())
        if isinstance(data, dict) and "tabs" in data:
            runs.append((config, data))
    return runs


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine_gaps.memory")
    parser.add_argument("root", type=Path)
    arguments = parser.parse_args(sys.argv[1:] if argv is None else argv)
    print(json.dumps(summarise(footprints(collect(arguments.root))), indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
