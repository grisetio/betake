from __future__ import annotations

import math
import random
from dataclasses import dataclass
from statistics import NormalDist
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

    @property
    def mean(self) -> float:
        drawn = NormalDist(math.log(self.median), self.spread)
        lifted = NormalDist(drawn.mean + drawn.variance, self.spread)
        between = math.exp(drawn.mean + drawn.variance / 2) * (
            lifted.cdf(math.log(self.high)) - lifted.cdf(math.log(self.low))
        )
        return (
            self.low * drawn.cdf(math.log(self.low))
            + self.high * (1 - drawn.cdf(math.log(self.high)))
            + between
        )


KEY_HOLD: Final = Pace(median=0.085, spread=0.25, low=0.045, high=0.16)
KEY_GAP: Final = Pace(median=0.07, spread=0.5, low=0.02, high=0.4)
CHORD_STAGGER: Final = Pace(median=0.05, spread=0.3, low=0.025, high=0.1)
PAUSE_BEFORE_KEYS: Final = Pace(median=0.25, spread=0.3, low=0.12, high=0.5)
SHIFTED_CHARACTER_SECONDS: Final = KEY_GAP.mean + KEY_HOLD.mean + 2 * CHORD_STAGGER.mean
