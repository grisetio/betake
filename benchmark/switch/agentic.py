from __future__ import annotations

import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, replace
from pathlib import Path
from typing import cast

from benchmark.runner import RunConfig, run_task
from benchmark.server import FixtureServer
from benchmark.switch.arms import Arm
from benchmark.switch.plan import Unit
from benchmark.switch.store import TRIALS_FILE, RunStore
from benchmark.switch.trace import Attribution, Trace, attribute
from benchmark.tasks import Task
from live_web.installation import BrokerEngine


@dataclass(frozen=True)
class Harness:
    name: str
    model: str
    executable: str
    skill_dir: Path
    executable_dir: Path
    timeout_seconds: float


def trial_record(unit: Unit, result: Mapping[str, object]) -> dict[str, object]:
    pi = result["pi"]
    trace = result["trace"]
    assert isinstance(pi, dict) and isinstance(trace, dict)
    success = bool(result["success"])
    timed_out = bool(result["timed_out"])
    summary = Trace(
        requests=int(trace["requests"]),
        tool_seconds=float(trace["tool_seconds"]),
        error_codes=dict(trace["error_codes"]),
        fault_events=dict(trace["fault_events"]),
    )
    return {
        "harness": unit.harness,
        "trial": unit.trial,
        "task": unit.task,
        "engine": unit.engine.value,
        "success": success,
        "failures": [str(item) for item in cast("list[object]", result["failures"])],
        "timed_out": timed_out,
        "attribution": attribute(success, timed_out, summary).value,
        "tool_calls": pi["tool_calls"],
        "model_calls": pi["model_calls"],
        "prompt_tokens": pi["prompt_tokens"],
        "cache_read_tokens": pi["cache_read_tokens"],
        "output_tokens": pi["output_tokens"],
        "bypass_count": pi["bypass_count"],
        "wall_seconds": result["wall_seconds"],
        "tool_seconds": trace["tool_seconds"],
        "error_codes": trace["error_codes"],
        "fault_events": trace["fault_events"],
        "tool_faults": trace["tool_faults"],
        "final_answer": pi["final_answer"],
        "commands": [call["command"] for call in pi["commands"]],
        "finished_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }


def run_units(
    units: Sequence[Unit],
    tasks: Mapping[str, Task],
    arms: Mapping[BrokerEngine, Arm],
    harness: Harness,
    store: RunStore,
    progress: Callable[[str], None] = lambda _message: None,
) -> int:
    base = RunConfig(
        model=harness.model,
        skill_dir=harness.skill_dir,
        tasks=(),
        results_dir=store.directory,
        browser_dir=Path("/"),
        addon_path=None,
        executable_dir=harness.executable_dir,
        agent_executable=harness.executable,
        timeout_seconds=harness.timeout_seconds,
        agent=harness.name,
    )
    ran = 0
    with FixtureServer() as server:
        for unit in units:
            arm = arms[unit.engine]
            config = replace(
                base,
                browser_dir=arm.browser_dir,
                addon_path=arm.addon_value,
                engine=arm.engine,
                machine_identity=arm.machine_identity,
                phishing_list=arm.phishing_list,
            )
            progress(
                f"{unit.harness} trial {unit.trial} {unit.task} {unit.engine.value}"
            )
            result = run_task(tasks[unit.task], config, server)
            record = trial_record(unit, result)
            store.append(TRIALS_FILE, record)
            progress(
                f"  {'pass' if record['success'] else 'FAIL'} "
                f"{record['attribution']} calls={record['tool_calls']} "
                f"tokens={record['prompt_tokens']}"
            )
            ran += 1
    return ran


def done_keys(store: RunStore) -> set[tuple[str, int, str, str]]:
    return {
        (
            str(record["harness"]),
            int(cast("int", record["trial"])),
            str(record["task"]),
            str(record["engine"]),
        )
        for record in store.records(TRIALS_FILE)
    }


def is_tool_failure(record: Mapping[str, object]) -> bool:
    return record.get("attribution") == Attribution.TOOL.value
