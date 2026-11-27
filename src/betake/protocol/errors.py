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

PROTOCOL_VIOLATION: Final[str] = "protocol_violation"
UNEXPECTED_FAILURE_DETAIL: Final[str] = "request failed unexpectedly"

STABLE_ERROR_CODES: Final[frozenset[str]] = frozenset(
    {
        "queue_timeout",
        "wait_timeout",
        "journal_failed",
        "sensitive_input",
        "browser_state_changed",
        "not_running",
        "observation_failed",
        "browser_crashed",
        "browser_unavailable",
        "browser_cannot_start",
        "navigation_failed",
        "invalid_target",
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
        "site_cooling_down",
        "site_blocked",
        "pacing_timeout",
        "challenge_needs_human",
        "invalid_session",
        "covered_by_modal",
        "tab_handed_over",
        "security_update_pending",
        "browser_page",
        "wrong_tab_kind",
    }
)

AUTHENTICATION_FAILED: Final[str] = "authentication_failed"
BROWSER_CANNOT_START: Final[str] = "browser_cannot_start"
BROWSER_CRASHED: Final[str] = "browser_crashed"
BROWSER_PAGE: Final[str] = "browser_page"
BROWSER_STATE_CHANGED: Final[str] = "browser_state_changed"
BROWSER_UNAVAILABLE: Final[str] = "browser_unavailable"
CHALLENGE_NEEDS_HUMAN: Final[str] = "challenge_needs_human"
COVERED_BY_MODAL: Final[str] = "covered_by_modal"
INCOMPATIBLE_PROTOCOL: Final[str] = "incompatible_protocol"
IDENTITY_INCOMPATIBLE: Final[str] = "identity_incompatible"
INVALID_SESSION: Final[str] = "invalid_session"
INVALID_TARGET: Final[str] = "invalid_target"
JOURNAL_FAILED: Final[str] = "journal_failed"
NAVIGATION_FAILED: Final[str] = "navigation_failed"
NOT_FOUND: Final[str] = "not_found"
NOT_RUNNING: Final[str] = "not_running"
OBSERVATION_FAILED: Final[str] = "observation_failed"
OUTPUT_TOO_LARGE: Final[str] = "output_too_large"
PACING_TIMEOUT: Final[str] = "pacing_timeout"
PROFILE_IN_USE: Final[str] = "profile_in_use"
QUEUE_TIMEOUT: Final[str] = "queue_timeout"
SECURITY_UPDATE_PENDING: Final[str] = "security_update_pending"
SENSITIVE_INPUT: Final[str] = "sensitive_input"
SITE_BLOCKED: Final[str] = "site_blocked"
SITE_COOLING_DOWN: Final[str] = "site_cooling_down"
STALE_REF: Final[str] = "stale_ref"
WAIT_TIMEOUT: Final[str] = "wait_timeout"
TAB_HANDED_OVER: Final[str] = "tab_handed_over"
TAB_LIMIT_REACHED: Final[str] = "tab_limit_reached"
UNKNOWN_OUTCOME: Final[str] = "unknown_outcome"
UNSUPPORTED_OPERATION: Final[str] = "unsupported_operation"
WRONG_TAB_KIND: Final[str] = "wrong_tab_kind"


class ProtocolViolation(Exception):
    def __init__(self, reason: str, detail: str) -> None:
        super().__init__(f"{reason}: {detail}")
        self.reason = reason
        self.detail = detail

    def to_protocol_error(self) -> ProtocolError:

        return ProtocolError(PROTOCOL_VIOLATION, f"{self.reason}: {self.detail}")


class ProtocolError(Exception):
    def __init__(self, code: str, detail: str) -> None:
        super().__init__(f"{code}: {detail}")
        self.code = code
        self.detail = detail

    def to_message(self) -> dict[str, object]:

        return {"type": "error", "error": {"code": self.code, "detail": self.detail}}
