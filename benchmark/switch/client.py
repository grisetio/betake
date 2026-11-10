from __future__ import annotations

import json
import subprocess
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

COMMAND_TIMEOUT_SECONDS: Final = 180.0


@dataclass(frozen=True)
class Reply:
    arguments: tuple[str, ...]
    status: str
    result: Mapping[str, object] = field(default_factory=dict)
    code: str | None = None
    seconds: float = 0.0
    warnings: tuple[str, ...] = ()

    @property
    def ok(self) -> bool:
        return self.status == "succeeded"


Runner = Callable[[Sequence[str], Mapping[str, str], float], tuple[int, str]]


def run_process(
    command: Sequence[str], environment: Mapping[str, str], timeout: float
) -> tuple[int, str]:
    try:
        completed = subprocess.run(
            list(command),
            env=dict(environment),
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
            stdin=subprocess.DEVNULL,
        )
    except subprocess.TimeoutExpired:
        return -1, ""
    return completed.returncode, completed.stdout


def parse_reply(arguments: Sequence[str], stdout: str, seconds: float) -> Reply:
    line = next(
        (text for text in reversed(stdout.splitlines()) if text.startswith("{")), ""
    )
    try:
        document = json.loads(line) if line else {}
    except json.JSONDecodeError:
        document = {}
    status = str(document.get("status", "unreadable"))
    listed = document.get("warnings")
    warnings = tuple(
        str(warning.get("code"))
        for warning in (listed if isinstance(listed, list) else [])
        if isinstance(warning, dict)
    )
    result = document.get("result")
    error = document.get("error")
    return Reply(
        tuple(arguments),
        status,
        result if isinstance(result, dict) else {},
        str(error.get("code")) if isinstance(error, dict) else None,
        seconds,
        warnings,
    )


class Client:
    def __init__(
        self,
        executable: Path,
        environment: Mapping[str, str],
        session: str,
        runner: Runner = run_process,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self.executable = executable
        self.environment = {**environment, "LIVE_WEB_SESSION": session}
        self.runner = runner
        self.clock = clock
        self.replies: list[Reply] = []

    def __call__(
        self, *arguments: str, timeout: float = COMMAND_TIMEOUT_SECONDS
    ) -> Reply:
        started = self.clock()
        _code, stdout = self.runner(
            [str(self.executable), *arguments, "--json"], self.environment, timeout
        )
        reply = parse_reply(arguments, stdout, self.clock() - started)
        self.replies.append(reply)
        return reply


def first_ref(reply: Reply) -> str | None:
    for value in _walk(reply.result):
        if isinstance(value, str) and value.startswith("@e"):
            return value
        if isinstance(value, str) and value.startswith("e") and value[1:].isdigit():
            return f"@{value}"
    return None


def _walk(value: object) -> list[object]:
    if isinstance(value, Mapping):
        found: list[object] = []
        for key, item in value.items():
            if key in ("ref", "refs"):
                found.extend(item if isinstance(item, list) else [item])
            found.extend(_walk(item))
        return found
    if isinstance(value, list):
        return [found for item in value for found in _walk(item)]
    return []
