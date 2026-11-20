from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverPoint,
    DriverSnapshotDocument,
    ScrollDirection,
    VisibleInputMarker,
)
from betake.observation import ObservationEngine
from betake.protocol import ProtocolError
from betake.registry import REGISTRY, InputLane
from betake.uploads import UploadFile
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)


class ElementActionContractTests(unittest.TestCase):
    credential = "99" * 32

    def broker(
        self, root: Path, driver: FakeDriver, observations: ObservationEngine
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            observations=observations,
        )

    def test_actions_use_the_exact_minted_target_once_without_replacing_refs(
        self,
    ) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            photo = root / "photo.png"
            photo.write_bytes(b"png")
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(root, ("snapshot", "--json"))
                active_before = observations.active_refs("workspace-1", "tab-1")
                cases = (
                    (("click", "@e1"), ("click", "tab-1", target)),
                    (("hover", "@e1"), ("hover", "tab-1", target)),
                    (("check", "@e1"), ("check", "tab-1", target)),
                    (("uncheck", "@e1"), ("uncheck", "tab-1", target)),
                    (
                        ("fill", "@e1", "replacement"),
                        ("fill", "tab-1", target, "replacement"),
                    ),
                    (
                        ("type", "@e1", " appended"),
                        ("type", "tab-1", target, " appended"),
                    ),
                    (("press", "@e1", "Enter"), ("press", "tab-1", target, "Enter")),
                    (("press", "Escape"), ("press", "tab-1", None, "Escape")),
                    (
                        ("drag", "@e1", "@e1"),
                        ("drag", "tab-1", target, None, target, None, None),
                    ),
                    (
                        ("select", "@e1", "option-2"),
                        ("select", "tab-1", target, "option-2"),
                    ),
                    (
                        ("upload", "@e1", str(photo)),
                        ("upload", "tab-1", target, UploadFile("photo.png", b"png")),
                    ),
                    (
                        ("scroll", "@e1", "down", "125"),
                        ("scroll", "tab-1", target, ScrollDirection.DOWN, 125),
                    ),
                    (
                        ("scroll", "left", "250"),
                        ("scroll", "tab-1", None, ScrollDirection.LEFT, 250),
                    ),
                )
                self.assertEqual(
                    {
                        command.operation
                        for command in REGISTRY
                        if command.input_lane is InputLane.REQUIRED
                        and command.operation.startswith("page.")
                    },
                    {f"page.{arguments[0]}" for arguments, _ in cases},
                )
                expected_calls: list[tuple[object, ...]] = []
                for structured in (False, True):
                    for arguments, expected_call in cases:
                        with self.subTest(arguments=arguments, json=structured):
                            completed = run_cli(
                                root,
                                (*arguments, *(("--json",) if structured else ())),
                            )
                            self.assertEqual(0, completed.returncode)
                            self.assertEqual("", completed.stderr)
                            if structured:
                                output = json.loads(completed.stdout)
                                self.assertEqual("succeeded", output["status"])
                                self.assertEqual({"changed": False}, output["result"])
                            else:
                                self.assertEqual(
                                    "no interactive changes\n", completed.stdout
                                )
                            expected_calls.append(expected_call)
                            self.assertEqual(expected_calls, driver.action_calls)
                            self.assertEqual(
                                active_before,
                                observations.active_refs("workspace-1", "tab-1"),
                            )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(
            [("tab-1", None)] * (1 + 2 * len(expected_calls)), driver.capture_calls
        )

    def test_type_and_fill_report_the_value_a_date_or_time_field_took(self) -> None:
        dated, plain = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Start", target=dated, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "textbox", "Name", target=plain, interactive=True
                    ),
                )
            ),
        )
        driver.element_input_types = {dated: "date", plain: "text"}
        driver.element_values = {dated: "2026-11-02", plain: "Ada"}
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "--json"))
                for command, ref, expected in (
                    ("fill", "@e1", {"changed": False, "value": "2026-11-02"}),
                    ("type", "@e1", {"changed": False, "value": "2026-11-02"}),
                    ("fill", "@e2", {"changed": False}),
                    ("click", "@e1", {"changed": False}),
                ):
                    with self.subTest(command=command, ref=ref):
                        arguments = (command, ref)
                        if command != "click":
                            arguments = (*arguments, "2026-11-02")
                        output = json.loads(
                            run_cli(root, (*arguments, "--json")).stdout
                        )
                        self.assertEqual(expected, output["result"])

    def test_typing_into_a_field_that_took_focus_names_it_and_reports_its_value(
        self,
    ) -> None:
        replaced, replacement = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Start", target=replaced, interactive=True
                    ),
                    DriverAccessibilityNode(
                        "textbox", "Start date", target=replacement, interactive=True
                    ),
                )
            ),
        )
        driver.element_input_types = {replacement: "date"}
        driver.element_values = {replacement: "2026-11-02"}
        driver.typing_replacement = replacement
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "--json"))
                for command in ("fill", "type"):
                    with self.subTest(command=command):
                        output = json.loads(
                            run_cli(
                                root, (command, "@e1", "2026-11-02", "--json")
                            ).stdout
                        )
                        self.assertEqual(
                            {
                                "changed": False,
                                "value": "2026-11-02",
                                "replaced": True,
                                "typed_into": "@e2",
                            },
                            output["result"],
                        )
                self.assertIn(
                    "typed into @e2, the field the page gave focus to "
                    "in place of the ref\n",
                    run_cli(root, ("type", "@e1", "2026-11-02")).stdout,
                )

    def test_typing_into_a_field_that_took_focus_and_has_no_ref_still_says_so(
        self,
    ) -> None:
        replaced, replacement = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "textbox", "Start", target=replaced, interactive=True
                    ),
                )
            ),
        )
        driver.element_values = {replaced: "", replacement: "Psychiatre"}
        driver.typing_replacement = replacement
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                run_cli(root, ("snapshot", "--json"))
                for command in ("fill", "type"):
                    with self.subTest(command=command):
                        output = json.loads(
                            run_cli(
                                root, (command, "@e1", "Psychiatre", "--json")
                            ).stdout
                        )
                        self.assertEqual(
                            {"changed": False, "replaced": True},
                            output["result"],
                        )
                self.assertIn(
                    "typed into the field the page gave focus to in place of the ref; "
                    "it has no ref, run look to find it\n",
                    run_cli(root, ("type", "@e1", "Psychiatre")).stdout,
                )

    def test_raw_selectors_inline_locators_and_invalid_scrolls_fail_locally(
        self,
    ) -> None:
        invalid_commands = (
            ("click", "button.save"),
            ("hover", 'role=button[name="Save"]'),
            ("check", "#enabled"),
            ("uncheck", "input[name=enabled]"),
            ("fill", ".name", "replacement"),
            ("type", "xpath=//input", " appended"),
            ("press", "text=Save", "Enter"),
            ("select", "select[name=choice]", "option-2"),
            ("scroll", ".pane", "down", "125"),
            ("scroll", "sideways", "125"),
            ("scroll", "down", "0"),
            ("scroll", "down", "-1"),
            ("scroll", "down", "1.5"),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for arguments in invalid_commands:
                with self.subTest(arguments=arguments):
                    completed = run_cli(root, arguments)
                    self.assertEqual(2, completed.returncode)
                    self.assertEqual("", completed.stdout)
                    self.assertTrue(completed.stderr.startswith("betake: error: "))
            self.assertFalse((root / "broker.sock").exists())

    def test_well_formed_but_unminted_refs_never_reach_the_driver(self) -> None:
        commands = (
            ("click", "@e1"),
            ("hover", "@e1"),
            ("check", "@e1"),
            ("uncheck", "@e1"),
            ("fill", "@e1", "replacement"),
            ("type", "@e1", " appended"),
            ("press", "@e1", "Enter"),
            ("select", "@e1", "option-2"),
            ("scroll", "@e1", "down", "125"),
        )
        driver = FakeDriver()
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                for arguments in commands:
                    with self.subTest(arguments=arguments):
                        completed = run_cli(
                            root,
                            (*arguments, "--json"),
                        )
                        self.assertEqual(1, completed.returncode)
                        self.assertEqual("", completed.stderr)
                        output = json.loads(completed.stdout)
                        self.assertEqual("failed", output["status"])
                        self.assertEqual("not_found", output["error"]["code"])

        self.assertEqual([], driver.action_calls)

    def test_detached_target_failure_expires_the_ref_without_replaying(self) -> None:
        class DetachedActionDriver(FakeDriver):
            async def click(
                self,
                tab_id: str,
                *,
                target: object,
                mark_visible_input: VisibleInputMarker,
                point: DriverPoint | None = None,
            ) -> None:
                self.action_calls.append(("click", tab_id, target))
                raise ProtocolError("stale_ref", "target detached before input")

        target = object()
        driver = DetachedActionDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(root, ("snapshot", "--json"))
                first = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                )
                second = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                )

        self.assertEqual(0, observed.returncode)
        for failed in (first, second):
            self.assertEqual(1, failed.returncode)
            self.assertEqual("stale_ref", json.loads(failed.stdout)["error"]["code"])
        self.assertEqual({}, observations.active_refs("workspace-1", "tab-1"))
        self.assertEqual([("click", "tab-1", target)], driver.action_calls)

    def test_page_scroll_route_exhaustion_is_a_sanitized_driver_failure(self) -> None:
        class RouteExhaustedDriver(FakeDriver):
            async def scroll(
                self,
                tab_id: str,
                direction: ScrollDirection,
                pixels: int,
                *,
                target: object | None = None,
                mark_visible_input: VisibleInputMarker,
            ) -> None:
                self.action_calls.append(
                    ("scroll-route-exhausted", tab_id, target, direction, pixels)
                )
                raise RuntimeError(
                    "page has no visible point routed to the document scroller"
                )

        driver = RouteExhaustedDriver()
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                failed = run_cli(
                    root,
                    ("scroll", "down", "125", "--json"),
                )

        self.assertEqual(1, failed.returncode)
        self.assertEqual("", failed.stderr)
        output = json.loads(failed.stdout)
        self.assertEqual("failed", output["status"])
        self.assertEqual("browser_crashed", output["error"]["code"])
        self.assertEqual(
            "action failed before visible input started",
            output["error"]["detail"],
        )
        self.assertNotIn("document scroller", failed.stdout)
        self.assertEqual(
            [
                (
                    "scroll-route-exhausted",
                    "tab-1",
                    None,
                    ScrollDirection.DOWN,
                    125,
                )
            ],
            driver.action_calls,
        )

    def test_raw_driver_failure_is_typed_sanitized_and_not_replayed(self) -> None:
        class FailingActionDriver(FakeDriver):
            async def click(
                self,
                tab_id: str,
                *,
                target: object,
                mark_visible_input: VisibleInputMarker,
                point: DriverPoint | None = None,
            ) -> None:
                await super().click(
                    tab_id,
                    target=target,
                    mark_visible_input=mark_visible_input,
                )
                raise RuntimeError(
                    "locator('#private-selector') engine-handle-42 exploded"
                )

        target = object()
        driver = FailingActionDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=target, interactive=True
                    ),
                )
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(root, ("snapshot", "--json"))
                failed = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                )

        self.assertEqual(0, observed.returncode)
        self.assertEqual(1, failed.returncode)
        self.assertEqual("", failed.stderr)
        output = json.loads(failed.stdout)
        self.assertEqual("failed", output["status"])
        self.assertEqual("unknown_outcome", output["error"]["code"])
        self.assertEqual(
            "action outcome is unknown; inspect page state before continuing",
            output["error"]["detail"],
        )
        self.assertNotIn("private-selector", failed.stdout)
        self.assertNotIn("engine-handle-42", failed.stdout)
        self.assertNotIn("exploded", failed.stdout)
        self.assertEqual([("click", "tab-1", target)], driver.action_calls)


if __name__ == "__main__":
    unittest.main()
