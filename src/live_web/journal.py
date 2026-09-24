"""Typed, sanitized, durable operational journal."""

from __future__ import annotations

import os
import sqlite3
import stat
from collections.abc import Callable
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Any, Final, Protocol
from uuid import UUID

from .authority import _is_workspace_identifier
from .protocol.errors import STABLE_ERROR_CODES
from .registry import command_for_operation

SCHEMA_VERSION: Final[int] = 3
DEFAULT_MAX_AGE: Final[timedelta] = timedelta(days=30)
DEFAULT_MAX_BYTES: Final[int] = 100 * 1024 * 1024
MAX_QUERY_RECORDS: Final[int] = 1_000
MAX_EVENT_BYTES: Final[int] = 4_096
MAX_SQLITE_INTEGER: Final[int] = (1 << 63) - 1
UNRECOGNIZED_OPERATION: Final[str] = "<unrecognized>"


class JournalError(RuntimeError):
    """The journal cannot safely serve an operation."""


class JournalValidationError(ValueError):
    """An event or query is outside the closed journal contract."""


class ScopeKind(StrEnum):
    SYSTEM = "system"
    ADMINISTRATOR = "administrator"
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


class DiagnosticStage(StrEnum):
    SNAPSHOT_CAPTURE = "snapshot_capture"
    PARSING = "parsing"
    FRAME_RESOLUTION = "frame_resolution"
    ELEMENT_REF_RESOLUTION = "element_ref_resolution"
    TRANSPORT = "transport"
    REQUEST_OUTPUT_BOUNDING = "request_output_bounding"
    BROWSER_RECOVERY = "browser_recovery"


class SanitizedCause(StrEnum):
    INVALID_LINE_SHAPE = "invalid_line_shape"
    INVALID_STRING_ESCAPE = "invalid_string_escape"
    ORPHAN_INDENTATION = "orphan_indentation"
    MISSING_FRAME_REF = "missing_frame_ref"
    UNRESOLVED_FRAME = "unresolved_frame"
    UNRESOLVED_TARGET = "unresolved_target"
    ENGINE_TRANSPORT_FAILURE = "engine_transport_failure"
    RECOVERY_FAILURE = "recovery_failure"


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


class TakeoverPhase(StrEnum):
    STARTED = "started"
    RELEASED = "released"


