from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from contextlib import ExitStack
from pathlib import Path
from unittest import mock

from live_web import installation
from live_web.challenges import ChallengeHandler
from live_web.handoff_notice import HandoffNotice
from live_web.protected_fs import replace_private_file


class FileNotice:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.count = 0

    async def __call__(self, notice: HandoffNotice) -> None:
        self.count += 1
        record = {"count": self.count, "url": notice.url, "site": notice.site}
        replace_private_file(self.path, json.dumps(record).encode())


async def never_click(_handler: ChallengeHandler, _tab_id: str) -> bool:
    return False


def patched(stack: ExitStack, handoff_file: Path | None, strict: bool) -> None:
    if handoff_file is not None:
        notice = FileNotice(handoff_file)
        stack.enter_context(mock.patch.object(installation, "MacAlert", lambda: notice))
    if strict:
        stack.enter_context(mock.patch.object(ChallengeHandler, "_click", never_click))


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python -m benchmark.switch.broker_main")
    parser.add_argument("--handoff-file", type=Path)
    parser.add_argument("--strict-challenges", action="store_true")
    arguments = parser.parse_args(argv)
    with ExitStack() as stack:
        patched(stack, arguments.handoff_file, arguments.strict_challenges)
        return installation.serve_installation_from_environment()


def broker_command(handoff_file: Path | None = None, strict: bool = False) -> list[str]:
    return [
        sys.executable,
        "-m",
        "benchmark.switch.broker_main",
        *(("--handoff-file", str(handoff_file)) if handoff_file else ()),
        *(("--strict-challenges",) if strict else ()),
    ]


if __name__ == "__main__":
    sys.exit(main())
