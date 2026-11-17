from __future__ import annotations

import asyncio
import base64
import binascii
import dataclasses
import math
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from fnmatch import fnmatchcase
from typing import TYPE_CHECKING, Final, NoReturn, cast

from .aria_roles import (
    ARIA_ROLES,
    LABEL_CONTROL_ROLES,
    VALUE_CARRYING_ROLES,
)
from .deadlines import DeadlineExpired, engine_timeout_ms
from .driver import (
    PAGE_ORIGIN,
    DiagnosticStage,
    DriverBox,
    DriverChildFrame,
    DriverClickable,
    DriverControlMark,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementInspection,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverFailureError,
    DriverGeometry,
    DriverInertness,
    DriverPlacement,
    DriverPoint,
    DriverRenderedText,
    DriverTextChunk,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    SanitizedCause,
    parse_observation_lookup_kind,
)
from .firefox_channel import browser_page
from .firefox_viewer import viewer_frame, viewer_text
from .look_image import look_zoom
from .observation import (
    INTERACTIVE_ROLES,
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationFrame,
    ObservationLookupKind,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
    collect_find_matches,
    is_interactive_role,
    target_required,
)
from .output_bounds import (
    HARD_OUTPUT_BYTES,
    normalize_rendered_text,
    render_page_text,
)
from .page_scripts import (
    ATTRIBUTE_SCRIPT,
    BEHIND_DIALOG_SCRIPT,
    CLICKABLE_DETAILS_SCRIPT,
    CLICKABLE_SCAN_BUDGET,
    CLICKABLES_SCRIPT,
    GEOMETRY_SCRIPT,
    INERT_SCAN_LIMIT,
    INERTNESS_SCRIPT,
    INPUT_TYPE_SCRIPT,
    LINK_URL_SCRIPT,
    LOOK_FRAME_LIMIT,
    LOOK_QUIET_MS,
    LOOK_SETTLE_MS,
    LOOK_SETTLE_SCRIPT,
    MIN_MARK_SIDE,
    NEAR_ANIMATIONS_SCRIPT,
    RENDERED_PARTS_SCRIPT,
    ROW_TEXT_SCAN_CHARS,
    ROW_TEXT_SCRIPT,
    SAME_ELEMENT_SCRIPT,
    SAME_ELEMENTS_SCRIPT,
    SAVEABLE_MEDIA_SCRIPT,
    SCROLL_SCRIPT,
    SETTLE_SCRIPT,
    UNCOVERED_SCRIPT,
    VALUE_SCRIPT,
    VIEWPORT_ORIGIN_BOX,
    VIEWPORT_SCRIPT,
    VISIBILITY_SCRIPT,
    driver_inertness,
    driver_placement,
    intersect,
    pixel_aligned,
    scroll_point,
    viewport_box,
)
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND, OBSERVATION_FAILED, STALE_REF, WAIT_TIMEOUT
from .registry import (
    LOOK_CLICKABLE_LIMIT,
    LOOK_MAX_EDGE,
    LOOK_MAX_ZOOM,
    LOOK_ZOOM_EDGE,
)
from .shown_documents import ViewerShown

PAGE_EXPERIMENT_FILES: Final = (
    "page_schema.json",
    "page_parent.js",
    "aria.js",
    "page.js",
    "viewer_actor.sys.mjs",
)
TOP_FRAME: Final = 0
WAIT_POLL_SECONDS: Final = 0.1
REPLACEMENT_POLL_SECONDS: Final = 0.02
FRAME_READY_SECONDS: Final = 1.0
CHOICE_ROLES: Final = frozenset({"checkbox", "radio"})
CSS_PIXEL_SCALE: Final = 1.0
PAGE_TEXT_FAILURE_DETAIL: Final = "rendered page text could not be read"
VIEWER_LOADING_DETAIL: Final = (
    "the PDF is still loading in the tab; run the command again once it has loaded"
)

OBSERVE_SOURCE: Final = "(spec) => betakePage.observe(spec)"
LIVE_SOURCE: Final = "(pairs) => betakePage.live(pairs)"
FRAME_ORIGIN_SOURCE: Final = "(frame) => betakePage.frameOrigin(frame)"
CONNECTED_SOURCE: Final = "(element) => element.isConnected"
SCALE_SOURCE: Final = "() => window.devicePixelRatio"
CONSENT_HANDLER_BUSY_SOURCE: Final = (
    "() => document.querySelector('"
    ".ConsentOMatic-Progress-Dialog-Modal:not(.ConsentOMatic-Progress-Complete), "
    ".ConsentOMatic-CMP-Hider, .ConsentOMatic-CMP-PIP') !== null"
)
BOX_SOURCE: Final = (
    "(element) => element.getClientRects().length === 0 ? null"
    " : ((box) => [box.x, box.y, box.width, box.height])"
    "(element.getBoundingClientRect())"
)
FRAME_BOXES_SOURCE: Final = (
    "() => betakePage.frameElements().map((holder) => {"
    " const box = holder.getBoundingClientRect();"
    " return [betakePage.frameIdOf(holder), box.x, box.y, box.width, box.height]; })"
)
RENDERED_ELEMENT_SOURCE: Final = (
    "(root, arg) => { const frames = betakePage.frameElements(root);"
    " return { frames: frames.map(betakePage.frameIdOf), parts: ("
    + RENDERED_PARTS_SCRIPT
    + ")(root, { ...arg, frames }) }; }"
)
RENDERED_BODY_SOURCE: Final = (
    '(arg) => { const body = document.querySelector("body"); '
    "return body === null ? null : (" + RENDERED_ELEMENT_SOURCE + ")(body, arg); }"
)
CLICKABLES_SOURCE: Final = (
    "(arg) => { const found = ("
    + CLICKABLES_SCRIPT
    + ")(arg); return { found: Array.from(found), described: ("
    + CLICKABLE_DETAILS_SCRIPT
    + ")(found, arg.marks) }; }"
)


@dataclass(frozen=True)
class FirefoxTarget:
    frame: int
    document: str
    handle: str

    def marker(self) -> dict[str, str]:
        return {"$element": self.handle, "$document": self.document}


class _Stale(Exception):
    pass


class _Gone(Exception):
    pass


class _PageScriptError(Exception):
    pass


class _Malformed(Exception):
    pass


class _BrowserPage(ProtocolError):
    def __init__(self) -> None:
        page = browser_page()
        super().__init__(page.code, page.detail)


def _to_wire(value: object) -> object:
    if isinstance(value, FirefoxTarget):
        return value.marker()
    if isinstance(value, (list, tuple)):
        return [_to_wire(item) for item in cast("Sequence[object]", value)]
    if isinstance(value, Mapping):
        return {
            str(key): _to_wire(item)
            for key, item in cast("Mapping[object, object]", value).items()
        }
    return value


def _from_wire(value: object, frame: int) -> object:
    if isinstance(value, list):
        return [_from_wire(item, frame) for item in cast("list[object]", value)]
    if isinstance(value, dict):
        mapping = cast("dict[str, object]", value)
        element = mapping.get("$element")
        document = mapping.get("$document")
        if len(mapping) == 2 and isinstance(element, str) and isinstance(document, str):
            return FirefoxTarget(frame, document, element)
        return {key: _from_wire(item, frame) for key, item in mapping.items()}
    return value


def _number(value: object) -> bool:
    return type(value) in (int, float) and math.isfinite(cast("float", value))


