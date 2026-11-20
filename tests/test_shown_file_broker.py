from __future__ import annotations

import json
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.driver import DriverShownFile
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)

PDF_URL = "https://journal.test/papers/tidewater-survey.pdf"
SHOWN = {"name": "tidewater-survey.pdf", "type": "application/pdf", "size": 599}


class ShownFileBrokerTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary.cleanup)
        self.root = Path(self._temporary.name)
        self.driver = FakeDriver()

    @contextmanager
    def running(self) -> Iterator[None]:
        with RunningBroker(Broker(self.root / "broker.sock", driver=self.driver)):
            yield

    def result(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"))
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def show_pdf(self, tab_id: str) -> None:
        self.driver.shown_files[tab_id] = DriverShownFile(
            PDF_URL, "application/pdf", "", 599
        )

    def test_opening_a_file_reports_its_type_name_and_size(self) -> None:
        with self.running():
            created = self.result("tab", "new")
            self.show_pdf(str(created["tab_id"]))
            opened = self.result("open", PDF_URL)

        self.assertEqual(SHOWN, opened["file"])

    def test_a_new_tab_and_the_tab_list_report_the_file_each_tab_shows(
        self,
    ) -> None:
        with self.running():
            self.result("tab", "new", "https://journal.test/abs/tidewater")
            self.show_pdf("tab-2")
            created = self.result("tab", "new", PDF_URL)
            listed = self.result("tab", "list")

        self.assertEqual(("tab-2", SHOWN), (created["tab_id"], created["file"]))
        self.assertEqual(
            [None, SHOWN],
            [
                tab.get("file")
                for tab in cast("list[dict[str, object]]", listed["tabs"])
            ],
        )

    def test_a_web_page_reports_no_file(self) -> None:
        with self.running():
            created = self.result("tab", "new", "https://journal.test/abs/tidewater")
            opened = self.result("open", "https://journal.test/abs/tidewater")

        self.assertNotIn("file", created)
        self.assertNotIn("file", opened)


if __name__ == "__main__":
    unittest.main()
