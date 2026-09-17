"""Framing for protocol v1.

Every frame is one strict UTF-8 JSON object prefixed by a four-byte
unsigned big-endian payload length. Payloads are capped at 64 MiB.

Rejected frames follow the protocol closing rules: the caller sends a
typed protocol error and closes the connection. Every rejection is a
:class:`~live_web.protocol.errors.ProtocolViolation` carrying a reason.
"""

from __future__ import annotations

import json
import math
import struct
from collections.abc import Mapping
from typing import Final

from .errors import (
    DUPLICATE_KEY,
    FRAME_TOO_LARGE,
    INVALID_UTF8,
    MALFORMED_FRAME,
    MALFORMED_JSON,
    NON_FINITE_NUMBER,
    NOT_AN_OBJECT,
    ProtocolViolation,
)

MAX_FRAME_BYTES: Final[int] = 64 * 1024 * 1024

_LENGTH_PREFIX = struct.Struct(">I")


class FrameTooLargeError(ValueError):
    """Signal that an encoded message cannot fit in one protocol frame."""


def encode_frame(message: Mapping[str, object]) -> bytes:
    payload = json.dumps(message, allow_nan=False, separators=(",", ":")).encode(
        "utf-8"
    )
    if len(payload) > MAX_FRAME_BYTES:
        raise FrameTooLargeError(
            f"frame payload of {len(payload)} bytes exceeds the {MAX_FRAME_BYTES}-byte limit"
        )
    return _LENGTH_PREFIX.pack(len(payload)) + payload


class _DuplicateKeyError(ValueError):
    pass


class _NonFiniteError(ValueError):
    pass


def _reject_constant(token: str) -> float:
    raise _NonFiniteError(f"non-finite number literal {token}")


def _parse_float(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise _NonFiniteError(f"number {text} is not finite")
    return value


def _reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise _DuplicateKeyError(f"duplicate object key {key!r}")
        result[key] = value
    return result


def decode_payload(payload: bytes) -> dict[str, object]:
    """Decode one frame payload as one strict UTF-8 JSON object."""

    try:
        text = payload.decode("utf-8")
    except UnicodeDecodeError as error:
        raise ProtocolViolation(
            INVALID_UTF8, f"payload is not valid UTF-8: {error}"
        ) from error
    try:
        message = json.loads(
            text,
            object_pairs_hook=_reject_duplicate_keys,
            parse_constant=_reject_constant,
            parse_float=_parse_float,
        )
    except _DuplicateKeyError as error:
        raise ProtocolViolation(DUPLICATE_KEY, str(error)) from error
    except _NonFiniteError as error:
        raise ProtocolViolation(NON_FINITE_NUMBER, str(error)) from error
    except ValueError as error:
        raise ProtocolViolation(MALFORMED_JSON, str(error)) from error
    if not isinstance(message, dict):
        raise ProtocolViolation(
            NOT_AN_OBJECT, f"message is {type(message).__name__}, not an object"
        )
    return message


def decode_frame(frame: bytes) -> dict[str, object]:
    """Decode exactly one complete frame; trailing bytes are an error."""

    if len(frame) < _LENGTH_PREFIX.size:
        raise ProtocolViolation(
            MALFORMED_FRAME, "frame is shorter than its four-byte length prefix"
        )
    (length,) = _LENGTH_PREFIX.unpack_from(frame)
    if length > MAX_FRAME_BYTES:
        raise ProtocolViolation(
            FRAME_TOO_LARGE,
            f"declared frame of {length} bytes exceeds the {MAX_FRAME_BYTES}-byte limit",
        )
    end = _LENGTH_PREFIX.size + length
    if len(frame) != end:
        raise ProtocolViolation(
            MALFORMED_FRAME, "frame length prefix does not match the payload size"
        )
    return decode_payload(frame[_LENGTH_PREFIX.size : end])


class FrameDecoder:
    """Streaming frame decoder for one connection direction."""

    def __init__(self, max_frame_bytes: int = MAX_FRAME_BYTES) -> None:
        self._max_frame_bytes = max_frame_bytes
        self._buffer = bytearray()
        self._payload_length: int | None = None
        self._violation: ProtocolViolation | None = None

    def feed(self, data: bytes) -> list[dict[str, object]]:
        """Consume bytes and return every message that became complete.

        The connection closes after a violation, so the decoder refuses
        all further input once one is raised.
        """

        if self._violation is not None:
            raise ProtocolViolation(self._violation.reason, self._violation.detail)
        self._buffer.extend(data)
        messages: list[dict[str, object]] = []
        while True:
            payload_length = self._payload_length
            if payload_length is None:
                if len(self._buffer) < _LENGTH_PREFIX.size:
                    return messages
                (declared,) = _LENGTH_PREFIX.unpack_from(self._buffer)
                if declared > self._max_frame_bytes:
                    self._buffer.clear()
                    self._violation = ProtocolViolation(
                        FRAME_TOO_LARGE,
                        f"declared frame of {declared} bytes exceeds the {self._max_frame_bytes}-byte limit",
                    )
                    raise self._violation
                payload_length = declared
                self._payload_length = payload_length
                del self._buffer[: _LENGTH_PREFIX.size]
            if len(self._buffer) < payload_length:
                return messages
            payload = bytes(self._buffer[:payload_length])
            del self._buffer[:payload_length]
            self._payload_length = None
            try:
                messages.append(decode_payload(payload))
            except ProtocolViolation as error:
                self._violation = error
                raise
