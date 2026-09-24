"""Browser-free tests for Camoufox observation parsing and runtime policy."""

from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from pathlib import Path
from unittest import mock

from live_web import camoufox_driver
from live_web import snapshot as snapshot_module
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from live_web.driver import (
    NAMED_REF_ROLES,
    DiagnosticStage,
    DriverAccessibilityNode,
    DriverChildFrame,
    DriverFailureError,
    DriverRenderedText,
    DriverTextChunk,
    ElementInspectionKind,
    ElementWaitState,
    SanitizedCause,
)
from live_web.protocol import ProtocolError
from live_web.protocol.errors import BROWSER_CRASHED, STALE_REF, WAIT_TIMEOUT


class FakeElement:
    def __init__(self) -> None:
        self.frame: FakeScope | None = None
        self.evaluate_result: object = None
        self.evaluate_failure: Exception | None = None
        self.identity_result: object | None = None
        self.frame_elements: list[FakeElement] = []

    async def content_frame(self) -> FakeScope | None:
        return self.frame

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if self.evaluate_failure is not None:
            raise self.evaluate_failure
        if isinstance(arg, Mapping) and set(arg) == {"entries", "candidates"}:
            if self.identity_result is not None:
                return self.identity_result
            entries = arg["entries"]
            candidates = arg["candidates"]
            assert isinstance(entries, list)
            assert isinstance(candidates, list)
            return [
                [candidate is entry for candidate in candidates] for entry in entries
            ]
        return self.evaluate_result

    async def query_selector_all(self, selector: str) -> list[FakeElement]:
        assert selector == "iframe, frame"
        return self.frame_elements


class FakeLocator:
    def __init__(
        self,
        element: FakeElement | None = None,
        *,
        located: Sequence[FakeLocator] = (),
    ) -> None:
        self.element = element
        self.located = tuple(located)
        self.timeouts: list[float | None] = []

    async def all(self) -> Sequence[FakeLocator]:
        return self.located

    async def element_handle(self, *, timeout: float | None = None) -> FakeElement:
        self.timeouts.append(timeout)
        if self.element is None:
            raise RuntimeError("element missing")
        return self.element


class FakeScope:
    def __init__(self) -> None:
        self.refs: dict[str, FakeElement] = {}
        self.text_candidates: list[FakeElement] = []
        self.role_candidates: dict[str, list[FakeElement]] = {}
        self.label_candidates: list[FakeElement] = []
        self.body_locator = FakeLocator()

    def locator(self, selector: str) -> FakeLocator:
        if selector == "body":
            return self.body_locator
        return FakeLocator(self.refs.get(selector.removeprefix("aria-ref=")))

    def get_by_role(self, role: str, *, name: str | None = None) -> FakeLocator:
        return FakeLocator(
            located=[
                FakeLocator(element) for element in self.role_candidates.get(role, [])
            ]
        )

    def get_by_label(self, label: str) -> FakeLocator:
        return FakeLocator(
            located=[FakeLocator(element) for element in self.label_candidates]
        )

    def get_by_text(self, text: object) -> FakeLocator:
        return FakeLocator(
            located=[FakeLocator(element) for element in self.text_candidates]
        )


class FakePage(FakeScope):
    def __init__(self, snapshot: str, *, url: str = "https://example.test/") -> None:
        super().__init__()
        self.snapshot = snapshot
        self.url = url
        self.closed = False
        self.snapshot_failure: Exception | None = None

    def is_closed(self) -> bool:
        return self.closed

    async def aria_snapshot(self, *, mode: str) -> str:
        assert mode == "ai"
        if self.snapshot_failure is not None:
            raise self.snapshot_failure
        return self.snapshot

    def on(self, event: str, handler: object) -> None:
        pass


