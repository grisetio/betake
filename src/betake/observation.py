from __future__ import annotations

import dataclasses
import json
from collections import Counter
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from difflib import SequenceMatcher
from enum import StrEnum
from typing import Final, NoReturn, Protocol, cast

from .deadlines import DeadlineExpired
from .driver import ObservationLookupKind, parse_observation_lookup_kind
from .frames import FrameMarkers
from .output_bounds import (
    DEFAULT_CONTENT_BYTES,
    DEFAULT_LIST_ITEMS,
    HARD_OUTPUT_BYTES,
    bound_items,
    bound_text,
    text_excerpt,
)
from .protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_PAGE,
    BROWSER_STATE_CHANGED,
    NOT_FOUND,
    OUTPUT_TOO_LARGE,
    STALE_REF,
)
from .shown_documents import VIEWER_DETAIL

PAGE_NOT_OBSERVABLE_DETAIL: Final[str] = "the page could not be observed"
BROWSER_PAGE_DETAIL: Final[str] = (
    "this is a browser page, such as New Tab, that betake cannot read or drive"
)
SUPERSEDED_REFS_KEPT: Final[int] = 2_000
ACTIVE_REFS_KEPT: Final[int] = 1_000

NEAR_NAME_LIMIT: Final[int] = 5
NEAR_NAME_RATIO: Final[float] = 0.6

NAMED_REF_ROLES: Final[frozenset[str]] = frozenset(
    {
        "article",
        "cell",
        "figure",
        "heading",
        "img",
        "listitem",
        "navigation",
        "region",
    }
)

INTERACTIVE_ROLES: Final[frozenset[str]] = frozenset(
    {
        "button",
        "checkbox",
        "combobox",
        "link",
        "listbox",
        "menuitem",
        "menuitemcheckbox",
        "menuitemradio",
        "option",
        "radio",
        "scrollbar",
        "searchbox",
        "slider",
        "spinbutton",
        "switch",
        "tab",
        "textbox",
        "treeitem",
    }
)


DIALOG_ROLES: Final[frozenset[str]] = frozenset({"alertdialog", "dialog"})
MEDIA_ROLES: Final[frozenset[str]] = frozenset({"figure", "img"})


def is_interactive_role(role: str) -> bool:
    return role in INTERACTIVE_ROLES


def may_show_media(role: str, name: str | None) -> bool:
    return role in MEDIA_ROLES and bool(name)


def target_required(role: str, name: str | None, interactive: bool) -> bool:
    return (
        interactive
        or role in DIALOG_ROLES
        or (name is not None and role in NAMED_REF_ROLES)
    )


def ref_eligible(
    role: str,
    name: str | None,
    interactive: bool,
    target: object | None,
) -> bool:
    return target is not None or target_required(role, name, interactive)


@dataclass(frozen=True, slots=True)
class ObservationNode:
    role: str
    name: str | None = None
    states: tuple[str, ...] = ()
    target: object | None = None
    interactive: bool = False
    children: tuple[ObservationNode | ObservationFrame, ...] = ()

    @property
    def addressable(self) -> bool:
        return self.target is not None


@dataclass(frozen=True, slots=True)
class ObservationDocument:
    parts: tuple[ObservationNode | ObservationFrame, ...]


@dataclass(frozen=True, slots=True)
class ObservationFrame:
    document: ObservationDocument | None
    target: object | None = None
    url: str | None = None


@dataclass(frozen=True, slots=True)
class ObservationPage:
    url: str
    document: ObservationDocument


@dataclass(frozen=True, slots=True)
class ObservationMatch:
    role: str
    name: str | None
    target: object | None = None
    text: str | None = None
    name_mismatch: bool = False

    @property
    def addressable(self) -> bool:
        return self.target is not None


type ObservationPart = ObservationNode | ObservationFrame

type ElementPath = tuple[tuple[str, str | None], ...]


@dataclass(frozen=True, slots=True)
class ElementDescriptor:
    role: str
    name: str | None
    path: ElementPath | None
    unique: bool

    @property
    def key(self) -> tuple[str, str | None, ElementPath | None]:
        return (self.role, self.name, self.path)


@dataclass(frozen=True, slots=True)
class DescribedElement:
    descriptor: ElementDescriptor
    target: object | None
    reportable: bool
    states: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class PageSurvey:
    url: str
    elements: tuple[DescribedElement, ...]
    token: tuple[int, int, int]
    frame_urls: tuple[str, ...] = ()


@dataclass(frozen=True, slots=True)
class Supersession:
    observation: str
    target: object


@dataclass(frozen=True, slots=True)
class Replacement:
    target: object | None
    listed: tuple[tuple[str | None, DescribedElement], ...] = ()


def describe_page(
    page: ObservationPage, *, whole: bool = True
) -> tuple[DescribedElement, ...]:
    collected: list[tuple[ObservationNode, ElementPath]] = []
    frames = 0
    stack: list[tuple[ObservationPart, ElementPath]] = [
        (part, ()) for part in reversed(page.document.parts)
    ]
    while stack:
        part, path = stack.pop()
        if isinstance(part, ObservationFrame):
            frame_path = (*path, ("iframe", str(frames)))
            frames += 1
            if part.document is not None:
                stack.extend(
                    (child, frame_path) for child in reversed(part.document.parts)
                )
            continue
        if part.role == "text":
            continue
        if part.target is not None or part.interactive or part.role in DIALOG_ROLES:
            collected.append((part, path))
        child_path = (
            (*path, (part.role, part.name))
            if part.name is not None and part.role != "document"
            else path
        )
        stack.extend((child, child_path) for child in reversed(part.children))
    counts = Counter((node.role, node.name, path) for node, path in collected)
    return tuple(
        DescribedElement(
            ElementDescriptor(
                node.role,
                node.name,
                path,
                whole and counts[(node.role, node.name, path)] == 1,
            ),
            node.target,
            node.interactive or node.role in DIALOG_ROLES,
            node.states,
        )
        for node, path in collected
    )


