from __future__ import annotations

import bisect
import itertools
import math
import random
import statistics
import zlib
from collections import Counter
from collections.abc import Callable, Iterator, Mapping, Sequence
from dataclasses import asdict, dataclass, fields, replace
from pathlib import Path
from typing import Any, Final

import numpy as np
from sklearn.metrics import roc_auc_score

from benchmark.input.experiment import (
    Example,
    _boosting,
    _folds,
    _group_bootstrap,
    _linear,
    _oof,
    _tabular,
    _univariate,
)
from benchmark.input.features import (
    KEY_FEATURES,
    KEY_SAMPLING_FEATURES,
    POINTER_FEATURES,
    SAMPLING_FEATURES,
    key_features,
    key_sampling_features,
    landing,
    pointer_features,
    sampling_features,
)
from benchmark.input.motor import (
    Box,
    HumanFit,
    fitted_key_plan,
    fitted_pointer_plan,
    new_persona,
)
from benchmark.input.traces import (
    SHIFT,
    Hop,
    Keystroke,
    KeyWindow,
    capture_hops,
    capture_windows,
    load_record,
    make_hop,
    windows,
)

KEY_WINDOW: Final = 10
KEY_WINDOW_MINIMUM: Final = 8
POINTER_SEGMENT: Final = 3
KEY_SEGMENT: Final = 1
AGENTS_PER_HUMAN: Final = 6
DISTANCE_BINS: Final = 5
SPLIT_DRAWS: Final = 60
PERMUTATIONS: Final = 200
Z95: Final = 1.959964
POWER_CEILING: Final = 100_000

LANDING_FEATURES: Final = ("landing_x", "landing_y", "landing_r")
HOP_ENGINE_FEATURES: Final = (
    "coalesced_share",
    "raw_per_move",
    "frame_ms",
    "moves_per_frame",
    "move_phase_ms",
)
POINTER_MOTION: Final = (*POINTER_FEATURES, *LANDING_FEATURES)
POINTER_ENGINE: Final = (*SAMPLING_FEATURES, *HOP_ENGINE_FEATURES)
KEY_MOTION: Final = KEY_FEATURES
KEY_ENGINE: Final = KEY_SAMPLING_FEATURES
FEATURE_SETS: Final = {
    "pointer": {"motion": POINTER_MOTION, "all": (*POINTER_MOTION, *POINTER_ENGINE)},
    "keys": {"motion": KEY_MOTION, "all": (*KEY_MOTION, *KEY_ENGINE)},
}
MODELS: Final = {"linear": _linear, "boosting": _boosting}
PRIMARY_MODEL: Final = "linear"


@dataclass(frozen=True, slots=True)
class Timeline:
    times: tuple[float, ...]
    rows: tuple[list[Any], ...]
    frames: tuple[float, ...]

    @classmethod
    def of(cls, record: Mapping[str, object]) -> Timeline:
        pointer = record["pointer"]
        frames = record["frames"]
        assert isinstance(pointer, list) and isinstance(frames, list)
        rows = sorted(
            (row for row in pointer if row[15] == "targets"), key=lambda row: row[1]
        )
        return cls(
            tuple(float(row[1]) for row in rows),
            tuple(rows),
            tuple(sorted(float(at) for at in frames)),
        )

    def between(self, start: float, end: float) -> tuple[list[Any], ...]:
        return self.rows[
            bisect.bisect_left(self.times, start) : bisect.bisect_right(self.times, end)
        ]


def hop_engine_features(timeline: Timeline, hop: Hop) -> dict[str, float]:
    start, end = hop.times[0], hop.press_at
    rows = timeline.between(start, end)
    moves = [row for row in rows if row[0] == "pointermove"]
    raw = sum(1 for row in rows if row[0] == "pointerrawupdate")
    first = bisect.bisect_left(timeline.frames, start)
    last = bisect.bisect_right(timeline.frames, end)
    frames = timeline.frames[max(first - 1, 0) : last]
    gaps = [b - a for a, b in itertools.pairwise(frames)]
    phases = []
    for row in moves:
        index = bisect.bisect_right(timeline.frames, float(row[1])) - 1
        if index >= 0:
            phases.append(float(row[1]) - timeline.frames[index])
    return {
        "coalesced_share": statistics.fmean(1.0 if row[5] > 1 else 0.0 for row in moves)
        if moves
        else 0.0,
        "raw_per_move": raw / len(moves) if moves else 0.0,
        "frame_ms": statistics.median(gaps) if gaps else 0.0,
        "moves_per_frame": len(moves) / max(last - first, 1),
        "move_phase_ms": statistics.median(phases) if phases else 0.0,
    }


def landing_features(hop: Hop) -> dict[str, float]:
    offset = landing(hop)
    x, y = offset if offset is not None else (0.0, 0.0)
    return {"landing_x": abs(x), "landing_y": abs(y), "landing_r": math.hypot(x, y)}


def hop_example(hop: Hop, label: int, group: str, timeline: Timeline | None) -> Example:
    engine: dict[str, float] = (
        hop_engine_features(timeline, hop)
        if timeline is not None
        else dict.fromkeys(HOP_ENGINE_FEATURES, 0.0)
    )
    features = {
        **pointer_features(hop),
        **landing_features(hop),
        **sampling_features(hop),
        **engine,
    }
    return Example(label, group, features, [])


