from __future__ import annotations

from typing import Final

from .errors import INVALID_SESSION, ProtocolError

MAX_SESSION_BYTES: Final[int] = 256


def validate_session(value: str) -> str:
    if not value:
        raise ProtocolError(INVALID_SESSION, "session must not be empty")
    if len(value.encode("utf-8", errors="replace")) > MAX_SESSION_BYTES:
        raise ProtocolError(
            INVALID_SESSION, f"session exceeds {MAX_SESSION_BYTES} UTF-8 bytes"
        )
    if not value.isprintable():
        raise ProtocolError(
            INVALID_SESSION, "session must contain only printable characters"
        )
    return value
