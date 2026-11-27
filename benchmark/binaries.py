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


def _named(environ: Mapping[str, str], variable: str) -> Path | None:
    named = environ.get(variable)
    if not named:
        return None
    path = Path(named).absolute()
    if not path.is_file():
        raise BinaryMissing(f"{variable} names no file: {path}")
    return path


def _cli(environ: Mapping[str, str]) -> Path:
    named = _named(environ, CLI_ENV)
    if named is None:
        raise BinaryMissing(
            f"{CLI_ENV} is unset; build betake with devenv shell -- cargo build "
            f"--locked --bin betake and set {CLI_ENV} to target/debug/betake"
        )
    return named


def _broker(environ: Mapping[str, str]) -> Path:
    named = _named(environ, BROKER_ENV)
    if named is not None:
        return named
    entry_point = Path(sys.executable).parent / BROKER_NAME
    if not entry_point.is_file():
        raise BinaryMissing(
            f"{BROKER_ENV} is unset and the project's {BROKER_NAME} is not at "
            f"{entry_point}; set {BROKER_ENV} or run through devenv shell -- uv run"
        )
    return entry_point


def binaries(environ: Mapping[str, str] | None = None) -> Binaries:
    source = os.environ if environ is None else environ
    return Binaries(
        cli=_cli(source),
        broker=_broker(source),
    )
