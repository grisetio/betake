from __future__ import annotations

import math
import random
from dataclasses import dataclass
from typing import Final

PLAN_ADMIT_FACTOR: Final = 1.1
PLAN_ADMIT_MARGIN_MS: Final = 250.0


@dataclass(frozen=True, slots=True)
class Pace:
    median: float
    spread: float
    low: float
    high: float

    def sample(self, rng: random.Random) -> float:
        drawn = rng.lognormvariate(math.log(self.median), self.spread)
        return min(self.high, max(self.low, drawn))


KEY_HOLD: Final = Pace(median=0.085, spread=0.25, low=0.045, high=0.16)
KEY_GAP: Final = Pace(median=0.07, spread=0.5, low=0.02, high=0.4)
CHORD_STAGGER: Final = Pace(median=0.05, spread=0.3, low=0.025, high=0.1)
PAUSE_BEFORE_KEYS: Final = Pace(median=0.25, spread=0.3, low=0.12, high=0.5)
