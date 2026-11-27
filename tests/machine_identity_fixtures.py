from __future__ import annotations

from typing import Final

from benchmark.synthetic_identity import (
    CAPTURED_ONLY,
    SYNTHETIC_CAPTURE,
    synthetic_capture,
)
from betake.machine_identity import MachineIdentity
from betake.machine_measure import MeasuredDisplay, MeasuredMachine

__all__ = (
    "CAPTURED_ONLY",
    "SYNTHETIC_CAPTURE",
    "SYNTHETIC_IDENTITY",
    "measured_as",
    "synthetic_capture",
)

SYNTHETIC_IDENTITY: Final = MachineIdentity.from_capture(SYNTHETIC_CAPTURE)


def measured_as(identity: MachineIdentity) -> MeasuredMachine:
    return MeasuredMachine(
        display=MeasuredDisplay(
            screen=identity.screen,
            available=identity.available,
            pixel_ratio=identity.pixel_ratio,
            colour_depth=identity.colour_depth,
            hdr=identity.hdr,
            refresh_rate=identity.refresh_rate,
        ),
        fonts=identity.fonts,
        logical_cores=identity.logical_cores,
        time_zone=identity.time_zone,
        languages=identity.languages,
    )
