from __future__ import annotations

import ast
import unittest
from collections.abc import Iterator, Mapping
from pathlib import Path

TESTS = Path(__file__).resolve().parent
BROKER_MODULES = frozenset({"betake.broker", "betake.journal"})
IN_PROCESS_MODULES = frozenset(
    {"tests.in_process_broker", "tests.handoff_live_support"}
)
PENDING = "runs unchanged in the test process until #614 converts it"
IN_PROCESS_SUPPORT: Mapping[str, str] = {
    "broker_test_support.py": (
        "holds RunningBroker and the fakes that the in-process cases share with "
        "the browser-free suites"
    ),
    "handoff_live_support.py": PENDING,
    "in_process_broker.py": "runs the broker in the test process for IN_PROCESS_CASES",
}
IN_PROCESS_CASES: Mapping[str, str] = {
    "test_live_acceptance.py": PENDING,
    "test_live_action_changes.py": PENDING,
    "test_live_actions.py": PENDING,
    "test_live_capture.py": PENDING,
    "test_live_challenges.py": PENDING,
    "test_live_choices.py": PENDING,
    "test_live_crafted_addresses.py": PENDING,
    "test_live_date_input.py": PENDING,
    "test_live_detection.py": PENDING,
    "test_live_dialogs_uploads.py": PENDING,
    "test_live_downloads.py": PENDING,
    "test_live_find_misses.py": PENDING,
    "test_live_firefox_browser_pages.py": PENDING,
    "test_live_firefox_driver.py": PENDING,
    "test_live_firefox_outside_requests.py": PENDING,
    "test_live_firefox_popups.py": PENDING,
    "test_live_frame_changes.py": PENDING,
    "test_live_handoff.py": PENDING,
    "test_live_handoff_stream.py": PENDING,
    "test_live_handoff_touch.py": PENDING,
    "test_live_handoff_wheel.py": PENDING,
    "test_live_kept_refs.py": PENDING,
    "test_live_late_downloads.py": PENDING,
    "test_live_late_reads.py": PENDING,
    "test_live_look.py": PENDING,
    "test_live_loopback_only.py": PENDING,
    "test_live_modals.py": PENDING,
    "test_live_native_windows.py": PENDING,
    "test_live_navigating_settle.py": PENDING,
    "test_live_observations.py": PENDING,
    "test_live_page_data.py": PENDING,
    "test_live_pdf_viewer.py": PENDING,
    "test_live_pointer.py": PENDING,
    "test_live_popup_loads.py": PENDING,
    "test_live_popup_windows.py": PENDING,
    "test_live_private_tabs.py": PENDING,
    "test_live_public_search.py": PENDING,
    "test_live_quiet_reads.py": PENDING,
    "test_live_read_refs.py": PENDING,
    "test_live_real_input.py": PENDING,
    "test_live_recovery.py": PENDING,
    "test_live_repeated_names.py": PENDING,
    "test_live_save.py": PENDING,
    "test_live_scroll.py": PENDING,
    "test_live_search_fetch.py": PENDING,
    "test_live_security_pause.py": PENDING,
    "test_live_sessions.py": PENDING,
    "test_live_shown_documents.py": PENDING,
    "test_live_site_lock_popups.py": PENDING,
    "test_live_smoke.py": PENDING,
    "test_live_swapped_input.py": PENDING,
    "test_live_tab_list.py": PENDING,
    "test_live_titles.py": PENDING,
    "test_live_unready_targets.py": PENDING,
    "test_live_wait_text.py": PENDING,
    "test_live_wheel_points.py": PENDING,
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
