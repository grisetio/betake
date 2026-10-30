from __future__ import annotations

import itertools
import json
import math
import random
import statistics
from collections import Counter, defaultdict
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

import numpy as np
from sklearn.ensemble import HistGradientBoostingClassifier
from sklearn.linear_model import LogisticRegression
from sklearn.metrics import roc_auc_score
from sklearn.model_selection import StratifiedGroupKFold
from sklearn.pipeline import make_pipeline
from sklearn.preprocessing import StandardScaler

from benchmark.input.features import (
    KEY_FEATURES,
    KEY_SAMPLING_FEATURES,
    POINTER_FEATURES,
    SAMPLING_FEATURES,
    key_features,
    key_sampling_features,
    key_sequence,
    landing,
    pointer_features,
    pointer_sequence,
    sampling_features,
)
from benchmark.input.traces import (
    SHIFT,
    Hop,
    KeyWindow,
    aalto_windows,
    capture_hops,
    capture_windows,
    keyrecs_windows,
    load_record,
    sapimouse_hops,
    sapimouse_intervals,
)

HUMANS_PER_AGENT: Final = 4
DISTANCE_BINS: Final = 10
FOLDS: Final = 5
BOOTSTRAP: Final = 300
CLEAN_AUC: Final = 0.55


@dataclass(slots=True)
class Example:
    label: int
    group: str
    features: dict[str, float]
    sequence: list[list[float]]
    weight_key: float = 0.0


def _matrix(examples: Sequence[Example], names: Sequence[str]) -> np.ndarray:
    return np.array(
        [[example.features[name] for name in names] for example in examples],
        dtype=float,
    )


def _boosting() -> HistGradientBoostingClassifier:
    return HistGradientBoostingClassifier(
        max_iter=250,
        learning_rate=0.06,
        max_leaf_nodes=15,
        l2_regularization=1.0,
        class_weight="balanced",
        random_state=0,
    )


def _linear() -> Any:
    return make_pipeline(
        StandardScaler(),
        LogisticRegression(max_iter=2000, class_weight="balanced", C=0.5),
    )


def _folds(
    labels: np.ndarray, groups: np.ndarray, seed: int
) -> list[tuple[np.ndarray, np.ndarray]]:
    positive_groups = len(set(groups[labels == 1]))
    splits = max(2, min(FOLDS, positive_groups, len(set(groups[labels == 0]))))
    splitter = StratifiedGroupKFold(n_splits=splits, shuffle=True, random_state=seed)
    return [
        (train, test)
        for train, test in splitter.split(np.zeros(len(labels)), labels, groups)
    ]


def _group_bootstrap(
    labels: np.ndarray, scores: np.ndarray, groups: np.ndarray, seed: int
) -> tuple[float, float]:
    rng = np.random.default_rng(seed)
    by_group: dict[str, list[int]] = defaultdict(list)
    for index, group in enumerate(groups):
        by_group[str(group)].append(index)
    positive = [g for g in by_group if labels[by_group[g][0]] == 1]
    negative = [g for g in by_group if labels[by_group[g][0]] == 0]
    values = []
    for _ in range(BOOTSTRAP):
        chosen = list(rng.choice(positive, len(positive))) + list(
            rng.choice(negative, len(negative))
        )
        index = np.concatenate([by_group[g] for g in chosen])
        if len(set(labels[index])) == 2:
            values.append(roc_auc_score(labels[index], scores[index]))
    return float(np.percentile(values, 2.5)), float(np.percentile(values, 97.5))


def _oof(
    fit_predict: Callable[[np.ndarray, np.ndarray], np.ndarray],
    labels: np.ndarray,
    folds: Sequence[tuple[np.ndarray, np.ndarray]],
) -> np.ndarray:
    scores = np.zeros(len(labels))
    for train, test in folds:
        scores[test] = fit_predict(train, test)
    return scores


def _tabular(
    model_factory: Callable[[], Any], matrix: np.ndarray, labels: np.ndarray
) -> Callable[[np.ndarray, np.ndarray], np.ndarray]:
    def fit_predict(train: np.ndarray, test: np.ndarray) -> np.ndarray:
        model = model_factory()
        model.fit(matrix[train], labels[train])
        return model.predict_proba(matrix[test])[:, 1]

    return fit_predict


