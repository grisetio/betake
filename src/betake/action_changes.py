from __future__ import annotations

import dataclasses
import math
from collections import Counter
from collections.abc import Awaitable, Collection, Mapping, Sequence
from dataclasses import dataclass
from types import MappingProxyType
from typing import Final, TypeVar, cast

from .deadlines import DeadlineClock, EventLoopClock, engine_timeout_ms, run_within
from .driver import DriverPlacement, DriverPoint, SemanticDriver
from .modals import Modal, ModalGuard, describe_modal
from .observation import DIALOG_ROLES, DescribedElement, ObservationEngine, PageSurvey
from .registry import CHANGE_REPORT_LIMITS, ChangeReportLimits
from .tab_state import TabState

MIN_BUDGET_MS: Final[int] = 100
ELLIPSIS: Final[str] = "…"
GEOMETRY_TOLERANCE_PX: Final[float] = 2.0
VALUE_ROLES: Final = frozenset({"slider"})
FOLLOWING_TIMES: Final = (0.5, 2.0)
OUT_OF_STEP_IMAGE_PX: Final[float] = 1.5
OUT_OF_STEP_PAGE_PX: Final[float] = 1.0

_Result = TypeVar("_Result")


type Identity = tuple[str, str | None]


@dataclass(frozen=True)
class Change:
    element: DescribedElement
    among: int = 1
    restored: bool = False


@dataclass(frozen=True)
class ElementDiff:
    appeared: tuple[Change, ...]
    disappeared: tuple[Change, ...]


@dataclass(frozen=True)
class TrackedRef:
    ref: str
    target: object
    placement: DriverPlacement


@dataclass(frozen=True)
class Sighting:
    element: DescribedElement
    placement: DriverPlacement
    near: bool


@dataclass(frozen=True)
class Arrival:
    element: DescribedElement
    by: list[int]


@dataclass(frozen=True)
class Surroundings:
    revealed: tuple[DescribedElement, ...]
    created: frozenset[int]
    arrived: tuple[Arrival, ...]


@dataclass(frozen=True)
class ActionBaseline:
    workspace_id: str
    tab_id: str
    generation: int
    tab_ids: frozenset[str]
    survey: PageSurvey | None
    scroll: DriverPoint | None = None
    tracked: tuple[TrackedRef, ...] = ()
    modal: Modal | None = None
    gesture: bool = False
    scale: float = 1.0
    drag: bool = False
    subject: str | None = None
    start: DriverPoint | None = None
    travel: DriverPoint | None = None
    viewport: DriverPoint | None = None
    hover: bool = False
    surroundings: tuple[Sighting, ...] | None = None


@dataclass(frozen=True)
class GeometryChanges:
    changes: dict[str, object]
    still: bool


def _identity(element: DescribedElement) -> Identity:
    return (element.descriptor.role, element.descriptor.name)


def _frame_of(element: DescribedElement) -> int | None:
    frames = [
        int(name)
        for role, name in element.descriptor.path or ()
        if role == "iframe" and name is not None and name.isdigit()
    ]
    return frames[-1] if frames else None


def changed_identities(
    before: Sequence[DescribedElement], after: Sequence[DescribedElement]
) -> frozenset[Identity]:
    before_counts = Counter(_identity(e) for e in before if e.reportable)
    after_counts = Counter(_identity(e) for e in after if e.reportable)
    return frozenset(
        identity
        for identity in before_counts | after_counts
        if before_counts[identity] != after_counts[identity]
    )


def _continues(before: DescribedElement, after: DescribedElement) -> bool:
    names = (before.descriptor.name, after.descriptor.name)
    return before.descriptor.role == after.descriptor.role and (
        names[0] == names[1] or None in names
    )


def _restored(before: DescribedElement, after: DescribedElement) -> bool:
    return before.descriptor.name is None and after.descriptor.name is not None


def diff_elements(
    before: Sequence[DescribedElement],
    after: Sequence[DescribedElement],
    same: Mapping[int, int] = MappingProxyType({}),
) -> ElementDiff:
    changed = changed_identities(before, after)
    continued = {
        index: match
        for index, match in same.items()
        if _continues(before[match], after[index])
    }
    kept = set(continued.values())

    def unmatched(
        elements: Sequence[DescribedElement], matched: Collection[int]
    ) -> dict[Identity, list[int]]:
        grouped: dict[Identity, list[int]] = {}
        for index, element in enumerate(elements):
            if (
                element.reportable
                and _identity(element) in changed
                and index not in matched
            ):
                grouped.setdefault(_identity(element), []).append(index)
        return grouped

    arrived = unmatched(after, continued)
    left = unmatched(before, kept)
    restored = {
        index
        for index, match in continued.items()
        if after[index].reportable and _restored(before[match], after[index])
    }
    appeared: dict[int, int] = dict.fromkeys(restored, 1)
    disappeared: dict[int, int] = {}
    for identity in changed:
        new, gone = arrived.get(identity, []), left.get(identity, [])
        if not gone:
            appeared.update(dict.fromkeys(new, 1))
        elif not new:
            disappeared.update(dict.fromkeys(gone, 1))
        elif len(new) > len(gone):
            appeared.update(dict.fromkeys(new[len(gone) :], len(new)))
        elif len(gone) > len(new):
            disappeared.update(dict.fromkeys(gone[len(new) :], len(gone)))
    return ElementDiff(
        appeared=tuple(
            Change(after[index], among, restored=index in restored)
            for index, among in sorted(appeared.items())
        ),
        disappeared=tuple(
            Change(before[index], among) for index, among in sorted(disappeared.items())
        ),
    )


