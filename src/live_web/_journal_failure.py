"""Internal deterministic journal adapter for broker failure tests."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC, datetime

from .journal import (
    _JOURNAL_EVENT_TYPES,
    MAX_EVENT_BYTES,
    CaptureEvent,
    CommittedEvent,
    CredentialEvent,
    DriverFailureEvent,
    EventOutcome,
    HealthState,
    JournalError,
    JournalEvent,
    JournalHealth,
    JournalQuery,
    JournalValidationError,
    QueryPage,
    QueryScope,
    RequestEvent,
    RetainedRange,
    ScopeKind,
    SQLiteJournal,
    _timestamp_to_us,
)


@dataclass(frozen=True, slots=True)
class FailurePlan:
    """One-based operation ordinals that must fail."""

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
    """In-memory journal that injects failures at declared operation ordinals."""

    def __init__(self, plan: FailurePlan, clock: Callable[[], datetime]) -> None:
        self._plan = plan
        self._clock = clock
        self._records: list[CommittedEvent] = []
        self._attempts = {"append": 0, "commit": 0, "query": 0}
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

    def append(self, event: JournalEvent) -> CommittedEvent:
        self._require_open()
        if type(event) not in _JOURNAL_EVENT_TYPES:
            raise JournalValidationError("journal accepts only declared typed events")
        timestamp = self._clock()
        _timestamp_to_us(timestamp)
        if SQLiteJournal._event_size(event) > MAX_EVENT_BYTES:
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
        records = tuple(
            record
            for record in reversed(self._records)
            if self._matches(record, scope, query)
        )[: query.limit]
        projection = tuple(
            record for record in self._records if self._scope_matches(record, scope)
        )
        health = self.health()
        return QueryPage(
            records,
            RetainedRange(
                projection[0].sequence if projection else None,
                projection[-1].sequence if projection else None,
            ),
            sum(SQLiteJournal._event_size(record.event) for record in projection),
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
            sum(SQLiteJournal._event_size(record.event) for record in self._records),
            False,
        )

    def close(self) -> None:
        self._closed = True

    @staticmethod
    def _matches(
        record: CommittedEvent, scope: QueryScope, query: JournalQuery
    ) -> bool:
        event = record.event
        context = event.context
        if not _FailureInjectionJournal._scope_matches(record, scope):
            return False
        if (
            query.before_sequence is not None
            and record.sequence >= query.before_sequence
        ):
            return False
        if query.since is not None and record.timestamp < query.since:
            return False
        operation = (
            event.operation
            if isinstance(event, (RequestEvent, DriverFailureEvent, CaptureEvent))
            else None
        )
        if query.operation is not None and operation != query.operation:
            return False
        outcome = (
            event.outcome
            if isinstance(event, (RequestEvent, CredentialEvent))
            else EventOutcome.FAILED
            if isinstance(event, DriverFailureEvent)
            else None
        )
        if query.failed_only and outcome not in {
            EventOutcome.FAILED,
            EventOutcome.UNKNOWN,
        }:
            return False
        return query.trace_id is None or context.trace_id == query.trace_id

    @staticmethod
    def _scope_matches(record: CommittedEvent, scope: QueryScope) -> bool:
        return (
            not (scope.kind is ScopeKind.WORKSPACE or scope.workspace_id is not None)
            or record.event.context.scope.workspace_id == scope.workspace_id
        )

    def _require_open(self) -> None:
        if self._closed:
            raise JournalError("journal is closed")
