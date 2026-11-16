from __future__ import annotations

import asyncio
import os
import re
import threading
import time
from pathlib import Path
from types import TracebackType
from typing import Self
from unittest import mock

from benchmark.efficiency.metrics import (
    TIMED_COMMANDS,
    HarnessSettings,
    summarize,
)
from benchmark.efficiency.pages import (
    ADD_BUTTON,
    DOCS_HREF,
    DOCS_LINK,
    FORM_PAGE,
    NAME_FIELD,
    SEARCH_FIELD,
    LoopbackSite,
)
from betake.broker import Broker
from betake.cli import parse_command
from betake.client import ClientResult, dispatch
from betake.session import SESSION_ENVIRONMENT_VARIABLE

SESSION_PREFIX = "efficiency-"
BROKER_START_TIMEOUT_SECONDS = 10
BROKER_CLOSE_TIMEOUT_SECONDS = 60
TYPED_TEXT = "efficiency"
FILLED_TEXT = "Ada Lovelace"


class HarnessError(RuntimeError):
    pass


def ref_for(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise HarnessError(f"no ref for {label!r} in the observed page")
    return match.group(1)


class RunningBroker:
    def __init__(self, broker: Broker) -> None:
        self._broker = broker
        self._loop = asyncio.new_event_loop()
        self._thread = threading.Thread(target=self._loop.run_forever, daemon=True)

    def __enter__(self) -> Self:
        self._thread.start()
        asyncio.run_coroutine_threadsafe(self._broker.start(), self._loop).result(
            BROKER_START_TIMEOUT_SECONDS
        )
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        try:
            asyncio.run_coroutine_threadsafe(self._broker.close(), self._loop).result(
                BROKER_CLOSE_TIMEOUT_SECONDS
            )
        finally:
            self._loop.call_soon_threadsafe(self._loop.stop)
            self._thread.join(5)
            self._loop.close()


class Commands:
    def __init__(self, socket_path: Path) -> None:
        self._socket_path = socket_path

    def run(self, session: int, *argv: str) -> tuple[float, ClientResult]:
        parsed = parse_command(list(argv))
        environment = {
            "BETAKE_SOCKET_PATH": str(self._socket_path),
            SESSION_ENVIRONMENT_VARIABLE: f"{SESSION_PREFIX}{session}",
        }
        with mock.patch.dict(os.environ, environment):
            started = time.perf_counter()
            result = dispatch(parsed)
            elapsed_ms = (time.perf_counter() - started) * 1000
        return elapsed_ms, result


def _measure_commands(
    commands: Commands, site: LoopbackSite, settings: HarnessSettings
) -> dict[str, dict[str, object]]:
    timings: dict[str, list[float]] = {name: [] for name in TIMED_COMMANDS}
    rounds = settings.command_warmup_rounds + settings.command_iterations
    for round_index in range(rounds):
        sample: dict[str, float] = {}
        sample["open"], _ = commands.run(
            0, "open", site.page_url(FORM_PAGE, round_index)
        )
        sample["observe"], observed = commands.run(0, "read")
        content = str(observed.result.get("content", ""))
        sample["click"], _ = commands.run(0, "click", ref_for(content, ADD_BUTTON))
        sample["fill"], _ = commands.run(
            0, "fill", ref_for(content, NAME_FIELD), FILLED_TEXT
        )
        sample["type"], _ = commands.run(
            0, "type", ref_for(content, SEARCH_FIELD), TYPED_TEXT
        )
        sample["get_attribute"], attribute = commands.run(
            0, "get", "attribute", ref_for(content, DOCS_LINK), "href"
        )
        if attribute.result.get("value") != DOCS_HREF:
            raise HarnessError(f"get attribute returned {attribute.result!r}")
        if round_index >= settings.command_warmup_rounds:
            for name, elapsed in sample.items():
                timings[name].append(elapsed)
    return {name: summarize(samples) for name, samples in timings.items()}
