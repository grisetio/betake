from __future__ import annotations

from enum import StrEnum
from typing import Final

DEFAULT_QUIET_LIMIT_SECONDS: Final = 600.0


class Metric(StrEnum):
    COLD_START = "cold_start"
    TABS = "tabs"
    ANIMATION = "animation"
    CADENCE = "cadence"
    STREAM = "stream"
    COMMANDS = "commands"
    TELLS = "tells"
