from __future__ import annotations

import asyncio
import functools
import unittest
from collections.abc import Awaitable, Callable, Sequence
from types import SimpleNamespace
from typing import Final, cast

from betake.broker import Broker, _VisibleInputState
from betake.driver import ObservationLookupKind
from betake.observation import (
    ACTIVE_REFS_KEPT,
    BROWSER_PAGE_DETAIL,
    PAGE_NOT_OBSERVABLE_DETAIL,
    SUPERSEDED_REFS_KEPT,
    VIEWER_DETAIL,
    DescribedElement,
    ElementDescriptor,
    ObservationAdapterFailure,
    ObservationEngine,
    ObservationEngineError,
    ObservationErrorCode,
    ObservationMatch,
    ObservationPage,
    PageSurvey,
    PreparedFind,
    PreparedSnapshot,
    Replacement,
)
from betake.protocol import ProtocolError
from betake.protocol.errors import INVALID_TARGET, NOT_FOUND, STALE_REF
from betake.reference import format_recovery
from betake.registry import CHANGE_REPORT_LIMITS
from tests.core_vectors import assert_recorded
from tests.test_observation_vectors import (
    Entry,
    RecordingAdapter,
    Step,
    Target,
    Tokens,
    button,
    covered_test_exists,
    match,
    node,
    tree,
)

MODULE: Final = "tests.test_core_ref_vectors"
VECTORS: Final = "refs.json"
WORKSPACE: Final = "session-default"
OTHER_WORKSPACE: Final = "session-" + "5" * 32
TAB: Final = "tab-1"
URL: Final = "https://example.test/app"
ROLE: Final = ObservationLookupKind.ROLE
LIFECYCLE: Final = "tests.test_ref_lifecycle.RefLifecycleContractTests"
REPORTS: Final = "tests.test_action_reports.ActionReportTests"
DETACHED: Final[Entry] = {
    "outcome": "error",
    "raised_by": "driver",
    "code": STALE_REF,
    "detail": "element is detached",
}
ENGINE_STALE: Final[Entry] = {
    "outcome": "error",
    "raised_by": "engine",
    "code": STALE_REF,
    "detail": "ref is stale",
}
DONE: Final[Entry] = {"outcome": "done"}


def agent_text(error: ProtocolError, operation: str) -> Entry:
    first, *rest = format_recovery(error.code, error.detail, operation).splitlines()
    return {
        "code": error.code,
        "detail": error.detail,
        "agent": first,
        "next_steps": rest,
    }


class Adapter(RecordingAdapter):
    def __init__(self, tokens: Tokens) -> None:
        super().__init__(tokens)
        self.after_capture: Callable[[], str] | None = None
        self.same: list[list[int | None]] = []

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        try:
            return await super().capture(tab_id, target=target)
        finally:
            if self.after_capture is not None:
                self.exchanges[-1]["then"] = self.after_capture()

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        same = await super().same_elements(tab_id, known, found)
        if self.same:
            forced = tuple(self.same.pop(0))
            self.exchanges[-1]["returned"] = list(forced)
            return forced
        return same