def _moved(before: DriverPoint, after: DriverPoint) -> bool:
    return (
        abs(after.x - before.x) >= GEOMETRY_TOLERANCE_PX
        or abs(after.y - before.y) >= GEOMETRY_TOLERANCE_PX
    )


def _shift(before: DriverPoint, after: DriverPoint, scale: float = 1.0) -> list[int]:
    return [round((after.x - before.x) / scale), round((after.y - before.y) / scale)]


def _out_of_step(
    shift: DriverPoint, travel: DriverPoint, scale: float
) -> dict[str, object] | None:
    reach = travel.x**2 + travel.y**2
    if reach < 1:
        return None
    times = (shift.x * travel.x + shift.y * travel.y) / reach
    drift = math.hypot(shift.x - times * travel.x, shift.y - times * travel.y)
    gap = math.hypot(shift.x - travel.x, shift.y - travel.y)
    if (
        not FOLLOWING_TIMES[0] <= times <= FOLLOWING_TIMES[1]
        or drift > GEOMETRY_TOLERANCE_PX
        or gap < OUT_OF_STEP_PAGE_PX
        or gap / scale < OUT_OF_STEP_IMAGE_PX
        or round(times, 2) == 1
    ):
        return None
    correction = [round((step / times - step) / scale) for step in (travel.x, travel.y)]
    if correction == [0, 0]:
        return None
    return {
        "pointer": [round(travel.x / scale), round(travel.y / scale)],
        "times": round(times, 2),
        "correct_by": correction,
    }


def _image_size(placement: DriverPlacement, scale: float) -> list[int]:
    return [round(placement.box.width / scale), round(placement.box.height / scale)]


def _shown_move(before: DriverPoint, after: DriverPoint, scale: float) -> bool:
    return _shift(before, after, scale) != [0, 0]


def _origin(placement: DriverPlacement) -> DriverPoint:
    return DriverPoint(placement.box.x, placement.box.y)


def _size(placement: DriverPlacement) -> DriverPoint:
    return DriverPoint(placement.box.width, placement.box.height)


def _holds(placement: DriverPlacement, point: DriverPoint) -> bool:
    view, box = placement.view, placement.box
    return (
        view.x <= point.x <= view.x + box.width
        and view.y <= point.y <= view.y + box.height
    )


def _in_view(placement: DriverPlacement, viewport: DriverPoint) -> bool:
    view, box = placement.view, placement.box
    tolerance = GEOMETRY_TOLERANCE_PX
    return (
        view.x >= -tolerance
        and view.y >= -tolerance
        and view.x + box.width <= viewport.x + tolerance
        and view.y + box.height <= viewport.y + tolerance
    )


def _near(placement: DriverPlacement, around: DriverPlacement, margin: float) -> bool:
    view, box = placement.view, placement.box
    area, size = around.view, around.box
    return (
        view.x + box.width >= area.x - margin
        and view.x <= area.x + size.width + margin
        and view.y + box.height >= area.y - margin
        and view.y <= area.y + size.height + margin
    )


def _in_place(before: DriverPlacement, after: DriverPlacement) -> bool:
    return not _moved(_origin(before), _origin(after)) and not _moved(
        _size(before), _size(after)
    )


def _named_or_addressable(element: DescribedElement) -> bool:
    return element.descriptor.name is not None or element.target is not None


def _with_revealed(
    diff: ElementDiff,
    surroundings: Surroundings,
    elements: Sequence[DescribedElement],
) -> ElementDiff:
    listed = {id(change.element) for change in diff.appeared if change.among == 1}
    explained = Counter(
        _identity(element)
        for element in surroundings.revealed
        if id(element) in surroundings.created
    )
    kept: list[Change] = []
    for change in diff.appeared:
        identity = _identity(change.element)
        if change.among > 1 and explained[identity] > 0:
            explained[identity] -= 1
            continue
        kept.append(change)
    order = {id(element): index for index, element in enumerate(elements)}
    return ElementDiff(
        appeared=tuple(
            sorted(
                [
                    *kept,
                    *(
                        Change(element)
                        for element in surroundings.revealed
                        if id(element) not in listed
                    ),
                ],
                key=lambda change: order.get(id(change.element), len(order)),
            )
        ),
        disappeared=diff.disappeared,
    )


def clip_text(text: str, limit: int) -> str:
    return text if len(text) <= limit else text[: limit - 1] + ELLIPSIS


