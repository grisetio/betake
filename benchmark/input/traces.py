from __future__ import annotations

import csv
import itertools
import json
import math
from collections.abc import Iterable, Iterator, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from benchmark.input.motor import Box

MIN_HOP_DISTANCE_PX: Final = 20.0
MAX_HOP_MS: Final = 5000.0
ONSET_RADIUS_PX: Final = 2.0
MAX_HOLD_MS: Final = 2000.0
WINDOW_KEYS: Final = 32
MIN_WINDOW_KEYS: Final = 20
MAX_KEY_GAP_MS: Final = 3000.0
SHIFT: Final = "\x00shift"
HIT_MATCH_MS: Final = 100.0


@dataclass(frozen=True, slots=True)
class Hop:
    source: str
    group: str
    times: tuple[float, ...]
    xs: tuple[float, ...]
    ys: tuple[float, ...]
    press_at: float
    release_at: float | None
    target: Box | None = None
    device: str = "unknown"

    @property
    def distance(self) -> float:
        return math.hypot(self.xs[-1] - self.xs[0], self.ys[-1] - self.ys[0])

    @property
    def hold_ms(self) -> float | None:
        return None if self.release_at is None else self.release_at - self.press_at


@dataclass(frozen=True, slots=True)
class Keystroke:
    char: str
    down: float
    up: float


@dataclass(frozen=True, slots=True)
class KeyWindow:
    source: str
    group: str
    strokes: tuple[Keystroke, ...]


def _trim_onset(times: list[float], xs: list[float], ys: list[float]) -> int:
    for index in range(1, len(xs)):
        if math.hypot(xs[index] - xs[0], ys[index] - ys[0]) > ONSET_RADIUS_PX:
            return index - 1
    return len(xs) - 1


def make_hop(
    source: str,
    group: str,
    moves: Sequence[tuple[float, float, float]],
    press: tuple[float, float, float],
    release_at: float | None,
    *,
    target: Box | None = None,
    device: str = "unknown",
) -> Hop | None:
    samples = [(round(t), x, y) for t, x, y in moves if t <= press[0]]
    if not samples or (samples[-1][1], samples[-1][2]) != (press[1], press[2]):
        samples.append((round(press[0]), press[1], press[2]))
    times = [t for t, _, _ in samples]
    xs = [x for _, x, _ in samples]
    ys = [y for _, _, y in samples]
    start = _trim_onset(times, xs, ys)
    times, xs, ys = times[start:], xs[start:], ys[start:]
    if len(times) < 3:
        return None
    hop = Hop(
        source,
        group,
        tuple(float(t) for t in times),
        tuple(xs),
        tuple(ys),
        float(round(press[0])),
        None if release_at is None else float(round(release_at)),
        target,
        device,
    )
    if hop.distance < MIN_HOP_DISTANCE_PX or hop.times[-1] - hop.times[0] > MAX_HOP_MS:
        return None
    hold = hop.hold_ms
    if hold is not None and not 0 <= hold <= MAX_HOLD_MS:
        return None
    return hop


def sapimouse_hops(root: Path) -> Iterator[Hop]:
    for path in sorted(root.glob("user*/session_*.csv")):
        group = path.parent.name
        with path.open(newline="") as handle:
            rows = list(csv.reader(handle))[1:]
        moves: list[tuple[float, float, float]] = []
        clean = False
        pending: tuple[float, float, float] | None = None
        for row in rows:
            if len(row) != 5:
                continue
            at, button, state = float(row[0]), row[1], row[2]
            x, y = float(row[3]), float(row[4])
            if pending is not None and button == "Left" and state == "Released":
                hop = make_hop("sapimouse", group, moves, pending, at)
                if hop is not None:
                    yield hop
                pending = None
                moves = []
                clean = True
                continue
            if pending is not None:
                pending = None
                clean = False
                moves = []
                continue
            if state == "Move" and button == "NoButton":
                moves.append((at, x, y))
            elif button == "Left" and state == "Pressed" and clean:
                pending = (at, x, y)
            elif button == "Left" and state == "Released":
                moves = []
                clean = True
            else:
                moves = []
                clean = button == "NoButton"


