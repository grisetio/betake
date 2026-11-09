from __future__ import annotations

import time
from collections.abc import Iterable, Mapping, Sequence
from datetime import UTC, datetime
from typing import Final, Protocol

from benchmark.switch.safety import (
    Outcome,
    StopRules,
    Visit,
    earliest_visit,
    public_record,
)
from benchmark.switch.store import VISITS_FILE, RunStore
from benchmark.switch.targets import Target
from live_web.page_classifier import ChallengeOutcome, PageClass

UNRESOLVED_CLASSES: Final = frozenset(
    {PageClass.CHALLENGE.value, PageClass.VERIFICATION.value}
)


class WallClock(Protocol):
    def now(self) -> datetime: ...

    def sleep(self, seconds: float) -> None: ...


class RealWallClock:
    def now(self) -> datetime:
        return datetime.now(UTC)

    def sleep(self, seconds: float) -> None:
        time.sleep(max(0.0, seconds))


def load_outcome(page_class: str | None, challenge_outcome: str | None) -> Outcome:
    if page_class == PageClass.BLOCKED.value:
        return Outcome.BLOCKED
    if page_class in UNRESOLVED_CLASSES:
        if challenge_outcome == ChallengeOutcome.CLEARED_AUTOMATICALLY.value:
            return Outcome.OK
        return Outcome.CHALLENGE
    if page_class == PageClass.CONSENT.value:
        return Outcome.CONSENT
    if page_class == PageClass.ERROR.value:
        return Outcome.ERROR
    return Outcome.OK


def worst_outcome(outcomes: Iterable[Outcome]) -> Outcome:
    ranked = (Outcome.BLOCKED, Outcome.CHALLENGE, Outcome.ERROR, Outcome.CONSENT)
    seen = set(outcomes)
    return next((outcome for outcome in ranked if outcome in seen), Outcome.OK)


def pacing_history(store: RunStore) -> list[Visit]:
    return [
        Visit(
            datetime.fromisoformat(str(record["at"])),
            str(record["site"]),
            str(record.get("vendor", "unattributed")),
            int(str(record.get("round", 0))),
        )
        for record in store.records(VISITS_FILE)
        if "at" in record and "site" in record
    ]


def wait_for_slot(
    history: Sequence[Visit], target: Target, clock: WallClock
) -> datetime:
    site = target.site or target.key
    now = clock.now()
    slot = earliest_visit(history, site, target.vendor, now)
    if slot > now:
        clock.sleep((slot - now).total_seconds())
    return clock.now()


def record_load(
    store: RunStore,
    history: list[Visit],
    *,
    part: str,
    target: Target,
    engine: str,
    round_index: int,
    at: datetime,
    load: Mapping[str, str | None] | None = None,
) -> Visit:
    site = (load or {}).get("site") or target.site or target.key
    vendor = (load or {}).get("vendor") or target.vendor
    visit = Visit(at, site, vendor, round_index)
    history.append(visit)
    store.append(
        VISITS_FILE,
        public_record(
            {
                "part": part,
                "target": target.key,
                "site": site,
                "vendor": vendor,
                "engine": engine,
                "round": round_index,
                "at": at.isoformat(timespec="seconds"),
                "page_class": (load or {}).get("page_class"),
                "challenge_outcome": (load or {}).get("challenge_outcome"),
            }
        ),
    )
    return visit


def replay_rules(
    records: Iterable[Mapping[str, object]], targets: Mapping[str, Target]
) -> StopRules:
    rules = StopRules()
    for record in records:
        target = targets.get(str(record.get("target")))
        outcome = record.get("outcome")
        if target is None or not isinstance(outcome, str) or "at" not in record:
            continue
        rules.record(
            target,
            int(str(record.get("round", 0))),
            Outcome(outcome),
            datetime.fromisoformat(str(record["at"])),
        )
    return rules