def frame_urls(page: ObservationPage) -> tuple[str, ...]:
    urls: list[str] = []
    stack: list[ObservationPart] = list(reversed(page.document.parts))
    while stack:
        part = stack.pop()
        if isinstance(part, ObservationFrame):
            if part.url is not None:
                urls.append(part.url)
            if part.document is not None:
                stack.extend(reversed(part.document.parts))
            continue
        stack.extend(reversed(part.children))
    return tuple(urls)


@dataclass(frozen=True, slots=True)
class PreparedSnapshot:
    workspace_id: str
    tab_id: str
    content: str
    refs: dict[str, object]
    returned_bytes: int
    total_bytes: int
    _lifecycle_token: tuple[int, int, int]
    descriptors: Mapping[str, ElementDescriptor] = field(default_factory=dict)
    extra: Mapping[str, object] = field(default_factory=dict)

    @property
    def truncated(self) -> bool:
        return self.returned_bytes < self.total_bytes


@dataclass(frozen=True, slots=True)
class PreparedFind:
    workspace_id: str
    tab_id: str
    matches: tuple[Mapping[str, object], ...]
    refs: dict[str, object]
    has_more: bool
    _lifecycle_token: tuple[int, int, int]
    descriptors: Mapping[str, ElementDescriptor] = field(default_factory=dict)
    extra: Mapping[str, object] = field(default_factory=dict)
    near_names: tuple[str, ...] = ()


class ObservationAdapterFailure(StrEnum):
    TRANSPORT = "transport"
    ACCESSIBILITY_CAPTURE = "accessibility_capture"
    MALFORMED_CAPTURE = "malformed_capture"
    TARGET_DETACHED = "target_detached"
    BROWSER_PAGE = "browser_page"
    FILE_VIEWER = "file_viewer"


class ObservationAdapterError(Exception):
    failure: ObservationAdapterFailure

    def __init__(self, failure: ObservationAdapterFailure) -> None:
        self.failure = ObservationAdapterFailure(failure)
        super().__init__(f"observation adapter failure: {self.failure.value}")


class ObservationErrorCode(StrEnum):
    OBSERVATION_FAILED = "observation_failed"
    BROWSER_CRASHED = BROWSER_CRASHED
    BROWSER_PAGE = BROWSER_PAGE
    BROWSER_STATE_CHANGED = BROWSER_STATE_CHANGED
    STALE_REF = STALE_REF
    NOT_FOUND = NOT_FOUND
    OUTPUT_TOO_LARGE = OUTPUT_TOO_LARGE


class ObservationEngineError(Exception):
    code: ObservationErrorCode
    detail: str

    def __init__(self, code: ObservationErrorCode | str, detail: str) -> None:
        self.code = ObservationErrorCode(code)
        self.detail = detail
        super().__init__(f"{self.code.value}: {detail}")


class ObservationAdapter(Protocol):
    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage: ...

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]: ...

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None: ...

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]: ...


