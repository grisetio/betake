from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any, cast
from unittest import mock


class _FallbackPlaywrightTimeoutError(Exception):
    pass


_PlaywrightTimeoutError: type[BaseException]
try:
    from playwright._impl._errors import TimeoutError as _ImportedPlaywrightTimeoutError
except ModuleNotFoundError:
    _PlaywrightTimeoutError = _FallbackPlaywrightTimeoutError
    _camoufox_playwright_available = False
else:
    _PlaywrightTimeoutError = _ImportedPlaywrightTimeoutError
    _camoufox_playwright_available = True

from live_web import camoufox_driver
from live_web.camoufox_driver import (
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxElement,
)
from live_web.deadlines import DeadlineExpired
from live_web.driver import (
    DiagnosticStage,
    DriverChildFrame,
    DriverFailureError,
    DriverRenderedText,
    DriverTextChunk,
    ElementInspectionKind,
    ElementWaitState,
    ObservationLookupKind,
    SanitizedCause,
)
from live_web.observation import (
    NAMED_REF_ROLES,
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    target_required,
)
from live_web.protocol import ProtocolError
from live_web.protocol.errors import (
    BROWSER_CRASHED,
    OBSERVATION_FAILED,
    STALE_REF,
    WAIT_TIMEOUT,
)
from tests.camoufox_fakes import ElementStub, FrameStub, LocatorStub, PageStub
from tests.playwright_fakes import (
    PlaywrightError,
    PlaywrightTargetClosedError,
    PlaywrightTimeoutError,
)


def node_of(part: ObservationNode | ObservationFrame) -> ObservationNode:
    assert isinstance(part, ObservationNode)
    return part


def child_nodes(
    part: ObservationNode | ObservationFrame,
) -> tuple[ObservationNode, ...]:
    return tuple(node_of(child) for child in node_of(part).children)


def target_of(
    item: ObservationNode | ObservationFrame | ObservationMatch,
) -> camoufox_driver._CamoufoxTarget:
    assert isinstance(item.target, camoufox_driver._CamoufoxTarget)
    return item.target


def element_of(
    item: ObservationNode | ObservationFrame | ObservationMatch,
) -> CamoufoxElement:
    return target_of(item).element


class FakeElement(ElementStub):
    def __init__(self) -> None:
        self.frame: FakeScope | None = None
        self.evaluate_result: object = None
        self.evaluate_failure: Exception | None = None
        self.connected_result: object = True
        self.identity_result: object | None = None
        self.frame_elements: list[CamoufoxElement] = []

    async def content_frame(self) -> FakeScope | None:
        return self.frame

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if self.evaluate_failure is not None:
            raise self.evaluate_failure
        if expression == "element => element.isConnected":
            return self.connected_result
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

    async def query_selector_all(self, selector: str) -> list[CamoufoxElement]:
        assert selector == "iframe, frame"
        return self.frame_elements


class UnreadableElement(FakeElement):
    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == "element => element.isConnected":
            return self.connected_result
        raise PlaywrightError("Protocol error: the page refused the read")


class FakeLocator(LocatorStub):
    def __init__(
        self,
        element: FakeElement | None = None,
        *,
        located: Sequence[FakeLocator] = (),
        timeout_error: type[BaseException] = TimeoutError,
        scope: FakeScope | None = None,
        selector: str = "",
    ) -> None:
        self.element = element
        self.located = tuple(located)
        self.timeout_error = timeout_error
        self.timeouts: list[float | None] = []
        self.scope = scope
        self.selector = selector

    async def all(self) -> Sequence[FakeLocator]:
        return self.located

    async def element_handles(self) -> list[CamoufoxElement]:
        return [
            located.element for located in self.located if located.element is not None
        ]

    async def aria_snapshot(
        self, *, timeout: float | None = None, depth: int | None = None
    ) -> str:
        assert self.scope is not None
        assert depth == 1
        self.scope.element_snapshot_calls.append(self.selector)
        text = self.scope.element_snapshots.get(self.selector.removeprefix("xpath="))
        if text is None:
            raise self.timeout_error("locator timed out")
        return text

    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> FakeLocator:
        assert self.scope is not None
        assert exact is True
        return self.scope.exact_role_locator(self.selector, role, name)

    async def element_handle(self, *, timeout: float | None = None) -> FakeElement:
        self.timeouts.append(timeout)
        if self.element is None:
            raise self.timeout_error("locator timed out")
        return self.element


