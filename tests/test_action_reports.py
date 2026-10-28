from __future__ import annotations

import json
import tempfile
import unittest
from collections.abc import Callable, Sequence
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverBox,
    DriverDialog,
    DriverGeometry,
    DriverPageSnapshot,
    DriverPlacement,
    DriverPoint,
    DriverScroll,
    DriverSnapshotDocument,
    ScrollStop,
    VisibleInputMarker,
)
from live_web.observation import ObservationEngine
from live_web.protocol import ProtocolError
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    DEFAULT_WORKSPACE_ID,
    FakeDriver,
    RunningBroker,
    run_cli,
)


def button(name: str, target: object) -> DriverAccessibilityNode:
    return DriverAccessibilityNode("button", name, target=target, interactive=True)


def snapshot(*nodes: DriverAccessibilityNode, url: str = "https://example.test/app"):
    return DriverPageSnapshot(
        url=url,
        document=DriverSnapshotDocument(
            (DriverAccessibilityNode("document", children=nodes),)
        ),
    )


class ScriptedClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.on_click: Callable[[ScriptedClickDriver, object], object] | None = None
        self.stale_targets: set[object] = set()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        self.action_calls.append(("click", tab_id, target))
        if target in self.stale_targets:
            raise ProtocolError("stale_ref", "element is detached")
        mark_visible_input()
        if self.on_click is not None:
            self.on_click(self, target)


class DialogDriver(ScriptedClickDriver):
    def __init__(self, dialog: DriverDialog) -> None:
        super().__init__()
        self.on_answer: Callable[[DialogDriver], None] | None = None
        self.on_click = lambda d, _target: (
            d.open_dialogs.setdefault("tab-1", dialog)
            if d.dialog_holds["tab-1"]
            else None
        )

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        await super().answer_dialog(tab_id, accept=accept, text=text)
        if self.on_answer is not None:
            self.on_answer(self)


