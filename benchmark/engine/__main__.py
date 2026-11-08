from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
from collections.abc import Mapping, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

from benchmark.engine.extract import recounted
from benchmark.engine.live import (
    DEFAULT_QUIET_LIMIT_SECONDS,
    Metric,
    identify,
    run,
)
from benchmark.engine.scoring import (
    BASELINE,
    CAMOUFOX,
    CANDIDATE,
    REFERENCE,
    Comparison,
    IncomparableError,
    Scored,
    ScoreError,
    compare,
    display_state,
    measured_conditions,
    score,
    term_rows,
)
from tests.live_engines import BROWSER_DIR_ENVS, Engine

REPOSITORY = Path(__file__).resolve().parents[2]
SIGNED_DIR_ENV = BROWSER_DIR_ENVS[Engine.FIREFOX_SIGNED]
OUTPUT_DIRECTORY = "live-web-engine"


class TrackedOutputError(ValueError):
    pass


def refuse_tree_output(path: Path, repository: Path = REPOSITORY) -> Path:
    resolved = path.expanduser().resolve()
    if resolved.is_relative_to(repository.resolve()):
        raise TrackedOutputError(
            f"{path} lies inside the repository; write results outside the tree"
        )
    return resolved


def default_output(now: datetime | None = None) -> Path:
    stamp = (now or datetime.now(UTC)).strftime("%Y%m%dT%H%M%SZ")
    return Path(tempfile.gettempdir()) / OUTPUT_DIRECTORY / f"engine-{stamp}.json"


def build_label(record: Mapping[str, Any] | None) -> str:
    if record is None:
        return "—"
    patches = record.get("patches")
    carried = (
        ", patches "
        + " ".join(str(patch.get("name", "?"))[:4] for patch in patches["patches"])
        if isinstance(patches, Mapping) and isinstance(patches.get("patches"), list)
        else ""
    )
    build_id = f" ({record['build_id']})" if record.get("build_id") else ""
    return f"{record.get('engine')} {record.get('version')}{build_id}{carried}"


def load_range(results: Mapping[str, Any]) -> str:
    loads = [
        conditions["load_average"][0]
        for conditions in measured_conditions(results)
        if conditions.get("load_average")
    ]
    if not loads:
        return "—"
    return f"{min(loads):.1f}–{max(loads):.1f}"


def tells_lines(results: Mapping[str, Any]) -> list[str]:
    lines: list[str] = []
    found = results.get("tells", {})
    for role in (REFERENCE, CANDIDATE, BASELINE, CAMOUFOX):
        durations = [
            float(entry["detect_seconds"])
            for entry in results.get("tells_conditions", ())
            if entry.get("role") == role and "detect_seconds" in entry
        ]
        if durations:
            lines.append(
                f"  {role} detection page: {min(durations):.1f}–{max(durations):.1f} s"
            )
    for role in (CANDIDATE, BASELINE, CAMOUFOX):
        role_tells = found.get(role)
        if role_tells is None:
            continue
        lines.append(f"  {role}: {role_tells['count']}")
        for name, value in sorted(role_tells["probes"].items()):
            lines.append(f"    {name}: {json.dumps(value, default=str)[:160]}")
        for test in role_tells.get("consistency", ()):
            lines.append(f"    consistency: {test}")
        for name, value in sorted(role_tells.get("intermittent", {}).items()):
            lines.append(f"    intermittent {name}: {str(value)[:160]}")
    return lines


def score_line(scored: Scored) -> str:
    if scored.score is not None:
        return f"score: {scored.score:.3f}"
    if scored.partial is None:
        return "score: — (no objective metric is measured on both builds)"
    partial, measured = scored.partial
    return (
        f"score: — ({measured} of {len(scored.objective)} objective metrics are"
        f" measured on both builds; over those, {partial:.3f})"
    )


def render(results: Mapping[str, Any], scored: Scored) -> list[str]:
    builds = results.get("builds", {})
    host = results.get("host", {})
    lines = [
        f"candidate: {build_label(builds.get(CANDIDATE))}",
        f"baseline:  {build_label(builds.get(BASELINE))}",
        f"reference: {build_label(builds.get(REFERENCE))}",
        (
            f"host: {host.get('node')} {host.get('machine')} macOS"
            f" {host.get('mac_version')}, load average {load_range(results)},"
            f" display {display_state(results)}"
        ),
        "",
        score_line(scored) + ("" if scored.counts else " — the run does not count"),
    ]
    for role, metrics in sorted(results.get("undriven", {}).items()):
        lines.append(f"  {role} cannot be driven, so has no {', '.join(metrics)}")
    for check in scored.constraints:
        state = {True: "holds", False: "FAILS", None: "unchecked"}[check.holds]
        lines.append(f"  {check.name}: {state}: {check.detail}")
    lines += ["", "objective (candidate vs baseline):", *term_rows(scored.objective)]
    lines += ["", "every metric:", *term_rows(scored.measured)]
    told = tells_lines(results)
    if told:
        lines += ["", "tells against the reference:", *told]
    return lines


