from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from enum import StrEnum
from typing import Final

from .errors import ProtocolViolation
from .requests import INVALID_REQUEST, Request

CONTROLLABLE_CLOCK_FLAG: Final[str] = "--controllable-clock"
CLOCK_ROLE_REFUSED_DETAIL: Final[str] = (
    f"the clock role needs a broker launched with {CONTROLLABLE_CLOCK_FLAG}"
)
MAX_WALL_US: Final[int] = 253_402_300_799_999_999


class ClockOperation(StrEnum):
    READ = "clock.read"
    ADVANCE = "clock.advance"
    SET_WALL = "clock.set_wall"


@dataclass(frozen=True)
class ReadClock:
    until_wait_us: int | None = None


@dataclass(frozen=True)
class AdvanceClock:
    us: int


@dataclass(frozen=True)
class SetWallClock:
    wall_us: int


type ClockCommand = ReadClock | AdvanceClock | SetWallClock


def _microseconds(
    arguments: Mapping[str, object], key: str, minimum: int, maximum: int
) -> int:
    value = arguments.get(key)
    if type(value) is not int or not minimum <= value <= maximum:
        raise ProtocolViolation(
            INVALID_REQUEST,
            f"{key} must be an integer from {minimum} to {maximum}",
        )
    return value


def _only(arguments: Mapping[str, object], *keys: str) -> None:
    unknown = sorted(set(arguments) - set(keys))
    if unknown:
        raise ProtocolViolation(
            INVALID_REQUEST, f"unknown clock arguments: {', '.join(unknown)}"
        )


def parse_clock_request(request: Request) -> ClockCommand:
    arguments = request.arguments
    match request.operation:
        case ClockOperation.READ:
            _only(arguments, "until_wait_us")
            if "until_wait_us" not in arguments:
                return ReadClock()
            return ReadClock(_microseconds(arguments, "until_wait_us", 0, MAX_WALL_US))
        case ClockOperation.ADVANCE:
            _only(arguments, "us")
            return AdvanceClock(_microseconds(arguments, "us", 1, MAX_WALL_US))
        case ClockOperation.SET_WALL:
            _only(arguments, "wall_us")
            return SetWallClock(_microseconds(arguments, "wall_us", 0, MAX_WALL_US))
        case _:
            raise ProtocolViolation(
                INVALID_REQUEST,
                f"operation {request.operation!r} is not a clock operation",
            )


def clock_request(request_id: str, command: ClockCommand) -> Request:
    match command:
        case ReadClock(until_wait_us=None):
            return Request(request_id, ClockOperation.READ, {})
        case ReadClock(until_wait_us=until):
            return Request(request_id, ClockOperation.READ, {"until_wait_us": until})
        case AdvanceClock(us=us):
            return Request(request_id, ClockOperation.ADVANCE, {"us": us})
        case SetWallClock(wall_us=wall_us):
            return Request(request_id, ClockOperation.SET_WALL, {"wall_us": wall_us})


@dataclass(frozen=True)
class ClockReading:
    monotonic_us: int
    wall_us: int
    waits_us: tuple[int, ...]

    def to_result(self) -> dict[str, object]:
        return {
            "monotonic_us": self.monotonic_us,
            "wall_us": self.wall_us,
            "waits_us": list(self.waits_us),
        }

    @classmethod
    def parse(cls, result: Mapping[str, object]) -> ClockReading:
        monotonic_us = result.get("monotonic_us")
        wall_us = result.get("wall_us")
        waits_us = result.get("waits_us")
        if (
            type(monotonic_us) is not int
            or type(wall_us) is not int
            or not isinstance(waits_us, list)
            or any(type(wait) is not int for wait in waits_us)
        ):
            raise ProtocolViolation(
                INVALID_REQUEST,
                "a clock reading needs integer monotonic_us, wall_us and waits_us",
            )
        return cls(monotonic_us, wall_us, tuple(waits_us))
