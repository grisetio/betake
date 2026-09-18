"""Shared child-frame numbering and boundary markers for model-facing output."""

from __future__ import annotations

from dataclasses import dataclass


@dataclass(frozen=True)
class FrameBoundary:
    opening: str
    closing: str


class FrameMarkers:
    """Format per-output child-frame markers in document order."""

    def __init__(self) -> None:
        self._next_number = 1

    def attached(self) -> FrameBoundary:
        """Return opening and closing markers for the next attached frame."""

        number = self._take_number()
        return FrameBoundary(f"[frame {number}]", f"[/frame {number}]")

    def unavailable(self) -> str:
        """Return the marker for the next inaccessible or detached frame."""

        return f"[frame {self._take_number()} unavailable]"

    def _take_number(self) -> int:
        number = self._next_number
        self._next_number = number + 1
        return number
