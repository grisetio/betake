from __future__ import annotations

import os
import re
import sqlite3
import stat
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Any, Final, Protocol, TypeGuard
from uuid import UUID

from .diagnostics import DiagnosticStage, SanitizedCause
from .driver import BrowserMode, LaunchConfiguration
from .machine_identity import IdentityField
from .page_classifier import (
    FLAG_NAMES,
    LOOPBACK_SITE,
    MAX_SITE_LENGTH,
    PRIVATE_SITE,
    RULE_NAMES,
    ChallengeOutcome,
    PageClass,
)
from .protocol.errors import STABLE_ERROR_CODES
from .registry import RECOVERY_ARGUMENTS, CommandKind, command_for_operation
from .site_pacing import SiteBreaker

SCHEMA_VERSION: Final[int] = 11
CONSUMER_SCHEMA_VERSION: Final[int] = 10
USAGE_SCHEMA_VERSION: Final[int] = 9
SELF_MANAGED_SCHEMA_VERSION: Final[int] = 8
CHALLENGE_SCHEMA_VERSION: Final[int] = 7
PACING_SCHEMA_VERSION: Final[int] = 6
DETECTION_SCHEMA_VERSION: Final[int] = 5
PRE_DETECTION_SCHEMA_VERSION: Final[int] = 4
UNKNOWN_LAUNCH_CONFIG: Final[str] = "unknown"
MAX_REPORT_DAYS: Final[int] = 3_660
_LAUNCH_ID = re.compile(r"[0-9a-f]{16}")
_UNSCORED_CLASSES: Final[frozenset[PageClass]] = frozenset(
    {PageClass.OK, PageClass.UNCLASSIFIED}
)
DEFAULT_MAX_AGE: Final[timedelta] = timedelta(days=30)
DEFAULT_MAX_BYTES: Final[int] = 100 * 1024 * 1024
MAX_QUERY_RECORDS: Final[int] = 1_000
MAX_EVENT_BYTES: Final[int] = 4_096
MAX_SQLITE_INTEGER: Final[int] = (1 << 63) - 1
UNRECOGNIZED_OPERATION: Final[str] = "<unrecognized>"
RETIRED_OPERATIONS: Final[frozenset[str]] = frozenset(
    {
        "admin.workspace.create",
        "admin.workspace.list",
        "admin.workspace.rotate",
        "admin.workspace.close",
    }
)

_OPERATOR_EVENT_TYPES: Final[tuple[str, ...]] = (
    "ownership.tab_claimed",
    "ownership.tab_released",
    "ownership.unowned_tab_opened",
    "ownership.unowned_tab_closed",
)


def _is_workspace_identifier(value: object) -> TypeGuard[str]:
    return isinstance(value, str) and bool(value)


class JournalError(RuntimeError):
    pass


class JournalValidationError(ValueError):
    pass


class ScopeKind(StrEnum):
    SYSTEM = "system"
    WORKSPACE = "workspace"


class EventOutcome(StrEnum):
    SUCCEEDED = "succeeded"
    FAILED = "failed"
    REJECTED = "rejected"
    UNKNOWN = "unknown"


class RequestPhase(StrEnum):
    ACCEPTED = "accepted"
    QUEUED = "queued"
    EXECUTION_STARTED = "execution_started"
    TERMINAL = "terminal"


class BrokerPhase(StrEnum):
    STARTED = "started"
    CLEAN_STOPPED = "clean_stopped"
    JOURNAL_FAILED = "journal_failed"


class BrowserPhase(StrEnum):
    STARTING = "starting"
    STARTED = "started"
    STOPPING = "stopping"
    STOPPED = "stopped"
    FAILED = "failed"
    RECOVERY_STARTED = "recovery_started"
    RECOVERED = "recovered"


class HandoffPhase(StrEnum):
    STARTED = "started"
    TAKEN_BACK = "taken_back"
    DONE = "done"
    CANCELLED = "cancelled"
    TIMED_OUT = "timed_out"
    CLOSED = "closed"


class OwnershipKind(StrEnum):
    WORKSPACE_CREATED = "workspace_created"
    WORKSPACE_CLOSED = "workspace_closed"
    TAB_OPENED = "tab_opened"
    TAB_SELECTED = "tab_selected"
    TAB_CLOSED = "tab_closed"


class CredentialAction(StrEnum):
    CREATED = "created"
    ROTATED = "rotated"
    CLOSED = "closed"


class WarningKind(StrEnum):
    POPUP_LIMIT = "popup_limit"
    OUTPUT_BOUND = "output_bound"
    OUTPUT_TRUNCATED = "output_truncated"


class CapturePhase(StrEnum):
    ARMED = "armed"
    STOPPED = "stopped"
    COMPLETED = "completed"
    EXPIRED = "expired"
    PURGED = "purged"
    FAILED = "failed"


class StateDomain(StrEnum):
    BROKER = "broker"
    BROWSER = "browser"
    HANDOFF = "handoff"
    WORKSPACE = "workspace"
    TAB = "tab"
    CAPTURE = "capture"


class StateValue(StrEnum):
    ABSENT = "absent"
    ACTIVE = "active"
    ARMED = "armed"
    CLOSED = "closed"
    COMPLETED = "completed"
    EXPIRED = "expired"
    FAILED = "failed"
    INACTIVE = "inactive"
    JOURNAL_FAILED = "journal_failed"
    OWNED = "owned"
    RECOVERING = "recovering"
    RUNNING = "running"
    STARTING = "starting"
    STOPPED = "stopped"
    STOPPING = "stopping"


@dataclass(frozen=True, slots=True)
class StateTransition:
    domain: StateDomain
    previous: StateValue
    current: StateValue

    def __post_init__(self) -> None:
        if (
            type(self.domain) is not StateDomain
            or type(self.previous) is not StateValue
            or type(self.current) is not StateValue
        ):
            raise JournalValidationError("state transition must use declared values")


_BROKER_TRANSITIONS: Final[dict[BrokerPhase, StateTransition]] = {
    BrokerPhase.STARTED: StateTransition(
        StateDomain.BROKER, StateValue.STARTING, StateValue.RUNNING
    ),
    BrokerPhase.CLEAN_STOPPED: StateTransition(
        StateDomain.BROKER, StateValue.RUNNING, StateValue.STOPPED
    ),
    BrokerPhase.JOURNAL_FAILED: StateTransition(
        StateDomain.BROKER, StateValue.RUNNING, StateValue.JOURNAL_FAILED
    ),
}
_BROWSER_TRANSITIONS: Final[dict[BrowserPhase, StateTransition]] = {
    BrowserPhase.STARTING: StateTransition(
        StateDomain.BROWSER, StateValue.STOPPED, StateValue.STARTING
    ),
    BrowserPhase.STARTED: StateTransition(
        StateDomain.BROWSER, StateValue.STARTING, StateValue.RUNNING
    ),
    BrowserPhase.STOPPING: StateTransition(
        StateDomain.BROWSER, StateValue.RUNNING, StateValue.STOPPING
    ),
    BrowserPhase.STOPPED: StateTransition(
        StateDomain.BROWSER, StateValue.STOPPING, StateValue.STOPPED
    ),
    BrowserPhase.FAILED: StateTransition(
        StateDomain.BROWSER, StateValue.RUNNING, StateValue.FAILED
    ),
    BrowserPhase.RECOVERY_STARTED: StateTransition(
        StateDomain.BROWSER, StateValue.FAILED, StateValue.RECOVERING
    ),
    BrowserPhase.RECOVERED: StateTransition(
        StateDomain.BROWSER, StateValue.RECOVERING, StateValue.RUNNING
    ),
}
_HANDOFF_TRANSITIONS: Final[dict[HandoffPhase, StateTransition]] = {
    phase: (
        StateTransition(StateDomain.HANDOFF, StateValue.INACTIVE, StateValue.ACTIVE)
        if phase is HandoffPhase.STARTED
        else StateTransition(
            StateDomain.HANDOFF, StateValue.ACTIVE, StateValue.INACTIVE
        )
    )
    for phase in HandoffPhase
}
_OWNERSHIP_TRANSITIONS: Final[dict[OwnershipKind, StateTransition]] = {
    OwnershipKind.WORKSPACE_CREATED: StateTransition(
        StateDomain.WORKSPACE, StateValue.ABSENT, StateValue.ACTIVE
    ),
    OwnershipKind.WORKSPACE_CLOSED: StateTransition(
        StateDomain.WORKSPACE, StateValue.ACTIVE, StateValue.CLOSED
    ),
    OwnershipKind.TAB_OPENED: StateTransition(
        StateDomain.TAB, StateValue.ABSENT, StateValue.OWNED
    ),
    OwnershipKind.TAB_SELECTED: StateTransition(
        StateDomain.TAB, StateValue.OWNED, StateValue.OWNED
    ),
    OwnershipKind.TAB_CLOSED: StateTransition(
        StateDomain.TAB, StateValue.OWNED, StateValue.CLOSED
    ),
}
_CAPTURE_TRANSITIONS: Final[dict[CapturePhase, StateTransition]] = {
    CapturePhase.ARMED: StateTransition(
        StateDomain.CAPTURE, StateValue.INACTIVE, StateValue.ARMED
    ),
    CapturePhase.STOPPED: StateTransition(
        StateDomain.CAPTURE, StateValue.ARMED, StateValue.INACTIVE
    ),
    CapturePhase.COMPLETED: StateTransition(
        StateDomain.CAPTURE, StateValue.ARMED, StateValue.COMPLETED
    ),
    CapturePhase.EXPIRED: StateTransition(
        StateDomain.CAPTURE, StateValue.ARMED, StateValue.EXPIRED
    ),
    CapturePhase.PURGED: StateTransition(
        StateDomain.CAPTURE, StateValue.COMPLETED, StateValue.INACTIVE
    ),
    CapturePhase.FAILED: StateTransition(
        StateDomain.CAPTURE, StateValue.ARMED, StateValue.FAILED
    ),
}


@dataclass(frozen=True, slots=True)
class EventScope:
    kind: ScopeKind
    workspace_id: str | None = None

    def __post_init__(self) -> None:
        if type(self.kind) is not ScopeKind:
            raise JournalValidationError("scope kind must be a declared value")
        if self.kind is ScopeKind.WORKSPACE:
            if not _is_workspace_identifier(self.workspace_id):
                raise JournalValidationError(
                    "workspace scope must use a broker workspace ID"
                )
        elif self.workspace_id is not None:
            raise JournalValidationError(
                "only workspace scope can carry a workspace ID"
            )

    @classmethod
    def system(cls) -> EventScope:
        return cls(ScopeKind.SYSTEM)

    @classmethod
    def workspace(cls, workspace_id: str) -> EventScope:
        return cls(ScopeKind.WORKSPACE, workspace_id)


@dataclass(frozen=True, slots=True)
class QueryScope:
    kind: ScopeKind
    workspace_id: str | None = None

    def __post_init__(self) -> None:
        if type(self.kind) is not ScopeKind:
            raise JournalValidationError("scope kind must be a declared value")
        if self.kind is ScopeKind.SYSTEM:
            raise JournalValidationError("system scope cannot query the journal")
        if self.kind is ScopeKind.WORKSPACE:
            EventScope(self.kind, self.workspace_id)
        elif self.workspace_id is not None:
            EventScope.workspace(self.workspace_id)

    @classmethod
    def workspace(cls, workspace_id: str) -> QueryScope:
        return cls(ScopeKind.WORKSPACE, workspace_id)


@dataclass(frozen=True, slots=True)
class EventContext:
    broker_instance_id: UUID
    scope: EventScope
    trace_id: UUID | None = None
    browser_generation: int | None = None

    def __post_init__(self) -> None:
        if type(self.broker_instance_id) is not UUID:
            raise JournalValidationError("broker instance ID must be a UUID")
        if type(self.scope) is not EventScope:
            raise JournalValidationError("event scope must be typed")
        if self.trace_id is not None and type(self.trace_id) is not UUID:
            raise JournalValidationError("trace ID must be a UUID")
        if self.browser_generation is not None:
            _validate_nonnegative_integer(self.browser_generation, "browser generation")


class Export(StrEnum):
    LOCAL_ONLY = "local_only"
    EXPORTABLE = "exportable"


class ValueKind(StrEnum):
    DAY = "day"
    VERSION = "version"
    SKILL = "skill"
    OPERATION = "operation"
    ERROR_CODE = "error_code"
    OUTCOME = "outcome"
    COMMAND_KIND = "command_kind"
    RESULT_FLAG = "result_flag"
    GAP_BUCKET = "gap_bucket"
    COUNT_BUCKET = "count_bucket"
    ANSWER = "answer"
    COUNT = "count"
    SITE = "site"


class ResultFlag(StrEnum):
    NO_EFFECT = "no_effect"
    DOWNLOADS = "downloads"
    LATE_DOWNLOAD = "late_download"
    LOADING = "loading"


REQUEST_RESULT_FLAGS: Final[frozenset[ResultFlag]] = frozenset(ResultFlag) - {
    ResultFlag.LATE_DOWNLOAD
}


