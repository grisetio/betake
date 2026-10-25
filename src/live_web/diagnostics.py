from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from enum import StrEnum
from typing import Final
from uuid import UUID

MAX_DEBUG_EVENTS: Final[int] = 64


class DiagnosticStage(StrEnum):
    SNAPSHOT_CAPTURE = "snapshot_capture"
    PARSING = "parsing"
    FRAME_RESOLUTION = "frame_resolution"
    ELEMENT_REF_RESOLUTION = "element_ref_resolution"
    TRANSPORT = "transport"
    REQUEST_OUTPUT_BOUNDING = "request_output_bounding"
    BROWSER_RECOVERY = "browser_recovery"
    NAVIGATION = "navigation"
    TARGET_VALIDATION = "target_validation"
    DEADLINE = "deadline"


class SanitizedCause(StrEnum):
    INVALID_LINE_SHAPE = "invalid_line_shape"
    INVALID_STRING_ESCAPE = "invalid_string_escape"
    ORPHAN_INDENTATION = "orphan_indentation"
    MISSING_FRAME_REF = "missing_frame_ref"
    UNRESOLVED_FRAME = "unresolved_frame"
    UNRESOLVED_TARGET = "unresolved_target"
    ENGINE_TRANSPORT_FAILURE = "engine_transport_failure"
    ENGINE_PAGE_FAILURE = "engine_page_failure"
    NAVIGATION_FAILURE = "navigation_failure"
    INVALID_TARGET = "invalid_target"
    DEADLINE_EXPIRED = "deadline_expired"
    LIVENESS_PROBE_FAILURE = "liveness_probe_failure"
    OUTPUT_LIMIT_EXCEEDED = "output_limit_exceeded"
    RECOVERY_FAILURE = "recovery_failure"


class DebugEventType(StrEnum):
    REQUEST = "request"
    DIAGNOSTIC = "diagnostic"
    RECOVERY = "recovery"


class DebugPhase(StrEnum):
    ACCEPTED = "accepted"
    QUEUED = "queued"
    EXECUTION_STARTED = "execution_started"
    TERMINAL = "terminal"
    STARTED = "started"
    SUCCEEDED = "succeeded"
    FAILED = "failed"


class DebugOutcome(StrEnum):
    SUCCEEDED = "succeeded"
    FAILED = "failed"
    REJECTED = "rejected"
    UNKNOWN = "unknown"


@dataclass(frozen=True, slots=True)
class DebugEvent:
    type: DebugEventType
    phase: DebugPhase | None = None
    outcome: DebugOutcome | None = None
    error_code: str | None = None
    stage: DiagnosticStage | None = None
    cause: SanitizedCause | None = None

    def __post_init__(self) -> None:
        request_phase = self.phase in {
            DebugPhase.ACCEPTED,
            DebugPhase.QUEUED,
            DebugPhase.EXECUTION_STARTED,
            DebugPhase.TERMINAL,
        }
        recovery_phase = self.phase in {
            DebugPhase.STARTED,
            DebugPhase.SUCCEEDED,
            DebugPhase.FAILED,
        }
        if self.type is DebugEventType.REQUEST:
            if not request_phase or self.stage is not None or self.cause is not None:
                raise ValueError("request debug event has invalid fields")
            if self.phase is DebugPhase.TERMINAL:
                if self.outcome is None:
                    raise ValueError("terminal debug event requires an outcome")
                if (
                    self.outcome is DebugOutcome.SUCCEEDED
                    and self.error_code is not None
                ):
                    raise ValueError("successful debug event cannot carry an error")
            elif self.outcome is not None or self.error_code is not None:
                raise ValueError("only terminal debug events carry outcomes")
        elif self.type is DebugEventType.DIAGNOSTIC:
            if (
                self.phase is not None
                or self.outcome is not None
                or self.error_code is not None
                or self.stage is None
                or self.cause is None
            ):
                raise ValueError("diagnostic debug event has invalid fields")
        elif self.type is DebugEventType.RECOVERY:
            if (
                not recovery_phase
                or self.outcome is not None
                or self.error_code is not None
                or self.stage is not None
                or self.cause is not None
            ):
                raise ValueError("recovery debug event has invalid fields")
        else:
            raise ValueError("debug event type must be declared")
        if self.error_code is not None:
            from .protocol.errors import STABLE_ERROR_CODES

            if self.error_code not in STABLE_ERROR_CODES:
                raise ValueError("debug error code must be stable")

    @classmethod
    def parse(cls, value: object) -> DebugEvent:
        if not isinstance(value, Mapping):
            raise TypeError("debug event must be an object")
        try:
            event_type = DebugEventType(value.get("type"))
            phase = (
                None if value.get("phase") is None else DebugPhase(value.get("phase"))
            )
            outcome = (
                None
                if value.get("outcome") is None
                else DebugOutcome(value.get("outcome"))
            )
            stage = (
                None
                if value.get("stage") is None
                else DiagnosticStage(value.get("stage"))
            )
            cause = (
                None
                if value.get("cause") is None
                else SanitizedCause(value.get("cause"))
            )
        except (TypeError, ValueError) as error:
            raise ValueError("debug event contains an undeclared value") from error
        error_code = value.get("error_code")
        if error_code is not None and not isinstance(error_code, str):
            raise ValueError("debug error code must be a string")
        return cls(event_type, phase, outcome, error_code, stage, cause)

    def to_message(self) -> dict[str, object]:
        values = {
            "type": self.type.value,
            "phase": None if self.phase is None else self.phase.value,
            "outcome": None if self.outcome is None else self.outcome.value,
            "error_code": self.error_code,
            "stage": None if self.stage is None else self.stage.value,
            "cause": None if self.cause is None else self.cause.value,
        }
        return {name: value for name, value in values.items() if value is not None}


@dataclass(frozen=True, slots=True)
class DebugTrace:
    trace_id: str
    events: tuple[DebugEvent, ...]
    truncated: bool = False

    def __post_init__(self) -> None:
        try:
            parsed_trace_id = UUID(self.trace_id)
        except (AttributeError, TypeError, ValueError) as error:
            raise ValueError("debug trace ID must be a UUID") from error
        if str(parsed_trace_id) != self.trace_id:
            raise ValueError("debug trace ID must use canonical UUID syntax")
        if len(self.events) > MAX_DEBUG_EVENTS:
            raise ValueError(f"debug trace exceeds {MAX_DEBUG_EVENTS} events")
        if not all(type(event) is DebugEvent for event in self.events):
            raise ValueError("debug trace events must be typed")
        if type(self.truncated) is not bool:
            raise ValueError("debug truncation marker must be a boolean")

    @classmethod
    def parse(cls, value: object) -> DebugTrace:
        if not isinstance(value, Mapping):
            raise TypeError("debug must be an object")
        trace_id = value.get("trace_id")
        events = value.get("events")
        truncated = value.get("truncated", False)
        if not isinstance(trace_id, str):
            raise TypeError("debug trace ID must be a string")
        if not isinstance(events, list):
            raise TypeError("debug events must be an array")
        if type(truncated) is not bool:
            raise ValueError("debug truncation marker must be a boolean")
        return cls(
            trace_id,
            tuple(DebugEvent.parse(event) for event in events),
            truncated,
        )

    def to_message(self) -> dict[str, object]:
        message: dict[str, object] = {
            "trace_id": self.trace_id,
            "events": [event.to_message() for event in self.events],
        }
        if self.truncated:
            message["truncated"] = True
        return message
