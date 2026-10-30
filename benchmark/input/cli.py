from __future__ import annotations

import argparse
import asyncio
import json
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path

from benchmark.input.server import REFERENCE_DIR, CaptureServer

CAPTURE_TIMEOUT_SECONDS = 20 * 60


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="python -m benchmark.input")
    commands = parser.add_subparsers(dest="command", required=True)
    capture = commands.add_parser(
        "capture", help="record a reference sitting in your own Zen browser"
    )
    capture.add_argument("--output-dir", type=Path, default=REFERENCE_DIR)
    capture.add_argument("--port", type=int, default=0)
    capture.add_argument(
        "--no-open", action="store_true", help="print the address without opening Zen"
    )
    generate = commands.add_parser(
        "generate", help="record agent traces in pinned Camoufox"
    )
    generate.add_argument(
        "--browser", type=Path, required=True, help="Camoufox executable"
    )
    generate.add_argument("--output-dir", type=Path, required=True)
    generate.add_argument(
        "--double-agent", type=Path, help="bundled Double Agent script"
    )
    generate.add_argument(
        "--arm", action="append", help="arm name; repeat; default all"
    )
    generate.add_argument("--runs", type=int, default=5)
    generate.add_argument("--targets", type=int, default=60)
    generate.add_argument("--phrases", type=int, default=6)
    generate.add_argument("--distance-median", type=float, default=330.0)
    generate.add_argument("--distance-sigma", type=float, default=0.6)
    generate.add_argument("--seed", type=int, default=1)
    check = commands.add_parser(
        "pretest",
        help="drive the capture page in pinned Camoufox and validate the record",
    )
    check.add_argument(
        "--browser", type=Path, required=True, help="Camoufox executable"
    )
    check.add_argument("--output-dir", type=Path, required=True)
    check.add_argument("--seed", type=int, default=1)
    discriminate = commands.add_parser(
        "discriminate", help="score agent traces against human data"
    )
    discriminate.add_argument("--traces", type=Path, required=True)
    discriminate.add_argument("--sapimouse", type=Path)
    discriminate.add_argument("--aalto", type=Path)
    discriminate.add_argument("--keyrecs", type=Path)
    discriminate.add_argument("--reference", type=Path, action="append", default=[])
    discriminate.add_argument("--output", type=Path, required=True)
    discriminate.add_argument("--sequence-epochs", type=int, default=12)
    discriminate.add_argument("--seed", type=int, default=7)
    fit = commands.add_parser(
        "fit-reference",
        help="fit the motor model's timing to your own record and sweep each component",
    )
    fit.add_argument("--reference", type=Path, required=True)
    fit.add_argument("--output", type=Path, required=True)
    fit.add_argument("--seed", type=int, default=7)
    rescore = commands.add_parser(
        "score-reference",
        help="score agent traces per engine against your own record",
    )
    rescore.add_argument(
        "--traces", type=Path, required=True, help="directory of engine/arm records"
    )
    rescore.add_argument("--reference", type=Path, required=True)
    rescore.add_argument("--output", type=Path, required=True)
    rescore.add_argument("--permutations", type=int, default=200)
    rescore.add_argument("--seed", type=int, default=7)
    return parser


ZEN_BUNDLE = "app.zen-browser.zen"


def _open_in_zen(url: str) -> bool:
    if sys.platform != "darwin":
        return False
    for command in (["open", "-b", ZEN_BUNDLE, url], ["open", "-a", "Zen", url]):
        if subprocess.run(command, check=False, capture_output=True).returncode == 0:
            return True
    return False


def run_capture(args: argparse.Namespace) -> int:
    with CaptureServer(args.output_dir, port=args.port) as server:
        url = f"{server.origin}/"
        opened = not args.no_open and _open_in_zen(url)
        where = "Zen opened" if opened else f"Open {url} in Zen"
        print(f"{where}: follow the page (about two minutes).")
        print("Nothing leaves this computer. Press Ctrl-C to stop without saving.")
        try:
            path = server.wait_for_result(1, CAPTURE_TIMEOUT_SECONDS)
        except KeyboardInterrupt:
            print("Stopped; nothing was saved.")
            return 130
    if path is None:
        print("No result arrived; nothing was saved.")
        return 1
    print(f"Saved owner-only to {path}")
    _report(path)
    return 0


def _report(path: Path) -> int:
    from benchmark.input.reference import problems, summarise
    from benchmark.input.traces import load_record

    record = load_record(path)
    found = problems(record)
    print(json.dumps(summarise(record), indent=2))
    for problem in found:
        print(f"problem: {problem}")
    return 1 if found else 0


def run_pretest(args: argparse.Namespace) -> int:
    from benchmark.input.agent import pretest

    path = asyncio.run(pretest(args.browser, args.output_dir, args.seed))
    print(f"saved {path}")
    return _report(path)


def run_generate(args: argparse.Namespace) -> int:
    from benchmark.input.agent import RunPlan, default_arms, generate_arm

    arms = default_arms()
    if args.arm:
        known = {arm.name: arm for arm in arms}
        missing = [name for name in args.arm if name not in known]
        if missing:
            print(
                f"unknown arms: {', '.join(missing)}; known: {', '.join(known)}",
                file=sys.stderr,
            )
            return 2
        arms = tuple(known[name] for name in args.arm)
    plan = RunPlan(
        args.targets,
        args.phrases,
        args.runs,
        args.distance_median,
        args.distance_sigma,
        args.double_agent is not None,
    )
    for offset, arm in enumerate(arms):
        saved = asyncio.run(
            generate_arm(
                arm,
                plan,
                args.browser,
                args.output_dir,
                args.double_agent,
                args.seed * 100 + offset,
            )
        )
        print(json.dumps({"arm": arm.name, "runs": len(saved)}), flush=True)
    return 0


def run_discriminate(args: argparse.Namespace) -> int:
    from benchmark.input.experiment import run_experiment

    report = run_experiment(
        traces=args.traces,
        sapimouse=args.sapimouse,
        aalto=args.aalto,
        keyrecs=args.keyrecs,
        references=tuple(args.reference),
        sequence_epochs=args.sequence_epochs,
        seed=args.seed,
    )
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True))
    print(f"wrote {args.output}")
    return 0


def run_fit_reference(args: argparse.Namespace) -> int:
    from benchmark.input.rescore import fit_and_sweep

    report = fit_and_sweep(args.reference, args.seed)
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True))
    print(f"wrote {args.output}")
    return 0


def run_score_reference(args: argparse.Namespace) -> int:
    from benchmark.input.rescore import score_traces

    report = score_traces(
        args.traces,
        args.reference,
        args.seed,
        args.permutations,
        lambda line: print(line, flush=True),
    )
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True))
    print(f"wrote {args.output}")
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command == "capture":
        return run_capture(args)
    if args.command == "generate":
        return run_generate(args)
    if args.command == "pretest":
        return run_pretest(args)
    if args.command == "fit-reference":
        return run_fit_reference(args)
    if args.command == "score-reference":
        return run_score_reference(args)
    return run_discriminate(args)
