from __future__ import annotations

import itertools
from collections.abc import Sequence
from typing import Any, Final

KeyPath = tuple[str, ...]

TIMING_KEYS: Final = frozenset({"rafMedianMs"})


def differing_paths(left: Any, right: Any, path: KeyPath = ()) -> set[KeyPath]:
    if isinstance(left, dict) and isinstance(right, dict):
        found: set[KeyPath] = set()
        for key in set(left) | set(right):
            if not path and key in TIMING_KEYS:
                continue
            if key not in left or key not in right:
                found.add((*path, key))
            else:
                found |= differing_paths(left[key], right[key], (*path, key))
        return found
    return set() if left == right else {path}


def value_at(report: Any, path: KeyPath) -> Any:
    for key in path:
        if not isinstance(report, dict) or key not in report:
            return None
        report = report[key]
    return report


def stable_differences(
    left_runs: Sequence[Any], right_runs: Sequence[Any]
) -> list[KeyPath]:
    noisy: set[KeyPath] = set()
    for runs in (left_runs, right_runs):
        for first, second in itertools.combinations(runs, 2):
            noisy |= differing_paths(first, second)
    pairs = [differing_paths(left, right) for left in left_runs for right in right_runs]
    common = set.intersection(*pairs) if pairs else set()
    return sorted(common - noisy)


def unstable_paths(runs: Sequence[Any]) -> list[KeyPath]:
    noisy: set[KeyPath] = set()
    for first, second in itertools.combinations(runs, 2):
        noisy |= differing_paths(first, second)
    return sorted(noisy)
