from __future__ import annotations

import math
import random
import sys
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from typing import Final, Protocol

Sleep = Callable[[float], Awaitable[None]]


class Keyboard(Protocol):
    async def down(self, key: str) -> None: ...

    async def up(self, key: str) -> None: ...

    async def insert_text(self, text: str) -> None: ...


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
COMMAND_KEY: Final = "Meta" if sys.platform == "darwin" else "Control"
SELECT_ALL: Final = (COMMAND_KEY, "a")
TO_END: Final = (
    ("Meta", "ArrowDown") if sys.platform == "darwin" else ("Control", "End")
)
CLEAR_KEY: Final = "Backspace"
KEYED_CHARACTERS: Final = frozenset(
    {chr(code) for code in range(0x20, 0x7F)} | {"\n", "\r"}
)


async def tap(keyboard: Keyboard, key: str, rng: random.Random, sleep: Sleep) -> None:
    await keyboard.down(key)
    await sleep(KEY_HOLD.sample(rng))
    await keyboard.up(key)


async def press_chord(
    keyboard: Keyboard, keys: Sequence[str], rng: random.Random, sleep: Sleep
) -> None:
    for index, key in enumerate(keys):
        if index:
            await sleep(CHORD_STAGGER.sample(rng))
        await keyboard.down(key)
    await sleep(KEY_HOLD.sample(rng))
    for index, key in enumerate(reversed(keys)):
        if index:
            await sleep(CHORD_STAGGER.sample(rng))
        await keyboard.up(key)


async def type_keys(
    keyboard: Keyboard, text: str, rng: random.Random, sleep: Sleep
) -> None:
    for index, character in enumerate(text):
        if index:
            await sleep(KEY_GAP.sample(rng))
        if character in KEYED_CHARACTERS:
            await tap(keyboard, character, rng, sleep)
        else:
            await keyboard.insert_text(character)


async def paste_text(
    keyboard: Keyboard, text: str, rng: random.Random, sleep: Sleep
) -> None:
    await keyboard.down(COMMAND_KEY)
    await sleep(CHORD_STAGGER.sample(rng))
    await keyboard.insert_text(text)
    await sleep(KEY_HOLD.sample(rng))
    await keyboard.up(COMMAND_KEY)