class GapBucket(StrEnum):
    FIRST = "first"
    UNDER_1S = "<1s"
    UNDER_5S = "1-5s"
    UNDER_30S = "5-30s"
    UNDER_2M = "30s-2m"
    UNDER_10M = "2-10m"
    LONGER = "10m+"


GAP_BUCKET_LIMITS_MS: Final[tuple[tuple[int, GapBucket], ...]] = (
    (1_000, GapBucket.UNDER_1S),
    (5_000, GapBucket.UNDER_5S),
    (30_000, GapBucket.UNDER_30S),
    (120_000, GapBucket.UNDER_2M),
    (600_000, GapBucket.UNDER_10M),
)


def gap_bucket(gap_ms: int | None) -> GapBucket:
    if gap_ms is None:
        return GapBucket.FIRST
    for limit, bucket in GAP_BUCKET_LIMITS_MS:
        if gap_ms < limit:
            return bucket
    return GapBucket.LONGER


class CountBucket(StrEnum):
    UNKNOWN = "unknown"
    NONE = "0"
    ONE = "1"
    TWO = "2"
    FEW = "3-5"
    SEVERAL = "6-10"
    MANY = "11-30"
    MOST = "31+"


COUNT_BUCKET_LIMITS: Final[tuple[tuple[int, CountBucket], ...]] = (
    (0, CountBucket.NONE),
    (1, CountBucket.ONE),
    (2, CountBucket.TWO),
    (5, CountBucket.FEW),
    (10, CountBucket.SEVERAL),
    (30, CountBucket.MANY),
)


def count_bucket(count: int | None) -> CountBucket:
    if count is None:
        return CountBucket.UNKNOWN
    for limit, bucket in COUNT_BUCKET_LIMITS:
        if count <= limit:
            return bucket
    return CountBucket.MOST


class Answer(StrEnum):
    YES = "yes"
    NO = "no"
    UNKNOWN = "unknown"
    NOT_APPLICABLE = "n/a"


def answer(value: bool | None) -> Answer:
    if value is None:
        return Answer.UNKNOWN
    return Answer.YES if value else Answer.NO


UNKNOWN_VALUE: Final[str] = "unknown"
MAX_DAILY_COUNT: Final[int] = 100_000_000
_VERSION_VALUE = re.compile(
    r"\d+\.\d+\.\d+(?:(?:a|b|rc|\.dev|\.post)\d+)?(?:\+[0-9a-z]{1,16})?"
)
_SKILL_HASH = re.compile(r"[0-9a-f]{16}")
_DAY_VALUE = re.compile(r"\d{4}-\d{2}-\d{2}")
_TAB_PSEUDONYM = re.compile(r"t[1-9][0-9]{0,3}")
_SITE_NAME = re.compile(
    r"(?=.{1,253}\Z)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
    r"(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+"
)
_IPV6_SITE = re.compile(r"[0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2,7}")


def is_skill_hash(value: object) -> bool:
    return isinstance(value, str) and _SKILL_HASH.fullmatch(value) is not None


def is_usage_site(value: object) -> bool:
    return isinstance(value, str) and (
        value in {LOOPBACK_SITE, PRIVATE_SITE}
        or _SITE_NAME.fullmatch(value) is not None
        or _IPV6_SITE.fullmatch(value) is not None
    )


def _is_day(value: object) -> bool:
    if not isinstance(value, str) or _DAY_VALUE.fullmatch(value) is None:
        return False
    try:
        date.fromisoformat(value)
    except ValueError:
        return False
    return True


def _is_operation_value(value: object) -> bool:
    return value == "" or (
        isinstance(value, str) and command_for_operation(value) is not None
    )


VALUE_CHECKS: Final[Mapping[ValueKind, Callable[[object], bool]]] = {
    ValueKind.DAY: _is_day,
    ValueKind.VERSION: lambda value: (
        value == UNKNOWN_VALUE
        or (isinstance(value, str) and _VERSION_VALUE.fullmatch(value) is not None)
    ),
    ValueKind.SKILL: lambda value: value == UNKNOWN_VALUE or is_skill_hash(value),
    ValueKind.OPERATION: _is_operation_value,
    ValueKind.ERROR_CODE: lambda value: value == "" or value in STABLE_ERROR_CODES,
    ValueKind.OUTCOME: lambda value: value in set(EventOutcome),
    ValueKind.COMMAND_KIND: lambda value: value in {kind.value for kind in CommandKind},
    ValueKind.RESULT_FLAG: lambda value: value in set(ResultFlag),
    ValueKind.GAP_BUCKET: lambda value: value in set(GapBucket),
    ValueKind.COUNT_BUCKET: lambda value: value in set(CountBucket),
    ValueKind.ANSWER: lambda value: value in set(Answer),
    ValueKind.COUNT: lambda value: type(value) is int and 0 < value < MAX_DAILY_COUNT,
    ValueKind.SITE: is_usage_site,
}
EXPORTABLE_KINDS: Final[frozenset[ValueKind]] = frozenset(ValueKind) - {ValueKind.SITE}


@dataclass(frozen=True, slots=True)
class UsageField:
    column: str
    consumer: str
    export: Export


USAGE_FIELDS: Final[tuple[UsageField, ...]] = (
    UsageField(
        "usage_tab",
        "Ordering commands on one tab for every usage rollup",
        Export.LOCAL_ONLY,
    ),
    UsageField(
        "ref_origin",
        "Tuning the post-handoff block and stale-ref rules",
        Export.EXPORTABLE,
    ),
    UsageField(
        "ref_age",
        "Tuning the post-handoff block and stale-ref rules",
        Export.EXPORTABLE,
    ),
    UsageField(
        "result_flags",
        "Regression signal for #461's late downloads and no-effect actions, "
        "and how often an action is caught by a slow page",
        Export.EXPORTABLE,
    ),
    UsageField(
        "late_download_after",
        "Regression signal for #461: the actions whose downloads arrived late "
        "and were reported with this request",
        Export.EXPORTABLE,
    ),
    UsageField(
        "hint_tags",
        "Evaluating the skill's prose against the hints agents follow (#462)",
        Export.EXPORTABLE,
    ),
    UsageField(
        "hint_followed",
        "Evaluating the skill's prose against the hints agents follow (#462)",
        Export.EXPORTABLE,
    ),
    UsageField("gap_ms", "Spotting polling and stalls", Export.LOCAL_ONLY),
    UsageField(
        "stderr_discarded",
        "Evaluating the skill's read-betake's-output prose",
        Export.EXPORTABLE,
    ),
    UsageField(
        "skill_hash",
        "Comparing usage before and after a skill prose change",
        Export.EXPORTABLE,
    ),
)


@dataclass(frozen=True, slots=True)
class RequestUsage:
    tab: str | None = None
    ref_origin: str | None = None
    ref_age: int | None = None
    flags: frozenset[ResultFlag] = frozenset()
    late_download_after: tuple[str, ...] = ()
    hint: tuple[str, ...] = ()
    followed_hint: bool | None = None
    gap_ms: int | None = None
    stderr_discarded: bool | None = None
    skill_hash: str | None = None

    def __post_init__(self) -> None:
        if self.tab is not None and not (
            isinstance(self.tab, str) and _TAB_PSEUDONYM.fullmatch(self.tab)
        ):
            raise JournalValidationError("tab must be a session tab pseudonym")
        if self.ref_origin is not None and (
            not isinstance(self.ref_origin, str)
            or command_for_operation(self.ref_origin) is None
        ):
            raise JournalValidationError("ref origin must be a declared operation")
        if (self.ref_origin is None) != (self.ref_age is None):
            raise JournalValidationError("ref origin and age are recorded together")
        if self.ref_age is not None:
            _validate_nonnegative_integer(self.ref_age, "ref age")
        if type(self.flags) is not frozenset or not all(
            type(flag) is ResultFlag and flag in REQUEST_RESULT_FLAGS
            for flag in self.flags
        ):
            raise JournalValidationError("result flags must be declared values")
        if type(self.late_download_after) is not tuple or not all(
            VALUE_CHECKS[ValueKind.OPERATION](action)
            for action in self.late_download_after
        ):
            raise JournalValidationError(
                "late downloads must name declared operations or no action"
            )
        if (
            type(self.hint) is not tuple
            or len(set(self.hint)) != len(self.hint)
            or not all(
                isinstance(tag, str) and tag in RECOVERY_ARGUMENTS for tag in self.hint
            )
        ):
            raise JournalValidationError("hint must name declared recovery tags")
        for name, flag in (
            ("hint followed", self.followed_hint),
            ("stderr discarded", self.stderr_discarded),
        ):
            if flag is not None and type(flag) is not bool:
                raise JournalValidationError(f"{name} must be a boolean")
        if self.gap_ms is not None:
            _validate_nonnegative_integer(self.gap_ms, "command gap")
        if self.skill_hash is not None and not is_skill_hash(self.skill_hash):
            raise JournalValidationError("skill hash must be a short hex digest")

    def columns(self) -> dict[str, object | None]:
        return {
            "usage_tab": self.tab,
            "ref_origin": self.ref_origin,
            "ref_age": self.ref_age,
            "result_flags": ",".join(sorted(self.flags)) or None,
            "late_download_after": (
                ",".join(self.late_download_after) if self.late_download_after else None
            ),
            "hint_tags": ",".join(self.hint) or None,
            "hint_followed": _flag_column(self.followed_hint),
            "gap_ms": self.gap_ms,
            "stderr_discarded": _flag_column(self.stderr_discarded),
            "skill_hash": self.skill_hash,
        }

    @classmethod
    def from_columns(cls, row: sqlite3.Row) -> RequestUsage | None:
        names = tuple(field.column for field in USAGE_FIELDS)
        if all(row[name] is None for name in names):
            return None
        return cls(
            tab=row["usage_tab"],
            ref_origin=row["ref_origin"],
            ref_age=row["ref_age"],
            flags=frozenset(
                ResultFlag(flag)
                for flag in (row["result_flags"] or "").split(",")
                if flag
            ),
            late_download_after=(
                ()
                if row["late_download_after"] is None
                else tuple(row["late_download_after"].split(","))
            ),
            hint=tuple(tag for tag in (row["hint_tags"] or "").split(",") if tag),
            followed_hint=_column_flag(row["hint_followed"]),
            gap_ms=row["gap_ms"],
            stderr_discarded=_column_flag(row["stderr_discarded"]),
            skill_hash=row["skill_hash"],
        )


def _flag_column(value: bool | None) -> int | None:
    return None if value is None else int(value)


def _column_flag(value: object) -> bool | None:
    if value is None:
        return None
    if value not in (0, 1) or type(value) is not int:
        raise JournalError("journal usage flag is malformed")
    return bool(value)


class UsageTable(StrEnum):
    COMMANDS = "usage_command_daily"
    FLAGS = "usage_flag_daily"
    REFS = "usage_ref_daily"
    AFTER_ERROR = "usage_after_error_daily"
    RECOVERY = "usage_recovery_daily"
    LOOPS = "usage_loop_daily"
    HANDOFF = "usage_handoff_daily"
    SITES = "usage_site_daily"


@dataclass(frozen=True, slots=True)
class RollupColumn:
    name: str
    kind: ValueKind


@dataclass(frozen=True, slots=True)
class RollupTable:
    name: UsageTable
    consumer: str
    export: Export
    keys: tuple[RollupColumn, ...]
    count: str

    def __post_init__(self) -> None:
        if self.export is Export.EXPORTABLE and not all(
            column.kind in EXPORTABLE_KINDS for column in self.columns
        ):
            raise ValueError(f"exportable rollup {self.name} holds a local-only value")

    @property
    def columns(self) -> tuple[RollupColumn, ...]:
        return (
            *ROLLUP_PREFIX,
            *self.keys,
            RollupColumn(self.count, ValueKind.COUNT),
        )

    @property
    def key_names(self) -> tuple[str, ...]:
        return tuple(column.name for column in (*ROLLUP_PREFIX, *self.keys))

    def statement(self) -> str:
        definitions = ", ".join(
            f"{column.name} TEXT NOT NULL" for column in (*ROLLUP_PREFIX, *self.keys)
        )
        return (
            f"CREATE TABLE {self.name} ({definitions}, "
            f"{self.count} INTEGER NOT NULL CHECK ({self.count} > 0), "
            f"PRIMARY KEY ({', '.join(self.key_names)})) WITHOUT ROWID"
        )


ROLLUP_PREFIX: Final[tuple[RollupColumn, ...]] = (
    RollupColumn("day", ValueKind.DAY),
    RollupColumn("betake_version", ValueKind.VERSION),
    RollupColumn("skill_hash", ValueKind.SKILL),
)
_OPERATION = RollupColumn("operation", ValueKind.OPERATION)
_OUTCOME = RollupColumn("outcome", ValueKind.OUTCOME)
_ERROR_CODE = RollupColumn("error_code", ValueKind.ERROR_CODE)
_KIND = RollupColumn("kind", ValueKind.COMMAND_KIND)