class FakeScope(FrameStub):
    def __init__(self, *, timeout_error: type[BaseException] = TimeoutError) -> None:
        self.timeout_error = timeout_error
        self.refs: dict[str, FakeElement] = {}
        self.text_candidates: list[FakeElement] = []
        self.role_candidates: dict[str, list[FakeElement | None]] = {}
        self.label_candidates: list[FakeElement] = []
        self.body_locator = FakeLocator(timeout_error=timeout_error)
        self.element_paths: dict[int, str] = {}
        self.moved_paths: set[str] = set()
        self.element_snapshots: dict[str, str] = {}
        self.element_snapshot_calls: list[str] = []
        self.exact_roles: dict[tuple[str, str, str | None], list[FakeElement]] = {}
        self.owned = False

    def locator(self, selector: str) -> FakeLocator:
        if selector == "body":
            return self.body_locator
        return FakeLocator(
            self.refs.get(selector.removeprefix("aria-ref=")),
            timeout_error=self.timeout_error,
            scope=self,
            selector=selector,
        )

    def exact_role_locator(
        self, selector: str, role: str, name: str | None
    ) -> FakeLocator:
        return FakeLocator(
            located=[
                FakeLocator(element)
                for element in self.exact_roles.get((selector, role, name), [])
            ],
            scope=self,
        )

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        if expression == camoufox_driver._ELEMENT_PATHS_SCRIPT:
            assert isinstance(arg, list)
            return [self.element_paths.get(id(element)) for element in arg]
        if expression == camoufox_driver._ELEMENTS_AT_PATHS_SCRIPT:
            assert isinstance(arg, Mapping)
            return [
                path is not None
                and path not in self.moved_paths
                and self.element_paths.get(id(element)) == path
                for element, path in zip(arg["elements"], arg["paths"])
            ]
        assert expression == camoufox_driver._UNREFERENCED_CHOICES_SCRIPT
        assert isinstance(arg, Mapping)
        return [
            not self.owned and not any(element is known for known in arg["known"])
            for element in arg["found"]
        ]

    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> FakeLocator:
        if exact:
            return self.exact_role_locator("", role, name)
        return FakeLocator(
            located=[
                FakeLocator(element, timeout_error=self.timeout_error)
                for element in self.role_candidates.get(role, [])
            ],
            timeout_error=self.timeout_error,
        )

    def get_by_label(self, label: str) -> FakeLocator:
        return FakeLocator(
            located=[
                FakeLocator(element, timeout_error=self.timeout_error)
                for element in self.label_candidates
            ],
            timeout_error=self.timeout_error,
        )

    def get_by_text(self, text: object) -> FakeLocator:
        return FakeLocator(
            located=[
                FakeLocator(element, timeout_error=self.timeout_error)
                for element in self.text_candidates
            ],
            timeout_error=self.timeout_error,
        )


class FakePage(FakeScope, PageStub):
    def __init__(
        self,
        snapshot: str,
        *,
        url: str = "https://example.test/",
        timeout_error: type[BaseException] = TimeoutError,
    ) -> None:
        super().__init__(timeout_error=timeout_error)
        self.snapshot = snapshot
        self.url = url
        self.closed = False
        self.snapshot_failure: Exception | None = None

    def is_closed(self) -> bool:
        return self.closed

    async def aria_snapshot(self, *, mode: str, timeout: float | None = None) -> str:
        assert mode == "ai"
        if self.snapshot_failure is not None:
            raise self.snapshot_failure
        return self.snapshot

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        pass


class CamoufoxSnapshotParserTests(unittest.TestCase):
    def test_names_and_text_use_the_same_quoted_string_grammar(self) -> None:
        roots = camoufox_driver._parse_ai_snapshot(
            '- heading "line\\x20one\\n\\u00e9" [level=1]:\n'
            '  - text: "line\\x20two\\n\\u00e9"\n'
            '- paragraph: "quoted inline value"\n'
            '- paragraph: plain"quote\n'
            '- heading "line\u2028separator\u2029/regex/"'
        )

        self.assertEqual("line one\né", roots[0].name)
        self.assertEqual("line two\né", roots[0].children[0].value)
        self.assertEqual("quoted inline value", roots[1].value)
        self.assertEqual('plain"quote', roots[2].value)
        self.assertEqual("line\u2028separator\u2029/regex/", roots[3].name)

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
            '- link "Main" [ref=nav] [expanded]:\n'
            "  - /url: https://example.test/\n"
            '- heading "Title" [level=2]:\n'
            '  - text: "body"'
        )

        self.assertEqual(["link", "heading"], [entry.role for entry in roots])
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

        for snapshot in (
            '- button "Unmatched [ref=button]',
            '- heading "Unmatched',
            '- text: "Unmatched',
            '- paragraph: "a"b"',
            "- text",
            "- text:",
            "- text:\n  - text: child",
            '- button "Save" [ref=e1] garbage',
            '- button "Save" [ref=e1',
            '- button "Save" [wat=1]',
            "- /url: https://example.test/",
            "- link\n  - /url: https://example.test/",
            '- button\n  - text: "child"',
            "- document:\n  - text: body\n    - /url: https://example.test/",
            '- document:\n    - button "Skipped level"',
            '- document:\n   - button "Odd indentation"',
        ):
            with self.subTest(snapshot=snapshot):
                with self.assertRaises(DriverFailureError) as caught:
                    camoufox_driver._parse_ai_snapshot(snapshot)
                self.assertEqual(BROWSER_CRASHED, caught.exception.code)
                self.assertEqual(DiagnosticStage.PARSING, caught.exception.stage)
                self.assertIn(
                    caught.exception.cause,
                    {
                        SanitizedCause.INVALID_LINE_SHAPE,
                        SanitizedCause.ORPHAN_INDENTATION,
                    },
                )

    def test_named_ref_roles_have_one_shared_policy_source(self) -> None:
        self.assertIn("heading", NAMED_REF_ROLES)
        self.assertTrue(target_required("heading", "Title", False))
        self.assertFalse(target_required("paragraph", "Body", False))


