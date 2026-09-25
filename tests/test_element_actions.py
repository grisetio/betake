from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    ScrollDirection,
    VisibleInputMarker,
)
from live_web.observation import ObservationEngine
from live_web.protocol import ProtocolError
from live_web.registry import REGISTRY, InputLane
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
    seed_credential_file,
)


class ElementActionContractTests(unittest.TestCase):
    credential = "99" * 32

    def broker(
        self, root: Path, driver: FakeDriver, observations: ObservationEngine
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="researcher",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            ),
            driver=driver,
            observations=observations,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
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
                    (
                        ("select", "@e1", "option-2"),
                        ("select", "tab-1", target, "option-2"),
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
                                credential_path=credential_path,
                            )
                            self.assertEqual(0, completed.returncode)
                            self.assertEqual("", completed.stderr)
                            if structured:
                                output = json.loads(completed.stdout)
                                self.assertEqual("succeeded", output["status"])
                                self.assertEqual({}, output["result"])
                            else:
                                self.assertEqual("", completed.stdout)
                            expected_calls.append(expected_call)
                            self.assertEqual(expected_calls, driver.action_calls)
                            self.assertEqual(
                                active_before,
                                observations.active_refs("workspace-1", "tab-1"),
                            )

        self.assertEqual(0, observed.returncode)
        self.assertEqual([("tab-1", None)], driver.capture_calls)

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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            for arguments in invalid_commands:
                with self.subTest(arguments=arguments):
                    completed = run_cli(
                        root, arguments, credential_path=credential_path
                    )
                    self.assertEqual(2, completed.returncode)
                    self.assertEqual("", completed.stdout)
                    self.assertTrue(completed.stderr.startswith("live-web: error: "))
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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations)):
                for arguments in commands:
                    with self.subTest(arguments=arguments):
                        completed = run_cli(
                            root,
                            (*arguments, "--json"),
                            credential_path=credential_path,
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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                first = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                    credential_path=credential_path,
                )
                second = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                    credential_path=credential_path,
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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations)):
                failed = run_cli(
                    root,
                    ("scroll", "down", "125", "--json"),
                    credential_path=credential_path,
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
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            with RunningBroker(self.broker(root, driver, observations)):
                observed = run_cli(
                    root, ("snapshot", "--json"), credential_path=credential_path
                )
                failed = run_cli(
                    root,
                    ("click", "@e1", "--json"),
                    credential_path=credential_path,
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