class InMemoryObservationAdapter:
    def __init__(
        self,
        page: ObservationPage | Mapping[str, ObservationPage] | None = None,
        *,
        pages: Mapping[str, ObservationPage] | None = None,
        tab_id: str = "tab-1",
        matches: Mapping[
            tuple[ObservationLookupKind, str, str | None],
            Sequence[ObservationMatch],
        ]
        | None = None,
        url_results: Mapping[object, str | None] | None = None,
    ) -> None:
        if pages is not None and page is not None:
            raise ValueError("page and pages cannot both be supplied")
        if pages is not None:
            self._pages = dict(pages)
        elif isinstance(page, Mapping):
            self._pages = dict(page)
        elif page is None:
            self._pages = {
                tab_id: ObservationPage("about:blank", ObservationDocument(()))
            }
        else:
            self._pages = {tab_id: page}
        self.capture_calls: list[tuple[str, object | None]] = []
        self.find_calls: list[
            tuple[str, ObservationLookupKind, str, str | None, int | None]
        ] = []
        self.resolve_url_calls: list[tuple[str, object]] = []
        self.capture_failure: ObservationAdapterFailure | None = None
        self.find_failure: ObservationAdapterFailure | None = None
        self.resolve_url_failure: ObservationAdapterFailure | None = None
        self.url_results = dict({} if url_results is None else url_results)
        self.find_results: dict[
            tuple[ObservationLookupKind, str, str | None], tuple[ObservationMatch, ...]
        ] = {
            key: tuple(value)
            for key, value in ({} if matches is None else matches).items()
        }

    @property
    def pages(self) -> Mapping[str, ObservationPage]:
        return dict(self._pages)

    @property
    def page(self) -> ObservationPage:
        if "tab-1" in self._pages:
            return self._pages["tab-1"]
        return next(iter(self._pages.values()))

    @page.setter
    def page(self, page: ObservationPage) -> None:
        self._pages["tab-1"] = page

    def set_page(self, tab_id: str, page: ObservationPage) -> None:
        self._pages[tab_id] = page

    def set_matches(
        self,
        kind: ObservationLookupKind,
        query: str,
        matches: Sequence[ObservationMatch],
        *,
        name: str | None = None,
    ) -> None:
        self.find_results[(kind, query, name)] = tuple(matches)

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        self.capture_calls.append((tab_id, target))
        if self.capture_failure is not None:
            raise ObservationAdapterError(self.capture_failure)
        page = self._pages.get(tab_id)
        if page is None:
            raise ObservationAdapterError(ObservationAdapterFailure.TRANSPORT)
        if target is None:
            return page
        try:
            found = _find_target(page.document, target)
        except Exception:  # noqa: BLE001
            raise ObservationAdapterError(
                ObservationAdapterFailure.MALFORMED_CAPTURE
            ) from None
        if found is None:
            raise ObservationAdapterError(ObservationAdapterFailure.TARGET_DETACHED)
        return ObservationPage(page.url, ObservationDocument((found,)))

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
        if self.find_failure is not None:
            raise ObservationAdapterError(self.find_failure)
        if selected_kind is None:
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        self.find_calls.append((tab_id, selected_kind, query, name, limit))
        kind = selected_kind
        if not isinstance(query, str) or (
            name is not None and not isinstance(name, str)
        ):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        key = (kind, query, name)
        if key in self.find_results:
            stored_results = self.find_results[key]
            return collect_find_matches(stored_results, limit)
        page = self._pages.get(tab_id)
        if page is None:
            raise ObservationAdapterError(ObservationAdapterFailure.TRANSPORT)
        try:
            results: list[ObservationMatch] = []
            mismatched: list[ObservationMatch] = []
            for node in _nodes_in_order(page.document):
                if kind is ObservationLookupKind.ROLE:
                    matched = node.role == query
                else:
                    matched = node.name is not None and query in node.name
                if not matched:
                    continue
                if name is not None and node.name != name:
                    mismatched.append(
                        ObservationMatch(node.role, node.name, name_mismatch=True)
                    )
                    continue
                results.append(
                    ObservationMatch(node.role, node.name, node.target, node.name)
                )
            if not any(match.addressable for match in results):
                results.extend(mismatched)
            return collect_find_matches(results, limit)
        except ObservationAdapterError:
            raise
        except Exception:  # noqa: BLE001
            raise ObservationAdapterError(
                ObservationAdapterFailure.MALFORMED_CAPTURE
            ) from None

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        self.resolve_url_calls.append((tab_id, target))
        if self.resolve_url_failure is not None:
            raise ObservationAdapterError(self.resolve_url_failure)
        return self.url_results.get(target)

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        return tuple(
            next((index for index, item in enumerate(known) if item is target), None)
            for target in found
        )

    def detach(self, target: object) -> None:
        self._pages = {
            tab_id: ObservationPage(
                page.url, _rewrite_document(page.document, target, None)
            )
            for tab_id, page in self._pages.items()
        }

    def replace_target(self, old: object, new: object) -> None:
        self._pages = {
            tab_id: ObservationPage(
                page.url, _rewrite_document(page.document, old, new)
            )
            for tab_id, page in self._pages.items()
        }


