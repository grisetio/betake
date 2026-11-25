from __future__ import annotations

import asyncio
import functools
import importlib
import json
import os
import sys
import unicodedata
import unittest
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final, cast
from unittest import mock

from betake import observation
from betake.aria_roles import ARIA_ROLES, LABEL_CONTROL_ROLES, VALUE_CARRYING_ROLES
from betake.driver import (
    DriverChildFrame,
    DriverControlMark,
    DriverRenderedText,
    DriverTextChunk,
    ObservationLookupKind,
)
from betake.observation import (
    ACTIVE_REFS_KEPT,
    DIALOG_ROLES,
    INTERACTIVE_ROLES,
    MEDIA_ROLES,
    NAMED_REF_ROLES,
    SUPERSEDED_REFS_KEPT,
    DescribedElement,
    ElementDescriptor,
    InMemoryObservationAdapter,
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationEngine,
    ObservationEngineError,
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
    PageSurvey,
    PreparedFind,
    PreparedSnapshot,
    Supersession,
    collect_find_matches,
    near_names,
)
from betake.output_bounds import (
    DEFAULT_CONTENT_BYTES,
    DEFAULT_LIST_ITEMS,
    FIND_TEXT_CONTEXT_CHARS,
    HARD_OUTPUT_BYTES,
    bound_items,
    bound_text,
    normalize_rendered_text,
    render_page_text,
    rendered_controls,
    text_excerpt,
)

ROOT: Final = Path(__file__).resolve().parents[1]
VECTORS: Final = ROOT / "fixtures" / "observation"
ENGINE_PATH: Final = VECTORS / "engine.json"
TEXT_PATH: Final = VECTORS / "text.json"
TABLES_PATH: Final = (
    ROOT / "crates" / "betake-observation" / "src" / "unicode_tables.rs"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_OBSERVATION_VECTORS"
RUNS_FROM: Final = 256
RUN_LENGTH: Final = 8
WORKSPACE: Final = "workspace-1"
TAB: Final = "tab-1"
URL: Final = "https://example.test/"
ROLE: Final = ObservationLookupKind.ROLE
LABEL: Final = ObservationLookupKind.LABEL
TEXT: Final = ObservationLookupKind.TEXT
ENGINE_TESTS: Final = "tests.test_observation_engine.ObservationEngineTests"
SNAPSHOT_TESTS: Final = "tests.test_snapshots.SnapshotContractTests"
LIFECYCLE_TESTS: Final = "tests.test_ref_lifecycle.RefLifecycleContractTests"
UNEXPECTED: Final = "unexpected"

type Entry = dict[str, object]
type Step = dict[str, object]


@dataclass(frozen=True, eq=False)
class Target:
    token: str


def node(
    depth: int,
    role: str,
    name: str | None = None,
    *,
    target: str | None = None,
    interactive: bool = False,
    states: Sequence[str] = (),
) -> Entry:
    return {
        "kind": "node",
        "depth": depth,
        "role": role,
        "name": name,
        "states": list(states),
        "target": target,
        "interactive": interactive,
    }


def frame(
    depth: int,
    *,
    loaded: bool = True,
    target: str | None = None,
    url: str | None = None,
) -> Entry:
    return {
        "kind": "frame",
        "depth": depth,
        "loaded": loaded,
        "target": target,
        "url": url,
    }


def match(
    role: str,
    name: str | None,
    target: str | None = None,
    text: str | None = None,
    *,
    name_mismatch: bool = False,
) -> Entry:
    return {
        "role": role,
        "name": name,
        "target": target,
        "text": text,
        "name_mismatch": name_mismatch,
    }


def button(depth: int, name: str, target: str) -> Entry:
    return node(depth, "button", name, target=target, interactive=True)


class Tokens:
    def __init__(self) -> None:
        self._targets: dict[str, Target] = {}

    def target(self, token: object) -> Target | None:
        if token is None:
            return None
        assert isinstance(token, str)
        return self._targets.setdefault(token, Target(token))

    @staticmethod
    def token(target: object) -> str | None:
        if target is None:
            return None
        assert isinstance(target, Target)
        return target.token


@dataclass
class _Built:
    entry: Entry
    children: list[_Built] = field(default_factory=list)
    value: ObservationNode | ObservationFrame | None = None


def tree(entries: Sequence[Entry], tokens: Tokens) -> ObservationDocument:
    top: list[_Built] = []
    open_parts: list[_Built] = []
    built: list[_Built] = []
    for entry in entries:
        depth = cast("int", entry["depth"])
        if not 0 <= depth <= len(open_parts):
            raise ValueError("a snapshot entry skips a depth")
        del open_parts[depth:]
        parent = open_parts[-1] if open_parts else None
        if (
            parent is not None
            and parent.entry["kind"] == "frame"
            and not parent.entry["loaded"]
        ):
            raise ValueError("a frame that did not load has children")
        part = _Built(entry)
        (top if parent is None else parent.children).append(part)
        open_parts.append(part)
        built.append(part)
    for part in reversed(built):
        children = tuple(
            cast("ObservationNode | ObservationFrame", child.value)
            for child in part.children
        )
        entry = part.entry
        if entry["kind"] == "frame":
            part.value = ObservationFrame(
                ObservationDocument(children) if entry["loaded"] else None,
                tokens.target(entry["target"]),
                cast("str | None", entry["url"]),
            )
        else:
            part.value = ObservationNode(
                cast("str", entry["role"]),
                cast("str | None", entry["name"]),
                tuple(cast("list[str]", entry["states"])),
                tokens.target(entry["target"]),
                cast("bool", entry["interactive"]),
                children,
            )
    return ObservationDocument(
        tuple(cast("ObservationNode | ObservationFrame", part.value) for part in top)
    )


def flat(document: ObservationDocument) -> list[Entry]:
    entries: list[Entry] = []
    stack: list[tuple[ObservationNode | ObservationFrame, int]] = [
        (part, 0) for part in reversed(document.parts)
    ]
    while stack:
        part, depth = stack.pop()
        if isinstance(part, ObservationFrame):
            entries.append(
                frame(
                    depth,
                    loaded=part.document is not None,
                    target=Tokens.token(part.target),
                    url=part.url,
                )
            )
            children = () if part.document is None else part.document.parts
        else:
            entries.append(
                node(
                    depth,
                    part.role,
                    part.name,
                    target=Tokens.token(part.target),
                    interactive=part.interactive,
                    states=part.states,
                )
            )
            children = part.children
        stack.extend((child, depth + 1) for child in reversed(children))
    return entries


def match_entry(found: ObservationMatch) -> Entry:
    return match(
        found.role,
        found.name,
        Tokens.token(found.target),
        found.text,
        name_mismatch=found.name_mismatch,
    )


class RecordingAdapter(InMemoryObservationAdapter):
    def __init__(self, tokens: Tokens) -> None:
        super().__init__(pages={})
        self.tokens = tokens
        self.exchanges: list[Step] = []
        self.malformed: dict[str, Step] = {}
        self.unexpected = False
        self.whole_page_when_scoped = False

    def drain(self) -> list[Step]:
        drained, self.exchanges = self.exchanges, []
        return drained

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        exchange: Step = {
            "call": "capture",
            "tab": tab_id,
            "target": Tokens.token(target),
        }
        self.exchanges.append(exchange)
        if self.unexpected:
            exchange["failure"] = UNEXPECTED
            raise RuntimeError("engine secret and page data")
        malformed = self.malformed.get(tab_id)
        if malformed is not None and self.capture_failure is None:
            exchange["returned"] = malformed
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        try:
            page = await super().capture(
                tab_id, target=None if self.whole_page_when_scoped else target
            )
        except ObservationAdapterError as error:
            exchange["failure"] = error.failure.value
            raise
        exchange["returned"] = {
            "url": page.url,
            "document": {"entries": flat(page.document)},
        }
        return page

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]:
        exchange: Step = {
            "call": "find",
            "tab": tab_id,
            "kind": ObservationLookupKind(kind).value,
            "query": query,
            "name": name,
            "limit": limit,
        }
        self.exchanges.append(exchange)
        try:
            found = await super().find(tab_id, kind, query, name=name, limit=limit)
        except ObservationAdapterError as error:
            exchange["failure"] = error.failure.value
            raise
        exchange["returned"] = [match_entry(each) for each in found]
        return found

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        exchange: Step = {
            "call": "resolve_url",
            "tab": tab_id,
            "target": Tokens.token(target),
        }
        self.exchanges.append(exchange)
        try:
            url = await super().resolve_url(tab_id, target=target)
        except ObservationAdapterError as error:
            exchange["failure"] = error.failure.value
            raise
        exchange["returned"] = url
        return url

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        same = await super().same_elements(tab_id, known, found)
        self.exchanges.append(
            {
                "call": "same_elements",
                "tab": tab_id,
                "known": [Tokens.token(each) for each in known],
                "found": [Tokens.token(each) for each in found],
                "returned": list(same),
            }
        )
        return same


