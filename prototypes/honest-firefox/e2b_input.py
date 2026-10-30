from __future__ import annotations

import argparse
import asyncio
import json
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE), str(ROOT)]

from e9_input import ENGINES, arm_seed, honest_launcher
from playwright.async_api import Error as PlaywrightError

from benchmark.input import agent
from benchmark.input.agent import Arm, RunPlan, default_arms, generate_arm
from benchmark.input.rescore import arm_from_dict
from benchmark.input.rescore import arm_seed as fitted_seed

E2B_ARMS = (
    "today-click-type",
    "today-click-fill",
    "glide",
    "mj-human",
    "mj-fast",
    "hf-1.00",
    "hf-0.80",
    "hf-0.35",
)
HONEST_UNSUPPORTED = frozenset({"today-click-fill"})
RETRY_SEED_STEP = 500
RETRIES = 2


async def run_once(
    engine: str,
    arm: Arm,
    plan: RunPlan,
    output_dir: Path,
    seed: int,
    firefox_app: Path,
    camoufox_executable: Path,
) -> list[Path]:
    original = agent._launch
    with tempfile.TemporaryDirectory(prefix="live-web-e2b-logs-") as logs:
        if engine == "honest":
            agent._launch = honest_launcher(firefox_app, Path(logs))
        try:
            return await asyncio.wait_for(
                generate_arm(
                    arm, plan, camoufox_executable, output_dir / engine, None, seed
                ),
                timeout=900,
            )
        finally:
            agent._launch = original


def run_arm(
    engine: str,
    arm: Arm,
    plan: RunPlan,
    output_dir: Path,
    seed: int,
    firefox_app: Path,
    camoufox_executable: Path,
) -> dict[str, object]:
    single = RunPlan(
        plan.targets,
        plan.phrases,
        1,
        plan.distance_median,
        plan.distance_sigma,
        plan.double_agent,
    )
    replaced: list[int] = []
    saved = 0
    for run in range(plan.runs):
        base = (
            fitted_seed(arm.name)
            if arm.name.startswith("fit-")
            else arm_seed(seed, arm)
        ) * 10 + run
        for attempt in range(RETRIES + 1):
            chosen = base + attempt * RETRY_SEED_STEP
            try:
                saved += len(
                    asyncio.run(
                        run_once(
                            engine,
                            arm,
                            single,
                            output_dir,
                            chosen,
                            firefox_app,
                            camoufox_executable,
                        )
                    )
                )
                break
            except (TimeoutError, RuntimeError, OSError, PlaywrightError) as failure:
                replaced.append(chosen)
                print(
                    json.dumps(
                        {
                            "engine": engine,
                            "arm": arm.name,
                            "seed": chosen,
                            "error": repr(failure)[:200],
                        }
                    ),
                    flush=True,
                )
    return {
        "engine": engine,
        "arm": arm.name,
        "runs": saved,
        "replaced_seeds": replaced,
    }


def parse_arguments(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="e2b_input")
    parser.add_argument("--firefox-app", type=Path, required=True)
    parser.add_argument("--camoufox", type=Path, required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    parser.add_argument("--engine", choices=ENGINES, required=True)
    parser.add_argument(
        "--arm", action="append", choices=[a.name for a in default_arms()]
    )
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--targets", type=int, default=40)
    parser.add_argument("--phrases", type=int, default=6)
    parser.add_argument("--distance-median", type=float, default=330.0)
    parser.add_argument("--distance-sigma", type=float, default=0.6)
    parser.add_argument("--seed", type=int, default=2)
    parser.add_argument(
        "--fit-arms", type=Path, help="fit-reference output whose arms to drive"
    )
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    arguments = parse_arguments(sys.argv[1:] if argv is None else argv)
    known = {arm.name: arm for arm in default_arms()}
    fitted: list[str] = []
    if arguments.fit_arms is not None:
        for raw in json.loads(arguments.fit_arms.read_text())["arms"]:
            fit = arm_from_dict(raw)
            known[fit.name] = Arm(fit.name, "hf", "hf", fit=fit)
            fitted.append(fit.name)
    plan = RunPlan(
        arguments.targets,
        arguments.phrases,
        arguments.runs,
        arguments.distance_median,
        arguments.distance_sigma,
        False,
    )
    for name in arguments.arm or fitted or E2B_ARMS:
        if arguments.engine == "honest" and name in HONEST_UNSUPPORTED:
            continue
        result = run_arm(
            arguments.engine,
            known[name],
            plan,
            arguments.output_dir,
            arguments.seed,
            arguments.firefox_app,
            arguments.camoufox,
        )
        print(json.dumps(result), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
