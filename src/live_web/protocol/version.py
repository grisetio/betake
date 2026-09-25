from __future__ import annotations

from dataclasses import dataclass
from typing import Final

from .errors import INCOMPATIBLE_PROTOCOL, ProtocolError
from .handshake import Handshake

PROTOCOL_MAJOR: Final[int] = 1
SUPPORTED_MINORS: Final[frozenset[int]] = frozenset({0})


@dataclass(frozen=True, order=True)
class ProtocolVersion:
    major: int
    minor: int

    def __post_init__(self) -> None:
        if self.major < 1 or self.minor < 0:
            raise ValueError(f"invalid protocol version {self}")


@dataclass(frozen=True)
class ProtocolRange:
    major: int
    minors: frozenset[int]

    def __post_init__(self) -> None:
        if self.major < 1:
            raise ValueError(f"invalid protocol major {self.major}")
        if any(minor < 0 for minor in self.minors):
            raise ValueError(f"invalid protocol minors {sorted(self.minors)}")

    def supports(self, version: ProtocolVersion) -> bool:
        return version.major == self.major and version.minor in self.minors


BROKER_PROTOCOL_RANGE: Final[ProtocolRange] = ProtocolRange(
    PROTOCOL_MAJOR, SUPPORTED_MINORS
)


def negotiate(client: ProtocolRange, broker: ProtocolRange) -> ProtocolVersion:

    if client.major != broker.major:
        raise ProtocolError(
            INCOMPATIBLE_PROTOCOL,
            f"client supports protocol major {client.major}, broker supports major {broker.major}",
        )
    common = client.minors & broker.minors
    if not common:
        raise ProtocolError(
            INCOMPATIBLE_PROTOCOL,
            f"no common protocol minor: client {sorted(client.minors)}, broker {sorted(broker.minors)}",
        )
    return ProtocolVersion(client.major, max(common))


def negotiate_handshake(handshake: Handshake, broker: ProtocolRange) -> ProtocolVersion:

    return negotiate(ProtocolRange(handshake.major, handshake.minors), broker)
