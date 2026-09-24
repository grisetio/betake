"""Protocol v1 command-request lifecycle messages."""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from types import MappingProxyType
from typing import Final

from ..diagnostics import DebugTrace
from .errors import ProtocolError, ProtocolViolation

INVALID_REQUEST = "invalid_request"
MAX_REQUEST_ID_BYTES: Final[int] = 4_096


def _non_empty_text(message: Mapping[str, object], key: str, detail: str) -> str:
    value = message.get(key)
    if not isinstance(value, str) or not value:
        raise ProtocolViolation(INVALID_REQUEST, detail)
    return value


def _request_id(message: Mapping[str, object]) -> str:
    request_id = _non_empty_text(
        message, "request_id", "request_id must be a non-empty string"
    )
    if len(request_id.encode("utf-8")) > MAX_REQUEST_ID_BYTES:
        raise ProtocolViolation(
            INVALID_REQUEST,
            f"request_id exceeds the {MAX_REQUEST_ID_BYTES}-byte UTF-8 limit",
        )
    return request_id


@dataclass(frozen=True)
class Request:
    """One semantic operation submitted after a command handshake."""

    request_id: str
    operation: str
    arguments: Mapping[str, object]
    debug: bool = False

    @classmethod
    def parse(cls, message: object) -> Request:
        if not isinstance(message, Mapping) or message.get("type") != "request":
            raise ProtocolViolation(INVALID_REQUEST, "expected message type 'request'")
        arguments = message.get("arguments")
        if not isinstance(arguments, Mapping):
            raise ProtocolViolation(INVALID_REQUEST, "arguments must be an object")
        debug = message.get("debug", False)
        if type(debug) is not bool:
            raise ProtocolViolation(INVALID_REQUEST, "debug must be a boolean")
        return cls(
            request_id=_request_id(message),
            operation=_non_empty_text(
                message, "operation", "operation must be a non-empty string"
            ),
            arguments=MappingProxyType(dict(arguments)),
            debug=debug,
        )

    def to_message(self) -> dict[str, object]:
        message: dict[str, object] = {
            "type": "request",
            "request_id": self.request_id,
            "operation": self.operation,
            "arguments": dict(self.arguments),
        }
        if self.debug:
            message["debug"] = True
        return message


@dataclass(frozen=True)
class Acceptance:
    """Broker confirmation that it owns one submitted request."""

    request_id: str

    @classmethod
    def parse(cls, message: object) -> Acceptance:
        if not isinstance(message, Mapping) or message.get("type") != "accepted":
            raise ProtocolViolation(INVALID_REQUEST, "expected message type 'accepted'")
        return cls(_request_id(message))

    def to_message(self) -> dict[str, object]:
        return {"type": "accepted", "request_id": self.request_id}


@dataclass(frozen=True)
class TerminalResult:
    """Succeeded or failed terminal state for one accepted request."""

    request_id: str
    result: Mapping[str, object] | None = None
    error: ProtocolError | None = None
    warnings: tuple[Mapping[str, object], ...] = ()
    debug: DebugTrace | None = None

    @property
    def succeeded(self) -> bool:
        return self.error is None

    @classmethod
    def parse(cls, message: object) -> TerminalResult:
        if not isinstance(message, Mapping) or message.get("type") != "result":
            raise ProtocolViolation(INVALID_REQUEST, "expected message type 'result'")
        request_id = _request_id(message)
        raw_warnings = message.get("warnings", [])
        if not isinstance(raw_warnings, list):
            raise ProtocolViolation(INVALID_REQUEST, "warnings must be an array")
        warnings: list[Mapping[str, object]] = []
        for warning in raw_warnings:
            if not isinstance(warning, Mapping):
                raise ProtocolViolation(
                    INVALID_REQUEST, "each warning must be an object"
                )
            _non_empty_text(warning, "code", "warning code must be non-empty")
            _non_empty_text(warning, "detail", "warning detail must be non-empty")
            warnings.append(MappingProxyType(dict(warning)))
        raw_debug = message.get("debug")
        try:
            debug = None if raw_debug is None else DebugTrace.parse(raw_debug)
        except (TypeError, ValueError) as error:
            raise ProtocolViolation(INVALID_REQUEST, str(error)) from error
        status = message.get("status")
        if status == "succeeded":
            result = message.get("result")
            if not isinstance(result, Mapping):
                raise ProtocolViolation(
                    INVALID_REQUEST, "a succeeded result must contain a result object"
                )
            return cls(
                request_id,
                result=MappingProxyType(dict(result)),
                warnings=tuple(warnings),
                debug=debug,
            )
        if status == "failed":
            error = message.get("error")
            if not isinstance(error, Mapping):
                raise ProtocolViolation(
                    INVALID_REQUEST, "a failed result must contain an error object"
                )
            code = _non_empty_text(error, "code", "error code must be non-empty")
            detail = _non_empty_text(error, "detail", "error detail must be non-empty")
            return cls(
                request_id,
                error=ProtocolError(code, detail),
                warnings=tuple(warnings),
                debug=debug,
            )
        raise ProtocolViolation(
            INVALID_REQUEST, "result status must be 'succeeded' or 'failed'"
        )

    def to_message(self) -> dict[str, object]:
        if self.error is not None:
            message: dict[str, object] = {
                "type": "result",
                "request_id": self.request_id,
                "status": "failed",
                "error": {
                    "code": self.error.code,
                    "detail": self.error.detail,
                },
            }
        else:
            message = {
                "type": "result",
                "request_id": self.request_id,
                "status": "succeeded",
                "result": dict(self.result or {}),
            }
        if self.warnings:
            message["warnings"] = [dict(warning) for warning in self.warnings]
        if self.debug is not None:
            message["debug"] = self.debug.to_message()
        return message
