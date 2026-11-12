from __future__ import annotations

from collections.abc import Callable, Sequence
from dataclasses import dataclass
from datetime import UTC, date, datetime

from .journal import (
    MAX_EVENT_BYTES,
    CommittedEvent,
    HealthState,
    JournalError,
    JournalEvent,
    JournalHealth,
    JournalQuery,
    JournalValidationError,
    PageLoadReport,
    QueryPage,
    QueryScope,
    RetainedRange,
    UsageCount,
    UsageReport,
    _codec_for,
    _event_size,
    _query_plan,
    _timestamp_to_us,
)
from .site_pacing import SiteBreaker


@dataclass(frozen=True, slots=True)
class FailurePlan:
    open_on: frozenset[int] = frozenset()
    append_on: frozenset[int] = frozenset()
    commit_on: frozenset[int] = frozenset()
    query_on: frozenset[int] = frozenset()

    def __post_init__(self) -> None:
        for ordinals in (
            self.open_on,
            self.append_on,
            self.commit_on,
            self.query_on,
        ):
            if type(ordinals) is not frozenset or any(
                type(value) is not int or value <= 0 for value in ordinals
            ):
                raise JournalValidationError(
                    "failure ordinals must be positive integer frozensets"
                )
        if not self.open_on.issubset({1}):
            raise JournalValidationError("open failure ordinal can only be 1")


class _FailureInjectionJournal:
    def __init__(self, plan: FailurePlan, clock: Callable[[], datetime]) -> None:
        self._plan = plan
        self._clock = clock
        self._records: list[CommittedEvent] = []
        self._attempts = {"append": 0, "commit": 0, "query": 0}
        self._breakers: dict[str, SiteBreaker] = {}
        self._failed = False
        self._closed = False

    @classmethod
    def open(
        cls,
        plan: FailurePlan | None = None,
        *,
        clock: Callable[[], datetime] | None = None,
    ) -> _FailureInjectionJournal:
        selected = FailurePlan() if plan is None else plan
        if type(selected) is not FailurePlan:
            raise JournalValidationError("failure adapter requires a typed plan")
        if 1 in selected.open_on:
            raise JournalError("injected journal open failure")
        return cls(
            selected,
            (lambda: datetime.now(UTC)) if clock is None else clock,
        )

    def append(
        self, event: JournalEvent, *, usage: Sequence[UsageCount] = ()
    ) -> CommittedEvent:
        self._require_open()
        _codec_for(event)
        timestamp = self._clock()
        _timestamp_to_us(timestamp)
        if _event_size(event) > MAX_EVENT_BYTES:
            raise JournalValidationError(
                f"journal event exceeds the {MAX_EVENT_BYTES}-byte limit"
            )
        self._attempts["append"] += 1
        if self._attempts["append"] in self._plan.append_on:
            self._failed = True
            raise JournalError("injected journal append failure")
        sequence = len(self._records) + 1
        candidate = CommittedEvent(sequence, timestamp, event)
        self._attempts["commit"] += 1
        if self._attempts["commit"] in self._plan.commit_on:
            self._failed = True
            raise JournalError("injected journal commit failure")
        self._records.append(candidate)
        return candidate

    def page_load_report(
        self, days: int, *, split_by_launch: bool = False
    ) -> PageLoadReport:
        self._require_open()
        return PageLoadReport(days, (), ())

    def usage_report(self, days: int) -> UsageReport:
        self._require_open()
        return UsageReport(days, {})

    def exportable_rollups(self, day: date) -> dict[str, list[dict[str, object]]]:
        self._require_open()
        return {}

    def breaker_states(self) -> dict[str, SiteBreaker]:
        self._require_open()
        return dict(self._breakers)

    def save_breaker(self, site: str, breaker: SiteBreaker) -> None:
        self._require_open()
        self._breakers[site] = breaker

    def record_pacing_wait(self, site: str, wait_ms: int) -> None:
        self._require_open()

    def query(self, scope: QueryScope, query: JournalQuery) -> QueryPage:
        self._require_open()
        if type(scope) is not QueryScope or type(query) is not JournalQuery:
            raise JournalValidationError(
                "journal queries require typed scope and selectors"
            )
        self._attempts["query"] += 1
        if self._attempts["query"] in self._plan.query_on:
            self._failed = True
            raise JournalError("injected journal query failure")
        plan = _query_plan(scope, query)
        records = tuple(
            record
            for record in reversed(self._records)
            if all(entry.matches(record) for entry in plan.records)
        )[: query.limit]
        projection = tuple(
            record
            for record in self._records
            if all(entry.matches(record) for entry in plan.scope)
        )
        health = self.health()
        return QueryPage(
            records,
            RetainedRange(
                projection[0].sequence if projection else None,
                projection[-1].sequence if projection else None,
            ),
            sum(_event_size(record.event) for record in projection),
            health.pruning_occurred,
            health.state,
        )

    def health(self) -> JournalHealth:
        self._require_open()
        oldest = self._records[0].sequence if self._records else None
        newest = self._records[-1].sequence if self._records else None
        return JournalHealth(
            HealthState.FAILED if self._failed else HealthState.HEALTHY,
            RetainedRange(oldest, newest),
            sum(_event_size(record.event) for record in self._records),
            False,
        )

    def close(self) -> None:
        self._closed = True

    def _require_open(self) -> None:
        if self._closed:
            raise JournalError("journal is closed")