class ObservationEngine:
    def __init__(
        self,
        adapter: ObservationAdapter,
        *,
        snapshot_bytes: int | None = None,
        find_limit: int | None = None,
        kept_refs: int = ACTIVE_REFS_KEPT,
    ) -> None:
        selected_snapshot_bytes = (
            DEFAULT_CONTENT_BYTES if snapshot_bytes is None else snapshot_bytes
        )
        selected_find_limit = DEFAULT_LIST_ITEMS if find_limit is None else find_limit
        if selected_snapshot_bytes <= 0:
            raise ValueError("snapshot byte limit must be positive")
        if selected_find_limit <= 0:
            raise ValueError("find limit must be positive")
        if kept_refs <= 0:
            raise ValueError("kept ref limit must be positive")
        self._kept_refs = kept_refs
        snapshot_bytes = selected_snapshot_bytes
        find_limit = selected_find_limit
        self._adapter = adapter
        self._snapshot_bytes = snapshot_bytes
        self._find_limit = find_limit
        self._next_ref: dict[str, int] = {}
        self._active: dict[tuple[str, str], dict[str, object]] = {}
        self._stale: dict[tuple[str, str], set[str]] = {}
        self._superseded: dict[tuple[str, str], dict[str, Supersession]] = {}
        self._descriptors: dict[tuple[str, str], dict[str, ElementDescriptor]] = {}
        self._current: dict[tuple[str, str], dict[str, None]] = {}
        self._generation: dict[tuple[str, str], int] = {}
        self._workspace_generation: dict[str, int] = {}
        self._global_generation = 0

    async def prepare_snapshot(
        self,
        workspace_id: str,
        tab_id: str,
        *,
        interactive_only: bool = False,
        target: object | None = None,
        full: bool = False,
    ) -> PreparedSnapshot:
        key = (workspace_id, tab_id)
        lifecycle_token = self._generation_token(key)
        page = await self._capture(tab_id, target)
        try:
            self._validate_page(page)
            listed = [
                node.target
                for node in _nodes_in_order(page.document)
                if node.target is not None and _ref_eligible(node)
            ]
            held = await self.held_refs(workspace_id, tab_id, listed)
            candidate_refs: dict[str, object] = {}
            lines = self._render_snapshot(
                workspace_id,
                tab_id,
                page,
                interactive_only=interactive_only,
                refs=candidate_refs,
                held={id(listed[index]): ref for index, ref in held.items()},
            )
            content = "\n".join(line.content for line in lines)
            limit = HARD_OUTPUT_BYTES if full else self._snapshot_bytes
            bounded = bound_text(content, limit, complete_lines=True)
            if full and bounded.truncated:
                raise ObservationEngineError(
                    ObservationErrorCode.OUTPUT_TOO_LARGE,
                    "observation output exceeds the full-output limit",
                )
            visible_refs = _visible_refs(lines, bounded.returned_bytes)
            refs = {
                public_ref: target_value
                for public_ref, target_value in candidate_refs.items()
                if public_ref in visible_refs
            }
            described = {
                id(element.target): element.descriptor
                for element in describe_page(page, whole=target is None)
                if element.target is not None
            }
            return PreparedSnapshot(
                workspace_id=workspace_id,
                tab_id=tab_id,
                content=bounded.content,
                refs=refs,
                returned_bytes=bounded.returned_bytes,
                total_bytes=bounded.total_bytes,
                _lifecycle_token=lifecycle_token,
                descriptors={
                    public_ref: described[id(ref_target)]
                    for public_ref, ref_target in refs.items()
                    if id(ref_target) in described
                },
            )
        except (ObservationEngineError, DeadlineExpired):
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation representation failed",
            ) from None

    async def prepare_find(
        self,
        workspace_id: str,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
        full: bool = False,
        with_url: bool = False,
    ) -> PreparedFind:
        selected_kind = parse_observation_lookup_kind(kind)
        if selected_kind is None:
            raise ValueError("unsupported observation lookup kind")
        kind = selected_kind
        if full and limit is not None:
            raise ValueError("full lookup cannot use a limit")
        selected_limit = self._find_limit if limit is None else limit
        if not full and selected_limit <= 0:
            raise ValueError("lookup limit must be positive")
        key = (workspace_id, tab_id)
        lifecycle_token = self._generation_token(key)
        matches = await self._find(
            tab_id,
            kind,
            query,
            name,
            limit=None if full else selected_limit + 1,
        )
        try:
            self._validate_matches(matches)
            listed = [
                match.target
                for match in matches
                if match.target is not None and not match.name_mismatch
            ]
            held = await self.held_refs(workspace_id, tab_id, listed)
            candidate_refs: dict[str, object] = {}
            candidates: list[tuple[dict[str, object], object]] = []
            for match in matches:
                if match.target is None or match.name_mismatch:
                    continue
                public_ref = held.get(len(candidates))
                if public_ref is None:
                    public_ref = self._reserve_ref(
                        workspace_id, match.target, candidate_refs
                    )
                else:
                    candidate_refs[public_ref] = match.target
                row: dict[str, object] = {
                    "ref": public_ref,
                    "role": _replace_surrogates(match.role),
                    "name": (
                        None if match.name is None else _replace_surrogates(match.name)
                    ),
                }
                if kind is ObservationLookupKind.TEXT:
                    row["text"] = (
                        None
                        if match.text is None
                        else _replace_surrogates(text_excerpt(match.text, query))
                    )
                candidates.append((row, match.target))

            near = (
                near_names(
                    name,
                    (
                        _replace_surrogates(match.name)
                        for match in matches
                        if match.name_mismatch and match.name is not None
                    ),
                )
                if name is not None and not candidates
                else ()
            )
            returned_candidates = candidates if full else candidates[:selected_limit]
            if with_url:
                for row, target in returned_candidates:
                    row["url"] = await self._resolve_url(tab_id, target)
            rows: list[object] = [row for row, _target in returned_candidates]
            bounded = bound_items(rows, len(rows))
            if bounded.total_bytes > HARD_OUTPUT_BYTES:
                raise ObservationEngineError(
                    ObservationErrorCode.OUTPUT_TOO_LARGE,
                    "observation output exceeds the full-output limit",
                )
            returned = cast(tuple[Mapping[str, object], ...], bounded.items)
            returned_refs = {
                str(row["ref"]): candidate_refs[str(row["ref"])]
                for row in returned
                if "ref" in row
            }
            has_more = not full and len(candidates) > selected_limit
            identities = Counter(
                (row["role"], row["name"]) for row, _target in candidates
            )
            return PreparedFind(
                workspace_id=workspace_id,
                tab_id=tab_id,
                matches=returned,
                refs=returned_refs,
                has_more=has_more,
                _lifecycle_token=lifecycle_token,
                near_names=near,
                descriptors={
                    str(row["ref"]): ElementDescriptor(
                        str(row["role"]),
                        cast("str | None", row["name"]),
                        None,
                        not has_more and identities[(row["role"], row["name"])] == 1,
                    )
                    for row in returned
                    if "ref" in row
                },
            )
        except (ObservationEngineError, DeadlineExpired):
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation result was not representable",
            ) from None

    async def snapshot(
        self,
        workspace_id: str,
        tab_id: str,
        *,
        interactive_only: bool = False,
        target: object | None = None,
        full: bool = False,
    ) -> PreparedSnapshot:
        prepared = await self.prepare_snapshot(
            workspace_id,
            tab_id,
            interactive_only=interactive_only,
            target=target,
            full=full,
        )
        self.publish(prepared)
        return prepared

    async def find(
        self,
        workspace_id: str,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
        full: bool = False,
        with_url: bool = False,
    ) -> PreparedFind:
        prepared = await self.prepare_find(
            workspace_id,
            tab_id,
            kind,
            query,
            name=name,
            limit=limit,
            full=full,
            with_url=with_url,
        )
        self.publish(prepared)
        return prepared

    def publish(self, prepared: PreparedSnapshot | PreparedFind) -> None:
        if not isinstance(prepared, (PreparedSnapshot, PreparedFind)):
            raise TypeError("observation result was not prepared by the engine")
        key = (prepared.workspace_id, prepared.tab_id)
        if self._generation_token(key) != prepared._lifecycle_token:
            raise ObservationEngineError(
                ObservationErrorCode.BROWSER_STATE_CHANGED,
                "browser state changed during observation",
            )
        observation = "snapshot" if isinstance(prepared, PreparedSnapshot) else "find"
        self._descriptors.setdefault(key, {}).update(prepared.descriptors)
        self._keep(key, prepared.refs, observation)
        self._current[key] = dict.fromkeys(prepared.refs)

    async def held_refs(
        self, workspace_id: str, tab_id: str, targets: Sequence[object]
    ) -> dict[int, str]:
        active = self._active.get((workspace_id, tab_id), {})
        held = list(active)
        if not held or not targets:
            return {}
        try:
            matches = await self._adapter.same_elements(
                tab_id, [active[ref] for ref in held], targets
            )
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return {}
        found: dict[int, str] = {}
        claimed: set[int] = set()
        for index, match in enumerate(matches[: len(targets)]):
            if type(match) is int and 0 <= match < len(held) and match not in claimed:
                claimed.add(match)
                found[index] = held[match]
        return found

    def _keep(
        self, key: tuple[str, str], refs: Mapping[str, object], observation: str
    ) -> None:
        active = self._active.setdefault(key, {})
        stale = self._stale.setdefault(key, set())
        superseded = self._superseded.setdefault(key, {})
        for public_ref, target in refs.items():
            active.pop(public_ref, None)
            active[public_ref] = target
            stale.discard(public_ref)
            superseded.pop(public_ref, None)
        evicted = list(active)[: max(0, len(active) - max(self._kept_refs, len(refs)))]
        descriptors = self._descriptors.get(key, {})
        current = self._current.get(key, {})
        for public_ref in evicted:
            superseded[public_ref] = Supersession(observation, active.pop(public_ref))
            stale.add(public_ref)
            descriptors.pop(public_ref, None)
            current.pop(public_ref, None)
        for public_ref in list(superseded)[:-SUPERSEDED_REFS_KEPT]:
            del superseded[public_ref]

    def include[Prepared: (PreparedSnapshot, PreparedFind)](
        self, prepared: Prepared, element: DescribedElement
    ) -> tuple[Prepared, str]:
        refs = dict(prepared.refs)
        public_ref = self._reserve_ref(prepared.workspace_id, element.target, refs)
        descriptors = {**prepared.descriptors, public_ref: element.descriptor}
        return (
            dataclasses.replace(prepared, refs=refs, descriptors=descriptors),
            public_ref,
        )

    def resolve(self, workspace_id: str, tab_id: str, public_ref: str) -> object:
        target = self._active.get((workspace_id, tab_id), {}).get(public_ref)
        if target is not None:
            return target
        if public_ref in self._stale.get((workspace_id, tab_id), set()):
            raise ObservationEngineError(ObservationErrorCode.STALE_REF, "ref is stale")
        raise ObservationEngineError(
            ObservationErrorCode.NOT_FOUND, "ref was not found"
        )

    def superseded(
        self, workspace_id: str, tab_id: str, public_ref: str
    ) -> Supersession | None:
        return self._superseded.get((workspace_id, tab_id), {}).get(public_ref)

    def expire_ref(self, workspace_id: str, tab_id: str, public_ref: str) -> None:
        key = (workspace_id, tab_id)
        target = self._active.get(key, {}).pop(public_ref, None)
        if target is not None:
            self._stale.setdefault(key, set()).add(public_ref)

    async def survey(
        self, workspace_id: str, tab_id: str, *, target: object | None = None
    ) -> PageSurvey:
        token = self._generation_token((workspace_id, tab_id))
        page = await self._capture(tab_id, target)
        try:
            self._validate_page(page)
            return PageSurvey(
                page.url,
                describe_page(page, whole=target is None),
                token,
                frame_urls(page),
            )
        except (ObservationEngineError, DeadlineExpired):
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation representation failed",
            ) from None

    def attach(
        self,
        workspace_id: str,
        tab_id: str,
        token: tuple[int, int, int],
        elements: Sequence[DescribedElement],
        known: Mapping[int, str] | None = None,
        *,
        supersede: bool = False,
    ) -> tuple[str | None, ...]:
        key = (workspace_id, tab_id)
        self._require_token(key, token)
        active = self._active.get(key, {})
        descriptors = self._descriptors.setdefault(key, {})
        if supersede:
            self._current[key] = {}
        current = self._current.setdefault(key, {})
        attached: dict[str, object] = {}
        refs: list[str | None] = []
        for index, element in enumerate(elements):
            if element.target is None:
                refs.append(None)
                continue
            public_ref = (known or {}).get(index)
            if public_ref is None or public_ref not in active or public_ref in attached:
                public_ref = self._reserve_ref(workspace_id, element.target, attached)
            else:
                attached[public_ref] = element.target
            descriptors[public_ref] = element.descriptor
            current[public_ref] = None
            refs.append(public_ref)
        self._keep(key, attached, "observation")
        return tuple(refs)

    def descriptor_of(
        self, workspace_id: str, tab_id: str, public_ref: str
    ) -> ElementDescriptor | None:
        return self._descriptors.get((workspace_id, tab_id), {}).get(public_ref)

    def current_refs(self, workspace_id: str, tab_id: str) -> Mapping[str, object]:
        key = (workspace_id, tab_id)
        active = self._active.get(key, {})
        return {
            public_ref: active[public_ref]
            for public_ref in self._current.get(key, {})
            if public_ref in active
        }

    async def replacement_for(
        self,
        workspace_id: str,
        tab_id: str,
        public_ref: str,
        stale_target: object,
        *,
        listing_limit: int,
    ) -> Replacement:
        key = (workspace_id, tab_id)
        wanted = self._descriptors.get(key, {}).get(public_ref)
        survey = await self.survey(workspace_id, tab_id)
        fresh = [
            element
            for element in survey.elements
            if element.target is not None and element.target is not stale_target
        ]
        matches = (
            []
            if wanted is None or not wanted.unique
            else [
                element
                for element in fresh
                if element.descriptor.role == wanted.role
                and element.descriptor.name == wanted.name
                and (wanted.path is None or element.descriptor.path == wanted.path)
            ]
        )
        if len(matches) == 1 and matches[0].descriptor.unique:
            self._require_token(key, survey.token)
            self._active.setdefault(key, {})[public_ref] = matches[0].target
            self._descriptors.setdefault(key, {})[public_ref] = matches[0].descriptor
            self._current.setdefault(key, {})[public_ref] = None
            self._stale.get(key, set()).discard(public_ref)
            self._superseded.get(key, {}).pop(public_ref, None)
            return Replacement(matches[0].target)
        if len(matches) > 1:
            area = matches
        else:
            area = [element for element in fresh if element.reportable]
            if wanted is not None and wanted.path:
                narrowed = [
                    element
                    for element in area
                    if (element.descriptor.path or ())[: len(wanted.path)]
                    == wanted.path
                ]
                area = narrowed or area
        shown = area[:listing_limit]
        refs = self.attach(
            workspace_id,
            tab_id,
            survey.token,
            shown,
            await self.held_refs(
                workspace_id, tab_id, [element.target for element in shown]
            ),
        )
        return Replacement(None, tuple(zip(refs, shown, strict=True)))

    def expire_target(self, workspace_id: str, tab_id: str, target: object) -> None:
        key = (workspace_id, tab_id)
        active = self._active.get(key, {})
        for public_ref, retained in tuple(active.items()):
            if retained is target:
                active.pop(public_ref)
                self._stale.setdefault(key, set()).add(public_ref)

    def invalidate_tab(self, workspace_id: str, tab_id: str) -> None:
        self._invalidate_key((workspace_id, tab_id))

    def invalidate_tab_id(self, tab_id: str) -> None:
        for key in set(self._active) | set(self._generation):
            if key[1] == tab_id:
                self._invalidate_key(key)

    def invalidate_workspace(self, workspace_id: str) -> None:
        self._workspace_generation[workspace_id] = (
            self._workspace_generation.get(workspace_id, 0) + 1
        )
        for key in set(self._active) | set(self._generation):
            if key[0] == workspace_id:
                self._invalidate_key(key)

    def forget_workspace(self, workspace_id: str) -> None:
        for table in (
            self._active,
            self._stale,
            self._superseded,
            self._descriptors,
            self._current,
            self._generation,
        ):
            for key in tuple(table):
                if key[0] == workspace_id:
                    del table[key]
        self._next_ref.pop(workspace_id, None)
        self._workspace_generation.pop(workspace_id, None)

    def invalidate_all(self) -> None:
        self._global_generation += 1
        for key in set(self._active) | set(self._generation):
            self._invalidate_key(key)

    def active_refs(self, workspace_id: str, tab_id: str) -> Mapping[str, object]:
        return dict(self._active.get((workspace_id, tab_id), {}))

    def next_ref_number(self, workspace_id: str) -> int:
        return self._next_ref.get(workspace_id, 1)

    def generation(self, workspace_id: str, tab_id: str) -> int:
        return self._generation.get((workspace_id, tab_id), 0)

    async def _capture(self, tab_id: str, target: object | None) -> ObservationPage:
        try:
            return await self._adapter.capture(tab_id, target=target)
        except ObservationAdapterError as error:
            self._raise_adapter_error(error)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation adapter failed",
            ) from None

    async def _find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        name: str | None,
        *,
        limit: int | None,
    ) -> tuple[ObservationMatch, ...]:
        try:
            return await self._adapter.find(tab_id, kind, query, name=name, limit=limit)
        except ObservationAdapterError as error:
            self._raise_adapter_error(error)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation adapter failed",
            ) from None

    async def _resolve_url(self, tab_id: str, target: object) -> str | None:
        try:
            url = await self._adapter.resolve_url(tab_id, target=target)
        except ObservationAdapterError as error:
            self._raise_adapter_error(error)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                "observation adapter failed",
            ) from None
        if url is not None and not isinstance(url, str):
            self._malformed_matches()
        return None if url is None else _replace_surrogates(url)

    def _raise_adapter_error(self, error: ObservationAdapterError) -> NoReturn:
        if error.failure is ObservationAdapterFailure.TARGET_DETACHED:
            raise ObservationEngineError(
                ObservationErrorCode.STALE_REF, "ref is stale"
            ) from None
        if error.failure is ObservationAdapterFailure.TRANSPORT:
            raise ObservationEngineError(
                ObservationErrorCode.BROWSER_CRASHED,
                "browser observation failed",
            ) from None
        if error.failure is ObservationAdapterFailure.BROWSER_PAGE:
            raise ObservationEngineError(
                ObservationErrorCode.BROWSER_PAGE, BROWSER_PAGE_DETAIL
            ) from None
        if error.failure is ObservationAdapterFailure.FILE_VIEWER:
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED, VIEWER_DETAIL
            ) from None
        if error.failure is ObservationAdapterFailure.ACCESSIBILITY_CAPTURE:
            raise ObservationEngineError(
                ObservationErrorCode.OBSERVATION_FAILED,
                PAGE_NOT_OBSERVABLE_DETAIL,
            ) from None
        raise ObservationEngineError(
            ObservationErrorCode.OBSERVATION_FAILED,
            "captured observation data was malformed",
        ) from None

    def _validate_page(self, page: object) -> None:
        if not isinstance(page, ObservationPage) or not isinstance(page.url, str):
            self._malformed()
        page = cast(ObservationPage, page)
        self._validate_document(page.document)

    def _validate_document(self, document: object) -> None:
        seen: set[int] = set()
        stack: list[tuple[str, object]] = [("document", document)]
        while stack:
            kind, value = stack.pop()
            if kind == "document":
                if not isinstance(value, ObservationDocument):
                    self._malformed()
                document_value = cast(ObservationDocument, value)
                self._mark_seen(document_value, seen)
                if not isinstance(document_value.parts, tuple):
                    self._malformed()
                stack.extend(("part", part) for part in reversed(document_value.parts))
                continue
            if isinstance(value, ObservationNode):
                node = value
                self._mark_seen(node, seen)
                if not isinstance(node.role, str) or not node.role:
                    self._malformed()
                if any(character in node.role for character in "\r\n\0"):
                    self._malformed()
                if node.name is not None and not isinstance(node.name, str):
                    self._malformed()
                if type(node.interactive) is not bool:
                    self._malformed()
                if not isinstance(node.states, tuple) or not all(
                    isinstance(state, str)
                    and not any(character in state for character in "\r\n\0")
                    for state in node.states
                ):
                    self._malformed()
                if not isinstance(node.children, tuple):
                    self._malformed()
                stack.extend(("part", child) for child in reversed(node.children))
                continue
            if isinstance(value, ObservationFrame):
                frame = value
                self._mark_seen(frame, seen)
                if frame.document is not None:
                    stack.append(("document", frame.document))
                continue
            self._malformed()

    def _validate_matches(self, matches: object) -> None:
        if not isinstance(matches, tuple):
            self._malformed_matches()
        matches = cast(tuple[object, ...], matches)
        for match in matches:
            if not isinstance(match, ObservationMatch):
                self._malformed_matches()
            match = cast(ObservationMatch, match)
            if not isinstance(match.role, str) or not match.role:
                self._malformed_matches()
            if any(character in match.role for character in "\r\n\0"):
                self._malformed_matches()
            if match.name is not None and not isinstance(match.name, str):
                self._malformed_matches()
            if match.text is not None and not isinstance(match.text, str):
                self._malformed_matches()
            if type(match.name_mismatch) is not bool:
                self._malformed_matches()

    def _mark_seen(self, value: object, seen: set[int]) -> None:
        identity = id(value)
        if identity in seen:
            self._malformed()
        seen.add(identity)

    def _malformed(self) -> NoReturn:
        raise ObservationEngineError(
            ObservationErrorCode.OBSERVATION_FAILED,
            "captured observation data was malformed",
        )

    def _malformed_matches(self) -> NoReturn:
        raise ObservationEngineError(
            ObservationErrorCode.OBSERVATION_FAILED,
            "captured observation matches were malformed",
        )

    def _render_snapshot(
        self,
        workspace_id: str,
        tab_id: str,
        page: ObservationPage,
        *,
        interactive_only: bool,
        refs: dict[str, object],
        held: Mapping[int, str],
    ) -> list[_SnapshotLine]:
        lines = [_SnapshotLine(f"[tab={tab_id} url={_json_string(page.url)}]")]
        frames = FrameMarkers()
        stack: list[tuple[str, object, int]] = [
            ("part", part, 0) for part in reversed(page.document.parts)
        ]
        while stack:
            kind, value, depth = stack.pop()
            indent = "  " * depth
            if kind == "end":
                frame_end = cast(_FrameEnd, value)
                lines.append(_SnapshotLine(f"{indent}{frame_end.content}"))
                continue
            if isinstance(value, ObservationNode):
                include = (
                    not interactive_only
                    or value.interactive
                    or value.target is not None
                )
                child_depth = depth
                public_ref: str | None = None
                if include:
                    child_depth += 1
                    metadata: list[str] = []
                    if _ref_eligible(value):
                        if value.target is not None:
                            public_ref = held.get(id(value.target))
                            if public_ref is None or public_ref in refs:
                                public_ref = self._reserve_ref(
                                    workspace_id, value.target, refs
                                )
                            else:
                                refs[public_ref] = value.target
                            metadata.append(f"ref={public_ref.removeprefix('@')}")
                        elif value.interactive:
                            metadata.append("no-ref")
                    metadata.extend(
                        _replace_surrogates(state) for state in value.states
                    )
                    name = "" if value.name is None else f" {_json_string(value.name)}"
                    role = _replace_surrogates(value.role)
                    suffix = "".join(f" [{item}]" for item in metadata)
                    lines.append(
                        _SnapshotLine(f"{indent}- {role}{name}{suffix}", public_ref)
                    )
                for child in reversed(value.children):
                    stack.append(("part", child, child_depth))
                continue
            if not isinstance(value, ObservationFrame):
                self._malformed()
            if value.document is None:
                lines.append(_SnapshotLine(f"{indent}{frames.unavailable()}"))
                continue
            boundary = frames.attached()
            lines.append(_SnapshotLine(f"{indent}{boundary.opening}"))
            stack.append(("end", _FrameEnd(boundary.closing), depth))
            for child in reversed(value.document.parts):
                stack.append(("part", child, depth + 1))
        return lines

    def _reserve_ref(
        self, workspace_id: str, target: object, refs: dict[str, object]
    ) -> str:
        number = self._next_ref.get(workspace_id, 1)
        self._next_ref[workspace_id] = number + 1
        public_ref = f"@e{number}"
        refs[public_ref] = target
        return public_ref

    def _invalidate_key(self, key: tuple[str, str]) -> None:
        active = self._active.pop(key, {})
        self._descriptors.pop(key, None)
        self._superseded.pop(key, None)
        self._current.pop(key, None)
        if active:
            self._stale.setdefault(key, set()).update(active)
        self._generation[key] = self._generation.get(key, 0) + 1

    def _require_token(self, key: tuple[str, str], token: tuple[int, int, int]) -> None:
        if self._generation_token(key) != token:
            raise ObservationEngineError(
                ObservationErrorCode.BROWSER_STATE_CHANGED,
                "browser state changed during observation",
            )

    def _generation_token(self, key: tuple[str, str]) -> tuple[int, int, int]:
        self._generation.setdefault(key, 0)
        return (
            self._global_generation,
            self._workspace_generation.get(key[0], 0),
            self._generation[key],
        )