def render_comparison(comparison: Comparison) -> list[str]:
    before, after = comparison.tells
    return [
        (
            f"score: {comparison.score:.3f}"
            if comparison.score is not None
            else "score: — (an objective metric is unmeasured)"
        ),
        f"tells: {before} → {after}",
        *term_rows(comparison.terms),
    ]


def add_run_arguments(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--camoufox", type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--tell-runs", type=int, default=3)
    parser.add_argument(
        "--metric", action="append", choices=[metric.value for metric in Metric]
    )
    parser.add_argument("--gate", action="store_true")
    parser.add_argument(
        "--quiet-limit", type=float, default=DEFAULT_QUIET_LIMIT_SECONDS
    )
    parser.add_argument("--out", type=Path)


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="python -m benchmark.engine")
    commands = parser.add_subparsers(dest="command", required=True)
    running = commands.add_parser("run")
    running.add_argument("--build", type=Path, required=True)
    add_run_arguments(running)
    scoring = commands.add_parser("score")
    source = scoring.add_mutually_exclusive_group(required=True)
    source.add_argument("--results", type=Path)
    source.add_argument("--build", type=Path)
    add_run_arguments(scoring)
    comparing = commands.add_parser("compare")
    comparing.add_argument("before", type=Path)
    comparing.add_argument("after", type=Path)
    comparing.add_argument("--role", default=CANDIDATE)
    return parser.parse_args(argv)


def measure(arguments: argparse.Namespace, argv: Sequence[str]) -> dict[str, Any]:
    baseline_dir = arguments.baseline or (
        Path(os.environ[SIGNED_DIR_ENV]) if os.environ.get(SIGNED_DIR_ENV) else None
    )
    if baseline_dir is None:
        raise SystemExit(f"pass --baseline or set {SIGNED_DIR_ENV}")
    builds = {
        CANDIDATE: identify(CANDIDATE, arguments.build),
        BASELINE: identify(BASELINE, baseline_dir),
    }
    reference_dir = arguments.reference or (
        Path(os.environ[SIGNED_DIR_ENV]) if os.environ.get(SIGNED_DIR_ENV) else None
    )
    if reference_dir is None and builds[BASELINE].engine is Engine.FIREFOX_SIGNED:
        reference_dir = baseline_dir
    if reference_dir is not None:
        builds[REFERENCE] = identify(REFERENCE, reference_dir)
        if builds[REFERENCE].engine is not Engine.FIREFOX_SIGNED:
            raise SystemExit("the tells reference must be Mozilla's signed build")
    if arguments.camoufox is not None:
        builds[CAMOUFOX] = identify(CAMOUFOX, arguments.camoufox)
    metrics = [Metric(name) for name in arguments.metric or [m.value for m in Metric]]
    out = refuse_tree_output(arguments.out or default_output())
    print(f"results: {out}", flush=True)
    return run(
        builds,
        out,
        argv,
        rounds=arguments.rounds,
        tell_runs=arguments.tell_runs,
        metrics=metrics,
        gate=arguments.gate,
        quiet_limit=arguments.quiet_limit,
        log=lambda message: print(message, flush=True),
    )


def main(argv: Sequence[str] | None = None) -> int:
    given = list(sys.argv[1:] if argv is None else argv)
    arguments = parse_arguments(given)
    try:
        if arguments.command == "compare":
            comparison = compare(
                json.loads(arguments.before.read_text()),
                json.loads(arguments.after.read_text()),
                arguments.role,
            )
            print("\n".join(render_comparison(comparison)))
            return 0
        if arguments.command == "score" and arguments.results is not None:
            results = json.loads(arguments.results.read_text())
            results["tells"] = recounted(results)
        else:
            results = measure(arguments, given)
        if arguments.command == "run":
            return 0
        print("\n".join(render(results, score(results))))
        return 0
    except (
        ScoreError,
        IncomparableError,
        TrackedOutputError,
        OSError,
        json.JSONDecodeError,
    ) as error:
        print(f"benchmark.engine: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
