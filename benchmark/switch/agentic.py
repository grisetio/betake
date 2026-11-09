from __future__ import annotations

import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import cast

from benchmark.checks import Evidence, judge_all
from benchmark.runner import MissingUsageError, counted_wrong_picks
from benchmark.server import FixtureServer
from benchmark.switch.arms import Arm
from benchmark.switch.broker_filter import loopback_policy
from benchmark.switch.confine import loopback_off_list
from benchmark.switch.confined_agent import confined_agent
from benchmark.switch.frozen_code import frozen_code
from benchmark.switch.harness import Harness
from benchmark.switch.plan import Unit
from benchmark.switch.store import TRIALS_FILE, RunStore
from benchmark.switch.trace import Attribution, Trace, attribute, read_rows, summarize
from benchmark.tasks import Task
from live_web.installation import BrokerEngine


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


def run_confined_task(
    task: Task, harness: Harness, arm: Arm, server: FixtureServer, code: Path
) -> dict[str, object]:
    server.site.reset()
    with confined_agent(
        harness, arm, code, loopback_policy(), loopback_off_list, None, strict=False
    ) as agent:
        for name, content in task.files:
            (agent.broker.work_dir / name).write_bytes(content)
        confined, watcher = agent.run(task.render_prompt(server.base_url))
        committed = agent.settle()
        trace = summarize(read_rows(agent.data_dir))
    run = confined.run
    if run.model_calls and not run.saw_usage:
        raise MissingUsageError(f"the agent reported no token usage for {task.id}")
    submissions, requests = server.site.snapshot()
    passed, failures = judge_all(
        task.checks,
        Evidence(run.final_answer, submissions, requests, server.site.visit_log()),
    )
    if confined.timed_out:
        passed, failures = False, [*failures, "timed out"]
    if watcher.reason is not None:
        passed, failures = False, [*failures, f"stopped: {watcher.reason.value}"]
    if any(loopback_off_list(load) for load in committed):
        passed, failures = False, [*failures, "loaded a page off loopback"]
    return {
        "task": task.id,
        "public": task.public,
        "visual": task.visual,
        "success": passed,
        "failures": failures,
        "wall_seconds": round(confined.elapsed, 1),
        "pi_exit_code": confined.exit_code,
        "timed_out": confined.timed_out,
        "wrong_picks": counted_wrong_picks(task, submissions),
        "pi": run.to_json(),
        "trace": trace.to_json(),
    }


def run_units(
    units: Sequence[Unit],
    tasks: Mapping[str, Task],
    arms: Mapping[BrokerEngine, Arm],
    harness: Harness,
    store: RunStore,
    progress: Callable[[str], None] = lambda _message: None,
) -> int:
    ran = 0
    with FixtureServer() as server, frozen_code() as code:
        for unit in units:
            progress(
                f"{unit.harness} trial {unit.trial} {unit.task} {unit.engine.value}"
            )
            result = run_confined_task(
                tasks[unit.task], harness, arms[unit.engine], server, code
            )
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