USAGE_TABLES: Final[Mapping[UsageTable, RollupTable]] = {
    table.name: table
    for table in (
        RollupTable(
            UsageTable.COMMANDS,
            "Spotting polling and stalls, and evaluating the "
            "read-betake's-output prose",
            Export.EXPORTABLE,
            (
                _OPERATION,
                _OUTCOME,
                _ERROR_CODE,
                RollupColumn("gap", ValueKind.GAP_BUCKET),
                RollupColumn("stderr_discarded", ValueKind.ANSWER),
            ),
            "commands",
        ),
        RollupTable(
            UsageTable.FLAGS,
            "Regression signal for #461's late downloads and no-effect actions, "
            "and how often an action is caught by a slow page",
            Export.EXPORTABLE,
            (_OPERATION, RollupColumn("flag", ValueKind.RESULT_FLAG)),
            "commands",
        ),
        RollupTable(
            UsageTable.REFS,
            "Tuning the post-handoff block and stale-ref rules",
            Export.EXPORTABLE,
            (
                _OPERATION,
                RollupColumn("ref_origin", ValueKind.OPERATION),
                RollupColumn("ref_age", ValueKind.COUNT_BUCKET),
                _OUTCOME,
                _ERROR_CODE,
            ),
            "uses",
        ),
        RollupTable(
            UsageTable.AFTER_ERROR,
            "What agents run after each error, and whether it follows the hint (#462)",
            Export.EXPORTABLE,
            (
                _OPERATION,
                _ERROR_CODE,
                RollupColumn("next_operation", ValueKind.OPERATION),
                RollupColumn("next_outcome", ValueKind.OUTCOME),
                RollupColumn("next_error_code", ValueKind.ERROR_CODE),
                RollupColumn("hint_followed", ValueKind.ANSWER),
            ),
            "commands",
        ),
        RollupTable(
            UsageTable.RECOVERY,
            "How many tries each error costs before a command of its kind "
            "succeeds on the tab",
            Export.EXPORTABLE,
            (
                _KIND,
                _ERROR_CODE,
                RollupColumn("tries", ValueKind.COUNT_BUCKET),
                RollupColumn("recovered_by", ValueKind.OPERATION),
                RollupColumn("preceded_by", ValueKind.OPERATION),
            ),
            "recoveries",
        ),
        RollupTable(
            UsageTable.LOOPS,
            "Retry loops: commands of one kind failing the same way in a row",
            Export.EXPORTABLE,
            (_KIND, _ERROR_CODE),
            "loops",
        ),
        RollupTable(
            UsageTable.HANDOFF,
            "Time from the end of a handoff to the first successful action",
            Export.EXPORTABLE,
            (
                RollupColumn("first_action", ValueKind.OPERATION),
                RollupColumn("gap", ValueKind.GAP_BUCKET),
                RollupColumn("refused", ValueKind.COUNT_BUCKET),
            ),
            "handoffs",
        ),
        RollupTable(
            UsageTable.SITES,
            "Per-site friction in the usage report",
            Export.LOCAL_ONLY,
            (RollupColumn("site", ValueKind.SITE), _OPERATION, _OUTCOME, _ERROR_CODE),
            "commands",
        ),
    )
}
USAGE_LOOP_LENGTH: Final[int] = 3


@dataclass(frozen=True, slots=True)
class UsageCount:
    table: UsageTable
    keys: tuple[str, ...]
    betake_version: str
    skill_hash: str

    def __post_init__(self) -> None:
        if type(self.table) is not UsageTable:
            raise JournalValidationError("usage rollup must be declared")
        declared = USAGE_TABLES[self.table]
        if type(self.keys) is not tuple or len(self.keys) != len(declared.keys):
            raise JournalValidationError("usage rollup keys do not match the table")
        for column, value in (
            (ROLLUP_PREFIX[1], self.betake_version),
            (ROLLUP_PREFIX[2], self.skill_hash),
            *zip(declared.keys, self.keys, strict=True),
        ):
            if not VALUE_CHECKS[column.kind](value):
                raise JournalValidationError(
                    f"usage rollup {column.name} is not a {column.kind.value} value"
                )


@dataclass(frozen=True, slots=True)
class RequestEvent:
    context: EventContext
    phase: RequestPhase
    operation: str
    outcome: EventOutcome | None = None
    error_code: str | None = None
    queue_duration_us: int | None = None
    execution_duration_us: int | None = None
    usage: RequestUsage | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if self.context.trace_id is None:
            raise JournalValidationError("request events require a trace ID")
        if self.usage is not None and (
            type(self.usage) is not RequestUsage
            or self.phase is not RequestPhase.TERMINAL
        ):
            raise JournalValidationError("only terminal request events carry usage")
        if type(self.phase) is not RequestPhase:
            raise JournalValidationError("request phase must be a declared value")
        if not isinstance(self.operation, str) or (
            self.operation != UNRECOGNIZED_OPERATION
            and self.operation not in RETIRED_OPERATIONS
            and command_for_operation(self.operation) is None
        ):
            raise JournalValidationError(
                "operation must be declared or use the sanitized unknown value"
            )
        if self.outcome is not None and type(self.outcome) is not EventOutcome:
            raise JournalValidationError("outcome must be a declared value")
        if self.error_code is not None and self.error_code not in STABLE_ERROR_CODES:
            raise JournalValidationError("error code must be a stable operation code")
        for name, value in (
            ("queue duration", self.queue_duration_us),
            ("execution duration", self.execution_duration_us),
        ):
            if value is not None:
                _validate_nonnegative_integer(value, name)
        if self.phase is RequestPhase.TERMINAL:
            if self.outcome is None:
                raise JournalValidationError(
                    "terminal request events require an outcome"
                )
        elif self.outcome is not None:
            raise JournalValidationError(
                "only terminal request events carry an outcome"
            )
        if self.phase is not RequestPhase.TERMINAL and self.error_code is not None:
            raise JournalValidationError(
                "only terminal request events carry an error code"
            )
        if self.outcome is EventOutcome.SUCCEEDED and self.error_code is not None:
            raise JournalValidationError(
                "successful request events cannot carry an error code"
            )
        if self.phase in {RequestPhase.ACCEPTED, RequestPhase.QUEUED} and (
            self.queue_duration_us is not None or self.execution_duration_us is not None
        ):
            raise JournalValidationError(
                "request durations are not available in this phase"
            )
        if (
            self.phase is RequestPhase.EXECUTION_STARTED
            and self.execution_duration_us is not None
        ):
            raise JournalValidationError(
                "execution start cannot carry execution duration"
            )

    @property
    def event_type(self) -> str:
        return f"request.{self.phase.value}"


@dataclass(frozen=True, slots=True)
class DriverFailureEvent:
    context: EventContext
    operation: str
    stage: DiagnosticStage
    cause: SanitizedCause

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext or self.context.trace_id is None:
            raise JournalValidationError(
                "driver failures require a typed trace context"
            )
        if (
            not isinstance(self.operation, str)
            or command_for_operation(self.operation) is None
        ):
            raise JournalValidationError(
                "operation must be declared by the command registry"
            )
        if type(self.stage) is not DiagnosticStage:
            raise JournalValidationError("diagnostic stage must be a declared value")
        if type(self.cause) is not SanitizedCause:
            raise JournalValidationError("sanitized cause must be a declared value")

    @property
    def event_type(self) -> str:
        return "driver.failure"


@dataclass(frozen=True, slots=True)
class BrokerEvent:
    context: EventContext
    phase: BrokerPhase

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.phase) is not BrokerPhase:
            raise JournalValidationError("broker phase must be a declared value")

    @property
    def event_type(self) -> str:
        return f"broker.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        return _BROKER_TRANSITIONS[self.phase]


@dataclass(frozen=True, slots=True)
class BrowserEvent:
    context: EventContext
    phase: BrowserPhase
    outcome: EventOutcome = EventOutcome.SUCCEEDED
    error_code: str | None = None
    previous_state: StateValue | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.phase) is not BrowserPhase:
            raise JournalValidationError("browser phase must be a declared value")
        if type(self.outcome) is not EventOutcome:
            raise JournalValidationError("browser outcome must be declared")
        if self.error_code is not None and self.error_code not in STABLE_ERROR_CODES:
            raise JournalValidationError("error code must be a stable operation code")
        if self.outcome is EventOutcome.SUCCEEDED and self.error_code is not None:
            raise JournalValidationError(
                "successful browser events cannot carry errors"
            )
        if self.phase is BrowserPhase.FAILED:
            if self.outcome is EventOutcome.SUCCEEDED:
                raise JournalValidationError("failed browser events require a failure")
        elif self.outcome is not EventOutcome.SUCCEEDED or self.error_code is not None:
            raise JournalValidationError("only failed browser events carry failures")
        if self.previous_state is not None:
            if type(self.previous_state) is not StateValue:
                raise JournalValidationError("browser state must be declared")
            allowed_previous = {
                BrowserPhase.STARTING: {StateValue.STOPPED, StateValue.FAILED},
                BrowserPhase.FAILED: {
                    StateValue.RUNNING,
                    StateValue.STARTING,
                    StateValue.STOPPING,
                    StateValue.RECOVERING,
                },
            }.get(self.phase, {_BROWSER_TRANSITIONS[self.phase].previous})
            if self.previous_state not in allowed_previous:
                raise JournalValidationError(
                    "browser transition has an invalid previous state"
                )
            if self.previous_state is _BROWSER_TRANSITIONS[self.phase].previous:
                object.__setattr__(self, "previous_state", None)

    @property
    def event_type(self) -> str:
        return f"browser.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        transition = _BROWSER_TRANSITIONS[self.phase]
        return StateTransition(
            transition.domain,
            transition.previous if self.previous_state is None else self.previous_state,
            transition.current,
        )


@dataclass(frozen=True, slots=True)
class HandoffEvent:
    context: EventContext
    phase: HandoffPhase

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.phase) is not HandoffPhase:
            raise JournalValidationError("handoff phase must be a declared value")
        if self.context.scope.kind is not ScopeKind.WORKSPACE:
            raise JournalValidationError("handoff events belong to a workspace")

    @property
    def event_type(self) -> str:
        return f"handoff.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        return _HANDOFF_TRANSITIONS[self.phase]


@dataclass(frozen=True, slots=True)
class OwnershipEvent:
    context: EventContext
    kind: OwnershipKind

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.kind) is not OwnershipKind:
            raise JournalValidationError("ownership kind must be a declared value")

    @property
    def event_type(self) -> str:
        return f"ownership.{self.kind.value}"

    @property
    def transition(self) -> StateTransition:
        return _OWNERSHIP_TRANSITIONS[self.kind]


@dataclass(frozen=True, slots=True)
class CredentialEvent:
    context: EventContext
    action: CredentialAction
    outcome: EventOutcome
    error_code: str | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.action) is not CredentialAction:
            raise JournalValidationError("credential action must be a declared value")
        if type(self.outcome) is not EventOutcome:
            raise JournalValidationError("outcome must be a declared value")
        if self.error_code is not None and self.error_code not in STABLE_ERROR_CODES:
            raise JournalValidationError("error code must be a stable operation code")
        if self.outcome is EventOutcome.SUCCEEDED and self.error_code is not None:
            raise JournalValidationError(
                "successful credential events cannot carry errors"
            )

    @property
    def event_type(self) -> str:
        return f"credential.{self.action.value}"

    @property
    def operation(self) -> str:
        return {
            CredentialAction.CREATED: "admin.workspace.create",
            CredentialAction.ROTATED: "admin.workspace.rotate",
            CredentialAction.CLOSED: "admin.workspace.close",
        }[self.action]


@dataclass(frozen=True, slots=True)
class WarningEvent:
    context: EventContext
    kind: WarningKind

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.kind) is not WarningKind:
            raise JournalValidationError("warning kind must be a declared value")

    @property
    def event_type(self) -> str:
        return f"warning.{self.kind.value}"


@dataclass(frozen=True, slots=True)
class RetentionEvent:
    context: EventContext
    pruned_records: int

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        _validate_nonnegative_integer(self.pruned_records, "pruned record count")

    @property
    def event_type(self) -> str:
        return "retention"


@dataclass(frozen=True, slots=True)
class CaptureEvent:
    context: EventContext
    phase: CapturePhase
    operation: str
    artifact_id: UUID | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.phase) is not CapturePhase:
            raise JournalValidationError("capture phase must be a declared value")
        if (
            not isinstance(self.operation, str)
            or command_for_operation(self.operation) is None
        ):
            raise JournalValidationError(
                "operation must be declared by the command registry"
            )
        if self.artifact_id is not None and type(self.artifact_id) is not UUID:
            raise JournalValidationError("capture artifact ID must be a UUID")
        if self.phase is not CapturePhase.COMPLETED and self.artifact_id is not None:
            raise JournalValidationError(
                "only completed capture events carry an artifact ID"
            )

    @property
    def event_type(self) -> str:
        return f"capture.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        return _CAPTURE_TRANSITIONS[self.phase]