def key_example(
    window: KeyWindow, label: int, group: str, rng: random.Random
) -> Example:
    features = {**key_features(window, rng), **key_sampling_features(window)}
    return Example(label, group, features, [])


@dataclass(slots=True)
class Side:
    hops: list[Example]
    windows: list[Example]
    distances: list[float]


def reference_hops(record: dict[str, object]) -> list[Hop]:
    return list(capture_hops(record, "reference", "capture"))


def reference_side(
    record: dict[str, object],
    rng: random.Random,
    keep: Sequence[int] | None = None,
) -> Side:
    timeline = Timeline.of(record)
    hops = reference_hops(record)
    chosen = range(len(hops)) if keep is None else keep
    pointer = [
        hop_example(hops[index], 0, f"human:{index // POINTER_SEGMENT}", timeline)
        for index in chosen
    ]
    key_windows = list(
        capture_windows(
            record,
            "reference",
            "capture",
            size=KEY_WINDOW,
            minimum=KEY_WINDOW_MINIMUM,
        )
    )
    keys = [
        key_example(window, 0, f"human:{index // KEY_SEGMENT}", rng)
        for index, window in enumerate(key_windows)
    ]
    return Side(pointer, keys, [hops[index].distance for index in chosen])


def agent_side(paths: Sequence[Path], rng: random.Random) -> Side:
    pointer: list[Example] = []
    keys: list[Example] = []
    distances: list[float] = []
    for path in paths:
        record = load_record(path)
        timeline = Timeline.of(record)
        group = f"agent:{path.stem}"
        for hop in capture_hops(record, "agent", group):
            pointer.append(hop_example(hop, 1, group, timeline))
            distances.append(hop.distance)
        for window in capture_windows(
            record, "agent", group, size=KEY_WINDOW, minimum=KEY_WINDOW_MINIMUM
        ):
            keys.append(key_example(window, 1, group, rng))
    return Side(pointer, keys, distances)


def distance_matched(
    agent: Sequence[Example],
    agent_distances: Sequence[float],
    human_distances: Sequence[float],
    rng: random.Random,
    per_human: int = AGENTS_PER_HUMAN,
) -> list[Example]:
    logs = sorted(math.log(value) for value in human_distances)
    edges = [logs[int(len(logs) * i / DISTANCE_BINS)] for i in range(1, DISTANCE_BINS)]

    def bin_of(value: float) -> int:
        return sum(1 for edge in edges if math.log(value) >= edge)

    wanted = Counter(bin_of(value) for value in human_distances)
    pools: dict[int, list[Example]] = {}
    for example, distance in zip(agent, agent_distances, strict=True):
        if logs[0] - 0.1 <= math.log(distance) <= logs[-1] + 0.1:
            pools.setdefault(bin_of(distance), []).append(example)
    chosen: list[Example] = []
    for index, count in sorted(wanted.items()):
        pool = list(pools.get(index, []))
        rng.shuffle(pool)
        chosen.extend(pool[: count * per_human])
    return chosen


def _matrix(examples: Sequence[Example], names: Sequence[str]) -> np.ndarray:
    return np.array([[e.features[n] for n in names] for e in examples], dtype=float)


def cv_scores(
    examples: Sequence[Example], names: Sequence[str], model: str, seed: int
) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    labels = np.array([e.label for e in examples])
    groups = np.array([e.group for e in examples])
    folds = _folds(labels, groups, seed)
    scores = _oof(
        _tabular(MODELS[model], _matrix(examples, names), labels), labels, folds
    )
    return labels, groups, scores


def score(
    examples: Sequence[Example], names: Sequence[str], seed: int
) -> dict[str, object]:
    result: dict[str, object] = {
        "n_agent": sum(e.label for e in examples),
        "n_human": sum(1 - e.label for e in examples),
        "human_groups": len({e.group for e in examples if e.label == 0}),
        "agent_groups": len({e.group for e in examples if e.label == 1}),
    }
    for model in MODELS:
        labels, groups, scores = cv_scores(examples, names, model, seed)
        low, high = _group_bootstrap(labels, scores, groups, seed)
        result[model] = {
            "auc": round(float(roc_auc_score(labels, scores)), 3),
            "ci_low": round(low, 3),
            "ci_high": round(high, 3),
        }
    return result


def permutation_null(
    examples: Sequence[Example],
    names: Sequence[str],
    seed: int,
    rounds: int = PERMUTATIONS,
) -> list[float]:
    groups = sorted({e.group for e in examples})
    label_of = {e.group: e.label for e in examples}
    labels = [label_of[group] for group in groups]
    rng = random.Random(seed)
    values: list[float] = []
    for round_index in range(rounds):
        shuffled = labels[:]
        rng.shuffle(shuffled)
        mapping = dict(zip(groups, shuffled, strict=True))
        permuted = [replace_label(e, mapping[e.group]) for e in examples]
        if len({e.label for e in permuted}) < 2:
            continue
        labels_array, _, scores = cv_scores(
            permuted, names, PRIMARY_MODEL, seed + round_index
        )
        values.append(float(roc_auc_score(labels_array, scores)))
    return values