def _sequence_model(
    sequences: Sequence[list[list[float]]],
    static: np.ndarray,
    labels: np.ndarray,
    epochs: int,
    seed: int,
) -> Callable[[np.ndarray, np.ndarray], np.ndarray]:
    import torch
    from torch import nn

    width = max(len(row) for sequence in sequences for row in sequence)
    steps = max(len(sequence) for sequence in sequences)
    padded = np.zeros((len(sequences), steps, width), dtype=np.float32)
    lengths = np.zeros(len(sequences), dtype=np.int64)
    for index, sequence in enumerate(sequences):
        lengths[index] = max(1, len(sequence))
        if sequence:
            padded[index, : len(sequence)] = np.array(sequence, dtype=np.float32)

    class Net(nn.Module):
        def __init__(self, inputs: int, extras: int) -> None:
            super().__init__()
            self.gru = nn.GRU(inputs, 32, batch_first=True)
            self.head = nn.Sequential(
                nn.Linear(32 + extras, 32), nn.ReLU(), nn.Linear(32, 1)
            )

        def forward(self, series: Any, length: Any, extra: Any) -> Any:
            packed = nn.utils.rnn.pack_padded_sequence(
                series, length, batch_first=True, enforce_sorted=False
            )
            _, hidden = self.gru(packed)
            return self.head(torch.cat([hidden[-1], extra], dim=1)).squeeze(1)

    def fit_predict(train: np.ndarray, test: np.ndarray) -> np.ndarray:
        torch.manual_seed(seed)
        mask = np.zeros((len(train), steps), dtype=bool)
        for row, index in enumerate(train):
            mask[row, : lengths[index]] = True
        flat = padded[train][mask]
        mean, sd = flat.mean(axis=0), flat.std(axis=0) + 1e-6
        static_mean, static_sd = (
            static[train].mean(axis=0),
            static[train].std(axis=0) + 1e-6,
        )

        def tensors(index: np.ndarray) -> tuple[Any, Any, Any]:
            series = (padded[index] - mean) / sd
            for row, original in enumerate(index):
                series[row, lengths[original] :] = 0
            return (
                torch.from_numpy(series.astype(np.float32)),
                torch.from_numpy(lengths[index]),
                torch.from_numpy(
                    ((static[index] - static_mean) / static_sd).astype(np.float32)
                ),
            )

        net = Net(width, static.shape[1])
        optimiser = torch.optim.Adam(net.parameters(), lr=3e-3, weight_decay=1e-4)
        positive = max(1.0, float(labels[train].sum()))
        loss_fn = nn.BCEWithLogitsLoss(
            pos_weight=torch.tensor((len(train) - positive) / positive)
        )
        generator = np.random.default_rng(seed)
        target = torch.from_numpy(labels.astype(np.float32))
        for _ in range(epochs):
            order = generator.permutation(train)
            for start in range(0, len(order), 128):
                batch = order[start : start + 128]
                series, length, extra = tensors(batch)
                optimiser.zero_grad()
                loss = loss_fn(net(series, length, extra), target[batch])
                loss.backward()
                optimiser.step()
        with torch.no_grad():
            series, length, extra = tensors(test)
            return torch.sigmoid(net(series, length, extra)).numpy()

    return fit_predict


def _univariate(
    examples: Sequence[Example], names: Sequence[str]
) -> list[dict[str, float | str]]:
    labels = np.array([example.label for example in examples])
    rows = []
    for name in names:
        values = np.array([example.features[name] for example in examples])
        if len(set(values)) < 2:
            continue
        auc = roc_auc_score(labels, values)
        rows.append(
            {
                "feature": name,
                "auc": round(float(max(auc, 1 - auc)), 3),
                "agent_is": "higher" if auc >= 0.5 else "lower",
                "human_median": round(float(np.median(values[labels == 0])), 4),
                "agent_median": round(float(np.median(values[labels == 1])), 4),
            }
        )
    return sorted(rows, key=lambda row: -float(row["auc"]))


