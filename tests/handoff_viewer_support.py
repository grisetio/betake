from __future__ import annotations

import time
from collections.abc import Callable

from tests.hang_guard import HANG_GUARD_SECONDS


def wait_until(
    condition: Callable[[], bool], timeout: float = HANG_GUARD_SECONDS
) -> None:
    deadline = time.monotonic() + timeout
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError("condition was not met in time")
        time.sleep(0.01)
