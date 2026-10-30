from __future__ import annotations

import argparse
import dataclasses
import json
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path

from benchmark.efficiency.harness import report_rows, run
from benchmark.efficiency.metrics import HarnessSettings

QUICK = HarnessSettings(
    cold_start_samples=1,
    settle_seconds=1.0,
    memory_samples=1,
    idle_seconds=2.0,
    command_iterations=2,
    command_warmup_rounds=0,
    tab_counts=(1, 2),
)


class TrackableOutputError(RuntimeError):
    pass


def refuse_trackable_output(path: Path) -> None:
    directory = path.resolve().parent
    while not directory.is_dir():
        directory = directory.parent
    inside = subprocess.run(
        ["git", "-C", str(directory), "rev-parse", "--is-inside-work-tree"],
        capture_output=True,
        text=True,
        check=False,
    )
    if inside.returncode != 0 or inside.stdout.strip() != "true":
        return
    ignored = subprocess.run(
        ["git", "-C", str(directory), "check-ignore", "-q", str(path.resolve())],
        capture_output=True,
        check=False,
    )
    if ignored.returncode != 0:
        raise TrackableOutputError(
            f"{path} could be committed; write the report under an ignored "
            "directory such as .work/ or outside the repository"
        )


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="python -m benchmark.efficiency")
    parser.add_argument("--browser-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--addons", action="store_true")
    parser.add_argument("--quick", action="store_true")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    refuse_trackable_output(arguments.out)
    settings = QUICK if arguments.quick else HarnessSettings()
    if arguments.addons:
        settings = dataclasses.replace(settings, addons=True)
    report = run(
        arguments.browser_dir,
        settings,
        progress=lambda message: print(f"efficiency: {message}", file=sys.stderr),
    )
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for label, value in report_rows(report):
        print(f"{label}: {value}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
