"""Typed protocol violations and the v1 stable error codes.

A protocol violation is a connection-level failure: the peer sent
something the framing or decoding rules reject. The connection sends a
typed protocol error and closes. Operation failures use the stable error
codes instead and keep the connection open.
"""

from __future__ import annotations

from typing import Final

INVALID_UTF8: Final[str] = "invalid_utf8"
DUPLICATE_KEY: Final[str] = "duplicate_key"
NON_FINITE_NUMBER: Final[str] = "non_finite_number"
MALFORMED_JSON: Final[str] = "malformed_json"
MALFORMED_FRAME: Final[str] = "malformed_frame"
NOT_AN_OBJECT: Final[str] = "not_an_object"
FRAME_TOO_LARGE: Final[str] = "frame_too_large"
INVALID_HANDSHAKE: Final[str] = "invalid_handshake"

# Connection-level code used when a peer violates the framing or decoding
# rules. Not one of the stable operation error codes.
PROTOCOL_VIOLATION: Final[str] = "protocol_violation"

STABLE_ERROR_CODES: Final[frozenset[str]] = frozenset(
    {
        "queue_timeout",
        "wait_timeout",
        "journal_failed",
        "sensitive_input",
        "browser_state_changed",
        "not_running",
        "browser_crashed",
        "unknown_outcome",
        "stale_ref",
        "not_found",
        "output_too_large",
        "unsupported_operation",
        "incompatible_protocol",
        "identity_incompatible",
        "profile_in_use",
        "import_recovery_required",
        "tab_limit_reached",
    }
)

AUTHENTICATION_FAILED: Final[str] = "authentication_failed"
BROWSER_CRASHED: Final[str] = "browser_crashed"
BROWSER_STATE_CHANGED: Final[str] = "browser_state_changed"
INCOMPATIBLE_PROTOCOL: Final[str] = "incompatible_protocol"
IDENTITY_INCOMPATIBLE: Final[str] = "identity_incompatible"
JOURNAL_FAILED: Final[str] = "journal_failed"
NOT_FOUND: Final[str] = "not_found"
NOT_RUNNING: Final[str] = "not_running"
OUTPUT_TOO_LARGE: Final[str] = "output_too_large"
PROFILE_IN_USE: Final[str] = "profile_in_use"
QUEUE_TIMEOUT: Final[str] = "queue_timeout"
SENSITIVE_INPUT: Final[str] = "sensitive_input"
STALE_REF: Final[str] = "stale_ref"
WAIT_TIMEOUT: Final[str] = "wait_timeout"
TAB_LIMIT_REACHED: Final[str] = "tab_limit_reached"
UNKNOWN_OUTCOME: Final[str] = "unknown_outcome"
UNSUPPORTED_OPERATION: Final[str] = "unsupported_operation"


class ProtocolViolation(Exception):
    """A peer frame that the protocol closing rules reject."""

    def __init__(self, reason: str, detail: str) -> None:
        super().__init__(f"{reason}: {detail}")
        self.reason = reason
        self.detail = detail

    def to_protocol_error(self) -> ProtocolError:
        """Render this violation as the typed error sent before closing."""

        return ProtocolError(PROTOCOL_VIOLATION, f"{self.reason}: {self.detail}")


class ProtocolError(Exception):
    """A typed protocol error carrying a stable error code."""

    def __init__(self, code: str, detail: str) -> None:
        super().__init__(f"{code}: {detail}")
        self.code = code
        self.detail = detail

    def to_message(self) -> dict[str, object]:
        """Render this error as the connection-level error frame payload."""

        return {"type": "error", "error": {"code": self.code, "detail": self.detail}}