@dataclass(frozen=True, slots=True)
class _SnapshotLine:
    content: str
    public_ref: str | None = None


@dataclass(frozen=True, slots=True)
class _FrameEnd:
    content: str


def _ref_eligible(node: ObservationNode) -> bool:
    return ref_eligible(node.role, node.name, node.interactive, node.target)


def _replace_surrogates(value: str) -> str:
    return "".join(
        "\ufffd" if 0xD800 <= ord(character) <= 0xDFFF else character
        for character in value
    )


def _json_string(value: str) -> str:
    return json.dumps(_replace_surrogates(value), ensure_ascii=False)


def _visible_refs(lines: list[_SnapshotLine], returned_bytes: int) -> set[str]:
    visible: set[str] = set()
    consumed = 0
    for index, line in enumerate(lines):
        if index:
            consumed += 1
        line_bytes = len(line.content.encode("utf-8"))
        if consumed + line_bytes > returned_bytes:
            break
        if line.public_ref is not None:
            visible.add(line.public_ref)
        consumed += line_bytes
    return visible


def _nodes_in_order(document: ObservationDocument) -> list[ObservationNode]:
    nodes: list[ObservationNode] = []
    seen: set[int] = {id(document)}
    stack: list[ObservationPart] = list(reversed(document.parts))
    while stack:
        part = stack.pop()
        identity = id(part)
        if identity in seen:
            raise ValueError("observation data contains a cycle")
        seen.add(identity)
        if isinstance(part, ObservationNode):
            nodes.append(part)
            stack.extend(reversed(part.children))
        elif isinstance(part, ObservationFrame):
            if part.document is not None:
                document_identity = id(part.document)
                if document_identity in seen:
                    raise ValueError("observation data contains a cycle")
                seen.add(document_identity)
                stack.extend(reversed(part.document.parts))
        else:
            raise TypeError("observation data contains an unknown part")
    return nodes