def _permutation(
    examples: Sequence[Example],
    names: Sequence[str],
    folds: Sequence[tuple[np.ndarray, np.ndarray]],
    seed: int,
) -> list[dict[str, float | str]]:
    matrix = _matrix(examples, names)
    labels = np.array([example.label for example in examples])
    rng = np.random.default_rng(seed)
    drops: dict[str, list[float]] = defaultdict(list)
    for train, test in folds:
        model = _boosting().fit(matrix[train], labels[train])
        base = roc_auc_score(labels[test], model.predict_proba(matrix[test])[:, 1])
        for column, name in enumerate(names):
            shuffled = matrix[test].copy()
            shuffled[:, column] = rng.permutation(shuffled[:, column])
            drops[name].append(
                base - roc_auc_score(labels[test], model.predict_proba(shuffled)[:, 1])
            )
    rows = [
        {"feature": name, "auc_drop": round(float(np.mean(values)), 4)}
        for name, values in drops.items()
    ]
    return sorted(rows, key=lambda row: -float(row["auc_drop"]))[:10]


def evaluate(
    examples: Sequence[Example],
    names: Sequence[str],
    sampling_names: Sequence[str],
    static_names: Sequence[str],
    *,
    epochs: int,
    seed: int,
    importance: bool = True,
) -> dict[str, object]:
    labels = np.array([example.label for example in examples])
    groups = np.array([example.group for example in examples])
    folds = _folds(labels, groups, seed)
    results: dict[str, object] = {
        "n_agent": int(labels.sum()),
        "n_human": int(len(labels) - labels.sum()),
    }
    models: dict[str, dict[str, float]] = {}
    invariant = _matrix(examples, names)
    candidates: dict[str, Callable[[np.ndarray, np.ndarray], np.ndarray]] = {
        "boosting": _tabular(_boosting, invariant, labels),
        "linear": _tabular(_linear, invariant, labels),
    }
    if sampling_names:
        candidates["boosting_with_sampling"] = _tabular(
            _boosting, _matrix(examples, [*names, *sampling_names]), labels
        )
    if epochs > 0:
        candidates["sequence_gru"] = _sequence_model(
            [example.sequence for example in examples],
            _matrix(examples, static_names),
            labels,
            epochs,
            seed,
        )
    for name, fit_predict in candidates.items():
        scores = _oof(fit_predict, labels, folds)
        low, high = _group_bootstrap(labels, scores, groups, seed)
        models[name] = {
            "auc": round(float(roc_auc_score(labels, scores)), 3),
            "ci_low": round(low, 3),
            "ci_high": round(high, 3),
        }
    results["models"] = models
    behavioural = {
        key: value for key, value in models.items() if key != "boosting_with_sampling"
    }
    best = max(behavioural, key=lambda key: behavioural[key]["auc"])
    results["best_behavioural"] = {"model": best, **behavioural[best]}
    results["univariate"] = _univariate(examples, [*names, *sampling_names])[:12]
    if importance:
        results["permutation"] = _permutation(examples, names, folds, seed)
    return results


def _distance_matched(
    agent: Sequence[Hop], humans: Sequence[Hop], rng: random.Random
) -> list[Hop]:
    logs = sorted(math.log(hop.distance) for hop in agent)
    edges = [logs[int(len(logs) * i / DISTANCE_BINS)] for i in range(1, DISTANCE_BINS)]

    def bin_of(hop: Hop) -> int:
        value = math.log(hop.distance)
        return sum(1 for edge in edges if value >= edge)

    wanted = Counter(bin_of(hop) for hop in agent)
    pools: dict[int, list[Hop]] = defaultdict(list)
    for hop in humans:
        if logs[0] <= math.log(hop.distance) <= logs[-1]:
            pools[bin_of(hop)].append(hop)
    chosen: list[Hop] = []
    for index, count in wanted.items():
        pool = pools.get(index, [])
        rng.shuffle(pool)
        chosen.extend(pool[: count * HUMANS_PER_AGENT])
    return chosen


