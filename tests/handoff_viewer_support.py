from __future__ import annotations

import asyncio
import threading
import time

from benchmark.handoff_viewer import (
    FRAME_HEADER,
    VIEWER_TIMEOUT,
    HttpReply,
    ScriptedViewer,
    StreamedFrame,
    authority_of,
    http_request,
    wait_until,
)
from live_web.handoff_notice import HandoffNotice

__all__ = [
    "FRAME_HEADER",
    "VIEWER_TIMEOUT",
    "HttpReply",
    "RecordingNotifier",
    "ScriptedViewer",
    "StreamedFrame",
    "authority_of",
    "http_request",
    "wait_until",
]


class RecordingNotifier:
    def __init__(self) -> None:
        self.notices: list[HandoffNotice] = []
        self.posted = threading.Event()
        self.withdrawn = threading.Event()

    async def __call__(self, notice: HandoffNotice) -> None:
        self.notices.append(notice)
        self.posted.set()
        try:
            await _forever()
        finally:
            self.withdrawn.set()

    def wait_for_url(self, count: int = 1) -> str:
        deadline = time.monotonic() + VIEWER_TIMEOUT
        while len(self.notices) < count:
            if time.monotonic() > deadline:
                raise AssertionError("no handoff notice was posted")
            time.sleep(0.01)
        return self.notices[count - 1].url


async def _forever() -> None:
    await asyncio.Event().wait()
