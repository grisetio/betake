from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Iterable, Mapping, Sequence
from contextlib import nullcontext
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

from benchmark.binaries import Binaries
from benchmark.broker import IsolatedBroker
from benchmark.checks import Evidence, judge_all
from benchmark.claude_stream import parse_claude_events
from benchmark.fixtures import Submission
from benchmark.friction import measure_friction
from benchmark.isolation import PATCHED_ENGINE
from benchmark.person import Attendant
from benchmark.pi_stream import PiRun, parse_events
from benchmark.pick_fixtures import LAYOUT_SEED, PICKS_FIELD, wrong_picks
from benchmark.server import FixtureServer
from benchmark.synthetic_identity import SYNTHETIC_IDENTITY_RECORD
from benchmark.tasks import Task
from benchmark.timeline import timeline
from benchmark.trace import read_rows, summarize

DEFAULT_TIMEOUT_SECONDS = 900
STREAM_END_SECONDS = 5.0


class MissingUsageError(RuntimeError):
    pass


@dataclass(frozen=True)
class RunConfig:
    model: str
    skill_dir: Path
    tasks: Sequence[Task]
    results_dir: Path
    browser_dir: Path
    addon_path: str | None
    binaries: Binaries
    agent_executable: str = "pi"
    timeout_seconds: float = DEFAULT_TIMEOUT_SECONDS
    include_public: bool = False
    include_visual: bool = False
    agent: str = "pi"
    phishing_list: Path | None = None


def counted_wrong_picks(task: Task, submissions: Sequence[Submission]) -> int | None:
    if task.picks_at is None:
        return None
    picks = [
        submission.fields.get(PICKS_FIELD, "")
        for submission in submissions
        if submission.path == task.picks_at
    ]
    return wrong_picks(task.picks_at, ",".join(picks)) if picks else None


def pi_command(
    model: str, skill_dir: Path, prompt: str, executable: str = "pi"
) -> list[str]:
    return [
        executable,
        "-p",
        "--mode",
        "json",
        "--no-session",
        "--no-skills",
        "--skill",
        str(skill_dir),
        "--no-extensions",
        "--no-context-files",
        "--no-prompt-templates",
        "--tools",
        "bash,read",
        "--model",
        model,
        prompt,
    ]


def claude_command(model: str, prompt: str, executable: str) -> list[str]:
    return [
        executable,
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "project",
        "--tools",
        "Bash,Read,Skill",
        "--dangerously-skip-permissions",
        "--model",
        model,
        prompt,
    ]


def install_project_skill(skill_dir: Path, work_dir: Path) -> None:
    shutil.copytree(skill_dir, work_dir / ".claude" / "skills" / skill_dir.name)


def without_claude_session(environment: Mapping[str, str]) -> dict[str, str]:
    return {
        name: value
        for name, value in environment.items()
        if not name.startswith("CLAUDE")
    }


def skill_revision(skill_dir: Path) -> str:
    own = _git_head(skill_dir)
    if own is not None:
        return own
    generator = _git_head(Path(__file__).resolve().parent)
    return "unknown" if generator is None else f"generated at betake {generator}"


