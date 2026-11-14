from __future__ import annotations

from collections.abc import Sequence
from typing import Final

DATA_BITS: Final = 24
CHECK_BITS: Final = 4
CELLS: Final = 2 + DATA_BITS + CHECK_BITS + 2
MODULUS: Final = 1 << DATA_BITS
HASH: Final = 2654435761


def check(value: int) -> int:
    return ((value * HASH) >> 20) & ((1 << CHECK_BITS) - 1)


def gray(value: int) -> int:
    return value ^ (value >> 1)


def ungray(code: int) -> int:
    value = code
    shift = code >> 1
    while shift:
        value ^= shift
        shift >>= 1
    return value


def encode(value: int) -> list[int]:
    if not 0 <= value < MODULUS:
        raise ValueError("a strip value needs 0 <= value < 2**24")
    code = gray(value)
    bits = [0, 1]
    bits += [(code >> bit) & 1 for bit in range(DATA_BITS - 1, -1, -1)]
    total = check(value)
    bits += [(total >> bit) & 1 for bit in range(CHECK_BITS - 1, -1, -1)]
    return [*bits, 0, 1]


def decode(levels: Sequence[float]) -> int | None:
    if len(levels) != CELLS:
        return None
    dark = (levels[0] + levels[-2]) / 2
    light = (levels[1] + levels[-1]) / 2
    if light - dark < 48:
        return None
    middle = (dark + light) / 2
    bits = [1 if level > middle else 0 for level in levels]
    if bits[:2] != [0, 1] or bits[-2:] != [0, 1]:
        return None
    code = 0
    for bit in bits[2 : 2 + DATA_BITS]:
        code = (code << 1) | bit
    total = 0
    for bit in bits[2 + DATA_BITS : 2 + DATA_BITS + CHECK_BITS]:
        total = (total << 1) | bit
    value = ungray(code)
    return value if check(value) == total else None


def clock_delta_ms(later: float, clock: int) -> float:
    return (int(later) - clock) % MODULUS + (later - int(later))


def event_fields(value: int) -> tuple[int, int, int]:
    return (value >> 12) & 0xFFF, (value >> 7) & 0x1F, value & 0x7F
