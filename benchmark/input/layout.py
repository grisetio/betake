from __future__ import annotations

from dataclasses import dataclass
from enum import Enum
from typing import Final


class Hand(Enum):
    LEFT = "left"
    RIGHT = "right"


@dataclass(frozen=True, slots=True)
class KeySite:
    hand: Hand
    finger: int
    row: int


def _rows() -> dict[str, KeySite]:
    rows = ("`1234567890-=", "qwertyuiop[]\\", "asdfghjkl;'", "zxcvbnm,./")
    fingers = (
        (1, 1, 2, 3, 4, 4, 7, 7, 8, 9, 10, 10, 10),
        (1, 2, 3, 4, 4, 7, 7, 8, 9, 10, 10, 10, 10),
        (1, 2, 3, 4, 4, 7, 7, 8, 9, 10, 10),
        (1, 2, 3, 4, 4, 7, 7, 8, 9, 10),
    )
    sites: dict[str, KeySite] = {}
    for row_index, (keys, row_fingers) in enumerate(zip(rows, fingers, strict=True)):
        for key, finger in zip(keys, row_fingers, strict=True):
            hand = Hand.LEFT if finger <= 5 else Hand.RIGHT
            sites[key] = KeySite(hand, finger, row_index)
    sites[" "] = KeySite(Hand.RIGHT, 6, 4)
    return sites


_SITES: Final = _rows()
_SHIFTED: Final = dict(
    zip(
        '~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:"ZXCVBNM<>?',
        "`1234567890-=qwertyuiop[]\\asdfghjkl;'zxcvbnm,./",
    )
)


class Digraph(Enum):
    SAME_FINGER = "same_finger"
    SAME_HAND = "same_hand"
    ALTERNATE = "alternate"
    SPACE = "space"
    OTHER = "other"


def base_key(character: str) -> str:
    return _SHIFTED.get(character, character.lower())


def needs_shift(character: str) -> bool:
    return character in _SHIFTED


def site(character: str) -> KeySite | None:
    return _SITES.get(base_key(character))


def digraph(first: str, second: str) -> Digraph:
    if first == " " or second == " ":
        return Digraph.SPACE
    a, b = site(first), site(second)
    if a is None or b is None:
        return Digraph.OTHER
    if a.hand is not b.hand:
        return Digraph.ALTERNATE
    if a.finger == b.finger and base_key(first) != base_key(second):
        return Digraph.SAME_FINGER
    return Digraph.SAME_HAND


def row_distance(first: str, second: str) -> int:
    a, b = site(first), site(second)
    if a is None or b is None:
        return 0
    return abs(a.row - b.row)
