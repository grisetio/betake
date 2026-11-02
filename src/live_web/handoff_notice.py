from __future__ import annotations

import asyncio
import contextlib
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final, Protocol

OSASCRIPT: Final = Path("/usr/bin/osascript")


@dataclass(frozen=True)
class HandoffNotice:
    site: str
    reason: str
    timeout_seconds: int
    url: str = field(repr=False)


class HandoffAnswer(StrEnum):
    OPENED = "opened"
    DECLINED = "declined"
    UNANSWERED = "unanswered"


class HandoffNotifier(Protocol):
    async def __call__(self, notice: HandoffNotice) -> HandoffAnswer: ...


def _applescript_text(value: str) -> str:
    printable = "".join(
        " " if ord(character) < 0x20 or ord(character) == 0x7F else character
        for character in value
    )
    escaped = printable.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'


def alert_script(notice: HandoffNotice) -> str:
    title = _applescript_text(f"An agent needs you on {notice.site}")
    reason = _applescript_text(notice.reason)
    guidance = _applescript_text(
        "Open the page to finish this step in the agent's tab, then press Done "
        "there. Decline tells the agent you will not do it."
    )
    return (
        "activate\n"
        f"set answer to display alert {title} message {reason} & linefeed & "
        f'linefeed & {guidance} buttons {{"Decline", "Open"}} default button "Open" '
        f"giving up after {max(1, notice.timeout_seconds)}\n"
        'if button returned of answer is "Decline" then '
        f'return "{HandoffAnswer.DECLINED}"\n'
        'if button returned of answer is not "Open" then '
        f'return "{HandoffAnswer.UNANSWERED}"\n'
        f"open location {_applescript_text(notice.url)}\n"
        f'return "{HandoffAnswer.OPENED}"\n'
    )


class MacAlert:
    def __init__(self, executable: Path = OSASCRIPT) -> None:
        self._executable = executable

    async def __call__(self, notice: HandoffNotice) -> HandoffAnswer:
        process = await asyncio.create_subprocess_exec(
            str(self._executable),
            "-",
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
        try:
            stdout, _ = await process.communicate(alert_script(notice).encode("utf-8"))
        finally:
            if process.returncode is None:
                with contextlib.suppress(ProcessLookupError):
                    process.kill()
                await process.wait()
        if process.returncode != 0:
            return HandoffAnswer.UNANSWERED
        try:
            return HandoffAnswer(stdout.decode("utf-8", "replace").strip())
        except ValueError:
            return HandoffAnswer.UNANSWERED
