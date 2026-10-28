from __future__ import annotations

import json
import re
import tempfile
import unittest
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverDialog,
    DriverInertness,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    DriverView,
    VisibleInputMarker,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)
from tests.test_look import HAS_PILLOW, blank_png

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


class ConfirmingDriver(FakeDriver):
    def __init__(self, url: str) -> None:
        super().__init__(url)
        self.confirming: set[object] = set()
        self.inspected_under_dialog = 0

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: object | None = None,
    ) -> None:
        await super().click(
            tab_id, target=target, mark_visible_input=mark_visible_input
        )
        if target in self.confirming and self.dialog_holds[tab_id]:
            self.open_dialogs[tab_id] = DriverDialog("confirm", "Delete it?")

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        if tab_id in self.open_dialogs:
            self.inspected_under_dialog += 1
        return await super().inertness(tab_id, dialogs=dialogs)


class LateModalDriver(FakeDriver):
    def __init__(self, url: str) -> None:
        super().__init__(url)
        self.during_view: list[Callable[[], object]] = []

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverView:
        view = await super().capture_view(
            tab_id, target=target, marks=marks, media=media
        )
        if self.during_view:
            self.during_view.pop(0)()
        return view


def ref_of(content: object, needle: str) -> str:
    match = re.search(rf"{re.escape(needle)}\" \[ref=(e\d+)\]", str(content))
    assert match is not None, content
    return "@" + match[1]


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
        close = covered(
            self.driver,
            node("heading", "Join the waitlist"),
            node("textbox", "Email"),
            node("button", "Close"),
        )

        found = result(self.root, "find", "role", "button", "--name", "Add Widget")
        plain = run_cli(self.root, ("find", "role", "button", "--name", "Add Widget"))

        error = found["error"]
        assert isinstance(error, dict)
        self.assertEqual("not_found", error["code"])
        self.assertEqual(1, plain.returncode)
        self.assertEqual("", plain.stdout)
        self.assertRegex(
            plain.stderr,
            r"^not_found: no matches: --name must match the whole name, ignoring "
            r'case; dialog "Join the waitlist" is open and 2 controls behind it '
            r"are inert; close it with: live-web click (@e\d+)\n",
        )
        self.assertNotIn("click", [call[0] for call in self.driver.action_calls])
        close_ref = re.search(r"click (@e\d+)", plain.stderr)
        assert close_ref is not None

        self.assertEqual(0, run_cli(self.root, ("click", close_ref[1])).returncode)
        self.assertIn(("click", "tab-1", close), self.driver.action_calls)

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

    def listed_refs(self) -> tuple[str, str, object, object]:
        home, add_widget = node("link", "Home"), node("button", "Add Widget")
        self.driver.page_snapshot = snapshot(home, add_widget)
        shown = result(self.root, "snapshot", "-i")
        return (
            ref_of(shown["content"], "Home"),
            ref_of(shown["content"], "Add Widget"),
            home.target,
            add_widget.target,
        )

    def test_an_action_on_a_ref_behind_the_modal_fails_at_once(self) -> None:
        self.open()
        _, add, _, add_target = self.listed_refs()
        covered(
            self.driver,
            node("heading", "Join the waitlist"),
            node("textbox", "Email"),
            node("button", "Close"),
        )
        self.driver.behind_modal.add(add_target)

        failed = result(self.root, "click", add)
        plain = run_cli(self.root, ("click", add))

        error = failed["error"]
        assert isinstance(error, dict)
        self.assertEqual("covered_by_modal", error["code"])
        self.assertRegex(
            str(error["detail"]),
            rf'^{add} is covered by the modal: dialog "Join the waitlist" is open '
            r"and 2 controls behind it are inert; close it with: live-web click "
            r"@e\d+$",
        )
        self.assertIn(f"covered_by_modal: {add} is covered by the modal", plain.stderr)
        self.assertNotIn("click", [call[0] for call in self.driver.action_calls])

    def test_a_drag_onto_a_ref_behind_the_modal_fails_at_once(self) -> None:
        self.open()
        home, add, _, add_target = self.listed_refs()
        covered(
            self.driver,
            node("heading", "Join the waitlist"),
            node("textbox", "Email"),
            node("button", "Close"),
        )
        self.driver.behind_modal.add(add_target)

        failed = result(self.root, "drag", home, add)

        error = failed["error"]
        assert isinstance(error, dict)
        self.assertEqual("covered_by_modal", error["code"])
        self.assertTrue(str(error["detail"]).startswith(f"{add} is covered"))
        self.assertNotIn("drag", [call[0] for call in self.driver.action_calls])

    def test_an_action_behind_a_modal_without_a_close_control_fails_at_once(
        self,
    ) -> None:
        self.open()
        _, add, _, add_target = self.listed_refs()
        covered(
            self.driver,
            node("heading", "Experience"),
            node("textbox", "Role"),
            node("button", "Cancel"),
            node("button", "Save"),
        )
        self.driver.behind_modal.add(add_target)

        failed = result(self.root, "click", add)

        error = failed["error"]
        assert isinstance(error, dict)
        self.assertEqual("covered_by_modal", error["code"])
        self.assertRegex(
            str(error["detail"]),
            rf'^{add} is covered by the modal: dialog "Experience" is open '
            r"and 2 controls behind it are inert; it has no close control$",
        )
        self.assertNotIn("click", [call[0] for call in self.driver.action_calls])

    def test_a_ref_a_modal_without_a_close_control_leaves_uncovered_is_clicked(
        self,
    ) -> None:
        self.open()
        _, add, _, add_target = self.listed_refs()
        covered(
            self.driver,
            node("heading", "Saving your portfolio"),
            node("textbox", "Email"),
        )

        clicked = result(self.root, "click", add)

        self.assertNotIn("error", clicked)
        self.assertIn(("click", "tab-1", add_target), self.driver.action_calls)

    def test_a_page_without_modals_reports_nothing(self) -> None:
        self.open()
        self.driver.page_snapshot = uncovered()

        shown = result(self.root, "snapshot", "-i")

        self.assertNotIn("modal", shown)
        self.assertNotIn("modal_dismissed", shown)

    def late(self) -> LateModalDriver:
        driver = LateModalDriver(URL)
        driver.page_snapshot = uncovered()
        driver.view_png = blank_png(320, 200)
        driver.view_size = (320, 200)
        self.driver = driver
        self.open()
        return driver

    @unittest.skipUnless(HAS_PILLOW, "the camoufox extra provides Pillow")
    def test_a_promotion_that_opens_while_the_look_settles_is_dismissed(
        self,
    ) -> None:
        driver = self.late()

        def promotion() -> None:
            close = covered(
                driver,
                node("heading", "Fastfolio has a Discord"),
                node("button", "Close"),
            )
            driver.dismissals[close] = uncovered()

        driver.during_view.append(promotion)

        look = result(self.root, "look")

        self.assertEqual(
            [{"role": "dialog", "name": "Fastfolio has a Discord"}],
            look["modal_dismissed"],
        )
        self.assertNotIn("modal", look)
        self.assertEqual(2, len(driver.view_calls))
        self.assertIsNone(driver.modal)

    @unittest.skipUnless(HAS_PILLOW, "the camoufox extra provides Pillow")
    def test_a_form_modal_that_opens_while_the_look_settles_is_reported(
        self,
    ) -> None:
        driver = self.late()
        driver.during_view.append(
            lambda: covered(
                driver,
                node("heading", "Join the waitlist"),
                node("textbox", "Email"),
                node("button", "Close"),
            )
        )

        look = result(self.root, "look")

        self.assertEqual(
            "Join the waitlist", cast("dict[str, object]", look["modal"])["name"]
        )
        self.assertNotIn("modal_dismissed", look)
        self.assertEqual(1, len(driver.view_calls))

    def held(self) -> ConfirmingDriver:
        driver = ConfirmingDriver(URL)
        self.driver = driver
        self.open()
        return driver

    def test_a_dialog_is_answered_without_checking_the_modal_first(self) -> None:
        driver = self.held()
        delete = covered(
            driver,
            node("heading", "Edit widget"),
            node("textbox", "Title"),
            node("button", "Delete widget"),
        )
        driver.confirming.add(delete)
        shown = result(self.root, "snapshot", "-i")

        clicked = result(self.root, "click", ref_of(shown["content"], "Delete widget"))
        answered = result(self.root, "dialog", "accept")

        self.assertEqual(
            {"kind": "confirm", "message": "Delete it?"}, clicked["dialog"]
        )
        self.assertEqual(
            "Edit widget", cast("dict[str, object]", clicked["modal"])["name"]
        )
        self.assertNotIn("dialog", answered)
        self.assertEqual([("tab-1", True, None)], driver.dialog_answers)
        self.assertEqual(0, driver.inspected_under_dialog)

    def test_a_leftover_dialog_is_dismissed_before_the_modal_check(self) -> None:
        driver = self.held()
        delete = covered(
            driver,
            node("heading", "Edit widget"),
            node("textbox", "Title"),
            node("button", "Delete widget"),
        )
        driver.confirming.add(delete)
        shown = result(self.root, "snapshot", "-i")
        result(self.root, "click", ref_of(shown["content"], "Delete widget"))

        again = result(self.root, "snapshot", "-i")

        self.assertEqual(
            "Edit widget", cast("dict[str, object]", again["modal"])["name"]
        )
        self.assertEqual([("tab-1", False, None)], driver.dialog_answers)
        self.assertEqual(0, driver.inspected_under_dialog)

    def test_a_dismissed_modal_and_the_dialog_it_uncovered_are_both_reported(
        self,
    ) -> None:
        driver = self.held()
        add_widget = node("button", "Add Widget")
        listed = snapshot(node("link", "Home"), add_widget)
        driver.page_snapshot = listed
        driver.confirming.add(add_widget.target)
        shown = result(self.root, "snapshot", "-i")
        add = ref_of(shown["content"], "Add Widget")
        close = covered(
            driver,
            node("heading", "Join our Discord"),
            node("button", "Close"),
        )
        driver.dismissals[close] = listed

        clicked = result(self.root, "click", add)

        self.assertEqual(
            [{"role": "dialog", "name": "Join our Discord"}], clicked["modal_dismissed"]
        )
        self.assertEqual(
            {"kind": "confirm", "message": "Delete it?"}, clicked["dialog"]
        )
        self.assertEqual(0, driver.inspected_under_dialog)


if __name__ == "__main__":
    unittest.main()
