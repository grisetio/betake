from __future__ import annotations

import asyncio
import functools
import json
import os
import selectors
import signal
import unittest
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from unittest import mock

from betake.browser_processes import (
    PROCESS_COLUMNS,
    STATE_COLUMNS,
    BrowserProcesses,
    ProcessRecord,
    ShutdownPolicy,
    parse_process_table,
    start_time_stable_environment,
)
from tests.browser_process_fakes import (
    BROWSER_TREE,
    OWNER,
    PINNED_EXECUTABLE,
    PROFILE,
    FakeProcessTable,
    browser_command,
    browser_tree,
    leftover_command,
    leftover_records,
    record,
)

VECTORS_PATH = (
    Path(__file__).resolve().parents[1]
    / "fixtures"
    / "profile-guard"
    / "processes.json"
)
WRITE_VARIABLE = "BETAKE_WRITE_PROCESS_SURVEY_VECTORS"
POLICY = ShutdownPolicy(
    graceful_timeout=0.25,
    terminate_timeout=0.25,
    kill_timeout=0.25,
    poll_interval=0.03125,
)
SIGNAL_NAMES: dict[int, str] = {
    int(signal.SIGTERM): "terminate",
    int(signal.SIGKILL): "kill",
}
TERMINATE = "terminate"
KILL = "kill"
HELPER = "plugin-container -contentproc"

STABLE_ENVIRONMENTS: tuple[tuple[str, dict[str, str]], ...] = (
    ("empty", {}),
    ("every-category-set", {"LANG": "fr_FR.UTF-8", "LC_ALL": "fr_FR.UTF-8"}),
    ("every-category-empty", {"LC_ALL": "", "LANG": "C"}),
    (
        "every-category-over-the-others",
        {"LC_ALL": "C", "LC_CTYPE": "en_US.UTF-8", "LC_TIME": "fr_FR.UTF-8"},
    ),
    ("time-category-alone", {"PATH": "/bin", "LC_TIME": "fr_FR.UTF-8"}),
)

LISTING = (
    "  501     1 Sun Nov  1 09:00:00 2026     /Applications/Example.app/browser"
    " -headless -profile /tmp/profile\n"
    "  502   501 Sun Nov  1 09:00:01 2026     /Applications/Example.app/content"
    " -isForBrowser\n"
    "  503   501 Sun Nov  1 09:00:02 2026     (content)\n"
)

PARSED_LISTINGS: tuple[tuple[str, str, str], ...] = (
    ("states-that-ps-could-not-read", LISTING, "  501     \n  502     \n  503 Z\n"),
    ("no-states", LISTING, ""),
    ("carriage-returns", LISTING.replace("\n", "\r\n"), "503 Z+\r\n502 S\r\n"),
    ("a-state-with-three-fields", LISTING, "503 Z extra\n502 Zs\n"),
    ("a-repeated-state-keeps-the-last", LISTING, "503 Z\n503 S\n502 S\n502 Z\n"),
    (
        "short-and-unnumbered-lines",
        (
            "501 1 Sun Nov 1 09:00:00 2026\n"
            "pid 1 Sun Nov 1 09:00:00 2026 /bin/a\n"
            "502 ppid Sun Nov 1 09:00:00 2026 /bin/b\n"
            "\n"
            "503 1 Sun Nov 1 09:00:00 2026 /bin/c\n"
        ),
        "",
    ),
    (
        "spacing-inside-and-after-a-command",
        "\t504\t1\tSun Nov  1 09:00:00 2026\t/bin/d  two  spaces \t\n",
        "",
    ),
    (
        "line-breaks-python-also-splits-on",
        (
            "505 1 Sun Nov 1 09:00:00 2026 /bin/e\x0cform\x1cfile line\x85next\n"
            "506 1 Sun Nov 1 09:00:00 2026 /bin/f\x1funit\n"
        ),
        "",
    ),
    (
        "numbers-python-reads",
        (
            "5_07 +1 Sun Nov 1 09:00:00 2026 /bin/g\n"
            "-508 0 Sun Nov 1 09:00:00 2026 /bin/h\n"
            "5__09 1 Sun Nov 1 09:00:00 2026 /bin/i\n"
        ),
        "5_07 Z\n",
    ),
    (
        "text-outside-ascii",
        "510 1 ven. 20 nov. 20:04:51 2026 /bin/é -profile /profilé/日本\n",
        "",
    ),
)