@dataclass(frozen=True, slots=True)
class PageLoadEvent:
    context: EventContext
    site: str | None
    page_class: PageClass
    vendor: str | None = None
    rule: str | None = None
    http_status: int | None = None
    flags: tuple[str, ...] = ()
    launch_config: str = UNKNOWN_LAUNCH_CONFIG
    challenge_outcome: ChallengeOutcome | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if self.site is not None and (
            not isinstance(self.site, str)
            or not 0 < len(self.site) <= MAX_SITE_LENGTH
            or any(character.isspace() for character in self.site)
        ):
            raise JournalValidationError("page load site must be a bounded name")
        if type(self.page_class) is not PageClass:
            raise JournalValidationError("page class must be a declared value")
        if self.page_class in _UNSCORED_CLASSES:
            if self.vendor is not None or self.rule is not None:
                raise JournalValidationError(
                    "only matched page classes carry a vendor and rule"
                )
        elif (
            not isinstance(self.vendor, str)
            or not self.vendor
            or self.rule not in RULE_NAMES
        ):
            raise JournalValidationError(
                "matched page classes require a vendor and a declared rule"
            )
        if self.http_status is not None and (
            type(self.http_status) is not int or not 100 <= self.http_status <= 599
        ):
            raise JournalValidationError("HTTP status must be between 100 and 599")
        if (
            type(self.flags) is not tuple
            or len(set(self.flags)) != len(self.flags)
            or not set(self.flags) <= FLAG_NAMES
        ):
            raise JournalValidationError(
                "page flags must be declared note or suspect rules"
            )
        if self.launch_config != UNKNOWN_LAUNCH_CONFIG and not (
            isinstance(self.launch_config, str)
            and _LAUNCH_ID.fullmatch(self.launch_config)
        ):
            raise JournalValidationError("launch configuration ID is malformed")
        if self.challenge_outcome is not None and (
            type(self.challenge_outcome) is not ChallengeOutcome
            or self.page_class is not PageClass.CHALLENGE
        ):
            raise JournalValidationError(
                "only challenge page loads carry a challenge outcome"
            )

    @property
    def event_type(self) -> str:
        return "page.load"


@dataclass(frozen=True, slots=True)
class LaunchEvent:
    context: EventContext
    configuration: LaunchConfiguration

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        configuration = self.configuration
        if (
            type(configuration) is not LaunchConfiguration
            or type(configuration.browser_mode) is not BrowserMode
            or not isinstance(configuration.browser_build, str)
            or not configuration.browser_build
            or type(configuration.addons) is not tuple
            or not all(
                isinstance(addon, str) and addon for addon in configuration.addons
            )
            or not isinstance(configuration.identity_digest, str)
            or not _LAUNCH_ID.fullmatch(configuration.identity_digest)
        ):
            raise JournalValidationError("launch configuration must be typed")

    @property
    def event_type(self) -> str:
        return "launch.configured"


@dataclass(frozen=True, slots=True)
class MachineIdentityEvent:
    context: EventContext
    field: IdentityField
    old: str | None
    new: str

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.field) is not IdentityField:
            raise JournalValidationError("identity field must be a declared value")
        if not isinstance(self.new, str) or not (
            self.old is None or isinstance(self.old, str)
        ):
            raise JournalValidationError("identity values must be text")

    @property
    def event_type(self) -> str:
        return f"machine_identity.{self.field.value}"


JournalEvent = (
    RequestEvent
    | DriverFailureEvent
    | BrokerEvent
    | BrowserEvent
    | HandoffEvent
    | OwnershipEvent
    | CredentialEvent
    | WarningEvent
    | RetentionEvent
    | CaptureEvent
    | PageLoadEvent
    | LaunchEvent
    | MachineIdentityEvent
)

_TransitionEvent = (
    BrokerEvent | BrowserEvent | HandoffEvent | OwnershipEvent | CaptureEvent
)
_DETECTION_COLUMNS: Final[tuple[tuple[str, str], ...]] = (
    ("site", "TEXT"),
    ("page_class", "TEXT"),
    ("vendor", "TEXT"),
    ("rule", "TEXT"),
    ("http_status", "INTEGER"),
    ("page_flags", "TEXT"),
    ("launch_config", "TEXT"),
    ("browser_mode", "TEXT"),
    ("browser_build", "TEXT"),
    ("addons", "TEXT"),
    ("identity_digest", "TEXT"),
)
_UNREAD_EVENT_COLUMN: Final[str] = "site"
_STORED_DETECTION_COLUMNS: Final[tuple[tuple[str, str], ...]] = tuple(
    column for column in _DETECTION_COLUMNS if column[0] != _UNREAD_EVENT_COLUMN
)
_CHALLENGE_COLUMNS: Final[tuple[tuple[str, str], ...]] = (
    ("challenge_outcome", "TEXT"),
)
_USAGE_COLUMNS: Final[tuple[tuple[str, str], ...]] = (
    ("usage_tab", "TEXT"),
    ("ref_origin", "TEXT"),
    ("ref_age", "INTEGER"),
    ("result_flags", "TEXT"),
    ("late_download_after", "TEXT"),
    ("hint_tags", "TEXT"),
    ("hint_followed", "INTEGER"),
    ("gap_ms", "INTEGER"),
    ("stderr_discarded", "INTEGER"),
    ("skill_hash", "TEXT"),
)
_PRE_SITE_DROP_COLUMNS: Final[tuple[str, ...]] = (
    "sequence",
    "timestamp_us",
    "event_type",
    "broker_instance_id",
    "trace_id",
    "scope_kind",
    "workspace_id",
    "operation",
    "browser_generation",
    "outcome",
    "error_code",
    "queue_duration_us",
    "execution_duration_us",
    "state_domain",
    "state_from",
    "state_to",
    "diagnostic_stage",
    "sanitized_cause",
    "event_count",
    "record_bytes",
    "artifact_id",
    *(name for name, _ in _DETECTION_COLUMNS),
    *(name for name, _ in _CHALLENGE_COLUMNS),
    *(name for name, _ in _USAGE_COLUMNS),
)
_JOURNAL_COLUMNS: Final[tuple[str, ...]] = tuple(
    name for name in _PRE_SITE_DROP_COLUMNS if name != _UNREAD_EVENT_COLUMN
)
_PRE_USAGE_COLUMNS: Final[tuple[str, ...]] = _PRE_SITE_DROP_COLUMNS[
    : -len(_USAGE_COLUMNS)
]
_PRE_CHALLENGE_COLUMNS: Final[tuple[str, ...]] = _PRE_USAGE_COLUMNS[
    : -len(_CHALLENGE_COLUMNS)
]
_PRE_DETECTION_COLUMNS: Final[tuple[str, ...]] = _PRE_CHALLENGE_COLUMNS[
    : -len(_DETECTION_COLUMNS)
]
_LAUNCH_CONFIGURATION_COLUMNS: Final[tuple[str, ...]] = (
    "config_id",
    "browser_mode",
    "browser_build",
    "addons",
    "identity_digest",
)
_UNREAD_LAUNCH_COLUMN: Final[str] = "first_seen_us"
_DETECTION_TABLES: Final[tuple[str, ...]] = (
    """
    CREATE TABLE launch_configurations (
        config_id TEXT PRIMARY KEY,
        browser_mode TEXT NOT NULL,
        browser_build TEXT NOT NULL,
        addons TEXT NOT NULL,
        identity_digest TEXT NOT NULL
    )
    """,
    """
    CREATE TABLE page_load_daily (
        day TEXT NOT NULL,
        site TEXT NOT NULL,
        page_class TEXT NOT NULL,
        vendor TEXT NOT NULL,
        launch_config TEXT NOT NULL,
        loads INTEGER NOT NULL CHECK (loads > 0),
        PRIMARY KEY (day, site, page_class, vendor, launch_config)
    ) WITHOUT ROWID
    """,
)
_PACING_TABLES: Final[tuple[str, ...]] = (
    """
    CREATE TABLE site_breaker (
        site TEXT PRIMARY KEY,
        level INTEGER NOT NULL CHECK (level > 0),
        reopens_at INTEGER NOT NULL
    ) WITHOUT ROWID
    """,
    """
    CREATE TABLE pacing_wait_daily (
        day TEXT NOT NULL,
        site TEXT NOT NULL,
        waits INTEGER NOT NULL CHECK (waits > 0),
        wait_ms INTEGER NOT NULL CHECK (wait_ms >= 0),
        PRIMARY KEY (day, site)
    ) WITHOUT ROWID
    """,
)
_JOURNAL_FIELDS: Final[tuple[str, ...]] = (
    "operation",
    "outcome",
    "error_code",
    "queue_duration_us",
    "execution_duration_us",
    "state_domain",
    "state_from",
    "state_to",
    "diagnostic_stage",
    "sanitized_cause",
    "event_count",
    "artifact_id",
    *(name for name, _ in _STORED_DETECTION_COLUMNS),
    *(name for name, _ in _CHALLENGE_COLUMNS),
    *(name for name, _ in _USAGE_COLUMNS),
)
_IMMUTABILITY_TRIGGER: Final[str] = """
    CREATE TRIGGER journal_events_immutable
        BEFORE UPDATE ON journal_events
        BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END
"""
_USAGE_TABLE_STATEMENTS: Final[tuple[str, ...]] = tuple(
    table.statement() for table in USAGE_TABLES.values()
)
_L = Export.LOCAL_ONLY
_E = Export.EXPORTABLE
JOURNAL_EXPORT: Final[Mapping[str, Mapping[str, Export]]] = {
    "journal_metadata": {
        "singleton": _L,
        "schema_version": _E,
        "pruning_occurred": _E,
    },
    "sqlite_sequence": {"name": _L, "seq": _L},
    "journal_events": {
        "sequence": _L,
        "timestamp_us": _L,
        "event_type": _E,
        "broker_instance_id": _L,
        "trace_id": _L,
        "scope_kind": _E,
        "workspace_id": _L,
        "operation": _E,
        "browser_generation": _E,
        "outcome": _E,
        "error_code": _E,
        "queue_duration_us": _L,
        "execution_duration_us": _L,
        "state_domain": _E,
        "state_from": _L,
        "state_to": _L,
        "diagnostic_stage": _E,
        "sanitized_cause": _E,
        "event_count": _E,
        "record_bytes": _E,
        "artifact_id": _L,
        "page_class": _E,
        "vendor": _E,
        "rule": _E,
        "http_status": _E,
        "page_flags": _E,
        "launch_config": _L,
        "browser_mode": _E,
        "browser_build": _L,
        "addons": _L,
        "identity_digest": _L,
        "challenge_outcome": _E,
        **{field.column: field.export for field in USAGE_FIELDS},
    },
    "launch_configurations": {
        "config_id": _L,
        "browser_mode": _L,
        "browser_build": _L,
        "addons": _L,
        "identity_digest": _L,
    },
    "page_load_daily": {
        "day": _L,
        "site": _L,
        "page_class": _L,
        "vendor": _L,
        "launch_config": _L,
        "loads": _L,
    },
    "site_breaker": {"site": _L, "level": _L, "reopens_at": _L},
    "pacing_wait_daily": {"day": _L, "site": _L, "waits": _L, "wait_ms": _L},
    **{
        table.name: {column.name: table.export for column in table.columns}
        for table in USAGE_TABLES.values()
    },
}

SHOWN_IN_LOGS: Final = "betake logs: shown to diagnose a failure"
_DETECTION = "betake detection report"
JOURNAL_CONSUMERS: Final[Mapping[str, Mapping[str, str]]] = {
    "journal_metadata": {
        "singleton": "Journal open: the one metadata row",
        "schema_version": "Journal open: migrating an older schema in place",
        "pruning_occurred": "betake logs: saying older records were pruned",
    },
    "sqlite_sequence": {
        "name": "SQLite AUTOINCREMENT: never reusing a pruned sequence",
        "seq": "SQLite AUTOINCREMENT: never reusing a pruned sequence",
    },
    "journal_events": {
        "sequence": "betake logs paging, and size pruning oldest first",
        "timestamp_us": "Age pruning, betake logs --since, and the benchmark timeline",
        "event_type": "Benchmark trace request and fault counts, "
        "and betake logs decoding each record by its type",
        "broker_instance_id": SHOWN_IN_LOGS,
        "trace_id": SHOWN_IN_LOGS,
        "scope_kind": SHOWN_IN_LOGS,
        "workspace_id": "betake logs: showing a session only its own records",
        "operation": "Benchmark trace operation counts, and betake logs --operation",
        "browser_generation": SHOWN_IN_LOGS,
        "outcome": "betake logs --failed",
        "error_code": "Benchmark trace tool faults and timeline",
        "queue_duration_us": "Benchmark trace tool time and timeline",
        "execution_duration_us": "Benchmark trace tool time and timeline",
        "state_domain": SHOWN_IN_LOGS,
        "state_from": SHOWN_IN_LOGS,
        "state_to": SHOWN_IN_LOGS,
        "diagnostic_stage": "Benchmark trace refusal faults",
        "sanitized_cause": SHOWN_IN_LOGS,
        "event_count": SHOWN_IN_LOGS,
        "record_bytes": "Size pruning oldest first",
        "artifact_id": SHOWN_IN_LOGS,
        **{
            name: SHOWN_IN_LOGS
            for name, _ in (
                *_STORED_DETECTION_COLUMNS,
                *_CHALLENGE_COLUMNS,
                *_USAGE_COLUMNS,
            )
        },
    },
    "launch_configurations": {
        "config_id": f"{_DETECTION} --by-launch",
        "browser_mode": f"{_DETECTION} --by-launch",
        "browser_build": f"{_DETECTION} --by-launch",
        "addons": f"{_DETECTION} --by-launch",
        "identity_digest": f"{_DETECTION} --by-launch",
    },
    "page_load_daily": {
        "day": _DETECTION,
        "site": _DETECTION,
        "page_class": _DETECTION,
        "vendor": _DETECTION,
        "launch_config": f"{_DETECTION} --by-launch",
        "loads": _DETECTION,
    },
    "site_breaker": {
        "site": "Site pacing: restoring each site's breaker after a restart",
        "level": "Site pacing: restoring each site's breaker after a restart",
        "reopens_at": "Site pacing: restoring each site's breaker after a restart",
    },
    "pacing_wait_daily": {
        "day": _DETECTION,
        "site": _DETECTION,
        "waits": _DETECTION,
        "wait_ms": _DETECTION,
    },
    **{
        table.name: {column.name: table.consumer for column in table.columns}
        for table in USAGE_TABLES.values()
    },
}


