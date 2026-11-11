from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class FrameBoundary:
    opening: str
    closing: str


class FrameMarkers:
    def __init__(self) -> None:
        self._next_number = 1

    def attached(self) -> FrameBoundary:

        number = self._take_number()
        return FrameBoundary(f"[frame {number}]", f"[/frame {number}]")

    def unavailable(self) -> str:

        return f"[frame {self._take_number()} unavailable]"

    def _take_number(self) -> int:
        number = self._next_number
        self._next_number = number + 1
        return number