class OwnershipKind(StrEnum):
    WORKSPACE_CREATED = "workspace_created"
    WORKSPACE_CLOSED = "workspace_closed"
    TAB_OPENED = "tab_opened"
    TAB_SELECTED = "tab_selected"
    TAB_CLOSED = "tab_closed"
    TAB_CLAIMED = "tab_claimed"
    TAB_RELEASED = "tab_released"
    UNOWNED_TAB_OPENED = "unowned_tab_opened"
    UNOWNED_TAB_CLOSED = "unowned_tab_closed"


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
    TAKEOVER = "takeover"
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
    UNOWNED = "unowned"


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
_TAKEOVER_TRANSITIONS: Final[dict[TakeoverPhase, StateTransition]] = {
    TakeoverPhase.STARTED: StateTransition(
        StateDomain.TAKEOVER, StateValue.INACTIVE, StateValue.ACTIVE
    ),
    TakeoverPhase.RELEASED: StateTransition(
        StateDomain.TAKEOVER, StateValue.ACTIVE, StateValue.INACTIVE
    ),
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
    OwnershipKind.TAB_CLAIMED: StateTransition(
        StateDomain.TAB, StateValue.UNOWNED, StateValue.OWNED
    ),
    OwnershipKind.TAB_RELEASED: StateTransition(
        StateDomain.TAB, StateValue.OWNED, StateValue.UNOWNED
    ),
    OwnershipKind.UNOWNED_TAB_OPENED: StateTransition(
        StateDomain.TAB, StateValue.ABSENT, StateValue.UNOWNED
    ),
    OwnershipKind.UNOWNED_TAB_CLOSED: StateTransition(
        StateDomain.TAB, StateValue.UNOWNED, StateValue.CLOSED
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
    def administrator(cls) -> EventScope:
        return cls(ScopeKind.ADMINISTRATOR)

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
    def administrator(cls, workspace_id: str | None = None) -> QueryScope:
        if workspace_id is None:
            return cls(ScopeKind.ADMINISTRATOR)
        EventScope.workspace(workspace_id)
        return cls(ScopeKind.ADMINISTRATOR, workspace_id)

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


@dataclass(frozen=True, slots=True)
class RequestEvent:
    context: EventContext
    phase: RequestPhase
    operation: str
    outcome: EventOutcome | None = None
    error_code: str | None = None
    queue_duration_us: int | None = None
    execution_duration_us: int | None = None

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if self.context.trace_id is None:
            raise JournalValidationError("request events require a trace ID")
        if type(self.phase) is not RequestPhase:
            raise JournalValidationError("request phase must be a declared value")
        if not isinstance(self.operation, str) or (
            self.operation != UNRECOGNIZED_OPERATION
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
class TakeoverEvent:
    context: EventContext
    phase: TakeoverPhase

    def __post_init__(self) -> None:
        if type(self.context) is not EventContext:
            raise JournalValidationError("event context must be typed")
        if type(self.phase) is not TakeoverPhase:
            raise JournalValidationError("takeover phase must be a declared value")

    @property
    def event_type(self) -> str:
        return f"takeover.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        return _TAKEOVER_TRANSITIONS[self.phase]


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

    @property
    def event_type(self) -> str:
        return f"capture.{self.phase.value}"

    @property
    def transition(self) -> StateTransition:
        return _CAPTURE_TRANSITIONS[self.phase]


JournalEvent = (
    RequestEvent
    | DriverFailureEvent
    | BrokerEvent
    | BrowserEvent
    | TakeoverEvent
    | OwnershipEvent
    | CredentialEvent
    | WarningEvent
    | RetentionEvent
    | CaptureEvent
)

_TransitionEvent = (
    BrokerEvent | BrowserEvent | TakeoverEvent | OwnershipEvent | CaptureEvent
)
_JOURNAL_COLUMNS: Final[tuple[str, ...]] = (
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
)


@dataclass(frozen=True, slots=True)
class _EventCodec[E: JournalEvent]:
    """The single storage owner of one journal event type.

    Encoding, byte accounting, decoding, and query-visible metadata live in
    one registry entry, and unsupported event types fail through the
    journal's documented error contract. SQLiteJournal and the
    failure-injection adapter share this registry and the query plan built
    from it; nothing here is public API.
    """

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
        },
        payload=lambda event: (
            event.operation,
            "" if event.outcome is None else event.outcome.value,
            event.error_code or "",
        ),
        decode=lambda context, row, discriminator: RequestEvent(
            context=context,
            phase=RequestPhase(discriminator),
            operation=row["operation"],
            outcome=None if row["outcome"] is None else EventOutcome(row["outcome"]),
            error_code=row["error_code"],
            queue_duration_us=row["queue_duration_us"],
            execution_duration_us=row["execution_duration_us"],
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
    TakeoverEvent: _EventCodec[TakeoverEvent](
        fields=_transition_fields,
        payload=lambda event: (event.phase.value,),
        decode=lambda context, row, discriminator: TakeoverEvent(
            context=context, phase=TakeoverPhase(discriminator)
        ),
        operation=lambda event: None,
        outcome=lambda event: None,
        prefix="takeover.",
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
        },
        payload=lambda event: (event.operation, event.phase.value),
        decode=lambda context, row, discriminator: CaptureEvent(
            context=context,
            phase=CapturePhase(discriminator),
            operation=row["operation"],
        ),
        operation=lambda event: event.operation,
        outcome=lambda event: None,
        prefix="capture.",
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


def project_record(record: CommittedEvent) -> dict[str, object]:
    """Return one complete sanitized record for public history output."""

    event = record.event
    context = event.context
    document: dict[str, object] = {
        "sequence": record.sequence,
        "timestamp": record.timestamp.isoformat(timespec="microseconds").replace(
            "+00:00", "Z"
        ),
        "event_type": event.event_type,
        "broker_instance_id": str(context.broker_instance_id),
        "scope_kind": context.scope.kind.value,
    }
    if context.trace_id is not None:
        document["trace_id"] = str(context.trace_id)
    if context.scope.workspace_id is not None:
        document["workspace_id"] = context.scope.workspace_id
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
    """One query selector defined once for SQL and in-memory evaluation."""

    sql: str
    parameters: tuple[object, ...]
    matches: Callable[[CommittedEvent], bool]


@dataclass(frozen=True, slots=True)
class _QueryPlan:
    """Scope-visible and page filters shared by every journal adapter."""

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


class OperationalJournal(Protocol):
    """Storage contract owned by the broker."""

    def append(self, event: JournalEvent) -> CommittedEvent: ...

    def query(self, scope: QueryScope, query: JournalQuery) -> QueryPage: ...

    def health(self) -> JournalHealth: ...

    def close(self) -> None: ...


class SQLiteJournal:
    """SQLite-backed journal with durable append and scoped projection queries."""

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
            cls._migrate_schema(connection)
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
                record_bytes INTEGER NOT NULL
            );
            CREATE INDEX journal_events_scope_sequence
                ON journal_events(workspace_id, sequence DESC);
            CREATE INDEX journal_events_trace_sequence
                ON journal_events(trace_id, sequence);
            CREATE TRIGGER journal_events_immutable
                BEFORE UPDATE ON journal_events
                BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END;
            COMMIT;
            """
        )

    @staticmethod
    def _migrate_schema(connection: sqlite3.Connection) -> None:
        try:
            row = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()
        except sqlite3.Error as error:
            raise JournalError("journal schema is missing or malformed") from error
        if row is None:
            raise JournalError("journal schema is missing or malformed")
        version = row[0]
        if version == SCHEMA_VERSION:
            return
        if version != 2:
            raise JournalError("journal schema version is unsupported")

        SQLiteJournal._validate_schema(connection, expected_version=2)
        try:
            connection.execute("BEGIN IMMEDIATE")
            connection.execute("DROP TRIGGER journal_events_immutable")
            rows = connection.execute("SELECT * FROM journal_events").fetchall()
            for row in rows:
                event_type = row["event_type"]
                if not isinstance(event_type, str):
                    raise JournalError("journal event type is malformed")
                if event_type.startswith("browser."):
                    phase = BrowserPhase(event_type.removeprefix("browser."))
                    outcome = (
                        EventOutcome.FAILED
                        if phase is BrowserPhase.FAILED
                        else EventOutcome.SUCCEEDED
                    )
                    event = BrowserEvent(
                        context=SQLiteJournal._event_context_from_row(row),
                        phase=phase,
                        outcome=outcome,
                        previous_state=StateValue(row["state_from"]),
                    )
                    connection.execute(
                        "UPDATE journal_events SET outcome = ?, error_code = NULL, "
                        "record_bytes = ? WHERE sequence = ?",
                        (outcome.value, _event_size(event), row["sequence"]),
                    )
                elif event_type.startswith("credential."):
                    action = CredentialAction(event_type.removeprefix("credential."))
                    event = CredentialEvent(
                        context=SQLiteJournal._event_context_from_row(row),
                        action=action,
                        outcome=EventOutcome(row["outcome"]),
                    )
                    connection.execute(
                        "UPDATE journal_events SET operation = ?, error_code = NULL, "
                        "record_bytes = ? WHERE sequence = ?",
                        (event.operation, _event_size(event), row["sequence"]),
                    )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
                (SCHEMA_VERSION,),
            )
            connection.execute(
                "CREATE TRIGGER journal_events_immutable "
                "BEFORE UPDATE ON journal_events "
                "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
            )
            connection.execute("COMMIT")
        except (
            sqlite3.Error,
            JournalError,
            JournalValidationError,
            ValueError,
        ) as error:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            if isinstance(error, JournalError):
                raise
            raise JournalError("journal schema migration failed") from error

    @staticmethod
    def _event_context_from_row(row: sqlite3.Row) -> EventContext:
        return EventContext(
            broker_instance_id=UUID(row["broker_instance_id"]),
            trace_id=None if row["trace_id"] is None else UUID(row["trace_id"]),
            scope=EventScope(ScopeKind(row["scope_kind"]), row["workspace_id"]),
            browser_generation=row["browser_generation"],
        )

    @staticmethod
    def _validate_schema(
        connection: sqlite3.Connection, *, expected_version: int = SCHEMA_VERSION
    ) -> None:
        check = connection.execute("PRAGMA quick_check").fetchone()
        if check is None or check[0] != "ok":
            raise JournalError("journal integrity check failed")
        try:
            row = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()
        except sqlite3.Error as error:
            raise JournalError("journal schema is missing or malformed") from error
        if row is None or row[0] != expected_version:
            raise JournalError("journal schema version is unsupported")
        columns = tuple(
            row[1] for row in connection.execute("PRAGMA table_info(journal_events)")
        )
        if columns != _JOURNAL_COLUMNS:
            raise JournalError("journal schema columns are missing or malformed")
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

    def append(self, event: JournalEvent) -> CommittedEvent:
        _codec_for(event)
        timestamp = self._clock()
        timestamp_us = _timestamp_to_us(timestamp)
        context = event.context
        record_bytes = _event_size(event)
        if record_bytes > MAX_EVENT_BYTES:
            raise JournalValidationError(
                f"journal event exceeds the {MAX_EVENT_BYTES}-byte limit"
            )
        fields = _encoded_fields(event)
        try:
            self._connection.execute("BEGIN IMMEDIATE")
            cursor = self._connection.execute(
                """
                INSERT INTO journal_events (
                    timestamp_us, event_type, broker_instance_id, trace_id,
                    scope_kind, workspace_id, operation, browser_generation,
                    outcome, error_code, queue_duration_us, execution_duration_us,
                    state_domain, state_from, state_to,
                    diagnostic_stage, sanitized_cause, event_count, record_bytes
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    timestamp_us,
                    event.event_type,
                    str(context.broker_instance_id),
                    None if context.trace_id is None else str(context.trace_id),
                    context.scope.kind.value,
                    context.scope.workspace_id,
                    fields["operation"],
                    context.browser_generation,
                    fields["outcome"],
                    fields["error_code"],
                    fields["queue_duration_us"],
                    fields["execution_duration_us"],
                    fields["state_domain"],
                    fields["state_from"],
                    fields["state_to"],
                    fields["diagnostic_stage"],
                    fields["sanitized_cause"],
                    fields["event_count"],
                    record_bytes,
                ),
            )
            sequence = cursor.lastrowid
            if sequence is None:
                raise sqlite3.DatabaseError("sequence was not assigned")
            pruned_records = self._prune(in_transaction=True, now=timestamp)
            self._connection.execute("COMMIT")
        except (sqlite3.Error, JournalError, OverflowError) as error:
            self._rollback()
            self._failed = True
            raise JournalError("journal append failed") from error
        committed = CommittedEvent(sequence, timestamp, event)
        if pruned_records and not isinstance(event, RetentionEvent):
            self.append(
                RetentionEvent(
                    EventContext(
                        broker_instance_id=context.broker_instance_id,
                        scope=EventScope.system(),
                        browser_generation=context.browser_generation,
                    ),
                    pruned_records,
                )
            )
        return committed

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
