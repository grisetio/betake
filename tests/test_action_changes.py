from __future__ import annotations

import unittest
from collections.abc import Sequence
from dataclasses import replace
from typing import cast

from betake.action_changes import ActionChangeReporter, Change, diff_elements
from betake.driver import (
    DriverBox,
    DriverDialog,
    DriverGeometry,
    DriverInertness,
    DriverModalCover,
    DriverPlacement,
    DriverPoint,
    DriverTab,
    ObservationLookupKind,
    SemanticDriver,
    VisibleInputMarker,
)
from betake.modals import ModalGuard
from betake.observation import (
    DescribedElement,
    ElementDescriptor,
    InMemoryObservationAdapter,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationEngine,
    ObservationEngineError,
    ObservationFrame,
    ObservationNode,
    ObservationPage,
    describe_page,
)
from betake.registry import CHANGE_REPORT_LIMITS
from betake.tab_state import TabState
from tests.broker_test_support import FakeDriver

WORKSPACE = "workspace-1"
TAB = "tab-1"


def button(name: str, target: object | None = None) -> ObservationNode:
    return ObservationNode("button", name, target=target or object(), interactive=True)


def page(*parts: ObservationNode | ObservationFrame, url: str = "https://a.test/"):
    return ObservationPage(
        url, ObservationDocument((ObservationNode("document", children=parts),))
    )


def placed(
    x: float,
    y: float,
    width: float = 100,
    height: float = 40,
    *,
    view: tuple[float, float] | None = None,
    within: tuple[float, float] = (0, 0),
) -> DriverPlacement:
    return DriverPlacement(
        DriverBox(x, y, width, height),
        DriverPoint(*(view or (x, y))),
        DriverPoint(*within),
    )


def described(role: str, name: str | None) -> DescribedElement:
    return DescribedElement(
        ElementDescriptor(role, name, (), True), object(), reportable=True
    )


def report_rows(report: dict[str, object], key: str) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", report[key])


def page_children(fixture: Fixture) -> tuple[ObservationNode | ObservationFrame, ...]:
    return cast("ObservationNode", fixture.adapter.page.document.parts[0]).children


class ScriptedDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.dialogs: list[DriverDialog] = []
        self.held: DriverDialog | None = None
        self.url = "https://a.test/"
        self.title = "Title"
        self.settle_calls: list[tuple[str, int, int]] = []
        self.on_settle: list[object] = []
        self.page_scroll = DriverPoint(0, 0)
        self.viewport = DriverPoint(1280, 720)
        self.placements: dict[object, DriverPlacement | None] = {}
        self.measured: list[int] = []
        self.cover: object | None = None
        self.inert = 0
        self.clicked: list[object] = []
        self.animated = True
        self.awaited: list[object] = []

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        cover = DriverModalCover(self.inert, escapable=False)
        if not dialogs:
            return DriverInertness(
                () if self.cover is None else (cover,),
                0 if self.cover is None else self.inert,
            )
        return DriverInertness(
            tuple(cover if item is self.cover else None for item in dialogs),
            0 if self.cover is None else self.inert,
        )

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return tuple(
            next((index for index, item in enumerate(known) if item is target), None)
            for target in found
        )

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        self.measured.append(len(targets))
        return DriverGeometry(
            self.page_scroll,
            tuple(self.placements.get(target) for target in targets),
            self.viewport,
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        self.clicked.append(target)
        self.cover = None

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        self.awaited.append(around)
        return self.animated

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        taken, self.dialogs = tuple(self.dialogs), []
        return taken

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        return self.held

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        self.settle_calls.append((tab_id, quiet_ms, timeout_ms))

    async def get_url(self, tab_id: str) -> str:
        return self.url

    async def get_title(self, tab_id: str) -> str:
        return self.title


class ScriptedTabs(TabState):
    def __init__(self, driver: SemanticDriver) -> None:
        super().__init__(
            driver, workspace_limit=1, on_tab_invalidated=lambda _owner, _tab: None
        )
        self.tabs = [DriverTab(TAB, "https://a.test/", "A")]

    async def list_workspace(
        self, workspace_id: str
    ) -> tuple[tuple[DriverTab, bool], ...]:
        return tuple((tab, index == 0) for index, tab in enumerate(self.tabs))


class FixedClock:
    def time(self) -> float:
        return 0.0

    async def sleep_until(self, deadline: float) -> None:
        return None


class Fixture:
    def __init__(self, initial: ObservationPage) -> None:
        self.adapter = InMemoryObservationAdapter(initial, tab_id=TAB)
        self.engine = ObservationEngine(self.adapter)
        self.driver = ScriptedDriver()
        self.tabs = ScriptedTabs(self.driver)
        self.modals = ModalGuard(
            self.driver,
            self.engine,
            FixedClock(),
        )
        self.reporter = ActionChangeReporter(
            self.driver,
            self.engine,
            self.tabs,
            modals=self.modals,
        )

    async def act(
        self,
        after: ObservationPage | None = None,
        *,
        subject: object | None = None,
        scroll: DriverPoint | None = None,
        placements: dict[object, DriverPlacement | None] | None = None,
        cover: object | None = None,
        gesture: bool = False,
        drag: bool = False,
        hover: bool = False,
        start: DriverPoint | None = None,
        travel: DriverPoint | None = None,
        scale: float = 1.0,
    ) -> dict[str, object]:
        modal = await self.modals.inspect(WORKSPACE, TAB)
        baseline = await self.reporter.begin(
            WORKSPACE, TAB, modal=modal, gesture=gesture or drag, drag=drag, hover=hover
        )
        baseline = replace(baseline, scale=scale, start=start, travel=travel)
        if subject is not None:
            baseline = await self.reporter.measure(baseline, "@e1", subject)
        if after is not None:
            self.adapter.set_page(TAB, after)
            self.driver.cover = cover
        if scroll is not None:
            self.driver.page_scroll = scroll
        self.driver.placements.update(placements or {})
        return await self.reporter.finish(baseline)


class DiffTests(unittest.TestCase):
    def shown(self, changes: Sequence[Change]) -> list[tuple[str, str | None, int]]:
        return [
            (c.element.descriptor.role, c.element.descriptor.name, c.among)
            for c in changes
        ]

    def test_appeared_and_disappeared_are_matched_by_role_and_name(self) -> None:
        before = [described("button", "Save"), described("link", "Next")]
        after = [described("button", "Save"), described("button", "Undo")]

        diff = diff_elements(before, after)

        self.assertEqual([("button", "Undo", 1)], self.shown(diff.appeared))
        self.assertEqual([("link", "Next", 1)], self.shown(diff.disappeared))

    def test_an_inserted_same_named_element_is_told_apart_by_identity(self) -> None:
        before = [described("button", "Edit"), described("button", "Edit")]
        inserted = described("button", "Edit")
        after = [inserted, *before]

        diff = diff_elements(before, after, {1: 0, 2: 1})

        self.assertEqual([inserted], [change.element for change in diff.appeared])
        self.assertEqual((), diff.disappeared)

    def test_a_removed_same_named_element_is_told_apart_by_identity(self) -> None:
        before = [described("button", "Add"), described("button", "Add")]

        diff = diff_elements(before, [before[1]], {0: 1})

        self.assertEqual([before[0]], [change.element for change in diff.disappeared])
        self.assertEqual(1, diff.disappeared[0].among)

    def test_same_named_elements_without_identity_say_how_many_it_could_be(
        self,
    ) -> None:
        before = [described("button", "Add")]
        after = [described("button", "Add"), described("button", "Add")]

        diff = diff_elements(before, after)

        self.assertEqual([("button", "Add", 2)], self.shown(diff.appeared))
        self.assertEqual((), diff.disappeared)
        self.assertEqual(
            [("button", "Add", 2)],
            self.shown(diff_elements(after, before).disappeared),
        )

    def test_an_element_that_loses_or_regains_its_name_is_still_itself(
        self,
    ) -> None:
        named = described("textbox", "Title")
        hidden = described("textbox", None)

        lost = diff_elements([named], [hidden], {0: 0})
        regained = diff_elements([hidden], [named], {0: 0})

        self.assertEqual(((), ()), (lost.appeared, lost.disappeared))
        self.assertEqual([named], [change.element for change in regained.appeared])
        self.assertTrue(regained.appeared[0].restored)
        self.assertEqual((), regained.disappeared)

    def test_identical_elements_are_told_apart_by_position(self) -> None:
        kept = replace(described("button", "Edit"), target=None)
        after = [replace(kept), replace(kept)]

        diff = diff_elements([kept], after, {0: 0})

        self.assertEqual(after[0], after[1])
        self.assertEqual(1, len(diff.appeared))
        self.assertIs(after[1], diff.appeared[0].element)

    def test_a_pair_outside_either_list_is_an_error(self) -> None:
        elements = [described("button", "Save")]

        for same in ({1: 0}, {0: 1}):
            with self.subTest(same=same), self.assertRaises(IndexError):
                diff_elements(elements, elements, same)

    def test_unreportable_elements_never_appear_in_a_diff(self) -> None:
        quiet = replace(described("heading", "Title"), reportable=False)

        diff = diff_elements([], [quiet])

        self.assertEqual((), diff.appeared)


class DescribePageTests(unittest.TestCase):
    def test_identical_siblings_are_not_unique_and_paths_follow_named_ancestors(
        self,
    ) -> None:
        elements = describe_page(
            page(
                ObservationNode(
                    "region",
                    "Cart",
                    target=object(),
                    children=(button("Remove"), button("Remove")),
                ),
                button("Checkout"),
            )
        )

        by_name = {
            (e.descriptor.name, e.descriptor.unique): e.descriptor.path
            for e in elements
            if e.reportable
        }
        self.assertEqual(
            {
                ("Remove", False): (("region", "Cart"),),
                ("Checkout", True): (),
            },
            by_name,
        )

    def test_frames_are_part_of_the_path(self) -> None:
        elements = describe_page(
            page(
                button("Top"),
                ObservationFrame(
                    ObservationDocument((button("Top"),)), target=object()
                ),
            )
        )

        self.assertEqual(
            [(), (("iframe", "0"),)],
            [e.descriptor.path for e in elements if e.reportable],
        )
        self.assertTrue(all(e.descriptor.unique for e in elements))

    def test_scoped_pages_never_claim_uniqueness(self) -> None:
        elements = describe_page(page(button("Only")), whole=False)

        self.assertFalse(any(e.descriptor.unique for e in elements))


class ReporterTests(unittest.IsolatedAsyncioTestCase):
    async def test_an_unchanged_page_reports_nothing_changed(self) -> None:
        fixture = Fixture(page(button("Save")))

        self.assertEqual({"changed": False}, await fixture.act())
        self.assertEqual(1, len(fixture.driver.settle_calls))
        self.assertEqual(
            (CHANGE_REPORT_LIMITS.quiet_ms,), fixture.driver.settle_calls[0][1:2]
        )

    async def test_a_page_scrolled_by_the_action_is_reported(self) -> None:
        fixture = Fixture(page(button("Save")))
        fixture.driver.page_scroll = DriverPoint(0, 100)

        self.assertEqual(
            {"changed": True, "scrolled": [0, 330]},
            await fixture.act(scroll=DriverPoint(0.4, 430)),
        )

    async def test_the_acted_on_element_reports_moving_and_resizing(self) -> None:
        tile = object()
        fixture = Fixture(page(button("Save")))
        fixture.driver.placements[tile] = placed(10, 20, 300, 150)

        self.assertEqual(
            {
                "changed": True,
                "moved": [{"ref": "@e1", "by": [0, 205]}],
                "resized": [{"ref": "@e1", "from": [300, 150], "to": [300, 300]}],
            },
            await fixture.act(
                subject=tile, placements={tile: placed(10.5, 225, 300, 300)}
            ),
        )

    async def test_moves_and_sizes_are_in_pixels_of_the_latest_look_image(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Save")))
        fixture.driver.placements[tile] = placed(10, 20, 360, 180)

        report = await fixture.act(
            subject=tile,
            scroll=DriverPoint(0, 90),
            placements={tile: placed(10, 470, 720, 180, view=(10, 380))},
            scale=1.125,
        )

        self.assertEqual(
            {
                "changed": True,
                "scrolled": [0, 90],
                "moved": [{"ref": "@e1", "by": [0, 400]}],
                "resized": [{"ref": "@e1", "from": [320, 160], "to": [640, 160]}],
                "zoom": 0.89,
            },
            report,
        )

    async def test_a_scroll_alone_names_no_image_zoom(self) -> None:
        fixture = Fixture(page(button("Save")))

        self.assertEqual(
            {"changed": True, "scrolled": [0, 90]},
            await fixture.act(scroll=DriverPoint(0, 90), scale=1.125),
        )

    async def test_geometry_within_tolerance_or_lost_reports_nothing(self) -> None:
        tile = object()
        fixture = Fixture(page(button("Save")))
        fixture.driver.placements[tile] = placed(10, 20, 300, 150)

        self.assertEqual(
            {"changed": False},
            await fixture.act(
                subject=tile,
                scroll=DriverPoint(1, 1),
                placements={tile: placed(11, 21, 301, 151)},
            ),
        )
        fixture.driver.placements[tile] = placed(10, 20, 300, 150)
        self.assertEqual(
            {"changed": False},
            await fixture.act(subject=tile, placements={tile: None}),
        )

    async def test_refs_of_the_latest_observation_report_moves_and_resizes(
        self,
    ) -> None:
        tile, other, still = object(), object(), object()
        fixture = Fixture(
            page(button("Tile", tile), button("Other", other), button("Still", still))
        )
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {tile: placed(0, 0, 200, 100), other: placed(0, 300), still: placed(0, 600)}
        )

        report = await fixture.act(
            placements={tile: placed(0, 0, 400, 100), other: placed(0, 400)}
        )

        self.assertEqual(
            {
                "changed": True,
                "moved": [{"ref": "@e2", "by": [0, 100]}],
                "resized": [{"ref": "@e1", "from": [200, 100], "to": [400, 100]}],
            },
            report,
        )
        self.assertEqual([3, 3], fixture.driver.measured)

    async def test_an_already_tracked_subject_costs_no_extra_measurement(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Tile", tile)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[tile] = placed(0, 0)

        report = await fixture.act(subject=tile, placements={tile: placed(30, 0)})

        self.assertEqual(
            {"changed": True, "moved": [{"ref": "@e1", "by": [30, 0]}]}, report
        )
        self.assertEqual([1, 1], fixture.driver.measured)

    async def test_a_scrolled_area_is_reported_once_and_its_refs_did_not_move(
        self,
    ) -> None:
        first, second = object(), object()
        fixture = Fixture(page(button("First", first), button("Second", second)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {first: placed(0, 100), second: placed(0, 200)}
        )

        report = await fixture.act(
            placements={
                first: placed(0, 100, view=(0, -20), within=(0, 120)),
                second: placed(0, 200, view=(0, 80), within=(0, 120)),
            }
        )

        self.assertEqual(
            {"changed": True, "scrolled_within": [{"ref": "@e1", "by": [0, 120]}]},
            report,
        )

    async def test_a_ref_pinned_in_view_while_the_page_scrolls_did_not_move(
        self,
    ) -> None:
        header, body = object(), object()
        fixture = Fixture(page(button("Header", header), button("Body", body)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {header: placed(0, 0), body: placed(0, 500, view=(0, 500))}
        )

        report = await fixture.act(
            scroll=DriverPoint(0, 330),
            placements={
                header: placed(0, 330, view=(0, 0)),
                body: placed(0, 300, view=(0, -30)),
            },
        )

        self.assertEqual(
            {
                "changed": True,
                "scrolled": [0, 330],
                "moved": [{"ref": "@e2", "by": [0, -200]}],
            },
            report,
        )

    async def test_geometry_held_behind_a_dialog_is_reported_once_it_is_answered(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Tile", tile)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[tile] = placed(0, 0)
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.driver.page_scroll = DriverPoint(0, 200)
        fixture.driver.placements[tile] = placed(30, 0, view=(30, -200))
        fixture.driver.held = DriverDialog("confirm", "Keep the move?")

        held = await fixture.reporter.finish(baseline)
        fixture.driver.held = None
        answered = await fixture.reporter.finish(baseline)

        self.assertEqual(
            {
                "changed": True,
                "dialog": {"kind": "confirm", "message": "Keep the move?"},
            },
            held,
        )
        self.assertEqual(
            {
                "changed": True,
                "scrolled": [0, 200],
                "moved": [{"ref": "@e1", "by": [30, 0]}],
            },
            answered,
        )

    async def test_geometry_rows_and_tracked_refs_are_bounded(self) -> None:
        rows = CHANGE_REPORT_LIMITS.max_geometry_rows
        tracked = CHANGE_REPORT_LIMITS.max_tracked_refs
        targets = [object() for _ in range(tracked + 5)]
        fixture = Fixture(
            page(*(button(f"Tile {index}", t) for index, t in enumerate(targets)))
        )
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {target: placed(0, index * 50) for index, target in enumerate(targets)}
        )

        report = await fixture.act(
            placements={
                target: placed(0, index * 50 + 40)
                for index, target in enumerate(targets)
            }
        )

        self.assertEqual(rows, len(report_rows(report, "moved")))
        self.assertEqual(tracked - rows, report["more_moved"])
        self.assertEqual([tracked, tracked], fixture.driver.measured)

    async def test_refs_a_later_page_look_did_not_show_are_never_listed(
        self,
    ) -> None:
        hidden, shown = object(), object()
        fixture = Fixture(page(button("Hidden", hidden), button("Shown", shown)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        survey = await fixture.engine.survey(WORKSPACE, TAB)
        fixture.engine.attach(
            WORKSPACE,
            TAB,
            survey.token,
            [survey.elements[1]],
            {0: "@e2"},
            supersede=True,
        )
        fixture.driver.placements.update({hidden: placed(0, 0), shown: placed(0, 100)})
        kept = page_children(fixture)[1]

        report = await fixture.act(
            page(kept), placements={hidden: placed(0, 50), shown: placed(0, 100)}
        )

        self.assertEqual(
            {"changed": True, "disappeared": [{"role": "button", "name": "Hidden"}]},
            report,
        )
        self.assertEqual({"@e2": shown}, fixture.engine.current_refs(WORKSPACE, TAB))

    async def test_new_controls_arrive_with_refs_that_resolve(self) -> None:
        fresh = object()
        fixture = Fixture(page(button("Open")))
        await fixture.engine.snapshot(WORKSPACE, TAB)

        report = await fixture.act(page(button("Open"), button("Confirm", fresh)))

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e2", "role": "button", "name": "Confirm"}],
            },
            report,
        )
        self.assertIs(fresh, fixture.engine.resolve(WORKSPACE, TAB, "@e2"))
        self.assertIsNotNone(fixture.engine.resolve(WORKSPACE, TAB, "@e1"))

    async def test_removed_controls_report_their_old_refs_and_expire_them(self) -> None:
        fixture = Fixture(page(button("Next"), button("Save")))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        kept = page_children(fixture)[1]

        report = await fixture.act(page(kept))

        self.assertEqual(
            {
                "changed": True,
                "disappeared": [{"ref": "@e1", "role": "button", "name": "Next"}],
            },
            report,
        )
        with self.assertRaises(ObservationEngineError) as caught:
            fixture.engine.resolve(WORKSPACE, TAB, "@e1")
        self.assertEqual("stale_ref", caught.exception.code.value)
        self.assertIsNotNone(fixture.engine.resolve(WORKSPACE, TAB, "@e2"))

    async def test_a_removed_duplicate_claims_only_its_own_ref(self) -> None:
        fixture = Fixture(page(button("Add"), button("Add")))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        second = page_children(fixture)[1]

        report = await fixture.act(page(second))

        self.assertEqual(
            {
                "changed": True,
                "disappeared": [{"ref": "@e1", "role": "button", "name": "Add"}],
            },
            report,
        )
        self.assertIsNotNone(fixture.engine.resolve(WORKSPACE, TAB, "@e2"))
        with self.assertRaises(ObservationEngineError):
            fixture.engine.resolve(WORKSPACE, TAB, "@e1")

    async def test_a_control_inserted_before_same_named_ones_gets_the_ref(
        self,
    ) -> None:
        fixture = Fixture(page(button("Edit"), button("Edit")))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        existing = page_children(fixture)
        inserted = object()

        report = await fixture.act(page(button("Edit", inserted), *existing))

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e3", "role": "button", "name": "Edit"}],
            },
            report,
        )
        self.assertIs(inserted, fixture.engine.resolve(WORKSPACE, TAB, "@e3"))

    async def test_an_unidentified_same_named_control_is_listed_without_a_ref(
        self,
    ) -> None:
        fixture = Fixture(page(button("Edit"), button("Edit")))
        await fixture.engine.snapshot(WORKSPACE, TAB)

        report = await fixture.act(page(*(button("Edit") for _ in range(3))))

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"role": "button", "name": "Edit", "among": 3}],
            },
            report,
        )

    async def test_listings_are_bounded_and_say_how_many_more(self) -> None:
        limit = CHANGE_REPORT_LIMITS.max_elements
        extra = [button(f"Item {index}") for index in range(limit + 5)]
        fixture = Fixture(page(button("Open")))

        report = await fixture.act(page(button("Open"), *extra))

        self.assertEqual(limit, len(report_rows(report, "appeared")))
        self.assertEqual(5, report["more_appeared"])
        self.assertEqual(limit, len(fixture.engine.active_refs(WORKSPACE, TAB)))

    async def test_long_names_are_clipped(self) -> None:
        fixture = Fixture(page(button("Open")))

        report = await fixture.act(page(button("Open"), button("x" * 500)))

        name = cast("str", report_rows(report, "appeared")[0]["name"])
        self.assertEqual(CHANGE_REPORT_LIMITS.max_text_chars, len(name))

    async def test_a_new_document_reports_the_navigation_instead_of_a_diff(
        self,
    ) -> None:
        fixture = Fixture(page(button("Next")))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.adapter.set_page(TAB, page(button("Other"), url="https://a.test/2"))
        fixture.engine.invalidate_tab_id(TAB)
        fixture.driver.url = "https://a.test/2"
        fixture.driver.title = "Second"

        report = await fixture.reporter.finish(baseline)

        self.assertEqual(
            {
                "changed": True,
                "navigated": {"url": "https://a.test/2", "title": "Second"},
            },
            report,
        )

    async def test_dialogs_and_new_tabs_are_reported(self) -> None:
        fixture = Fixture(page(button("Open")))
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.driver.dialogs.append(DriverDialog("confirm", "Delete it?"))
        fixture.tabs.tabs.append(DriverTab("tab-2", "about:blank", ""))
        fixture.driver.url = "https://popup.test/"
        fixture.driver.title = "Popup"

        report = await fixture.reporter.finish(baseline)

        self.assertEqual(
            {
                "changed": True,
                "dialogs": [{"kind": "confirm", "message": "Delete it?"}],
                "new_tabs": [
                    {"tab_id": "tab-2", "url": "https://popup.test/", "title": "Popup"}
                ],
            },
            report,
        )

    async def test_dialogs_from_before_the_action_are_discarded(self) -> None:
        fixture = Fixture(page(button("Open")))
        fixture.driver.dialogs.append(DriverDialog("alert", "old"))

        self.assertEqual({"changed": False}, await fixture.act())

    async def test_a_file_chooser_the_action_opened_is_reported_unanswered(
        self,
    ) -> None:
        fixture = Fixture(page(button("Upload")))
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.driver.unanswered_file_choosers.add(TAB)

        report = await fixture.reporter.finish(baseline)

        self.assertEqual({"changed": True, "file_chooser": "unanswered"}, report)

    async def test_a_file_chooser_from_before_the_action_is_discarded(self) -> None:
        fixture = Fixture(page(button("Upload")))
        fixture.driver.unanswered_file_choosers.add(TAB)

        self.assertEqual({"changed": False}, await fixture.act())

    async def test_outside_requests_the_action_caused_are_reported_refused(
        self,
    ) -> None:
        fixture = Fixture(page(button("Contact")))
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.driver.external_apps[TAB] = ("mailto", "tel")
        fixture.driver.prints.add(TAB)

        report = await fixture.reporter.finish(baseline)

        self.assertEqual(
            {
                "changed": True,
                "external_apps": [
                    {"scheme": "mailto", "opened": False},
                    {"scheme": "tel", "opened": False},
                ],
                "print": "cancelled",
            },
            report,
        )

    async def test_outside_requests_from_before_the_action_are_discarded(
        self,
    ) -> None:
        fixture = Fixture(page(button("Contact")))
        fixture.driver.external_apps[TAB] = ("mailto",)
        fixture.driver.prints.add(TAB)

        self.assertEqual({"changed": False}, await fixture.act())

    async def test_an_unobservable_page_says_so_without_failing(self) -> None:
        fixture = Fixture(page(button("Open")))
        baseline = await fixture.reporter.begin(WORKSPACE, TAB)
        fixture.adapter.capture_failure = (
            ObservationAdapterFailure.ACCESSIBILITY_CAPTURE
        )

        report = await fixture.reporter.finish(baseline)

        self.assertEqual({"changed": False, "observed": False}, report)

    async def test_a_dialog_role_appearing_is_reported_without_a_ref(self) -> None:
        fixture = Fixture(page(button("Open")))
        modal = ObservationNode("dialog", "Confirm delete", children=(button("Yes"),))

        report = await fixture.act(page(button("Open"), modal))

        roles = [
            (row["role"], row.get("ref")) for row in report_rows(report, "appeared")
        ]
        self.assertEqual([("dialog", None), ("button", "@e1")], roles)

    async def test_controls_a_frame_replaced_under_the_same_names_are_counted(
        self,
    ) -> None:
        verify = button("Verify")
        fixture = Fixture(
            page(
                button("Outer"),
                ObservationFrame(ObservationDocument((button("Skip"),)), object()),
                ObservationFrame(
                    ObservationDocument((button("Tile"), button("Tile"), verify)),
                    object(),
                ),
            )
        )
        outer, skip = page_children(fixture)[:2]

        report = await fixture.act(
            page(
                outer,
                skip,
                ObservationFrame(
                    ObservationDocument((button("Tile"), button("Tile"), verify)),
                    object(),
                ),
            )
        )

        self.assertEqual(
            {"changed": True, "replaced": [{"frame": 2, "controls": 2}]}, report
        )

    async def test_controls_rerendered_outside_frames_are_not_counted(self) -> None:
        fixture = Fixture(page(button("Save")))

        self.assertEqual({"changed": False}, await fixture.act(page(button("Save"))))