def process(item: ProcessRecord) -> dict[str, object]:
    return {
        "pid": item.pid,
        "parent_pid": item.parent_pid,
        "started": item.started,
        "command": item.command,
        "defunct": item.defunct,
    }


def processes(items: Sequence[ProcessRecord]) -> list[dict[str, object]]:
    return [process(item) for item in items]


def tree(*extra: ProcessRecord) -> list[ProcessRecord]:
    return [*browser_tree().records.values(), *extra]


def with_leftovers(*extra: ProcessRecord) -> list[ProcessRecord]:
    return tree(*leftover_records(), *extra)


def deep_ancestry() -> list[ProcessRecord]:
    wrappers = [record(1000 + depth, 1001 + depth, "wrapper") for depth in range(100)]
    return tree(
        *wrappers, record(1100, 1099, "wrapper"), record(400, 1000, leftover_command())
    )


def prefix_profiles() -> list[ProcessRecord]:
    records = tree()
    for profile in (Path("/profiles/betake-2"), Path("/profiles/betake/sub")):
        records.extend(leftover_records(profile, base=400 + 10 * len(records)))
    return records


@dataclass(frozen=True)
class Step:
    do: str
    shutdown: Mapping[str, object] | None = None
    lock_held: bool = True
    remove: tuple[int, ...] = ()
    put: tuple[ProcessRecord, ...] = ()
    immune: tuple[tuple[int, str], ...] | None = None


ADOPT = Step("adopt")
CLOSE = Step("close")
REAP = Step("reap")
HUNG = {"hangs": True}


def close_after(**shutdown: object) -> Step:
    return Step("close", shutdown=shutdown)


@dataclass(frozen=True)
class Scenario:
    name: str
    records: Sequence[ProcessRecord]
    steps: Sequence[Step]
    profile: Path = PROFILE
    immune: tuple[tuple[int, str], ...] = ()
    exits_after_snapshots: Mapping[int, int] = field(default_factory=dict)
    failing: bool = False
    put_after_snapshot: Mapping[int, tuple[ProcessRecord, ...]] = field(
        default_factory=dict
    )


