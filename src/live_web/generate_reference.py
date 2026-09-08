"""Write or verify the registry-derived model command reference."""

from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import TextIO

from .reference import render_command_reference

DEFAULT_REFERENCE = (
    Path(__file__).resolve().parents[2] / "docs" / "generated" / "command-reference.md"
)


def reference_is_fresh(path: Path = DEFAULT_REFERENCE) -> bool:
    try:
        current = path.read_text()
    except FileNotFoundError:
        return False
    return current == render_command_reference()


def write_reference(path: Path = DEFAULT_REFERENCE) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(render_command_reference())


def main(
    argv: Sequence[str] | None = None,
    *,
    stdout: TextIO | None = None,
    stderr: TextIO | None = None,
) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--check", metavar="PATH", nargs="?", const=str(DEFAULT_REFERENCE)
    )
    mode.add_argument(
        "--write", metavar="PATH", nargs="?", const=str(DEFAULT_REFERENCE)
    )
    namespace = parser.parse_args(argv)
    _ = sys.stdout if stdout is None else stdout
    err = sys.stderr if stderr is None else stderr

    if namespace.write is not None:
        write_reference(Path(namespace.write))
        return 0
    path = Path(namespace.check)
    if reference_is_fresh(path):
        return 0
    err.write(f"stale generated command reference: {path}\n")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
