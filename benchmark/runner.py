from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path

from benchmark.broker import IsolatedBroker
from benchmark.checks import Evidence, judge_all
from benchmark.claude_stream import parse_claude_events
from benchmark.fixtures import Submission
from benchmark.pi_stream import PiRun, parse_events
from benchmark.pick_fixtures import PICKS_FIELD, wrong_picks
from benchmark.server import FixtureServer
from benchmark.tasks import Task

DEFAULT_TIMEOUT_SECONDS = 900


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
    executable_dir: Path
    agent_executable: str = "pi"
    timeout_seconds: float = DEFAULT_TIMEOUT_SECONDS
    include_public: bool = False
    include_visual: bool = False
    marked_looks: bool = True
    agent: str = "pi"


def clean_look_shim(directory: Path, executable_dir: Path) -> Path:
    shim = directory / "live-web"
    real = executable_dir / "live-web"
    shim.write_text(
        "#!/bin/sh\n"
        'if [ "$1" = look ]; then\n'
        '  for argument in "$@"; do\n'
        f'    [ "$argument" = --no-marks ] && exec "{real}" "$@"\n'
        "  done\n"
        f'  exec "{real}" "$@" --no-marks\n'
        "fi\n"
        f'exec "{real}" "$@"\n',
        encoding="utf-8",
    )
    shim.chmod(0o755)
    return directory


def agent_environment(
    broker: IsolatedBroker, config: RunConfig, shim_root: Path
) -> dict[str, str]:
    environment = broker.agent_environment()
    if not config.marked_looks:
        shim_dir = clean_look_shim(shim_root, config.executable_dir)
        environment["PATH"] = str(shim_dir) + os.pathsep + environment["PATH"]
    return environment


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
    return "unknown" if generator is None else f"generated at live-web {generator}"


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
    timed_out = False
    try:
        stdout, _ = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        stdout, _ = process.communicate()
    elapsed = time.monotonic() - started
    return parse(stdout.splitlines()), elapsed, process.returncode, timed_out


def run_task(task: Task, config: RunConfig, server: FixtureServer) -> dict[str, object]:
    server.site.reset()
    with (
        IsolatedBroker(
            browser_dir=config.browser_dir,
            addon_path=config.addon_path,
            executable_dir=config.executable_dir,
        ) as broker,
        tempfile.TemporaryDirectory(prefix="lwb-shim-") as shim_root,
    ):
        prompt = task.render_prompt(server.base_url)
        environment = agent_environment(broker, config, Path(shim_root))
        if config.agent == "claude":
            install_project_skill(config.skill_dir, broker.work_dir)
            run, elapsed, exit_code, timed_out = run_pi(
                claude_command(config.model, prompt, config.agent_executable),
                without_claude_session(environment),
                broker.work_dir,
                config.timeout_seconds,
                parse_claude_events,
            )
        else:
            run, elapsed, exit_code, timed_out = run_pi(
                pi_command(
                    config.model, config.skill_dir, prompt, config.agent_executable
                ),
                environment,
                broker.work_dir,
                config.timeout_seconds,
            )
    if run.model_calls and not run.saw_usage:
        raise MissingUsageError(f"Pi reported no token usage for {task.id}")
    submissions, requests = server.site.snapshot()
    passed, failures = judge_all(
        task.checks, Evidence(run.final_answer, submissions, requests)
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
        "skill": {
            "path": str(config.skill_dir),
            "revision": skill_revision(config.skill_dir),
        },
        "public": config.include_public,
        "visual": config.include_visual,
        "looks": "marked" if config.marked_looks else "clean",
        "results": [],
    }
    config.results_dir.mkdir(parents=True, exist_ok=True)
    slug = (
        f"{config.agent}-"
        + config.model.replace("/", "_").replace(":", "_")
        + ("" if config.marked_looks else "-clean-looks")
    )
    path = config.results_dir / f"{started.strftime('%Y%m%dT%H%M%SZ')}-{slug}.json"
    results: list[dict[str, object]] = []
    document["results"] = results
    for task in config.tasks:
        progress(f"running {task.id}")
        results.append(run_task(task, config, server))
        path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    return document, path
