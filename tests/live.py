from __future__ import annotations

import os
import sys
from collections.abc import Mapping, Sequence

from tests.addon_support import CONSENT_O_MATIC_PATH_ENV, UBLOCK_PATH_ENV
from tests.broker_client import CLI_ENV
from tests.firefox_build_support import MOZILLA_APP_ENV
from tests.live_adapter import ADAPTER_BIN_ENV
from tests.live_engines import (
    ADAPTER_COMMAND_ENV,
    BROKER_BIN_ENV,
    BROWSER_DIR_ENVS,
    BROWSER_OUTPUT_ENV,
    DEFAULT_ENGINE,
)
from tests.live_gate import LIVE_WORKERS_ENV, gate_parser

BETAKE_PREFIX = "BETAKE_"
CALLER_VARIABLES = frozenset(
    {
        *BROWSER_DIR_ENVS.values(),
        UBLOCK_PATH_ENV,
        CONSENT_O_MATIC_PATH_ENV,
        MOZILLA_APP_ENV,
        BROWSER_OUTPUT_ENV,
        LIVE_WORKERS_ENV,
    }
)


def gate_environment(environ: Mapping[str, str]) -> dict[str, str]:
    return {
        name: value
        for name, value in environ.items()
        if not name.startswith(BETAKE_PREFIX)
        or name in CALLER_VARIABLES
        or name in {CLI_ENV, BROKER_BIN_ENV, ADAPTER_BIN_ENV, ADAPTER_COMMAND_ENV}
    }


def gate_arguments(argv: Sequence[str]) -> list[str]:
    if gate_parser(engines=()).parse_args(argv).engines:
        return list(argv)
    return [DEFAULT_ENGINE.value, *argv]


def main(argv: Sequence[str]) -> None:
    command = [sys.executable, "-m", "tests.live_gate", *gate_arguments(argv)]
    os.execve(sys.executable, command, gate_environment(os.environ))


if __name__ == "__main__":
    main(sys.argv[1:])
