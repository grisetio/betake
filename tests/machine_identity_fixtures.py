from __future__ import annotations

from typing import Any, Final

from benchmark.synthetic_identity import (
    CAPTURED_ONLY,
    SYNTHETIC_CAPTURE,
    synthetic_capture,
    synthetic_identity_record,
)

__all__ = (
    "CAPTURED_ONLY",
    "SYNTHETIC_CAPTURE",
    "SYNTHETIC_IDENTITY",
    "synthetic_capture",
)

SYNTHETIC_IDENTITY: Final[dict[str, Any]] = synthetic_identity_record()