class Scenario:
    def __init__(
        self, name: str, covers: Sequence[str], *, kept_refs: int | None = None
    ) -> None:
        self.name = name
        self.covers = list(covers)
        self.kept_refs = kept_refs
        self.tokens = Tokens()
        self.adapter = Adapter(self.tokens)
        self.engine = ObservationEngine(
            self.adapter,
            kept_refs=ACTIVE_REFS_KEPT if kept_refs is None else kept_refs,
        )
        self.broker = SimpleNamespace(_observations=self.engine, _driver=self.adapter)
        for method in (
            Broker._superseded_error,
            Broker._ref_now,
            Broker._current_ref_of,
            Broker._replacement_target,
        ):
            setattr(
                self.broker, method.__name__, functools.partial(method, self.broker)
            )
        self.broker._protocol_error_for_observation = (
            Broker._protocol_error_for_observation
        )
        self.steps: list[Step] = []
        self.keys: list[tuple[str, str]] = []
        self.prepared: dict[str, PreparedSnapshot] = {}
        self.surveys: dict[str, PageSurvey] = {}

    def page(self, entries: Sequence[Entry], *, tab: str = TAB) -> None:
        self.adapter.set_page(tab, ObservationPage(URL, tree(entries, self.tokens)))

    def matches(self, query: str, rows: Sequence[Entry]) -> None:
        self.adapter.set_matches(
            ROLE,
            query,
            [
                ObservationMatch(
                    cast("str", row["role"]),
                    cast("str | None", row["name"]),
                    self.tokens.target(row["target"]),
                    cast("str | None", row["text"]),
                )
                for row in rows
            ],
        )

    def document_changes_during_capture(self, tab: str = TAB) -> None:
        def change() -> str:
            self.engine.invalidate_tab_id(tab)
            self.adapter.after_capture = None
            return "document_changed"

        self.adapter.after_capture = change

    def state(self) -> Entry:
        engine = self.engine
        workspaces: Entry = {}
        for workspace, tab in self.keys:
            next_ref = engine.next_ref_number(workspace)
            recorded = cast(
                "Entry", workspaces.setdefault(workspace, {"next_ref": next_ref})
            )
            tabs = cast("Entry", recorded.setdefault("tabs", {}))
            tabs[tab] = {
                "active": [
                    [ref, Tokens.token(target)]
                    for ref, target in engine.active_refs(workspace, tab).items()
                ],
                "current": list(engine.current_refs(workspace, tab)),
                "refs": [
                    self.status(workspace, tab, f"@e{number}")
                    for number in range(1, next_ref)
                ],
            }
        return workspaces

    def status(self, workspace: str, tab: str, ref: str) -> str:
        try:
            self.engine.resolve(workspace, tab, ref)
        except ObservationEngineError as error:
            superseded = self.engine.superseded(workspace, tab, ref)
            if superseded is not None:
                return f"superseded by {superseded.observation}"
            return error.code.value
        return "active"

    def _step(self, step: Step, workspace: str, tab: str) -> Step:
        if (workspace, tab) not in self.keys:
            self.keys.append((workspace, tab))
        return {**step, "workspace": workspace, "tab": tab}

    async def _observe[Result](
        self, step: Step, call: Awaitable[Result], render: Callable[[Result], object]
    ) -> Result | None:
        value: Result | None = None
        try:
            value = await call
        except ObservationEngineError as error:
            refused = Broker._protocol_error_for_observation(error)
            step["error"] = {"code": refused.code, "detail": refused.detail}
        else:
            step["result"] = render(value)
        step["adapter"] = self.adapter.drain()
        step["state"] = self.state()
        self.steps.append(step)
        return value

    async def snapshot(
        self,
        *,
        workspace: str = WORKSPACE,
        tab: str = TAB,
        target: str | None = None,
        publish: bool = True,
        label: str | None = None,
    ) -> None:
        step = self._step(
            {"do": "snapshot", "target": target, "publish": publish, "label": label},
            workspace,
            tab,
        )

        async def observe() -> PreparedSnapshot:
            prepared = await self.engine.prepare_snapshot(
                workspace, tab, target=self.tokens.target(target)
            )
            if publish:
                self.engine.publish(prepared)
            return prepared

        prepared = await self._observe(
            step,
            observe(),
            lambda prepared: {
                "content": prepared.content,
                "refs": [
                    [ref, Tokens.token(each)] for ref, each in prepared.refs.items()
                ],
            },
        )
        if label is not None and prepared is not None:
            self.prepared[label] = prepared

    async def find(
        self, query: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        step = self._step({"do": "find", "query": query}, workspace, tab)

        async def observe() -> PreparedFind:
            prepared = await self.engine.prepare_find(workspace, tab, ROLE, query)
            self.engine.publish(prepared)
            return prepared

        await self._observe(
            step,
            observe(),
            lambda prepared: {
                "refs": [
                    [ref, Tokens.token(each)] for ref, each in prepared.refs.items()
                ]
            },
        )

    async def survey(
        self, label: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        step = self._step({"do": "survey", "label": label}, workspace, tab)
        survey = await self._observe(
            step,
            self.engine.survey(workspace, tab),
            lambda survey: [
                Tokens.token(element.target) for element in survey.elements
            ],
        )
        if survey is not None:
            self.surveys[label] = survey

    def include(self, label: str, survey: str, element: int) -> None:
        prepared, ref = self.engine.include(
            self.prepared[label], self.surveys[survey].elements[element]
        )
        self.prepared[label] = prepared
        self.steps.append(
            {
                "do": "include",
                "label": label,
                "survey": survey,
                "element": element,
                "result": ref,
                "adapter": [],
                "state": self.state(),
            }
        )

    def publish(self, label: str) -> None:
        step: Step = {"do": "publish", "label": label, "adapter": []}
        try:
            self.engine.publish(self.prepared.pop(label))
        except ObservationEngineError as error:
            refused = Broker._protocol_error_for_observation(error)
            step["error"] = {"code": refused.code, "detail": refused.detail}
        else:
            step["result"] = None
        step["state"] = self.state()
        self.steps.append(step)

    async def use(
        self,
        ref: str,
        *drive: Entry,
        workspace: str = WORKSPACE,
        tab: str = TAB,
        operation: str = "page.click",
        visible_input: str | None = None,
    ) -> None:
        script = list(drive)
        driven: list[str | None] = []
        state = None if visible_input is None else _VisibleInputState()

        async def driver(target: object) -> None:
            driven.append(Tokens.token(target))
            outcome = script.pop(0)
            if visible_input == "started":
                cast("_VisibleInputState", state).mark_started()
            if outcome["outcome"] == "done":
                return
            code, detail = cast("str", outcome["code"]), cast("str", outcome["detail"])
            if outcome["raised_by"] == "engine":
                raise ObservationEngineError(ObservationErrorCode(code), detail)
            raise ProtocolError(code, detail)

        step = self._step(
            {
                "do": "use",
                "ref": ref,
                "operation": operation,
                "visible_input": visible_input,
                "drive": list(drive),
                "listing_limit": CHANGE_REPORT_LIMITS.max_elements,
            },
            workspace,
            tab,
        )
        try:
            await Broker._run_scoped_ref(
                cast("Broker", self.broker),
                workspace,
                tab,
                ref,
                driver,
                replace_stale_before=state,
            )
        except ProtocolError as error:
            step["error"] = agent_text(error, operation)
        else:
            step["result"] = None
        assert not script
        step["driven"] = driven
        step["adapter"] = self.adapter.drain()
        step["state"] = self.state()
        self.steps.append(step)

    async def ref_now(
        self, target: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        step = self._step({"do": "ref_now", "target": target}, workspace, tab)
        step["result"] = await Broker._ref_now(
            cast("Broker", self.broker), workspace, tab, self.tokens.target(target)
        )
        step["adapter"] = self.adapter.drain()
        step["state"] = self.state()
        self.steps.append(step)

    def invalidate(
        self, event: str, *, workspace: str = WORKSPACE, tab: str = TAB
    ) -> None:
        if event == "tab":
            self.engine.invalidate_tab(workspace, tab)
        elif event == "tab_in_every_session":
            self.engine.invalidate_tab_id(tab)
        elif event == "every_tab":
            self.engine.invalidate_all()
        elif event == "session_forgotten":
            self.engine.forget_workspace(workspace)
        else:
            raise ValueError(event)
        self.steps.append(
            {
                "do": "invalidate",
                "event": event,
                "workspace": workspace,
                "tab": tab,
                "adapter": [],
                "result": None,
                "state": self.state(),
            }
        )

    def entry(self) -> Entry:
        return {
            "name": self.name,
            "covers": self.covers,
            "kept_refs": self.kept_refs,
            "steps": self.steps,
        }


def app(*buttons: tuple[str, str]) -> list[Entry]:
    return [
        node(0, "document"),
        *(button(1, name, token) for name, token in buttons),
    ]


async def refs_are_private_to_their_tab_and_session() -> Scenario:
    s = Scenario(
        "refs-are-private-to-their-tab-and-session",
        [f"{LIFECYCLE}.test_ref_numbers_are_session_monotonic_and_lookup_is_private"],
    )
    s.page(app(("Action", "first")))
    s.page(app(("Action", "second")), tab="tab-2")
    s.page(app(("Action", "third")), tab="tab-3")
    await s.snapshot()
    await s.snapshot(tab="tab-2")
    await s.snapshot(workspace=OTHER_WORKSPACE, tab="tab-3")
    await s.use("@e1", tab="tab-2", operation="page.read")
    await s.use("@e2", workspace=OTHER_WORKSPACE, tab="tab-3", operation="page.read")
    await s.use("@e2", workspace=OTHER_WORKSPACE, tab=TAB, operation="page.read")
    await s.use("@e999", workspace=OTHER_WORKSPACE, tab="tab-3", operation="page.read")
    await s.use("@e2", DONE, tab="tab-2", operation="page.read")
    return s


async def a_new_document_makes_the_tabs_refs_stale() -> Scenario:
    s = Scenario(
        "a-new-document-makes-the-tabs-refs-stale",
        [
            f"{LIFECYCLE}.test_navigation_history_and_reload_invalidate_tab_refs",
            f"{LIFECYCLE}.test_browser_document_change_invalidates_active_refs",
            f"{LIFECYCLE}.test_tab_closure_invalidates_refs_even_if_a_tab_id_is_reused",
            "tests.test_read_refs.ReadRefContractTests.test_read_refs_are_stale_after_the_document_changes",
        ],
    )
    s.page(app(("Action", "first")))
    s.page(app(("Other", "other")), tab="tab-2")
    await s.snapshot()
    await s.snapshot(tab="tab-2")
    s.invalidate("tab_in_every_session")
    await s.use("@e1", operation="page.read")
    await s.use("@e2", DONE, tab="tab-2", operation="page.read")
    s.page(app(("Action", "again")))
    await s.snapshot()
    s.invalidate("tab")
    await s.use("@e3")
    await s.use("@e1", operation="page.snapshot")
    await s.snapshot()
    await s.use("@e4", DONE)
    return s


async def an_observation_publishes_only_into_its_document() -> Scenario:
    s = Scenario(
        "an-observation-publishes-only-into-the-document-it-observed",
        [
            f"{LIFECYCLE}.test_browser_document_change_rejects_an_in_flight_observation",
            "tests.test_snapshots.SnapshotContractTests.test_debug_frame_failure_does_not_publish_observation_refs",
        ],
    )
    s.page(app(("Kept", "kept")))
    await s.snapshot()
    s.page(app(("Kept", "kept"), ("Unseen", "unseen")))
    await s.snapshot(publish=False, label="too large for a frame")
    await s.use("@e1", DONE)
    await s.use("@e2")
    await s.snapshot(publish=False, label="in flight")
    await s.survey("page")
    s.include("in flight", "page", 1)
    s.invalidate("tab_in_every_session")
    s.publish("in flight")
    await s.use("@e1")
    await s.snapshot()
    return s


async def a_superseded_ref_names_what_replaced_it() -> Scenario:
    s = Scenario(
        "a-superseded-ref-names-its-observation-and-the-new-ref",
        [f"{LIFECYCLE}.test_a_superseded_ref_names_its_observation_and_the_new_ref"],
        kept_refs=1,
    )
    s.page([node(0, "heading", "Profile", target="heading"), button(0, "Save", "save")])
    s.matches("heading", [match("heading", "Profile", "heading")])
    await s.snapshot()
    await s.find("heading")
    await s.use("@e2")
    await s.use("@e3", DONE)
    await s.use("@e1")
    await s.use("@e1")
    s.page([button(0, "Other", "other")])
    await s.snapshot()
    await s.use("@e3")
    s.adapter.capture_failure = ObservationAdapterFailure.TRANSPORT
    await s.use("@e3")
    return s


async def a_misbehaving_adapter_names_no_wrong_ref() -> Scenario:
    s = Scenario(
        "an-adapter-answering-outside-its-own-list",
        [f"{LIFECYCLE}.test_a_superseded_ref_names_its_observation_and_the_new_ref"],
        kept_refs=2,
    )
    s.page([button(0, "First", "first"), button(0, "Second", "second")])
    await s.snapshot()
    s.page([button(0, "Third", "third"), button(0, "Fourth", "fourth")])
    await s.snapshot()
    s.adapter.same = [[2]]
    await s.use("@e1")
    s.adapter.same = [[-1]]
    await s.use("@e1")
    s.adapter.same = [[]]
    await s.use("@e1")
    s.adapter.same = [[None], [7]]
    await s.use("@e2")
    return s


async def a_detached_element_expires_only_its_ref() -> Scenario:
    s = Scenario(
        "a-detached-element-expires-only-its-ref",
        [
            f"{LIFECYCLE}.test_detached_element_expires_only_the_affected_ref",
            f"{LIFECYCLE}.test_detached_scoped_snapshot_expires_only_the_affected_ref",
            f"{LIFECYCLE}.test_scoped_snapshot_keeps_unlisted_refs_and_failure_expires_its_ref",
        ],
    )
    s.page(
        app(("First", "first"), ("Second", "second"), ("Third", "third")),
    )
    await s.snapshot()
    await s.use("@e1", DETACHED, operation="page.read")
    await s.use("@e1", operation="page.read")
    await s.use("@e2", ENGINE_STALE, operation="page.snapshot")
    await s.use("@e2", operation="page.snapshot")
    await s.use(
        "@e3",
        {
            "outcome": "error",
            "raised_by": "driver",
            "code": INVALID_TARGET,
            "detail": "target is not editable",
        },
        operation="page.fill",
        visible_input="not_started",
    )
    await s.use("@e3", DONE, operation="page.read")
    return s


async def a_rerendered_element_is_found_again() -> Scenario:
    s = Scenario(
        "a-rerendered-element-is-found-again-and-acted-on-once",
        [
            f"{REPORTS}.test_a_rerendered_element_is_found_again_and_acted_on_once",
            f"{REPORTS}.test_a_ref_is_never_replayed_once_visible_input_may_have_started",
        ],
    )
    s.page(app(("Save", "old")))
    await s.snapshot()
    s.page(app(("Save", "new")))
    await s.use("@e1", DETACHED, DONE, visible_input="not_started")
    await s.use("@e1", DONE, visible_input="not_started")
    s.page(app(("Save", "newer")))
    await s.use("@e1", DETACHED, DETACHED, visible_input="not_started")
    await s.use("@e1", visible_input="not_started")
    await s.snapshot()
    s.page(app(("Save", "newest")))
    await s.use("@e2", DETACHED, visible_input="started")
    await s.use("@e2", visible_input="not_started")
    return s


async def an_ambiguous_rerender_lists_the_candidates() -> Scenario:
    s = Scenario(
        "an-ambiguous-rerender-fails-with-the-candidates",
        [
            f"{REPORTS}.test_an_ambiguous_rerender_fails_with_the_candidates_instead_of_guessing"
        ],
    )
    s.page(app(("Save", "old"), ("Help", "help")))
    await s.snapshot()
    s.page(app(("Save", "first"), ("Save", "second"), ("Help", "help")))
    await s.use("@e1", DETACHED, visible_input="not_started")
    await s.use("@e1", visible_input="not_started")
    await s.use("@e3", DONE, visible_input="not_started")
    s.page(
        [
            node(0, "document"),
            node(1, "button", target="unnamed", interactive=True),
            button(1, 'Say "hi" \\ café\x1f\n', "quoted"),
            button(1, "Help", "help"),
            *(button(1, f"Extra {number}", f"extra-{number}") for number in range(12)),
        ]
    )
    await s.use("@e4", DETACHED, visible_input="not_started")
    return s


async def a_replacement_that_cannot_be_found() -> Scenario:
    s = Scenario(
        "a-replacement-that-cannot-be-found-reads-as-detached",
        [
            f"{REPORTS}.test_a_rerendered_element_is_found_again_and_acted_on_once",
            "tests.test_element_actions",
        ],
    )
    s.page(app(("Save", "old")))
    await s.snapshot()
    s.adapter.capture_failure = ObservationAdapterFailure.TRANSPORT
    await s.use("@e1", DETACHED, visible_input="not_started")
    s.adapter.capture_failure = None
    await s.snapshot()
    s.page([node(0, "document")])
    await s.use("@e2", DETACHED, visible_input="not_started")
    s.page(app(("Save", "old")))
    await s.snapshot()
    s.page(app(("Save", "new")))
    s.document_changes_during_capture()
    await s.use("@e3", DETACHED, visible_input="not_started")
    await s.snapshot()
    s.page(app(("Save", "one"), ("Save", "two")))
    s.document_changes_during_capture()
    await s.use("@e4", DETACHED, visible_input="not_started")
    return s


async def the_ref_an_element_has_now() -> Scenario:
    s = Scenario(
        "the-ref-an-element-has-now",
        [
            f"{LIFECYCLE}.test_a_superseded_ref_names_its_observation_and_the_new_ref",
            "tests.test_element_actions",
        ],
        kept_refs=2,
    )
    s.page(app(("Save", "save"), ("Help", "help"), ("More", "more")))
    await s.snapshot()
    await s.ref_now("help")
    await s.ref_now("gone")
    s.matches("button", [match("button", "Save", "save")])
    await s.find("button")
    await s.ref_now("more")
    await s.ref_now("more")
    await s.use("@e2")
    s.page([node(0, "document")])
    await s.ref_now("save")
    await s.ref_now("help")
    return s


async def every_session_loses_its_refs_with_the_browser() -> Scenario:
    s = Scenario(
        "every-session-loses-its-refs-with-the-browser-and-a-forgotten-one-starts-over",
        [
            "tests.test_browser_lifecycle.BrowserLifecycleContractTests.test_observation_crash_recovers_with_remembered_tabs_and_stale_refs",
            "tests.test_session_reclaim.SessionReclaimTests.test_forgetting_removes_every_kind_of_per_session_state",
        ],
    )
    s.page(app(("Action", "first")))
    s.page(app(("Action", "second")), tab="tab-2")
    await s.snapshot()
    await s.snapshot(workspace=OTHER_WORKSPACE, tab="tab-2")
    s.invalidate("every_tab")
    await s.use("@e1")
    await s.use("@e1", workspace=OTHER_WORKSPACE, tab="tab-2")
    await s.snapshot()
    s.invalidate("session_forgotten")
    await s.use("@e1")
    await s.use("@e2")
    await s.snapshot()
    await s.use("@e1", DONE)
    await s.use("@e1", workspace=OTHER_WORKSPACE, tab="tab-2")
    return s


SCENARIOS: Final[tuple[Callable[[], Awaitable[Scenario]], ...]] = (
    refs_are_private_to_their_tab_and_session,
    a_new_document_makes_the_tabs_refs_stale,
    an_observation_publishes_only_into_its_document,
    a_superseded_ref_names_what_replaced_it,
    a_misbehaving_adapter_names_no_wrong_ref,
    a_detached_element_expires_only_its_ref,
    a_rerendered_element_is_found_again,
    an_ambiguous_rerender_lists_the_candidates,
    a_replacement_that_cannot_be_found,
    the_ref_an_element_has_now,
    every_session_loses_its_refs_with_the_browser,
)

ENGINE_ERRORS: Final[tuple[tuple[str, ObservationErrorCode, str], ...]] = (
    (
        "MalformedCapture",
        ObservationErrorCode.OBSERVATION_FAILED,
        "captured observation data was malformed",
    ),
    (
        "MalformedMatches",
        ObservationErrorCode.OBSERVATION_FAILED,
        "captured observation matches were malformed",
    ),
    (
        "AdapterFailed",
        ObservationErrorCode.OBSERVATION_FAILED,
        "observation adapter failed",
    ),
    (
        "NotObservable",
        ObservationErrorCode.OBSERVATION_FAILED,
        PAGE_NOT_OBSERVABLE_DETAIL,
    ),
    ("FileViewer", ObservationErrorCode.OBSERVATION_FAILED, VIEWER_DETAIL),
    (
        "BrowserCrashed",
        ObservationErrorCode.BROWSER_CRASHED,
        "browser observation failed",
    ),
    ("BrowserPage", ObservationErrorCode.BROWSER_PAGE, BROWSER_PAGE_DETAIL),
    ("StaleRef", ObservationErrorCode.STALE_REF, "ref is stale"),
    ("RefNotFound", ObservationErrorCode.NOT_FOUND, "ref was not found"),
    (
        "StateChanged",
        ObservationErrorCode.BROWSER_STATE_CHANGED,
        "browser state changed during observation",
    ),
    (
        "OutputTooLarge",
        ObservationErrorCode.OUTPUT_TOO_LARGE,
        "observation output exceeds the full-output limit",
    ),
)


def observation_errors() -> list[Entry]:
    recorded: list[Entry] = []
    for variant, code, detail in ENGINE_ERRORS:
        refused = Broker._protocol_error_for_observation(
            ObservationEngineError(code, detail)
        )
        recorded.append(
            {
                "variant": variant,
                "engine": {"code": code.value, "detail": detail},
                "broker": {"code": refused.code, "detail": refused.detail},
            }
        )
    return recorded


def listed_controls() -> list[Entry]:
    rows: tuple[tuple[str | None, str, str | None], ...] = (
        ("@e7", "button", "Save"),
        (None, "link", None),
        ("@e12", "textbox", 'a "quoted" \\ name'),
        ("@e13", "checkbox", "café   \U0001f600 \x7f\x00"),
    )

    async def refused(listed: Sequence[tuple[str | None, str, str | None]]) -> str:
        async def replacement_for(*_: object, **__: object) -> Replacement:
            return Replacement(
                None,
                tuple(
                    (
                        ref,
                        DescribedElement(
                            ElementDescriptor(role, name, None, False),
                            Target("each"),
                            True,
                        ),
                    )
                    for ref, role, name in listed
                ),
            )

        fake = SimpleNamespace(
            _observations=SimpleNamespace(replacement_for=replacement_for)
        )
        try:
            await Broker._replacement_target(
                cast("Broker", fake), WORKSPACE, TAB, "@e1", Target("stale")
            )
        except ProtocolError as error:
            return error.detail
        raise AssertionError("a listing must refuse")

    return [
        {
            "controls": [list(row) for row in listed],
            "detail": asyncio.run(refused(listed)),
        }
        for listed in (rows[:1], rows[1:2], rows)
    ]


@functools.cache
def vectors() -> dict[str, object]:
    async def record() -> list[Scenario]:
        return [await scenario() for scenario in SCENARIOS]

    return {
        "limits": {
            "kept_refs": ACTIVE_REFS_KEPT,
            "superseded_kept": SUPERSEDED_REFS_KEPT,
            "listing": CHANGE_REPORT_LIMITS.max_elements,
        },
        "cases": [scenario.entry() for scenario in asyncio.run(record())],
        "observation_errors": observation_errors(),
        "listed_controls": listed_controls(),
    }


def refusals() -> list[Entry]:
    return [
        cast("Entry", step["error"])
        for case in cast("list[Entry]", vectors()["cases"])
        for step in cast("list[Step]", case["steps"])
        if step["do"] == "use" and "error" in step
    ]


class CoreRefVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        assert_recorded(self, VECTORS, MODULE, vectors())

    def test_case_names_are_unique_and_cover_existing_tests(self) -> None:
        cases = cast("list[Entry]", vectors()["cases"])
        names = [case["name"] for case in cases]
        self.assertEqual(len(names), len(set(names)))
        for case in cases:
            for covered in cast("list[str]", case["covers"]):
                with self.subTest(case=case["name"], covers=covered):
                    self.assertTrue(covered_test_exists(covered))

    def test_the_code_alone_selects_the_next_steps_an_agent_reads(self) -> None:
        by_code: dict[object, set[tuple[str, ...]]] = {}
        for refused in refusals():
            by_code.setdefault(refused["code"], set()).add(
                tuple(cast("list[str]", refused["next_steps"]))
            )
        self.assertEqual(
            {
                STALE_REF: {
                    (
                        "Try:",
                        "  betake read",
                        "  betake find role ROLE",
                        "  betake find label LABEL",
                        "  betake find text TEXT",
                    )
                },
                NOT_FOUND: {()},
                INVALID_TARGET: {
                    (
                        "Try:",
                        "  betake snapshot -i",
                        "  betake find role ROLE",
                        "  betake find label LABEL",
                        "  betake find text TEXT",
                    )
                },
            },
            by_code,
        )


if __name__ == "__main__":
    unittest.main()