SCENARIOS: tuple[Scenario, ...] = (
    Scenario(
        "a-graceful-close-that-exits-the-tree-sends-no-signal",
        tree(),
        (ADOPT, close_after(exits=BROWSER_TREE)),
    ),
    Scenario(
        "a-slow-exit-after-a-completed-close-is-awaited",
        tree(),
        (
            ADOPT,
            close_after(
                exits_after_more_snapshots={
                    str(pid): 3 + offset for offset, pid in enumerate(BROWSER_TREE)
                }
            ),
        ),
    ),
    Scenario("a-hung-close-escalates-to-terminate", tree(), (close_after(**HUNG),)),
    Scenario(
        "terminate-ignored-escalates-to-kill",
        tree(),
        (close_after(**HUNG),),
        immune=((300, TERMINATE), (301, TERMINATE)),
    ),
    Scenario(
        "a-survivor-of-kill-is-stuck-and-a-later-close-finishes",
        tree(),
        (close_after(**HUNG), CLOSE, Step("edit", immune=()), CLOSE),
        immune=((300, TERMINATE), (300, KILL)),
    ),
    Scenario(
        "an-unavailable-table-cannot-confirm-exit", tree(), (CLOSE,), failing=True
    ),
    Scenario(
        "a-defunct-tree-counts-as-exited",
        [
            record(item.pid, item.parent_pid, item.command, defunct=True)
            if item.pid in BROWSER_TREE
            else item
            for item in tree()
        ],
        (CLOSE,),
    ),
    Scenario(
        "a-same-profile-process-outside-the-owner-blocks-exit",
        tree(record(960, 1, browser_command()), record(961, 960, HELPER)),
        (CLOSE,),
    ),
    Scenario(
        "a-different-profile-under-the-owner-is-ignored",
        tree(),
        (CLOSE,),
        profile=Path("/profiles/unrelated"),
    ),
    Scenario(
        "a-profile-that-only-shares-a-prefix-is-not-matched",
        [record(300, OWNER, browser_command(Path("/profiles/betake-2")))],
        (CLOSE,),
    ),
    Scenario(
        "a-reused-pid-is-never-signalled",
        tree(),
        (
            ADOPT,
            Step(
                "edit",
                remove=BROWSER_TREE,
                put=(record(301, 1, "unrelated", started="t9"),),
            ),
            CLOSE,
        ),
    ),
    Scenario(
        "orphaned-helpers-stay-tracked-after-their-parent-exits",
        tree(),
        (ADOPT, Step("edit", remove=(200, 300), put=(record(301, 1, HELPER),)), CLOSE),
    ),
    Scenario(
        "an-orphaned-pinned-browser-on-this-profile-is-terminated",
        with_leftovers(),
        (REAP,),
    ),
    Scenario(
        "a-leftover-that-ignores-terminate-is-killed",
        with_leftovers(),
        (REAP,),
        immune=((400, TERMINATE),),
    ),
    Scenario(
        "a-leftover-that-survives-kill-fails-the-reap",
        with_leftovers(),
        (REAP,),
        immune=((400, TERMINATE), (400, KILL)),
    ),
    Scenario(
        "orphaned-helpers-of-a-dead-leftover-root-are-terminated",
        with_leftovers(),
        (REAP,),
        exits_after_snapshots={400: 2},
    ),
    Scenario(
        "nothing-is-signalled-without-the-profile-lock",
        with_leftovers(),
        (Step("reap", lock_held=False),),
    ),
    Scenario(
        "a-leftover-under-a-live-parent-refuses-the-reap",
        tree(
            record(700, 1, "/bin/zsh"),
            *leftover_records(parent_pid=700),
            *leftover_records(base=500),
        ),
        (REAP,),
    ),
    Scenario(
        "a-same-profile-process-with-another-executable-is-left",
        tree(
            *leftover_records(executable="/other/firefox"),
            record(420, 1, f"{PINNED_EXECUTABLE}-evil -profile {PROFILE}"),
        ),
        (REAP,),
    ),
    Scenario("profiles-that-only-share-a-prefix-are-left", prefix_profiles(), (REAP,)),
    Scenario(
        "the-profile-must-be-the-argument",
        tree(
            record(
                400, 1, f"{PINNED_EXECUTABLE} --note -profile={PROFILE} {PROFILE}/x"
            ),
            record(
                401, 1, f"{PINNED_EXECUTABLE} -no-remote {PROFILE} -profile /elsewhere"
            ),
        ),
        (REAP,),
    ),
    Scenario(
        "the-owners-own-tree-is-left-to-the-close",
        tree(record(450, OWNER, leftover_command())),
        (REAP,),
    ),
    Scenario(
        "an-unavailable-table-refuses-the-reap",
        with_leftovers(),
        (REAP,),
        failing=True,
    ),
    Scenario("an-unbounded-ancestry-refuses-the-reap", deep_ancestry(), (REAP,)),
    Scenario(
        "a-profile-path-with-whitespace-refuses-the-reap",
        tree(*leftover_records(Path("/profiles/betake profile"))),
        (REAP,),
        profile=Path("/profiles/betake profile"),
    ),
    Scenario(
        "a-profile-under-two-leading-slashes-keeps-them",
        (
            *leftover_records(Path("//profiles/betake")),
            record(450, OWNER, leftover_command(Path("//profiles/betake"))),
        ),
        (REAP,),
        profile=Path("//profiles/betake"),
    ),
    Scenario("a-clean-profile-clears-without-signals", tree(), (REAP,)),
    Scenario(
        "a-pid-reused-after-the-first-survey-is-not-signalled",
        with_leftovers(),
        (REAP,),
        put_after_snapshot={1: (record(401, 1, "unrelated", started="t9"),)},
    ),
    Scenario(
        "a-reap-then-a-launch-then-a-close",
        with_leftovers(),
        (REAP, ADOPT, close_after(**HUNG)),
    ),
)