def hidden(placement: DriverPlacement) -> DriverPlacement:
    return replace(placement, shown=False)


class HoverSurroundingsTests(unittest.IsolatedAsyncioTestCase):
    def tiles(
        self, *toolbar: ObservationNode, elsewhere: tuple[ObservationNode, ...] = ()
    ) -> ObservationPage:
        return page(
            ObservationNode("article", "Quote", target=self.tile),
            *toolbar,
            *elsewhere,
        )

    async def hover(
        self,
        before: ObservationPage,
        after: ObservationPage,
        placements: dict[object, DriverPlacement | None],
        moved: dict[object, DriverPlacement | None] | None = None,
    ) -> tuple[Fixture, dict[str, object]]:
        fixture = Fixture(before)
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update({self.tile: placed(0, 200, 300, 80)})
        fixture.driver.placements.update(placements)
        report = await fixture.act(
            after, subject=self.tile, hover=True, placements=moved
        )
        return fixture, report

    def setUp(self) -> None:
        self.tile = object()

    async def test_controls_revealed_over_the_hovered_element_get_refs(
        self,
    ) -> None:
        delete, edit = object(), object()
        toolbar = (button("Delete", delete), button("Edit widget", edit))
        fixture, report = await self.hover(
            self.tiles(*toolbar),
            self.tiles(*toolbar),
            {delete: hidden(placed(0, 170)), edit: hidden(placed(100, 170))},
            {delete: placed(0, 170), edit: placed(100, 170)},
        )

        self.assertEqual(
            {
                "changed": True,
                "appeared": [
                    {"ref": "@e2", "role": "button", "name": "Delete"},
                    {"ref": "@e3", "role": "button", "name": "Edit widget"},
                ],
            },
            report,
        )
        self.assertEqual([self.tile], fixture.driver.awaited)

    async def test_a_toolbar_remounted_onto_the_hovered_element_appears(
        self,
    ) -> None:
        old, new = object(), object()
        fixture, report = await self.hover(
            self.tiles(elsewhere=(button("Edit widget", old),)),
            self.tiles(button("Edit widget", new)),
            {old: placed(0, 20), new: placed(0, 170)},
        )

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e3", "role": "button", "name": "Edit widget"}],
            },
            report,
        )
        self.assertIs(new, fixture.engine.resolve(WORKSPACE, TAB, "@e3"))

    async def test_a_control_rerendered_in_place_is_not_reported(self) -> None:
        old, new = object(), object()
        _, report = await self.hover(
            self.tiles(button("Edit widget", old)),
            self.tiles(button("Edit widget", new)),
            {old: placed(0, 170), new: placed(0, 170)},
        )

        self.assertEqual({"changed": False}, report)

    async def test_controls_moved_onto_the_hovered_element_are_named(self) -> None:
        delete, edit = object(), object()
        toolbar = (button("Delete", delete), button("Edit widget", edit))
        _, report = await self.hover(
            self.tiles(*toolbar),
            self.tiles(*toolbar),
            {delete: placed(0, 20), edit: placed(100, 20)},
            {delete: placed(0, 170), edit: placed(100, 170)},
        )

        self.assertEqual(
            {
                "changed": True,
                "moved": [
                    {
                        "ref": "@e2",
                        "by": [0, 150],
                        "role": "button",
                        "name": "Delete",
                        "onto": "@e1",
                    },
                    {
                        "ref": "@e3",
                        "by": [0, 150],
                        "role": "button",
                        "name": "Edit widget",
                        "onto": "@e1",
                    },
                ],
            },
            report,
        )

    async def test_a_new_control_is_told_apart_from_same_named_ones_by_place(
        self,
    ) -> None:
        edit = object()
        unaddressed = ObservationNode("button", "Edit widget", interactive=True)
        _, report = await self.hover(
            self.tiles(elsewhere=(unaddressed,)),
            self.tiles(button("Edit widget", edit), elsewhere=(unaddressed,)),
            {edit: placed(0, 170)},
        )

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e2", "role": "button", "name": "Edit widget"}],
            },
            report,
        )

    async def test_controls_already_shown_around_it_or_far_away_are_quiet(
        self,
    ) -> None:
        near, far = object(), object()
        controls = (button("Edit widget", near), button("Far", far))
        _, report = await self.hover(
            self.tiles(*controls),
            self.tiles(*controls),
            {near: placed(0, 170), far: hidden(placed(0, 600))},
            {far: placed(0, 600)},
        )

        self.assertEqual({"changed": False}, report)

    async def test_a_hover_whose_surroundings_kept_animating_says_so(self) -> None:
        fixture = Fixture(self.tiles())
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[self.tile] = placed(0, 200, 300, 80)
        fixture.driver.animated = False

        self.assertEqual(
            {"changed": False, "unobserved_near": "@e1"},
            await fixture.act(subject=self.tile, hover=True),
        )

    async def test_other_actions_neither_wait_nor_look_around(self) -> None:
        fixture = Fixture(self.tiles())
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[self.tile] = placed(0, 200, 300, 80)

        self.assertEqual({"changed": False}, await fixture.act(subject=self.tile))
        self.assertEqual([], fixture.driver.awaited)
        self.assertEqual([1, 1], fixture.driver.measured)