@dataclass(frozen=True, slots=True)
class _EventCodec[E: JournalEvent]:
    fields: Callable[[E], dict[str, object | None]]
    payload: Callable[[E], tuple[str, ...]]
    decode: Callable[[EventContext, sqlite3.Row, str], JournalEvent]
    operation: Callable[[E], str | None]
    outcome: Callable[[E], EventOutcome | None]
    name: str = ""
    prefix: str = ""


def _transition_fields(event: _TransitionEvent) -> dict[str, object | None]:
    transition = event.transition
    return {
        "state_domain": transition.domain.value,
        "state_from": transition.previous.value,
        "state_to": transition.current.value,
    }


_EVENT_CODECS: Final[dict[type[JournalEvent], _EventCodec[Any]]] = {
    RequestEvent: _EventCodec[RequestEvent](
        fields=lambda event: {
            "operation": event.operation,
            "outcome": None if event.outcome is None else event.outcome.value,
            "error_code": event.error_code,
            "queue_duration_us": event.queue_duration_us,
            "execution_duration_us": event.execution_duration_us,
            **({} if event.usage is None else event.usage.columns()),
        },
        payload=lambda event: (
            event.operation,
            "" if event.outcome is None else event.outcome.value,
            event.error_code or "",
            *(
                ()
                if event.usage is None
                else (
                    "" if value is None else str(value)
                    for value in event.usage.columns().values()
                )
            ),
        ),
        decode=lambda context, row, discriminator: RequestEvent(
            context=context,
            phase=RequestPhase(discriminator),
            operation=row["operation"],
            outcome=None if row["outcome"] is None else EventOutcome(row["outcome"]),
            error_code=row["error_code"],
            queue_duration_us=row["queue_duration_us"],
            execution_duration_us=row["execution_duration_us"],
            usage=RequestUsage.from_columns(row),
        ),
        operation=lambda event: event.operation,
        outcome=lambda event: event.outcome,
        prefix="request.",
    ),
    DriverFailureEvent: _EventCodec[DriverFailureEvent](
        fields=lambda event: {
            "operation": event.operation,
            "outcome": EventOutcome.FAILED.value,
            "diagnostic_stage": event.stage.value,
            "sanitized_cause": event.cause.value,
        },
        payload=lambda event: (
            event.operation,
            event.stage.value,
            event.cause.value,
        ),
        decode=lambda context, row, discriminator: DriverFailureEvent(
            context=context,
            operation=row["operation"],
            stage=DiagnosticStage(row["diagnostic_stage"]),
            cause=SanitizedCause(row["sanitized_cause"]),
        ),
        operation=lambda event: event.operation,
        outcome=lambda event: EventOutcome.FAILED,
        name="driver.failure",
    ),
    BrokerEvent: _EventCodec[BrokerEvent](
        fields=_transition_fields,
        payload=lambda event: (event.phase.value,),
        decode=lambda context, row, discriminator: BrokerEvent(
            context=context, phase=BrokerPhase(discriminator)
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="broker.",
    ),
    BrowserEvent: _EventCodec[BrowserEvent](
        fields=lambda event: {
            **_transition_fields(event),
            "outcome": event.outcome.value,
            "error_code": event.error_code,
        },
        payload=lambda event: (
            event.phase.value,
            event.outcome.value,
            event.error_code or "",
            event.transition.previous.value,
        ),
        decode=lambda context, row, discriminator: BrowserEvent(
            context=context,
            phase=BrowserPhase(discriminator),
            outcome=EventOutcome(row["outcome"]),
            error_code=row["error_code"],
            previous_state=StateValue(row["state_from"]),
        ),
        operation=lambda event: None,
        outcome=lambda event: event.outcome,
        prefix="browser.",
    ),
    HandoffEvent: _EventCodec[HandoffEvent](
        fields=_transition_fields,
        payload=lambda event: (event.phase.value,),
        decode=lambda context, row, discriminator: HandoffEvent(
            context=context, phase=HandoffPhase(discriminator)
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="handoff.",
    ),
    OwnershipEvent: _EventCodec[OwnershipEvent](
        fields=_transition_fields,
        payload=lambda event: (event.kind.value,),
        decode=lambda context, row, discriminator: OwnershipEvent(
            context=context, kind=OwnershipKind(discriminator)
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="ownership.",
    ),
    CredentialEvent: _EventCodec[CredentialEvent](
        fields=lambda event: {
            "operation": event.operation,
            "outcome": event.outcome.value,
            "error_code": event.error_code,
        },
        payload=lambda event: (
            event.operation,
            event.action.value,
            event.outcome.value,
            event.error_code or "",
        ),
        decode=lambda context, row, discriminator: CredentialEvent(
            context=context,
            action=CredentialAction(discriminator),
            outcome=EventOutcome(row["outcome"]),
            error_code=row["error_code"],
        ),
        operation=lambda event: event.operation,
        outcome=lambda event: event.outcome,
        prefix="credential.",
    ),
    WarningEvent: _EventCodec[WarningEvent](
        fields=lambda event: {},
        payload=lambda event: (event.kind.value,),
        decode=lambda context, row, discriminator: WarningEvent(
            context=context, kind=WarningKind(discriminator)
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="warning.",
    ),
    RetentionEvent: _EventCodec[RetentionEvent](
        fields=lambda event: {"event_count": event.pruned_records},
        payload=lambda event: (str(event.pruned_records),),
        decode=lambda context, row, discriminator: RetentionEvent(
            context=context, pruned_records=row["event_count"]
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        name="retention",
    ),
    CaptureEvent: _EventCodec[CaptureEvent](
        fields=lambda event: {
            **_transition_fields(event),
            "operation": event.operation,
            "artifact_id": (
                None if event.artifact_id is None else str(event.artifact_id)
            ),
        },
        payload=lambda event: (
            event.operation,
            event.phase.value,
            "" if event.artifact_id is None else str(event.artifact_id),
        ),
        decode=lambda context, row, discriminator: CaptureEvent(
            context=context,
            phase=CapturePhase(discriminator),
            operation=row["operation"],
            artifact_id=(
                None if row["artifact_id"] is None else UUID(row["artifact_id"])
            ),
        ),
        operation=lambda event: event.operation,
        outcome=lambda event: None,
        prefix="capture.",
    ),
    PageLoadEvent: _EventCodec[PageLoadEvent](
        fields=lambda event: {
            "page_class": event.page_class.value,
            "vendor": event.vendor,
            "rule": event.rule,
            "http_status": event.http_status,
            "page_flags": ",".join(event.flags) or None,
            "launch_config": event.launch_config,
            "challenge_outcome": (
                None
                if event.challenge_outcome is None
                else event.challenge_outcome.value
            ),
        },
        payload=lambda event: (
            event.page_class.value,
            event.vendor or "",
            event.rule or "",
            "" if event.http_status is None else str(event.http_status),
            ",".join(event.flags),
            event.launch_config,
            "" if event.challenge_outcome is None else event.challenge_outcome.value,
        ),
        decode=lambda context, row, discriminator: PageLoadEvent(
            context=context,
            site=None,
            page_class=PageClass(row["page_class"]),
            vendor=row["vendor"],
            rule=row["rule"],
            http_status=row["http_status"],
            flags=tuple(row["page_flags"].split(",")) if row["page_flags"] else (),
            launch_config=row["launch_config"],
            challenge_outcome=(
                None
                if row["challenge_outcome"] is None
                else ChallengeOutcome(row["challenge_outcome"])
            ),
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        name="page.load",
    ),
    LaunchEvent: _EventCodec[LaunchEvent](
        fields=lambda event: {
            "launch_config": event.configuration.config_id,
            "browser_mode": event.configuration.browser_mode.value,
            "browser_build": event.configuration.browser_build,
            "addons": ",".join(event.configuration.addons),
            "identity_digest": event.configuration.identity_digest,
        },
        payload=lambda event: (
            event.configuration.config_id,
            event.configuration.browser_mode.value,
            event.configuration.browser_build,
            ",".join(event.configuration.addons),
            event.configuration.identity_digest,
        ),
        decode=lambda context, row, discriminator: LaunchEvent(
            context=context,
            configuration=LaunchConfiguration(
                browser_mode=BrowserMode(row["browser_mode"]),
                browser_build=row["browser_build"],
                addons=tuple(row["addons"].split(",")) if row["addons"] else (),
                identity_digest=row["identity_digest"],
            ),
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        name="launch.configured",
    ),
    MachineIdentityEvent: _EventCodec[MachineIdentityEvent](
        fields=lambda event: {"state_from": event.old, "state_to": event.new},
        payload=lambda event: (event.old or "", event.new),
        decode=lambda context, row, discriminator: MachineIdentityEvent(
            context=context,
            field=IdentityField(discriminator),
            old=row["state_from"],
            new=row["state_to"],
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="machine_identity.",
    ),
}

_CODEC_BY_NAME: Final[dict[str, _EventCodec[Any]]] = {
    codec.name: codec for codec in _EVENT_CODECS.values() if codec.name
}
_CODEC_BY_PREFIX: Final[dict[str, _EventCodec[Any]]] = {
    codec.prefix: codec for codec in _EVENT_CODECS.values() if codec.prefix
}


def _codec_for(event: JournalEvent) -> _EventCodec[Any]:
    codec = _EVENT_CODECS.get(type(event))
    if codec is None:
        raise JournalValidationError("journal accepts only declared typed events")
    return codec


def _codec_for_stored_name(
    event_type: object,
) -> tuple[_EventCodec[Any], str] | None:
    if not isinstance(event_type, str):
        return None
    named = _CODEC_BY_NAME.get(event_type)
    if named is not None:
        return named, ""
    for prefix, codec in _CODEC_BY_PREFIX.items():
        if event_type.startswith(prefix):
            return codec, event_type[len(prefix) :]
    return None


def _encoded_fields(event: JournalEvent) -> dict[str, object | None]:
    fields: dict[str, object | None] = {name: None for name in _JOURNAL_FIELDS}
    fields.update(_codec_for(event).fields(event))
    return fields


def _event_size(event: JournalEvent) -> int:
    codec = _codec_for(event)
    context = event.context
    values = (
        event.event_type,
        str(context.broker_instance_id),
        "" if context.trace_id is None else str(context.trace_id),
        context.scope.kind.value,
        context.scope.workspace_id or "",
        *codec.payload(event),
    )
    return 64 + sum(len(value.encode("utf-8")) for value in values)


def _decode(row: sqlite3.Row) -> CommittedEvent:
    found = _codec_for_stored_name(row["event_type"])
    if found is None:
        raise JournalError("journal contains an unknown event type")
    codec, discriminator = found
    context = EventContext(
        broker_instance_id=UUID(row["broker_instance_id"]),
        trace_id=None if row["trace_id"] is None else UUID(row["trace_id"]),
        scope=EventScope(ScopeKind(row["scope_kind"]), row["workspace_id"]),
        browser_generation=row["browser_generation"],
    )
    event = codec.decode(context, row, discriminator)
    if any(row[key] != value for key, value in _encoded_fields(event).items()):
        raise JournalError("journal event fields do not match the event type")
    if (
        type(row["sequence"]) is not int
        or row["sequence"] <= 0
        or type(row["timestamp_us"]) is not int
        or row["record_bytes"] != _event_size(event)
        or row["record_bytes"] > MAX_EVENT_BYTES
    ):
        raise JournalError("journal event envelope is malformed")
    return CommittedEvent(
        row["sequence"], _timestamp_from_us(row["timestamp_us"]), event
    )


@dataclass(frozen=True, slots=True)
class CommittedEvent:
    sequence: int
    timestamp: datetime
    event: JournalEvent


_PROJECTED_SCOPE_KINDS: Final[Mapping[ScopeKind, str]] = {
    ScopeKind.WORKSPACE: "session"
}


def project_record(record: CommittedEvent) -> dict[str, object]:

    event = record.event
    context = event.context
    document: dict[str, object] = {
        "sequence": record.sequence,
        "timestamp": record.timestamp.isoformat(timespec="microseconds").replace(
            "+00:00", "Z"
        ),
        "event_type": event.event_type,
        "broker_instance_id": str(context.broker_instance_id),
        "scope_kind": _PROJECTED_SCOPE_KINDS.get(
            context.scope.kind, context.scope.kind.value
        ),
    }
    if context.trace_id is not None:
        document["trace_id"] = str(context.trace_id)
    if context.scope.workspace_id is not None:
        document["session_id"] = context.scope.workspace_id
    if context.browser_generation is not None:
        document["browser_generation"] = context.browser_generation
    document.update(
        {
            name: value
            for name, value in _encoded_fields(event).items()
            if value is not None
        }
    )
    return document


@dataclass(frozen=True, slots=True)
class RetainedRange:
    oldest_sequence: int | None
    newest_sequence: int | None


class HealthState(StrEnum):
    HEALTHY = "healthy"
    FAILED = "failed"


@dataclass(frozen=True, slots=True)
class JournalHealth:
    state: HealthState
    retained_range: RetainedRange
    approximate_size_bytes: int
    pruning_occurred: bool


@dataclass(frozen=True, slots=True)
class JournalQuery:
    limit: int = 100
    before_sequence: int | None = None
    since: datetime | None = None
    operation: str | None = None
    failed_only: bool = False
    trace_id: UUID | None = None

    def __post_init__(self) -> None:
        if type(self.limit) is not int or not 1 <= self.limit <= MAX_QUERY_RECORDS:
            raise JournalValidationError(
                f"query limit must be between 1 and {MAX_QUERY_RECORDS}"
            )
        if self.before_sequence is not None:
            _validate_nonnegative_integer(self.before_sequence, "before sequence")
            if self.before_sequence == 0:
                raise JournalValidationError("before sequence must be positive")
        if self.since is not None:
            _timestamp_to_us(self.since)
        if self.operation is not None and (
            not isinstance(self.operation, str)
            or command_for_operation(self.operation) is None
        ):
            raise JournalValidationError("query operation must be declared")
        if type(self.failed_only) is not bool:
            raise JournalValidationError("failed-only selector must be boolean")
        if self.trace_id is not None and type(self.trace_id) is not UUID:
            raise JournalValidationError("query trace ID must be a UUID")


@dataclass(frozen=True, slots=True)
class QueryPage:
    records: tuple[CommittedEvent, ...]
    retained_range: RetainedRange
    approximate_size_bytes: int
    pruning_occurred: bool
    health: HealthState


@dataclass(frozen=True, slots=True)
class _QueryFilter:
    sql: str
    parameters: tuple[object, ...]
    matches: Callable[[CommittedEvent], bool]


@dataclass(frozen=True, slots=True)
class _QueryPlan:
    scope: tuple[_QueryFilter, ...]
    records: tuple[_QueryFilter, ...]


def _query_plan(scope: QueryScope, query: JournalQuery) -> _QueryPlan:
    scope_filters: list[_QueryFilter] = []
    if scope.kind is ScopeKind.WORKSPACE or scope.workspace_id is not None:
        workspace_id = scope.workspace_id
        scope_filters.append(
            _QueryFilter(
                "workspace_id = ?",
                (workspace_id,),
                lambda record: record.event.context.scope.workspace_id == workspace_id,
            )
        )
    filters = list(scope_filters)
    if query.before_sequence is not None:
        before = query.before_sequence
        filters.append(
            _QueryFilter(
                "sequence < ?",
                (before,),
                lambda record: record.sequence < before,
            )
        )
    if query.since is not None:
        since_us = _timestamp_to_us(query.since)
        filters.append(
            _QueryFilter(
                "timestamp_us >= ?",
                (since_us,),
                lambda record: _timestamp_to_us(record.timestamp) >= since_us,
            )
        )
    if query.operation is not None:
        operation = query.operation
        filters.append(
            _QueryFilter(
                "operation = ?",
                (operation,),
                lambda record: (
                    _codec_for(record.event).operation(record.event) == operation
                ),
            )
        )
    if query.failed_only:
        filters.append(
            _QueryFilter(
                "outcome IN ('failed', 'rejected', 'unknown')",
                (),
                lambda record: (
                    _codec_for(record.event).outcome(record.event)
                    in {
                        EventOutcome.FAILED,
                        EventOutcome.REJECTED,
                        EventOutcome.UNKNOWN,
                    }
                ),
            )
        )
    if query.trace_id is not None:
        trace_id = query.trace_id
        filters.append(
            _QueryFilter(
                "trace_id = ?",
                (str(trace_id),),
                lambda record: record.event.context.trace_id == trace_id,
            )
        )
    return _QueryPlan(tuple(scope_filters), tuple(filters))


@dataclass(frozen=True, slots=True)
class RetentionPolicy:
    max_age: timedelta = DEFAULT_MAX_AGE
    max_bytes: int = DEFAULT_MAX_BYTES

    def __post_init__(self) -> None:
        if not isinstance(self.max_age, timedelta) or self.max_age <= timedelta(0):
            raise JournalValidationError("retention age must be positive")
        if type(self.max_bytes) is not int or self.max_bytes <= 0:
            raise JournalValidationError("retention bytes must be positive")


def _validate_nonnegative_integer(value: object, name: str) -> None:
    if type(value) is not int or not 0 <= value <= MAX_SQLITE_INTEGER:
        raise JournalValidationError(
            f"{name} must be between 0 and {MAX_SQLITE_INTEGER}"
        )


def _timestamp_to_us(value: datetime) -> int:
    if (
        not isinstance(value, datetime)
        or value.tzinfo is None
        or value.utcoffset() != timedelta(0)
    ):
        raise JournalValidationError("journal timestamps must be UTC-aware")
    return int(value.timestamp() * 1_000_000)


def _timestamp_from_us(value: int) -> datetime:
    return datetime.fromtimestamp(value / 1_000_000, tz=UTC)


def _verify_private_directory(path: Path) -> None:
    try:
        metadata = path.lstat()
    except OSError as error:
        raise JournalError("journal directory is unavailable") from error
    if (
        not stat.S_ISDIR(metadata.st_mode)
        or stat.S_IMODE(metadata.st_mode) != 0o700
        or metadata.st_uid != os.geteuid()
    ):
        raise JournalError(
            "journal directory has unsafe type, ownership, or permissions"
        )


def _verify_private_file(path: Path) -> None:
    try:
        metadata = path.lstat()
    except OSError as error:
        raise JournalError("journal file is unavailable") from error
    if (
        not stat.S_ISREG(metadata.st_mode)
        or stat.S_IMODE(metadata.st_mode) != 0o600
        or metadata.st_uid != os.geteuid()
    ):
        raise JournalError("journal file has unsafe type, ownership, or permissions")


def _existing_path(path: Path) -> bool:
    try:
        path.lstat()
    except FileNotFoundError:
        return False
    return True


@dataclass(frozen=True, slots=True)
class PageLoadRow:
    site: str
    launch_config: str | None
    loads: int
    classes: Mapping[PageClass, int]
    vendors: Mapping[str, int]

    @property
    def non_ok_rate(self) -> float:
        flagged = sum(
            count
            for page_class, count in self.classes.items()
            if page_class not in _UNSCORED_CLASSES
        )
        return flagged / self.loads


@dataclass(frozen=True, slots=True)
class PacingRow:
    site: str
    waits: int
    wait_ms: int


@dataclass(frozen=True, slots=True)
class PageLoadReport:
    days: int
    rows: tuple[PageLoadRow, ...]
    launches: tuple[LaunchConfiguration, ...]
    pacing: tuple[PacingRow, ...] = ()


def _build_report(
    days: int,
    split_by_launch: bool,
    counts: list[tuple[str, str, str, str, int]],
    launches: Mapping[str, LaunchConfiguration],
    pacing: tuple[PacingRow, ...],
) -> PageLoadReport:
    grouped: dict[tuple[str, str | None], dict[PageClass, int]] = {}
    vendors: dict[tuple[str, str | None], dict[str, int]] = {}
    for site, launch_config, page_class, vendor, loads in counts:
        key = (site, launch_config if split_by_launch else None)
        classes = grouped.setdefault(key, dict.fromkeys(PageClass, 0))
        classes[PageClass(page_class)] += loads
        if vendor:
            by_vendor = vendors.setdefault(key, {})
            by_vendor[vendor] = by_vendor.get(vendor, 0) + loads
    rows = [
        PageLoadRow(
            site=site,
            launch_config=launch_config,
            loads=sum(classes.values()),
            classes=classes,
            vendors=dict(sorted(vendors.get((site, launch_config), {}).items())),
        )
        for (site, launch_config), classes in grouped.items()
    ]
    rows.sort(key=lambda row: (-row.non_ok_rate, -row.loads, row.site))
    used = sorted(
        {row.launch_config for row in rows if row.launch_config is not None}
        & launches.keys()
    )
    return PageLoadReport(
        days, tuple(rows), tuple(launches[key] for key in used), pacing
    )


def project_report(report: PageLoadReport) -> dict[str, object]:
    return {
        "days": report.days,
        "rows": [
            {
                "site": row.site,
                "loads": row.loads,
                "non_ok_rate": round(row.non_ok_rate, 4),
                "classes": {
                    page_class.value: count
                    for page_class, count in row.classes.items()
                    if count
                },
                "vendors": dict(row.vendors),
                **({} if row.launch_config is None else {"launch": row.launch_config}),
            }
            for row in report.rows
        ],
        "launches": [
            {
                "launch": launch.config_id,
                "browser_mode": launch.browser_mode.value,
                "browser_build": launch.browser_build,
                "addons": list(launch.addons),
                "identity_digest": launch.identity_digest,
            }
            for launch in report.launches
        ],
        "pacing": [
            {"site": row.site, "waits": row.waits, "wait_ms": row.wait_ms}
            for row in report.pacing
        ],
    }


class UsageSection(StrEnum):
    LOOPS = "loops"
    AFTER_ERROR = "after_error"
    RECOVERY = "recovery"
    FLAGS = "flags"
    HANDOFF = "handoff"
    REFS = "refs"
    SITES = "sites"
    GAPS = "gaps"
    SKILLS = "skills"


@dataclass(frozen=True, slots=True)
class _UsageView:
    table: UsageTable
    keys: tuple[str, ...]
    where: str = ""
    order: str = ""


_USAGE_VIEWS: Final[Mapping[UsageSection, _UsageView]] = {
    UsageSection.LOOPS: _UsageView(UsageTable.LOOPS, ("kind", "error_code")),
    UsageSection.AFTER_ERROR: _UsageView(
        UsageTable.AFTER_ERROR,
        USAGE_TABLES[UsageTable.AFTER_ERROR].key_names[len(ROLLUP_PREFIX) :],
    ),
    UsageSection.RECOVERY: _UsageView(
        UsageTable.RECOVERY,
        USAGE_TABLES[UsageTable.RECOVERY].key_names[len(ROLLUP_PREFIX) :],
    ),
    UsageSection.FLAGS: _UsageView(
        UsageTable.FLAGS,
        ("operation", "flag"),
        order=f"flag = '{ResultFlag.LATE_DOWNLOAD.value}' DESC, ",
    ),
    UsageSection.HANDOFF: _UsageView(
        UsageTable.HANDOFF, ("first_action", "gap", "refused")
    ),
    UsageSection.REFS: _UsageView(
        UsageTable.REFS,
        USAGE_TABLES[UsageTable.REFS].key_names[len(ROLLUP_PREFIX) :],
    ),
    UsageSection.SITES: _UsageView(
        UsageTable.SITES,
        USAGE_TABLES[UsageTable.SITES].key_names[len(ROLLUP_PREFIX) :],
        where=f" AND outcome != '{EventOutcome.SUCCEEDED.value}'",
    ),
    UsageSection.GAPS: _UsageView(UsageTable.COMMANDS, ("gap", "stderr_discarded")),
    UsageSection.SKILLS: _UsageView(
        UsageTable.COMMANDS, ("betake_version", "skill_hash")
    ),
}
USAGE_REPORT_ROWS: Final[int] = 20


@dataclass(frozen=True, slots=True)
class UsageReport:
    days: int
    sections: Mapping[UsageSection, tuple[Mapping[str, object], ...]]


def project_usage_report(report: UsageReport) -> dict[str, object]:
    return {
        "days": report.days,
        "sections": [
            {"name": section.value, "rows": [dict(row) for row in rows]}
            for section, rows in report.sections.items()
        ],
    }


class OperationalJournal(Protocol):
    def append(
        self, event: JournalEvent, *, usage: Sequence[UsageCount] = ()
    ) -> CommittedEvent: ...

    def usage_report(self, days: int) -> UsageReport: ...

    def exportable_rollups(self, day: date) -> dict[str, list[dict[str, object]]]: ...

    def page_load_report(
        self, days: int, *, split_by_launch: bool = False
    ) -> PageLoadReport: ...

    def breaker_states(self) -> dict[str, SiteBreaker]: ...

    def save_breaker(self, site: str, breaker: SiteBreaker) -> None: ...

    def record_pacing_wait(self, site: str, wait_ms: int) -> None: ...

    def query(self, scope: QueryScope, query: JournalQuery) -> QueryPage: ...

    def health(self) -> JournalHealth: ...

    def close(self) -> None: ...


class SQLiteJournal:
    def __init__(
        self,
        directory: Path,
        connection: sqlite3.Connection,
        clock: Callable[[], datetime],
        retention: RetentionPolicy,
    ) -> None:
        self._directory = directory
        self._path = directory / "operational-journal.sqlite3"
        self._connection = connection
        self._clock = clock
        self._retention = retention
        self._failed = False

    @classmethod
    def open(
        cls,
        directory: Path,
        *,
        clock: Callable[[], datetime] | None = None,
        retention: RetentionPolicy | None = None,
    ) -> SQLiteJournal:
        directory = Path(directory)
        connection: sqlite3.Connection | None = None
        try:
            directory.mkdir(mode=0o700, parents=False, exist_ok=False)
        except FileExistsError:
            pass
        except OSError as error:
            raise JournalError(
                "journal directory could not be created safely"
            ) from error
        try:
            _verify_private_directory(directory)
            path = directory / "operational-journal.sqlite3"
            sidecars = (
                directory / "operational-journal.sqlite3-wal",
                directory / "operational-journal.sqlite3-shm",
                directory / "operational-journal.sqlite3-journal",
            )
            created = not _existing_path(path)
            if created:
                flags = os.O_CREAT | os.O_EXCL | os.O_RDWR
                if hasattr(os, "O_NOFOLLOW"):
                    flags |= os.O_NOFOLLOW
                descriptor = os.open(path, flags, 0o600)
                os.close(descriptor)
            else:
                _verify_private_file(path)
            for sidecar in sidecars:
                if _existing_path(sidecar):
                    _verify_private_file(sidecar)
            connection = sqlite3.connect(path, isolation_level=None)
            connection.row_factory = sqlite3.Row
            connection.execute("PRAGMA journal_mode = WAL")
            connection.execute("PRAGMA synchronous = FULL")
            if created:
                cls._create_schema(connection)
            cls._validate_schema(connection)
            try:
                for row in connection.execute("SELECT * FROM journal_events"):
                    _decode(row)
            except (
                JournalError,
                JournalValidationError,
                IndexError,
                KeyError,
                TypeError,
                ValueError,
                OverflowError,
                sqlite3.Error,
            ) as error:
                raise JournalError("journal records are malformed") from error
            _verify_private_file(path)
            for sidecar in sidecars:
                if _existing_path(sidecar):
                    _verify_private_file(sidecar)
        except (OSError, sqlite3.Error, JournalError) as error:
            if connection is not None:
                try:
                    connection.close()
                except sqlite3.Error:
                    pass
            if isinstance(error, JournalError):
                raise
            raise JournalError("journal storage is corrupt or incompatible") from error
        instance = cls(
            directory,
            connection,
            (lambda: datetime.now(UTC)) if clock is None else clock,
            RetentionPolicy() if retention is None else retention,
        )
        try:
            instance._prune()
        except JournalError:
            instance.close()
            raise
        return instance

    @staticmethod
    def _create_schema(connection: sqlite3.Connection) -> None:
        added_columns = ", ".join(
            f"{name} {kind}"
            for name, kind in (
                *_STORED_DETECTION_COLUMNS,
                *_CHALLENGE_COLUMNS,
                *_USAGE_COLUMNS,
            )
        )
        connection.executescript(
            f"""
            BEGIN IMMEDIATE;
            CREATE TABLE journal_metadata (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                schema_version INTEGER NOT NULL,
                pruning_occurred INTEGER NOT NULL CHECK (pruning_occurred IN (0, 1))
            );
            INSERT INTO journal_metadata VALUES (1, {SCHEMA_VERSION}, 0);
            CREATE TABLE journal_events (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_us INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                broker_instance_id TEXT NOT NULL,
                trace_id TEXT,
                scope_kind TEXT NOT NULL,
                workspace_id TEXT,
                operation TEXT,
                browser_generation INTEGER,
                outcome TEXT,
                error_code TEXT,
                queue_duration_us INTEGER,
                execution_duration_us INTEGER,
                state_domain TEXT,
                state_from TEXT,
                state_to TEXT,
                diagnostic_stage TEXT,
                sanitized_cause TEXT,
                event_count INTEGER,
                record_bytes INTEGER NOT NULL,
                artifact_id TEXT,
                {added_columns}
            );
            CREATE INDEX journal_events_scope_sequence
                ON journal_events(workspace_id, sequence DESC);
            CREATE INDEX journal_events_trace_sequence
                ON journal_events(trace_id, sequence);
            {_IMMUTABILITY_TRIGGER};
            {";".join(_DETECTION_TABLES + _PACING_TABLES + _USAGE_TABLE_STATEMENTS)};
            COMMIT;
            """
        )

    @staticmethod
    def _migrate_pre_detection_schema(connection: sqlite3.Connection) -> None:
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns != _PRE_DETECTION_COLUMNS:
            raise JournalError("journal schema columns are missing or malformed")
        try:
            connection.execute("BEGIN IMMEDIATE")
            for name, kind in _DETECTION_COLUMNS:
                connection.execute(
                    f"ALTER TABLE journal_events ADD COLUMN {name} {kind}"
                )
            for statement in _DETECTION_TABLES:
                connection.execute(statement)
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (DETECTION_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_pacing_schema(connection: sqlite3.Connection) -> None:
        try:
            connection.execute("BEGIN IMMEDIATE")
            for statement in _PACING_TABLES:
                connection.execute(statement)
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (PACING_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_challenge_schema(connection: sqlite3.Connection) -> None:
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns != _PRE_CHALLENGE_COLUMNS:
            raise JournalError("journal schema columns are missing or malformed")
        try:
            connection.execute("BEGIN IMMEDIATE")
            for name, kind in _CHALLENGE_COLUMNS:
                connection.execute(
                    f"ALTER TABLE journal_events ADD COLUMN {name} {kind}"
                )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (CHALLENGE_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_self_managed_schema(connection: sqlite3.Connection) -> None:
        retired = ", ".join("?" for _ in RETIRED_OPERATIONS)
        removed_events = ", ".join("?" for _ in _OPERATOR_EVENT_TYPES)
        try:
            connection.execute("BEGIN IMMEDIATE")
            connection.execute(
                f"""
                DELETE FROM journal_events
                WHERE scope_kind = 'administrator'
                    OR event_type LIKE 'takeover.%'
                    OR event_type IN ({removed_events})
                    OR (operation LIKE 'admin.%' AND operation NOT IN ({retired}))
                """,
                (*_OPERATOR_EVENT_TYPES, *sorted(RETIRED_OPERATIONS)),
            )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (SELF_MANAGED_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_usage_schema(connection: sqlite3.Connection) -> None:
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns != _PRE_USAGE_COLUMNS:
            raise JournalError("journal schema columns are missing or malformed")
        try:
            connection.execute("BEGIN IMMEDIATE")
            for name, kind in _USAGE_COLUMNS:
                connection.execute(
                    f"ALTER TABLE journal_events ADD COLUMN {name} {kind}"
                )
            for statement in _USAGE_TABLE_STATEMENTS:
                connection.execute(statement)
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (USAGE_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_consumer_schema(connection: sqlite3.Connection) -> None:
        columns = tuple(
            row[1]
            for row in connection.execute("PRAGMA table_info(launch_configurations)")
        )
        if columns not in {
            _LAUNCH_CONFIGURATION_COLUMNS,
            (*_LAUNCH_CONFIGURATION_COLUMNS, _UNREAD_LAUNCH_COLUMN),
        }:
            raise JournalError("journal schema columns are missing or malformed")
        try:
            connection.execute("BEGIN IMMEDIATE")
            if columns != _LAUNCH_CONFIGURATION_COLUMNS:
                connection.execute(
                    "ALTER TABLE launch_configurations "
                    f"DROP COLUMN {_UNREAD_LAUNCH_COLUMN}"
                )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (CONSUMER_SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _migrate_pre_site_drop_schema(connection: sqlite3.Connection) -> None:
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns not in {_JOURNAL_COLUMNS, _PRE_SITE_DROP_COLUMNS}:
            raise JournalError("journal schema columns are missing or malformed")
        try:
            connection.execute("BEGIN IMMEDIATE")
            if columns != _JOURNAL_COLUMNS:
                connection.execute("DROP TRIGGER journal_events_immutable")
                connection.execute(
                    f"""
                    UPDATE journal_events
                    SET record_bytes = record_bytes
                        - length(CAST({_UNREAD_EVENT_COLUMN} AS BLOB))
                    WHERE {_UNREAD_EVENT_COLUMN} IS NOT NULL
                    """
                )
                connection.execute(
                    f"ALTER TABLE journal_events DROP COLUMN {_UNREAD_EVENT_COLUMN}"
                )
                connection.execute(_IMMUTABILITY_TRIGGER)
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (SCHEMA_VERSION,),
            )
            connection.execute("COMMIT")
        except sqlite3.Error as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _validate_schema(connection: sqlite3.Connection) -> None:
        check = connection.execute("PRAGMA quick_check").fetchone()
        if check is None or check[0] != "ok":
            raise JournalError("journal integrity check failed")
        try:
            row = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()
        except sqlite3.Error as error:
            raise JournalError("journal schema is missing or malformed") from error
        if row is not None and row[0] == PRE_DETECTION_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_detection_schema(connection)
            row = (DETECTION_SCHEMA_VERSION,)
        if row is not None and row[0] == DETECTION_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_pacing_schema(connection)
            row = (PACING_SCHEMA_VERSION,)
        if row is not None and row[0] == PACING_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_challenge_schema(connection)
            row = (CHALLENGE_SCHEMA_VERSION,)
        if row is not None and row[0] == CHALLENGE_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_self_managed_schema(connection)
            row = (SELF_MANAGED_SCHEMA_VERSION,)
        if row is not None and row[0] == SELF_MANAGED_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_usage_schema(connection)
            row = (USAGE_SCHEMA_VERSION,)
        if row is not None and row[0] == USAGE_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_consumer_schema(connection)
            row = (CONSUMER_SCHEMA_VERSION,)
        if row is not None and row[0] == CONSUMER_SCHEMA_VERSION:
            SQLiteJournal._migrate_pre_site_drop_schema(connection)
            row = (SCHEMA_VERSION,)
        if row is None or row[0] != SCHEMA_VERSION:
            raise JournalError("journal schema version is unsupported")
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns != _JOURNAL_COLUMNS:
            raise JournalError("journal schema columns are missing or malformed")
        tables = {
            row[0]
            for row in connection.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }
        if (
            not {
                "page_load_daily",
                "launch_configurations",
                "site_breaker",
                "pacing_wait_daily",
                *USAGE_TABLES,
            }
            <= tables
        ):
            raise JournalError("journal schema is missing the detection tables")
        trigger = connection.execute(
            """
            SELECT sql FROM sqlite_master
            WHERE type = 'trigger' AND name = 'journal_events_immutable'
            """
        ).fetchone()
        if (
            trigger is None
            or not isinstance(trigger[0], str)
            or "BEFORE UPDATE ON journal_events" not in trigger[0]
            or "RAISE(ABORT" not in trigger[0]
        ):
            raise JournalError("journal schema is missing the immutability guard")

    def append(
        self, event: JournalEvent, *, usage: Sequence[UsageCount] = ()
    ) -> CommittedEvent:
        _codec_for(event)
        if not all(type(count) is UsageCount for count in usage):
            raise JournalValidationError("usage rollups must be typed")
        if isinstance(event, PageLoadEvent) and event.site is None:
            raise JournalValidationError("a page load is recorded with its site")
        record_bytes = _event_size(event)
        if record_bytes > MAX_EVENT_BYTES:
            raise JournalValidationError(
                f"journal event exceeds the {MAX_EVENT_BYTES}-byte limit"
            )
        timestamp = self._clock()
        timestamp_us = _timestamp_to_us(timestamp)
        try:
            self._connection.execute("BEGIN IMMEDIATE")
            sequence = self._insert_event(event, timestamp_us)
            self._count_usage(usage, timestamp.date().isoformat())
            pruned_records = self._prune(in_transaction=True, now=timestamp)
            if pruned_records and not isinstance(event, RetentionEvent):
                context = event.context
                total_pruned = pruned_records
                while True:
                    summary = RetentionEvent(
                        EventContext(
                            broker_instance_id=context.broker_instance_id,
                            scope=EventScope.system(),
                            browser_generation=context.browser_generation,
                        ),
                        total_pruned,
                    )
                    summary_sequence = self._insert_event(summary, timestamp_us)
                    additionally_pruned = self._prune(
                        in_transaction=True, now=timestamp
                    )
                    summary_remains = self._connection.execute(
                        "SELECT 1 FROM journal_events WHERE sequence = ?",
                        (summary_sequence,),
                    ).fetchone()
                    if summary_remains is None:
                        raise JournalError(
                            "retention summary cannot fit under the byte limit"
                        )
                    if not additionally_pruned:
                        break
                    total_pruned += additionally_pruned
                    self._connection.execute(
                        "DELETE FROM journal_events WHERE sequence = ?",
                        (summary_sequence,),
                    )
            self._connection.execute("COMMIT")
        except (sqlite3.Error, JournalError, OverflowError) as error:
            self._rollback()
            self._failed = True
            raise JournalError("journal append failed") from error
        return CommittedEvent(sequence, timestamp, event)

    def _insert_event(self, event: JournalEvent, timestamp_us: int) -> int:
        _codec_for(event)
        context = event.context
        record_bytes = _event_size(event)
        if record_bytes > MAX_EVENT_BYTES:
            raise JournalValidationError(
                f"journal event exceeds the {MAX_EVENT_BYTES}-byte limit"
            )
        values: dict[str, object | None] = {
            "timestamp_us": timestamp_us,
            "event_type": event.event_type,
            "broker_instance_id": str(context.broker_instance_id),
            "trace_id": None if context.trace_id is None else str(context.trace_id),
            "scope_kind": context.scope.kind.value,
            "workspace_id": context.scope.workspace_id,
            "browser_generation": context.browser_generation,
            "record_bytes": record_bytes,
            **_encoded_fields(event),
        }
        cursor = self._connection.execute(
            f"INSERT INTO journal_events ({', '.join(values)}) "
            f"VALUES ({', '.join('?' for _ in values)})",
            tuple(values.values()),
        )
        sequence = cursor.lastrowid
        if sequence is None:
            raise sqlite3.DatabaseError("sequence was not assigned")
        self._aggregate(event, timestamp_us)
        return sequence

    def _aggregate(self, event: JournalEvent, timestamp_us: int) -> None:
        if isinstance(event, PageLoadEvent):
            self._connection.execute(
                """
                INSERT INTO page_load_daily
                    (day, site, page_class, vendor, launch_config, loads)
                VALUES (?, ?, ?, ?, ?, 1)
                ON CONFLICT (day, site, page_class, vendor, launch_config)
                DO UPDATE SET loads = loads + 1
                """,
                (
                    _timestamp_from_us(timestamp_us).date().isoformat(),
                    event.site,
                    event.page_class.value,
                    event.vendor or "",
                    event.launch_config,
                ),
            )
        elif isinstance(event, LaunchEvent):
            configuration = event.configuration
            self._connection.execute(
                """
                INSERT OR IGNORE INTO launch_configurations
                    (config_id, browser_mode, browser_build, addons,
                     identity_digest)
                VALUES (?, ?, ?, ?, ?)
                """,
                (
                    configuration.config_id,
                    configuration.browser_mode.value,
                    configuration.browser_build,
                    ",".join(configuration.addons),
                    configuration.identity_digest,
                ),
            )

    def _count_usage(self, counts: Sequence[UsageCount], day: str) -> None:
        for count in counts:
            table = USAGE_TABLES[count.table]
            names = table.key_names
            self._connection.execute(
                f"INSERT INTO {table.name} ({', '.join(names)}, {table.count}) "
                f"VALUES ({', '.join('?' for _ in names)}, 1) "
                f"ON CONFLICT ({', '.join(names)}) "
                f"DO UPDATE SET {table.count} = {table.count} + 1",
                (day, count.betake_version, count.skill_hash, *count.keys),
            )

    def exportable_rollups(self, day: date) -> dict[str, list[dict[str, object]]]:
        if type(day) is not date:
            raise JournalValidationError("exportable rollups are read by day")
        rollups: dict[str, list[dict[str, object]]] = {}
        try:
            for table in USAGE_TABLES.values():
                if table.export is not Export.EXPORTABLE:
                    continue
                names = tuple(column.name for column in table.columns)
                rows = [
                    dict(zip(names, tuple(row), strict=True))
                    for row in self._connection.execute(
                        f"SELECT {', '.join(names)} FROM {table.name} "
                        f"WHERE day = ? ORDER BY {', '.join(table.key_names)}",
                        (day.isoformat(),),
                    )
                ]
                for row in rows:
                    for column in table.columns:
                        if not VALUE_CHECKS[column.kind](row[column.name]):
                            raise JournalError(
                                f"rollup {table.name} holds a value that is not "
                                f"a {column.kind.value}"
                            )
                rollups[table.name] = rows
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal rollup query failed") from error
        return rollups

    def usage_report(self, days: int) -> UsageReport:
        if type(days) is not int or not 1 <= days <= MAX_REPORT_DAYS:
            raise JournalValidationError(
                f"report period must be between 1 and {MAX_REPORT_DAYS} days"
            )
        first_day = (self._clock().date() - timedelta(days=days - 1)).isoformat()
        sections: dict[UsageSection, tuple[Mapping[str, object], ...]] = {}
        try:
            for section, view in _USAGE_VIEWS.items():
                table = USAGE_TABLES[view.table]
                keys = ", ".join(view.keys)
                sections[section] = tuple(
                    {
                        **dict(zip(view.keys, tuple(row)[:-1], strict=True)),
                        "count": row[-1],
                    }
                    for row in self._connection.execute(
                        f"SELECT {keys}, SUM({table.count}) FROM {table.name} "
                        f"WHERE day >= ?{view.where} GROUP BY {keys} "
                        f"ORDER BY {view.order}SUM({table.count}) DESC, {keys} "
                        "LIMIT ?",
                        (first_day, USAGE_REPORT_ROWS),
                    )
                )
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal report failed") from error
        return UsageReport(days, sections)

    def breaker_states(self) -> dict[str, SiteBreaker]:
        try:
            return {
                row[0]: SiteBreaker(row[1], row[2])
                for row in self._connection.execute(
                    "SELECT site, level, reopens_at FROM site_breaker"
                )
            }
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal breaker query failed") from error

    def save_breaker(self, site: str, breaker: SiteBreaker) -> None:
        try:
            self._connection.execute(
                "INSERT OR REPLACE INTO site_breaker (site, level, reopens_at) "
                "VALUES (?, ?, ?)",
                (site, breaker.level, breaker.reopens_at),
            )
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal breaker write failed") from error

    def record_pacing_wait(self, site: str, wait_ms: int) -> None:
        try:
            self._connection.execute(
                """
                INSERT INTO pacing_wait_daily (day, site, waits, wait_ms)
                VALUES (?, ?, 1, ?)
                ON CONFLICT (day, site)
                DO UPDATE SET waits = waits + 1, wait_ms = wait_ms + excluded.wait_ms
                """,
                (self._clock().date().isoformat(), site, wait_ms),
            )
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal pacing write failed") from error

    def page_load_report(
        self, days: int, *, split_by_launch: bool = False
    ) -> PageLoadReport:
        if type(days) is not int or not 1 <= days <= MAX_REPORT_DAYS:
            raise JournalValidationError(
                f"report period must be between 1 and {MAX_REPORT_DAYS} days"
            )
        first_day = (self._clock().date() - timedelta(days=days - 1)).isoformat()
        try:
            counts = [
                (row[0], row[1], row[2], row[3], row[4])
                for row in self._connection.execute(
                    """
                    SELECT site, launch_config, page_class, vendor, SUM(loads)
                    FROM page_load_daily WHERE day >= ?
                    GROUP BY site, launch_config, page_class, vendor
                    """,
                    (first_day,),
                )
            ]
            pacing = tuple(
                PacingRow(row[0], row[1], row[2])
                for row in self._connection.execute(
                    """
                    SELECT site, SUM(waits), SUM(wait_ms) FROM pacing_wait_daily
                    WHERE day >= ? GROUP BY site ORDER BY SUM(wait_ms) DESC, site
                    """,
                    (first_day,),
                )
            )
            launches = {
                row["config_id"]: LaunchConfiguration(
                    browser_mode=BrowserMode(row["browser_mode"]),
                    browser_build=row["browser_build"],
                    addons=tuple(row["addons"].split(",")) if row["addons"] else (),
                    identity_digest=row["identity_digest"],
                )
                for row in self._connection.execute(
                    "SELECT * FROM launch_configurations"
                )
            }
        except (sqlite3.Error, ValueError) as error:
            self._failed = True
            raise JournalError("journal report failed") from error
        return _build_report(days, split_by_launch, counts, launches, pacing)

    def query(self, scope: QueryScope, query: JournalQuery) -> QueryPage:
        if type(scope) is not QueryScope or type(query) is not JournalQuery:
            raise JournalValidationError(
                "journal queries require typed scope and selectors"
            )
        plan = _query_plan(scope, query)
        clauses = [entry.sql for entry in plan.records]
        parameters = [value for entry in plan.records for value in entry.parameters]
        where = "" if not clauses else " WHERE " + " AND ".join(clauses)
        parameters.append(query.limit)
        try:
            rows = self._connection.execute(
                "SELECT * FROM journal_events"
                + where
                + " ORDER BY sequence DESC LIMIT ?",
                parameters,
            ).fetchall()
            records = tuple(_decode(row) for row in rows)
            scope_clauses = [entry.sql for entry in plan.scope]
            scope_parameters = [
                value for entry in plan.scope for value in entry.parameters
            ]
            scope_where = (
                "" if not scope_clauses else " WHERE " + " AND ".join(scope_clauses)
            )
            projection = self._connection.execute(
                "SELECT MIN(sequence), MAX(sequence), "
                "COALESCE(SUM(record_bytes), 0) FROM journal_events" + scope_where,
                scope_parameters,
            ).fetchone()
            if projection is None:
                raise JournalError("journal projection metadata is unavailable")
            health = self.health()
        except (
            sqlite3.Error,
            JournalError,
            JournalValidationError,
            IndexError,
            KeyError,
            TypeError,
            ValueError,
            OverflowError,
        ) as error:
            self._failed = True
            raise JournalError("journal query failed") from error
        return QueryPage(
            records,
            RetainedRange(projection[0], projection[1]),
            projection[2],
            health.pruning_occurred,
            health.state,
        )

    def health(self) -> JournalHealth:
        try:
            row = self._connection.execute(
                """
                SELECT MIN(sequence), MAX(sequence), COALESCE(SUM(record_bytes), 0)
                FROM journal_events
                """
            ).fetchone()
            metadata = self._connection.execute(
                "SELECT pruning_occurred FROM journal_metadata WHERE singleton = 1"
            ).fetchone()
            if row is None or metadata is None:
                raise JournalError("journal metadata is unavailable")
        except sqlite3.Error as error:
            self._failed = True
            raise JournalError("journal health query failed") from error
        return JournalHealth(
            HealthState.FAILED if self._failed else HealthState.HEALTHY,
            RetainedRange(row[0], row[1]),
            row[2],
            bool(metadata[0]),
        )

    def close(self) -> None:
        self._connection.close()

    def _prune(
        self, *, in_transaction: bool = False, now: datetime | None = None
    ) -> int:
        current = self._clock() if now is None else now
        cutoff = _timestamp_to_us(current - self._retention.max_age)
        started = in_transaction
        try:
            if not started:
                self._connection.execute("BEGIN IMMEDIATE")
            time_cursor = self._connection.execute(
                "DELETE FROM journal_events WHERE timestamp_us < ?", (cutoff,)
            )
            removed = max(time_cursor.rowcount, 0)
            size_row = self._connection.execute(
                "SELECT COALESCE(SUM(record_bytes), 0) FROM journal_events"
            ).fetchone()
            size = 0 if size_row is None else size_row[0]
            while size > self._retention.max_bytes:
                oldest = self._connection.execute(
                    "SELECT sequence, record_bytes FROM journal_events ORDER BY sequence LIMIT 1"
                ).fetchone()
                if oldest is None:
                    break
                self._connection.execute(
                    "DELETE FROM journal_events WHERE sequence = ?", (oldest[0],)
                )
                removed += 1
                size -= oldest[1]
            if removed:
                self._connection.execute(
                    "UPDATE journal_metadata SET pruning_occurred = 1 WHERE singleton = 1"
                )
            if not started:
                self._connection.execute("COMMIT")
            return removed
        except sqlite3.Error as error:
            if not started:
                self._rollback()
            self._failed = True
            raise JournalError("journal retention failed") from error

    def _rollback(self) -> None:
        try:
            self._connection.execute("ROLLBACK")
        except sqlite3.Error:
            pass
