from __future__ import annotations

from .compatibility import OPERATION_INTRODUCED_MINOR, ensure_operation_available
from .errors import (
    PROTOCOL_VIOLATION,
    STABLE_ERROR_CODES,
    ProtocolError,
    ProtocolViolation,
)
from .framing import (
    MAX_FRAME_BYTES,
    FrameDecoder,
    decode_frame,
    decode_payload,
    encode_frame,
)
from .handshake import ConnectionRole, Handshake, HandshakeResult
from .requests import MAX_REQUEST_ID_BYTES, Acceptance, Request, TerminalResult
from .version import (
    BROKER_PROTOCOL_RANGE,
    PROTOCOL_MAJOR,
    SUPPORTED_MINORS,
    ProtocolRange,
    ProtocolVersion,
    negotiate,
    negotiate_handshake,
)
from .warning_codes import STABLE_WARNING_CODES

__all__ = [
    "BROKER_PROTOCOL_RANGE",
    "MAX_FRAME_BYTES",
    "MAX_REQUEST_ID_BYTES",
    "OPERATION_INTRODUCED_MINOR",
    "PROTOCOL_MAJOR",
    "PROTOCOL_VIOLATION",
    "STABLE_ERROR_CODES",
    "STABLE_WARNING_CODES",
    "SUPPORTED_MINORS",
    "Acceptance",
    "ConnectionRole",
    "FrameDecoder",
    "Handshake",
    "HandshakeResult",
    "ProtocolError",
    "ProtocolRange",
    "ProtocolVersion",
    "ProtocolViolation",
    "Request",
    "TerminalResult",
    "decode_frame",
    "decode_payload",
    "encode_frame",
    "ensure_operation_available",
    "negotiate",
    "negotiate_handshake",
]