def _hop_example(hop: Hop, label: int) -> Example:
    features = {**pointer_features(hop), **sampling_features(hop)}
    return Example(label, f"{hop.source}:{hop.group}", features, pointer_sequence(hop))


def _key_example(window: KeyWindow, label: int, rng: random.Random) -> Example:
    features = {**key_features(window, rng), **key_sampling_features(window)}
    group = (
        window.group.rsplit("/", 1)[0]
        if window.source in {"agent", "reference"}
        else window.group
    )
    return Example(
        label, f"{window.source}:{group}", features, key_sequence(window, rng)
    )


POINTER_STATIC: Final = ("log_distance", "settle_ms", "hold_ms")
KEY_STATIC: Final = ("hold_p50", "dd_p50")


@dataclass(slots=True)
class ArmTraces:
    name: str
    hops: list[Hop]
    windows: list[KeyWindow]
    records: list[dict[str, object]]
    pacing: list[dict[str, object]]
    clicks_without_approach: int
    phrases_without_keys: int


def load_arms(traces: Path) -> list[ArmTraces]:
    arms: list[ArmTraces] = []
    for directory in sorted(path for path in traces.iterdir() if path.is_dir()):
        hops: list[Hop] = []
        windows: list[KeyWindow] = []
        records: list[dict[str, object]] = []
        pacing: list[dict[str, object]] = []
        bare_clicks = 0
        keyless = 0
        for path in sorted(directory.glob("*Z.json")):
            record = load_record(path)
            records.append(record)
            run = path.stem
            arm_hops = list(capture_hops(record, "agent", f"{directory.name}/{run}"))
            hops.extend(arm_hops)
            targets = record["targets"]
            assert isinstance(targets, list)
            bare_clicks += max(0, len(targets) - 1 - len(arm_hops))
            windows.extend(capture_windows(record, "agent", f"{directory.name}/{run}"))
            inputs = record["inputs"]
            keys = record["keys"]
            assert isinstance(inputs, list) and isinstance(keys, list)
            typed_phrases = {entry[2] for entry in inputs if entry[0] == "input"}
            keyed_phrases = {entry[2] for entry in keys}
            keyless += len(typed_phrases - keyed_phrases)
            side = path.with_suffix(".pacing.json")
            if side.exists():
                pacing.append(json.loads(side.read_text()))
        arms.append(
            ArmTraces(
                directory.name, hops, windows, records, pacing, bare_clicks, keyless
            )
        )
    return arms


def _speed(arm: ArmTraces) -> dict[str, float | None]:
    clicks = [
        (hop.times[-1] - hop.times[0])
        + (hop.press_at - hop.times[-1])
        + (hop.hold_ms or 0.0)
        for hop in arm.hops
    ]
    per_char = []
    for window in arm.windows:
        letters = [stroke for stroke in window.strokes if stroke.char != SHIFT]
        if len(letters) > 1:
            per_char.append((letters[-1].down - letters[0].down) / (len(letters) - 1))
    return {
        "click_ms_median": round(statistics.median(clicks), 1) if clicks else None,
        "char_ms_median": round(statistics.median(per_char), 1) if per_char else None,
    }


def _double_agent(arm: ArmTraces) -> dict[str, object]:
    verdicts = []
    signals: Counter[str] = Counter()
    weights: dict[str, float] = {}
    for record in arm.records:
        block = record.get("doubleAgent")
        if not isinstance(block, dict) or "payload" not in block:
            continue
        payload = block["payload"]
        verdict = payload["verdict"]
        verdicts.append(
            {
                "class": verdict["class"],
                "p": round(verdict["probability"][verdict["class"]], 3),
            }
        )
        for signal in payload["signals"]:
            signals[signal["c"]] += 1
            weights[signal["c"]] = signal["l"]
    return {
        "runs": verdicts,
        "signals": {
            code: {"runs": count, "llr": weights[code]}
            for code, count in signals.most_common()
        },
    }