class VirtualSelector(selectors.DefaultSelector):
    def __init__(self) -> None:
        super().__init__()
        self.elapsed = 0.0

    def select(
        self, timeout: float | None = None
    ) -> list[tuple[selectors.SelectorKey, int]]:
        ready = super().select(0)
        if ready:
            return ready
        if timeout is None:
            raise RuntimeError("the scenario waits on nothing")
        self.elapsed += max(timeout, 0.0)
        return ready


class VirtualLoop(asyncio.SelectorEventLoop):
    def __init__(self) -> None:
        self.virtual = VirtualSelector()
        super().__init__(self.virtual)

    def time(self) -> float:
        return self.virtual.elapsed


async def in_this_thread[T](function: Callable[..., T], /, *arguments: object) -> T:
    return function(*arguments)


class ScriptedTable(FakeProcessTable):
    def __init__(self, scenario: Scenario) -> None:
        super().__init__(*scenario.records)
        self.immune = {(pid, signal_number(name)) for pid, name in scenario.immune}
        self.exits_after_snapshots = dict(scenario.exits_after_snapshots)
        self.failing = scenario.failing
        self.put_after_snapshot = dict(scenario.put_after_snapshot)

    def snapshot(self) -> Sequence[ProcessRecord]:
        records = super().snapshot()
        for item in self.put_after_snapshot.pop(self.snapshots, ()):
            self.records[item.pid] = item
        return records


def signal_number(name: str) -> int:
    return next(number for number, known in SIGNAL_NAMES.items() if known == name)


def shutdown_request(
    table: ScriptedTable, shutdown: Mapping[str, object]
) -> Callable[[], Awaitable[None]]:
    async def request() -> None:
        exits = shutdown.get("exits", ())
        assert isinstance(exits, tuple)
        table.exit_all(*exits)
        later = shutdown.get("exits_after_more_snapshots", {})
        assert isinstance(later, dict)
        for pid, snapshots in later.items():
            table.exits_after_snapshots[int(pid)] = table.snapshots + snapshots
        if shutdown.get("hangs"):
            await asyncio.Event().wait()

    return request


def observed(
    table: ScriptedTable, tracked: BrowserProcesses, **outcome: object
) -> dict[str, object]:
    sent = sorted([pid, SIGNAL_NAMES[number]] for pid, number in table.sent)
    table.sent.clear()
    return {
        **outcome,
        "sent": sent,
        "tracking": tracked.tracking,
        "remaining": sorted(table.records),
    }


async def played(scenario: Scenario) -> list[dict[str, object]]:
    table = ScriptedTable(scenario)
    tracked = BrowserProcesses(
        scenario.profile, table=table, policy=POLICY, owner_pid=lambda: OWNER
    )
    steps: list[dict[str, object]] = []
    for step in scenario.steps:
        described: dict[str, object] = {"do": step.do}
        if step.do == "adopt":
            await tracked.adopt()
        elif step.do == "edit":
            table.exit_all(*step.remove)
            for item in step.put:
                table.records[item.pid] = item
            described["remove"] = list(step.remove)
            described["put"] = processes(step.put)
            if step.immune is not None:
                table.immune = {(pid, signal_number(name)) for pid, name in step.immune}
                described["immune"] = [list(pair) for pair in step.immune]
        elif step.do == "close":
            request = (
                None
                if step.shutdown is None
                else shutdown_request(table, step.shutdown)
            )
            outcome = await tracked.close(request)
            described["shutdown"] = step.shutdown
            described.update(observed(table, tracked, exited=outcome.exited))
        elif step.do == "reap":
            cleared = await tracked.reap_leftovers(
                PINNED_EXECUTABLE, profile_lock_held=step.lock_held
            )
            described["lock_held"] = step.lock_held
            described.update(observed(table, tracked, cleared=cleared))
        else:
            raise ValueError(step.do)
        steps.append(described)
    return steps