class ModalReportTests(unittest.IsolatedAsyncioTestCase):
    def covered_page(self, dialog: ObservationNode) -> ObservationPage:
        return page(
            ObservationNode("button", interactive=True),
            ObservationNode("button", interactive=True),
            dialog,
        )

    def promotion(self) -> ObservationNode:
        return ObservationNode(
            "dialog",
            target=object(),
            children=(
                ObservationNode("heading", "Join our Discord", target=object()),
                button("Close"),
            ),
        )

    async def test_a_modal_the_action_opens_is_reported_once_and_kept(self) -> None:
        fixture = Fixture(page(button("Home"), button("Add Widget")))
        fixture.driver.inert = 2
        dialog = self.promotion()

        report = await fixture.act(self.covered_page(dialog), cover=dialog.target)

        self.assertNotIn("disappeared", report)
        appeared = report["appeared"]
        assert isinstance(appeared, list)
        self.assertEqual(
            [("dialog", None), ("button", "Close")],
            [(row["role"], row.get("name")) for row in appeared],
        )
        close = appeared[1]["ref"]
        self.assertEqual(
            {"role": "dialog", "name": "Join our Discord", "inert": 2, "close": close},
            report["modal"],
        )
        self.assertNotIn("no_effect", report)
        check = await fixture.modals.before(WORKSPACE, TAB)
        self.assertIsNotNone(check.open)
        self.assertEqual((), check.dismissed)

    def sheet(self, name: str | None, *controls: ObservationNode) -> ObservationNode:
        return ObservationNode("dialog", name, target=object(), children=controls)

    async def check_sheet_over_sheet(self, *, rerendered: bool) -> None:
        projects = self.sheet("Projects", button("Edit project"), button("Save"))
        fixture = Fixture(page(projects))
        fixture.driver.cover = projects.target
        await fixture.engine.snapshot(WORKSPACE, TAB)
        beneath = (
            self.sheet("Projects", button("Edit project"), button("Save"))
            if rerendered
            else ObservationNode(
                "dialog",
                target=projects.target,
                children=tuple(
                    ObservationNode("button", target=child.target, interactive=True)
                    for child in projects.children
                    if isinstance(child, ObservationNode)
                ),
            )
        )
        save = button("Save")
        project = self.sheet(
            "Project",
            ObservationNode("textbox", "Title", target=object(), interactive=True),
            button("Cancel"),
            save,
        )

        report = await fixture.act(page(beneath, project), cover=project.target)

        appeared = report["appeared"]
        assert isinstance(appeared, list)
        self.assertEqual(
            [
                ("dialog", "Project"),
                ("textbox", "Title"),
                ("button", "Cancel"),
                ("button", "Save"),
            ],
            [(row["role"], row["name"]) for row in appeared],
        )
        self.assertNotIn("disappeared", report)
        self.assertTrue(all("among" not in row for row in appeared))
        self.assertIs(
            save.target, fixture.engine.resolve(WORKSPACE, TAB, appeared[3]["ref"])
        )

    async def test_a_sheet_over_a_rerendered_sheet_lists_its_own_controls(
        self,
    ) -> None:
        await self.check_sheet_over_sheet(rerendered=True)

    async def test_a_sheet_over_a_sheet_that_lost_its_names_lists_its_own_controls(
        self,
    ) -> None:
        await self.check_sheet_over_sheet(rerendered=False)

    async def test_a_sheet_closing_onto_a_hidden_sheet_lists_only_its_new_controls(
        self,
    ) -> None:
        edit, save = button("Edit project"), button("Save")
        projects = self.sheet("Projects", edit, save)
        fixture = Fixture(page(projects))
        fixture.driver.cover = projects.target
        await fixture.engine.snapshot(WORKSPACE, TAB)
        project = self.sheet("Project", button("Cancel"))
        await fixture.act(page(project), cover=project.target)
        archive = button("Archive")
        returned = ObservationNode(
            "dialog",
            "Projects",
            target=projects.target,
            children=(edit, save, archive),
        )

        report = await fixture.act(page(returned), cover=projects.target)

        self.assertEqual(
            {
                "role": "dialog",
                "name": "Project",
                "onto": {"role": "dialog", "name": "Projects"},
            },
            report["modal_closed"],
        )
        self.assertEqual(
            [{"ref": "@e6", "role": "button", "name": "Archive"}], report["appeared"]
        )
        self.assertEqual("Projects", cast("dict[str, object]", report["modal"])["name"])
        for ref, target in (("@e2", edit.target), ("@e3", save.target)):
            self.assertIs(target, fixture.engine.resolve(WORKSPACE, TAB, ref))

    async def test_a_gesture_a_promotion_interrupts_says_it_had_no_effect(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Home"), button("Add Widget")))
        fixture.driver.inert = 2
        fixture.driver.placements[tile] = placed(10, 20)
        dialog = self.promotion()

        report = await fixture.act(
            self.covered_page(dialog), subject=tile, cover=dialog.target, gesture=True
        )

        self.assertIs(True, report["no_effect"])
        self.assertEqual(
            "Join our Discord", cast("dict[str, object]", report["modal"])["name"]
        )
        check = await fixture.modals.before(WORKSPACE, TAB)
        self.assertEqual(
            ["Join our Discord"], [modal.name for modal in check.dismissed]
        )
        self.assertIsNone(check.open)

    async def test_a_gesture_that_moved_something_keeps_the_modal_it_opened(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Home"), button("Add Widget")))
        fixture.driver.inert = 2
        fixture.driver.placements[tile] = placed(10, 20)
        dialog = self.promotion()

        report = await fixture.act(
            self.covered_page(dialog),
            subject=tile,
            placements={tile: placed(10, 160)},
            cover=dialog.target,
            gesture=True,
        )

        self.assertEqual([{"ref": "@e1", "by": [0, 140]}], report["moved"])
        self.assertNotIn("no_effect", report)
        check = await fixture.modals.before(WORKSPACE, TAB)
        self.assertIsNotNone(check.open)
        self.assertEqual([], fixture.driver.clicked)

    async def test_a_gesture_that_lost_its_subject_is_not_called_ineffective(
        self,
    ) -> None:
        tile = object()
        fixture = Fixture(page(button("Home"), button("Add Widget")))
        fixture.driver.inert = 2
        fixture.driver.placements[tile] = placed(10, 20)
        dialog = self.promotion()

        report = await fixture.act(
            self.covered_page(dialog),
            subject=tile,
            placements={tile: None},
            cover=dialog.target,
            gesture=True,
        )

        self.assertNotIn("no_effect", report)
        check = await fixture.modals.before(WORKSPACE, TAB)
        self.assertIsNotNone(check.open)

    async def test_a_drag_that_moved_nothing_says_it_had_no_effect(self) -> None:
        tile = object()
        fixture = Fixture(page(button("Home")))
        fixture.driver.placements[tile] = placed(10, 20)

        report = await fixture.act(
            page(button("Home"), button("Edit")), subject=tile, drag=True
        )

        self.assertIs(True, report["no_effect"])
        self.assertEqual(
            [{"ref": "@e1", "role": "button", "name": "Edit"}], report["appeared"]
        )
        self.assertNotIn("partly_in_view", report)

    async def test_a_drag_reports_any_move_that_shows_in_the_look(self) -> None:
        tile = object()
        fixture = Fixture(page(button("Home")))
        fixture.driver.placements[tile] = placed(300, 200, 160, 90)

        nudged = await fixture.act(
            subject=tile,
            drag=True,
            placements={tile: placed(301, 200, 161, 90)},
            scale=1.125,
        )
        unseen = await fixture.act(
            subject=tile,
            drag=True,
            placements={tile: placed(301.4, 200, 161, 90)},
            scale=1.125,
        )
        clicked = await fixture.act(
            subject=tile, placements={tile: placed(302.4, 200, 162, 90)}, scale=1.125
        )

        self.assertEqual(
            {
                "changed": True,
                "moved": [{"ref": "@e1", "by": [1, 0]}],
                "resized": [{"ref": "@e1", "from": [142, 80], "to": [143, 80]}],
                "zoom": 0.89,
            },
            nudged,
        )
        self.assertEqual({"changed": False, "no_effect": True}, unseen)
        self.assertEqual({"changed": False}, clicked)

    async def test_a_held_step_names_parts_that_moved_out_of_step_with_the_pointer(
        self,
    ) -> None:
        handle, tile, label, drifted = object(), object(), object(), object()
        fixture = Fixture(
            page(
                button("Handle", handle),
                button("Tile", tile),
                button("Label", label),
                button("Drifted", drifted),
            )
        )
        await fixture.engine.snapshot(WORKSPACE, TAB)
        before = {
            handle: placed(100, 400),
            tile: placed(100, 100),
            label: placed(100, 500),
            drifted: placed(100, 600),
        }
        fixture.driver.placements.update(before)

        held = await fixture.act(
            drag=True,
            start=DriverPoint(110, 410),
            travel=DriverPoint(120, 0),
            placements={
                handle: placed(220, 400),
                tile: placed(227.2, 100),
                label: placed(221, 500),
                drifted: placed(227.2, 620),
            },
            scale=1.125,
        )
        fixture.driver.placements.update(before)
        dropped = await fixture.act(
            drag=True,
            start=DriverPoint(110, 410),
            placements={handle: placed(220, 400), tile: placed(227.2, 100)},
            scale=1.125,
        )

        self.assertEqual(
            [
                {
                    "ref": "@e2",
                    "by": [113, 0],
                    "pointer": [107, 0],
                    "times": 1.06,
                    "correct_by": [-6, 0],
                }
            ],
            held["out_of_step"],
        )
        self.assertEqual(
            ["@e1", "@e2", "@e3", "@e4"],
            [row["ref"] for row in report_rows(held, "moved")],
        )
        self.assertNotIn("out_of_step", dropped)

    async def test_a_part_that_lags_far_behind_a_long_step_is_out_of_step(
        self,
    ) -> None:
        handle, piece = object(), object()
        fixture = Fixture(page(button("Handle", handle), button("Piece", piece)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {handle: placed(0, 400), piece: placed(0, 100)}
        )

        report = await fixture.act(
            drag=True,
            travel=DriverPoint(160, 40),
            placements={handle: placed(160, 440), piece: placed(152, 138)},
        )

        self.assertEqual(
            [
                {
                    "ref": "@e2",
                    "by": [152, 38],
                    "pointer": [160, 40],
                    "times": 0.95,
                    "correct_by": [8, 2],
                }
            ],
            report["out_of_step"],
        )

    async def test_a_drag_that_set_a_slider_is_not_called_ineffective(self) -> None:
        volume = object()
        fixture = Fixture(
            page(ObservationNode("slider", "Volume", target=volume, interactive=True))
        )
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[volume] = placed(10, 20)

        report = await fixture.act(subject=volume, drag=True)

        self.assertEqual({"changed": False}, report)

    async def test_a_point_drag_from_a_partly_visible_tile_says_so(self) -> None:
        tile, toolbar = object(), object()
        fixture = Fixture(page(button("Tile", tile), button("Toolbar", toolbar)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements.update(
            {tile: placed(20, 640, 300, 160), toolbar: placed(30, 650, 60, 20)}
        )

        on_tile = await fixture.act(drag=True, start=DriverPoint(200, 712))
        on_toolbar = await fixture.act(drag=True, start=DriverPoint(40, 660))
        elsewhere = await fixture.act(drag=True, start=DriverPoint(900, 100))

        self.assertEqual(
            {"changed": False, "no_effect": True, "partly_in_view": "@e1"}, on_tile
        )
        self.assertEqual({"changed": False, "no_effect": True}, on_toolbar)
        self.assertEqual({"changed": False, "no_effect": True}, elsewhere)

    async def test_a_drag_that_moved_its_tile_names_no_partial_view(self) -> None:
        tile = object()
        fixture = Fixture(page(button("Tile", tile)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.placements[tile] = placed(20, 640, 300, 160)

        report = await fixture.act(
            drag=True,
            start=DriverPoint(200, 712),
            placements={tile: placed(20, 400, 300, 160)},
        )

        self.assertEqual(
            {"changed": True, "moved": [{"ref": "@e1", "by": [0, -240]}]}, report
        )

    async def test_a_modal_the_action_closes_reports_the_controls_it_covered(
        self,
    ) -> None:
        dialog = self.promotion()
        fixture = Fixture(self.covered_page(dialog))
        fixture.driver.cover = dialog.target
        fixture.driver.inert = 2

        report = await fixture.act(page(button("Home"), button("Add Widget")))

        self.assertEqual(
            {"role": "dialog", "name": "Join our Discord"}, report["modal_closed"]
        )
        self.assertNotIn("modal", report)
        self.assertEqual(
            [("button", "Home"), ("button", "Add Widget")],
            [(row["role"], row["name"]) for row in report_rows(report, "appeared")],
        )
        self.assertEqual(
            [("dialog", None), ("button", "Close")],
            [
                (row["role"], row.get("name"))
                for row in report_rows(report, "disappeared")
            ],
        )


class HiddenControlTests(unittest.IsolatedAsyncioTestCase):
    def editor(
        self, dialog: object, controls: dict[str, object], *, hidden: bool = False
    ) -> ObservationNode:
        return ObservationNode(
            "dialog",
            target=dialog,
            children=(
                ObservationNode("heading", "Experience", target=object()),
                *(
                    ObservationNode(
                        "textbox" if name != "Save" else "button",
                        None if hidden else name,
                        target=target,
                        interactive=True,
                    )
                    for name, target in controls.items()
                ),
            ),
        )

    def listbox(self) -> ObservationNode:
        return ObservationNode(
            "listbox",
            target=object(),
            interactive=True,
            children=(button("Full-time"), button("Freelance")),
        )

    async def test_a_popup_inside_a_dialog_keeps_the_dialog_and_its_refs(
        self,
    ) -> None:
        dialog = object()
        controls = {"Title": object(), "Company": object(), "Save": object()}
        fixture = Fixture(page(self.editor(dialog, controls)))
        fixture.driver.cover = dialog
        fixture.driver.inert = 2
        await fixture.engine.snapshot(WORKSPACE, TAB)
        refs = dict(fixture.engine.current_refs(WORKSPACE, TAB))
        listbox = self.listbox()

        opened = await fixture.act(
            page(self.editor(dialog, controls, hidden=True), listbox)
        )
        fixture.driver.cover = dialog
        chosen = await fixture.act(page(self.editor(dialog, controls)), cover=dialog)

        self.assertEqual(
            [("listbox", None), ("button", "Full-time"), ("button", "Freelance")],
            [(row["role"], row["name"]) for row in report_rows(opened, "appeared")],
        )
        self.assertNotIn("disappeared", opened)
        self.assertNotIn("modal_closed", opened)
        self.assertNotIn("appeared", chosen)
        self.assertNotIn("modal_closed", chosen)
        self.assertEqual(
            [("listbox", None), ("button", "Full-time"), ("button", "Freelance")],
            [(row["role"], row["name"]) for row in report_rows(chosen, "disappeared")],
        )
        for ref, target in refs.items():
            self.assertIs(target, fixture.engine.resolve(WORKSPACE, TAB, ref))

    async def test_a_restored_control_without_a_ref_is_listed_with_one(
        self,
    ) -> None:
        save = object()
        fixture = Fixture(
            page(button("Open"), self.editor(object(), {"Save": save}, hidden=True))
        )

        report = await fixture.act(
            page(button("Open"), self.editor(object(), {"Save": save}))
        )

        self.assertEqual(
            [{"ref": "@e1", "role": "button", "name": "Save"}], report["appeared"]
        )
        self.assertIs(save, fixture.engine.resolve(WORKSPACE, TAB, "@e1"))

    async def test_a_renamed_control_keeps_its_ref_under_the_new_name(self) -> None:
        follow = object()
        fixture = Fixture(page(button("Follow", follow)))
        await fixture.engine.snapshot(WORKSPACE, TAB)

        report = await fixture.act(page(button("Following", follow)))

        self.assertEqual(
            {
                "changed": True,
                "appeared": [{"ref": "@e1", "role": "button", "name": "Following"}],
                "disappeared": [{"role": "button", "name": "Follow"}],
            },
            report,
        )
        self.assertIs(follow, fixture.engine.resolve(WORKSPACE, TAB, "@e1"))

    async def test_controls_a_closed_modal_covered_return_with_their_refs(
        self,
    ) -> None:
        home, add = object(), object()
        fixture = Fixture(page(button("Home", home), button("Add Widget", add)))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        fixture.driver.inert = 2
        dialog = ObservationNode(
            "dialog",
            target=object(),
            children=(
                ObservationNode("heading", "Join", target=object()),
                button("Close"),
            ),
        )
        await fixture.act(page(dialog), cover=dialog.target)

        report = await fixture.act(
            page(button("Home", home), button("Add Widget", add))
        )

        self.assertEqual({"role": "dialog", "name": "Join"}, report["modal_closed"])
        self.assertEqual(
            [
                {"ref": "@e1", "role": "button", "name": "Home"},
                {"ref": "@e2", "role": "button", "name": "Add Widget"},
            ],
            report["appeared"],
        )


class ReplacementTests(unittest.IsolatedAsyncioTestCase):
    async def published(self, *parts: ObservationNode) -> tuple[Fixture, object]:
        fixture = Fixture(page(*parts))
        await fixture.engine.snapshot(WORKSPACE, TAB)
        return fixture, fixture.engine.resolve(WORKSPACE, TAB, "@e1")

    async def test_a_unique_rerendered_element_is_found_and_the_ref_follows_it(
        self,
    ) -> None:
        fixture, old = await self.published(button("Save"), button("Cancel"))
        new = object()
        fixture.adapter.replace_target(old, new)

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", old, listing_limit=5
        )

        self.assertIs(new, replacement.target)
        self.assertIs(new, fixture.engine.resolve(WORKSPACE, TAB, "@e1"))

    async def test_an_element_that_was_not_unique_is_never_guessed(self) -> None:
        fixture, old = await self.published(button("Add"), button("Add"))
        new = object()
        fixture.adapter.replace_target(old, new)

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", old, listing_limit=5
        )

        self.assertIsNone(replacement.target)

    async def test_several_candidates_fail_with_those_candidates_listed(self) -> None:
        fixture, old = await self.published(button("Save"))
        fixture.adapter.set_page(
            TAB, page(button("Save"), button("Save"), button("Other"))
        )

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", old, listing_limit=5
        )

        self.assertIsNone(replacement.target)
        self.assertEqual(
            ["Save", "Save"], [item.descriptor.name for _, item in replacement.listed]
        )
        for ref, _ in replacement.listed:
            self.assertIsNotNone(fixture.engine.resolve(WORKSPACE, TAB, ref or ""))

    async def test_a_same_named_element_under_a_different_parent_is_not_a_match(
        self,
    ) -> None:
        def row(name: str, *children: ObservationNode) -> ObservationNode:
            return ObservationNode("region", name, target=object(), children=children)

        fixture, old = await self.published(row("Cart", button("Remove")))
        fixture.adapter.set_page(TAB, page(row("Wishlist", button("Remove"))))

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e2", old, listing_limit=5
        )

        self.assertIsNone(replacement.target)

    async def test_the_detached_target_itself_is_never_a_replacement(self) -> None:
        fixture, old = await self.published(button("Save"))

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", old, listing_limit=5
        )

        self.assertIsNone(replacement.target)
        self.assertEqual((), replacement.listed)

    async def test_nothing_remaining_lists_the_controls_in_the_affected_area(
        self,
    ) -> None:
        fixture, old = await self.published(button("Save"))
        fixture.adapter.set_page(TAB, page(button("Retry"), button("Close")))

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", old, listing_limit=1
        )

        self.assertIsNone(replacement.target)
        self.assertEqual(
            ["Retry"], [item.descriptor.name for _, item in replacement.listed]
        )

    async def test_find_results_are_only_replaced_when_the_match_was_exhaustive(
        self,
    ) -> None:
        target = object()
        fixture = Fixture(page(button("Save", target)))
        fixture.adapter.set_page(TAB, page(button("Save", target)))
        await fixture.engine.find(WORKSPACE, TAB, ObservationLookupKind.ROLE, "button")
        new = object()
        fixture.adapter.replace_target(target, new)

        replacement = await fixture.engine.replacement_for(
            WORKSPACE, TAB, "@e1", target, listing_limit=5
        )

        self.assertIs(new, replacement.target)


if __name__ == "__main__":
    unittest.main()