def _device_signals(arm: ArmTraces) -> dict[str, object]:
    moves = 0
    coalesced_multi = 0
    raw_updates = 0
    frame_gaps: list[float] = []
    phases: list[float] = []
    pressure_down: Counter[float] = Counter()
    sources: Counter[int] = Counter()
    screen_offsets: Counter[tuple[float, float]] = Counter()
    wheel: Counter[tuple[int, float]] = Counter()
    for record in arm.records:
        frames = record["frames"]
        pointer = record["pointer"]
        assert isinstance(frames, list) and isinstance(pointer, list)
        frame_gaps.extend(b - a for a, b in itertools.pairwise(frames))
        frame_index = 0
        for row in pointer:
            if row[15] != "targets":
                continue
            if row[0] == "pointermove":
                moves += 1
                coalesced_multi += row[5] > 1
                while (
                    frame_index + 1 < len(frames) and frames[frame_index + 1] <= row[1]
                ):
                    frame_index += 1
                if frames and frames[frame_index] <= row[1]:
                    phases.append(row[1] - frames[frame_index])
                sources[row[10]] += 1
                screen_offsets[(row[12], row[13])] += 1
            elif row[0] == "pointerrawupdate":
                raw_updates += 1
            elif row[0] == "pointerdown":
                pressure_down[row[6]] += 1
        wheel_rows = record.get("wheel") or []
        assert isinstance(wheel_rows, list)
        for entry in wheel_rows:
            wheel[(entry[4], abs(entry[2]))] += 1
    return {
        "pointermoves": moves,
        "coalesced_gt1_share": round(coalesced_multi / moves, 4) if moves else None,
        "pointerrawupdate_per_move": round(raw_updates / moves, 3) if moves else None,
        "raf_interval_median_ms": round(statistics.median(frame_gaps), 2)
        if frame_gaps
        else None,
        "move_after_frame_ms_quartiles": [
            round(value, 1) for value in statistics.quantiles(phases, n=4)
        ]
        if len(phases) > 4
        else None,
        "pressure_on_down": dict(pressure_down.most_common(3)),
        "moz_input_source": dict(sources.most_common(3)),
        "screen_minus_client": [
            list(key) + [count] for key, count in screen_offsets.most_common(2)
        ],
        "wheel_mode_delta_top": [
            [mode, delta, count] for (mode, delta), count in wheel.most_common(4)
        ],
    }


def _landing(arm: ArmTraces) -> dict[str, float] | None:
    offsets = [
        value for value in (landing(hop) for hop in arm.hops) if value is not None
    ]
    if not offsets:
        return None
    xs = [x for x, _ in offsets]
    ys = [y for _, y in offsets]
    radial = [math.hypot(x, y) for x, y in offsets]
    return {
        "sd_x_of_width": round(statistics.pstdev(xs), 3),
        "sd_y_of_height": round(statistics.pstdev(ys), 3),
        "max_abs_x": round(max(abs(x) for x in xs), 3),
        "centre_within_2pct": round(
            sum(1 for value in radial if value < 0.02) / len(radial), 3
        ),
    }