class CamoufoxObservationDriverTests(unittest.IsolatedAsyncioTestCase):
    scoped_operations = ("wait", "read", "inspect")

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
            self.assertEqual("capture", operation)
            await driver.capture(tab_id, target=target)

    async def test_capture_returns_complete_neutral_parts_and_targetless_nodes(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            '  - heading "Before"\n'
            '  - button "Save" [ref=save]\n'
            '  - button "Observed only" [ref=missing]\n'
            "  - iframe [ref=child]:\n"
            '    - link "Child" [ref=child-link]\n'
            '  - heading "After"'
        )
        save = FakeElement()
        page.refs["save"] = save
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        self.assertEqual(1, len(observed.document.parts))
        root = observed.document.parts[0]
        assert isinstance(root, ObservationNode)
        self.assertEqual("document", root.role)
        self.assertEqual(
            ["heading", "button", "button", "iframe", "heading"],
            [
                part.role if isinstance(part, ObservationNode) else "iframe"
                for part in root.children
            ],
        )
        self.assertIs(save, element_of(root.children[1]))
        self.assertIsNone(root.children[2].target)
        self.assertEqual(ObservationFrame(None), root.children[3])

    async def test_capture_keeps_names_the_ai_snapshot_drops_from_content(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            "  - radio [checked] [ref=style]:\n"
            "    - paragraph [ref=style-label]: Style\n"
            "  - radio [ref=select]:\n"
            "    - paragraph [ref=select-label]: Select\n"
            "  - radio [ref=moved]:\n"
            "    - paragraph [ref=moved-label]: Moved\n"
            "  - radio [ref=unnamed]:\n"
            "    - link [ref=rim]\n"
            "  - radio [ref=leaf]"
        )
        elements = {
            ref: FakeElement() for ref in ("style", "select", "moved", "unnamed")
        }
        page.refs.update(elements, leaf=FakeElement())
        for ref, element in elements.items():
            page.element_paths[id(element)] = f"/*/*[2]/{ref}"
        page.element_snapshots.update(
            {
                "/*/*[2]/style": '- radio "Style • BLIS" [checked]:\n'
                "  - paragraph: Style",
                "/*/*[2]/select": '- button "Select"',
                "/*/*[2]/moved": '- radio "Moved"',
                "/*/*[2]/unnamed": "- radio:\n  - link",
            }
        )
        page.moved_paths.add("/*/*[2]/moved")
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        root = observed.document.parts[0]
        assert isinstance(root, ObservationNode)
        self.assertEqual(
            [
                ("radio", "Style • BLIS"),
                ("radio", None),
                ("radio", None),
                ("radio", None),
                ("radio", None),
            ],
            [(child.role, child.name) for child in child_nodes(root)],
        )
        self.assertEqual(
            [elements[ref] for ref in ("style", "select", "moved", "unnamed")],
            [element_of(child) for child in root.children[:4]],
        )
        self.assertEqual(
            sorted(f"xpath=/*/*[2]/{ref}" for ref in elements),
            sorted(page.element_snapshot_calls),
        )

    async def test_capture_targets_named_choices_the_ai_snapshot_leaves_unreferenced(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            "  - generic [ref=fees]:\n"
            '    - checkbox "Hot meal"\n'
            "    - text: Hot meal\n"
            "  - generic [ref=twins]:\n"
            '    - checkbox "Twin"\n'
            '    - checkbox "Twin"\n'
            "  - generic [ref=cleared]:\n"
            '    - checkbox "Cleared"\n'
            "    - checkbox [ref=named-by-content]:\n"
            "      - generic [ref=content]: Cleared\n"
            '  - radio "Propulsion"\n'
            '  - checkbox "Unmatched"'
        )
        meal = FakeElement()
        cleared = FakeElement()
        propulsion = FakeElement()
        page.refs["named-by-content"] = cleared
        page.exact_roles[("aria-ref=fees", "checkbox", "Hot meal")] = [meal]
        page.exact_roles[("aria-ref=twins", "checkbox", "Twin")] = [
            FakeElement(),
            FakeElement(),
        ]
        page.exact_roles[("aria-ref=cleared", "checkbox", "Cleared")] = [cleared]
        page.exact_roles[("", "radio", "Propulsion")] = [propulsion]
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        root = observed.document.parts[0]
        assert isinstance(root, ObservationNode)
        fees, twins, cleared_group, radio, unmatched = child_nodes(root)
        self.assertIs(meal, element_of(fees.children[0]))
        self.assertEqual("", target_of(fees.children[0]).ref)
        self.assertEqual([None, None], [child.target for child in twins.children])
        self.assertIsNone(cleared_group.children[0].target)
        self.assertIs(propulsion, element_of(radio))
        self.assertIsNone(unmatched.target)

        page.owned = True
        owned = await driver.capture(tab_id)
        self.assertIsNone(
            node_of(node_of(owned.document.parts[0]).children[0]).children[0].target
        )

    async def test_scoped_capture_does_not_search_outside_the_scope_for_choices(
        self,
    ) -> None:
        page = FakePage('- document:\n  - group [ref=fees]:\n    - checkbox "Meal"')
        group = FakeElement()
        page.refs["fees"] = group
        page.exact_roles[("", "checkbox", "Meal")] = [FakeElement()]
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(
            tab_id, target=camoufox_driver._CamoufoxTarget(group, "fees")
        )

        node = observed.document.parts[0]
        assert isinstance(node, ObservationNode)
        self.assertIsNone(node.children[0].target)

    async def test_role_find_matches_recovered_names_and_choice_targets(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            "  - radio [ref=select]:\n"
            "    - paragraph [ref=select-label]: Select\n"
            "  - radio [ref=style]:\n"
            "    - paragraph [ref=style-label]: Style\n"
            '  - radio "Propulsion"'
        )
        select = FakeElement()
        style = FakeElement()
        propulsion = FakeElement()
        page.refs.update(select=select, style=style)
        page.element_paths.update({id(select): "/select", id(style): "/style"})
        page.element_snapshots.update(
            {"/select": '- radio "Select"', "/style": '- radio "Style"'}
        )
        page.exact_roles[("", "radio", "Propulsion")] = [propulsion]
        page.role_candidates["radio"] = [select, propulsion]
        driver, tab_id = self.driver_with_page(page)

        named = await driver.find(
            tab_id, ObservationLookupKind.ROLE, "radio", name="select"
        )
        listed = await driver.find(tab_id, ObservationLookupKind.ROLE, "radio")

        self.assertEqual([("radio", "Select")], [(m.role, m.name) for m in named])
        self.assertIs(select, element_of(named[0]))
        self.assertEqual(
            ["Select", "Style", "Propulsion"], [match.name for match in listed]
        )
        self.assertIs(propulsion, element_of(listed[2]))
        self.assertIsNone(listed[1].target)

    async def test_capture_scoped_target_preserves_exact_retained_identity(
        self,
    ) -> None:
        page = FakePage('- document:\n  - button "Save" [ref=save]')
        retained = FakeElement()
        page.refs["save"] = retained
        driver, tab_id = self.driver_with_page(page)
        target = camoufox_driver._CamoufoxTarget(retained, "save")

        observed = await driver.capture(tab_id, target=target)

        self.assertEqual(1, len(observed.document.parts))
        node = observed.document.parts[0]
        assert isinstance(node, ObservationNode)
        self.assertEqual("button", node.role)
        self.assertIs(retained, element_of(node))

    async def test_capture_scoped_target_does_not_rebind_a_connected_replacement(
        self,
    ) -> None:
        page = FakePage('- document:\n  - button "Save" [ref=save]')
        replacement = FakeElement()
        page.refs["save"] = replacement
        driver, tab_id = self.driver_with_page(page)
        retained = FakeElement()
        target = camoufox_driver._CamoufoxTarget(retained, "save")

        observed = await driver.capture(tab_id, target=target)

        self.assertEqual((), observed.document.parts)
        self.assertTrue(retained.connected_result)

    async def test_capture_scoped_target_reports_only_proven_detachment(self) -> None:
        page = FakePage('- document:\n  - button "Save" [ref=save]')
        page.refs["save"] = FakeElement()
        driver, tab_id = self.driver_with_page(page)
        retained = FakeElement()
        retained.connected_result = False
        target = camoufox_driver._CamoufoxTarget(retained, "save")

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture(tab_id, target=target)

        self.assertEqual(
            ObservationAdapterFailure.TARGET_DETACHED, caught.exception.failure
        )

    async def test_scoped_target_liveness_uses_a_closed_probe(self) -> None:
        for snapshot, expected in (
            ("- document:", ObservationAdapterFailure.TARGET_DETACHED),
            (
                '- document:\n  - button "Save" [ref=save]',
                ObservationAdapterFailure.TRANSPORT,
            ),
        ):
            with self.subTest(expected=expected):
                page = FakePage(snapshot)
                page.refs["save"] = FakeElement()
                driver, tab_id = self.driver_with_page(page)
                retained = FakeElement()
                retained.evaluate_failure = RuntimeError("opaque engine failure")
                target = camoufox_driver._CamoufoxTarget(retained, "save")

                with self.assertRaises(ObservationAdapterError) as caught:
                    await driver.capture(tab_id, target=target)

                self.assertEqual(expected, caught.exception.failure)

    async def test_deep_accessibility_trees_convert_scope_and_find_iteratively(
        self,
    ) -> None:
        depth = 1101
        snapshot = "\n".join(
            [f"{'  ' * level}- generic:" for level in range(depth)]
            + [f'{"  " * depth}- button "Save" [ref=save]']
        )
        page = FakePage(snapshot)
        target = FakeElement()
        page.refs["save"] = target
        page.role_candidates["button"] = [target]
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)
        part = observed.document.parts[0]
        for _ in range(depth):
            assert isinstance(part, ObservationNode)
            part = part.children[0]
        assert isinstance(part, ObservationNode)
        self.assertEqual("button", part.role)

        scoped = await driver.capture(
            tab_id, target=camoufox_driver._CamoufoxTarget(target, "save")
        )
        self.assertEqual("button", node_of(scoped.document.parts[0]).role)
        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "button")
        self.assertEqual(1, len(matches))
        self.assertIs(target, element_of(matches[0]))

    async def test_builtin_locator_timeout_keeps_missing_exact_target_observed_only(
        self,
    ) -> None:
        page = FakePage('- document:\n  - button "Save" [ref=missing]')
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        node = observed.document.parts[0]
        assert isinstance(node, ObservationNode)
        self.assertIsNone(node.target)

    @unittest.skipUnless(
        _camoufox_playwright_available, "the pinned Playwright extra is not installed"
    )
    async def test_pinned_locator_timeout_keeps_missing_exact_target_observed_only(
        self,
    ) -> None:
        page = FakePage(
            '- document:\n  - button "Save" [ref=missing]',
            timeout_error=_PlaywrightTimeoutError,
        )
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        node = observed.document.parts[0]
        assert isinstance(node, ObservationNode)
        self.assertIsNone(node.target)

    async def test_builtin_locator_timeout_omits_unresolved_find_candidate(
        self,
    ) -> None:
        page = FakePage('- document:\n  - button "Save" [ref=save]')
        retained = FakeElement()
        page.refs["save"] = retained
        page.role_candidates["button"] = [None]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "button")

        self.assertEqual(("button", "Save"), (matches[0].role, matches[0].name))
        self.assertIsNone(matches[0].target)

    @unittest.skipUnless(
        _camoufox_playwright_available, "the pinned Playwright extra is not installed"
    )
    async def test_pinned_locator_timeout_omits_unresolved_find_candidate(self) -> None:
        page = FakePage(
            '- document:\n  - button "Save" [ref=save]',
            timeout_error=_PlaywrightTimeoutError,
        )
        retained = FakeElement()
        page.refs["save"] = retained
        page.role_candidates["button"] = [None]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "button")

        self.assertEqual(("button", "Save"), (matches[0].role, matches[0].name))
        self.assertIsNone(matches[0].target)

    async def test_capture_keeps_missing_frame_refs_unavailable(self) -> None:
        page = FakePage(
            '- document:\n  - iframe:\n    - link "Unavailable" [ref=child]'
        )
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        root = observed.document.parts[0]
        assert isinstance(root, ObservationNode)
        self.assertEqual((ObservationFrame(None),), root.children)

    async def test_missing_tab_is_a_closed_observation_failure(self) -> None:
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=Path(tempfile.gettempdir()) / "profile",
                browser_dir=Path(tempfile.gettempdir()) / "browser",
                identity_path=Path(tempfile.gettempdir()) / "identity.json",
                profile_authority_path=Path(tempfile.gettempdir())
                / "profile-authority.json",
            )
        )

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture("missing-tab")

        self.assertEqual(ObservationAdapterFailure.TRANSPORT, caught.exception.failure)
        self.assertNotIsInstance(caught.exception, ProtocolError)

    async def test_observation_adapter_translates_capture_failures(self) -> None:
        cases = (
            (
                RuntimeError("browser connection closed"),
                ObservationAdapterFailure.ACCESSIBILITY_CAPTURE,
            ),
            ("not an accessibility node", ObservationAdapterFailure.MALFORMED_CAPTURE),
            ('- button "Unmatched', ObservationAdapterFailure.MALFORMED_CAPTURE),
            ('- text: "Unmatched', ObservationAdapterFailure.MALFORMED_CAPTURE),
            ('- paragraph: "a"b"', ObservationAdapterFailure.MALFORMED_CAPTURE),
            ("- text", ObservationAdapterFailure.MALFORMED_CAPTURE),
            ("- text:", ObservationAdapterFailure.MALFORMED_CAPTURE),
            (
                '- button "Save" [ref=e1] garbage',
                ObservationAdapterFailure.MALFORMED_CAPTURE,
            ),
            ('- button "Save" [ref=e1', ObservationAdapterFailure.MALFORMED_CAPTURE),
            ('- button "Save" [wat=1]', ObservationAdapterFailure.MALFORMED_CAPTURE),
            (
                "- /url: https://example.test/",
                ObservationAdapterFailure.MALFORMED_CAPTURE,
            ),
            (
                "- link\n  - /url: https://example.test/",
                ObservationAdapterFailure.MALFORMED_CAPTURE,
            ),
            (
                '- document:\n   - button "Odd indentation"',
                ObservationAdapterFailure.MALFORMED_CAPTURE,
            ),
        )
        for snapshot_failure, expected in cases:
            with self.subTest(expected=expected):
                page = FakePage("- document:")
                if isinstance(snapshot_failure, str):
                    page.snapshot = snapshot_failure
                else:
                    page.snapshot_failure = snapshot_failure
                driver, tab_id = self.driver_with_page(page)

                with self.assertRaises(ObservationAdapterError) as caught:
                    await driver.capture(tab_id)

                self.assertEqual(expected, caught.exception.failure)
                self.assertNotIsInstance(caught.exception, ProtocolError)

    async def test_find_returns_ordered_exact_matches_and_targetless_role_entries(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            '  - button "Before" [ref=before]\n'
            '  - button "Observed only"\n'
            '  - button "After" [ref=after]'
        )
        before = FakeElement()
        after = FakeElement()
        page.refs.update(before=before, after=after)
        page.role_candidates["button"] = [after, before]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "button")

        self.assertEqual(
            ["Before", "Observed only", "After"], [match.name for match in matches]
        )
        self.assertIs(before, element_of(matches[0]))
        self.assertIsNone(matches[1].target)
        self.assertIs(after, element_of(matches[2]))

    async def test_named_role_find_without_a_match_returns_other_names_unresolved(
        self,
    ) -> None:
        page = FakePage(
            "- document:\n"
            '  - button "Theme Custom" [ref=custom]\n'
            '  - link "Theme" [ref=link]\n'
            '  - button "Publish" [ref=publish]'
        )
        custom = FakeElement()
        page.refs.update(custom=custom, link=FakeElement(), publish=FakeElement())
        page.role_candidates["button"] = [custom]
        driver, tab_id = self.driver_with_page(page)

        with mock.patch.object(page, "locator", wraps=page.locator) as located:
            missing = await driver.find(
                tab_id, ObservationLookupKind.ROLE, "button", name="Theme"
            )
        found = await driver.find(
            tab_id, ObservationLookupKind.ROLE, "button", name="theme custom"
        )

        self.assertEqual(
            [("button", "Theme Custom", None, True), ("button", "Publish", None, True)],
            [(m.role, m.name, m.target, m.name_mismatch) for m in missing],
        )
        located.assert_not_called()
        self.assertEqual(["Theme Custom"], [match.name for match in found])
        self.assertIs(custom, element_of(found[0]))
        self.assertFalse(found[0].name_mismatch)

    async def test_find_returns_targetless_resolved_ref_identity_mismatches(
        self,
    ) -> None:
        page = FakePage('- document:\n  - link "Docs" [ref=docs]')
        retained = FakeElement()
        replacement = FakeElement()
        page.refs["docs"] = retained
        page.role_candidates["link"] = [replacement]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "link")

        self.assertEqual(("link", "Docs"), (matches[0].role, matches[0].name))
        self.assertIsNone(matches[0].target)

    async def test_targetless_semantic_candidates_are_returned_when_observed(
        self,
    ) -> None:
        page = FakePage(
            '- document:\n  - textbox "Email"\n  - generic:\n    - text: "first item"'
        )
        driver, tab_id = self.driver_with_page(page)

        labeled = await driver.find(tab_id, ObservationLookupKind.LABEL, "Email")
        text = await driver.find(tab_id, ObservationLookupKind.TEXT, "first item")

        self.assertEqual(
            (("textbox", "Email"),), tuple((m.role, m.name) for m in labeled)
        )
        self.assertIsNone(labeled[0].target)
        self.assertEqual((("generic", None),), tuple((m.role, m.name) for m in text))
        self.assertIsNone(text[0].target)

    async def test_capture_distinguishes_deadline_and_transport_from_page_errors(
        self,
    ) -> None:
        page = FakePage("- document:")
        driver, tab_id = self.driver_with_page(page)

        page.snapshot_failure = PlaywrightTimeoutError("Timeout 30000ms exceeded")
        with self.assertRaises(DeadlineExpired):
            await driver.capture(tab_id)

        page.snapshot_failure = PlaywrightTargetClosedError("Target closed")
        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture(tab_id)
        self.assertEqual(ObservationAdapterFailure.TRANSPORT, caught.exception.failure)

        page.snapshot_failure = PlaywrightError("Protocol error: page is busy")
        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture(tab_id)
        self.assertEqual(
            ObservationAdapterFailure.ACCESSIBILITY_CAPTURE, caught.exception.failure
        )

    async def test_observation_adapter_translates_find_failures(self) -> None:
        page = FakePage("not an accessibility node")
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.find(tab_id, ObservationLookupKind.ROLE, "button")

        self.assertEqual(
            ObservationAdapterFailure.MALFORMED_CAPTURE, caught.exception.failure
        )
        self.assertNotIsInstance(caught.exception, ProtocolError)

    async def test_find_preserves_cross_frame_order(self) -> None:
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

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "link")

        self.assertEqual(
            ["Before", "Child", "After"], [match.name for match in matches]
        )
        self.assertIs(child, element_of(matches[1]))

    async def test_find_applies_limit_after_cross_frame_ordering(self) -> None:
        page = FakePage(
            "- document:\n"
            '  - link "Before" [ref=before]\n'
            '  - link "Observed only"\n'
            "  - iframe [ref=frame]:\n"
            "    - generic:\n"
            '      - link "Child one" [ref=child-one]\n'
            '      - link "Child two" [ref=child-two]\n'
            '  - link "After" [ref=after]'
        )
        before = FakeElement()
        child_one = FakeElement()
        child_two = FakeElement()
        after = FakeElement()
        frame_element = FakeElement()
        frame = FakeScope()
        frame_element.frame = frame
        page.refs.update(
            before=before,
            frame=frame_element,
            after=after,
        )
        frame.refs.update({"child-one": child_one, "child-two": child_two})
        page.role_candidates["link"] = [before, after]
        frame.role_candidates["link"] = [child_one, child_two]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "link", limit=3)

        self.assertEqual(
            ["Before", "Observed only", "Child one", "Child two"],
            [match.name for match in matches],
        )
        self.assertIsNone(matches[1].target)

    async def test_resolve_url_returns_exact_native_destination_or_null(self) -> None:
        page = FakePage("- document:")
        top_link = FakeElement()
        top_link.evaluate_result = "https://example.test/docs/next"
        frame_link = FakeElement()
        frame_link.evaluate_result = "https://example.test/frames/child"
        no_destination = FakeElement()
        no_destination.evaluate_result = None
        driver, tab_id = self.driver_with_page(page)

        self.assertEqual(
            "https://example.test/docs/next",
            await driver.resolve_url(
                tab_id, target=camoufox_driver._CamoufoxTarget(top_link, "top")
            ),
        )
        self.assertEqual(
            "https://example.test/frames/child",
            await driver.resolve_url(
                tab_id, target=camoufox_driver._CamoufoxTarget(frame_link, "frame")
            ),
        )
        self.assertIsNone(
            await driver.resolve_url(
                tab_id,
                target=camoufox_driver._CamoufoxTarget(
                    no_destination, "no-destination"
                ),
            )
        )

    async def test_resolve_url_does_not_rebind_a_replacement(self) -> None:
        page = FakePage('- document:\n  - link "Docs" [ref=docs]')
        replacement = FakeElement()
        replacement.evaluate_result = "https://example.test/replacement"
        page.refs["docs"] = replacement
        retained = FakeElement()
        retained.evaluate_result = "https://example.test/retained"
        driver, tab_id = self.driver_with_page(page)

        resolved = await driver.resolve_url(
            tab_id, target=camoufox_driver._CamoufoxTarget(retained, "docs")
        )

        self.assertEqual("https://example.test/retained", resolved)

    async def test_resolve_url_reports_detached_exact_target(self) -> None:
        page = FakePage("- document:")
        detached = FakeElement()
        detached.connected_result = False
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.resolve_url(
                tab_id, target=camoufox_driver._CamoufoxTarget(detached, "link")
            )

        self.assertEqual(
            ObservationAdapterFailure.TARGET_DETACHED, caught.exception.failure
        )

    async def test_find_rejects_invalid_identity_matrix_without_protocol_error(
        self,
    ) -> None:
        page = FakePage('- document:\n  - link "Docs" [ref=docs]')
        link = FakeElement()
        link.identity_result = [["engine detail"]]
        page.refs["docs"] = link
        page.role_candidates["link"] = [link]
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.find(tab_id, ObservationLookupKind.ROLE, "link")

        self.assertEqual(
            ObservationAdapterFailure.MALFORMED_CAPTURE, caught.exception.failure
        )
        self.assertNotIsInstance(caught.exception, ProtocolError)

    async def test_find_rejects_unknown_kind_without_protocol_error(self) -> None:
        driver, tab_id = self.driver_with_page(FakePage("- document:"))

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.find(tab_id, cast("ObservationLookupKind", "unknown"), "value")

        self.assertEqual(
            ObservationAdapterFailure.MALFORMED_CAPTURE, caught.exception.failure
        )
        self.assertNotIsInstance(caught.exception, ProtocolError)

    async def test_find_text_returns_a_generic_text_carrier(self) -> None:
        page = FakePage(
            '- document:\n  - generic [ref=carrier]:\n    - text: "frames ready"'
        )
        carrier = FakeElement()
        page.refs["carrier"] = carrier
        page.text_candidates = [carrier]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.TEXT, "frames ready")

        self.assertEqual(1, len(matches))
        self.assertEqual("generic", matches[0].role)
        self.assertIs(carrier, element_of(matches[0]))
        self.assertEqual("frames ready", matches[0].text)

    async def test_find_text_reads_text_from_children_in_order(self) -> None:
        page = FakePage(
            "- document:\n"
            "  - paragraph [ref=para]:\n"
            '    - text: "Ships in"\n'
            '    - link "two days" [ref=link]:\n'
            "      - /url: /shipping\n"
            "    - generic:\n"
            '      - text: "from Lyon"\n'
            '    - textbox "Note" [ref=note]: typed secret\n'
            '  - button "Save" [ref=save]'
        )
        paragraph = FakeElement()
        save = FakeElement()
        page.refs.update({"para": paragraph, "save": save})
        page.text_candidates = [paragraph, save]
        driver, tab_id = self.driver_with_page(page)

        matches = await driver.find(tab_id, ObservationLookupKind.TEXT, "in")
        roles = await driver.find(tab_id, ObservationLookupKind.ROLE, "button")

        self.assertEqual(
            [("paragraph", "Ships in two days from Lyon Note"), ("button", "Save")],
            [(match.role, match.text) for match in matches],
        )
        self.assertIsNone(roles[0].text)

    async def test_scoped_read_distinguishes_detachment_from_driver_failure(
        self,
    ) -> None:
        cases = (
            ("detached handle", "- document:", STALE_REF),
            (
                "detached handle",
                '- document:\n  - button "Save" [ref=target]',
                BROWSER_CRASHED,
            ),
        )
        for failure_detail, snapshot_text, expected_code in cases:
            with self.subTest(expected_code=expected_code):
                page = FakePage(snapshot_text)
                element = FakeElement()
                element.evaluate_failure = RuntimeError(failure_detail)
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "target")

                with self.assertRaises(ProtocolError) as caught:
                    await driver.read_rendered_text(tab_id, target=target)

                self.assertEqual(expected_code, caught.exception.code)
                self.assertNotIn(failure_detail, caught.exception.detail)

    async def test_all_scoped_observations_report_detached_targets(self) -> None:
        for operation in self.scoped_operations:
            with self.subTest(operation=operation):
                page = FakePage("- document:")
                element = FakeElement()
                element.evaluate_failure = RuntimeError("detached handle")
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "missing")

                with self.assertRaises(ProtocolError) as caught:
                    await self.run_scoped_observation(driver, tab_id, target, operation)

                self.assertEqual(STALE_REF, caught.exception.code)
                self.assertNotIn("detached handle", caught.exception.detail)

        page = FakePage("- document:")
        element = FakeElement()
        element.connected_result = False
        driver, tab_id = self.driver_with_page(page)
        target = camoufox_driver._CamoufoxTarget(element, "missing")
        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture(tab_id, target=target)
        self.assertEqual(
            ObservationAdapterFailure.TARGET_DETACHED, caught.exception.failure
        )

    async def test_all_scoped_observations_map_live_target_failures_to_browser_crashed(
        self,
    ) -> None:
        for operation in self.scoped_operations:
            with self.subTest(operation=operation):
                page = FakePage('- document:\n  - button "Save" [ref=target]')
                element = FakeElement()
                element.evaluate_failure = RuntimeError("transport failure")
                page.refs["target"] = element
                driver, tab_id = self.driver_with_page(page)
                target = camoufox_driver._CamoufoxTarget(element, "target")

                with self.assertRaises(DriverFailureError) as caught:
                    await self.run_scoped_observation(driver, tab_id, target, operation)

                self.assertEqual(BROWSER_CRASHED, caught.exception.code)
                self.assertNotIn("transport failure", caught.exception.detail)
                self.assertEqual(DiagnosticStage.TRANSPORT, caught.exception.stage)
                self.assertEqual(
                    SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                    caught.exception.cause,
                )

        page = FakePage('- document:\n  - button "Save" [ref=target]')
        page.snapshot_failure = RuntimeError("transport failure")
        element = FakeElement()
        page.refs["target"] = element
        driver, tab_id = self.driver_with_page(page)
        target = camoufox_driver._CamoufoxTarget(element, "target")
        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.capture(tab_id, target=target)
        self.assertEqual(
            ObservationAdapterFailure.ACCESSIBILITY_CAPTURE, caught.exception.failure
        )

    async def test_capture_preserves_noninteractive_nodes_for_the_neutral_engine(
        self,
    ) -> None:
        button = FakeElement()
        page = FakePage(
            "- generic:\n"
            '  - heading "Settings" [ref=heading] [level=2]\n'
            '  - button "Save" [ref=save]'
        )
        page.refs["save"] = button
        driver, tab_id = self.driver_with_page(page)

        observed = await driver.capture(tab_id)

        root = observed.document.parts[0]
        assert isinstance(root, ObservationNode)
        self.assertEqual(
            ["heading", "button"], [child.role for child in child_nodes(root)]
        )
        self.assertIs(button, element_of(root.children[1]))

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

        matches = await driver.find(tab_id, ObservationLookupKind.ROLE, "link")

        self.assertEqual(
            ["Before", "Child", "After"], [match.name for match in matches]
        )

    async def test_find_identity_matrix_failure_is_a_neutral_adapter_error(
        self,
    ) -> None:
        page = FakePage('- document:\n  - link "Docs" [ref=docs]')
        link = FakeElement()
        link.identity_result = [["engine detail"]]
        page.refs["docs"] = link
        page.role_candidates["link"] = [link]
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(ObservationAdapterError) as caught:
            await driver.find(tab_id, ObservationLookupKind.ROLE, "link")

        self.assertEqual(
            ObservationAdapterFailure.MALFORMED_CAPTURE, caught.exception.failure
        )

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

    async def test_text_wait_keeps_polling_the_document_that_replaced_the_one_read(
        self,
    ) -> None:
        page = FakePage("- document:")
        replaced = FakeElement()
        replaced.evaluate_failure = PlaywrightError(
            "Execution context was destroyed, most likely because of a navigation"
        )
        arrived = FakeElement()
        arrived.evaluate_result = [{"text": "arrived ready"}]
        page.body_locator.element = replaced
        driver, tab_id = self.driver_with_page(page)

        async def navigate(_delay: float) -> None:
            page.body_locator.element = arrived

        with mock.patch.object(asyncio, "sleep", side_effect=navigate) as sleep:
            await driver.wait_for_text(tab_id, "arrived ready", timeout_ms=100)
        sleep.assert_awaited_once_with(camoufox_driver._WAIT_POLL_SECONDS)

    async def test_text_wait_reports_a_failed_read_of_a_document_still_shown(
        self,
    ) -> None:
        page = FakePage("- document:")
        page.body_locator.element = UnreadableElement()
        driver, tab_id = self.driver_with_page(page)

        with self.assertRaises(DriverFailureError) as caught:
            await driver.wait_for_text(tab_id, "arrived ready", timeout_ms=100)

        self.assertEqual(OBSERVATION_FAILED, caught.exception.code)
        self.assertEqual(
            "rendered page text could not be read", caught.exception.detail
        )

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
