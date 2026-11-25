from __future__ import annotations

import subprocess
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Final

from .session import SESSION_ENVIRONMENT_VARIABLE
from .tailnet_node import TAILNET_HELPER_ENV, TailnetSettings, tailnet_settings

NOT_INTERACTIVE: Final = (
    "setup runs only when a person types at a terminal: "
    "stdin and stdout must both be terminals"
)
HARNESS_SESSION: Final = f"setup refuses to run inside an agent session: {SESSION_ENVIRONMENT_VARIABLE} is set"
NO_HELPER: Final = (
    "No tailnet helper is configured, so the live view cannot open and handoff "
    f"gives no link. Set {TAILNET_HELPER_ENV} to betake's tailnet helper in "
    "this installation, then run betake setup again."
)


def unrunnable_helper(helper: Path, error: OSError) -> str:
    return (
        f"The tailnet helper {helper} cannot run: {error.strerror}. Set "
        f"{TAILNET_HELPER_ENV} to betake's tailnet helper in this installation, "
        "then run betake setup again."
    )


def interactive_refusal(
    stdin_tty: bool, stdout_tty: bool, environ: Mapping[str, str]
) -> str | None:
    if environ.get(SESSION_ENVIRONMENT_VARIABLE):
        return HARNESS_SESSION
    if not (stdin_tty and stdout_tty):
        return NOT_INTERACTIVE
    return None


def tailnet_helper(environ: Mapping[str, str]) -> TailnetSettings | None:
    return tailnet_settings(environ)


def run_tailnet_setup(
    settings: TailnetSettings, run: Callable[[list[str]], int] | None = None
) -> int:
    command = settings.command("setup")
    if run is None:
        return subprocess.run(command, check=False).returncode
    return run(command)
