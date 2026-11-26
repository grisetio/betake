from __future__ import annotations

import os
import unittest
from typing import Any

from betake.journal import (
    BrokerPhase,
    BrowserPhase,
    CapturePhase,
    CredentialAction,
    HandoffPhase,
    OwnershipKind,
    RequestPhase,
    WarningKind,
)
from betake.machine_identity import IdentityField
from tests.journal_scripts import (
    FIXTURES,
    VOCABULARY_PATH,
    WRITE_VARIABLE,
    fixture_path,
    recorded,
    render,
    scripts,
    vocabulary,
)

REWRITE = (
    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run python -m "
    "unittest tests.test_journal_scripts"
)
EVENT_TYPES = frozenset(
    {
        *(f"request.{phase.value}" for phase in RequestPhase),
        "driver.failure",
        *(f"broker.{phase.value}" for phase in BrokerPhase),
        *(f"browser.{phase.value}" for phase in BrowserPhase),
        *(f"handoff.{phase.value}" for phase in HandoffPhase),
        *(f"ownership.{kind.value}" for kind in OwnershipKind),
        *(f"credential.{action.value}" for action in CredentialAction),
        *(f"warning.{kind.value}" for kind in WarningKind),
        "retention",
        *(f"capture.{phase.value}" for phase in CapturePhase),
        "page.load",
        "launch.configured",
        *(f"machine_identity.{field.value}" for field in IdentityField),
    }
)


def written(path_text: str, current: str) -> None:
    if os.environ.get(WRITE_VARIABLE) == "1":
        (FIXTURES / path_text).write_text(current, encoding="utf-8")


def dumped_event_types(record: dict[str, Any]) -> set[str]:
    found: set[str] = set()
    for result in record["results"]:
        for table in result.get("tables", ()):
            if not isinstance(table, dict) or table["name"] != "journal_events":
                continue
            column = table["columns"].index("event_type")
            found.update(row[column] for row in table["rows"])
    return found


class JournalScriptTests(unittest.TestCase):
    def test_the_recorded_scripts_are_what_the_python_journal_produces(self) -> None:
        names = set()
        for script in scripts():
            names.add(f"{script.name}.json")
            current = render(recorded(script)) + "\n"
            written(f"{script.name}.json", current)
            with self.subTest(script=script.name):
                self.assertEqual(
                    current,
                    fixture_path(script.name).read_text(encoding="utf-8"),
                    REWRITE,
                )
        if os.environ.get(WRITE_VARIABLE) == "1":
            for stale in FIXTURES.glob("*.json"):
                if stale.name not in {*names, VOCABULARY_PATH.name}:
                    stale.unlink()
        self.assertEqual(
            {*names, VOCABULARY_PATH.name},
            {path.name for path in FIXTURES.glob("*.json")},
            REWRITE,
        )

    def test_the_recorded_vocabulary_is_what_python_declares(self) -> None:
        current = render(vocabulary()) + "\n"
        written(VOCABULARY_PATH.name, current)
        self.assertEqual(current, VOCABULARY_PATH.read_text(encoding="utf-8"), REWRITE)

    def test_the_scripts_store_every_event_type(self) -> None:
        stored: set[str] = set()
        for script in scripts():
            stored |= dumped_event_types(recorded(script))
        self.assertEqual(set(), EVENT_TYPES - stored)

    def test_script_names_are_unique(self) -> None:
        names = [script.name for script in scripts()]
        self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