class ActionReportTests(unittest.TestCase):
    def broker(self, root: Path, driver: FakeDriver, observations) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            observations=observations,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )

    def run_commands(
        self,
        driver: FakeDriver,
        commands: tuple[tuple[str, ...], ...],
        observations: ObservationEngine | None = None,
    ) -> list[tuple[int, str, str]]:
        engine = ObservationEngine(driver) if observations is None else observations
        results: list[tuple[int, str, str]] = []
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, engine)):
                for arguments in commands:
                    completed = run_cli(root, arguments)
                    results.append(
                        (completed.returncode, completed.stdout, completed.stderr)
                    )
        return results

    def test_a_click_reports_the_controls_it_revealed_with_usable_refs(self) -> None:
        save, confirm = object(), object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", save))
        driver.on_click = lambda d, _target: setattr(
            d,
            "page_snapshot",
            snapshot(button("Save", save), button("Confirm", confirm)),
        )

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1"), ("click", "@e2"))
        )

        self.assertEqual([0, 0, 0], [returncode for returncode, _, _ in results])
        self.assertEqual('+ @e2 button "Confirm"\n', results[1][1])
        self.assertEqual("no interactive changes\n", results[2][1])
        self.assertEqual(
            [("click", "tab-1", save), ("click", "tab-1", confirm)],
            driver.action_calls,
        )

    def test_a_removed_control_is_reported_with_its_expired_ref(self) -> None:
        next_page, save = object(), object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Next", next_page), button("Save", save))
        driver.on_click = lambda d, _target: setattr(
            d, "page_snapshot", snapshot(button("Save", save))
        )

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1"), ("click", "@e1"))
        )

        self.assertEqual('- @e1 button "Next"\n', results[1][1])
        self.assertEqual(1, results[2][0])
        self.assertIn("stale_ref", results[2][2])

    def test_json_results_carry_the_structured_changes(self) -> None:
        save, confirm = object(), object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", save))
        driver.on_click = lambda d, _target: setattr(
            d,
            "page_snapshot",
            snapshot(button("Save", save), button("Confirm", confirm)),
        )

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1", "--json"))
        )

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e2", "role": "button", "name": "Confirm"}],
            },
            json.loads(results[1][1])["result"],
        )

    def test_a_click_that_replaces_the_document_reports_the_navigation(self) -> None:
        link = object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Next", link))

        def navigate(d: ScriptedClickDriver, _target: object) -> None:
            d.url = "https://example.test/next"
            d.title = "Next page"
            d.page_snapshot = snapshot(url="https://example.test/next")
            d.emit_document_changed("tab-1")

        driver.on_click = navigate

        results = self.run_commands(driver, (("snapshot", "-i"), ("click", "@e1")))

        self.assertEqual(
            'navigated: https://example.test/next "Next page"\n', results[1][1]
        )

    def test_a_dialog_the_click_raised_is_reported_as_dismissed(self) -> None:
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Delete", object()))
        driver.on_click = lambda d, _target: d.pending_dialogs.setdefault(
            "tab-1", []
        ).append(DriverDialog("confirm", "Delete everything?"))

        results = self.run_commands(driver, (("snapshot", "-i"), ("click", "@e1")))

        self.assertEqual(
            'dialog: confirm "Delete everything?" (dismissed)\n', results[1][1]
        )

    def test_a_click_reports_its_ref_moving_and_resizing(self) -> None:
        class MeasuredDriver(ScriptedClickDriver):
            box = DriverBox(10, 10, 200, 100)

            async def geometry(
                self, tab_id: str, targets: Sequence[object], *, shown: bool = False
            ) -> DriverGeometry:
                placement = DriverPlacement(
                    self.box, DriverPoint(self.box.x, self.box.y), DriverPoint(0, 0)
                )
                return DriverGeometry(DriverPoint(0, 0), (placement,) * len(targets))

        driver = MeasuredDriver()
        driver.page_snapshot = snapshot(button("Grow", object()))
        driver.on_click = lambda d, _target: setattr(
            d, "box", DriverBox(40, 10, 400, 200)
        )

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1", "--json"))
        )

        result = json.loads(results[1][1])["result"]
        self.assertEqual([{"ref": "@e1", "by": [30, 0]}], result["moved"])
        self.assertEqual(
            [{"ref": "@e1", "from": [200, 100], "to": [400, 200]}], result["resized"]
        )

    def test_a_scroll_that_fell_short_says_how_far_it_moved_and_why(self) -> None:
        driver = FakeDriver()
        driver.scroll_result = DriverScroll(776, ScrollStop.EDGE)

        results = self.run_commands(
            driver, (("scroll", "up", "3000", "--json"), ("scroll", "up", "3000"))
        )

        self.assertEqual(
            {
                "changed": True,
                "scroll": {
                    "direction": "up",
                    "moved": 776,
                    "asked": 3000,
                    "stop": "edge",
                },
            },
            json.loads(results[0][1])["result"],
        )
        self.assertEqual(
            "scrolled up 776 of 3000 px: reached the top\n"
            "points from the previous page image no longer apply\n",
            results[1][1],
        )

    def test_a_full_scroll_reports_only_its_distance(self) -> None:
        driver = FakeDriver()
        driver.scroll_result = DriverScroll(400)

        results = self.run_commands(driver, (("scroll", "down", "400", "--json"),))

        self.assertEqual(
            {"changed": True, "scroll": {"direction": "down", "moved": 400}},
            json.loads(results[0][1])["result"],
        )

    def test_a_dialog_the_click_opened_stays_open_until_accepted(self) -> None:
        delete = object()
        driver = DialogDriver(DriverDialog("confirm", "Delete everything?"))
        driver.page_snapshot = snapshot(button("Delete", delete))
        driver.on_answer = lambda d: setattr(d, "page_snapshot", snapshot())

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1"), ("dialog", "accept"))
        )

        self.assertEqual([0, 0, 0], [returncode for returncode, _, _ in results])
        self.assertEqual(
            'dialog open: confirm "Delete everything?"\n'
            "answer with live-web dialog accept or live-web dialog dismiss; "
            "any other command that uses the browser dismisses it\n",
            results[1][1],
        )
        self.assertEqual('- @e1 button "Delete"\n', results[2][1])
        self.assertEqual([("tab-1", True, None)], driver.dialog_answers)

    def test_a_prompt_is_answered_with_the_given_text(self) -> None:
        driver = DialogDriver(DriverDialog("prompt", "New name", "Untitled"))
        driver.page_snapshot = snapshot(button("Rename", object()))

        results = self.run_commands(
            driver,
            (("snapshot", "-i"), ("click", "@e1"), ("dialog", "accept", "Atlas")),
        )

        self.assertEqual(
            'dialog open: prompt "New name" default "Untitled"\n'
            "answer with live-web dialog accept [TEXT] or live-web dialog dismiss; "
            "any other command that uses the browser dismisses it\n",
            results[1][1],
        )
        self.assertEqual((0, "no interactive changes\n"), results[2][:2])
        self.assertEqual([("tab-1", True, "Atlas")], driver.dialog_answers)

    def test_a_dialog_can_be_dismissed(self) -> None:
        driver = DialogDriver(DriverDialog("confirm", "Leave?"))
        driver.page_snapshot = snapshot(button("Leave", object()))

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1"), ("dialog", "dismiss"))
        )

        self.assertEqual(0, results[2][0])
        self.assertEqual([("tab-1", False, None)], driver.dialog_answers)

    def test_an_unanswered_dialog_is_dismissed_by_the_next_command(self) -> None:
        driver = DialogDriver(DriverDialog("confirm", "Delete everything?"))
        driver.page_snapshot = snapshot(button("Delete", object()))

        results = self.run_commands(
            driver,
            (
                ("snapshot", "-i"),
                ("click", "@e1"),
                ("get", "url"),
                ("dialog", "accept"),
            ),
        )

        self.assertEqual([0, 0, 0, 1], [returncode for returncode, _, _ in results])
        self.assertEqual([("tab-1", False, None)], driver.dialog_answers)
        self.assertIn("not_found", results[3][2])
        self.assertEqual(
            (
                'dismissed confirm "Delete everything?", which was left unanswered, '
                "before running the command\n"
            ),
            results[2][2],
        )
        self.assertEqual("about:blank\n", results[2][1])

    def test_a_failing_command_still_says_it_dismissed_a_dialog(self) -> None:
        delete, stale = object(), object()
        driver = DialogDriver(DriverDialog("prompt", "New name", "Untitled"))
        driver.page_snapshot = snapshot(button("Rename", delete), button("Old", stale))
        driver.stale_targets.add(stale)

        results = self.run_commands(
            driver, (("snapshot", "-i"), ("click", "@e1"), ("click", "@e2"))
        )

        self.assertEqual(1, results[2][0])
        self.assertIn("stale_ref", results[2][2])
        self.assertIn(
            '; dismissed prompt "New name", which was left unanswered, '
            "before running the command\n",
            results[2][2],
        )
        self.assertEqual([("tab-1", False, None)], driver.dialog_answers)

    def test_a_dismissed_dialog_is_listed_in_the_json_result(self) -> None:
        driver = DialogDriver(DriverDialog("confirm", "Delete everything?"))
        driver.page_snapshot = snapshot(button("Delete", object()))

        results = self.run_commands(
            driver,
            (("snapshot", "-i"), ("click", "@e1"), ("get", "url", "--json")),
        )

        self.assertEqual(
            [{"kind": "confirm", "message": "Delete everything?"}],
            json.loads(results[2][1])["result"]["dialogs_dismissed"],
        )

    def test_a_command_with_no_dialog_to_dismiss_reports_none(self) -> None:
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", object()))

        results = self.run_commands(driver, (("get", "url", "--json"),))

        self.assertNotIn("dialogs_dismissed", json.loads(results[0][1])["result"])

    def test_only_a_prompt_takes_text(self) -> None:
        driver = DialogDriver(DriverDialog("confirm", "Delete everything?"))
        driver.page_snapshot = snapshot(button("Delete", object()))

        results = self.run_commands(
            driver,
            (
                ("snapshot", "-i"),
                ("click", "@e1"),
                ("dialog", "accept", "yes"),
                ("dialog", "accept"),
            ),
        )

        self.assertEqual([0, 0, 1, 0], [returncode for returncode, _, _ in results])
        self.assertIn("invalid_target", results[2][2])
        self.assertEqual([("tab-1", True, None)], driver.dialog_answers)

    def test_answering_without_an_open_dialog_is_not_found(self) -> None:
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", object()))

        results = self.run_commands(driver, (("dialog", "dismiss"),))

        self.assertEqual(1, results[0][0])
        self.assertIn("not_found", results[0][2])

    def test_a_popup_the_click_opened_is_reported_as_a_new_tab(self) -> None:
        class PopupDriver(ScriptedClickDriver):
            async def click(
                self,
                tab_id: str,
                *,
                target: object,
                mark_visible_input: VisibleInputMarker,
                point: DriverPoint | None = None,
            ) -> None:
                await super().click(
                    tab_id, target=target, mark_visible_input=mark_visible_input
                )
                await self.emit_page("tab-1")

        driver = PopupDriver()
        driver.title = "Popup"
        driver.page_snapshot = snapshot(button("Help", object()))

        results = self.run_commands(driver, (("snapshot", "-i"), ("click", "@e1")))

        self.assertEqual('new tab: tab-2 https://popup.test/ "Popup"\n', results[1][1])

    def test_settlement_is_bounded_by_the_request_deadline(self) -> None:
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", object()))

        results = self.run_commands(
            driver,
            (("snapshot", "-i"), ("click", "@e1", "--timeout", "1s")),
        )

        self.assertEqual(0, results[1][0])
        ((_tab, quiet_ms, timeout_ms),) = driver.settle_calls
        self.assertGreater(quiet_ms, 0)
        self.assertLessEqual(timeout_ms, 500)

    def test_a_rerendered_element_is_found_again_and_acted_on_once(self) -> None:
        old, new, other = object(), object(), object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", old), button("Cancel", other))
        driver.stale_targets = {old}
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "-i"))
                driver.page_snapshot = snapshot(
                    button("Save", new), button("Cancel", other)
                )
                clicked = run_cli(root, ("click", "@e1"))
                refs = observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1")

        self.assertEqual(0, clicked.returncode, clicked.stderr)
        self.assertEqual(
            [("click", "tab-1", old), ("click", "tab-1", new)], driver.action_calls
        )
        self.assertIs(new, refs["@e1"])

    def test_an_ambiguous_rerender_fails_with_the_candidates_instead_of_guessing(
        self,
    ) -> None:
        old, first, second = object(), object(), object()
        driver = ScriptedClickDriver()
        driver.page_snapshot = snapshot(button("Save", old))
        driver.stale_targets = {old}
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "-i"))
                driver.page_snapshot = snapshot(
                    button("Save", first), button("Save", second)
                )
                clicked = run_cli(root, ("click", "@e1", "--json"))
                refs = observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1")

        error = json.loads(clicked.stdout)["error"]
        self.assertEqual("stale_ref", error["code"])
        self.assertIn('@e2 button "Save"; @e3 button "Save"', error["detail"])
        self.assertEqual([("click", "tab-1", old)], driver.action_calls)
        self.assertEqual({"@e2": first, "@e3": second}, refs)

    def test_a_ref_is_never_replayed_once_visible_input_may_have_started(self) -> None:
        old, new = object(), object()

        class LateStaleDriver(ScriptedClickDriver):
            async def click(
                self,
                tab_id: str,
                *,
                target: object,
                mark_visible_input: VisibleInputMarker,
                point: DriverPoint | None = None,
            ) -> None:
                self.action_calls.append(("click", tab_id, target))
                mark_visible_input()
                raise ProtocolError("stale_ref", "element is detached")

        driver = LateStaleDriver()
        driver.page_snapshot = snapshot(button("Save", old))
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "-i"))
                driver.page_snapshot = snapshot(button("Save", new))
                clicked = run_cli(root, ("click", "@e1", "--json"))

        self.assertEqual("stale_ref", json.loads(clicked.stdout)["error"]["code"])
        self.assertEqual([("click", "tab-1", old)], driver.action_calls)


if __name__ == "__main__":
    unittest.main()