def run_experiment(
    *,
    traces: Path,
    sapimouse: Path | None,
    aalto: Path | None,
    keyrecs: Path | None,
    references: Sequence[Path],
    sequence_epochs: int,
    seed: int,
) -> dict[str, object]:
    rng = random.Random(seed)
    report: dict[str, object] = {"threshold": CLEAN_AUC}
    human_hops = list(sapimouse_hops(sapimouse)) if sapimouse else []
    human_windows: list[KeyWindow] = []
    if keyrecs:
        human_windows.extend(keyrecs_windows(keyrecs))
    if aalto:
        human_windows.extend(aalto_windows(aalto))
    reference_hops: list[Hop] = []
    reference_windows: list[KeyWindow] = []
    for path in references:
        record = load_record(path)
        reference_hops.extend(capture_hops(record, "reference", path.stem))
        reference_windows.extend(capture_windows(record, "reference", path.stem))
    report["humans"] = {
        "sapimouse_hops": len(human_hops),
        "sapimouse_users": len({hop.group for hop in human_hops}),
        "key_windows": dict(Counter(window.source for window in human_windows)),
        "key_people": {
            source: len({w.group for w in human_windows if w.source == source})
            for source in ("keyrecs", "aalto")
        },
        "reference_hops": len(reference_hops),
        "reference_windows": len(reference_windows),
    }
    report["controls"] = _controls(
        human_hops, human_windows, sapimouse, rng, sequence_epochs, seed
    )
    arms = load_arms(traces)
    per_arm: dict[str, object] = {}
    for arm in arms:
        entry: dict[str, object] = {
            "speed": _speed(arm),
            "double_agent": _double_agent(arm),
            "device_signals": _device_signals(arm),
            "landing": _landing(arm),
            "pacing_late_ms_p95": max(
                (p.get("late_ms_p95") or 0.0 for p in arm.pacing), default=None
            ),
            "hops": len(arm.hops),
            "windows": len(arm.windows),
            "clicks_without_approach": arm.clicks_without_approach,
            "phrases_without_keys": arm.phrases_without_keys,
        }
        runs = len({hop.group for hop in arm.hops})
        if len(arm.hops) >= 30 and runs >= 2 and human_hops:
            matched = _distance_matched(arm.hops, human_hops, rng)
            examples = [_hop_example(hop, 1) for hop in arm.hops] + [
                _hop_example(hop, 0) for hop in matched
            ]
            entry["pointer"] = evaluate(
                examples,
                POINTER_FEATURES,
                SAMPLING_FEATURES,
                POINTER_STATIC,
                epochs=sequence_epochs,
                seed=seed,
            )
        elif arm.clicks_without_approach:
            entry["pointer"] = {
                "by_construction": 1.0,
                "reason": "clicks arrive with no approach movement",
            }
        if len(arm.windows) >= 20 and runs_of(arm.windows) >= 2 and human_windows:
            sample = rng.sample(
                human_windows,
                min(len(human_windows), HUMANS_PER_AGENT * len(arm.windows) * 2),
            )
            examples = [_key_example(w, 1, rng) for w in arm.windows] + [
                _key_example(w, 0, rng) for w in sample
            ]
            entry["keys"] = evaluate(
                examples,
                KEY_FEATURES,
                KEY_SAMPLING_FEATURES,
                KEY_STATIC,
                epochs=sequence_epochs,
                seed=seed,
            )
            entry["keys_cross_dataset"] = _cross_dataset(
                arm.windows, human_windows, rng
            )
        elif arm.phrases_without_keys:
            entry["keys"] = {
                "by_construction": 1.0,
                "reason": "text arrives as insertText with no key events",
            }
        if reference_hops and len(arm.hops) >= 30 and runs >= 2:
            examples = [_hop_example(hop, 1) for hop in arm.hops] + [
                _hop_example(hop, 0) for hop in reference_hops
            ]
            entry["pointer_vs_reference"] = evaluate(
                examples,
                POINTER_FEATURES,
                (),
                POINTER_STATIC,
                epochs=0,
                seed=seed,
                importance=False,
            )
        per_arm[arm.name] = entry
    report["arms"] = per_arm
    return report


def runs_of(windows: Sequence[KeyWindow]) -> int:
    return len({window.group.rsplit("/", 1)[0] for window in windows})


def _cross_dataset(
    agent: Sequence[KeyWindow], humans: Sequence[KeyWindow], rng: random.Random
) -> dict[str, float] | None:
    keyrecs = [w for w in humans if w.source == "keyrecs"]
    aalto = [w for w in humans if w.source == "aalto"]
    if not keyrecs or not aalto:
        return None
    half = len(agent) // 2
    shuffled = list(agent)
    rng.shuffle(shuffled)
    train_agent, test_agent = shuffled[:half], shuffled[half:]
    train = [_key_example(w, 1, rng) for w in train_agent] + [
        _key_example(w, 0, rng)
        for w in rng.sample(keyrecs, min(len(keyrecs), 4 * half))
    ]
    test = [_key_example(w, 1, rng) for w in test_agent] + [
        _key_example(w, 0, rng) for w in rng.sample(aalto, min(len(aalto), 4 * half))
    ]
    model = _boosting().fit(_matrix(train, KEY_FEATURES), [e.label for e in train])
    scores = model.predict_proba(_matrix(test, KEY_FEATURES))[:, 1]
    return {
        "train_keyrecs_test_aalto_auc": round(
            float(roc_auc_score([e.label for e in test], scores)), 3
        )
    }