class CamoufoxSnapshotParserTests(unittest.TestCase):
    def test_names_and_text_use_the_same_quoted_string_grammar(self) -> None:
        roots = camoufox_driver._parse_ai_snapshot(
            '- heading "line\\x20one\\n\\u00e9" [level=1]\n'
            '  - text: "line\\x20two\\n\\u00e9"'
        )

        self.assertEqual("line one\né", roots[0].name)
        self.assertEqual("line two\né", roots[0].children[0].value)

        for line in (
            '- heading "bad\\q"',
            '- text: "bad\\q"',
            '- heading "bad\\x0"',
            '- text: "bad\\u000"',
        ):
            with self.subTest(line=line):
                with self.assertRaises(DriverFailureError) as caught:
                    camoufox_driver._parse_ai_snapshot(line)
                self.assertEqual(BROWSER_CRASHED, caught.exception.code)
                self.assertEqual(DiagnosticStage.PARSING, caught.exception.stage)
                self.assertEqual(
                    SanitizedCause.INVALID_STRING_ESCAPE, caught.exception.cause
                )

    def test_parser_preserves_structure_and_rejects_invalid_indentation(self) -> None:
        roots = camoufox_driver._parse_ai_snapshot(
            '- navigation "Main" [ref=nav] [expanded]:\n'
            "  - /url: https://example.test/\n"
            '- heading "Title" [level=2]\n'
            '  - text: "body"'
        )

        self.assertEqual(["navigation", "heading"], [entry.role for entry in roots])
        self.assertEqual(("expanded",), roots[0].states)
        self.assertEqual("body", roots[1].children[0].value)
        with self.assertRaises(DriverFailureError) as caught:
            camoufox_driver._parse_ai_snapshot('  - text: "orphan"')
        self.assertEqual(BROWSER_CRASHED, caught.exception.code)
        self.assertEqual(DiagnosticStage.PARSING, caught.exception.stage)
        self.assertEqual(SanitizedCause.ORPHAN_INDENTATION, caught.exception.cause)

        with self.assertRaises(DriverFailureError) as caught:
            camoufox_driver._parse_ai_snapshot("not an accessibility node")
        self.assertEqual(DiagnosticStage.PARSING, caught.exception.stage)
        self.assertEqual(SanitizedCause.INVALID_LINE_SHAPE, caught.exception.cause)

    def test_named_ref_roles_have_one_shared_policy_source(self) -> None:
        self.assertIs(NAMED_REF_ROLES, camoufox_driver.NAMED_REF_ROLES)
        self.assertIs(NAMED_REF_ROLES, snapshot_module.NAMED_REF_ROLES)