@dataclass
class _Entry:
    role: str
    name: str | None = None
    states: tuple[str, ...] = ()
    value: str | None = None
    ref: FirefoxTarget | None = None
    frame: int | None = None
    choice: FirefoxTarget | None = None
    content_name: str | None = None
    content_named: bool = False
    hit: bool | None = None
    children: list[_Entry] = field(default_factory=list)
    document: _FrameSnapshot | None = None


@dataclass
class _FrameSnapshot:
    frame: int
    url: str
    roots: list[_Entry]


def _optional_text(item: Mapping[str, object], key: str) -> str | None:
    value = item.get(key)
    if value is not None and not isinstance(value, str):
        raise _Malformed
    return value


def _entries(value: object, frame: int, document: str) -> list[_Entry]:
    if not isinstance(value, list):
        raise _Malformed
    roots: list[_Entry] = []
    stack: list[tuple[int, _Entry]] = []
    for raw in cast("list[object]", value):
        if not isinstance(raw, dict):
            raise _Malformed
        item = cast("dict[str, object]", raw)
        depth = item.get("depth")
        role = item.get("role")
        states = item.get("states", [])
        child_frame = item.get("frame")
        hit = item.get("hit")
        if (
            type(depth) is not int
            or not isinstance(role, str)
            or not isinstance(states, list)
            or not all(isinstance(state, str) for state in cast("list[object]", states))
            or (child_frame is not None and type(child_frame) is not int)
            or (hit is not None and type(hit) is not bool)
        ):
            raise _Malformed
        ref = _optional_text(item, "ref")
        choice = _optional_text(item, "choice")
        entry = _Entry(
            role=role,
            name=_optional_text(item, "name"),
            states=tuple(cast("list[str]", states)),
            value=_optional_text(item, "value"),
            ref=None if ref is None else FirefoxTarget(frame, document, ref),
            frame=cast("int | None", child_frame),
            choice=None if choice is None else FirefoxTarget(frame, document, choice),
            content_name=_optional_text(item, "contentName"),
            content_named="contentName" in item,
            hit=cast("bool | None", hit),
        )
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if (stack and depth != stack[-1][0] + 1) or (not stack and depth != 0):
            raise _Malformed
        (stack[-1][1].children if stack else roots).append(entry)
        stack.append((depth, entry))
    return roots


def _walk(roots: Sequence[_Entry]) -> list[_Entry]:
    ordered: list[_Entry] = []
    pending = list(reversed(roots))
    while pending:
        entry = pending.pop()
        if entry.role == "iframe":
            pending.extend(reversed(entry.children))
            continue
        if entry.role != "text":
            ordered.append(entry)
        pending.extend(reversed(entry.children))
    return ordered


def _needs_target(entry: _Entry) -> bool:
    return target_required(entry.role, entry.name, is_interactive_role(entry.role))


def _entry_text(entry: _Entry) -> str | None:
    parts: list[str] = []
    pending: list[_Entry] = [entry]
    while pending:
        item = pending.pop()
        if item.value is not None:
            parts.append(item.value)
        nested: list[_Entry] = []
        for child in item.children:
            if child.role != "text" and child.name is not None:
                nested.append(_Entry(role="text", value=child.name))
            else:
                nested.append(child)
        pending.extend(reversed(nested))
    if parts:
        return " ".join(parts)
    return entry.name


def _entry_contains_text(entry: _Entry, query: str) -> bool:
    if (entry.name is not None and query in entry.name) or (
        entry.value is not None and query in entry.value
    ):
        return True
    return any(
        child.role == "text" and child.value is not None and query in child.value
        for child in entry.children
    )


@dataclass(frozen=True)
class _Convert:
    entry: _Entry


@dataclass(frozen=True)
class _FinishNode:
    entry: _Entry
    start: int


@dataclass(frozen=True)
class _FinishFrame:
    entry: _Entry
    start: int


def _document_parts(
    roots: Sequence[_Entry],
) -> tuple[ObservationNode | ObservationFrame, ...]:
    targets: dict[int, FirefoxTarget] = {}
    for entry in _walk(roots):
        if not _needs_target(entry):
            continue
        target = entry.ref if entry.ref is not None else entry.choice
        if target is None:
            continue
        targets[id(entry)] = target
        if entry.ref is not None and entry.content_named:
            entry.name = entry.content_name
    parts: list[ObservationNode | ObservationFrame] = []
    work: list[_Convert | _FinishNode | _FinishFrame] = [
        _Convert(entry) for entry in reversed(roots)
    ]
    while work:
        operation = work.pop()
        if isinstance(operation, _Convert):
            entry = operation.entry
            if entry.role == "iframe":
                if entry.document is None or entry.ref is None:
                    parts.append(ObservationFrame(None))
                    continue
                work.append(_FinishFrame(entry, len(parts)))
                work.extend(_Convert(child) for child in reversed(entry.children))
                continue
            work.append(_FinishNode(entry, len(parts)))
            work.extend(_Convert(child) for child in reversed(entry.children))
            continue
        children = tuple(parts[operation.start :])
        del parts[operation.start :]
        entry = operation.entry
        if isinstance(operation, _FinishFrame):
            assert entry.document is not None
            parts.append(
                ObservationFrame(
                    ObservationDocument(children),
                    target=entry.ref,
                    url=entry.document.url,
                )
            )
            continue
        if entry.role == "text":
            parts.append(
                ObservationNode(role="text", name=entry.value, children=children)
            )
            continue
        node_children = list(children)
        if entry.value is not None:
            node_children.append(ObservationNode(role="text", name=entry.value))
        parts.append(
            ObservationNode(
                role=entry.role,
                name=entry.name,
                states=entry.states,
                target=targets.get(id(entry)),
                interactive=is_interactive_role(entry.role),
                children=tuple(node_children),
            )
        )
    return tuple(parts)


def _find_entry(roots: Sequence[_Entry], target: FirefoxTarget) -> _Entry | None:
    pending = list(reversed(roots))
    while pending:
        entry = pending.pop()
        if entry.ref == target:
            return entry
        pending.extend(reversed(entry.children))
    return None


def _observation_error(failure: BaseException) -> ObservationAdapterError:
    if isinstance(failure, _Stale):
        return ObservationAdapterError(ObservationAdapterFailure.TARGET_DETACHED)
    if isinstance(failure, (_Gone, _PageScriptError, _Malformed)):
        return ObservationAdapterError(ObservationAdapterFailure.ACCESSIBILITY_CAPTURE)
    return ObservationAdapterError(ObservationAdapterFailure.TRANSPORT)


def _page_failure(detail: str) -> DriverFailureError:
    return DriverFailureError(
        DiagnosticStage.TRANSPORT,
        SanitizedCause.ENGINE_PAGE_FAILURE,
        detail,
        OBSERVATION_FAILED,
    )


def _detached() -> ProtocolError:
    return ProtocolError(STALE_REF, "element is detached")


def _scoped(target: object) -> FirefoxTarget:
    if not isinstance(target, FirefoxTarget):
        raise _detached()
    return target


def _input_type(result: object) -> str | None:
    if result is None or isinstance(result, str):
        return result
    raise ProtocolError(
        OBSERVATION_FAILED, "the browser returned an invalid element inspection"
    )


def _inspection_payload(result: object) -> tuple[str | None, object | None]:
    if not isinstance(result, Mapping):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid element inspection"
        )
    payload = cast("Mapping[str, object]", result)
    return _input_type(payload.get("type")), payload.get("value")