def near_names(
    wanted: str, names: Iterable[str], limit: int = NEAR_NAME_LIMIT
) -> tuple[str, ...]:
    folded = " ".join(wanted.split()).casefold()
    if not folded:
        return ()
    ranked: dict[str, tuple[bool, float]] = {}
    for name in names:
        candidate = " ".join(name.split()).casefold()
        if not candidate or name in ranked:
            continue
        contained = folded in candidate or f" {candidate} " in f" {folded} "
        ratio = SequenceMatcher(None, folded, candidate).ratio()
        if contained or ratio >= NEAR_NAME_RATIO:
            ranked[name] = (contained, ratio)
    ordered = sorted(ranked, key=lambda name: (not ranked[name][0], -ranked[name][1]))
    return tuple(ordered[:limit])


def collect_find_matches(
    matches: Sequence[ObservationMatch], limit: int | None
) -> tuple[ObservationMatch, ...]:
    if limit is None:
        return tuple(matches)
    collected: list[ObservationMatch] = []
    addressable = 0
    for match in matches:
        collected.append(match)
        if match.target is not None:
            addressable += 1
            if addressable == limit:
                break
    return tuple(collected)


def _find_target(
    document: ObservationDocument, target: object
) -> ObservationPart | None:
    seen: set[int] = {id(document)}
    stack: list[ObservationPart] = list(reversed(document.parts))
    while stack:
        part = stack.pop()
        identity = id(part)
        if identity in seen:
            raise ValueError("observation data contains a cycle")
        seen.add(identity)
        if isinstance(part, ObservationNode):
            if part.target is target:
                return part
            stack.extend(reversed(part.children))
        elif isinstance(part, ObservationFrame):
            if part.target is target:
                return part
            if part.document is not None:
                document_identity = id(part.document)
                if document_identity in seen:
                    raise ValueError("observation data contains a cycle")
                seen.add(document_identity)
                stack.extend(reversed(part.document.parts))
        else:
            raise TypeError("observation data contains an unknown part")
    return None