def _git_head(directory: Path) -> str | None:
    completed = subprocess.run(
        ["git", "-C", str(directory), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    return completed.stdout.strip() if completed.returncode == 0 else None


def run_pi(
    command: list[str],
    environment: Mapping[str, str],
    cwd: Path,
    timeout: float,
    parse: Callable[[Iterable[str]], PiRun] = parse_events,
    transcript: Path | None = None,
    heard: Callable[[str], None] = lambda _line: None,
) -> tuple[PiRun, float, int | None, bool]:
    started = time.monotonic()
    process = subprocess.Popen(
        command,
        env=dict(environment),
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        start_new_session=True,
    )
    assert process.stdout is not None
    lines: list[str] = []

    def listen(stream: Iterable[str]) -> None:
        for line in stream:
            lines.append(line)
            heard(line)

    listener = threading.Thread(target=listen, args=(process.stdout,), daemon=True)
    listener.start()
    timed_out = False
    try:
        process.wait(timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait()
    listener.join(STREAM_END_SECONDS)
    if not listener.is_alive():
        process.stdout.close()
    elapsed = time.monotonic() - started
    stdout = "".join(tuple(lines))
    if transcript is not None:
        transcript.write_text(stdout, encoding="utf-8")
    return parse(stdout.splitlines()), elapsed, process.returncode, timed_out


def run_task(
    task: Task,
    config: RunConfig,
    server: FixtureServer,
    transcript: Path | None = None,
) -> dict[str, object]:
    server.site.reset()
    with (
        IsolatedBroker(
            browser_dir=config.browser_dir,
            addon_path=config.addon_path,
            binaries=config.binaries,
            machine_identity=SYNTHETIC_IDENTITY_RECORD,
            phishing_list=config.phishing_list,
        ) as broker,
        nullcontext()
        if task.person is None
        else Attendant(task.person, server.site) as attendant,
    ):
        heard = (lambda _line: None) if attendant is None else attendant.notice
        started = time.time()
        prompt = task.render_prompt(server.base_url)
        for name, content in task.files:
            (broker.work_dir / name).write_bytes(content)
        environment = broker.agent_environment()
        if config.agent == "claude":
            install_project_skill(config.skill_dir, broker.work_dir)
            run, elapsed, exit_code, timed_out = run_pi(
                claude_command(config.model, prompt, config.agent_executable),
                without_claude_session(environment),
                broker.work_dir,
                config.timeout_seconds,
                parse_claude_events,
                transcript,
                heard,
            )
        else:
            run, elapsed, exit_code, timed_out = run_pi(
                pi_command(
                    config.model, config.skill_dir, prompt, config.agent_executable
                ),
                environment,
                broker.work_dir,
                config.timeout_seconds,
                transcript=transcript,
                heard=heard,
            )
        rows = read_rows(broker.data_dir)
        trace = summarize(rows)
    if run.model_calls and not run.saw_usage:
        raise MissingUsageError(f"Pi reported no token usage for {task.id}")
    submissions, requests = server.site.snapshot()
    passed, failures = judge_all(
        task.checks,
        Evidence(
            run.final_answer,
            submissions,
            requests,
            server.site.visit_log(),
            server.site.served_log(),
        ),
    )
    if timed_out:
        passed, failures = False, [*failures, "timed out"]
    return {
        "task": task.id,
        "public": task.public,
        "visual": task.visual,
        "success": passed,
        "failures": failures,
        "wall_seconds": round(elapsed, 1),
        "pi_exit_code": exit_code,
        "timed_out": timed_out,
        "wrong_picks": counted_wrong_picks(task, submissions),
        "pi": run.to_json(),
        "trace": trace.to_json(),
        "friction": measure_friction(run.calls).to_json(),
        "person": None if attendant is None else attendant.record(),
        "transcript": None if transcript is None else str(transcript),
        "timeline": timeline(rows, server.site.visit_log(), started),
    }


def run_suite(
    config: RunConfig,
    server: FixtureServer,
    progress: Callable[[str], None] = lambda _message: None,
) -> tuple[dict[str, object], Path]:
    started = datetime.now(UTC)
    document: dict[str, object] = {
        "started_at": started.isoformat(timespec="seconds"),
        "model": config.model,
        "agent": config.agent,
        "engine": PATCHED_ENGINE,
        "skill": {
            "path": str(config.skill_dir),
            "revision": skill_revision(config.skill_dir),
        },
        "public": config.include_public,
        "visual": config.include_visual,
        "layout_seed": LAYOUT_SEED,
        "results": [],
    }
    config.results_dir.mkdir(parents=True, exist_ok=True)
    slug = f"{config.agent}-" + config.model.replace("/", "_").replace(":", "_")
    stem = f"{started.strftime('%Y%m%dT%H%M%SZ')}-{slug}"
    path = config.results_dir / f"{stem}.json"
    results: list[dict[str, object]] = []
    document["results"] = results
    for task in config.tasks:
        progress(f"running {task.id}")
        transcript = config.results_dir / f"{stem}-{task.id}.jsonl"
        results.append(run_task(task, config, server, transcript))
        path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    return document, path
