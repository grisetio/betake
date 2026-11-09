from __future__ import annotations

from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from typing import Final

from benchmark.switch.arms import BASELINE, CANDIDATE
from live_web.installation import BrokerEngine

PI_TRIALS: Final = 3
CLAUDE_TRIALS: Final = 1
EXTRA_TRIALS: Final = 5


@dataclass(frozen=True, order=True)
class Unit:
    harness: str
    trial: int
    task: str
    engine: BrokerEngine

    @property
    def key(self) -> tuple[str, int, str, str]:
        return (self.harness, self.trial, self.task, self.engine.value)


def pair_order(task_index: int, trial: int) -> tuple[BrokerEngine, BrokerEngine]:
    return (
        (BASELINE, CANDIDATE)
        if (task_index + trial) % 2 == 0
        else (CANDIDATE, BASELINE)
    )


def schedule(harness: str, tasks: Sequence[str], trials: Iterable[int]) -> list[Unit]:
    units = []
    for trial in trials:
        for index, task in enumerate(tasks):
            for engine in pair_order(index, trial):
                units.append(Unit(harness, trial, task, engine))
    return units


def pending(
    units: Sequence[Unit], done: Iterable[tuple[str, int, str, str]]
) -> list[Unit]:
    finished = set(done)
    return [unit for unit in units if unit.key not in finished]


def extension(
    harness: str, tasks: Sequence[str], discordant: Iterable[str], planned: int
) -> list[Unit]:
    chosen = set(discordant)
    ordered = [task for task in tasks if task in chosen]
    return schedule(harness, ordered, range(planned + 1, planned + 1 + EXTRA_TRIALS))