def _rewrite_document(
    document: ObservationDocument, old: object, new: object | None
) -> ObservationDocument:
    parts: list[ObservationPart] = []
    for part in document.parts:
        if isinstance(part, ObservationNode):
            target = new if part.target is old else part.target
            children = tuple(_rewrite_part(child, old, new) for child in part.children)
            parts.append(
                ObservationNode(
                    role=part.role,
                    name=part.name,
                    states=part.states,
                    target=target,
                    interactive=part.interactive,
                    children=children,
                )
            )
        else:
            parts.append(
                ObservationFrame(
                    None
                    if part.document is None
                    else _rewrite_document(part.document, old, new),
                    new if part.target is old else part.target,
                    part.url,
                )
            )
    return ObservationDocument(tuple(parts))


def _rewrite_part(
    part: ObservationPart, old: object, new: object | None
) -> ObservationPart:
    if isinstance(part, ObservationNode):
        target = new if part.target is old else part.target
        return ObservationNode(
            role=part.role,
            name=part.name,
            states=part.states,
            target=target,
            interactive=part.interactive,
            children=tuple(_rewrite_part(child, old, new) for child in part.children),
        )
    return ObservationFrame(
        None if part.document is None else _rewrite_document(part.document, old, new),
        new if part.target is old else part.target,
        part.url,
    )
