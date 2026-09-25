from __future__ import annotations

from collections.abc import Mapping
from types import MappingProxyType
from typing import Final

from ..registry import REGISTRY
from .errors import UNSUPPORTED_OPERATION, ProtocolError

OPERATION_INTRODUCED_MINOR: Final[Mapping[str, int]] = MappingProxyType(
    {command.operation: 0 for command in REGISTRY}
)


def ensure_operation_available(
    operation: str,
    negotiated_minor: int,
    introduced: Mapping[str, int] = OPERATION_INTRODUCED_MINOR,
) -> None:

    introduced_minor = introduced.get(operation)
    if introduced_minor is None:
        raise ProtocolError(
            UNSUPPORTED_OPERATION,
            f"operation {operation!r} does not exist in protocol 1.{negotiated_minor}",
        )
    if introduced_minor > negotiated_minor:
        raise ProtocolError(
            UNSUPPORTED_OPERATION,
            f"operation {operation!r} requires protocol 1.{introduced_minor}, negotiated 1.{negotiated_minor}",
        )
