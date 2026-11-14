from __future__ import annotations

import argparse
import json
import subprocess
from collections.abc import Iterator, Mapping, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Final

from benchmark.viewbench import load, report, runner
from benchmark.viewbench.profiles import DEFAULT_SEED, DEVICES, NETWORKS
from benchmark.viewbench.stack import (
    DATA_ROOT,
    SCRATCH,
    STATE_DIR,
    build_helper,
    private_dir,
    remove_tree,
)

RESULTS: Final = SCRATCH / "results"
HELPER: Final = SCRATCH / "bin" / "viewbench-helper"
BASELINE_LABEL: Final = "baseline"
BASELINE: Final = (
    ("fold-cover", "full", ("wifi", "mobile", "horrible"), ("wifi", "horrible")),
    ("desktop", "full", ("wifi", "mobile", "horrible"), ("wifi", "horrible")),
    ("pixel7", "short", ("wifi",), ()),
    ("fold-open", "short", ("wifi",), ()),
    ("tablet", "short", ("wifi",), ()),
)
RECOVERY: Final = (
    ("fold-cover", ("wifi", "mobile", "horrible")),
    ("desktop", ("wifi", "mobile", "horrible")),
)


def stamp() -> str:
    return datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")


def policy_of(args: argparse.Namespace) -> load.LoadPolicy:
    if args.no_load_gate:
        return load.LoadPolicy(None, None)
    return load.LoadPolicy(
        load.Gate(args.load_threshold, args.load_settle, args.load_wait),
        load.Gate(
            args.scenario_load_threshold,
            load.SCENARIO_SETTLE_SECONDS,
            args.scenario_load_wait,
            1.0,
        ),
    )


def run_dir(
    label: str, device: str, network: str, scenario_set: str, no_fit: bool = False
) -> Path:
    suffix = f"--{runner.SCALED}" if no_fit else ""
    return RESULTS / label / f"{device}--{network}--{scenario_set}{suffix}"


def run_one(
    args: argparse.Namespace, label: str, network: str, device: str, scenario_set: str
) -> dict[str, Any]:
    out = run_dir(label, device, network, scenario_set, args.no_fit)
    policy = policy_of(args)
    if scenario_set == "recovery":
        from benchmark.viewbench import recovery

        result = recovery.run_recovery(
            NETWORKS[network],
            DEVICES[device],
            out,
            args.seed,
            not args.headless,
            policy,
            args.no_fit,
        )
    else:
        result = runner.run_set(
            NETWORKS[network],
            DEVICES[device],
            scenario_set,
            out,
            args.seed,
            not args.headless,
            policy,
            args.no_fit,
        )
    runner.write_private(out / "summary.md", report.render_run(result))
    print(
        report.run_line(
            device, network, scenario_set, result, runner.view_of(args.no_fit)
        ),
        flush=True,
    )
    return result


def failed(result: Mapping[str, Any]) -> bool:
    return bool(result.get("meta", {}).get("error"))


def complete(path: Path, keep_loaded: bool) -> bool:
    result_path = path / "result.json"
    if not result_path.exists():
        return False
    meta = json.loads(result_path.read_text()).get("meta", {})
    if keep_loaded:
        return not meta.get("error")
    return bool(meta.get("comparable"))


def plan(only: str | None, label: str) -> Iterator[tuple[str, str, str, str]]:
    if only != "recovery":
        for device, scenario_set, networks, _ in BASELINE:
            for network in networks:
                yield label, network, device, scenario_set
        for device, scenario_set, _, repeated in BASELINE:
            for network in repeated:
                yield f"{label}-repeat", network, device, scenario_set
    if only != "sets":
        for device, networks in RECOVERY:
            for network in networks:
                yield label, network, device, "recovery"


