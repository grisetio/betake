from __future__ import annotations

import json
import re
import sqlite3
import subprocess
import time
from collections.abc import Mapping, Sequence
from contextlib import closing
from pathlib import Path
from typing import Final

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
from benchmark.isolation import SESSION_ENV
from benchmark.trace import JOURNAL_FILE, read_only_uri

SESSION_PREFIX = "efficiency-"
TYPED_TEXT = "efficiency"
FILLED_TEXT = "Ada Lovelace"
JSON_FLAG: Final = "--json"
COMMAND_TIMEOUT_SECONDS: Final = 120.0
SPAN_WAIT_SECONDS: Final = 5.0
SPAN_POLL_SECONDS: Final = 0.02
MICROSECONDS_PER_MILLISECOND: Final = 1000
TERMINAL_SPANS: Final = (
    "SELECT sequence, queue_duration_us, execution_duration_us FROM journal_events"
    " WHERE event_type = 'request.terminal' AND sequence > ? ORDER BY sequence"
)


class HarnessError(RuntimeError):
    pass


def ref_for(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise HarnessError(f"no ref for {label!r} in the observed page")
    return match.group(1)


def terminal_spans(data_dir: Path, after: int) -> list[tuple[int, float]]:
    path = data_dir / JOURNAL_FILE
    if not path.is_file():
        return []
    with closing(sqlite3.connect(read_only_uri(path), uri=True)) as journal:
        rows = journal.execute(TERMINAL_SPANS, (after,)).fetchall()
    return [
        (sequence, ((queue or 0) + (execution or 0)) / MICROSECONDS_PER_MILLISECOND)
        for sequence, queue, execution in rows
    ]


def command_result(
    argv: Sequence[str], exit_code: int, stdout: str
) -> dict[str, object]:
    try:
        document = json.loads(stdout)
    except ValueError:
        document = None
    if not isinstance(document, dict):
        raise HarnessError(f"betake {argv[0]} exited {exit_code} and printed no JSON")
    error = document.get("error")
    if isinstance(error, dict):
        raise HarnessError(
            f"betake {argv[0]} failed: {error.get('code')}: {error.get('detail')}"
        )
    result = document.get("result")
    if exit_code != 0 or not isinstance(result, dict):
        raise HarnessError(f"betake {argv[0]} exited {exit_code} with no result")
    return result


class Commands:
    def __init__(
        self, cli: Path, environment: Mapping[str, str], data_dir: Path
    ) -> None:
        self._cli = cli
        self._environment = dict(environment)
        self._data_dir = data_dir
        self._seen = max(
            (sequence for sequence, _span in terminal_spans(data_dir, 0)), default=0
        )

    def run(self, session: int, *argv: str) -> tuple[float, dict[str, object]]:
        try:
            completed = subprocess.run(
                [str(self._cli), *argv, JSON_FLAG],
                env={**self._environment, SESSION_ENV: f"{SESSION_PREFIX}{session}"},
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=COMMAND_TIMEOUT_SECONDS,
                check=False,
            )
        except subprocess.TimeoutExpired as timeout:
            raise HarnessError(
                f"betake {argv[0]} ran past {COMMAND_TIMEOUT_SECONDS:g} s"
            ) from timeout
        result = command_result(argv, completed.returncode, completed.stdout)
        return self._span(argv[0]), result

    def _span(self, command: str) -> float:
        deadline = time.monotonic() + SPAN_WAIT_SECONDS
        while True:
            spans = terminal_spans(self._data_dir, self._seen)
            if spans:
                break
            if time.monotonic() > deadline:
                raise HarnessError(f"the journal holds no request for betake {command}")
            time.sleep(SPAN_POLL_SECONDS)
        self._seen = spans[-1][0]
        if len(spans) != 1:
            raise HarnessError(
                f"the journal holds {len(spans)} requests for betake {command};"
                " run the benchmark on a broker nothing else uses"
            )
        return spans[0][1]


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
        content = str(observed.get("content", ""))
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
        if attribute.get("value") != DOCS_HREF:
            raise HarnessError(f"get attribute returned {attribute!r}")
        if round_index >= settings.command_warmup_rounds:
            for name, elapsed in sample.items():
                timings[name].append(elapsed)
    return {name: summarize(samples) for name, samples in timings.items()}
