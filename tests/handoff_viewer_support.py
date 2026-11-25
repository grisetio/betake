from __future__ import annotations

from collections.abc import Callable

from benchmark.handoff_viewer import (
    FRAME_HEADER,
    VIEWER_TIMEOUT,
    HttpReply,
    ScriptedViewer,
    StreamedFrame,
    authority_of,
    http_request,
)
from benchmark.handoff_viewer import wait_until as _wait_until
from tests.hang_guard import HANG_GUARD_SECONDS

__all__ = [
    "FRAME_HEADER",
    "VIEWER_TIMEOUT",
    "HttpReply",
    "ScriptedViewer",
    "StreamedFrame",
    "authority_of",
    "http_request",
    "wait_until",
]


def wait_until(
    condition: Callable[[], bool], timeout: float = HANG_GUARD_SECONDS
) -> None:
    _wait_until(condition, timeout)
