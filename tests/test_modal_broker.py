from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)

URL = "https://example.test/editor"


def node(
    role: str,
    name: str | None = None,
    *children: DriverAccessibilityNode,
    addressable: bool = True,
) -> DriverAccessibilityNode:
    return DriverAccessibilityNode(
        role,
        name,
        target=object() if addressable else None,
        interactive=role in {"button", "link", "textbox"},
        children=children,
    )


def snapshot(*parts: DriverAccessibilityNode) -> DriverPageSnapshot:
    return DriverPageSnapshot(
        url=URL, document=DriverSnapshotDocument((node("document", None, *parts),))
    )


def uncovered() -> DriverPageSnapshot:
    return snapshot(node("link", "Home"), node("button", "Add Widget"))


def covered(driver: FakeDriver, *contents: DriverAccessibilityNode) -> object:
    dialog = node("dialog", None, *contents)
    driver.page_snapshot = snapshot(
        node("link", addressable=False),
        node("button", addressable=False),
        dialog,
    )
    driver.scoped_snapshots[dialog.target] = DriverPageSnapshot(
        url=URL, document=DriverSnapshotDocument((dialog,))
    )
    driver.modal = dialog.target
    driver.modal_inert = 2
    return contents[-1].target


def broker(root: Path, driver: FakeDriver) -> Broker:
    return Broker(
        root / "broker.sock",
        driver=driver,
        administrator_credentials=(
            AdministratorCredential.create(
                principal="test-administrator",
                credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
            ),
        ),
    )


def result(root: Path, *arguments: str) -> dict[str, object]:
    completed = run_cli(root, (*arguments, "--json"))
    payload = json.loads(completed.stdout)
    return payload["result"] if payload["status"] == "succeeded" else payload


class ModalBrokerTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.driver = FakeDriver(URL)

    def open(self) -> RunningBroker:
        running = RunningBroker(broker(self.root, self.driver))
        running.__enter__()
        self.addCleanup(running.__exit__, None, None, None)
        self.assertEqual(0, run_cli(self.root, ("open", URL)).returncode)
        return running

    def test_find_during_a_form_modal_explains_the_empty_result(self) -> None:
        self.open()
        covered(
            self.driver,
            node("heading", "Join the waitlist"),
            node("textbox", "Email"),
            node("button", "Close"),
        )

        found = result(self.root, "find", "role", "button", "--name", "Add Widget")
        plain = run_cli(self.root, ("find", "role", "button", "--name", "Add Widget"))

        self.assertEqual([], found["matches"])
        self.assertEqual(
            {"role": "dialog", "name": "Join the waitlist", "inert": 2, "close": "@e1"},
            found["modal"],
        )
        self.assertEqual("", plain.stdout)
        self.assertRegex(
            plain.stderr,
            r'^no matches: dialog "Join the waitlist" is open and 2 controls behind '
            r"it are inert; close it with: live-web click @e\d+\n$",
        )
        self.assertNotIn("click", [call[0] for call in self.driver.action_calls])

    def test_a_promotion_is_dismissed_before_the_snapshot_and_reported(self) -> None:
        self.open()
        close = covered(
            self.driver,
            node("heading", "Join our Discord"),
            node("link", "Join Discord"),
            node("button", "Close"),
        )
        self.driver.dismissals[close] = uncovered()

        shown = result(self.root, "snapshot", "-i")

        self.assertEqual(
            [{"role": "dialog", "name": "Join our Discord"}], shown["modal_dismissed"]
        )
        self.assertNotIn("modal", shown)
        self.assertIn('button "Add Widget"', str(shown["content"]))
        self.assertIn(("click", "tab-1", close), self.driver.action_calls)

    def test_plain_output_reports_a_dismissal_before_the_content(self) -> None:
        self.open()
        close = covered(
            self.driver,
            node("heading", "Join our Discord"),
            node("button", "Close"),
        )
        self.driver.dismissals[close] = uncovered()

        plain = run_cli(self.root, ("snapshot", "-i"))

        self.assertEqual(
            'dismissed dialog "Join our Discord", which covered the page, before '
            "running the command\n",
            plain.stderr,
        )
        self.assertIn('button "Add Widget"', plain.stdout)

    def test_a_timed_out_wait_names_the_modal_covering_the_page(self) -> None:
        self.open()
        covered(
            self.driver,
            node("heading", "Join the waitlist"),
            node("textbox", "Email"),
            node("button", "Close"),
        )

        failed = result(self.root, "wait", "--text", "widget added", "--timeout", "1s")

        error = failed["error"]
        assert isinstance(error, dict)
        self.assertEqual("wait_timeout", error["code"])
        self.assertIn(
            'dialog "Join the waitlist" is open and 2 controls behind it are inert; '
            "close it with: live-web click @e",
            error["detail"],
        )

    def test_a_page_without_modals_reports_nothing(self) -> None:
        self.open()
        self.driver.page_snapshot = uncovered()

        shown = result(self.root, "snapshot", "-i")

        self.assertNotIn("modal", shown)
        self.assertNotIn("modal_dismissed", shown)


if __name__ == "__main__":
    unittest.main()
