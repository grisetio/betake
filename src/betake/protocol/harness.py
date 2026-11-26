from __future__ import annotations

from enum import StrEnum
from typing import Final

from .errors import ProtocolViolation
from .requests import INVALID_REQUEST, Request

HARNESS_ROLE_REFUSED_DETAIL: Final[str] = (
    "the harness role needs a broker launched in an isolated test root"
)


class HarnessOperation(StrEnum):
    END_SESSION = "harness.end_session"
    CHECK_BROWSER = "harness.check_browser"


def parse_harness_request(request: Request) -> HarnessOperation:
    try:
        operation = HarnessOperation(request.operation)
    except ValueError:
        raise ProtocolViolation(
            INVALID_REQUEST,
            f"operation {request.operation!r} is not a harness operation",
        ) from None
    if request.arguments:
        raise ProtocolViolation(
            INVALID_REQUEST,
            f"unknown harness arguments: {', '.join(sorted(request.arguments))}",
        )
    return operation