def _controls(
    human_hops: Sequence[Hop],
    human_windows: Sequence[KeyWindow],
    sapimouse: Path | None,
    rng: random.Random,
    epochs: int,
    seed: int,
) -> dict[str, object]:
    controls: dict[str, object] = {}
    if human_hops and sapimouse is not None:
        users = sorted({hop.group for hop in human_hops})
        rng.shuffle(users)
        half = set(users[: len(users) // 2])
        pool = rng.sample(list(human_hops), min(len(human_hops), 3000))
        examples = [_hop_example(hop, 1 if hop.group in half else 0) for hop in pool]
        controls["pointer_null_user_split"] = evaluate(
            examples,
            POINTER_FEATURES,
            SAMPLING_FEATURES,
            POINTER_STATIC,
            epochs=epochs,
            seed=seed,
            importance=False,
        )
        intervals = sapimouse_intervals(sapimouse)
        fast_users = {
            key.split("/")[0] for key, value in intervals.items() if value <= 10
        }
        slow_users = {
            key.split("/")[0] for key, value in intervals.items() if value >= 15
        } - fast_users
        fast = [hop for hop in human_hops if hop.group in fast_users]
        slow = rng.sample(
            [hop for hop in human_hops if hop.group in slow_users],
            min(len(fast) * HUMANS_PER_AGENT, 4000),
        )
        if len(fast) >= 30:
            matched = _distance_matched(fast, slow, rng)
            examples = [_hop_example(hop, 1) for hop in fast] + [
                _hop_example(hop, 0) for hop in matched
            ]
            controls["pointer_125hz_vs_60hz_humans"] = evaluate(
                examples,
                POINTER_FEATURES,
                SAMPLING_FEATURES,
                POINTER_STATIC,
                epochs=epochs,
                seed=seed,
                importance=False,
            )
            controls["pointer_125hz_users"] = len(fast_users)
            draws = []
            slow_pool = sorted(slow_users)
            for draw in range(3):
                chosen = set(
                    random.Random(seed + draw).sample(slow_pool, len(fast_users))
                )
                positive = [hop for hop in human_hops if hop.group in chosen]
                rest = rng.sample(
                    [hop for hop in human_hops if hop.group in slow_users - chosen],
                    min(len(positive) * HUMANS_PER_AGENT, 4000),
                )
                examples = [_hop_example(hop, 1) for hop in positive] + [
                    _hop_example(hop, 0)
                    for hop in _distance_matched(positive, rest, rng)
                ]
                result = evaluate(
                    examples,
                    POINTER_FEATURES,
                    (),
                    POINTER_STATIC,
                    epochs=0,
                    seed=seed,
                    importance=False,
                )
                draws.append(result["models"])
            controls["pointer_null_same_size_60hz_users"] = draws
    keyrecs = [w for w in human_windows if w.source == "keyrecs"]
    aalto = [w for w in human_windows if w.source == "aalto"]
    if keyrecs and aalto:
        sample = rng.sample(keyrecs, min(len(keyrecs), 2000)) + rng.sample(
            aalto, min(len(aalto), 2000)
        )
        examples = [
            _key_example(w, 1 if w.source == "aalto" else 0, rng) for w in sample
        ]
        controls["keys_aalto_vs_keyrecs_humans"] = evaluate(
            examples,
            KEY_FEATURES,
            KEY_SAMPLING_FEATURES,
            KEY_STATIC,
            epochs=epochs,
            seed=seed,
            importance=False,
        )
        people = sorted({w.group for w in aalto})
        rng.shuffle(people)
        half = set(people[: len(people) // 2])
        examples = [
            _key_example(w, 1 if w.group in half else 0, rng)
            for w in rng.sample(aalto, min(len(aalto), 3000))
        ]
        controls["keys_null_aalto_split"] = evaluate(
            examples,
            KEY_FEATURES,
            KEY_SAMPLING_FEATURES,
            KEY_STATIC,
            epochs=epochs,
            seed=seed,
            importance=False,
        )
    return controls