def add_run_options(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED)
    parser.add_argument(
        "--headless",
        action="store_true",
        help="faster to start, but CDP input and rAF are throttled to a fraction of the target rate",
    )
    parser.add_argument(
        "--load-threshold",
        type=float,
        default=load.QUIET_THRESHOLD,
        help="the 1-minute load average that counts as quiet before a run",
    )
    parser.add_argument("--load-settle", type=float, default=load.QUIET_SETTLE_SECONDS)
    parser.add_argument(
        "--load-wait",
        type=float,
        default=load.QUIET_LIMIT_SECONDS,
        help="seconds to wait for quiet before running anyway and marking the run loaded",
    )
    parser.add_argument(
        "--scenario-load-threshold",
        type=float,
        default=load.SCENARIO_THRESHOLD,
        help="the 1-minute load allowed before each scenario, with this run's own browsers running",
    )
    parser.add_argument(
        "--scenario-load-wait",
        type=float,
        default=load.SCENARIO_LIMIT_SECONDS,
        help="seconds to wait before each scenario for the load to fall under its threshold",
    )
    parser.add_argument("--no-load-gate", action="store_true")
    parser.add_argument(
        "--no-fit",
        action="store_true",
        help="drop the viewer's area report so the tab window keeps its normal size (the scaled view)",
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.viewbench")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("build", help="build the loopback helper")
    check = commands.add_parser(
        "selfcheck", help="check the shaper against every network profile"
    )
    check.add_argument("--seconds", type=float, default=3.0)
    run = commands.add_parser("run", help="run one scenario set")
    run.add_argument("--network", choices=sorted(NETWORKS), required=True)
    run.add_argument("--device", choices=sorted(DEVICES), required=True)
    run.add_argument(
        "--set", dest="scenario_set", choices=[*runner.SETS, "recovery"], default="full"
    )
    run.add_argument("--label", default=None)
    add_run_options(run)
    baseline = commands.add_parser(
        "baseline",
        help="run the baseline matrix, skipping runs that already have a complete, quiet, unflagged result",
    )
    baseline.add_argument("--label", default=BASELINE_LABEL)
    baseline.add_argument("--only", choices=["sets", "recovery"], default=None)
    baseline.add_argument(
        "--keep-loaded",
        action="store_true",
        help="also keep finished runs that were loaded or flagged instead of running them again",
    )
    add_run_options(baseline)
    compare = commands.add_parser(
        "compare", help="compare two result labels or directories"
    )
    compare.add_argument("before")
    compare.add_argument("after")
    table = commands.add_parser(
        "table", help="print a label's results with devices side by side"
    )
    table.add_argument("label")
    again = commands.add_parser(
        "reanalyse", help="recompute result.json from raw.json.gz"
    )
    again.add_argument("label")
    clean = commands.add_parser(
        "clean",
        help="remove the broker profile, cookies and runtime state the benchmark keeps outside its results",
    )
    clean.add_argument(
        "--results", action="store_true", help="also remove every recorded result"
    )
    args = parser.parse_args(argv)

    if args.command == "build":
        build_helper(HELPER)
        return 0
    if args.command == "selfcheck":
        private_dir(RESULTS)
        profiles = RESULTS / "selfcheck-profiles.json"
        profiles.write_text(
            json.dumps([profile.helper_json() for profile in NETWORKS.values()])
        )
        load_start = load.load_average()
        completed = subprocess.run(
            [
                str(HELPER),
                "selfcheck",
                "-profiles",
                str(profiles),
                "-seconds",
                str(args.seconds),
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        checks = json.loads(completed.stdout)
        recorded = {
            "load_start": load_start,
            "load_end": load.load_average(),
            "checks": checks,
        }
        runner.write_private(
            RESULTS / f"selfcheck-{stamp()}.json", json.dumps(recorded, indent=1)
        )
        print(f"load average {recorded['load_start']} → {recorded['load_end']}")
        print(report.render_selfcheck(checks))
        return 0
    if args.command == "run":
        label = args.label or f"run-{stamp()}"
        result = run_one(args, label, args.network, args.device, args.scenario_set)
        print(report.render_label(RESULTS / label))
        return 1 if failed(result) else 0
    if args.command == "baseline":
        failures = 0
        for label, network, device, scenario_set in plan(args.only, args.label):
            if complete(
                run_dir(label, device, network, scenario_set, args.no_fit),
                args.keep_loaded,
            ):
                print(
                    f"{device} {network} {scenario_set} {runner.view_of(args.no_fit)} ({label}): kept the finished result",
                    flush=True,
                )
                continue
            failures += failed(run_one(args, label, network, device, scenario_set))
        print(report.render_label(RESULTS / args.label))
        return 1 if failures else 0
    if args.command == "compare":
        print(
            report.render_compare(
                report.resolve(args.before, RESULTS),
                report.resolve(args.after, RESULTS),
            )
        )
        return 0
    if args.command == "table":
        print(report.render_tables(report.resolve(args.label, RESULTS)))
        return 0
    if args.command == "reanalyse":
        for raw in sorted(report.resolve(args.label, RESULTS).glob("*/raw.json.gz")):
            result = runner.reanalyse(raw.parent)
            runner.write_private(raw.parent / "summary.md", report.render_run(result))
        print(report.render_label(report.resolve(args.label, RESULTS)))
        return 0
    if args.command == "clean":
        targets = [DATA_ROOT, STATE_DIR, *([RESULTS] if args.results else [])]
        for target in targets:
            print(f"{'removed' if remove_tree(target) else 'absent'}: {target}")
        return 0
    return 2