def _box(value: object) -> DriverBox | None:
    if (
        not isinstance(value, list)
        or len(cast("list[object]", value)) != 4
        or not all(_number(item) for item in cast("list[object]", value))
    ):
        return None
    x, y, width, height = (float(item) for item in cast("list[float]", value))
    return DriverBox(x, y, width, height)


def _shift(box: DriverBox, offset: DriverPoint) -> DriverBox:
    return DriverBox(box.x + offset.x, box.y + offset.y, box.width, box.height)


class FirefoxPageReads:
    if TYPE_CHECKING:

        async def _reveal(self, tab_id: str, target: FirefoxTarget) -> None: ...

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        raise NotImplementedError

    def _handle(self, tab_id: str) -> str:
        raise NotImplementedError

    def _requests_holding(self, tab_id: str) -> int:
        raise NotImplementedError

    async def _run(
        self,
        tab_id: str,
        frame: int,
        source: str,
        arg: object | None = None,
        *,
        receiver: FirefoxTarget | None = None,
    ) -> object:
        if receiver is not None and receiver.frame != frame:
            raise _Stale
        outcome = await self._call(
            "page_run",
            {
                "tab": self._handle(tab_id),
                "frame": frame,
                "source": source,
                "receiver": None if receiver is None else receiver.marker(),
                "arg": _to_wire(arg),
            },
        )
        if not isinstance(outcome, dict):
            raise _Malformed
        result = cast("dict[str, object]", outcome)
        if "value" in result:
            return _from_wire(result["value"], frame)
        if result.get("stale") is True:
            raise _Stale
        if result.get("gone") is True:
            raise _Gone
        if result.get("unavailable") is True:
            raise _BrowserPage
        if result.get("viewer") is True:
            raise ViewerShown
        if "thrown" in result:
            raise _PageScriptError(str(result["thrown"]))
        raise _Malformed

    async def _live(
        self, tab_id: str, frame: int, targets: Sequence[FirefoxTarget]
    ) -> list[bool]:
        if not targets:
            return []
        found = await self._run(
            tab_id,
            frame,
            LIVE_SOURCE,
            [[target.document, target.handle] for target in targets],
        )
        if not isinstance(found, list) or len(cast("list[object]", found)) != len(
            targets
        ):
            raise _Malformed
        return [item is True for item in cast("list[object]", found)]

    async def _run_live(
        self,
        tab_id: str,
        frame: int,
        source: str,
        lists: Mapping[str, Sequence[FirefoxTarget]],
        options: Mapping[str, object],
    ) -> tuple[object, dict[str, list[int]]]:
        try:
            value = await self._run(tab_id, frame, source, {**lists, **options})
        except _Stale:
            kept = {
                name: [
                    index
                    for index, live in enumerate(
                        await self._live(tab_id, frame, targets)
                    )
                    if live
                ]
                for name, targets in lists.items()
            }
            if all(len(kept[name]) == len(lists[name]) for name in lists):
                raise
            value = await self._run(
                tab_id,
                frame,
                source,
                {
                    **{
                        name: [lists[name][index] for index in indices]
                        for name, indices in kept.items()
                    },
                    **options,
                },
            )
            return value, kept
        return value, {
            name: list(range(len(targets))) for name, targets in lists.items()
        }

    async def _connected(self, tab_id: str, target: FirefoxTarget) -> bool:
        try:
            return (
                await self._run(tab_id, target.frame, CONNECTED_SOURCE, receiver=target)
            ) is True
        except (_Stale, _Gone):
            return False

    async def _frame_parents(self, tab_id: str) -> dict[int, int | None]:
        found = await self._call("page_frames", {"tab": self._handle(tab_id)})
        parents: dict[int, int | None] = {}
        for item in cast("list[object]", found) if isinstance(found, list) else ():
            if not isinstance(item, dict):
                continue
            frame = cast("dict[str, object]", item).get("frame")
            parent = cast("dict[str, object]", item).get("parent")
            if type(frame) is int and (parent is None or type(parent) is int):
                parents[cast("int", frame)] = cast("int | None", parent)
        return parents

    async def _frame_urls(self, tab_id: str) -> dict[int, str]:
        found = await self._call("page_frames", {"tab": self._handle(tab_id)})
        urls: dict[int, str] = {}
        for item in cast("list[object]", found) if isinstance(found, list) else ():
            if isinstance(item, dict):
                frame = cast("dict[str, object]", item).get("frame")
                url = cast("dict[str, object]", item).get("url")
                if type(frame) is int and isinstance(url, str):
                    urls[cast("int", frame)] = url
        return urls

    async def _frame_offset(self, tab_id: str, frame: int) -> DriverPoint | None:
        if frame == TOP_FRAME:
            return PAGE_ORIGIN
        parents = await self._frame_parents(tab_id)
        x = y = 0.0
        current = frame
        while current != TOP_FRAME:
            parent = parents.get(current)
            if parent is None:
                return None
            try:
                origin = await self._run(tab_id, parent, FRAME_ORIGIN_SOURCE, current)
            except (_Stale, _Gone, _PageScriptError, _Malformed):
                return None
            if (
                not isinstance(origin, list)
                or len(cast("list[object]", origin)) != 2
                or not all(_number(item) for item in cast("list[object]", origin))
            ):
                return None
            x += float(cast("list[float]", origin)[0])
            y += float(cast("list[float]", origin)[1])
            current = parent
        return DriverPoint(x, y)

    async def _bounding_box(
        self, tab_id: str, target: FirefoxTarget
    ) -> DriverBox | None:
        box = _box(await self._run(tab_id, target.frame, BOX_SOURCE, receiver=target))
        if box is None:
            return None
        offset = await self._frame_offset(tab_id, target.frame)
        return None if offset is None else _shift(box, offset)

    async def _tab_url(self, tab_id: str) -> str:
        described = await self._call("describe_tab", {"tab": self._handle(tab_id)})
        url = (
            cast("dict[str, object]", described).get("url")
            if isinstance(described, dict)
            else None
        )
        if not isinstance(url, str):
            raise _Malformed
        return url

    async def _observe_frame(
        self,
        tab_id: str,
        frame: int,
        lookup: Mapping[str, object] | None,
        wait_seconds: float,
    ) -> _FrameSnapshot:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + wait_seconds
        spec = {
            "interactive": sorted(INTERACTIVE_ROLES),
            "valueRoles": sorted(VALUE_CARRYING_ROLES),
            "lookup": None if lookup is None else dict(lookup),
        }
        while True:
            found = await self._run(tab_id, frame, OBSERVE_SOURCE, spec)
            if not isinstance(found, dict):
                raise _Malformed
            observed = cast("dict[str, object]", found)
            if observed.get("ready") is True:
                document = observed.get("document")
                url = observed.get("url")
                if not isinstance(document, str) or not isinstance(url, str):
                    raise _Malformed
                return _FrameSnapshot(
                    frame, url, _entries(observed.get("entries"), frame, document)
                )
            if observed.get("ready") is not False:
                raise _Malformed
            if loop.time() >= deadline:
                raise _Gone
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def _observe(
        self, tab_id: str, lookup: Mapping[str, object] | None
    ) -> _FrameSnapshot:
        top = await self._observe_frame(
            tab_id, TOP_FRAME, lookup, engine_timeout_ms() / 1000
        )
        urls: dict[int, str] | None = None
        pending = [top]
        while pending:
            snapshot = pending.pop()
            holders = [
                entry
                for entry in _walk_frames(snapshot.roots)
                if entry.ref is not None and entry.frame is not None
            ]
            children = await asyncio.gather(
                *(
                    self._observe_child(tab_id, cast("int", holder.frame), lookup)
                    for holder in holders
                )
            )
            for holder, child in zip(holders, children, strict=True):
                if child is None:
                    if urls is None:
                        urls = await self._frame_urls(tab_id)
                    child = _FrameSnapshot(
                        cast("int", holder.frame),
                        urls.get(cast("int", holder.frame), ""),
                        [],
                    )
                else:
                    pending.append(child)
                holder.document = child
                holder.children = child.roots
        return top

    async def _observe_child(
        self, tab_id: str, frame: int, lookup: Mapping[str, object] | None
    ) -> _FrameSnapshot | None:
        try:
            return await self._observe_frame(tab_id, frame, lookup, FRAME_READY_SECONDS)
        except (_Stale, _Gone, _PageScriptError, _Malformed):
            return None

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        try:
            snapshot = await self._observe(tab_id, None)
            if target is None:
                parts = _document_parts(snapshot.roots)
                if (
                    len(parts) == 1
                    and isinstance(parts[0], ObservationNode)
                    and parts[0].role == "document"
                ):
                    document = ObservationDocument(parts)
                else:
                    document = ObservationDocument(
                        (ObservationNode(role="document", children=parts),)
                    )
            else:
                if not isinstance(target, FirefoxTarget):
                    raise ObservationAdapterError(
                        ObservationAdapterFailure.TARGET_DETACHED
                    )
                entry = _find_entry(snapshot.roots, target)
                if entry is None:
                    if not await self._connected(tab_id, target):
                        raise ObservationAdapterError(
                            ObservationAdapterFailure.TARGET_DETACHED
                        )
                    document = ObservationDocument(())
                else:
                    document = ObservationDocument(_document_parts([entry]))
            return ObservationPage(await self._tab_url(tab_id), document)
        except _BrowserPage:
            raise ObservationAdapterError(
                ObservationAdapterFailure.BROWSER_PAGE
            ) from None
        except ViewerShown:
            raise ObservationAdapterError(
                ObservationAdapterFailure.FILE_VIEWER
            ) from None
        except (ObservationAdapterError, DeadlineExpired, ProtocolError):
            raise
        except Exception as error:  # noqa: BLE001
            raise _observation_error(error) from None

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]:
        selected_kind = parse_observation_lookup_kind(kind)
        if selected_kind is None or (
            limit is not None and (type(limit) is not int or limit <= 0)
        ):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        if not isinstance(query, str) or (
            name is not None and not isinstance(name, str)
        ):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        kind = selected_kind
        wanted_role = " ".join(query.split()).lower()
        wanted_name = None if name is None else " ".join(name.split()).lower()
        if kind is ObservationLookupKind.ROLE and wanted_role not in ARIA_ROLES:
            return ()
        lookup: dict[str, object] = {"kind": "text", "query": query, "name": None}
        candidate: Callable[[_Entry], bool] = lambda _entry: True
        if kind is ObservationLookupKind.ROLE:
            lookup = {"kind": "role", "query": wanted_role, "name": wanted_name}
            candidate = lambda entry: entry.role == wanted_role
        elif kind is ObservationLookupKind.LABEL:
            lookup = {"kind": "label", "query": query, "name": None}
            candidate = lambda entry: entry.role in LABEL_CONTROL_ROLES

        try:
            snapshot = await self._observe(tab_id, lookup)
            return self._matches(
                _walk(snapshot.roots),
                kind,
                query,
                wanted_name,
                candidate,
                limit,
            )
        except _BrowserPage:
            raise ObservationAdapterError(
                ObservationAdapterFailure.BROWSER_PAGE
            ) from None
        except ViewerShown:
            raise ObservationAdapterError(
                ObservationAdapterFailure.FILE_VIEWER
            ) from None
        except (ObservationAdapterError, DeadlineExpired, ProtocolError):
            raise
        except Exception as error:  # noqa: BLE001
            raise _observation_error(error) from None

    @staticmethod
    def _matches(
        ordered: Sequence[_Entry],
        kind: ObservationLookupKind,
        query: str,
        wanted_name: str | None,
        candidate: Callable[[_Entry], bool],
        limit: int | None,
    ) -> tuple[ObservationMatch, ...]:
        wanted = [entry for entry in ordered if candidate(entry)]
        resolved: dict[int, FirefoxTarget] = {}
        for entry in wanted:
            if entry.ref is not None:
                if (
                    kind is not ObservationLookupKind.ROLE
                    or wanted_name is None
                    or entry.name is None
                    or entry.name.lower() == wanted_name
                ):
                    resolved[id(entry)] = entry.ref
            elif entry.choice is not None and kind is not ObservationLookupKind.TEXT:
                resolved[id(entry)] = entry.choice
        if kind is ObservationLookupKind.ROLE:
            for entry in wanted:
                if entry.content_named and id(entry) in resolved:
                    entry.name = entry.content_name
        mismatched: list[_Entry] = []
        matched: set[int] = set()
        for entry in wanted:
            if (
                kind is not ObservationLookupKind.ROLE
                or wanted_name is None
                or (entry.name is not None and entry.name.lower() == wanted_name)
            ):
                matched.add(id(entry))
            else:
                mismatched.append(entry)
        located = {
            id(entry): resolved[id(entry)]
            for entry in wanted
            if id(entry) in matched and id(entry) in resolved and entry.hit is True
        }
        if kind is not ObservationLookupKind.ROLE:
            for entry in wanted:
                if (
                    entry.content_named
                    and entry.ref is not None
                    and id(entry) in located
                ):
                    entry.name = entry.content_name
        found: list[ObservationMatch] = []
        for entry in wanted:
            if id(entry) not in matched:
                continue
            target = located.get(id(entry))
            if target is not None:
                found.append(
                    ObservationMatch(
                        entry.role,
                        entry.name,
                        target,
                        _entry_text(entry)
                        if kind is ObservationLookupKind.TEXT
                        else None,
                    )
                )
            elif (
                kind is ObservationLookupKind.ROLE
                or (kind is ObservationLookupKind.LABEL and entry.name == query)
                or (
                    kind is ObservationLookupKind.TEXT
                    and _entry_contains_text(entry, query)
                )
            ):
                found.append(ObservationMatch(entry.role, entry.name, None))
        if not any(match.addressable for match in found):
            found.extend(
                ObservationMatch(entry.role, entry.name, name_mismatch=True)
                for entry in mismatched
            )
        return collect_find_matches(found, limit)

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        if not isinstance(target, FirefoxTarget):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        try:
            if not await self._connected(tab_id, target):
                raise ObservationAdapterError(ObservationAdapterFailure.TARGET_DETACHED)
            result = await self._run(
                tab_id, target.frame, LINK_URL_SCRIPT, receiver=target
            )
        except _BrowserPage:
            raise ObservationAdapterError(
                ObservationAdapterFailure.BROWSER_PAGE
            ) from None
        except ViewerShown:
            raise ObservationAdapterError(
                ObservationAdapterFailure.FILE_VIEWER
            ) from None
        except (ObservationAdapterError, DeadlineExpired, ProtocolError):
            raise
        except Exception as error:  # noqa: BLE001
            raise _observation_error(error) from None
        if result is not None and not isinstance(result, str):
            raise ObservationAdapterError(
                ObservationAdapterFailure.ACCESSIBILITY_CAPTURE
            )
        return result

    async def _wait_until(
        self, timeout_ms: int, description: str, condition: Callable[[], object]
    ) -> None:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout_ms / 1000
        while True:
            result = condition()
            if asyncio.iscoroutine(result):
                result = await result
            if result is True:
                return
            if loop.time() >= deadline:
                raise ProtocolError(WAIT_TIMEOUT, f"{description} wait timed out")
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        element = _scoped(target)

        async def visible() -> bool:
            try:
                result = await self._run(
                    tab_id, element.frame, VISIBILITY_SCRIPT, receiver=element
                )
            except Exception as error:  # noqa: BLE001
                await self._element_failure(
                    tab_id, error, element, "element state could not be read"
                )
            if result is True:
                return state is ElementWaitState.VISIBLE
            if result is False:
                return state is ElementWaitState.HIDDEN
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned an invalid element state"
            )

        await self._wait_until(timeout_ms, "element", visible)

    async def _element_failure(
        self,
        tab_id: str,
        error: BaseException,
        target: FirefoxTarget | None,
        detail: str,
    ) -> NoReturn:
        if isinstance(error, (ProtocolError, DeadlineExpired)):
            raise error
        if target is not None and (
            isinstance(error, _Stale) or not await self._connected(tab_id, target)
        ):
            raise _detached() from None
        raise _page_failure(detail) from None

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        async def url_matches() -> bool:
            return fnmatchcase(await self._tab_url(tab_id), url_glob)

        await self._wait_until(timeout_ms, "URL", url_matches)

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        async def text_present() -> bool:
            try:
                rendered = await self._rendered_body(tab_id, TOP_FRAME)
            except (_Stale, _Gone):
                return False
            except ViewerShown:
                rendered = await self._viewer_text(tab_id, 0)
            except Exception as error:  # noqa: BLE001
                await self._element_failure(
                    tab_id, error, None, PAGE_TEXT_FAILURE_DETAIL
                )
            if rendered is None:
                return False
            return text in normalize_rendered_text(render_page_text(rendered))

        await self._wait_until(timeout_ms, "text", text_present)

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        control_targets = tuple(_scoped(control) for control in controls)
        media_targets = tuple(_scoped(item) for item in media)
        if target is not None:
            root = _scoped(target)
            try:
                return await self._rendered_root(
                    tab_id, root.frame, root, control_targets, media_targets
                )
            except Exception as error:  # noqa: BLE001
                await self._element_failure(
                    tab_id, error, root, "rendered element text could not be read"
                )
        loop = asyncio.get_running_loop()
        deadline = loop.time() + engine_timeout_ms() / 1000
        while True:
            try:
                rendered = await self._rendered_body(
                    tab_id, TOP_FRAME, control_targets, media_targets
                )
            except ViewerShown:
                shown = await self._viewer_text(tab_id, engine_timeout_ms() // 2)
                if shown is None:
                    raise ProtocolError(WAIT_TIMEOUT, VIEWER_LOADING_DETAIL) from None
                return shown
            except Exception as error:  # noqa: BLE001
                await self._element_failure(
                    tab_id, error, None, PAGE_TEXT_FAILURE_DETAIL
                )
            if rendered is not None:
                return rendered
            if loop.time() >= deadline:
                raise _page_failure(PAGE_TEXT_FAILURE_DETAIL)
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def _viewer_text(
        self, tab_id: str, wait_ms: int
    ) -> DriverRenderedText | None:
        text = viewer_text(
            await self._call(
                "viewer_text",
                {
                    "tab": self._handle(tab_id),
                    "waitMs": wait_ms,
                    "maxChars": HARD_OUTPUT_BYTES,
                },
            )
        )
        return None if text is None else DriverRenderedText((DriverTextChunk(text),))

    async def _viewer_view(
        self,
        tab_id: str,
        region: DriverBox | None,
        marks: int,
        media: int,
    ) -> DriverView:
        frame = viewer_frame(
            await self._call("viewer_view", {"tab": self._handle(tab_id)})
        )
        area: DriverBox | None = frame.viewport
        if region is not None:
            area = intersect(pixel_aligned(frame.viewport, region), frame.viewport)
            if area is None:
                raise ProtocolError(NOT_FOUND, "the region has no visible area")
        scale = (
            frame.scale
            if region is None
            else max(
                frame.scale,
                look_zoom(
                    area.width,
                    area.height,
                    max_edge=LOOK_MAX_EDGE,
                    max_zoom=LOOK_MAX_ZOOM,
                    zoom_edge=LOOK_ZOOM_EDGE,
                ),
            )
        )
        return DriverView(
            png=await self._image(tab_id, area, scale),
            width=max(1, round(area.width)),
            height=max(1, round(area.height)),
            marks=(None,) * marks,
            origin=DriverPoint(area.x - frame.viewport.x, area.y - frame.viewport.y),
            scroll=frame.scroll,
            media=(None,) * media,
        )

    async def _rendered_body(
        self,
        tab_id: str,
        frame: int,
        controls: Sequence[FirefoxTarget] = (),
        media: Sequence[FirefoxTarget] = (),
    ) -> DriverRenderedText | None:
        return await self._rendered(tab_id, frame, None, controls, media)

    async def _rendered_root(
        self,
        tab_id: str,
        frame: int,
        root: FirefoxTarget,
        controls: Sequence[FirefoxTarget] = (),
        media: Sequence[FirefoxTarget] = (),
    ) -> DriverRenderedText:
        rendered = await self._rendered(tab_id, frame, root, controls, media)
        if rendered is None:
            raise _Malformed
        return rendered

    async def _rendered(
        self,
        tab_id: str,
        frame: int,
        root: FirefoxTarget | None,
        controls: Sequence[FirefoxTarget],
        media: Sequence[FirefoxTarget],
    ) -> DriverRenderedText | None:
        scoped_controls = [control for control in controls if control.frame == frame]
        scoped_media = [item for item in media if item.frame == frame]
        source = RENDERED_BODY_SOURCE if root is None else RENDERED_ELEMENT_SOURCE
        lists = {"controls": scoped_controls, "media": scoped_media}
        try:
            found = await self._run(tab_id, frame, source, lists, receiver=root)
        except _Stale:
            if root is not None and not await self._connected(tab_id, root):
                raise
            alive_controls = await self._live(tab_id, frame, scoped_controls)
            alive_media = await self._live(tab_id, frame, scoped_media)
            scoped_controls = [
                item for item, live in zip(scoped_controls, alive_controls) if live
            ]
            scoped_media = [
                item for item, live in zip(scoped_media, alive_media) if live
            ]
            found = await self._run(
                tab_id,
                frame,
                source,
                {"controls": scoped_controls, "media": scoped_media},
                receiver=root,
            )
        if found is None:
            return None
        if not isinstance(found, dict):
            raise _Malformed
        payload = cast("dict[str, object]", found)
        frames = payload.get("frames")
        raw_parts = payload.get("parts")
        if not isinstance(frames, list) or not isinstance(raw_parts, list):
            raise _Malformed
        frame_ids = cast("list[object]", frames)
        marked = [*scoped_controls, *scoped_media]
        parts: list[DriverTextChunk | DriverControlMark | DriverChildFrame] = []
        for raw in cast("list[object]", raw_parts):
            if not isinstance(raw, dict):
                raise _Malformed
            part = cast("dict[str, object]", raw)
            text = part.get("text")
            if isinstance(text, str):
                parts.append(DriverTextChunk(text))
                continue
            control_index = part.get("control")
            if control_index is not None:
                if type(control_index) is not int or not 0 <= control_index < len(
                    marked
                ):
                    raise _Malformed
                value = part.get("value")
                placeholder = part.get("placeholder")
                shown = part.get("shown")
                if not all(
                    item is None or isinstance(item, str)
                    for item in (value, placeholder, shown)
                ):
                    raise _Malformed
                parts.append(
                    DriverControlMark(
                        marked[control_index],
                        cast("str | None", value),
                        cast("str | None", placeholder),
                        cast("str | None", shown),
                    )
                )
                continue
            frame_index = part.get("frame")
            if type(frame_index) is not int:
                raise _Malformed
            document: DriverRenderedText | None = None
            child = (
                frame_ids[frame_index] if 0 <= frame_index < len(frame_ids) else None
            )
            if type(child) is int:
                document = await self._rendered_child(
                    tab_id, cast("int", child), controls, media
                )
            parts.append(DriverChildFrame(document))
        return DriverRenderedText(tuple(parts))

    async def _rendered_child(
        self,
        tab_id: str,
        frame: int,
        controls: Sequence[FirefoxTarget],
        media: Sequence[FirefoxTarget],
    ) -> DriverRenderedText | None:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + FRAME_READY_SECONDS
        while True:
            try:
                rendered = await self._rendered_body(tab_id, frame, controls, media)
            except (_Stale, _Gone, _PageScriptError, _Malformed):
                return None
            if rendered is not None or loop.time() >= deadline:
                return rendered
            await asyncio.sleep(WAIT_POLL_SECONDS)

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        try:
            return await asyncio.wait_for(
                self._run(tab_id, TOP_FRAME, script, argument),
                engine_timeout_ms() / 1000,
            )
        except TimeoutError:
            raise DeadlineExpired from None
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the page script could not run"
            )

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        self._handle(tab_id)
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout_ms / 1000
        replaced = False
        while True:
            remaining_ms = int((deadline - loop.time()) * 1000)
            if remaining_ms <= 0:
                return
            if self._requests_holding(tab_id):
                await asyncio.sleep(min(WAIT_POLL_SECONDS, remaining_ms / 1000))
                continue
            try:
                await self._run(
                    tab_id,
                    TOP_FRAME,
                    SETTLE_SCRIPT,
                    {"quietMs": min(quiet_ms, remaining_ms), "maxMs": remaining_ms},
                )
            except ViewerShown:
                return
            except (ProtocolError, DeadlineExpired):
                raise
            except _Gone:
                if replaced:
                    await asyncio.sleep(REPLACEMENT_POLL_SECONDS)
                replaced = True
                continue
            except Exception:  # noqa: BLE001
                await asyncio.sleep(WAIT_POLL_SECONDS)
                continue
            if not self._requests_holding(tab_id):
                return

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        element = _scoped(target)
        if kind is ElementInspectionKind.ATTRIBUTE and attribute_name is None:
            raise RuntimeError("attribute inspection requires a name")
        try:
            if kind is ElementInspectionKind.TEXT:
                input_type = _input_type(
                    await self._run(
                        tab_id, element.frame, INPUT_TYPE_SCRIPT, receiver=element
                    )
                )
                return DriverElementTextInspection(
                    input_type=input_type,
                    rendered_text=await self._rendered_root(
                        tab_id, element.frame, element
                    ),
                )
            if kind is ElementInspectionKind.VALUE:
                input_type, value = _inspection_payload(
                    await self._run(
                        tab_id, element.frame, VALUE_SCRIPT, receiver=element
                    )
                )
                if not isinstance(value, str):
                    raise ProtocolError(
                        NOT_FOUND, "the observed element has no current value"
                    )
                return DriverElementValueInspection(input_type=input_type, value=value)
            assert attribute_name is not None
            input_type, value = _inspection_payload(
                await self._run(
                    tab_id,
                    element.frame,
                    ATTRIBUTE_SCRIPT,
                    attribute_name,
                    receiver=element,
                )
            )
            if not isinstance(value, str):
                return DriverElementAttributeMissing(input_type=input_type)
            return DriverElementAttributeInspection(input_type=input_type, value=value)
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, element, "element inspection failed"
            )

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        targets = tuple(_scoped(dialog) for dialog in dialogs)
        try:
            result = await self._run(
                tab_id,
                TOP_FRAME,
                INERTNESS_SCRIPT,
                {
                    "dialogs": [
                        target if target.frame == TOP_FRAME else None
                        for target in targets
                    ],
                    "explicit": bool(targets),
                    "limit": INERT_SCAN_LIMIT,
                },
            )
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the page's dialogs could not be read"
            )
        return driver_inertness(result, len(targets) if targets else None)

    async def consent_handler_busy(self, tab_id: str) -> bool:
        try:
            result = await self._run(tab_id, TOP_FRAME, CONSENT_HANDLER_BUSY_SOURCE)
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the consent handler's progress could not be read"
            )
        return result is True

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        dialog_target = _scoped(dialog)
        scoped = tuple(_scoped(target) for target in targets)
        if dialog_target.frame != TOP_FRAME:
            return (False,) * len(scoped)
        try:
            result = await self._run(
                tab_id,
                TOP_FRAME,
                BEHIND_DIALOG_SCRIPT,
                {
                    "dialog": dialog_target,
                    "targets": [
                        target if target.frame == TOP_FRAME else None
                        for target in scoped
                    ],
                },
            )
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, None, "the page's dialogs could not be read"
            )
        if (
            not isinstance(result, list)
            or len(cast("list[object]", result)) != len(scoped)
            or not all(type(item) is bool for item in cast("list[object]", result))
        ):
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned invalid dialogs"
            )
        return tuple(cast("list[bool]", result))

    @staticmethod
    def _by_frame(targets: Sequence[object]) -> dict[int, list[int]]:
        frames: dict[int, list[int]] = {}
        for index, target in enumerate(targets):
            if isinstance(target, FirefoxTarget):
                frames.setdefault(target.frame, []).append(index)
        return frames

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        matches: list[int | None] = [None] * len(found)
        known_frames = self._by_frame(known)
        for frame, found_indices in self._by_frame(found).items():
            known_indices = known_frames.get(frame, [])
            if not known_indices:
                continue
            try:
                positions, kept = await self._run_live(
                    tab_id,
                    frame,
                    SAME_ELEMENTS_SCRIPT,
                    {
                        "known": [
                            cast("FirefoxTarget", known[index])
                            for index in known_indices
                        ],
                        "found": [
                            cast("FirefoxTarget", found[index])
                            for index in found_indices
                        ],
                    },
                    {},
                )
            except (ProtocolError, DeadlineExpired):
                raise
            except Exception:  # noqa: BLE001, S112
                continue
            live_known = [known_indices[index] for index in kept["known"]]
            live_found = [found_indices[index] for index in kept["found"]]
            if not isinstance(positions, list) or len(
                cast("list[object]", positions)
            ) != len(live_found):
                continue
            for index, position in zip(
                live_found, cast("list[object]", positions), strict=True
            ):
                if type(position) is int and 0 <= position < len(live_known):
                    matches[index] = live_known[position]
        return tuple(matches)

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        if not isinstance(around, FirefoxTarget):
            return False
        try:
            finished = await self._run(
                tab_id,
                around.frame,
                NEAR_ANIMATIONS_SCRIPT,
                {"around": around, "margin": margin_px, "maxMs": timeout_ms},
            )
        except (ProtocolError, DeadlineExpired):
            raise
        except Exception:  # noqa: BLE001
            return False
        return finished is True

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        texts: list[str | None] = [None] * len(targets)
        for frame, indices in self._by_frame(targets).items():
            try:
                found, kept = await self._run_live(
                    tab_id,
                    frame,
                    ROW_TEXT_SCRIPT,
                    {
                        "elements": [
                            cast("FirefoxTarget", targets[index]) for index in indices
                        ]
                    },
                    {"limit": ROW_TEXT_SCAN_CHARS},
                )
            except (ProtocolError, DeadlineExpired):
                raise
            except Exception:  # noqa: BLE001, S112
                continue
            live = [indices[index] for index in kept["elements"]]
            if not isinstance(found, list) or len(cast("list[object]", found)) != len(
                live
            ):
                continue
            for index, text in zip(live, cast("list[object]", found), strict=True):
                if isinstance(text, str):
                    texts[index] = text
        return tuple(texts)

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        placements: list[DriverPlacement | None] = [None] * len(targets)
        frames = {TOP_FRAME: [], **self._by_frame(targets)}
        scroll: DriverPoint | None = None
        viewport: DriverPoint | None = None
        for frame, indices in frames.items():
            framed = frame != TOP_FRAME
            try:
                value, kept = await self._run_live(
                    tab_id,
                    frame,
                    GEOMETRY_SCRIPT,
                    {
                        "elements": [
                            cast("FirefoxTarget", targets[index]) for index in indices
                        ]
                    },
                    {"framed": framed, "shown": shown},
                )
            except (ProtocolError, DeadlineExpired):
                raise
            except Exception:  # noqa: BLE001
                if framed:
                    continue
                raise ProtocolError(
                    OBSERVATION_FAILED, "the page's geometry could not be read"
                ) from None
            indices = [indices[index] for index in kept["elements"]]
            geometry = cast("list[object]", value) if isinstance(value, list) else []
            valid = (
                len(geometry) == 3
                and isinstance(geometry[1], list)
                and len(cast("list[object]", geometry[1])) == len(indices)
            )
            if framed and not valid:
                continue
            if not valid:
                raise ProtocolError(
                    OBSERVATION_FAILED, "the browser returned invalid geometry"
                )
            if not framed:
                scroll = scroll_point(geometry[0])
                viewport = scroll_point(geometry[2])
            measured = [
                driver_placement(placement)
                for placement in cast("list[object]", geometry[1])
            ]
            if framed:
                offset = await self._frame_offset(tab_id, frame)
                measured = [
                    None
                    if placement is None or offset is None
                    else dataclasses.replace(
                        placement,
                        view=DriverPoint(
                            placement.view.x + offset.x, placement.view.y + offset.y
                        ),
                    )
                    for placement in measured
                ]
            for index, placement in zip(indices, measured, strict=True):
                placements[index] = placement
        assert scroll is not None
        return DriverGeometry(scroll, tuple(placements), viewport)

    async def _uncovered_box(
        self, tab_id: str, target: FirefoxTarget, area: DriverBox
    ) -> DriverBox | None:
        try:
            if (
                await self._run(tab_id, target.frame, UNCOVERED_SCRIPT, receiver=target)
                is not True
            ):
                return None
            box = intersect(await self._bounding_box(tab_id, target), area)
        except (ProtocolError, DeadlineExpired):
            raise
        except Exception:  # noqa: BLE001
            return None
        if box is None or min(box.width, box.height) < MIN_MARK_SIDE:
            return None
        return DriverBox(box.x - area.x, box.y - area.y, box.width, box.height)

    async def _clickables(
        self,
        tab_id: str,
        frame: int,
        area: DriverBox,
        marks: Sequence[FirefoxTarget],
        root: FirefoxTarget | None,
        limit: int = LOOK_CLICKABLE_LIMIT,
    ) -> tuple[tuple[DriverClickable, ...], frozenset[int]]:
        found = await self._run(
            tab_id,
            frame,
            CLICKABLES_SOURCE,
            {
                "marks": list(marks),
                "limit": limit,
                "budget": CLICKABLE_SCAN_BUDGET,
                "root": root,
            },
        )
        payload = cast("dict[str, object]", found) if isinstance(found, dict) else {}
        elements = payload.get("found")
        described = payload.get("described")
        details = (
            cast("dict[str, object]", described).get("details")
            if isinstance(described, dict)
            else None
        )
        absorbed = (
            cast("dict[str, object]", described).get("absorbed")
            if isinstance(described, dict)
            else None
        )
        if (
            not isinstance(elements, list)
            or not isinstance(details, list)
            or len(cast("list[object]", details)) != len(cast("list[object]", elements))
            or not isinstance(absorbed, list)
            or not all(type(index) is int for index in cast("list[object]", absorbed))
        ):
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned invalid clickable elements"
            )
        offset = PAGE_ORIGIN
        if frame != TOP_FRAME:
            measured = await self._frame_offset(tab_id, frame)
            if measured is None:
                return (), frozenset()
            offset = measured
        clickables: list[DriverClickable] = []
        for element, detail in zip(
            cast("list[object]", elements), cast("list[object]", details), strict=True
        ):
            if not isinstance(element, FirefoxTarget) or not isinstance(detail, list):
                continue
            fields = cast("list[object]", detail)
            if len(fields) != 5 or not all(_number(item) for item in fields[:4]):
                continue
            x, y, width, height = (float(cast("float", item)) for item in fields[:4])
            name = fields[4]
            box = intersect(DriverBox(x + offset.x, y + offset.y, width, height), area)
            if box is None:
                continue
            clickables.append(
                DriverClickable(
                    target=element,
                    box=DriverBox(
                        box.x - area.x, box.y - area.y, box.width, box.height
                    ),
                    name=name if isinstance(name, str) and name else None,
                )
            )
        return tuple(clickables), frozenset(cast("list[int]", absorbed))

    async def _frames_within(self, tab_id: str, area: DriverBox) -> list[int]:
        frames: list[int] = []
        pending: list[tuple[int, DriverPoint]] = [(TOP_FRAME, PAGE_ORIGIN)]
        while pending and len(frames) < LOOK_FRAME_LIMIT:
            frame, offset = pending.pop(0)
            try:
                holders = await self._run(tab_id, frame, FRAME_BOXES_SOURCE)
            except (ProtocolError, DeadlineExpired):
                raise
            except Exception:  # noqa: BLE001, S112
                continue
            for holder in (
                cast("list[object]", holders) if isinstance(holders, list) else ()
            ):
                if (
                    not isinstance(holder, list)
                    or len(cast("list[object]", holder)) != 5
                ):
                    continue
                child, *box = cast("list[object]", holder)
                local = _box(box)
                if type(child) is not int or local is None:
                    continue
                shown = intersect(_shift(local, offset), area)
                if shown is None:
                    continue
                child_offset = await self._frame_offset(tab_id, cast("int", child))
                if child_offset is None:
                    continue
                frames.append(cast("int", child))
                pending.append((cast("int", child), child_offset))
        return frames[:LOOK_FRAME_LIMIT]

    async def _saveable_media(
        self,
        tab_id: str,
        media: Sequence[FirefoxTarget],
        controls: Sequence[FirefoxTarget],
        root: FirefoxTarget | None,
    ) -> tuple[bool, ...]:
        saveable = [False] * len(media)
        for frame, indices in self._by_frame(media).items():
            try:
                found = await self._run(
                    tab_id,
                    frame,
                    SAVEABLE_MEDIA_SCRIPT,
                    {
                        "media": [media[index] for index in indices],
                        "controls": [
                            control for control in controls if control.frame == frame
                        ],
                        "root": root
                        if root is not None and root.frame == frame
                        else None,
                    },
                )
            except (ProtocolError, DeadlineExpired):
                raise
            except Exception:  # noqa: BLE001, S112
                continue
            if not isinstance(found, list) or len(cast("list[object]", found)) != len(
                indices
            ):
                continue
            for index, shown in zip(indices, cast("list[object]", found), strict=True):
                saveable[index] = shown is True
        return tuple(saveable)

    async def _device_scale(self, tab_id: str) -> float:
        scale = await self._run(tab_id, TOP_FRAME, SCALE_SOURCE)
        if not _number(scale) or cast("float", scale) <= 0:
            raise _Malformed
        return float(cast("float", scale))

    async def _image(
        self, tab_id: str, area: DriverBox, scale: float | None = None
    ) -> bytes:
        if scale is None:
            scale = await self._device_scale(tab_id)
        captured = await self._call(
            "page_image",
            {
                "tab": self._handle(tab_id),
                "rect": {
                    "x": area.x,
                    "y": area.y,
                    "width": area.width,
                    "height": area.height,
                },
                "scale": scale,
            },
        )
        png = (
            cast("dict[str, object]", captured).get("png")
            if isinstance(captured, dict)
            else None
        )
        if not isinstance(png, str):
            raise _Malformed
        try:
            return base64.b64decode(png, validate=True)
        except (binascii.Error, ValueError):
            raise _Malformed from None

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        try:
            viewport = viewport_box(await self._run(tab_id, TOP_FRAME, VIEWPORT_SCRIPT))
            area = intersect(pixel_aligned(VIEWPORT_ORIGIN_BOX, box), viewport)
            if area is None:
                return None
            return await self._image(tab_id, area, CSS_PIXEL_SCALE)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return None

    async def _region_scale(self, tab_id: str, area: DriverBox) -> float:
        return max(
            await self._device_scale(tab_id),
            look_zoom(
                area.width,
                area.height,
                max_edge=LOOK_MAX_EDGE,
                max_zoom=LOOK_MAX_ZOOM,
                zoom_edge=LOOK_ZOOM_EDGE,
            ),
        )

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        scoped_target = None if target is None else _scoped(target)
        mark_targets = tuple(_scoped(mark) for mark in marks)
        media_targets = tuple(_scoped(item) for item in media)
        try:
            await self._run(
                tab_id,
                TOP_FRAME,
                LOOK_SETTLE_SCRIPT,
                {"quietMs": LOOK_QUIET_MS, "maxMs": LOOK_SETTLE_MS},
            )
            viewport = viewport_box(await self._run(tab_id, TOP_FRAME, VIEWPORT_SCRIPT))
            area = viewport
            target_box = viewport
            scroll = PAGE_ORIGIN
            if scoped_target is None:
                scroll = scroll_point(await self._run(tab_id, TOP_FRAME, SCROLL_SCRIPT))
            else:
                await self._reveal(tab_id, scoped_target)
                measured = await self._bounding_box(tab_id, scoped_target)
                visible = intersect(measured, viewport)
                if visible is None or measured is None:
                    raise ProtocolError(NOT_FOUND, "the ref has no visible area")
                area, target_box = visible, measured
            if region is not None:
                area = intersect(pixel_aligned(target_box, region), area)
                if area is None:
                    raise ProtocolError(NOT_FOUND, "the region has no visible area")
            boxes = list(
                await asyncio.gather(
                    *(self._uncovered_box(tab_id, mark, area) for mark in mark_targets)
                )
            )
            candidates = [
                index
                for index, (mark, box) in enumerate(
                    zip(mark_targets, boxes, strict=True)
                )
                if box is not None and mark.frame == TOP_FRAME
            ]
            root = (
                scoped_target
                if scoped_target is not None and scoped_target.frame == TOP_FRAME
                else None
            )
            same: object = []
            if root is not None:
                same = await self._run(
                    tab_id,
                    TOP_FRAME,
                    SAME_ELEMENT_SCRIPT,
                    {
                        "target": root,
                        "marks": [mark_targets[index] for index in candidates],
                    },
                )
            itself = [
                index
                for index in (
                    cast("list[object]", same) if isinstance(same, list) else ()
                )
                if type(index) is int
            ]
            clickables, absorbed = await self._clickables(
                tab_id,
                TOP_FRAME,
                area,
                [mark_targets[index] for index in candidates],
                root,
            )
            hidden = {
                candidates[cast("int", index)]
                for index in (*absorbed, *itself)
                if cast("int", index) < len(candidates)
            }
            if scoped_target is None:
                for frame in await self._frames_within(tab_id, area):
                    if len(clickables) >= LOOK_CLICKABLE_LIMIT:
                        break
                    framed = [
                        index
                        for index, (mark, box) in enumerate(
                            zip(mark_targets, boxes, strict=True)
                        )
                        if box is not None and mark.frame == frame
                    ]
                    try:
                        found, swallowed = await self._clickables(
                            tab_id,
                            frame,
                            area,
                            [mark_targets[index] for index in framed],
                            None,
                            LOOK_CLICKABLE_LIMIT - len(clickables),
                        )
                    except (DeadlineExpired, ProtocolError):
                        raise
                    except Exception:  # noqa: BLE001, S112
                        continue
                    clickables = (*clickables, *found)
                    hidden.update(
                        framed[index] for index in swallowed if index < len(framed)
                    )
            boxes = [
                None if index in hidden else box for index, box in enumerate(boxes)
            ]
            saveable = await self._saveable_media(
                tab_id, media_targets, mark_targets, scoped_target
            )
            media_boxes = [
                await self._uncovered_box(tab_id, item, area) if shown else None
                for item, shown in zip(media_targets, saveable, strict=True)
            ]
            png = await self._image(
                tab_id,
                area,
                None if region is None else await self._region_scale(tab_id, area),
            )
        except ViewerShown:
            if scoped_target is not None:
                raise
            return await self._viewer_view(
                tab_id, region, len(mark_targets), len(media_targets)
            )
        except ProtocolError:
            raise
        except Exception as error:  # noqa: BLE001
            await self._element_failure(
                tab_id, error, scoped_target, "the page image could not be captured"
            )
        return DriverView(
            png=png,
            width=max(1, round(area.width)),
            height=max(1, round(area.height)),
            marks=tuple(boxes),
            clickables=clickables,
            origin=DriverPoint(area.x - target_box.x, area.y - target_box.y),
            scroll=scroll,
            media=tuple(media_boxes),
        )


def _walk_frames(roots: Sequence[_Entry]) -> list[_Entry]:
    holders: list[_Entry] = []
    pending = list(roots)
    while pending:
        entry = pending.pop()
        if entry.role == "iframe":
            holders.append(entry)
            continue
        pending.extend(entry.children)
    return holders