class ActionChangeReporter:
    def __init__(
        self,
        driver: SemanticDriver,
        observations: ObservationEngine,
        tabs: TabState,
        limits: ChangeReportLimits = CHANGE_REPORT_LIMITS,
        modals: ModalGuard | None = None,
        clock: DeadlineClock | None = None,
    ) -> None:
        self._driver = driver
        self._observations = observations
        self._tabs = tabs
        self._limits = limits
        self._modals = modals
        self._clock = EventLoopClock() if clock is None else clock

    async def begin(
        self,
        workspace_id: str,
        tab_id: str,
        *,
        modal: Modal | None = None,
        gesture: bool = False,
        drag: bool = False,
        hover: bool = False,
    ) -> ActionBaseline:
        survey: PageSurvey | None = None
        tab_ids: frozenset[str] = frozenset()
        try:
            self._driver.take_dialogs(tab_id)
            self._driver.take_unanswered_file_chooser(tab_id)
            self._driver.take_external_app_requests(tab_id)
            self._driver.take_print_request(tab_id)
            tab_ids = await self._workspace_tab_ids(workspace_id)
            survey = await self._bounded(
                self._observations.survey(workspace_id, tab_id), share=4
            )
        except Exception:  # noqa: BLE001, S110
            pass
        scroll: DriverPoint | None = None
        viewport: DriverPoint | None = None
        tracked: tuple[TrackedRef, ...] = ()
        try:
            current = tuple(
                self._observations.current_refs(workspace_id, tab_id).items()
            )[: self._limits.max_tracked_refs]
            geometry = await self._bounded(
                self._driver.geometry(tab_id, [target for _, target in current]),
                share=8,
            )
            scroll = geometry.scroll
            viewport = geometry.viewport
            tracked = tuple(
                TrackedRef(ref, target, placement)
                for (ref, target), placement in zip(
                    current, geometry.placements, strict=True
                )
                if placement is not None
            )
        except Exception:  # noqa: BLE001, S110
            pass
        return ActionBaseline(
            workspace_id,
            tab_id,
            self._observations.generation(workspace_id, tab_id),
            tab_ids,
            survey,
            scroll,
            tracked,
            modal=modal,
            gesture=gesture,
            drag=drag,
            viewport=viewport,
            hover=hover,
        )

    async def measure(
        self, baseline: ActionBaseline, ref: str, target: object
    ) -> ActionBaseline:
        others = tuple(tracked for tracked in baseline.tracked if tracked.ref != ref)
        subject = next(
            (
                tracked
                for tracked in baseline.tracked
                if tracked.ref == ref and tracked.target is target
            ),
            None,
        )
        if subject is None:
            try:
                geometry = await self._bounded(
                    self._driver.geometry(baseline.tab_id, [target]), share=8
                )
            except Exception:  # noqa: BLE001
                return dataclasses.replace(baseline, tracked=others)
            placement = geometry.placements[0] if geometry.placements else None
            if placement is None:
                return dataclasses.replace(baseline, tracked=others)
            subject = TrackedRef(ref, target, placement)
        return dataclasses.replace(
            baseline,
            tracked=(subject, *others),
            subject=ref,
            surroundings=await self._sightings(baseline, target)
            if baseline.hover
            else None,
        )

    async def _sightings(
        self, baseline: ActionBaseline, around: object
    ) -> tuple[Sighting, ...] | None:
        if baseline.survey is None:
            return None
        candidates = [
            element
            for element in baseline.survey.elements
            if element.reportable and element.target is not None
        ]
        try:
            geometry = await self._bounded(
                self._driver.geometry(
                    baseline.tab_id,
                    [around, *(element.target for element in candidates)],
                    shown=True,
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return None
        area, *placements = geometry.placements
        if area is None:
            return None
        return tuple(
            Sighting(element, placement, _near(placement, area, self._limits.near_px))
            for element, placement in zip(candidates, placements, strict=True)
            if placement is not None
        )

    async def resume(self, workspace_id: str, tab_id: str) -> ActionBaseline:
        tab_ids: frozenset[str] = frozenset()
        try:
            tab_ids = await self._workspace_tab_ids(workspace_id)
        except Exception:  # noqa: BLE001, S110
            pass
        return ActionBaseline(
            workspace_id,
            tab_id,
            self._observations.generation(workspace_id, tab_id),
            tab_ids,
            None,
        )

    async def finish(self, baseline: ActionBaseline) -> dict[str, object]:
        try:
            await self._settle(baseline.tab_id)
        except Exception:  # noqa: BLE001, S110
            pass
        animated = await self._finish_animations(baseline)
        held = self._open_dialog(baseline.tab_id)
        if held is not None:
            return held
        report: dict[str, object]
        try:
            report = await self._report(baseline, animated=animated)
        except Exception:  # noqa: BLE001
            report = {"changed": False, "observed": False}
        return self._open_dialog(baseline.tab_id) or report

    async def _finish_animations(self, baseline: ActionBaseline) -> bool:
        around = self._started_on(baseline)
        if baseline.surroundings is None or around is None:
            return True
        budget = min(self._limits.animation_ms, engine_timeout_ms() // 4)
        if budget < MIN_BUDGET_MS:
            return False
        try:
            return await run_within(
                self._clock,
                self._driver.finish_animations(
                    baseline.tab_id,
                    around.target,
                    margin_px=self._limits.near_px,
                    timeout_ms=budget,
                ),
                budget / 1000 + 0.5,
            )
        except Exception:  # noqa: BLE001
            return False

    def _open_dialog(self, tab_id: str) -> dict[str, object] | None:
        dialog = self._driver.open_dialog(tab_id)
        if dialog is None:
            return None
        limit = self._limits.max_text_chars
        shown: dict[str, object] = {
            "kind": dialog.kind,
            "message": clip_text(dialog.message, limit),
        }
        if dialog.kind == "prompt":
            shown["default"] = clip_text(dialog.default_value, limit)
        return {"changed": True, "dialog": shown}

    async def _report(
        self, baseline: ActionBaseline, *, animated: bool = True
    ) -> dict[str, object]:
        limits = self._limits
        changes: dict[str, object] = {}
        workspace_id, tab_id = baseline.workspace_id, baseline.tab_id

        dialogs = self._driver.take_dialogs(tab_id)[: limits.max_dialogs]
        if dialogs:
            changes["dialogs"] = [
                {
                    "kind": dialog.kind,
                    "message": clip_text(dialog.message, limits.max_text_chars),
                }
                for dialog in dialogs
            ]
        if self._driver.take_unanswered_file_chooser(tab_id):
            changes["file_chooser"] = "unanswered"
        external_apps = self._driver.take_external_app_requests(tab_id)
        if external_apps:
            changes["external_apps"] = [
                {"scheme": scheme, "opened": False} for scheme in external_apps
            ]
        if self._driver.take_print_request(tab_id):
            changes["print"] = "cancelled"

        opened = await self._opened_tabs(baseline)
        if opened:
            changes["new_tabs"] = opened

        modal = await self._modal_after(baseline)
        after = await self._survey_after(workspace_id, tab_id)
        set_aside = False
        if baseline.modal is not None and modal is None:
            set_aside = after is not None and await self._listed(
                tab_id, after, baseline.modal.dialog
            )
            if set_aside:
                assert self._modals is not None
                self._modals.set_aside(workspace_id, tab_id)
            elif await self._released(workspace_id, tab_id):
                after = await self._survey_after(workspace_id, tab_id)
        navigated = self._observations.generation(workspace_id, tab_id) != (
            baseline.generation
        ) or (
            after is not None
            and baseline.survey is not None
            and after.url != baseline.survey.url
        )
        observed = navigated
        no_effect = False
        partly_in_view: str | None = None
        unobserved_near: str | None = None
        if navigated:
            changes["navigated"] = await self._navigation(tab_id, after)
        else:
            geometry = await self._geometry_changes(baseline)
            if geometry is not None:
                changes.update(geometry.changes)
            shown = modal is not None and (
                baseline.modal is None or baseline.modal.identity != modal.identity
            )
            returned = shown and await self._returned(baseline, modal, after)
            opened = (
                shown
                and not returned
                and not (
                    modal is not None
                    and baseline.survey is not None
                    and await self._listed(tab_id, baseline.survey, modal.dialog)
                )
            )
            closed = returned or (
                baseline.modal is not None and modal is None and not set_aside
            )
            still = (
                baseline.gesture
                and geometry is not None
                and bool(baseline.tracked)
                and geometry.still
            )
            started_on = self._started_on(baseline)
            no_effect = still and (
                opened or (baseline.drag and not self._sets_value(baseline, started_on))
            )
            if (
                no_effect
                and baseline.start is not None
                and baseline.viewport is not None
                and started_on is not None
                and not _in_view(started_on.placement, baseline.viewport)
            ):
                partly_in_view = started_on.ref
            if shown:
                assert modal is not None
                if self._modals is not None and not (
                    opened and no_effect and modal.dismissible
                ):
                    self._modals.keep(workspace_id, tab_id, modal)
                if self._modals is not None and opened and baseline.modal is not None:
                    self._modals.opened_over(
                        workspace_id,
                        tab_id,
                        modal,
                        self._observations.active_refs(workspace_id, tab_id),
                    )
            if closed:
                assert baseline.modal is not None
                closing: dict[str, object] = {
                    "role": baseline.modal.dialog.descriptor.role,
                    "name": baseline.modal.name,
                }
                if returned:
                    assert modal is not None
                    closing["onto"] = {
                        "role": modal.dialog.descriptor.role,
                        "name": modal.name,
                    }
                changes["modal_closed"] = closing
            if after is not None and baseline.survey is not None:
                observed = True
                surroundings = await self._surroundings(baseline, after)
                if (
                    baseline.hover
                    and baseline.subject is not None
                    and (surroundings is None or not animated)
                ):
                    unobserved_near = baseline.subject
                changes.update(
                    await self._element_changes(
                        baseline,
                        baseline.survey,
                        after,
                        covered=opened,
                        churned=opened or closed,
                        revealed=surroundings,
                        opened=modal if opened else None,
                        returned=modal if returned else None,
                    )
                )
                if surroundings is not None and surroundings.arrived:
                    await self._arrivals(baseline, after, surroundings, changes)
        report: dict[str, object] = {"changed": bool(changes)}
        report.update(changes)
        if no_effect:
            report["no_effect"] = True
        if partly_in_view is not None:
            report["partly_in_view"] = partly_in_view
        if unobserved_near is not None:
            report["unobserved_near"] = unobserved_near
        if modal is not None and not navigated and self._modals is not None:
            report["modal"] = describe_modal(
                modal, await self._modals.close_ref(workspace_id, tab_id, modal)
            )
        if not observed:
            report["observed"] = False
        return report

    @staticmethod
    def _started_on(baseline: ActionBaseline) -> TrackedRef | None:
        if baseline.subject is not None:
            return next(
                (
                    tracked
                    for tracked in baseline.tracked
                    if tracked.ref == baseline.subject
                ),
                None,
            )
        start = baseline.start
        if start is None:
            return None
        return min(
            (
                tracked
                for tracked in baseline.tracked
                if _holds(tracked.placement, start)
            ),
            key=lambda tracked: (
                tracked.placement.box.width * tracked.placement.box.height
            ),
            default=None,
        )

    def _sets_value(
        self, baseline: ActionBaseline, started_on: TrackedRef | None
    ) -> bool:
        if started_on is None:
            return False
        descriptor = self._observations.descriptor_of(
            baseline.workspace_id, baseline.tab_id, started_on.ref
        )
        return descriptor is not None and descriptor.role in VALUE_ROLES

    async def _modal_after(self, baseline: ActionBaseline) -> Modal | None:
        if self._modals is None:
            return None
        try:
            return await self._bounded(
                self._modals.inspect(baseline.workspace_id, baseline.tab_id), share=4
            )
        except Exception:  # noqa: BLE001
            return None

    async def _released(self, workspace_id: str, tab_id: str) -> bool:
        if self._modals is None:
            return False
        try:
            return await self._modals.release(workspace_id, tab_id)
        except Exception:  # noqa: BLE001
            return False

    async def _survey_after(self, workspace_id: str, tab_id: str) -> PageSurvey | None:
        try:
            return await self._bounded(
                self._observations.survey(workspace_id, tab_id), share=2
            )
        except Exception:  # noqa: BLE001
            return None

    async def _returned(
        self, baseline: ActionBaseline, modal: Modal | None, after: PageSurvey | None
    ) -> bool:
        closed = baseline.modal
        if (
            closed is None
            or modal is None
            or after is None
            or await self._listed(baseline.tab_id, after, closed.dialog)
        ):
            return False
        if baseline.survey is not None and await self._listed(
            baseline.tab_id, baseline.survey, modal.dialog
        ):
            return True
        return bool(
            await self._held_refs(
                baseline.workspace_id,
                baseline.tab_id,
                [Change(element) for element in (modal.dialog, *modal.inside)],
            )
        )

    async def _listed(
        self, tab_id: str, survey: PageSurvey, dialog: DescribedElement
    ) -> bool:
        listed = [
            element.target
            for element in survey.elements
            if element.descriptor.role in DIALOG_ROLES and element.target is not None
        ]
        if dialog.target is None or not listed:
            return False
        try:
            matches = await self._bounded(
                self._driver.same_elements(tab_id, listed, [dialog.target]), share=8
            )
        except Exception:  # noqa: BLE001
            return False
        return bool(matches) and matches[0] is not None

    async def _geometry_changes(
        self, baseline: ActionBaseline
    ) -> GeometryChanges | None:
        if baseline.scroll is None:
            return None
        try:
            geometry = await self._bounded(
                self._driver.geometry(
                    baseline.tab_id, [tracked.target for tracked in baseline.tracked]
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return None
        rows = self._limits.max_geometry_rows
        scale = baseline.scale
        changes: dict[str, object] = {}
        page_scrolled = _moved(baseline.scroll, geometry.scroll)
        if page_scrolled:
            changes["scrolled"] = _shift(baseline.scroll, geometry.scroll)
        areas: dict[tuple[int, int], str] = {}
        moved: list[dict[str, object]] = []
        out_of_step: list[dict[str, object]] = []
        resized: list[dict[str, object]] = []
        vanished = False
        for tracked, after in zip(baseline.tracked, geometry.placements, strict=True):
            if after is None:
                vanished = True
                continue
            before = tracked.placement
            area_scrolled = _moved(before.scrolled_within, after.scrolled_within)
            if area_scrolled:
                by = _shift(before.scrolled_within, after.scrolled_within)
                areas.setdefault((by[0], by[1]), tracked.ref)
            pinned = (page_scrolled or area_scrolled) and not _moved(
                before.view, after.view
            )
            if not pinned and (
                _shown_move(_origin(before), _origin(after), scale)
                if baseline.drag
                else _moved(_origin(before), _origin(after))
            ):
                by = _shift(_origin(before), _origin(after), scale)
                moved.append({"ref": tracked.ref, "by": by})
                lagged = (
                    None
                    if baseline.travel is None
                    else _out_of_step(
                        DriverPoint(
                            after.box.x - before.box.x, after.box.y - before.box.y
                        ),
                        baseline.travel,
                        scale,
                    )
                )
                if lagged is not None:
                    out_of_step.append({"ref": tracked.ref, "by": by, **lagged})
            if (
                _image_size(before, scale) != _image_size(after, scale)
                if baseline.drag
                else _moved(_size(before), _size(after))
            ):
                resized.append(
                    {
                        "ref": tracked.ref,
                        "from": _image_size(before, scale),
                        "to": _image_size(after, scale),
                    }
                )
        if areas:
            changes["scrolled_within"] = [
                {"ref": ref, "by": list(by)} for by, ref in list(areas.items())[:rows]
            ]
        if out_of_step:
            changes["out_of_step"] = out_of_step[:rows]
        for key, listed in (("moved", moved), ("resized", resized)):
            if listed:
                changes[key] = listed[:rows]
            if len(listed) > rows:
                changes[f"more_{key}"] = len(listed) - rows
        if (moved or resized) and scale != 1.0:
            changes["zoom"] = round(1 / scale, 2)
        return GeometryChanges(changes, still=not changes and not vanished)

    async def _element_changes(
        self,
        baseline: ActionBaseline,
        before: PageSurvey,
        after: PageSurvey,
        *,
        covered: bool = False,
        churned: bool = False,
        revealed: Surroundings | None = None,
        opened: Modal | None = None,
        returned: Modal | None = None,
    ) -> dict[str, object]:
        limits = self._limits
        workspace_id, tab_id = baseline.workspace_id, baseline.tab_id
        within = opened or returned
        inside = {} if within is None else await self._inside(tab_id, within, after)
        outside = [
            element
            for index, element in enumerate(after.elements)
            if index not in inside
        ]
        earlier: Sequence[DescribedElement] = before.elements
        back: list[DescribedElement] = []
        if returned is not None and inside:
            earlier, back = await self._back(
                baseline,
                before.elements,
                [after.elements[index] for index in sorted(inside)],
                [inside[index] == 0 for index in sorted(inside)],
            )
        diff = diff_elements(
            earlier, outside, await self._same_elements(tab_id, earlier, outside)
        )
        if back:
            diff = ElementDiff(
                appeared=(*(Change(element) for element in back), *diff.appeared),
                disappeared=diff.disappeared,
            )
        if opened is not None and inside:
            fresh = await self._fresh(
                tab_id,
                before.elements,
                [after.elements[index] for index in sorted(inside)],
            )
            diff = ElementDiff(
                appeared=(*(Change(element) for element in fresh), *diff.appeared),
                disappeared=diff.disappeared,
            )
        if churned:
            diff = ElementDiff(
                appeared=tuple(
                    change
                    for change in diff.appeared
                    if _named_or_addressable(change.element)
                ),
                disappeared=()
                if covered
                else tuple(
                    change
                    for change in diff.disappeared
                    if _named_or_addressable(change.element)
                ),
            )
        if revealed is not None and revealed.revealed:
            diff = _with_revealed(diff, revealed, after.elements)
        changes: dict[str, object] = {}
        held = await self._held_refs(
            workspace_id,
            tab_id,
            [change for change in diff.appeared if change.among == 1],
        )
        appeared = [
            change
            for change in diff.appeared
            if not (change.restored and id(change) in held)
        ]
        if appeared:
            shown = appeared[: limits.max_elements]
            refs = self._observations.attach(
                workspace_id,
                tab_id,
                after.token,
                [
                    change.element
                    if change.among == 1
                    else dataclasses.replace(change.element, target=None)
                    for change in shown
                ],
                {
                    index: held[id(change)]
                    for index, change in enumerate(shown)
                    if id(change) in held
                },
            )
            changes["appeared"] = [
                self._row(change, ref) for change, ref in zip(shown, refs, strict=True)
            ]
            if len(appeared) > len(shown):
                changes["more_appeared"] = len(appeared) - len(shown)
        if diff.disappeared:
            kept = set(held.values())
            claimed = {
                change: ref
                for change, ref in (
                    await self._claim_refs(
                        workspace_id,
                        tab_id,
                        [change for change in diff.disappeared if change.among == 1],
                    )
                ).items()
                if ref not in kept
            }
            rows = [
                self._row(change, claimed.get(id(change)))
                for change in diff.disappeared
            ]
            for ref in claimed.values():
                self._observations.expire_ref(workspace_id, tab_id, ref)
            changes["disappeared"] = rows[: limits.max_elements]
            if len(rows) > limits.max_elements:
                changes["more_disappeared"] = len(rows) - limits.max_elements
        replaced = await self._replaced(tab_id, before.elements, after.elements)
        if replaced:
            changes["replaced"] = [
                {"frame": frame + 1, "controls": count}
                for frame, count in sorted(replaced.items())
            ][: limits.max_elements]
        return changes

    async def _replaced(
        self,
        tab_id: str,
        before: Sequence[DescribedElement],
        after: Sequence[DescribedElement],
    ) -> Counter[int]:
        def framed(elements: Sequence[DescribedElement]) -> list[int]:
            return [
                index
                for index, element in enumerate(elements)
                if element.reportable
                and element.target is not None
                and _frame_of(element) is not None
            ]

        known, found = framed(before), framed(after)
        replaced: Counter[int] = Counter()
        if not known or not found:
            return replaced
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    tab_id,
                    [before[index].target for index in known],
                    [after[index].target for index in found],
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return replaced
        if len(matches) != len(found):
            return replaced
        kept = {match for match in matches if match is not None}
        gone = Counter(
            (_frame_of(before[index]), _identity(before[index]))
            for position, index in enumerate(known)
            if position not in kept
        )
        for index, match in zip(found, matches, strict=True):
            frame = _frame_of(after[index])
            key = (frame, _identity(after[index]))
            if match is None and frame is not None and gone[key] > 0:
                gone[key] -= 1
                replaced[frame] += 1
        return replaced

    async def _inside(
        self, tab_id: str, modal: Modal, after: PageSurvey
    ) -> dict[int, int]:
        held = [
            element.target
            for element in (modal.dialog, *modal.inside)
            if element.target is not None
        ]
        targeted = [
            index
            for index, element in enumerate(after.elements)
            if element.target is not None
        ]
        if not held or not targeted:
            return {}
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    tab_id,
                    held,
                    [after.elements[index].target for index in targeted],
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return {}
        return {
            index: match
            for index, match in zip(targeted, matches, strict=False)
            if match is not None
        }

    async def _back(
        self,
        baseline: ActionBaseline,
        before: Sequence[DescribedElement],
        inside: Sequence[DescribedElement],
        dialog: Sequence[bool],
    ) -> tuple[list[DescribedElement], list[DescribedElement]]:
        workspace_id, tab_id = baseline.workspace_id, baseline.tab_id
        known = [
            index for index, element in enumerate(before) if element.target is not None
        ]
        matches: list[int | None] = [None] * len(inside)
        if known:
            try:
                found = await self._bounded(
                    self._driver.same_elements(
                        tab_id,
                        [before[index].target for index in known],
                        [element.target for element in inside],
                    ),
                    share=8,
                )
            except Exception:  # noqa: BLE001
                found = []
            if len(found) == len(inside):
                matches = list(found)
        candidates = [
            Change(element)
            for element, match, is_dialog in zip(inside, matches, dialog, strict=True)
            if element.reportable
            and not is_dialog
            and (
                match is None
                or before[known[match]].descriptor.name != element.descriptor.name
            )
        ]
        held = await self._held_refs(workspace_id, tab_id, candidates)
        assert baseline.modal is not None
        held_before = (
            None
            if self._modals is None
            else self._modals.held_under(workspace_id, tab_id, baseline.modal)
        )
        matched = {known[match] for match in matches if match is not None}
        return (
            [element for index, element in enumerate(before) if index not in matched],
            [
                change.element
                for change in candidates
                if id(change) not in held
                or (held_before is not None and held[id(change)] not in held_before)
            ],
        )

    async def _fresh(
        self,
        tab_id: str,
        before: Sequence[DescribedElement],
        inside: Sequence[DescribedElement],
    ) -> list[DescribedElement]:
        shown = [element for element in inside if element.reportable]
        known = [element.target for element in before if element.target is not None]
        if not known:
            return shown
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    tab_id, known, [element.target for element in shown]
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return shown
        if len(matches) != len(shown):
            return shown
        return [
            element
            for element, match in zip(shown, matches, strict=True)
            if match is None
        ]

    async def _surroundings(
        self, baseline: ActionBaseline, after: PageSurvey
    ) -> Surroundings | None:
        sightings = baseline.surroundings
        around = self._started_on(baseline)
        if sightings is None or around is None:
            return None
        candidates = [
            element
            for element in after.elements
            if element.reportable and element.target is not None
        ]
        try:
            geometry = await self._bounded(
                self._driver.geometry(
                    baseline.tab_id,
                    [around.target, *(element.target for element in candidates)],
                    shown=True,
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return None
        area, *placements = geometry.placements
        if area is None:
            if baseline.scroll is None:
                return None
            area = dataclasses.replace(
                around.placement,
                view=DriverPoint(
                    around.placement.view.x - geometry.scroll.x + baseline.scroll.x,
                    around.placement.view.y - geometry.scroll.y + baseline.scroll.y,
                ),
            )
        near = [
            (element, placement)
            for element, placement in zip(candidates, placements, strict=True)
            if placement is not None
            and placement.shown
            and _near(placement, area, self._limits.near_px)
        ]
        if not near:
            return Surroundings((), frozenset(), ())
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    baseline.tab_id,
                    [sighting.element.target for sighting in sightings],
                    [element.target for element, _ in near],
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return None
        matched = {match for match in matches if match is not None}
        left = [
            sighting
            for index, sighting in enumerate(sightings)
            if index not in matched and sighting.near and sighting.placement.shown
        ]
        revealed: list[DescribedElement] = []
        created: set[int] = set()
        arrived: list[Arrival] = []
        for (element, placement), match in zip(near, matches, strict=True):
            if match is None:
                if not any(
                    _identity(sighting.element) == _identity(element)
                    and _in_place(sighting.placement, placement)
                    for sighting in left
                ):
                    revealed.append(element)
                    created.add(id(element))
                continue
            sighting = sightings[match]
            if not sighting.placement.shown:
                revealed.append(element)
            elif not sighting.near:
                arrived.append(
                    Arrival(
                        element,
                        _shift(
                            _origin(sighting.placement),
                            _origin(placement),
                            baseline.scale,
                        ),
                    )
                )
        return Surroundings(tuple(revealed), frozenset(created), tuple(arrived))

    async def _arrivals(
        self,
        baseline: ActionBaseline,
        after: PageSurvey,
        surroundings: Surroundings,
        changes: dict[str, object],
    ) -> None:
        workspace_id, tab_id = baseline.workspace_id, baseline.tab_id
        arrivals = [Change(arrival.element) for arrival in surroundings.arrived]
        held = await self._held_refs(workspace_id, tab_id, arrivals)
        refs = self._observations.attach(
            workspace_id,
            tab_id,
            after.token,
            [change.element for change in arrivals],
            {
                index: held[id(change)]
                for index, change in enumerate(arrivals)
                if id(change) in held
            },
        )
        rows: list[dict[str, object]] = [
            {
                "ref": ref,
                "by": arrival.by,
                "role": arrival.element.descriptor.role,
                "name": self._name(arrival.element),
                "onto": baseline.subject,
            }
            for arrival, ref in zip(surroundings.arrived, refs, strict=True)
            if ref is not None
        ]
        arriving = {row["ref"] for row in rows}
        tracked = [
            row
            for row in cast("list[dict[str, object]]", changes.get("moved", []))
            if row["ref"] not in arriving
        ]
        listed = [*rows, *tracked]
        limit = self._limits.max_geometry_rows
        more = cast("int", changes.pop("more_moved", 0)) + max(0, len(listed) - limit)
        changes["moved"] = listed[:limit]
        if more:
            changes["more_moved"] = more
        if baseline.scale != 1.0:
            changes["zoom"] = round(1 / baseline.scale, 2)

    async def _same_elements(
        self,
        tab_id: str,
        before: Sequence[DescribedElement],
        after: Sequence[DescribedElement],
    ) -> dict[int, int]:
        changed = changed_identities(before, after)

        def compared(elements: Sequence[DescribedElement]) -> list[int]:
            return [
                index
                for index, element in enumerate(elements)
                if element.reportable
                and element.target is not None
                and _identity(element) in changed
            ]

        known, found = compared(before), compared(after)
        if not known or not found:
            return {}
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    tab_id,
                    [before[index].target for index in known],
                    [after[index].target for index in found],
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return {}
        return {
            found[position]: known[match]
            for position, match in enumerate(matches)
            if match is not None
        }

    async def _held_refs(
        self, workspace_id: str, tab_id: str, changes: Sequence[Change]
    ) -> dict[int, str]:
        return await self._refs_of(
            tab_id, self._observations.active_refs(workspace_id, tab_id), changes
        )

    async def _claim_refs(
        self, workspace_id: str, tab_id: str, changes: Sequence[Change]
    ) -> dict[int, str]:
        return await self._refs_of(
            tab_id, self._observations.current_refs(workspace_id, tab_id), changes
        )

    async def _refs_of(
        self, tab_id: str, refs: Mapping[str, object], changes: Sequence[Change]
    ) -> dict[int, str]:
        listed = list(refs)
        targeted = [change for change in changes if change.element.target is not None]
        if not listed or not targeted:
            return {}
        try:
            matches = await self._bounded(
                self._driver.same_elements(
                    tab_id,
                    [refs[ref] for ref in listed],
                    [change.element.target for change in targeted],
                ),
                share=8,
            )
        except Exception:  # noqa: BLE001
            return {}
        return {
            id(change): listed[match]
            for change, match in zip(targeted, matches, strict=True)
            if match is not None
        }

    def _row(self, change: Change, ref: str | None) -> dict[str, object]:
        row: dict[str, object] = {} if ref is None else {"ref": ref}
        row["role"] = change.element.descriptor.role
        row["name"] = self._name(change.element)
        if change.among > 1:
            row["among"] = change.among
        return row

    def _name(self, element: DescribedElement) -> str | None:
        name = element.descriptor.name
        return None if name is None else clip_text(name, self._limits.max_text_chars)

    async def _navigation(
        self, tab_id: str, after: PageSurvey | None
    ) -> dict[str, object]:
        url = after.url if after is not None else ""
        title = ""
        try:
            url = await self._driver.get_url(tab_id)
            title = await self._driver.get_title(tab_id)
        except Exception:  # noqa: BLE001, S110
            pass
        return {
            "url": url,
            "title": clip_text(title, self._limits.max_text_chars),
        }

    async def _opened_tabs(self, baseline: ActionBaseline) -> list[dict[str, str]]:
        opened: list[dict[str, str]] = []
        try:
            current = await self._tabs.list_workspace(baseline.workspace_id)
        except Exception:  # noqa: BLE001
            return opened
        for tab, _selected in current:
            if tab.tab_id in baseline.tab_ids or len(opened) >= (
                self._limits.max_new_tabs
            ):
                continue
            url, title = tab.url, tab.title
            try:
                url = await self._driver.get_url(tab.tab_id)
                title = await self._driver.get_title(tab.tab_id)
            except Exception:  # noqa: BLE001, S110
                pass
            opened.append(
                {
                    "tab_id": tab.tab_id,
                    "url": url,
                    "title": clip_text(title, self._limits.max_text_chars),
                }
            )
        return opened

    async def _workspace_tab_ids(self, workspace_id: str) -> frozenset[str]:
        return frozenset(
            tab.tab_id for tab, _ in await self._tabs.list_workspace(workspace_id)
        )

    async def _settle(self, tab_id: str) -> None:
        budget = min(self._limits.settle_ms, engine_timeout_ms() // 2)
        if budget < MIN_BUDGET_MS:
            return
        await run_within(
            self._clock,
            self._driver.settle(
                tab_id, quiet_ms=self._limits.quiet_ms, timeout_ms=budget
            ),
            budget / 1000 + 0.5,
        )

    async def _bounded(self, work: Awaitable[_Result], *, share: int) -> _Result:
        budget = min(self._limits.observe_ms, engine_timeout_ms() // share)
        if budget < MIN_BUDGET_MS:
            close = getattr(work, "close", None)
            if close is not None:
                close()
            raise TimeoutError
        return await run_within(self._clock, work, budget / 1000)