def sapimouse_intervals(root: Path) -> dict[str, float]:
    rates: dict[str, float] = {}
    for path in sorted(root.glob("user*/session_*.csv")):
        with path.open(newline="") as handle:
            times = [
                float(row[0])
                for row in list(csv.reader(handle))[1:]
                if len(row) == 5 and row[2] == "Move"
            ]
        gaps = sorted(b - a for a, b in itertools.pairwise(times) if 0 < b - a < 100)
        if gaps:
            rates[f"{path.parent.name}/{path.stem}"] = gaps[len(gaps) // 2]
    return rates


def load_record(path: Path) -> dict[str, object]:
    record = json.loads(path.read_text())
    if not isinstance(record, dict) or record.get("schema") != 1:
        raise ValueError(f"{path} is not a capture record")
    return record


def capture_hops(record: dict[str, object], source: str, group: str) -> Iterator[Hop]:
    pointer = record["pointer"]
    targets = record["targets"]
    rounds = record.get("rounds") or []
    assert (
        isinstance(pointer, list)
        and isinstance(targets, list)
        and isinstance(rounds, list)
    )
    devices = {entry["index"]: entry.get("device", "unknown") for entry in rounds}
    boxes = {(entry["round"], entry["index"]): entry for entry in targets}
    moves: list[tuple[float, float, float]] = []
    pending: tuple[float, float, float] | None = None
    pending_round = -1
    after_release = False
    for row in pointer:
        kind, at, x, y = row[0], row[1], row[2], row[3]
        section, round_index = row[15], row[16]
        if section != "targets":
            moves, pending, after_release = [], None, False
            continue
        if kind == "pointermove":
            moves.append((at, x, y))
        elif kind == "pointerdown":
            pending, pending_round = (at, x, y), round_index
        elif kind == "pointerup" and pending is not None:
            entry = boxes.get((pending_round, _hit_index(targets, pending_round, at)))
            if after_release and entry is not None:
                box = Box(entry["x"], entry["y"], entry["width"], entry["height"])
                device = str(devices.get(pending_round, "unknown"))
                hop = make_hop(
                    source, group, moves, pending, at, target=box, device=device
                )
                if hop is not None:
                    yield hop
            moves, pending, after_release = [], None, entry is not None


def _hit_index(
    targets: Sequence[dict[str, object]], round_index: int, at: float
) -> int:
    best, best_gap = -1, HIT_MATCH_MS
    for entry in targets:
        hit = entry.get("hitAt")
        if entry.get("round") != round_index or not isinstance(hit, (int, float)):
            continue
        gap = abs(hit - at)
        if gap < best_gap:
            best, best_gap = int(entry["index"]), gap
    return best


def windows(
    source: str,
    group: str,
    strokes: Sequence[Keystroke],
    *,
    size: int = WINDOW_KEYS,
    minimum: int = MIN_WINDOW_KEYS,
) -> Iterator[KeyWindow]:
    run: list[Keystroke] = []

    def flush() -> Iterator[KeyWindow]:
        for start in range(0, len(run), size):
            chunk = run[start : start + size]
            if sum(1 for stroke in chunk if stroke.char != SHIFT) >= minimum:
                yield KeyWindow(source, group, tuple(chunk))

    previous: Keystroke | None = None
    for stroke in strokes:
        broken = (
            len(stroke.char) != 1
            and stroke.char != SHIFT
            or stroke.up < stroke.down
            or stroke.up - stroke.down > MAX_HOLD_MS
            or (previous is not None and stroke.down - previous.down > MAX_KEY_GAP_MS)
        )
        if broken:
            yield from flush()
            run = []
            previous = None
            continue
        run.append(stroke)
        previous = stroke
    yield from flush()


def capture_windows(
    record: dict[str, object],
    source: str,
    group: str,
    *,
    size: int = WINDOW_KEYS,
    minimum: int = MIN_WINDOW_KEYS,
) -> Iterator[KeyWindow]:
    keys = record.get("keys")
    phrases = record.get("phrases")
    assert isinstance(keys, list) and isinstance(phrases, list)
    by_phrase: dict[int, list[Keystroke]] = {}
    open_downs: dict[tuple[int, int, str], float] = {}
    for kind, at, phrase_index, position, key_kind, _repeat, _trusted in keys:
        slot = "shift" if key_kind == "shift" else "key"
        if kind == "down":
            if key_kind in {"char", "shift"}:
                open_downs[(phrase_index, position, slot)] = at
            elif key_kind in {"miss", "backspace", "other"}:
                by_phrase.setdefault(phrase_index, []).append(
                    Keystroke("\x00edit", at, at)
                )
            continue
        down = open_downs.pop((phrase_index, position, slot), None)
        if down is None or not 0 <= phrase_index < len(phrases):
            continue
        phrase = str(phrases[phrase_index])
        char = (
            SHIFT
            if slot == "shift"
            else phrase[position]
            if 0 <= position < len(phrase)
            else "\x00edit"
        )
        by_phrase.setdefault(phrase_index, []).append(Keystroke(char, down, at))
    for index in sorted(by_phrase):
        strokes = sorted(by_phrase[index], key=lambda stroke: stroke.down)
        yield from windows(
            source, f"{group}/{index}", strokes, size=size, minimum=minimum
        )


def aalto_windows(root: Path, limit: int | None = None) -> Iterator[KeyWindow]:
    files = sorted(root.glob("*_keystrokes.txt"))
    for path in files[:limit]:
        sections: dict[str, list[Keystroke]] = {}
        with path.open(encoding="utf-8", errors="replace", newline="") as handle:
            reader = csv.reader(handle, delimiter="\t", quoting=csv.QUOTE_NONE)
            next(reader, None)
            for row in reader:
                if len(row) < 9:
                    continue
                try:
                    down, up = float(row[5]), float(row[6])
                except ValueError:
                    continue
                letter = row[7]
                char = (
                    SHIFT
                    if letter == "SHIFT"
                    else letter
                    if len(letter) == 1
                    else "\x00edit"
                )
                sections.setdefault(row[1], []).append(Keystroke(char, down, up))
        participant = path.name.split("_", 1)[0]
        for strokes in sections.values():
            yield from windows(
                "aalto", participant, sorted(strokes, key=lambda stroke: stroke.down)
            )


def _keyrecs_char(name: str) -> str:
    if name == "Shift":
        return SHIFT
    if name == "Space":
        return " "
    return name if len(name) == 1 else "\x00edit"


def keyrecs_windows(path: Path) -> Iterator[KeyWindow]:
    with path.open(newline="") as handle:
        reader = csv.reader(handle)
        header = next(reader)
        columns = {name.strip(): index for index, name in enumerate(header)}
        rows = list(reader)
    hold_column = columns["DU.key1.key1"]
    dd_column = columns["DD.key1.key2"]
    current: tuple[str, str] | None = None
    strokes: list[Keystroke] = []
    clock = 0.0
    previous_second: str | None = None

    def emit() -> Iterable[KeyWindow]:
        if current is None:
            return ()
        return windows(
            "keyrecs", current[0], sorted(strokes, key=lambda stroke: stroke.down)
        )

    for row in rows:
        try:
            key = (row[0], row[1])
            first, second = row[2], row[3]
            hold = float(row[hold_column]) * 1000
            interval = float(row[dd_column]) * 1000
        except (IndexError, ValueError):
            continue
        if key != current or (previous_second is not None and first != previous_second):
            yield from emit()
            current, strokes, clock = key, [], 0.0
        strokes.append(
            Keystroke(_keyrecs_char(first), round(clock), round(clock + hold))
        )
        clock += interval
        previous_second = second
    yield from emit()
