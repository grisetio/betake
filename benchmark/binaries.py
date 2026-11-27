from __future__ import annotations

import os
import sys
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Final

CLI_ENV: Final = "BETAKE_BIN"
BROKER_ENV: Final = "BETAKE_BROKER_BIN"
CLI_NAME: Final = "betake"
BROKER_NAME: Final = "betake-broker"


class BinaryMissing(RuntimeError):
    pass


@dataclass(frozen=True)
class Binaries:
    cli: Path
    broker: Path


def _binary(environ: Mapping[str, str], variable: str, name: str) -> Path:
    named = environ.get(variable)
    if named:
        path = Path(named).absolute()
        if not path.is_file():
            raise BinaryMissing(f"{variable} names no file: {path}")
        return path
    entry_point = Path(sys.executable).parent / name
    if not entry_point.is_file():
        raise BinaryMissing(
            f"{variable} is unset and the project's {name} is not at {entry_point}; "
            f"set {variable} or run through devenv shell -- uv run"
        )
    return entry_point


def binaries(environ: Mapping[str, str] | None = None) -> Binaries:
    source = os.environ if environ is None else environ
    return Binaries(
        cli=_binary(source, CLI_ENV, CLI_NAME),
        broker=_binary(source, BROKER_ENV, BROKER_NAME),
    )