def permutation_p(
    examples: Sequence[Example],
    names: Sequence[str],
    observed: float,
    seed: int,
    rounds: int = PERMUTATIONS,
) -> float:
    values = permutation_null(examples, names, seed, rounds)
    return round(
        (sum(1 for value in values if value >= observed) + 1) / (len(values) + 1), 4
    )


def replace_label(example: Example, label: int) -> Example:
    return Example(label, example.group, example.features, example.sequence)


def split_half(
    human: Sequence[Example], names: Sequence[str], seed: int, draws: int = SPLIT_DRAWS
) -> dict[str, object]:
    groups = sorted({e.group for e in human})
    rng = random.Random(seed)
    values: dict[str, list[float]] = {model: [] for model in MODELS}
    for draw in range(draws):
        rng.shuffle(groups)
        half = set(groups[: len(groups) // 2])
        relabeled = [replace_label(e, 1 if e.group in half else 0) for e in human]
        for model in MODELS:
            labels, _, scores = cv_scores(relabeled, names, model, seed + draw)
            values[model].append(float(roc_auc_score(labels, scores)))
    return {
        model: {
            "median": round(statistics.median(found), 3),
            "q95": round(float(np.percentile(found, 95)), 3),
            "draws": len(found),
        }
        for model, found in values.items()
    }


def hanley_mcneil_se(auc: float, positives: int, negatives: int) -> float:
    q1 = auc / (2 - auc)
    q2 = 2 * auc * auc / (1 + auc)
    variance = (
        auc * (1 - auc)
        + (positives - 1) * (q1 - auc * auc)
        + (negatives - 1) * (q2 - auc * auc)
    ) / (positives * negatives)
    return math.sqrt(max(variance, 1e-12))


def humans_to_settle(
    auc: float,
    ci: tuple[float, float],
    humans: int,
    agents: int,
    threshold: float,
    agents_per_human: int = AGENTS_PER_HUMAN,
) -> int | None:
    effect = abs(auc - threshold)
    if effect < 0.005:
        return None
    target = min(max(auc, 0.501), 0.999)
    observed_se = (ci[1] - ci[0]) / (2 * Z95)
    design = max(1.0, (observed_se / hanley_mcneil_se(target, agents, humans)) ** 2)
    for count in itertools.chain(range(2, 200), range(200, POWER_CEILING, 50)):
        se = math.sqrt(design) * hanley_mcneil_se(
            target, max(agents, agents_per_human * count), count
        )
        if Z95 * se < effect:
            return count
    return None


DETECTION_P: Final = 0.05
DETECTION_AUCS: Final = (0.55, 0.6, 0.7, 0.8, 0.9)


@dataclass(frozen=True, slots=True)
class Verdict:
    auc: float
    split_half_q95: float
    within_split_half: bool
    permutation_p: float | None
    detected: bool | None
    settled: bool
    humans_to_detect: int | None
    humans_to_settle_split_half: int | None


def verdict(
    result: Mapping[str, Any],
    threshold: float,
    humans: int,
    agents: int,
    p_value: float | None,
) -> Verdict:
    primary = result[PRIMARY_MODEL]
    auc, low, high = primary["auc"], primary["ci_low"], primary["ci_high"]
    within = auc <= threshold
    return Verdict(
        auc,
        threshold,
        within,
        p_value,
        None if p_value is None else p_value < DETECTION_P,
        high < threshold if within else low > threshold,
        humans_to_settle(auc, (low, high), humans, agents, 0.5),
        humans_to_settle(auc, (low, high), humans, agents, threshold),
    )


def score_arm(
    human: Sequence[Example],
    agent: Sequence[Example],
    action: str,
    thresholds: Mapping[str, float],
    seed: int,
    permutations: int,
) -> dict[str, object]:
    examples = [*agent, *human]
    out: dict[str, object] = {}
    for kind, names in FEATURE_SETS[action].items():
        result = score(examples, names, seed)
        primary = result[PRIMARY_MODEL]
        assert isinstance(primary, dict)
        p_value = (
            permutation_p(examples, names, primary["auc"], seed, permutations)
            if permutations
            else None
        )
        found = verdict(result, thresholds[kind], len(human), len(agent), p_value)
        result["verdict"] = asdict(found)
        result["univariate"] = _univariate(examples, names)[:8]
        out[kind] = result
    return out


def device_profile(records: Sequence[Mapping[str, object]]) -> dict[str, object]:
    frame_gaps: list[float] = []
    move_gaps: list[float] = []
    inner_gaps: list[float] = []
    phases: list[float] = []
    coalesced: Counter[int] = Counter()
    per_frame: Counter[int] = Counter()
    raw = 0
    presses: Counter[tuple[int, float]] = Counter()
    releases: Counter[tuple[int, float]] = Counter()
    contact: Counter[tuple[float, float, float]] = Counter()
    kinds: Counter[tuple[str, int]] = Counter()
    offsets_per_record: list[int] = []
    predicted: Counter[int] = Counter()
    trusted = [0, 0]
    fractional = {"pointer": [0, 0], "keys": [0, 0], "frames": [0, 0], "wheel": [0, 0]}
    wheel_modes: Counter[int] = Counter()
    latency: list[float] = []
    subpixel = [0, 0]
    ratios: Counter[float] = Counter()

    def tally(kind: str, values: Sequence[float]) -> None:
        fractional[kind][0] += sum(1 for value in values if value != int(value))
        fractional[kind][1] += len(values)

    for record in records:
        raw_frames = record["frames"]
        assert isinstance(raw_frames, list)
        frames = sorted(float(at) for at in raw_frames)
        pointer = record["pointer"]
        keys = record["keys"]
        wheel = record.get("wheel") or []
        assert isinstance(pointer, list) and isinstance(keys, list)
        assert isinstance(wheel, list)
        frame_gaps.extend(b - a for a, b in itertools.pairwise(frames))
        tally("frames", frames)
        moves = [
            row for row in pointer if row[0] == "pointermove" and row[15] == "targets"
        ]
        move_gaps.extend(
            b[1] - a[1] for a, b in itertools.pairwise(moves) if 0 < b[1] - a[1] < 100
        )
        raw += sum(
            1
            for row in pointer
            if row[0] == "pointerrawupdate" and row[15] == "targets"
        )
        frame_counts: Counter[int] = Counter()
        device = record.get("device")
        if isinstance(device, dict) and isinstance(device.get("window"), dict):
            ratios[float(device["window"].get("devicePixelRatio") or 0)] += 1
        subpixel[0] += sum(
            1 for row in moves if row[2] != int(row[2]) or row[3] != int(row[3])
        )
        subpixel[1] += len(moves)
        for row in moves:
            coalesced[int(row[5])] += 1
            predicted[int(row[17])] += 1
            latency.append(float(row[14]))
            index = bisect.bisect_right(frames, float(row[1])) - 1
            if index >= 0:
                phases.append(float(row[1]) - frames[index])
                frame_counts[index] += 1
        per_frame.update(min(count, 9) for count in frame_counts.values())
        for row in pointer:
            kinds[(str(row[9]), int(row[10]))] += 1
            trusted[0] += int(row[11])
            trusted[1] += 1
            if row[0] == "pointerdown":
                presses[(int(row[4]), float(row[6]))] += 1
            elif row[0] == "pointerup":
                releases[(int(row[4]), float(row[6]))] += 1
            elif row[0] == "pointermove":
                contact[(float(row[6]), float(row[7]), float(row[8]))] += 1
        offsets_per_record.append(len({(row[12], row[13]) for row in pointer}))
        tally("pointer", [float(row[1]) for row in pointer])
        tally("keys", [float(row[1]) for row in keys])
        tally("wheel", [float(entry[2]) for entry in wheel])
        wheel_modes.update(int(entry[4]) for entry in wheel)
        batches = record.get("coalesced") or []
        assert isinstance(batches, list)
        for _, entries in batches:
            inner_gaps.extend(
                b[0] - a[0] for a, b in itertools.pairwise(entries) if b[0] > a[0]
            )
    moves_total = sum(coalesced.values())

    def quantiles(values: Sequence[float]) -> list[float] | None:
        if len(values) < 5:
            return None
        ordered = sorted(values)
        return [
            round(ordered[min(len(ordered) - 1, int(share * len(ordered)))], 2)
            for share in (0.1, 0.25, 0.5, 0.75, 0.9)
        ]

    return {
        "records": len(records),
        "raf_interval_ms": quantiles(frame_gaps),
        "move_interval_ms": quantiles(move_gaps),
        "pointermoves": moves_total,
        "coalesced_gt1_share": round(
            sum(n for k, n in coalesced.items() if k > 1) / moves_total, 4
        )
        if moves_total
        else None,
        "coalesced_inner_interval_ms": quantiles(inner_gaps),
        "rawupdate_per_move": round(raw / moves_total, 3) if moves_total else None,
        "moves_per_frame_share": {
            str(count): round(n / max(sum(per_frame.values()), 1), 4)
            for count, n in sorted(per_frame.items())
        },
        "move_after_frame_ms": quantiles(phases),
        "dispatch_latency_ms": quantiles(latency),
        "press_buttons_pressure": [[*key, n] for key, n in presses.most_common(3)],
        "release_buttons_pressure": [[*key, n] for key, n in releases.most_common(3)],
        "move_pressure_width_height": [[*key, n] for key, n in contact.most_common(3)],
        "pointer_type_source": [[*key, n] for key, n in kinds.most_common(3)],
        "trusted_share": round(trusted[0] / max(trusted[1], 1), 4),
        "screen_offsets_per_record": sorted(set(offsets_per_record)),
        "predicted_events": dict(predicted.most_common(3)),
        "fractional_timestamp_share": {
            kind: round(n / total, 3) if total else None
            for kind, (n, total) in fractional.items()
        },
        "wheel_delta_modes": dict(wheel_modes),
        "subpixel_move_share": round(subpixel[0] / max(subpixel[1], 1), 3),
        "device_pixel_ratio": dict(ratios),
    }


def phrases_of(record: Mapping[str, object]) -> list[str]:
    phrases = record["phrases"]
    assert isinstance(phrases, list)
    return [str(phrase) for phrase in phrases]


Task = tuple[tuple[float, float], Box]


def tasks_of(hops: Sequence[Hop]) -> list[Task]:
    return [
        ((hop.xs[0], hop.ys[0]), hop.target) for hop in hops if hop.target is not None
    ]


def synthetic_hops(
    tasks: Sequence[tuple[tuple[float, float], Box]],
    fit: HumanFit,
    runs: int,
    repeats: int,
    seed: int,
) -> Iterator[tuple[Hop, str]]:
    for run in range(runs):
        rng = random.Random(seed * 1000 + run)
        persona = new_persona(fit, rng)
        clock = 1000.0
        for _ in range(repeats):
            for start, box in tasks:
                plan = fitted_pointer_plan(start, box, fit, persona, rng)
                moves = [
                    (float(round(clock + s.at_ms)), s.x, s.y) for s in plan.samples
                ]
                last = plan.samples[-1]
                press_at = clock + plan.movement_ms + plan.settle_ms
                hop = make_hop(
                    "synthetic",
                    f"run{run}",
                    moves,
                    (press_at, last.x, last.y),
                    press_at + plan.hold_ms,
                    target=box,
                )
                clock = press_at + plan.hold_ms + 500.0
                if hop is not None:
                    yield hop, f"agent:run{run}"


def synthetic_windows(
    phrases: Sequence[str], fit: HumanFit, runs: int, repeats: int, seed: int
) -> Iterator[tuple[KeyWindow, str]]:
    for run in range(runs):
        rng = random.Random(seed * 1000 + run)
        persona = new_persona(fit, rng)
        for repeat in range(repeats):
            for index, phrase in enumerate(phrases):
                events = fitted_key_plan(phrase, fit, persona, rng)
                downs: dict[tuple[str, int], float] = {}
                strokes: list[Keystroke] = []
                for event in events:
                    slot = (event.key, event.position)
                    if event.down:
                        downs[slot] = event.at_ms
                        continue
                    down = downs.pop(slot)
                    char = SHIFT if event.key == "Shift" else phrase[event.position]
                    strokes.append(Keystroke(char, down, event.at_ms))
                strokes.sort(key=lambda stroke: stroke.down)
                for window in windows(
                    "synthetic",
                    f"run{run}/{repeat}/{index}",
                    strokes,
                    size=KEY_WINDOW,
                    minimum=KEY_WINDOW_MINIMUM,
                ):
                    yield window, f"agent:run{run}"


def _log_sd(values: Sequence[float]) -> float:
    logs = [math.log(value) for value in values if value > 0]
    return statistics.pstdev(logs) if len(logs) > 1 else 0.0


def reference_timing(
    record: dict[str, object], hops: Sequence[Hop]
) -> dict[str, float]:
    holds = [hop.hold_ms for hop in hops if hop.hold_ms is not None]
    settles = [max(hop.press_at - hop.times[-1], 1.0) for hop in hops]
    key_windows = list(
        capture_windows(record, "reference", "fit", size=10_000, minimum=2)
    )
    letters = [
        [stroke for stroke in window.strokes if stroke.char != SHIFT]
        for window in key_windows
    ]
    key_holds = [s.up - s.down for run in letters for s in run if s.up > s.down]
    intervals = [b.down - a.down for run in letters for a, b in itertools.pairwise(run)]
    typing = [value for value in intervals if value <= 500]
    after_space = [
        b.down - a.down
        for run in letters
        for a, b in itertools.pairwise(run)
        if a.char == " "
    ]
    features = [pointer_features(hop) for hop in hops]
    return {
        "hops": len(hops),
        "keystrokes": sum(len(run) for run in letters),
        "click_hold_ms": statistics.median(holds),
        "click_hold_log_sd": _log_sd(holds),
        "settle_ms": statistics.median(settles),
        "settle_log_sd": _log_sd(settles),
        "key_hold_ms": statistics.median(key_holds),
        "key_hold_log_sd": _log_sd(key_holds),
        "key_interval_ms": statistics.median(intervals),
        "key_interval_log_sd": _log_sd(typing),
        "pause_share": sum(1 for value in intervals if value > 500) / len(intervals),
        "pause_after_space_share": sum(1 for value in after_space if value > 500)
        / max(len(after_space), 1),
        **shape_summary(features),
    }


SHAPE_MEDIANS: Final = (
    "ms_per_bit",
    "peak_time_share",
    "speed_cv",
    "end_speed_share",
    "straightness",
    "turning_mean",
    "jitter",
    "final_quarter_path",
    "peak_speed",
)
SHAPE_MEANS: Final = ("pauses", "submovements")
SHAPE_TARGETS: Final = (*SHAPE_MEDIANS, *SHAPE_MEANS)


def shape_summary(features: Sequence[Mapping[str, float]]) -> dict[str, float]:
    return {
        **{
            name: statistics.median(f[name] for f in features) for name in SHAPE_MEDIANS
        },
        **{name: statistics.fmean(f[name] for f in features) for name in SHAPE_MEANS},
    }


def _shape_of(tasks: Sequence[Task], fit: HumanFit, seed: int) -> dict[str, float]:
    return shape_summary(
        [pointer_features(hop) for hop, _ in synthetic_hops(tasks, fit, 4, 2, seed)]
    )


def _shape_distance(found: Mapping[str, float], wanted: Mapping[str, float]) -> float:
    total = 0.0
    for name in SHAPE_TARGETS:
        scale = max(abs(wanted[name]), 0.05)
        total += ((found[name] - wanted[name]) / scale) ** 2
    return total


def _key_dd_median(phrases: Sequence[str], fit: HumanFit, seed: int) -> float:
    intervals = []
    for window, _ in synthetic_windows(phrases, fit, 4, 3, seed):
        letters = [s for s in window.strokes if s.char != SHIFT]
        intervals.extend(b.down - a.down for a, b in itertools.pairwise(letters))
    return statistics.median(intervals)


SHAPE_GRID: Final[dict[str, tuple[Any, ...]]] = {
    "profile_sigma": (0.2, 0.35, 0.5, 0.7, 0.9, 1.2),
    "profile_spread": (0.2, 0.5, 0.8),
    "dwell_probability": (0.0, 0.3, 0.6, 0.9),
    "correction_dwell_ms": ((40.0, 120.0), (60.0, 300.0), (100.0, 500.0)),
    "correction_probability": (0.4, 0.75, 0.95),
    "tremor_px": (0.02, 0.05, 0.1, 0.2),
    "bend_sigma": (0.05, 0.1, 0.25),
    "primary_lateral": (0.01, 0.03, 0.06),
}
SHAPE_PASSES: Final = 2


def _calibrated(
    candidate: HumanFit, tasks: Sequence[Task], wanted: Mapping[str, float], seed: int
) -> tuple[float, HumanFit]:
    for _ in range(2):
        found = _shape_of(tasks, candidate, seed)
        candidate = replace(
            candidate,
            ms_per_bit=candidate.ms_per_bit
            * wanted["ms_per_bit"]
            / found["ms_per_bit"],
        )
    return _shape_distance(_shape_of(tasks, candidate, seed), wanted), candidate


def fit_reference(
    record: dict[str, object], hops: Sequence[Hop], seed: int
) -> tuple[HumanFit, dict[str, float]]:
    timing = reference_timing(record, hops)
    tasks = tasks_of(hops)
    phrases = phrases_of(record)
    fitted = HumanFit(
        "fit-1.00",
        1.0,
        ms_per_bit=timing["ms_per_bit"],
        persona_sigma=0.05,
        persona_timing_sigma=(0.05, 0.05, 0.05),
        settle_ms=timing["settle_ms"],
        settle_sigma=max(timing["settle_log_sd"], 0.1),
        hold_ms=timing["click_hold_ms"],
        key_hold_ms=timing["key_hold_ms"],
        key_hold_sigma=max(timing["key_hold_log_sd"], 0.05),
        key_interval_ms=timing["key_interval_ms"],
        key_interval_sigma=max(timing["key_interval_log_sd"], 0.1),
        word_pause_probability=timing["pause_after_space_share"],
        profile_sigma_cap=1.5,
    )
    wanted = {name: timing[name] for name in SHAPE_TARGETS}
    best = _calibrated(fitted, tasks, wanted, seed)
    for _ in range(SHAPE_PASSES):
        for name, values in SHAPE_GRID.items():
            for value in values:
                found = _calibrated(
                    replace(best[1], **{name: value}), tasks, wanted, seed
                )
                if found[0] < best[0]:
                    best = found
    fitted = best[1]
    for _ in range(4):
        found_dd = _key_dd_median(phrases, fitted, seed)
        fitted = replace(
            fitted,
            key_interval_ms=fitted.key_interval_ms
            * timing["key_interval_ms"]
            / found_dd,
        )
    return fitted, timing


COMPONENT_PARTS: Final = {
    "click": ("movement", "settle", "click_hold"),
    "typing": ("key_interval", "key_hold"),
}
COMPONENTS: Final = (
    "click",
    "movement",
    "settle",
    "click_hold",
    "typing",
    "key_interval",
    "key_hold",
)
COMPONENT_ACTION: Final = {
    "click": "pointer",
    "movement": "pointer",
    "settle": "pointer",
    "click_hold": "pointer",
    "typing": "keys",
    "key_interval": "keys",
    "key_hold": "keys",
}
SWEEP_SCALES: Final = (0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0)


def scaled(fit: HumanFit, component: str, factor: float) -> HumanFit:
    if component in COMPONENT_PARTS:
        for part in COMPONENT_PARTS[component]:
            fit = scaled(fit, part, factor)
        return fit
    if component == "movement":
        return replace(
            fit,
            ms_per_bit=fit.ms_per_bit * factor,
            correction_ms=(
                fit.correction_ms[0] * factor,
                fit.correction_ms[1] * factor,
            ),
            correction_dwell_ms=(
                fit.correction_dwell_ms[0] * factor,
                fit.correction_dwell_ms[1] * factor,
            ),
        )
    if component == "settle":
        return replace(
            fit,
            settle_ms=fit.settle_ms * factor,
            settle_cap_ms=fit.settle_cap_ms * factor,
        )
    if component == "click_hold":
        return replace(fit, hold_ms=fit.hold_ms * factor)
    if component == "key_interval":
        return replace(
            fit,
            key_interval_ms=fit.key_interval_ms * factor,
            shift_lead_ms=fit.shift_lead_ms * factor,
            word_pause_ms=(
                fit.word_pause_ms[0] * factor,
                fit.word_pause_ms[1] * factor,
            ),
        )
    if component == "key_hold":
        return replace(fit, key_hold_ms=fit.key_hold_ms * factor)
    raise ValueError(f"unknown component {component}")


def synthetic_side(
    record: dict[str, object],
    tasks: Sequence[Task],
    fit: HumanFit,
    action: str,
    seed: int,
    rng: random.Random,
) -> list[Example]:
    if action == "pointer":
        return [
            hop_example(hop, 1, group, None)
            for hop, group in synthetic_hops(tasks, fit, 5, 2, seed)
        ]
    return [
        key_example(window, 1, group, rng)
        for window, group in synthetic_windows(phrases_of(record), fit, 5, 3, seed)
    ]


def _human_motion(side: Side, action: str) -> list[Example]:
    chosen = side.hops if action == "pointer" else side.windows
    if action == "pointer":
        return [
            Example(
                0,
                e.group,
                {**e.features, **dict.fromkeys(HOP_ENGINE_FEATURES, 0.0)},
                [],
            )
            for e in chosen
        ]
    return list(chosen)


def sweep(
    record: dict[str, object],
    fit: HumanFit,
    thresholds: Mapping[str, Mapping[str, float]],
    seed: int,
) -> dict[str, Any]:
    rng = random.Random(seed)
    side = reference_side(record, rng)
    tasks = tasks_of(reference_hops(record))
    out: dict[str, Any] = {}
    nulls: dict[str, float] = {}
    for action in FEATURE_SETS:
        examples = [
            *synthetic_side(record, tasks, fit, action, seed, rng),
            *_human_motion(side, action),
        ]
        null = permutation_null(examples, FEATURE_SETS[action]["motion"], seed, 100)
        nulls[action] = round(float(np.percentile(null, 95)), 3)
    out["null_q95"] = nulls
    for component in COMPONENTS:
        action = COMPONENT_ACTION[component]
        human = _human_motion(side, action)
        names = FEATURE_SETS[action]["motion"]
        threshold = thresholds[action]["motion"]
        rows = []
        for factor in SWEEP_SCALES:
            agent = synthetic_side(
                record, tasks, scaled(fit, component, factor), action, seed, rng
            )
            result = score([*agent, *human], names, seed)
            primary = result[PRIMARY_MODEL]
            boosting = result["boosting"]
            assert isinstance(primary, dict) and isinstance(boosting, dict)
            rows.append(
                {
                    "scale": factor,
                    **primary,
                    "boosting_auc": boosting["auc"],
                    "clean": primary["auc"] <= threshold,
                    "below_null": primary["auc"] <= nulls[action],
                }
            )
        clean = [row["scale"] for row in rows if row["clean"]]
        undetected = [row["scale"] for row in rows if row["below_null"]]
        ceiling = rows[-1]["ci_high"]
        free = [row["scale"] for row in rows if row["auc"] <= ceiling]
        out[component] = {
            "action": action,
            "threshold": threshold,
            "rows": rows,
            "fastest_clean_scale": min(clean) if clean else None,
            "fastest_below_null": min(undetected) if undetected else None,
            "fastest_without_added_separation": min(free) if free else None,
        }
    return out


def combined(fit: HumanFit, factors: Mapping[str, float], name: str) -> HumanFit:
    result = replace(fit, name=name)
    for component, factor in factors.items():
        result = scaled(result, component, factor)
    return result


def held_out_fit(record: dict[str, object], seed: int) -> dict[str, object]:
    hops = reference_hops(record)
    even = [i for i in range(len(hops)) if (i // POINTER_SEGMENT) % 2 == 0]
    odd = [i for i in range(len(hops)) if (i // POINTER_SEGMENT) % 2 == 1]
    out: dict[str, object] = {}
    for name, (train, test) in {
        "even_to_odd": (even, odd),
        "odd_to_even": (odd, even),
    }.items():
        fitted, _ = fit_reference(record, [hops[i] for i in train], seed)
        rng = random.Random(seed)
        human = _human_motion(reference_side(record, rng, test), "pointer")
        agent = synthetic_side(
            record, tasks_of([hops[i] for i in test]), fitted, "pointer", seed, rng
        )
        result = score([*agent, *human], FEATURE_SETS["pointer"]["motion"], seed)
        out[name] = {
            "train_hops": len(train),
            "test_hops": len(test),
            PRIMARY_MODEL: result[PRIMARY_MODEL],
            "boosting": result["boosting"],
        }
    return out


def arm_from_dict(raw: Mapping[str, object]) -> HumanFit:
    known = {field.name for field in fields(HumanFit)}
    values: dict[str, Any] = {
        key: tuple(value) if isinstance(value, list) else value
        for key, value in raw.items()
        if key in known
    }
    return HumanFit(**values)


def arm_seed(name: str) -> int:
    return zlib.crc32(name.encode()) % 10_000


def thresholds_from(baseline: Mapping[str, Any]) -> dict[str, dict[str, float]]:
    return {
        action: {
            kind: float(baseline[action][kind][PRIMARY_MODEL]["q95"])
            for kind in FEATURE_SETS[action]
        }
        for action in FEATURE_SETS
    }


def baseline(record: dict[str, object], seed: int) -> dict[str, object]:
    side = reference_side(record, random.Random(seed))
    return {
        "pointer": {
            kind: split_half(side.hops, names, seed)
            for kind, names in FEATURE_SETS["pointer"].items()
        },
        "keys": {
            kind: split_half(side.windows, names, seed)
            for kind, names in FEATURE_SETS["keys"].items()
        },
        "human_hops": len(side.hops),
        "human_hop_groups": len({e.group for e in side.hops}),
        "human_windows": len(side.windows),
        "human_window_groups": len({e.group for e in side.windows}),
    }


def section_seconds(record: Mapping[str, object]) -> dict[str, float]:
    sections = record["sections"]
    assert isinstance(sections, list)
    out: dict[str, float] = {}
    for current, following in itertools.pairwise(sections):
        out[str(current["name"])] = round((following["at"] - current["at"]) / 1000, 1)
    return out


def score_traces(
    traces: Path,
    reference: Path,
    seed: int,
    permutations: int,
    log: Callable[[str], None] = lambda _: None,
) -> dict[str, object]:
    record = load_record(reference)
    base = baseline(record, seed)
    thresholds = thresholds_from(base)
    rng = random.Random(seed)
    human = reference_side(record, rng)
    seconds = section_seconds(record)
    report: dict[str, object] = {
        "humans_to_detect": {
            str(auc): humans_to_settle(auc, (auc, auc), 1, 1, 0.5)
            for auc in DETECTION_AUCS
        },
        "baseline": base,
        "thresholds": thresholds,
        "reference_seconds": seconds,
        "reference_device": device_profile([record]),
    }
    engines: dict[str, object] = {}
    for engine_dir in sorted(p for p in traces.iterdir() if p.is_dir()):
        arms: dict[str, object] = {}
        records: list[dict[str, object]] = []
        for arm_dir in sorted(p for p in engine_dir.iterdir() if p.is_dir()):
            paths = sorted(arm_dir.glob("*Z.json"))
            if not paths:
                continue
            log(f"{engine_dir.name}/{arm_dir.name}")
            arm_records = [load_record(path) for path in paths]
            records.extend(arm_records)
            agent = agent_side(paths, rng)
            entry: dict[str, object] = {
                "runs": len(paths),
                "hops": len(agent.hops),
                "windows": len(agent.windows),
            }
            if len({e.group for e in agent.hops}) >= 2 and len(agent.hops) >= 20:
                matched = distance_matched(
                    agent.hops, agent.distances, human.distances, rng
                )
                entry["pointer"] = score_arm(
                    human.hops,
                    matched,
                    "pointer",
                    thresholds["pointer"],
                    seed,
                    permutations,
                )
            if len({e.group for e in agent.windows}) >= 2 and len(agent.windows) >= 10:
                entry["keys"] = score_arm(
                    human.windows,
                    agent.windows,
                    "keys",
                    thresholds["keys"],
                    seed,
                    permutations,
                )
            entry["device"] = device_profile(arm_records)
            arms[arm_dir.name] = entry
        engines[engine_dir.name] = {"arms": arms, "device": device_profile(records)}
    report["engines"] = engines
    return report


def fit_and_sweep(reference: Path, seed: int) -> dict[str, object]:
    record = load_record(reference)
    base = baseline(record, seed)
    thresholds = thresholds_from(base)
    hops = reference_hops(record)
    fitted, timing = fit_reference(record, hops, seed)
    found = sweep(record, fitted, thresholds, seed)
    fastest = {
        component: found[component]["fastest_clean_scale"] for component in COMPONENTS
    }
    free = {
        component: found[component]["fastest_without_added_separation"]
        for component in COMPONENTS
    }
    joint_factors = {
        action: fastest[action] if fastest[action] is not None else free[action]
        for action in COMPONENT_PARTS
    }
    rng = random.Random(seed)
    side = reference_side(record, rng)
    tasks = tasks_of(hops)
    joint: dict[str, object] = {}
    fast_fit = combined(
        fitted, {k: v for k, v in joint_factors.items() if v is not None}, "fit-fast"
    )
    for name, candidate in {"fit-1.00": fitted, "fit-fast": fast_fit}.items():
        joint[name] = {
            action: score(
                [
                    *synthetic_side(record, tasks, candidate, action, seed, rng),
                    *_human_motion(side, action),
                ],
                FEATURE_SETS[action]["motion"],
                seed,
            )
            for action in FEATURE_SETS
        }
    return {
        "timing": timing,
        "thresholds": thresholds,
        "fit": asdict(fitted),
        "sweep": found,
        "fastest": fastest,
        "fastest_without_added_separation": free,
        "fit_fast_factors": joint_factors,
        "joint_offline": joint,
        "held_out_pointer": held_out_fit(record, seed),
        "arms": [asdict(fitted), asdict(fast_fit)],
    }