class CamoufoxObservationDriverTests(unittest.IsolatedAsyncioTestCase):
    scoped_operations = ("wait", "read", "inspect", "snapshot")

    def driver_with_page(self, page: FakePage) -> tuple[CamoufoxDriver, str]:
        root = Path(tempfile.gettempdir()) / "live-web-camoufox-observation-tests"
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                identity_path=root / "identity.json",
                profile_authority_path=root / "profile-authority.json",
            )
        )
        return driver, driver._register(page)

    async def run_scoped_observation(
        self,
        driver: CamoufoxDriver,
        tab_id: str,
        target: object,
        operation: str,
    ) -> None:
        if operation == "wait":
            await driver.wait_for_element(
                tab_id,
                target=target,
                state=ElementWaitState.VISIBLE,
                timeout_ms=10,
            )
        elif operation == "read":
            await driver.read_rendered_text(tab_id, target=target)
        elif operation == "inspect":
            await driver.inspect_element(
                tab_id,
                target=target,
                kind=ElementInspectionKind.VALUE,
            )
        else:
            self.assertEqual("snapshot", operation)
            await driver.snapshot(tab_id, interactive_only=False, target=target)

    async def test_find_text_returns_a_generic_text_carrier(self) -> None:
        page = FakePage(
            '- document:\n  - generic [ref=carrier]:\n    - text: "frames ready"'
        )
        carrier = FakeElement()
        page.refs["carrier"] = carrier
        page.text_candidates = [carrier]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find_by_text(tab_id, "frames ready")

        self.assertEqual(1, len(matches))
        self.assertEqual("generic", matches[0].role)
        self.assertIs(carrier, matches[0].target.element)

    async def test_scoped_read_distinguishes_detachment_from_driver_failure(
        self,
    ) -> None:
        engine_message = "Target page, context or browser has been closed"
        cases = (
            ("- document:", STALE_REF),
            ('- document:\n  - button "Save" [ref=target]', BROWSER_CRASHED),
        )
        for snapshot_text, expected_code in cases:
            with self.subTest(expected_code=expected_code):
                page = FakePage(snapshot_text)
                element = FakeElement()
                element.evaluate_failure = RuntimeError(engine_message)
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "target")

                with self.assertRaises(ProtocolError) as caught:
                    await driver.read_rendered_text(tab_id, target=target)

                self.assertEqual(expected_code, caught.exception.code)
                self.assertNotIn(engine_message, caught.exception.detail)

    async def test_all_scoped_observations_report_detached_targets(self) -> None:
        engine_message = "Element is not attached to the DOM"
        for operation in self.scoped_operations:
            with self.subTest(operation=operation):
                page = FakePage("- document:")
                element = FakeElement()
                element.evaluate_failure = RuntimeError(engine_message)
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "missing")

                with self.assertRaises(ProtocolError) as caught:
                    await self.run_scoped_observation(driver, tab_id, target, operation)

                self.assertEqual(STALE_REF, caught.exception.code)
                self.assertNotIn(engine_message, caught.exception.detail)

    async def test_all_scoped_observations_map_live_target_failures_to_browser_crashed(
        self,
    ) -> None:
        engine_message = "Juggler connection closed"
        for operation in self.scoped_operations:
            with self.subTest(operation=operation):
                page = FakePage('- document:\n  - button "Save" [ref=target]')
                element = FakeElement()
                element.evaluate_failure = RuntimeError(engine_message)
                page.refs["target"] = element
                if operation == "snapshot":
                    page.snapshot_failure = RuntimeError(engine_message)
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "target")

                with self.assertRaises(DriverFailureError) as caught:
                    await self.run_scoped_observation(driver, tab_id, target, operation)

                self.assertEqual(BROWSER_CRASHED, caught.exception.code)
                self.assertNotIn(engine_message, caught.exception.detail)
                expected_stage = (
                    DiagnosticStage.SNAPSHOT_CAPTURE
                    if operation == "snapshot"
                    else DiagnosticStage.TRANSPORT
                )
                self.assertEqual(expected_stage, caught.exception.stage)
                self.assertEqual(
                    SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                    caught.exception.cause,
                )

    async def test_frame_and_target_resolution_report_typed_diagnostics(self) -> None:
        cases = (
            (
                '- button "Save" [ref=missing]',
                DiagnosticStage.ELEMENT_REF_RESOLUTION,
                SanitizedCause.UNRESOLVED_TARGET,
            ),
            (
                '- iframe [ref=missing]:\n  - button "Child" [ref=child]',
                DiagnosticStage.FRAME_RESOLUTION,
                SanitizedCause.UNRESOLVED_FRAME,
            ),
            (
                '- iframe:\n  - button "Child" [ref=child]',
                DiagnosticStage.FRAME_RESOLUTION,
                SanitizedCause.MISSING_FRAME_REF,
            ),
        )
        for text, expected_stage, expected_cause in cases:
            with self.subTest(expected_cause=expected_cause):
                page = FakePage(text)
                converter = camoufox_driver._AiSnapshotConverter(
                    page, interactive_only=False
                )
                with self.assertRaises(DriverFailureError) as caught:
                    await converter.document_parts(
                        camoufox_driver._parse_ai_snapshot(text), page
                    )
                self.assertEqual(expected_stage, caught.exception.stage)
                self.assertEqual(expected_cause, caught.exception.cause)
                self.assertEqual(BROWSER_CRASHED, caught.exception.code)

    async def test_converter_filters_to_interactive_descendants(self) -> None:
        page = FakePage("")
        button = FakeElement()
        page.refs.update(heading=FakeElement(), save=button)
        roots = camoufox_driver._parse_ai_snapshot(
            "- generic:\n"
            '  - heading "Settings" [ref=heading] [level=2]\n'
            '  - button "Save" [ref=save]'
        )
        converter = camoufox_driver._AiSnapshotConverter(page, interactive_only=True)

        parts = await converter.document_parts(roots, page)

        self.assertEqual(1, len(parts))
        self.assertIsInstance(parts[0], DriverAccessibilityNode)
        self.assertEqual("button", parts[0].role)
        self.assertIs(button, parts[0].target.element)

    async def test_role_matches_keep_cross_frame_document_order(self) -> None:
        page = FakePage(
            "- document:\n"
            '  - link "Before" [ref=before]\n'
            "  - iframe [ref=frame]:\n"
            "    - generic:\n"
            '      - link "Child" [ref=child]\n'
            '  - link "After" [ref=after]'
        )
        before = FakeElement()
        child = FakeElement()
        after = FakeElement()
        frame_element = FakeElement()
        frame = FakeScope()
        frame_element.frame = frame
        page.refs.update(before=before, frame=frame_element, after=after)
        frame.refs["child"] = child
        page.role_candidates["link"] = [before, after]
        frame.role_candidates["link"] = [child]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find_by_role(tab_id, "link")

        self.assertEqual(
            ["Before", "Child", "After"], [match.name for match in matches]
        )

    async def test_invalid_lookup_identity_matrix_maps_to_browser_crashed(self) -> None:
        page = FakePage('- document:\n  - link "Docs" [ref=docs]')
        link = FakeElement()
        link.identity_result = [["engine detail"]]
        page.refs["docs"] = link
        page.role_candidates["link"] = [link]
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(ProtocolError) as caught:
            await driver.find_by_role(tab_id, "link")

        self.assertEqual(BROWSER_CRASHED, caught.exception.code)
        self.assertNotIn("engine detail", caught.exception.detail)

    async def test_url_wait_polls_and_expiry_uses_the_public_timeout(self) -> None:
        page = FakePage("- document:", url="https://example.test/before")
        driver, tab_id = self.driver_with_page(page)

        async def advance(_delay: float) -> None:
            page.url = "https://example.test/after"

        with mock.patch.object(asyncio, "sleep", side_effect=advance) as sleep:
            await driver.wait_for_url(
                tab_id, "https://example.test/after", timeout_ms=100
            )
        sleep.assert_awaited_once_with(camoufox_driver._WAIT_POLL_SECONDS)

        with self.assertRaises(ProtocolError) as caught:
            await driver.wait_for_url(tab_id, "*/missing", timeout_ms=0)
        self.assertEqual(WAIT_TIMEOUT, caught.exception.code)

    async def test_frame_body_lookup_uses_the_owned_timeout_constant(self) -> None:
        root = FakeElement()
        root.evaluate_result = [{"frame": 0}]
        frame_element = FakeElement()
        frame = FakeScope()
        frame_element.frame = frame
        root.frame_elements = [frame_element]
        frame_root = FakeElement()
        frame_root.evaluate_result = [{"text": "inside"}]
        frame.body_locator.element = frame_root
        driver, _ = self.driver_with_page(FakePage("- document:"))

        with mock.patch.object(camoufox_driver, "_FRAME_READY_TIMEOUT_MS", 321):
            rendered = await driver._read_rendered_root(root)

        self.assertEqual(
            (DriverChildFrame(DriverRenderedText((DriverTextChunk("inside"),))),),
            rendered.parts,
        )
        self.assertEqual([321], frame.body_locator.timeouts)
