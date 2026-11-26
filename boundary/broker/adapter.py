from __future__ import annotations

import os
import runpy
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Final

FAKE_ADAPTER: Final = Path(__file__).resolve().parents[1] / "fake_adapter.py"
SCRIPT: Final = "script-{}.json"
ASKED: Final = "asked-{}.jsonl"
ENDED: Final = "ended-{}"


def claim_launch(directory: Path) -> int:
    launch = 1
    while True:
        try:
            os.close(
                os.open(
                    directory / ASKED.format(launch),
                    os.O_CREAT | os.O_EXCL | os.O_WRONLY,
                    0o600,
                )
            )
        except FileExistsError:
            launch += 1
        else:
            return launch


def main(arguments: Sequence[str]) -> None:
    directory = Path(arguments[0])
    launch = claim_launch(directory)
    scripted = launch
    while scripted > 1 and not (directory / SCRIPT.format(scripted)).is_file():
        scripted -= 1
    sys.argv = [
        str(FAKE_ADAPTER),
        str(directory / SCRIPT.format(scripted)),
        "--record",
        str(directory / ASKED.format(launch)),
        *arguments[1:],
    ]
    try:
        runpy.run_path(str(FAKE_ADAPTER), run_name="__main__")
    finally:
        (directory / ENDED.format(launch)).touch()


if __name__ == "__main__":
    main(sys.argv[1:])
