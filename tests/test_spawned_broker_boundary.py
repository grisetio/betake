from __future__ import annotations

import ast
import unittest
from collections.abc import Iterator, Mapping
from pathlib import Path

TESTS = Path(__file__).resolve().parent
BROKER_MODULES = frozenset({"betake.broker", "betake.journal"})
IN_PROCESS_MODULES = frozenset(
    {"tests.in_process_broker", "tests.handoff_live_support", "tests.site_lock"}
)
WALL_CLOCK = (
    "moves the broker's wall clock during the case and shortens the challenge "
    "wait; needs launch configuration for both (#613)"
)
HANDOFF_DRIVER = (
    "drives the handoff viewer through the in-process driver and counts its "
    "frames by wrapping the driver; needs a viewer client on the loopback view"
)
IN_PROCESS_SUPPORT: Mapping[str, str] = {
    "broker_test_support.py": (
        "holds RunningBroker and the fakes that the in-process cases share with "
        "the browser-free suites"
    ),
    "handoff_live_support.py": HANDOFF_DRIVER,
    "in_process_broker.py": "runs the broker in the test process for IN_PROCESS_CASES",
    "site_lock.py": (
        "patches a site lock into the broker in the test process; no benchmark "
        "harness uses the lock, and it goes with the Python broker unless a "
        "launch setting replaces it"
    ),
}
IN_PROCESS_CASES: Mapping[str, str] = {
    "test_live_challenges.py": (
        "pins the broker's wall clock and shortens the challenge wait; needs "
        "launch configuration for both (#613)"
    ),
    "test_live_crafted_addresses.py": WALL_CLOCK,
    "test_live_detection.py": WALL_CLOCK,
    "test_live_firefox_driver.py": (
        "FirefoxSupervisionLiveTests shortens the broker's watchdog interval; "
        "needs launch configuration for it"
    ),
    "test_live_frame_changes.py": (
        "LiveFrameNavigationEndTests times the driver's settle calls by patching "
        "the in-process driver"
    ),
    "test_live_handoff.py": HANDOFF_DRIVER,
    "test_live_handoff_stream.py": HANDOFF_DRIVER,
    "test_live_handoff_touch.py": HANDOFF_DRIVER,
    "test_live_site_lock_popups.py": (
        "trips the site lock that tests.site_lock patches into the broker in "
        "the test process; it judges that lock, not the broker"
    ),
    "test_live_handoff_wheel.py": (
        "times the driver's forwarded input by patching the in-process driver"
    ),
}


def imported(path: Path) -> frozenset[str]:
    names: set[str] = set()
    for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
        if isinstance(node, ast.Import):
            names.update(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module is not None:
            names.add(node.module)
            names.update(f"{node.module}.{alias.name}" for alias in node.names)
    return frozenset(names)


def live_modules() -> list[Path]:
    return sorted(TESTS.glob("test_live_*.py"))


def support_modules() -> Iterator[Path]:
    seen: set[Path] = set()
    pending = live_modules()
    while pending:
        for name in imported(pending.pop()):
            parts = name.split(".")
            path = TESTS / f"{parts[1]}.py" if len(parts) > 1 else None
            if (
                parts[0] == "tests"
                and path is not None
                and path.is_file()
                and not path.name.startswith("test_")
                and path not in seen
            ):
                seen.add(path)
                pending.append(path)
    yield from sorted(seen)


def reaches(path: Path, modules: frozenset[str]) -> bool:
    return any(
        name == module or name.startswith(f"{module}.")
        for name in imported(path)
        for module in modules
    )


class LiveBrokerBoundaryTests(unittest.TestCase):
    def test_only_the_listed_support_imports_the_broker_or_its_journal(self) -> None:
        importers = {
            path.name
            for path in (*live_modules(), *support_modules())
            if reaches(path, BROKER_MODULES)
        }

        self.assertEqual(set(IN_PROCESS_SUPPORT), importers)

    def test_only_the_listed_cases_run_the_broker_in_the_test_process(self) -> None:
        cases = {
            path.name for path in live_modules() if reaches(path, IN_PROCESS_MODULES)
        }

        self.assertEqual(set(IN_PROCESS_CASES), cases)


if __name__ == "__main__":
    unittest.main()