def scenario_vector(scenario: Scenario) -> dict[str, object]:
    with (
        mock.patch.object(asyncio, "to_thread", in_this_thread),
        asyncio.Runner(loop_factory=VirtualLoop) as runner,
    ):
        steps = runner.run(played(scenario))
    return {
        "name": scenario.name,
        "profile": str(scenario.profile),
        "records": processes(scenario.records),
        "immune": [list(pair) for pair in scenario.immune],
        "exits_after_snapshots": {
            str(pid): limit for pid, limit in scenario.exits_after_snapshots.items()
        },
        "failing": scenario.failing,
        "put_after_snapshot": {
            str(snapshot): processes(items)
            for snapshot, items in scenario.put_after_snapshot.items()
        },
        "steps": steps,
    }


def survey_vector(scenario: Scenario) -> dict[str, object]:
    tracked = BrowserProcesses(scenario.profile, owner_pid=lambda: OWNER)
    survey = tracked._classify(scenario.records)
    return {
        "name": scenario.name,
        "profile": str(scenario.profile),
        "records": processes(scenario.records),
        "members": sorted(item.pid for item in survey.members),
        "strangers": sorted(item.pid for item in survey.strangers),
    }


def unique_tables() -> list[Scenario]:
    seen: set[str] = set()
    unique: list[Scenario] = []
    for scenario in SCENARIOS:
        key = json.dumps([str(scenario.profile), processes(scenario.records)])
        if key not in seen:
            seen.add(key)
            unique.append(scenario)
    return unique


@functools.cache
def rendered() -> str:
    vectors = {
        "columns": {"processes": PROCESS_COLUMNS, "states": STATE_COLUMNS},
        "owner": OWNER,
        "executable": PINNED_EXECUTABLE,
        "policy": {
            "graceful_timeout": POLICY.graceful_timeout,
            "terminate_timeout": POLICY.terminate_timeout,
            "kill_timeout": POLICY.kill_timeout,
            "poll_interval": POLICY.poll_interval,
        },
        "default_policy": {
            "graceful_timeout": ShutdownPolicy().graceful_timeout,
            "terminate_timeout": ShutdownPolicy().terminate_timeout,
            "kill_timeout": ShutdownPolicy().kill_timeout,
            "poll_interval": ShutdownPolicy().poll_interval,
        },
        "stable_environments": [
            {
                "name": name,
                "environment": environment,
                "stable": start_time_stable_environment(environment),
            }
            for name, environment in STABLE_ENVIRONMENTS
        ],
        "parsed_listings": [
            {
                "name": name,
                "listing": listing,
                "states": states,
                "records": processes(parse_process_table(listing, states)),
            }
            for name, listing, states in PARSED_LISTINGS
        ],
        "surveys": [survey_vector(scenario) for scenario in unique_tables()],
        "scenarios": [scenario_vector(scenario) for scenario in SCENARIOS],
    }
    return json.dumps(vectors, indent=1) + "\n"


class ProcessSurveyVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_survey_does(self) -> None:
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_PATH.write_text(rendered(), encoding="utf-8")
        self.assertEqual(
            rendered(),
            VECTORS_PATH.read_text(encoding="utf-8"),
            f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
            "unittest tests.test_process_survey_vectors",
        )

    def test_names_are_unique(self) -> None:
        for names in (
            [name for name, _ in STABLE_ENVIRONMENTS],
            [name for name, _, _ in PARSED_LISTINGS],
            [scenario.name for scenario in SCENARIOS],
        ):
            self.assertEqual(len(names), len(set(names)))

    def test_the_scenarios_reach_every_outcome(self) -> None:
        steps = [
            step
            for scenario in json.loads(rendered())["scenarios"]
            for step in scenario["steps"]
        ]
        self.assertEqual(
            {True, False}, {step["exited"] for step in steps if "exited" in step}
        )
        self.assertEqual(
            {True, False}, {step["cleared"] for step in steps if "cleared" in step}
        )
        self.assertEqual(
            {TERMINATE, KILL},
            {name for step in steps for _, name in step.get("sent", ())},
        )


if __name__ == "__main__":
    unittest.main()
