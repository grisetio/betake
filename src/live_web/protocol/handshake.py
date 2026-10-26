from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
from enum import Enum
from typing import cast

from ..registry import Authority
from .errors import INVALID_HANDSHAKE, NOT_AN_OBJECT, ProtocolViolation
from .session_value import validate_session


class ConnectionRole(Enum):
    COMMAND = "command"
    EVENTS = "events"


def _require_object(message: object) -> Mapping[str, object]:
    if not isinstance(message, Mapping):
        raise ProtocolViolation(
            NOT_AN_OBJECT, f"message is {type(message).__name__}, not an object"
        )
    return message


def _require[T](
    message: Mapping[str, object], key: str, expected: type[T], detail: str
) -> T:
    value = message.get(key)
    if isinstance(value, bool) or not isinstance(value, expected):
        raise ProtocolViolation(INVALID_HANDSHAKE, detail)
    return cast("T", value)


def _require_text(message: Mapping[str, object], key: str, detail: str) -> str:
    value = _require(message, key, str, detail)
    if not isinstance(value, str) or not value:
        raise ProtocolViolation(INVALID_HANDSHAKE, detail)
    return value


def _require_message_type(message: Mapping[str, object], expected: str) -> None:
    if message.get("type") != expected:
        raise ProtocolViolation(
            INVALID_HANDSHAKE, f"expected message type {expected!r}"
        )


@dataclass(frozen=True)
class Handshake:
    major: int
    minors: frozenset[int]
    role: ConnectionRole
    credential: str | None = field(default=None, repr=False)
    session: str | None = None
    client: str | None = None
    package_version: str | None = None

    @classmethod
    def parse(cls, message: object) -> Handshake:
        fields = _require_object(message)
        _require_message_type(fields, "hello")

        protocol = fields.get("protocol")
        if not isinstance(protocol, Mapping):
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol must be an object with major and minors"
            )
        major = _require(protocol, "major", int, "protocol major must be an integer")
        if major < 1:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol major must be positive"
            )
        minors_value = protocol.get("minors")
        if not isinstance(minors_value, list) or any(
            isinstance(minor, bool) or not isinstance(minor, int)
            for minor in minors_value
        ):
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol minors must be a list of integers"
            )
        if any(minor < 0 for minor in minors_value):
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol minors must be non-negative"
            )

        role_value = _require_text(fields, "role", "role must be 'command' or 'events'")
        try:
            role = ConnectionRole(role_value)
        except ValueError:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, f"unknown connection role {role_value!r}"
            ) from None

        credential: str | None = None
        if "credential" in fields:
            credential = _require_text(
                fields, "credential", "credential must be a non-empty string"
            )
        session: str | None = None
        if "session" in fields:
            session = validate_session(
                _require(fields, "session", str, "session must be a string")
            )
        if credential is not None and session is not None:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "credential and session are mutually exclusive"
            )

        client = fields.get("client")
        package_version = fields.get("package_version")
        if client is not None and not isinstance(client, str):
            raise ProtocolViolation(INVALID_HANDSHAKE, "client must be a string")
        if package_version is not None and not isinstance(package_version, str):
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "package_version must be a string"
            )

        return cls(
            major=major,
            minors=frozenset(minors_value),
            role=role,
            credential=credential,
            session=session,
            client=client,
            package_version=package_version,
        )


@dataclass(frozen=True)
class HandshakeResult:
    major: int
    minor: int
    broker_instance_id: str
    principal: str
    authority: Authority
    session_id: str | None

    @classmethod
    def parse(cls, message: object) -> HandshakeResult:
        fields = _require_object(message)
        _require_message_type(fields, "welcome")

        protocol = fields.get("protocol")
        if not isinstance(protocol, Mapping):
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol must be an object with major and minor"
            )
        major = _require(protocol, "major", int, "protocol major must be an integer")
        minor = _require(protocol, "minor", int, "protocol minor must be an integer")
        if major < 1:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol major must be positive"
            )
        if minor < 0:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "protocol minor must be non-negative"
            )

        authority_value = _require_text(
            fields, "authority", "authority must be 'session' or 'administrator'"
        )
        try:
            authority = Authority(authority_value)
        except ValueError:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, f"unknown authority {authority_value!r}"
            ) from None

        session_value = fields.get("session")
        session_id: str | None = None
        if session_value is not None:
            if not isinstance(session_value, Mapping):
                raise ProtocolViolation(
                    INVALID_HANDSHAKE, "session must be an object with an id"
                )
            session_id = _require_text(
                session_value, "id", "session id must be a non-empty string"
            )
        if authority is Authority.SESSION and session_id is None:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "session authority requires session scope"
            )
        if authority is Authority.ADMINISTRATOR and session_id is not None:
            raise ProtocolViolation(
                INVALID_HANDSHAKE, "administrator authority cannot have session scope"
            )

        return cls(
            major=major,
            minor=minor,
            broker_instance_id=_require_text(
                fields,
                "broker_instance_id",
                "broker_instance_id must be a non-empty string",
            ),
            principal=_require_text(
                fields, "principal", "principal must be a non-empty string"
            ),
            authority=authority,
            session_id=session_id,
        )
