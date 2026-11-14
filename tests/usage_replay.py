from __future__ import annotations

import io
import json
import sys
import tempfile
import uuid
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final, cast

from betake.cli import main as cli_main
from betake.client import ClientResult
from betake.download_claims import LATE_DOWNLOADS_KEY
from betake.journal import (
    EventContext,
    EventOutcome,
    EventScope,
    RequestEvent,
    RequestPhase,
    SQLiteJournal,
    project_usage_report,
)
from betake.registry import PlainResult, command_for_operation
from betake.skill import skill_hash
from betake.usage import ClientUsage, CommandStep, UsageTracker

SESSION_461: Final[Path] = (
    Path(__file__).resolve().parents[1] / "fixtures" / "usage" / "session-461.json"
)
REPLAY_START: Final[datetime] = datetime(2026, 11, 12, 9, 0, tzinfo=UTC)
REPLAY_BROKER: Final[uuid.UUID] = uuid.UUID("46146146-1461-4461-8461-461461461461")
REPLAY_SESSION: Final[str] = "replay-session"
REPLAY_TAB: Final[str] = "replay-tab"
REPLAY_VERSION: Final[str] = "0.1.0"


@dataclass
class ReplayClock:
    now: datetime = REPLAY_START

    def __call__(self) -> datetime:
        return self.now


def replay_steps(fixture: Path = SESSION_461) -> Iterator[tuple[float, CommandStep]]:
    document = json.loads(fixture.read_text())
    site = cast("str", document["site"])
    client = ClientUsage(skill_hash(), stderr_discarded=False)
    next_ref = 1
    for step in cast("list[Mapping[str, object]]", document["steps"]):
        operation = cast("str", step["operation"])
        command = command_for_operation(operation)
        assert command is not None
        minted = cast("int", step.get("mints", 0))
        keys = cast("list[str]", step.get("result_keys", []))
        outcome = EventOutcome(cast("str", step["outcome"]))
        yield (
            cast("float", step["at"]),
            CommandStep(
                session=REPLAY_SESSION,
                operation=operation,
                kind=command.kind,
                outcome=outcome,
                error_code=cast("str | None", step.get("error_code")),
                tab_id=REPLAY_TAB,
                site=site,
                hands_off=command.plain_result is PlainResult.HANDOFF,
                result=(
                    {
                        **dict.fromkeys(keys, True),
                        **(
                            {LATE_DOWNLOADS_KEY: step[LATE_DOWNLOADS_KEY]}
                            if LATE_DOWNLOADS_KEY in step
                            else {}
                        ),
                    }
                    if outcome is EventOutcome.SUCCEEDED
                    else None
                ),
                ref=cast("str | None", step.get("ref")),
                minted=range(next_ref, next_ref + minted),
                client=client,
            ),
        )
        next_ref += minted


def replay(
    journal: SQLiteJournal, clock: ReplayClock, fixture: Path = SESSION_461
) -> None:
    tracker = UsageTracker(REPLAY_VERSION)
    for at, step in replay_steps(fixture):
        clock.now = REPLAY_START + timedelta(seconds=at)
        usage, counts = tracker.finish(step, at)
        journal.append(
            RequestEvent(
                EventContext(
                    REPLAY_BROKER,
                    EventScope.workspace(REPLAY_SESSION),
                    uuid.uuid4(),
                ),
                RequestPhase.TERMINAL,
                step.operation,
                outcome=step.outcome,
                error_code=step.error_code,
                usage=usage,
            ),
            usage=counts,
        )


def rendered_report(journal: SQLiteJournal) -> str:
    out = io.StringIO()
    err = io.StringIO()
    status = cli_main(
        ["report", "usage"],
        dispatch=lambda parsed: ClientResult(
            "replay",
            project_usage_report(
                journal.usage_report(
                    -(-cast("int", parsed.arguments["since_ms"]) // 86_400_000)
                )
            ),
        ),
        stdout=out,
        stderr=err,
    )
    if status != 0:
        raise RuntimeError(err.getvalue())
    return out.getvalue()


def main() -> None:
    with tempfile.TemporaryDirectory() as directory:
        clock = ReplayClock()
        journal = SQLiteJournal.open(Path(directory) / "journal", clock=clock)
        try:
            replay(journal, clock)
            sys.stdout.write(rendered_report(journal))
        finally:
            journal.close()


if __name__ == "__main__":
    main()
