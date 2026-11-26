from __future__ import annotations

import struct
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from typing import Final, cast

from ..protocol.errors import FRAME_TOO_LARGE, ProtocolViolation
from ..protocol.framing import (
    MAX_FRAME_BYTES,
    FrameTooLargeError,
    decode_payload,
    encode_frame,
)

ATTACHMENTS_KEY: Final = "attachments"
INVALID_ATTACHMENTS: Final = "invalid_attachments"
INVALID_MESSAGE: Final = "invalid_message"
MAX_MESSAGE_BYTES: Final = 4 * MAX_FRAME_BYTES

_LENGTH_PREFIX = struct.Struct(">I")


@dataclass(frozen=True)
class RawMessage:
    message: Mapping[str, object]
    attachments: tuple[bytes, ...] = field(default=(), repr=False)


def _raw_frame(payload: bytes) -> bytes:
    if len(payload) > MAX_FRAME_BYTES:
        raise FrameTooLargeError(
            f"attachment of {len(payload)} bytes exceeds the {MAX_FRAME_BYTES}-byte limit"
        )
    return _LENGTH_PREFIX.pack(len(payload)) + payload


def encode_message(
    message: Mapping[str, object], attachments: Sequence[bytes] = ()
) -> bytes:
    if ATTACHMENTS_KEY in message:
        raise ValueError("the attachments member is the encoder's to write")
    if not attachments:
        return encode_frame(message)
    head = encode_frame({**message, ATTACHMENTS_KEY: len(attachments)})
    return head + b"".join(_raw_frame(bytes(payload)) for payload in attachments)


def _attachment_count(message: Mapping[str, object]) -> int:
    if ATTACHMENTS_KEY not in message:
        return 0
    count = message[ATTACHMENTS_KEY]
    if type(count) is not int or count < 1:
        raise ProtocolViolation(
            INVALID_ATTACHMENTS, "attachments must be a positive integer when present"
        )
    return count


def _check_references(message: Mapping[str, object], count: int) -> None:
    referenced: set[int] = set()
    stack = [value for key, value in message.items() if key != ATTACHMENTS_KEY]
    while stack and len(referenced) < count:
        value = stack.pop()
        if type(value) is int and 0 <= value < count:
            referenced.add(value)
        elif isinstance(value, Mapping):
            stack.extend(cast("Mapping[str, object]", value).values())
        elif isinstance(value, list):
            stack.extend(cast("list[object]", value))
    if len(referenced) < count:
        raise ProtocolViolation(
            INVALID_MESSAGE,
            f"the message references {len(referenced)} of its {count} attachments",
        )


class AdapterFrameDecoder:
    def __init__(
        self,
        max_frame_bytes: int = MAX_FRAME_BYTES,
        max_message_bytes: int = MAX_MESSAGE_BYTES,
    ) -> None:
        self._max_frame_bytes = max_frame_bytes
        self._max_message_bytes = max_message_bytes
        self._held = 0
        self._buffer = bytearray()
        self._message: dict[str, object] | None = None
        self._expected = 0
        self._attachments: list[bytes] = []
        self._violation: ProtocolViolation | None = None

    def _frame(self) -> bytes | None:
        if len(self._buffer) < _LENGTH_PREFIX.size:
            return None
        (length,) = _LENGTH_PREFIX.unpack_from(self._buffer)
        if length > self._max_frame_bytes:
            raise ProtocolViolation(
                FRAME_TOO_LARGE,
                f"declared frame of {length} bytes exceeds the {self._max_frame_bytes}-byte limit",
            )
        if self._held + length > self._max_message_bytes:
            raise ProtocolViolation(
                FRAME_TOO_LARGE,
                f"declared frame of {length} bytes takes the message past its {self._max_message_bytes}-byte limit",
            )
        end = _LENGTH_PREFIX.size + length
        if len(self._buffer) < end:
            return None
        payload = bytes(self._buffer[_LENGTH_PREFIX.size : end])
        del self._buffer[:end]
        self._held += length
        return payload

    def feed(self, data: bytes) -> list[RawMessage]:
        if self._violation is not None:
            raise ProtocolViolation(self._violation.reason, self._violation.detail)
        self._buffer.extend(data)
        decoded: list[RawMessage] = []
        try:
            while (payload := self._frame()) is not None:
                if self._message is None:
                    message = decode_payload(payload)
                    count = _attachment_count(message)
                    if count == 0:
                        decoded.append(RawMessage(message))
                        self._held = 0
                        continue
                    _check_references(message, count)
                    del message[ATTACHMENTS_KEY]
                    self._message, self._expected = message, count
                    continue
                self._attachments.append(payload)
                if len(self._attachments) == self._expected:
                    decoded.append(RawMessage(self._message, tuple(self._attachments)))
                    self._message, self._expected, self._attachments = None, 0, []
                    self._held = 0
        except ProtocolViolation as violation:
            self._buffer.clear()
            self._violation = violation
            raise
        return decoded

    @property
    def idle(self) -> bool:
        return self._message is None and not self._buffer