def descriptor_entry(descriptor: ElementDescriptor) -> Entry:
    return {
        "role": descriptor.role,
        "name": descriptor.name,
        "path": None
        if descriptor.path is None
        else [[role, name] for role, name in descriptor.path],
        "unique": descriptor.unique,
    }


def element_entry(element: DescribedElement) -> Entry:
    return {
        "descriptor": descriptor_entry(element.descriptor),
        "target": Tokens.token(element.target),
        "reportable": element.reportable,
        "states": list(element.states),
    }


def supersession_entry(supersession: Supersession | None) -> Entry | None:
    if supersession is None:
        return None
    return {
        "observation": supersession.observation,
        "target": Tokens.token(supersession.target),
    }


def compact(value: object, *, ascii_only: bool = False) -> str:
    return json.dumps(value, separators=(",", ":"), ensure_ascii=ascii_only)


class Scenario:
    def __init__(
        self,
        name: str,
        covers: Sequence[str],
        *,
        snapshot_bytes: int | None = None,
        find_limit: int | None = None,
        kept_refs: int | None = None,
        superseded_kept: int | None = None,
    ) -> None:
        self.name = name
        self.covers = list(covers)
        self.options: Entry = {
            "snapshot_bytes": snapshot_bytes,
            "find_limit": find_limit,
            "kept_refs": kept_refs,
            "superseded_kept": superseded_kept,
        }
        self.tokens = Tokens()
        self.adapter = RecordingAdapter(self.tokens)
        self.engine = ObservationEngine(
            self.adapter,
            snapshot_bytes=snapshot_bytes,
            find_limit=find_limit,
            kept_refs=ACTIVE_REFS_KEPT if kept_refs is None else kept_refs,
        )
        self.steps: list[Step] = []
        self.prepared: dict[str, PreparedSnapshot] = {}
        self.surveys: dict[str, PageSurvey] = {}

    def page(self, entries: Sequence[Entry], *, tab: str = TAB, url: str = URL) -> None:
        try:
            document = tree(entries, self.tokens)
        except ValueError:
            self.adapter.malformed[tab] = {
                "url": url,
                "document": {"entries": list(entries)},
            }
            return
        self.adapter.malformed.pop(tab, None)
        self.adapter.set_page(tab, ObservationPage(url, document))

    def matches(
        self,
        kind: ObservationLookupKind,
        query: str,
        rows: Sequence[Entry],
        *,
        name: str | None = None,
    ) -> None:
        self.adapter.set_matches(
            kind,
            query,
            [
                ObservationMatch(
                    cast("str", row["role"]),
                    cast("str | None", row["name"]),
                    self.tokens.target(row["target"]),
                    cast("str | None", row["text"]),
                    cast("bool", row["name_mismatch"]),
                )
                for row in rows
            ],
            name=name,
        )

    def url(self, token: str, url: str | None) -> None:
        self.adapter.url_results[self.tokens.target(token)] = url

    async def _run[Result](
        self,
        step: Step,
        call: Awaitable[Result],
        render: Callable[[Result], object],
        workspace: str,
        tab: str,
    ) -> Result | None:
        try:
            value = await call
        except ObservationEngineError as error:
            step["adapter"] = self.adapter.drain()
            step["error"] = {"code": error.code.value, "detail": error.detail}
            value = None
        else:
            step["adapter"] = self.adapter.drain()
            step["result"] = render(value)
        step["state"] = self.state(workspace, tab)
        self.steps.append(step)
        return value

    def _record(self, step: Step, result: object, workspace: str, tab: str) -> None:
        step["result"] = result
        step["state"] = self.state(workspace, tab)
        self.steps.append(step)

    async def snapshot(
        self,
        *,
        workspace: str = WORKSPACE,
        tab: str = TAB,
        interactive_only: bool = False,
        target: str | None = None,
        full: bool = False,
        publish: bool = True,
        label: str | None = None,
        summary: bool = False,
    ) -> None:
        step: Step = {
            "do": "snapshot",
            "workspace": workspace,
            "tab": tab,
            "interactive_only": interactive_only,
            "target": target,
            "full": full,
            "publish": publish,
            "label": label,
            "summary": summary,
        }

        async def observe() -> PreparedSnapshot:
            prepared = await self.engine.prepare_snapshot(
                workspace,
                tab,
                interactive_only=interactive_only,
                target=self.tokens.target(target),
                full=full,
            )
            if publish:
                self.engine.publish(prepared)
            return prepared

        prepared = await self._run(
            step,
            observe(),
            lambda prepared: self.snapshot_entry(prepared, summary=summary),
            workspace,
            tab,
        )
        if label is not None and prepared is not None:
            self.prepared[label] = prepared

    @staticmethod
    def snapshot_entry(prepared: PreparedSnapshot, *, summary: bool) -> Entry:
        if summary:
            return {
                "summary": {
                    "refs": len(prepared.refs),
                    "content_bytes": len(prepared.content.encode()),
                },
                "truncated": prepared.truncated,
                "returned_bytes": prepared.returned_bytes,
                "total_bytes": prepared.total_bytes,
            }
        return {
            "content": prepared.content,
            "truncated": prepared.truncated,
            "returned_bytes": prepared.returned_bytes,
            "total_bytes": prepared.total_bytes,
            "refs": [
                [ref, Tokens.token(target)] for ref, target in prepared.refs.items()
            ],
            "descriptors": [
                [ref, descriptor_entry(descriptor)]
                for ref, descriptor in prepared.descriptors.items()
            ],
        }

    async def find(
        self,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
        full: bool = False,
        with_url: bool = False,
        workspace: str = WORKSPACE,
        tab: str = TAB,
        publish: bool = True,
    ) -> None:
        step: Step = {
            "do": "find",
            "workspace": workspace,
            "tab": tab,
            "kind": kind.value,
            "query": query,
            "name": name,
            "limit": limit,
            "full": full,
            "with_url": with_url,
            "publish": publish,
        }

        async def look() -> PreparedFind:
            prepared = await self.engine.prepare_find(
                workspace,
                tab,
                kind,
                query,
                name=name,
                limit=limit,
                full=full,
                with_url=with_url,
            )
            if publish:
                self.engine.publish(prepared)
            return prepared

        await self._run(step, look(), self.find_entry, workspace, tab)

    @staticmethod
    def find_entry(prepared: PreparedFind) -> Entry:
        return {
            "matches": [
                [[key, value] for key, value in row.items()] for row in prepared.matches
            ],
            "matches_bytes": len(compact(list(prepared.matches), ascii_only=True)),
            "has_more": prepared.has_more,
            "refs": [
                [ref, Tokens.token(target)] for ref, target in prepared.refs.items()
            ],
            "near_names": list(prepared.near_names),
            "descriptors": [
                [ref, descriptor_entry(descriptor)]
                for ref, descriptor in prepared.descriptors.items()
            ],
        }

    def publish(
        self, label: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        step: Step = {"do": "publish", "label": label}
        try:
            self.engine.publish(self.prepared[label])
        except ObservationEngineError as error:
            step["error"] = {"code": error.code.value, "detail": error.detail}
        else:
            step["result"] = None
        step["state"] = self.state(workspace, tab)
        self.steps.append(step)

    async def survey(
        self,
        label: str,
        *,
        target: str | None = None,
        workspace: str = WORKSPACE,
        tab: str = TAB,
    ) -> None:
        step: Step = {
            "do": "survey",
            "workspace": workspace,
            "tab": tab,
            "target": target,
            "label": label,
        }
        survey = await self._run(
            step,
            self.engine.survey(workspace, tab, target=self.tokens.target(target)),
            lambda survey: {
                "url": survey.url,
                "elements": [element_entry(each) for each in survey.elements],
                "frame_urls": list(survey.frame_urls),
            },
            workspace,
            tab,
        )
        if survey is not None:
            self.surveys[label] = survey

    async def attach(
        self,
        survey: str,
        elements: Sequence[int],
        *,
        known: Sequence[tuple[int, str]] | None = None,
        held: bool = False,
        supersede: bool = False,
        workspace: str = WORKSPACE,
        tab: str = TAB,
    ) -> None:
        surveyed = self.surveys[survey]
        chosen = [surveyed.elements[index] for index in elements]
        step: Step = {
            "do": "attach",
            "workspace": workspace,
            "tab": tab,
            "survey": survey,
            "elements": list(elements),
            "known": None if known is None else [list(pair) for pair in known],
            "held": held,
            "supersede": supersede,
        }

        async def attached() -> tuple[str | None, ...]:
            given = dict(known) if known is not None else None
            if held:
                assert all(element.target is not None for element in chosen)
                given = await self.engine.held_refs(
                    workspace, tab, [element.target for element in chosen]
                )
            return self.engine.attach(
                workspace, tab, surveyed.token, chosen, given, supersede=supersede
            )

        await self._run(step, attached(), list, workspace, tab)

    def include(
        self,
        label: str,
        survey: str,
        element: int,
        *,
        workspace: str = WORKSPACE,
        tab: str = TAB,
    ) -> None:
        prepared, ref = self.engine.include(
            self.prepared[label], self.surveys[survey].elements[element]
        )
        self.prepared[label] = prepared
        self._record(
            {"do": "include", "label": label, "survey": survey, "element": element},
            ref,
            workspace,
            tab,
        )

    async def replacement(
        self,
        ref: str,
        stale_target: str,
        *,
        listing_limit: int,
        workspace: str = WORKSPACE,
        tab: str = TAB,
    ) -> None:
        step: Step = {
            "do": "replacement",
            "workspace": workspace,
            "tab": tab,
            "ref": ref,
            "stale_target": stale_target,
            "listing_limit": listing_limit,
        }
        await self._run(
            step,
            self.engine.replacement_for(
                workspace,
                tab,
                ref,
                self.tokens.target(stale_target),
                listing_limit=listing_limit,
            ),
            lambda replacement: (
                {"target": Tokens.token(replacement.target)}
                if replacement.target is not None
                else {
                    "listed": [
                        [listed, element_entry(element)]
                        for listed, element in replacement.listed
                    ]
                }
            ),
            workspace,
            tab,
        )

    def resolve(self, ref: str, *, workspace: str = WORKSPACE, tab: str = TAB) -> None:
        step: Step = {"do": "resolve", "workspace": workspace, "tab": tab, "ref": ref}
        try:
            target = self.engine.resolve(workspace, tab, ref)
        except ObservationEngineError as error:
            step["error"] = {"code": error.code.value, "detail": error.detail}
        else:
            step["result"] = Tokens.token(target)
        step["state"] = self.state(workspace, tab)
        self.steps.append(step)

    def superseded(
        self, ref: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        self._record(
            {"do": "superseded", "workspace": workspace, "tab": tab, "ref": ref},
            supersession_entry(self.engine.superseded(workspace, tab, ref)),
            workspace,
            tab,
        )

    def expire_ref(
        self, ref: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        self.engine.expire_ref(workspace, tab, ref)
        self._record(
            {"do": "expire_ref", "workspace": workspace, "tab": tab, "ref": ref},
            None,
            workspace,
            tab,
        )

    def expire_target(
        self, target: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        self.engine.expire_target(workspace, tab, self.tokens.target(target))
        self._record(
            {
                "do": "expire_target",
                "workspace": workspace,
                "tab": tab,
                "target": target,
            },
            None,
            workspace,
            tab,
        )

    def invalidate_tab(self, *, workspace: str = WORKSPACE, tab: str = TAB) -> None:
        self.engine.invalidate_tab(workspace, tab)
        self._record(
            {"do": "invalidate_tab", "workspace": workspace, "tab": tab},
            None,
            workspace,
            tab,
        )

    def status(self, workspace: str, tab: str, ref: str) -> str:
        try:
            self.engine.resolve(workspace, tab, ref)
        except ObservationEngineError as error:
            return error.code.value
        return "active"

    def state(self, workspace: str, tab: str) -> Entry:
        engine = self.engine
        next_ref = engine.next_ref_number(workspace)
        refs = [f"@e{number}" for number in range(1, next_ref)]
        return {
            "next_ref": next_ref,
            "active": [
                [ref, Tokens.token(target)]
                for ref, target in engine.active_refs(workspace, tab).items()
            ],
            "current": list(engine.current_refs(workspace, tab)),
            "refs": [
                {
                    "ref": ref,
                    "status": self.status(workspace, tab, ref),
                    "superseded": supersession_entry(
                        engine.superseded(workspace, tab, ref)
                    ),
                    "descriptor": None
                    if (descriptor := engine.descriptor_of(workspace, tab, ref)) is None
                    else descriptor_entry(descriptor),
                }
                for ref in refs
            ],
        }

    def entry(self) -> Entry:
        return {
            "name": self.name,
            "covers": self.covers,
            "engine": self.options,
            "steps": self.steps,
        }


def engine_test(name: str) -> str:
    return f"{ENGINE_TESTS}.{name}"


async def later_observations_keep_unlisted_refs() -> Scenario:
    s = Scenario(
        "later-observations-keep-unlisted-refs-and-relist-held-ones",
        [
            engine_test(
                "test_later_observations_keep_unlisted_refs_and_relist_held_ones"
            )
        ],
    )
    s.page(
        [
            node(0, "dialog", "Edit", target="sheet"),
            button(1, "Save", "save"),
            button(1, "Cancel", "cancel"),
        ]
    )
    await s.find(ROLE, "button", name="Save")
    await s.find(ROLE, "dialog")
    await s.snapshot()
    await s.find(ROLE, "dialog")
    s.superseded("@e1")
    return s


async def refs_beyond_the_kept_limit() -> Scenario:
    s = Scenario(
        "refs-beyond-the-kept-limit-record-what-superseded-them",
        [engine_test("test_refs_beyond_the_kept_limit_record_what_superseded_them")],
        kept_refs=2,
    )
    s.page([button(0, name, name.lower()) for name in ("One", "Two", "Three")])
    for name in ("One", "Two", "Three"):
        await s.find(ROLE, "button", name=name)
    s.invalidate_tab()
    return s


async def a_listing_beyond_the_kept_limit() -> Scenario:
    s = Scenario(
        "a-listing-beyond-the-kept-limit-keeps-all-it-lists",
        [engine_test("test_a_listing_beyond_the_kept_limit_keeps_all_it_lists")],
        kept_refs=2,
    )
    s.page([button(0, str(index), f"b{index}") for index in range(3)])
    await s.snapshot()
    return s


async def only_the_latest_superseded_refs() -> Scenario:
    superseded_kept = 3
    s = Scenario(
        "only-the-latest-superseded-refs-are-kept",
        [engine_test("test_only_the_latest_superseded_refs_are_kept")],
        kept_refs=1,
        superseded_kept=superseded_kept,
    )
    with mock.patch.object(observation, "SUPERSEDED_REFS_KEPT", superseded_kept):
        for prefix, count in (("a", 2), ("b", 2), ("c", 1)):
            s.page(
                [button(0, str(index), f"{prefix}{index}") for index in range(count)]
            )
            await s.snapshot()
    return s


async def full_snapshot_renders_ordered_nodes() -> Scenario:
    s = Scenario(
        "full-snapshot-renders-ordered-nodes-and-refs",
        [engine_test("test_full_snapshot_renders_ordered_nodes_and_refs")],
    )
    s.page([node(0, "heading", "Title"), button(0, "Save", "save")])
    await s.snapshot()
    return s


async def targetless_nodes_and_unavailable_frames() -> Scenario:
    s = Scenario(
        "targetless-nodes-and-unavailable-frames-follow-mode-rules",
        [engine_test("test_targetless_nodes_and_unavailable_frames_follow_mode_rules")],
    )
    s.page(
        [
            node(0, "heading", "Observed title"),
            node(0, "generic"),
            button(1, "Child", "child"),
            node(0, "button", "Missing", interactive=True),
            frame(0, loaded=False),
            node(0, "heading", "After frame"),
        ]
    )
    await s.snapshot()
    await s.snapshot(interactive_only=True)
    return s


async def bounds_publish_only_visible_refs() -> Scenario:
    s = Scenario(
        "bounds-publish-only-visible-refs-and-reserve-hidden-numbers",
        [
            engine_test(
                "test_bounds_publish_only_visible_refs_and_reserve_hidden_numbers"
            )
        ],
        snapshot_bytes=75,
    )
    s.page([button(0, "First", "first"), button(0, "ref=e2", "second")])
    await s.snapshot()
    await s.snapshot()
    return s


async def snapshot_utf8_output_bound() -> Scenario:
    s = Scenario(
        "snapshot-uses-shared-line-and-utf8-output-bound",
        [engine_test("test_snapshot_uses_shared_line_and_utf8_output_bound")],
        snapshot_bytes=45,
    )
    s.page([node(0, "text", "éééé")])
    await s.snapshot(publish=False)
    return s


async def overlong_first_snapshot_line() -> Scenario:
    s = Scenario(
        "overlong-first-snapshot-line-returns-no-partial-line-or-ref",
        [
            engine_test(
                "test_overlong_first_snapshot_line_returns_no_partial_line_or_ref"
            )
        ],
    )
    s.page([button(0, "Save", "save")], url=f"{URL}{'x' * 20_000}")
    await s.snapshot(publish=False)
    return s


async def find_reports_has_more() -> Scenario:
    s = Scenario(
        "find-reports-has-more-and-hints-adapter-with-n-plus-one",
        [
            engine_test("test_find_reports_has_more_and_hints_adapter_with_n_plus_one"),
            engine_test(
                "test_find_preserves_adapter_order_bounds_rows_and_publishes_returned_refs"
            ),
        ],
    )
    s.matches(
        TEXT,
        "match",
        [match("link", name, name) for name in ("third", "first", "second")],
    )
    await s.find(TEXT, "match", limit=2)
    await s.find(TEXT, "match", full=True)
    return s


async def text_find_rows_carry_an_excerpt() -> Scenario:
    s = Scenario(
        "text-find-rows-carry-an-excerpt-around-the-first-match",
        [engine_test("test_text_find_rows_carry_an_excerpt_around_the_first_match")],
    )
    before = " ".join(f"lead{index}" for index in range(30))
    after = " ".join(f"tail{index}" for index in range(30))
    s.matches(
        TEXT,
        "Price",
        [
            match("listitem", None, "item", "Price 9"),
            match("paragraph", None, "para", f"{before}\n  Price: 12 EUR  {after}"),
            match("button", "Buy", "buy", "Buy at this price"),
            match("generic", None, "bare"),
        ],
    )
    await s.find(TEXT, "Price")
    return s


async def role_and_label_rows() -> Scenario:
    s = Scenario(
        "role-and-label-rows-have-no-text-column",
        [engine_test("test_role_and_label_rows_have_no_text_column")],
    )
    for kind in (ROLE, LABEL):
        s.matches(
            kind, "query", [match("button", "Save", f"{kind.value}-save", "Save")]
        )
    for kind in (ROLE, LABEL):
        await s.find(kind, "query")
    return s


async def find_projects_urls() -> Scenario:
    s = Scenario(
        "find-projects-urls-from-exact-targets-and-keeps-nulls",
        [engine_test("test_find_projects_urls_from_exact_targets_and_keeps_nulls")],
    )
    s.url("first", "https://example.test/first")
    s.url("second", None)
    s.matches(
        ROLE, "link", [match("link", "First", "first"), match("link", None, "second")]
    )
    await s.find(ROLE, "link", with_url=True)
    return s


async def find_url_failure_preserves_refs() -> Scenario:
    s = Scenario(
        "find-url-failure-preserves-refs-and-consumes-reserved-numbers",
        [
            engine_test(
                "test_find_url_failure_preserves_refs_and_consumes_reserved_numbers"
            )
        ],
    )
    s.url("first", "https://example.test/first")
    s.url("replacement", None)
    s.matches(ROLE, "link", [match("link", "First", "first")])
    await s.find(ROLE, "link")
    s.matches(ROLE, "link", [match("link", "Replacement", "replacement")])
    s.adapter.resolve_url_failure = ObservationAdapterFailure.TRANSPORT
    await s.find(ROLE, "link", with_url=True)
    s.adapter.resolve_url_failure = None
    await s.find(ROLE, "link", with_url=True)
    return s


async def find_url_output_obeys_hard_ceiling() -> Scenario:
    s = Scenario(
        "find-url-output-obeys-hard-ceiling-before-publication",
        [engine_test("test_find_url_output_obeys_hard_ceiling_before_publication")],
    )
    s.url("first", "https://example.test/first")
    s.matches(ROLE, "link", [match("link", "First", "first")])
    await s.find(ROLE, "link")
    s.matches(ROLE, "link", [match("link", "Oversized", "oversized")])
    s.url("oversized", f"{URL}{'x' * HARD_OUTPUT_BYTES}")
    await s.find(ROLE, "link", limit=1, with_url=True)
    for count in (HARD_OUTPUT_BYTES // 6 + 10, HARD_OUTPUT_BYTES // 6 - 30):
        s.url("oversized", f"{URL}{'é' * count}")
        await s.find(ROLE, "link", limit=1, with_url=True)
    return s


async def targetless_find_matches() -> Scenario:
    s = Scenario(
        "targetless-find-matches-are-omitted-without-consuming-ref-numbers",
        [
            engine_test(
                "test_targetless_find_matches_are_omitted_without_consuming_ref_numbers"
            )
        ],
    )
    s.page(
        [
            node(0, "button", "First", target="first"),
            node(0, "button", "Observed only"),
            node(0, "button", None, target="second"),
            node(0, "button", "Hidden", target="hidden"),
            node(0, "link", "Next", target="next"),
        ]
    )
    await s.find(ROLE, "button", limit=2)
    await s.find(ROLE, "link")
    return s


async def empty_named_find_lists_close_names() -> Scenario:
    s = Scenario(
        "empty-named-find-lists-close-names-of-the-same-role",
        [
            engine_test("test_empty_named_find_lists_close_names_of_the_same_role"),
            engine_test("test_name_mismatch_rows_never_receive_refs"),
        ],
    )
    s.page(
        [
            node(0, "button", "Theme Custom", target="custom"),
            node(0, "button", "Publish", target="publish"),
            node(0, "link", "Theme", target="link"),
            node(0, "button", "Themes"),
        ]
    )
    await s.find(ROLE, "button", name="Theme", publish=False)
    await s.find(ROLE, "button", name="Publish", publish=False)
    s.matches(
        ROLE,
        "button",
        [match("button", "Theme Custom", "custom", name_mismatch=True)],
        name="Theme",
    )
    await s.find(ROLE, "button", name="Theme", publish=False)
    return s


async def replacement_and_detachment() -> Scenario:
    s = Scenario(
        "replacement-and-detachment-keep-exact-ref-identity",
        [engine_test("test_replacement_and_detachment_keep_exact_ref_identity")],
    )
    s.matches(ROLE, "button", [match("button", "Save", "old")])
    await s.find(ROLE, "button")
    s.matches(ROLE, "button", [match("button", "Save", "replacement")])
    await s.find(ROLE, "button")
    s.expire_target("old")
    s.expire_target("replacement")
    return s


async def failed_and_empty_finds() -> Scenario:
    s = Scenario(
        "failed-and-empty-finds-preserve-refs",
        [engine_test("test_failed_and_empty_finds_preserve_refs")],
    )
    s.matches(TEXT, "save", [match("button", "Save", "save")])
    await s.find(TEXT, "save")
    s.adapter.find_failure = ObservationAdapterFailure.TRANSPORT
    await s.find(TEXT, "save")
    s.adapter.find_failure = None
    s.matches(TEXT, "missing", [])
    await s.find(TEXT, "missing")
    return s


async def malformed_captures() -> Scenario:
    s = Scenario(
        "malformed-captures-are-sanitized-and-preserve-prior-refs",
        [engine_test("test_malformed_capture_is_sanitized_and_preserves_prior_refs")],
    )
    s.page([button(0, "Save", "save")])
    await s.snapshot()
    for entries in (
        [node(0, "")],
        [node(0, "button\n")],
        [node(0, "button\r")],
        [node(0, "but\0ton")],
        [node(0, "button", states=["dis\0abled"])],
        [node(0, "button", states=["checked", "a\nb"])],
        [node(1, "button")],
        [node(-1, "button")],
        [node(0, "list"), node(2, "listitem")],
        [frame(0, loaded=False), node(1, "button")],
    ):
        s.page(entries)
        await s.snapshot()
    for row in (match("", "Save", "a"), match("button\n", "Save", "b")):
        s.matches(ROLE, "button", [row])
        await s.find(ROLE, "button")
    return s


async def closed_adapter_failures() -> Scenario:
    s = Scenario(
        "closed-adapter-failures-map-to-closed-engine-codes",
        [
            engine_test("test_closed_adapter_failures_map_to_closed_engine_codes"),
            engine_test("test_untyped_adapter_failures_are_sanitized"),
        ],
    )
    s.page([button(0, "Save", "save")])
    for failure in ObservationAdapterFailure:
        s.adapter.capture_failure = failure
        await s.snapshot()
        s.adapter.capture_failure = None
        s.adapter.find_failure = failure
        await s.find(ROLE, "button")
        s.adapter.find_failure = None
    s.adapter.unexpected = True
    await s.snapshot()
    return s


async def publish_after_invalidation() -> Scenario:
    s = Scenario(
        "publish-rejects-a-prepared-result-after-invalidation",
        [
            engine_test(
                "test_publish_rejects_a_prepared_result_after_lifecycle_invalidation"
            ),
            engine_test("test_prepare_snapshot_does_not_publish_until_publish"),
        ],
    )
    s.page([button(0, "First", "first")])
    await s.snapshot(publish=False, label="first")
    s.publish("first")
    await s.snapshot(publish=False, label="again")
    s.invalidate_tab()
    s.publish("again")
    s.page([button(0, "Second", "second")])
    await s.snapshot()
    return s


async def model_facing_output() -> Scenario:
    s = Scenario(
        "full-and-interactive-observations-have-stable-model-facing-output",
        [
            (
                f"{SNAPSHOT_TESTS}."
                "test_full_and_interactive_observations_have_stable_model_facing_output"
            )
        ],
    )
    s.page(
        [
            node(0, "document", "Example"),
            node(1, "heading", "Welcome", target="welcome", states=["level=1"]),
            node(2, "text", "Hello"),
            node(
                1,
                "button",
                "Search",
                target="search",
                interactive=True,
                states=["disabled"],
            ),
            node(1, "navigation", "Primary", target="primary"),
            node(2, "link", "Docs", target="docs", interactive=True),
            frame(1),
            node(2, "link", "Child link", target="child", interactive=True),
            frame(1, loaded=False),
        ],
        url="https://example.test/path?query=one",
    )
    await s.snapshot()
    await s.snapshot(interactive_only=True)
    return s


async def ref_eligible_without_targets() -> Scenario:
    s = Scenario(
        "ref-eligible-nodes-without-targets-are-rendered-without-refs",
        [
            f"{SNAPSHOT_TESTS}.test_ref_eligible_nodes_without_targets_are_rendered_without_refs"
        ],
    )
    s.page([node(0, "button", "Broken", interactive=True)])
    await s.snapshot(interactive_only=True)
    s.page(
        [
            node(0, "heading", "Welcome"),
            node(0, "dialog", "Confirm"),
            node(0, "img", "Logo"),
            node(0, "img"),
        ]
    )
    await s.snapshot()
    await s.snapshot(interactive_only=True)
    return s


async def names_and_urls_are_quoted_as_json() -> Scenario:
    s = Scenario(
        "snapshot-quotes-names-and-urls-as-json",
        [f"{SNAPSHOT_TESTS}.test_snapshot_replaces_invalid_unicode_code_units"],
    )
    awkward = 'q"b\\s/\b\f\n\r\t\x00\x1f\x7f\x85 é😀�'
    s.page(
        [
            node(0, "text", "�"),
            node(0, "button", awkward, target="awkward", interactive=True),
            node(0, "textbox", "", target="empty", interactive=True, states=["é"]),
        ],
        url=f"{URL}�{awkward}",
    )
    await s.snapshot()
    return s


async def deep_snapshot_trees() -> Scenario:
    s = Scenario(
        "deep-snapshot-trees-render-without-recursion-failure",
        [f"{SNAPSHOT_TESTS}.test_deep_snapshot_trees_render_without_recursion_failure"],
    )
    s.page(
        [node(depth, "group", f"Depth {depth}") for depth in range(600)]
        + [button(600, "Deep action", "deep")]
    )
    await s.snapshot(full=True, summary=True)
    s.resolve("@e1")
    return s


async def snapshot_bounds_before_activation() -> Scenario:
    s = Scenario(
        "snapshot-bounds-apply-before-the-new-ref-set-becomes-active",
        [
            f"{SNAPSHOT_TESTS}.test_snapshot_bounds_apply_before_the_new_ref_set_becomes_active"
        ],
    )
    long_name = "x" * 20_000
    s.page([node(0, "text", long_name)])
    await s.snapshot()
    await s.snapshot(full=True)
    s.page([button(0, long_name, "long")])
    await s.snapshot(interactive_only=True)
    s.page([button(0, "Keep me", "keep")])
    await s.snapshot()
    s.page([button(0, "x" * HARD_OUTPUT_BYTES, "oversized")])
    await s.snapshot(full=True)
    s.page(
        [
            button(0, "One", "one"),
            node(0, "text", "é" * 10),
            button(0, "Two", "two"),
            node(0, "text", "y" * 30),
            button(0, "Three", "three"),
        ]
    )
    return s


def visible_refs_at(limit: int) -> Callable[[], Awaitable[Scenario]]:
    async def scenario() -> Scenario:
        s = Scenario(
            f"visible-refs-follow-the-byte-bound-at-{limit}",
            [
                engine_test(
                    "test_bounds_publish_only_visible_refs_and_reserve_hidden_numbers"
                )
            ],
            snapshot_bytes=limit,
        )
        s.page(
            [
                button(0, "One", "one"),
                node(0, "text", "é" * 10),
                button(0, "Two", "two"),
                node(0, "text", "y" * 30),
                button(0, "Three", "three"),
            ]
        )
        await s.snapshot()
        return s

    return scenario


async def detached_scoped_snapshot() -> Scenario:
    s = Scenario(
        "detached-scoped-snapshot-expires-only-the-affected-ref",
        [
            f"{SNAPSHOT_TESTS}.test_detached_scoped_snapshot_expires_only_the_affected_ref",
            f"{LIFECYCLE_TESTS}.test_detached_scoped_snapshot_expires_only_the_affected_ref",
        ],
    )
    s.page([button(0, "First", "first"), button(0, "Second", "second")])
    await s.snapshot()
    await s.snapshot(target="second")
    s.adapter.capture_failure = ObservationAdapterFailure.TARGET_DETACHED
    await s.snapshot(target="first")
    s.expire_ref("@e1")
    s.expire_ref("@e9")
    return s


async def tabs_share_workspace_numbers() -> Scenario:
    s = Scenario(
        "success-replaces-only-the-target-tab-and-failure-preserves-refs",
        [
            f"{SNAPSHOT_TESTS}.test_success_replaces_only_the_target_tab_and_failure_preserves_refs",
            f"{SNAPSHOT_TESTS}.test_ref_numbering_increases_for_the_broker_lifetime_only",
        ],
    )
    s.page([button(0, "Continue", "first")])
    await s.snapshot()
    s.page([button(0, "Continue", "second")], tab="tab-2")
    await s.snapshot(tab="tab-2")
    s.page([button(0, "Continue", "replacement")])
    await s.snapshot()
    s.adapter.capture_failure = ObservationAdapterFailure.TRANSPORT
    await s.snapshot()
    s.adapter.capture_failure = None
    s.page([button(0, "Continue", "elsewhere")], tab="tab-2")
    await s.snapshot(workspace="workspace-2", tab="tab-2")
    s.resolve("@e2", tab="tab-2")
    s.resolve("@e2", tab="tab-1")
    return s


async def a_snapshot_keeps_refs_it_does_not_list() -> Scenario:
    s = Scenario(
        "a-snapshot-keeps-refs-it-does-not-list",
        [
            f"{LIFECYCLE_TESTS}.test_a_snapshot_keeps_refs_it_does_not_list",
            f"{LIFECYCLE_TESTS}.test_targetless_snapshot_nodes_burn_no_public_ref_numbers",
        ],
    )
    s.page([button(0, "First", "first")])
    await s.snapshot()
    s.page([button(0, "Second", "second")])
    await s.snapshot()
    s.page(
        [button(0, "Minted", "minted"), node(0, "button", "Broken", interactive=True)]
    )
    await s.snapshot()
    s.page([button(0, "After failure", "after"), button(0, "First again", "first")])
    await s.snapshot()
    return s


async def a_superseded_ref_names_the_new_ref() -> Scenario:
    s = Scenario(
        "a-superseded-ref-names-its-observation-and-the-new-ref",
        [
            f"{LIFECYCLE_TESTS}.test_a_superseded_ref_names_its_observation_and_the_new_ref"
        ],
        kept_refs=1,
    )
    s.page([node(0, "heading", "Profile", target="heading"), button(0, "Save", "save")])
    s.matches(ROLE, "heading", [match("heading", "Profile", "heading")])
    await s.snapshot()
    await s.find(ROLE, "heading")
    s.superseded("@e2")
    await s.survey("now")
    await s.attach("now", [1])
    s.superseded("@e2")
    return s


async def scoped_snapshot_keeps_unlisted_refs() -> Scenario:
    s = Scenario(
        "scoped-snapshot-keeps-unlisted-refs-and-failure-expires-its-ref",
        [
            f"{LIFECYCLE_TESTS}.test_scoped_snapshot_keeps_unlisted_refs_and_failure_expires_its_ref",
            f"{LIFECYCLE_TESTS}.test_snapshot_ref_scopes_to_the_exact_observed_element",
        ],
    )
    s.adapter.whole_page_when_scoped = True
    s.page([button(0, "First tab", "first")])
    await s.snapshot()
    s.page([button(0, "Second tab", "second")], tab="tab-2")
    await s.snapshot(tab="tab-2")
    s.page([button(0, "Scoped replacement", "scoped")])
    await s.snapshot(target="first")
    s.adapter.whole_page_when_scoped = False
    s.adapter.capture_failure = ObservationAdapterFailure.TARGET_DETACHED
    await s.snapshot(target="scoped")
    s.expire_ref("@e3")
    s.resolve("@e2", tab="tab-2")
    return s


def shop() -> list[Entry]:
    return [
        node(0, "document", "Shop"),
        node(1, "navigation", "Main", target="nav"),
        node(2, "link", "Home", target="home", interactive=True),
        node(2, "link", "Home", target="home-again", interactive=True),
        node(1, "text", "Note"),
        node(2, "button", "Hidden", target="hidden", interactive=True),
        node(1, "dialog", "Confirm"),
        node(2, "button", "OK", target="ok", interactive=True, states=["focused"]),
        frame(1, target="frame-a", url="https://frame.test/a"),
        node(2, "group", "Inner"),
        node(3, "button", "Pay", target="pay", interactive=True),
        frame(3, loaded=False, url="https://frame.test/nested"),
        frame(1, loaded=False, url="https://frame.test/b"),
        node(1, "img", "Logo", target="logo"),
        node(1, "generic"),
        node(2, "textbox", None, interactive=True),
        node(2, "text", "Small print"),
        frame(3, url="https://frame.test/in-text"),
        node(4, "button", "In text", target="in-text", interactive=True),
    ]


async def survey_describes_elements() -> Scenario:
    s = Scenario(
        "survey-describes-elements-with-paths-and-attaches-them",
        [
            "tests.test_action_changes",
            "tests.test_modals",
            "tests.test_read_refs.ReadRefContractTests.test_reading_again_keeps_each_control_ref",
        ],
    )
    s.page(shop())
    await s.survey("whole")
    await s.survey("scoped", target="nav")
    await s.snapshot(interactive_only=True)
    await s.attach("whole", [0, 1, 2], held=True)
    await s.attach("whole", [3, 4, 5], known=[(0, "@e1"), (1, "@e1"), (2, "@e99")])
    await s.attach("whole", [5, 6, 7], known=[(0, "@e3"), (1, "@e3")])
    await s.attach("scoped", [0, 1], held=True, supersede=True)
    await s.snapshot(publish=False, label="pending")
    s.include("pending", "whole", 6)
    s.publish("pending")
    s.invalidate_tab()
    await s.attach("whole", [0])
    return s


def login(save: str, *, twice: str | None = None) -> list[Entry]:
    entries = [
        node(0, "form", "Login"),
        node(1, "button", "Save", target=save, interactive=True),
    ]
    if twice is not None:
        entries.append(node(1, "button", "Save", target=twice, interactive=True))
    return [
        *entries,
        node(1, "textbox", "Email", target="email", interactive=True),
        node(0, "form", "Other"),
        node(1, "button", "Go", target="go", interactive=True),
        node(0, "dialog", "Help"),
    ]


async def replacement_reattaches_a_unique_match() -> Scenario:
    s = Scenario(
        "replacement-reattaches-a-unique-match-and-lists-the-rest",
        ["tests.test_element_actions", "tests.test_action_reports"],
    )
    s.page(login("save-1"))
    await s.snapshot()
    s.page(login("save-2"))
    s.expire_ref("@e1")
    await s.replacement("@e1", "save-1", listing_limit=10)
    s.page(login("save-3", twice="save-4"))
    s.expire_ref("@e1")
    await s.replacement("@e1", "save-2", listing_limit=10)
    s.page(login("save-5"))
    await s.replacement("@e5", "save-4", listing_limit=10)
    await s.replacement("@e2", "missing", listing_limit=2)
    await s.replacement("@e99", "missing", listing_limit=3)
    s.page([node(0, "form", "Login"), node(1, "textbox", "Email", target="email")])
    await s.replacement("@e1", "save-5", listing_limit=10)
    s.adapter.capture_failure = ObservationAdapterFailure.TRANSPORT
    await s.replacement("@e1", "save-5", listing_limit=10)
    return s


async def replacement_after_find() -> Scenario:
    s = Scenario(
        "replacement-uses-find-descriptors-without-a-path",
        ["tests.test_element_actions"],
    )
    s.matches(ROLE, "button", [match("button", "Save", "save-1")])
    await s.find(ROLE, "button")
    s.page(login("save-2"))
    await s.replacement("@e1", "save-1", listing_limit=10)
    s.matches(
        ROLE, "button", [match("button", "Go", "go"), match("button", "Go", "go-2")]
    )
    await s.find(ROLE, "button")
    await s.replacement("@e2", "go-2", listing_limit=10)
    return s


SCENARIOS: Final[tuple[Callable[[], Awaitable[Scenario]], ...]] = (
    later_observations_keep_unlisted_refs,
    refs_beyond_the_kept_limit,
    a_listing_beyond_the_kept_limit,
    only_the_latest_superseded_refs,
    full_snapshot_renders_ordered_nodes,
    targetless_nodes_and_unavailable_frames,
    bounds_publish_only_visible_refs,
    snapshot_utf8_output_bound,
    overlong_first_snapshot_line,
    find_reports_has_more,
    text_find_rows_carry_an_excerpt,
    role_and_label_rows,
    find_projects_urls,
    find_url_failure_preserves_refs,
    find_url_output_obeys_hard_ceiling,
    targetless_find_matches,
    empty_named_find_lists_close_names,
    replacement_and_detachment,
    failed_and_empty_finds,
    malformed_captures,
    closed_adapter_failures,
    publish_after_invalidation,
    model_facing_output,
    ref_eligible_without_targets,
    names_and_urls_are_quoted_as_json,
    deep_snapshot_trees,
    snapshot_bounds_before_activation,
    *(visible_refs_at(limit) for limit in (39, 40, 62, 63, 64, 93, 94, 125, 126)),
    detached_scoped_snapshot,
    tabs_share_workspace_numbers,
    a_snapshot_keeps_refs_it_does_not_list,
    a_superseded_ref_names_the_new_ref,
    scoped_snapshot_keeps_unlisted_refs,
    survey_describes_elements,
    replacement_reattaches_a_unique_match,
    replacement_after_find,
)


@functools.cache
def engine_vectors() -> dict[str, object]:
    async def record() -> list[Scenario]:
        return [await scenario() for scenario in SCENARIOS]

    return {
        "limits": {
            "snapshot_bytes": DEFAULT_CONTENT_BYTES,
            "find_limit": DEFAULT_LIST_ITEMS,
            "kept_refs": ACTIVE_REFS_KEPT,
            "superseded_kept": SUPERSEDED_REFS_KEPT,
            "hard_output_bytes": HARD_OUTPUT_BYTES,
        },
        "cases": [scenario.entry() for scenario in asyncio.run(record())],
    }


def rendered_part(part: object) -> object:
    if isinstance(part, str):
        return DriverTextChunk(part)
    assert isinstance(part, dict)
    if "control" in part:
        return DriverControlMark(part["control"])
    document = part["frame"]
    return DriverChildFrame(
        None if document is None else rendered_document(cast("list[object]", document))
    )


def rendered_document(parts: Sequence[object]) -> DriverRenderedText:
    return DriverRenderedText(
        tuple(
            cast(
                "DriverTextChunk | DriverControlMark | DriverChildFrame",
                rendered_part(part),
            )
            for part in parts
        )
    )


def rendered_entry(parts: Sequence[object]) -> list[Entry]:
    entries: list[Entry] = []
    for part in parts:
        if isinstance(part, str):
            entries.append({"kind": "text", "text": part})
        elif isinstance(part, dict) and "control" in part:
            entries.append(
                {
                    "kind": "control",
                    "target": part["control"],
                    "value": None,
                    "placeholder": None,
                    "shown_text": None,
                }
            )
        else:
            assert isinstance(part, dict)
            document = part["frame"]
            entries.append(
                {
                    "kind": "frame",
                    "document": None
                    if document is None
                    else {"parts": rendered_entry(cast("list[object]", document))},
                }
            )
    return entries


def control(token: str) -> dict[str, object]:
    return {"control": token}


def child(parts: Sequence[object] | None) -> dict[str, object]:
    return {"frame": None if parts is None else list(parts)}


RENDERED_CASES: Final[
    tuple[tuple[str, Sequence[object], dict[str, str] | None], ...]
] = (
    (
        "marker-follows-text-and-stands-alone-at-a-line-start",
        [
            "Go to next",
            control("first"),
            " page.\n",
            control("second"),
            "\nEmail ",
            control("third"),
        ],
        {"first": "[@e1]", "second": "[@e2]"},
    ),
    (
        "words-after-a-marker-are-separated-from-it",
        ["One", control("a"), "Two", control("b"), "Close", control("c"), "."],
        {"a": "[@e1]", "b": "[@e2]", "c": "[@e3]"},
    ),
    (
        "each-marker-sees-the-text-around-it-up-to-other-markers",
        [
            "Intro\nOne",
            control("first"),
            " two",
            "\nThree",
            control("second"),
            " end",
        ],
        {"first": "[@e1]", "second": "[@e2]"},
    ),
    ("marks-are-ignored-without-a-marker-source", ["Save", control("save")], None),
    (
        "marks-inside-child-frames-use-the-same-marker-source",
        [child(["Child", control("inner")])],
        {"inner": "[@e9]"},
    ),
    (
        "frames-are-numbered-in-order-and-unavailable-ones-say-so",
        [
            "Top",
            child(None),
            child([child(["Deep\r\nline\r", control("deep")]), "after"]),
            "tail\n",
            child([]),
            control("last"),
        ],
        {"deep": "[@e1]", "last": "[@e2]"},
    ),
    (
        "alphanumeric-starts-after-a-marker-follow-python",
        [
            control("a"),
            "é",
            control("b"),
            "٣",
            control("c"),
            "́x",
            control("d"),
            "Ⓐ",
            control("e"),
            "_x",
            control("f"),
            "",
            control("g"),
            "\x1cz",
            control("h"),
            "²",
            control("i"),
            "Ⅰ",
        ],
        {letter: f"[{letter}]" for letter in "abcdefghi"},
    ),
    (
        "space-before-a-marker-follows-python-whitespace",
        [
            "a\x1c",
            control("a"),
            "b ",
            control("b"),
            "c\u200b",
            control("c"),
            "d\x85",
            control("d"),
            "e\0",
            control("e"),
            "\r",
            control("f"),
        ],
        {letter: f"[{letter}]" for letter in "abcdef"},
    ),
    (
        "an-unmarked-control-keeps-the-text-around-it",
        ["One", control("none"), "Two", control("a"), "Three"],
        {"a": "[@e1]"},
    ),
)


def marker(
    markers: dict[str, str] | None, contexts: list[list[object]]
) -> Callable[[DriverControlMark, str, str], str | None] | None:
    if markers is None:
        return None

    def mark(found: DriverControlMark, before: str, after: str) -> str | None:
        contexts.append([found.target, before, after])
        return markers.get(cast("str", found.target))

    return mark


def rendered_vectors() -> list[Entry]:
    vectors: list[Entry] = []
    for name, parts, markers in RENDERED_CASES:
        document = rendered_document(parts)
        contexts: list[list[object]] = []
        rendered = render_page_text(document, marker(markers, contexts))
        vectors.append(
            {
                "name": name,
                "document": {"parts": rendered_entry(parts)},
                "markers": markers,
                "rendered": rendered,
                "contexts": contexts,
                "normalized": normalize_rendered_text(rendered),
                "controls": rendered_controls(document),
            }
        )
    return vectors


BOUND_TEXT_CASES: Final[tuple[tuple[str, int, bool], ...]] = (
    ("", 1, False),
    ("abc", 3, False),
    ("abcd", 3, False),
    ("abcd", 3, True),
    ("ab\ncd", 4, False),
    ("ab\ncd", 4, True),
    ("ab\ncd", 3, True),
    ("éé", 3, False),
    ("aé", 2, False),
    ("😀x", 3, False),
    ("😀x", 4, False),
    ("one\ntwo\nthree", 13, True),
    ("one\ntwo\nthree", 8, False),
    ("\n\n", 1, True),
    ("x" * 20_000, DEFAULT_CONTENT_BYTES, False),
    ("é" * 10_000, DEFAULT_CONTENT_BYTES, False),
)

BOUND_ITEMS_CASES: Final[tuple[tuple[list[object], int], ...]] = (
    ([], 0),
    ([], 5),
    ([1, 2, 3], 0),
    ([1, 2, 3], 2),
    ([{"ref": "@e1", "role": "button", "name": "é😀"}, None, True], 2),
    ([{"b": [1.5, 1e16, -0.0, 1e-05]}, "\x7f ", {"z": {}, "a": []}], 3),
    ([{"name": "x" * 300}] * 4, 100),
)

EXCERPT_CASES: Final[tuple[tuple[str, str], ...]] = (
    ("Price 9", "Price"),
    (
        " ".join(f"lead{index}" for index in range(30))
        + "\n  Price: 12 EUR  "
        + " ".join(f"tail{index}" for index in range(30)),
        "Price",
    ),
    ("Buy at this price", "Price"),
    ("no match here at all, " * 6, "absent"),
    ("", "anything"),
    ("short", ""),
    ("a\x1cb\x1dc　d\x85e\u200bf", "c d"),
    ("Straße kaufen " + "x" * 60, "STRASSE"),
    ("Kelvin K and long s ſ and dotless ı " * 3, "k AND LONG S"),
    ("x" * 50 + " İstanbul " + "y" * 50, "istanbul"),
    ("x" * 50 + " ıSTANBUL " + "y" * 50, "Istanbul"),
    ("µ and μ, ϐ and β, ς σ Σ", "Μ AND Μ, Β AND Β, Σ Σ Σ"),
    ("Words" + " w" * 40 + " target" + " v" * 40, "target"),
    ("nospacesatall" * 10 + "target" + "nospacesatall" * 10, "target"),
    ("a.b*c(d)e[f]", ".B*C(D)E["),
    ("ﬁne ﬀ", "FINE"),
)

NEAR_NAME_CASES: Final[tuple[tuple[str, Sequence[str]], ...]] = (
    (
        "theme",
        (
            "Save",
            "Thyme",
            "Custom  THEME",
            "Theme Custom",
            "Theme Custom",
            "Theme 1",
            "Theme 22",
            "Theme 333",
            "Theme 4444",
        ),
    ),
    ("theme", ("Save", "Thyme")),
    ("theme", ("Theme Custom", "Theme Custom")),
    ("Theme Custom", ("Theme", "Them")),
    ("  ", ("Theme",)),
    ("Theme", ("", "  ", "　Theme　")),
    ("STRASSE", ("Straße", "strasse", "Strasse ")),
    ("ﬁle", ("FILE", "fil", "fi")),
    ("Σίσυφος", ("ΣΊΣΥΦΟΣ", "σίσυφοσ")),
    ("abcdefgh", ("abcdefxy", "abcdexyz", "abcxyzuv", "hgfedcba")),
    ("ab" * 120, ("ab" * 119 + "c", "ba" * 120, "a" * 240, "abc" * 80)),
    ("a" * 3 + "b" * 300, ("b" * 300 + "a" * 3, "a" * 303)),
)

SEQUENCE_CASES: Final[tuple[tuple[str, str], ...]] = (
    ("", "a"),
    ("abc", "abc"),
    ("abcd", "bcde"),
    ("theme", "thyme"),
    ("private", "pirate"),
    ("ab" * 120, "ba" * 120),
    ("a" * 3 + "b" * 300, "b" * 300 + "a" * 3),
    ("x" + "ab" * 150, "ab" * 150 + "x"),
    ("abcabcabc" * 30, "cbacbacba" * 30),
)

COLLECT_CASES: Final[tuple[tuple[list[Entry], int | None], ...]] = (
    (
        [
            match("button", "Observed only"),
            match("button", "First", "first"),
            match("button", "Second", "second"),
        ],
        2,
    ),
    (
        [
            match("button", "Observed only"),
            match("button", "First", "first"),
            match("button", "Second", "second"),
            match("button", "After"),
        ],
        1,
    ),
    ([match("button", "A", "a"), match("button", "B")], None),
    ([match("button", "A", "a"), match("button", "B")], 5),
)

SPLIT_CASES: Final[tuple[str, ...]] = (
    "",
    "  ",
    " a  b ",
    "a\x1cb\x1dc\x1ed\x1ff",
    "a b c d e　f",
    "a\u200bb\ufeffc\u180ed",
    "\t\n\x0b\x0c\r\x85  ",
)

CASEFOLD_CASES: Final[tuple[str, ...]] = (
    "Straße",
    "ﬁﬂﬀﬃ",
    "ΣΊΣΥΦΟΣ",
    "İstanbul",
    "ǅ",
    "ᾈ",
    "Kſİı",
    "Ꭰᏸ",
    "𐐀",
)


def collected(
    matches: Sequence[Entry], limit: int | None, tokens: Tokens
) -> tuple[ObservationMatch, ...]:
    return collect_find_matches(
        [
            ObservationMatch(
                cast("str", entry["role"]),
                cast("str | None", entry["name"]),
                tokens.target(entry["target"]),
                cast("str | None", entry["text"]),
            )
            for entry in matches
        ],
        limit,
    )


def ratio(first: str, second: str) -> float:
    from difflib import SequenceMatcher

    return SequenceMatcher(None, first, second).ratio()


def bounded_text_entry(text: str, limit: int, *, complete_lines: bool) -> Entry:
    bounded = bound_text(text, limit, complete_lines=complete_lines)
    return {
        "text": text,
        "limit": limit,
        "complete_lines": complete_lines,
        "content": bounded.content,
        "returned_bytes": bounded.returned_bytes,
        "total_bytes": bounded.total_bytes,
        "truncated": bounded.truncated,
    }


def bounded_items_entry(items: list[object], limit: int) -> Entry:
    bounded = bound_items(items, limit)
    return {
        "items": items,
        "limit": limit,
        "returned_items": bounded.returned_items,
        "returned_bytes": bounded.returned_bytes,
        "total_bytes": bounded.total_bytes,
        "total_items": bounded.total_items,
        "truncated": bounded.truncated,
    }


def text_vectors() -> dict[str, object]:
    return {
        "context_chars": FIND_TEXT_CONTEXT_CHARS,
        "rendered": rendered_vectors(),
        "bound_text": [
            bounded_text_entry(text, limit, complete_lines=complete_lines)
            for text, limit, complete_lines in BOUND_TEXT_CASES
        ],
        "bound_items": [
            bounded_items_entry(items, limit) for items, limit in BOUND_ITEMS_CASES
        ],
        "excerpts": [
            {"text": text, "query": query, "excerpt": text_excerpt(text, query)}
            for text, query in EXCERPT_CASES
        ],
        "near_names": [
            {
                "wanted": wanted,
                "names": list(names),
                "near": list(near_names(wanted, names)),
            }
            for wanted, names in NEAR_NAME_CASES
        ],
        "ratios": [
            {"a": first, "b": second, "ratio": ratio(first, second)}
            for first, second in SEQUENCE_CASES
        ],
        "collected": [
            {
                "matches": matches,
                "limit": limit,
                "collected": [
                    match_entry(each) for each in collected(matches, limit, Tokens())
                ],
            }
            for matches, limit in COLLECT_CASES
        ],
        "whitespace": [
            point for point in range(sys.maxunicode + 1) if chr(point).isspace()
        ],
        "split": [
            {"text": text, "joined": " ".join(text.split())} for text in SPLIT_CASES
        ],
        "casefold": [
            {"text": text, "folded": text.casefold()} for text in CASEFOLD_CASES
        ],
        "roles": {
            "aria": sorted(ARIA_ROLES),
            "interactive": sorted(INTERACTIVE_ROLES),
            "named_ref": sorted(NAMED_REF_ROLES),
            "dialog": sorted(DIALOG_ROLES),
            "media": sorted(MEDIA_ROLES),
            "label_control": sorted(LABEL_CONTROL_ROLES),
            "value_carrying": sorted(VALUE_CARRYING_ROLES),
        },
    }


def runs(text: str) -> object:
    if len(text) < RUNS_FROM:
        return text
    pieces: list[list[object]] = []
    literal: list[str] = []
    index = 0
    while index < len(text):
        end = index
        while end < len(text) and text[end] == text[index]:
            end += 1
        if end - index >= RUN_LENGTH:
            if literal:
                pieces.append(["".join(literal), 1])
                literal = []
            pieces.append([text[index], end - index])
        else:
            literal.append(text[index:end])
        index = end
    if literal:
        pieces.append(["".join(literal), 1])
    return {"runs": pieces}


def shortened(value: object) -> object:
    if isinstance(value, str):
        return runs(value)
    if isinstance(value, list):
        return [shortened(each) for each in value]
    if isinstance(value, tuple):
        return [shortened(each) for each in value]
    if isinstance(value, dict):
        return {key: shortened(each) for key, each in value.items()}
    return value


def rendered_json(value: object, level: int = 0, compact_from: int = 4) -> str:
    if level >= compact_from or not isinstance(value, (dict, list)) or not value:
        text = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
        text.encode("utf-8")
        return text
    inner = "  " * (level + 1)
    if isinstance(value, dict):
        lines = [
            f"{inner}{json.dumps(key)}: {rendered_json(each, level + 1, compact_from)}"
            for key, each in value.items()
        ]
        return "{\n" + ",\n".join(lines) + "\n" + "  " * level + "}"
    lines = [f"{inner}{rendered_json(each, level + 1, compact_from)}" for each in value]
    return "[\n" + ",\n".join(lines) + "\n" + "  " * level + "]"


def ranges(points: Sequence[int]) -> list[tuple[int, int]]:
    spans: list[tuple[int, int]] = []
    for point in points:
        if spans and spans[-1][1] == point - 1:
            spans[-1] = (spans[-1][0], point)
        else:
            spans.append((point, point))
    return spans


def rust_string(text: str) -> str:
    return (
        '"'
        + "".join(
            character
            if " " <= character <= "~" and character not in '"\\'
            else f"\\u{{{ord(character):x}}}"
            for character in text
        )
        + '"'
    )


def rust_table(name: str, kind: str, rows: Sequence[str]) -> str:
    lines = ["#[rustfmt::skip]", f"pub(crate) const {name}: &[{kind}] = &["]
    for start in range(0, len(rows), 6):
        lines.append("    " + " ".join(f"{row}," for row in rows[start : start + 6]))
    lines.append("];")
    return "\n".join(lines)


def unicode_tables() -> str:
    sre = importlib.import_module("_sre")
    casefix = importlib.import_module("re._casefix")
    points = range(sys.maxunicode + 1)
    alnum = ranges([point for point in points if chr(point).isalnum()])
    folded = [
        (point, chr(point).casefold())
        for point in points
        if chr(point).casefold() != chr(point)
    ]
    lower = [
        (point, sre.unicode_tolower(point))
        for point in points
        if sre.unicode_tolower(point) != point
    ]
    extra = sorted(casefix._EXTRA_CASES.items())
    return (
        "\n\n".join(
            [
                (
                    "// @generated by tests/test_observation_vectors.py from Unicode "
                    f"{unicodedata.unidata_version}"
                ),
                rust_table(
                    "ALNUM", "(u32, u32)", [f"(0x{a:x}, 0x{b:x})" for a, b in alnum]
                ),
                rust_table(
                    "CASEFOLD",
                    "(u32, &str)",
                    [f"(0x{point:x}, {rust_string(text)})" for point, text in folded],
                ),
                rust_table(
                    "SIMPLE_LOWER",
                    "(u32, u32)",
                    [f"(0x{point:x}, 0x{target:x})" for point, target in lower],
                ),
                rust_table(
                    "IGNORECASE_EXTRA",
                    "(u32, &[u32])",
                    [
                        f"(0x{point:x}, &[{', '.join(f'0x{each:x}' for each in others)}])"
                        for point, others in extra
                    ],
                ),
            ]
        )
        + "\n"
    )


def rendered_files() -> dict[Path, str]:
    return {
        ENGINE_PATH: rendered_json(shortened(engine_vectors())) + "\n",
        TEXT_PATH: rendered_json(shortened(text_vectors()), compact_from=3) + "\n",
        TABLES_PATH: unicode_tables(),
    }


class ObservationVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        files = rendered_files()
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS.mkdir(parents=True, exist_ok=True)
            for path, text in files.items():
                path.write_text(text, encoding="utf-8")
        for path, text in files.items():
            with self.subTest(path=path.relative_to(ROOT)):
                self.assertEqual(
                    text,
                    path.read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_observation_vectors",
                )

    def test_case_names_are_unique_and_cover_existing_tests(self) -> None:
        cases = cast("list[dict[str, object]]", engine_vectors()["cases"])
        names = [case["name"] for case in cases]
        self.assertEqual(len(names), len(set(names)))
        for case in cases:
            for covered in cast("list[str]", case["covers"]):
                with self.subTest(case=case["name"], covers=covered):
                    self.assertTrue(covered_test_exists(covered))


def covered_test_exists(name: str) -> bool:
    parts = name.split(".")
    for split in range(len(parts), 0, -1):
        try:
            found: object = importlib.import_module(".".join(parts[:split]))
        except ModuleNotFoundError:
            continue
        for attribute in parts[split:]:
            if not hasattr(found, attribute):
                return False
            found = getattr(found, attribute)
        return True
    return False


if __name__ == "__main__":
    unittest.main()
