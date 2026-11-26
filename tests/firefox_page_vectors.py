from __future__ import annotations

import base64
import json
import sys
from collections.abc import Callable, Mapping
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Final, cast

from betake import firefox_page, page_scripts, registry
from betake.aria_roles import ARIA_ROLES
from betake.deadlines import UNBOUND_ENGINE_TIMEOUT_MS
from betake.downloads import DOWNLOAD_MAX_BYTES
from betake.firefox_data import MEDIA_WAIT_MS, data_watch_request
from betake.firefox_page import FirefoxTarget
from betake.look_image import look_zoom
from betake.output_bounds import HARD_OUTPUT_BYTES
from betake.page_loads import _document_key
from betake.shown_documents import is_page_type
from tests.firefox_page_replay import (
    FIXTURE_ROOT,
    PAGE_RUN,
    Respond,
    answered,
    render,
    render_cases,
    target_token,
    token_target,
    with_outcome,
)

RECORDED_ROOT: Final = FIXTURE_ROOT / "recorded"
SCRIPTED_FILE: Final = "scripted.json"
FUNCTIONS_FILE: Final = "functions.json"
URL: Final = "http://127.0.0.1/page"
FRAME_URL: Final = "http://127.0.0.1/frame"
INNER_URL: Final = "http://127.0.0.1/inner"
TOP: Final = "top"
CHILD: Final = "child"
INNER: Final = "inner"
CHILD_FRAME: Final = 7
INNER_FRAME: Final = 9
FRAMES: Final = [
    {"frame": 0, "parent": None, "url": URL},
    {"frame": CHILD_FRAME, "parent": 0, "url": FRAME_URL},
    {"frame": INNER_FRAME, "parent": CHILD_FRAME, "url": INNER_URL},
]
PNG: Final = base64.b64encode(b"pixels").decode()
PAPER_TEXT: Final = "Atlas of estuary channels\n\nPlate two shows the northern delta"
PDF: Final = b"%PDF-1.4\nshown\n%%EOF\n"
PDF_URL: Final = "https://journal.test/papers/tidewater.pdf"
SIGNAL_URL: Final = "http://127.0.0.1/challenge"
SIGNAL_FRAME_URL: Final = "http://challenges.cloudflare.com.localhost/frame"
SIGNAL_BODY: Final = ["Checking your browser", 21, 1, 2, "text/html"]

type Answer = object | Callable[[Mapping[str, object]], object]


def token(frame: int, document: str, handle: str) -> str:
    return target_token(FirefoxTarget(frame, document, handle))


def marker(frame: int, document: str, handle: str) -> dict[str, str]:
    return FirefoxTarget(frame, document, handle).marker()


def value(content: object) -> dict[str, object]:
    return {"value": content}


def ready(document: str, entries: list[dict[str, object]], url: str = URL) -> object:
    return value({"ready": True, "document": document, "url": url, "entries": entries})


def in_turn(*replies: object) -> Callable[[Mapping[str, object]], object]:
    pending = list(replies)

    def answer(call: Mapping[str, object]) -> object:
        return pending.pop(0)

    return answer


def by_frame(replies: Mapping[int, Answer]) -> Callable[[Mapping[str, object]], object]:
    def answer(call: Mapping[str, object]) -> object:
        chosen = replies[cast("int", call["frame"])]
        return chosen(call) if callable(chosen) else chosen

    return answer


def page(table: Mapping[str, Answer]) -> Respond:
    answers: dict[str, Answer] = {
        "describe_tab": {"url": URL, "title": "page"},
        "page_frames": FRAMES,
        "page_image": {"png": PNG},
        "CONNECTED_SOURCE": value(True),
        **table,
    }

    def respond(call: Mapping[str, object]) -> object:
        name = call["script"] if call["method"] == PAGE_RUN else call["method"]
        chosen = answers[cast("str", name)]
        return chosen(call) if callable(chosen) else chosen

    return respond


def observed(frames: Mapping[int, Answer]) -> Respond:
    return page({"OBSERVE_SOURCE": by_frame(frames)})


def capture(
    name: str, respond: Respond, target: str | None = None
) -> dict[str, object]:
    return answered(f"capture/{name}", "capture", {"target": target}, respond)


def find(
    name: str,
    respond: Respond,
    kind: str,
    query: str,
    wanted: str | None = None,
    limit: int | None = None,
) -> dict[str, object]:
    return answered(
        f"find/{name}",
        "find",
        {"kind": kind, "query": query, "name": wanted, "limit": limit},
        respond,
    )


def capture_cases() -> list[dict[str, object]]:
    frame_holder: dict[str, object] = {
        "depth": 0,
        "role": "iframe",
        "ref": "2",
        "frame": CHILD_FRAME,
    }
    child = ready(
        CHILD, [{"depth": 0, "role": "link", "name": "Inner", "ref": "1"}], FRAME_URL
    )
    form: list[dict[str, object]] = [
        {"depth": 0, "role": "document", "name": "Order"},
        {"depth": 1, "role": "form", "name": "Order", "ref": "1"},
        {
            "depth": 2,
            "role": "textbox",
            "name": "Name",
            "ref": "2",
            "value": "Ada",
            "states": ["focused"],
        },
        {"depth": 2, "role": "checkbox", "name": "Gift", "choice": "3"},
        {"depth": 2, "role": "radio", "choice": "4", "states": ["checked"]},
        {"depth": 2, "role": "text", "value": "note"},
        {"depth": 3, "role": "strong"},
        {"depth": 2, "role": "paragraph", "name": "plain"},
        {"depth": 2, "role": "dialog", "ref": "5"},
        {"depth": 2, "role": "img", "name": "logo", "ref": "6", "contentName": None},
        {"depth": 2, "role": "img", "ref": "7"},
        {"depth": 2, "role": "button", "name": "Send"},
    ]
    return [
        capture(
            "flat_entries_become_a_document_with_targets",
            observed(
                {
                    0: ready(
                        TOP,
                        [
                            {"depth": 0, "role": "main"},
                            {"depth": 1, "role": "button", "name": "Save", "ref": "1"},
                            {"depth": 1, "role": "text", "value": "note"},
                        ],
                    )
                }
            ),
        ),
        capture(
            "a_referenced_frame_carries_its_child_document",
            observed({0: ready(TOP, [frame_holder]), CHILD_FRAME: child}),
        ),
        capture(
            "an_unreadable_child_frame_is_an_empty_document",
            observed({0: ready(TOP, [frame_holder]), CHILD_FRAME: {"gone": True}}),
        ),
        capture(
            "an_unreadable_child_frame_the_browser_no_longer_lists",
            observed(
                {
                    0: ready(TOP, [{**frame_holder, "frame": 11}]),
                    11: {"thrown": "Error: gone"},
                }
            ),
        ),
        capture(
            "an_unnamed_control_takes_its_content_name",
            observed(
                {
                    0: ready(
                        TOP,
                        [
                            {
                                "depth": 0,
                                "role": "link",
                                "ref": "1",
                                "contentName": "Home",
                            },
                            {"depth": 1, "role": "img", "name": "logo", "ref": "2"},
                        ],
                    )
                }
            ),
        ),
        capture(
            "a_scoped_capture_of_a_detached_ref_reports_detachment",
            page(
                {"OBSERVE_SOURCE": ready(TOP, []), "CONNECTED_SOURCE": {"stale": True}}
            ),
            token(0, TOP, "9"),
        ),
        capture(
            "a_scoped_capture_of_a_ref_in_another_frame_than_its_token",
            page(
                {"OBSERVE_SOURCE": ready(TOP, []), "CONNECTED_SOURCE": {"gone": True}}
            ),
            token(CHILD_FRAME, CHILD, "9"),
        ),
        capture(
            "a_scoped_capture_of_a_connected_ref_outside_the_tree_is_empty",
            page({"OBSERVE_SOURCE": ready(TOP, form), "CONNECTED_SOURCE": value(True)}),
            token(0, TOP, "40"),
        ),
        capture(
            "a_scoped_capture_holds_the_ref_and_what_is_under_it",
            observed({0: ready(TOP, form)}),
            token(0, TOP, "1"),
        ),
        capture(
            "a_scoped_capture_inside_a_frame",
            observed({0: ready(TOP, [frame_holder]), CHILD_FRAME: child}),
            token(CHILD_FRAME, CHILD, "1"),
        ),
        capture(
            "a_scoped_capture_of_a_frame_holder",
            observed({0: ready(TOP, [frame_holder]), CHILD_FRAME: child}),
            token(0, TOP, "2"),
        ),
        capture("a_thrown_observation", observed({0: {"thrown": "TypeError: boom"}})),
        capture(
            "an_entry_that_skips_a_depth",
            observed({0: ready(TOP, [{"depth": 2, "role": "main"}])}),
        ),
        capture("an_unexpected_outcome", observed({0: {"unexpected": True}})),
        capture("an_outcome_that_is_no_object", observed({0: [1]})),
        capture("a_stale_observation", observed({0: {"stale": True}})),
        capture("a_gone_top_document", observed({0: {"gone": True}})),
        capture(
            "a_browser_page_is_its_own_observation_failure",
            observed({0: {"unavailable": True}}),
        ),
        capture(
            "a_shown_pdf_is_its_own_observation_failure",
            observed({0: {"viewer": True}}),
        ),
        capture(
            "a_document_becomes_ready_while_it_is_asked",
            page(
                {
                    "OBSERVE_SOURCE": in_turn(
                        value({"ready": False}),
                        ready(TOP, [{"depth": 0, "role": "document"}]),
                    )
                }
            ),
        ),
        capture("a_reply_that_says_nothing_of_readiness", observed({0: value({})})),
        capture(
            "a_ready_reply_without_its_document",
            observed({0: value({"ready": True, "url": URL, "entries": []})}),
        ),
        capture(
            "a_tab_without_an_address",
            page({"OBSERVE_SOURCE": ready(TOP, []), "describe_tab": {"title": "x"}}),
        ),
        capture("every_kind_of_entry", observed({0: ready(TOP, form)})),
        capture(
            "frames_within_frames",
            observed(
                {
                    0: ready(
                        TOP,
                        [
                            {"depth": 0, "role": "main"},
                            {**frame_holder, "depth": 1},
                            {"depth": 2, "role": "text", "value": "fallback"},
                            {"depth": 1, "role": "iframe", "ref": "3"},
                            {"depth": 1, "role": "iframe", "frame": 12},
                            {"depth": 1, "role": "button", "name": "After", "ref": "4"},
                        ],
                    ),
                    CHILD_FRAME: ready(
                        CHILD,
                        [
                            {"depth": 0, "role": "document"},
                            {
                                "depth": 1,
                                "role": "iframe",
                                "ref": "1",
                                "frame": INNER_FRAME,
                            },
                        ],
                        FRAME_URL,
                    ),
                    INNER_FRAME: ready(
                        INNER,
                        [{"depth": 0, "role": "button", "name": "Deep", "ref": "1"}],
                        INNER_URL,
                    ),
                }
            ),
        ),
        *(
            capture(f"a_malformed_entry/{name}", observed({0: ready(TOP, entries)}))
            for name, entries in cast(
                "dict[str, list[dict[str, object]]]",
                {
                    "a_true_depth": [{"depth": True, "role": "main"}],
                    "a_fractional_depth": [{"depth": 0.0, "role": "main"}],
                    "no_role": [{"depth": 0}],
                    "states_that_are_no_list": [
                        {"depth": 0, "role": "main", "states": "x"}
                    ],
                    "a_state_that_is_no_text": [
                        {"depth": 0, "role": "main", "states": [1]}
                    ],
                    "a_frame_that_is_no_integer": [
                        {"depth": 0, "role": "iframe", "frame": "7"}
                    ],
                    "a_hit_that_is_no_boolean": [
                        {"depth": 0, "role": "main", "hit": 1}
                    ],
                    "a_ref_that_is_no_text": [{"depth": 0, "role": "main", "ref": 1}],
                    "a_negative_depth": [{"depth": -1, "role": "main"}],
                    "a_second_root_too_deep": [
                        {"depth": 0, "role": "main"},
                        {"depth": 2, "role": "main"},
                    ],
                    "an_element_marker": [{"$element": "1", "$document": TOP}],
                },
            ).items()
        ),
        capture(
            "entries_that_are_no_list",
            observed(
                {0: value({"ready": True, "document": TOP, "url": URL, "entries": {}})}
            ),
        ),
    ]


def find_cases() -> list[dict[str, object]]:
    buttons = observed(
        {
            0: ready(
                TOP,
                [
                    {
                        "depth": 0,
                        "role": "button",
                        "name": "Save",
                        "ref": "1",
                        "hit": True,
                    },
                    {
                        "depth": 0,
                        "role": "button",
                        "name": "Open",
                        "ref": "2",
                        "hit": False,
                    },
                    {"depth": 0, "role": "button", "ref": "3", "hit": True},
                    {
                        "depth": 0,
                        "role": "button",
                        "ref": "4",
                        "hit": True,
                        "contentName": "Save",
                    },
                    {"depth": 0, "role": "link", "name": "Save", "ref": "5"},
                ],
            )
        }
    )
    prose = observed(
        {
            0: ready(
                TOP,
                [
                    {"depth": 0, "role": "paragraph", "ref": "1", "hit": True},
                    {"depth": 1, "role": "text", "value": "hello"},
                    {
                        "depth": 1,
                        "role": "link",
                        "name": "there",
                        "ref": "2",
                        "hit": False,
                    },
                    {"depth": 2, "role": "text", "value": "hidden under a name"},
                    {"depth": 1, "role": "emphasis"},
                    {"depth": 2, "role": "text", "value": "again"},
                    {"depth": 0, "role": "heading", "name": "hello title"},
                    {"depth": 0, "role": "paragraph"},
                    {"depth": 1, "role": "text", "value": "say hello"},
                    {"depth": 0, "role": "checkbox", "name": "hello", "choice": "3"},
                    {
                        "depth": 0,
                        "role": "link",
                        "ref": "4",
                        "hit": True,
                        "contentName": "hello link",
                    },
                    {"depth": 0, "role": "textbox", "value": "hello typed", "ref": "5"},
                    {"depth": 0, "role": "iframe", "ref": "6", "frame": CHILD_FRAME},
                ],
            ),
            CHILD_FRAME: ready(
                CHILD,
                [
                    {
                        "depth": 0,
                        "role": "button",
                        "name": "hello",
                        "ref": "1",
                        "hit": True,
                    }
                ],
                FRAME_URL,
            ),
        }
    )
    labelled = observed(
        {
            0: ready(
                TOP,
                [
                    {
                        "depth": 0,
                        "role": "textbox",
                        "name": "Email",
                        "ref": "1",
                        "hit": True,
                    },
                    {
                        "depth": 0,
                        "role": "checkbox",
                        "name": "Email",
                        "choice": "2",
                        "hit": True,
                    },
                    {"depth": 0, "role": "combobox", "name": "Email"},
                    {"depth": 0, "role": "combobox", "name": "Other", "ref": "3"},
                    {
                        "depth": 0,
                        "role": "textbox",
                        "ref": "4",
                        "hit": True,
                        "contentName": "Email",
                    },
                    {
                        "depth": 0,
                        "role": "button",
                        "name": "Email",
                        "ref": "5",
                        "hit": True,
                    },
                ],
            )
        }
    )
    nothing = page({})
    return [
        find("a_role_and_name_that_hit", buttons, "role", "button", "save"),
        find("a_name_no_button_has", buttons, "role", "button", "close"),
        find("a_role_without_a_name", buttons, "role", " Button "),
        find("a_role_stops_at_its_limit", buttons, "role", "button", limit=2),
        find("a_name_is_folded_and_joined", buttons, "role", "button", "  SAVE "),
        find("text_reports_the_entry_text", prose, "text", "hello"),
        find("text_stops_at_its_limit", prose, "text", "hello", limit=1),
        find("a_label", labelled, "label", "Email"),
        find("a_label_nothing_carries", labelled, "label", "Phone"),
        find("an_unknown_role_reads_no_page", nothing, "role", "not-a-role"),
        find("a_limit_of_zero", nothing, "text", "x", limit=0),
        find("a_browser_page", observed({0: {"unavailable": True}}), "text", "x"),
        find("a_shown_pdf", observed({0: {"viewer": True}}), "text", "x"),
        find("a_stale_document", observed({0: {"stale": True}}), "text", "x"),
        find(
            "a_malformed_entry",
            observed({0: ready(TOP, [{"depth": 1, "role": "main"}])}),
            "label",
            "x",
        ),
    ]


def element(
    name: str,
    operation: str,
    arguments: Mapping[str, object],
    table: Mapping[str, Answer],
) -> dict[str, object]:
    return answered(f"{operation}/{name}", operation, arguments, page(table))


def inspect(
    name: str,
    kind: str,
    table: Mapping[str, Answer],
    attribute: str | None = None,
) -> dict[str, object]:
    return element(
        name,
        "inspect_element",
        {"target": token(0, TOP, "1"), "kind": kind, "attribute_name": attribute},
        table,
    )


def element_cases() -> list[dict[str, object]]:
    link = {"target": token(0, TOP, "1")}
    framed = [token(0, TOP, "1"), token(CHILD_FRAME, CHILD, "2"), token(0, TOP, "3")]
    rendered = value({"frames": [], "parts": [{"text": "Send"}, {"text": " now"}]})
    covers = {
        "dialogs": [{"inert": 4, "escapable": True}, None],
        "inert": 9,
    }
    dialogs = {"dialogs": [token(0, TOP, "1"), token(CHILD_FRAME, CHILD, "2")]}
    behind = {"dialog": token(0, TOP, "1"), "targets": framed}

    def row_text(call: Mapping[str, object]) -> object:
        elements = cast("dict[str, list[object]]", call["arg"])["elements"]
        return {"stale": True} if len(elements) == 2 else value(["row text"])

    def same(call: Mapping[str, object]) -> object:
        lists = cast("dict[str, list[object]]", call["arg"])
        if call["frame"] == CHILD_FRAME:
            return {"gone": True}
        if len(lists["known"]) == 3:
            return {"stale": True}
        return value([1, None, 5, 0])

    def live(call: Mapping[str, object]) -> object:
        pairs = cast("list[list[str]]", call["arg"])
        return value([pair[1] != "gone" for pair in pairs])

    return [
        element(
            "a_link",
            "resolve_url",
            link,
            {
                "CONNECTED_SOURCE": value(True),
                "LINK_URL_SCRIPT": value("http://127.0.0.1/next"),
            },
        ),
        element(
            "an_element_that_links_nowhere",
            "resolve_url",
            link,
            {"CONNECTED_SOURCE": value(True), "LINK_URL_SCRIPT": value(None)},
        ),
        element(
            "a_detached_element",
            "resolve_url",
            link,
            {"CONNECTED_SOURCE": value(False)},
        ),
        element(
            "an_address_that_is_no_text",
            "resolve_url",
            link,
            {"CONNECTED_SOURCE": value(True), "LINK_URL_SCRIPT": value(7)},
        ),
        element(
            "a_browser_page",
            "resolve_url",
            link,
            {"CONNECTED_SOURCE": {"unavailable": True}},
        ),
        element(
            "a_script_that_threw",
            "resolve_url",
            link,
            {"CONNECTED_SOURCE": value(True), "LINK_URL_SCRIPT": {"thrown": "x"}},
        ),
        inspect(
            "a_stale_element_read_is_a_stale_ref",
            "value",
            {"VALUE_SCRIPT": {"stale": True}},
        ),
        inspect(
            "a_value",
            "value",
            {"VALUE_SCRIPT": value({"type": "email", "value": "a@b.test"})},
        ),
        inspect(
            "an_element_without_a_value",
            "value",
            {"VALUE_SCRIPT": value({"type": None, "value": None})},
        ),
        inspect(
            "a_type_that_is_no_text",
            "value",
            {"VALUE_SCRIPT": value({"type": 3, "value": "x"})},
        ),
        inspect(
            "a_value_reply_that_is_no_object", "value", {"VALUE_SCRIPT": value("x")}
        ),
        inspect(
            "a_value_reply_that_is_an_element",
            "value",
            {"VALUE_SCRIPT": value(marker(0, TOP, "8"))},
        ),
        inspect(
            "an_attribute",
            "attribute",
            {"ATTRIBUTE_SCRIPT": value({"type": None, "value": "/next"})},
            "href",
        ),
        inspect(
            "an_attribute_the_element_lacks",
            "attribute",
            {"ATTRIBUTE_SCRIPT": value({"type": "text", "value": None})},
            "href",
        ),
        inspect(
            "its_text",
            "text",
            {"INPUT_TYPE_SCRIPT": value("submit"), "RENDERED_ELEMENT_SOURCE": rendered},
        ),
        inspect(
            "text_the_page_gave_no_body_for",
            "text",
            {
                "INPUT_TYPE_SCRIPT": value(None),
                "RENDERED_ELEMENT_SOURCE": value(None),
                "CONNECTED_SOURCE": value(True),
            },
        ),
        inspect(
            "a_script_that_threw_on_a_connected_element",
            "value",
            {"VALUE_SCRIPT": {"thrown": "boom"}, "CONNECTED_SOURCE": value(True)},
        ),
        inspect(
            "a_script_that_threw_on_a_detached_element",
            "value",
            {"VALUE_SCRIPT": {"thrown": "boom"}, "CONNECTED_SOURCE": value(False)},
        ),
        inspect("a_browser_page", "value", {"VALUE_SCRIPT": {"unavailable": True}}),
        inspect("a_shown_pdf", "value", {"VALUE_SCRIPT": {"viewer": True}}),
        element("covers", "inertness", dialogs, {"INERTNESS_SCRIPT": value(covers)}),
        element(
            "no_dialogs_named",
            "inertness",
            {"dialogs": []},
            {"INERTNESS_SCRIPT": value({"dialogs": [None, None, None], "inert": 0})},
        ),
        element(
            "fewer_covers_than_dialogs",
            "inertness",
            dialogs,
            {"INERTNESS_SCRIPT": value({"dialogs": [None], "inert": 0})},
        ),
        element(
            "a_cover_without_its_escape",
            "inertness",
            dialogs,
            {"INERTNESS_SCRIPT": value({"dialogs": [{"inert": 1}, None], "inert": 0})},
        ),
        element(
            "a_count_that_is_no_integer",
            "inertness",
            dialogs,
            {"INERTNESS_SCRIPT": value({"dialogs": [None, None], "inert": True})},
        ),
        element(
            "a_reply_that_is_no_object",
            "inertness",
            dialogs,
            {"INERTNESS_SCRIPT": value([])},
        ),
        element(
            "a_script_that_threw",
            "inertness",
            dialogs,
            {"INERTNESS_SCRIPT": {"thrown": "x"}},
        ),
        element(
            "busy",
            "consent_handler_busy",
            {},
            {"CONSENT_HANDLER_BUSY_SOURCE": value(True)},
        ),
        element(
            "idle",
            "consent_handler_busy",
            {},
            {"CONSENT_HANDLER_BUSY_SOURCE": value(None)},
        ),
        element(
            "a_gone_document",
            "consent_handler_busy",
            {},
            {"CONSENT_HANDLER_BUSY_SOURCE": {"gone": True}},
        ),
        element(
            "elements_behind_a_dialog",
            "behind_dialog",
            behind,
            {"BEHIND_DIALOG_SCRIPT": value([True, False, False])},
        ),
        element(
            "a_dialog_in_a_frame_covers_nothing",
            "behind_dialog",
            {**behind, "dialog": token(CHILD_FRAME, CHILD, "1")},
            {},
        ),
        element(
            "an_answer_of_another_length",
            "behind_dialog",
            behind,
            {"BEHIND_DIALOG_SCRIPT": value([True])},
        ),
        element(
            "an_answer_that_is_no_boolean",
            "behind_dialog",
            behind,
            {"BEHIND_DIALOG_SCRIPT": value([True, 0, False])},
        ),
        element(
            "a_stale_dialog",
            "behind_dialog",
            behind,
            {"BEHIND_DIALOG_SCRIPT": {"stale": True}},
        ),
        element(
            "lists_with_detached_elements_are_retried_with_live_ones",
            "row_texts",
            {"targets": [token(0, TOP, "1"), token(0, TOP, "gone")]},
            {"ROW_TEXT_SCRIPT": row_text, "LIVE_SOURCE": live},
        ),
        element(
            "a_list_whose_elements_all_live_stays_stale",
            "row_texts",
            {"targets": [token(0, TOP, "1"), token(0, TOP, "2")]},
            {"ROW_TEXT_SCRIPT": {"stale": True}, "LIVE_SOURCE": live},
        ),
        element(
            "rows_in_two_frames",
            "row_texts",
            {"targets": framed},
            {
                "ROW_TEXT_SCRIPT": by_frame(
                    {0: value(["first", None]), CHILD_FRAME: value(["a", "b"])}
                )
            },
        ),
        element(
            "known_elements_found_again",
            "same_elements",
            {
                "known": [
                    token(0, TOP, "1"),
                    token(0, TOP, "gone"),
                    token(0, TOP, "3"),
                    token(CHILD_FRAME, CHILD, "1"),
                ],
                "found": [
                    token(0, TOP, "4"),
                    token(CHILD_FRAME, CHILD, "2"),
                    token(0, TOP, "5"),
                    token(0, TOP, "6"),
                    token(INNER_FRAME, INNER, "1"),
                    token(0, TOP, "7"),
                ],
            },
            {"SAME_ELEMENTS_SCRIPT": same, "LIVE_SOURCE": live},
        ),
        element(
            "positions_of_another_length",
            "same_elements",
            {"known": [token(0, TOP, "1")], "found": [token(0, TOP, "2")]},
            {"SAME_ELEMENTS_SCRIPT": value([0, 0])},
        ),
    ]


def geometry_cases() -> list[dict[str, object]]:
    targets = [
        token(0, TOP, "1"),
        token(CHILD_FRAME, CHILD, "1"),
        token(0, TOP, "2"),
        token(INNER_FRAME, INNER, "1"),
        token(11, "lost", "1"),
    ]
    top = value(
        [
            [0, 120.5],
            [[10, 20, 30, 40, 10, 140.5, 0, 0], [1, 2, 3, 4, 5, 6, 7, 8, 0]],
            [1280, 720],
        ]
    )
    child = value([[0, 0], [[1, 2, 3, 4, 5, 6, 7, 8, 1]], [300, 150]])
    inner = value([[0, 0], [[1, 2, 3, 4, 5, 6, 7, 8]], [100, 50]])

    def origin(call: Mapping[str, object]) -> object:
        return value(
            {CHILD_FRAME: [100, 200.5], INNER_FRAME: [8, 16]}[cast("int", call["arg"])]
        )

    def geometry(
        name: str, table: Mapping[str, Answer], shown: bool = False
    ) -> dict[str, object]:
        return element(name, "geometry", {"targets": targets, "shown": shown}, table)

    return [
        geometry(
            "placements_in_nested_frames",
            {
                "GEOMETRY_SCRIPT": by_frame(
                    {0: top, CHILD_FRAME: child, INNER_FRAME: inner, 11: {"gone": True}}
                ),
                "FRAME_ORIGIN_SOURCE": origin,
            },
            shown=True,
        ),
        geometry(
            "a_frame_whose_origin_cannot_be_read",
            {
                "GEOMETRY_SCRIPT": by_frame(
                    {0: top, CHILD_FRAME: child, INNER_FRAME: inner, 11: child}
                ),
                "FRAME_ORIGIN_SOURCE": value([1, "x"]),
            },
        ),
        geometry(
            "frames_with_invalid_geometry_are_left_out",
            {
                "GEOMETRY_SCRIPT": by_frame(
                    {
                        0: value([[0, 0], [None, [1, 2, 3]], [800, 600]]),
                        CHILD_FRAME: value([[0, 0], [], [1, 1]]),
                        INNER_FRAME: value("x"),
                        11: {"thrown": "x"},
                    }
                )
            },
        ),
        geometry("a_top_document_that_threw", {"GEOMETRY_SCRIPT": {"thrown": "x"}}),
        geometry(
            "a_top_reply_of_the_wrong_shape", {"GEOMETRY_SCRIPT": value([[0, 0], []])}
        ),
        geometry(
            "a_scroll_position_that_is_no_number",
            {"GEOMETRY_SCRIPT": value([[0, "0"], [None, None], [800, 600]])},
        ),
        geometry("a_browser_page", {"GEOMETRY_SCRIPT": {"unavailable": True}}),
        element(
            "no_targets",
            "geometry",
            {"targets": [], "shown": False},
            {"GEOMETRY_SCRIPT": value([[3, 4], [], [800, 600]])},
        ),
    ]


def rendered_cases() -> list[dict[str, object]]:
    controls = [
        token(0, TOP, "c1"),
        token(CHILD_FRAME, CHILD, "c2"),
        token(0, TOP, "gone"),
    ]
    media = [token(0, TOP, "m1"), token(CHILD_FRAME, CHILD, "m2")]
    whole = {"target": None, "controls": controls, "media": media}

    def body(call: Mapping[str, object]) -> object:
        marks = cast("dict[str, list[object]]", call["arg"])
        if call["frame"] == CHILD_FRAME:
            return value(
                {
                    "frames": [INNER_FRAME],
                    "parts": [
                        {"control": 0, "placeholder": "Search"},
                        {"control": 1},
                        {"frame": 0},
                    ],
                }
            )
        if call["frame"] == INNER_FRAME:
            return {"gone": True}
        if len(marks["controls"]) == 2:
            return {"stale": True}
        return value(
            {
                "frames": [CHILD_FRAME, None, "x"],
                "parts": [
                    {"text": "Title"},
                    {"control": 0, "value": "typed", "shown": "typed"},
                    {"control": 1, "value": None},
                    {"frame": 0},
                    {"frame": 1},
                    {"frame": 2},
                    {"frame": 9},
                    {"frame": -1},
                    {"text": "", "control": 0},
                ],
            }
        )

    def live(call: Mapping[str, object]) -> object:
        pairs = cast("list[list[str]]", call["arg"])
        return value([pair[1] != "gone" for pair in pairs])

    def read(
        name: str, table: Mapping[str, Answer], arguments: Mapping[str, object] = whole
    ) -> dict[str, object]:
        return element(name, "read_rendered_text", arguments, table)

    def part(name: str, parts: object) -> dict[str, object]:
        return read(
            f"a_malformed_part/{name}",
            {"RENDERED_BODY_SOURCE": value({"frames": [], "parts": parts})},
            {"target": None, "controls": [token(0, TOP, "c1")], "media": []},
        )

    root = {"target": token(0, TOP, "r"), "controls": controls, "media": media}
    return [
        read(
            "parts_controls_and_frames",
            {"RENDERED_BODY_SOURCE": body, "LIVE_SOURCE": live},
        ),
        read(
            "an_element",
            {
                "RENDERED_ELEMENT_SOURCE": value(
                    {
                        "frames": [],
                        "parts": [{"text": "x"}, {"control": 2}, {"control": 1}],
                    }
                )
            },
            root,
        ),
        read(
            "a_stale_element",
            {
                "RENDERED_ELEMENT_SOURCE": {"stale": True},
                "CONNECTED_SOURCE": value(False),
            },
            root,
        ),
        read(
            "an_element_whose_marks_all_live_stays_stale",
            {
                "RENDERED_ELEMENT_SOURCE": {"stale": True},
                "CONNECTED_SOURCE": value(True),
                "LIVE_SOURCE": value([True, True]),
            },
            {
                "target": token(0, TOP, "r"),
                "controls": controls[:1],
                "media": media[:1],
            },
        ),
        read(
            "an_element_in_a_frame_whose_script_threw",
            {
                "RENDERED_ELEMENT_SOURCE": {"thrown": "x"},
                "CONNECTED_SOURCE": value(True),
            },
            {**root, "target": token(CHILD_FRAME, CHILD, "r")},
        ),
        read(
            "a_body_that_appears_while_it_is_asked",
            {
                "RENDERED_BODY_SOURCE": in_turn(
                    value(None), value({"frames": [], "parts": [{"text": "late"}]})
                )
            },
        ),
        read("a_gone_document", {"RENDERED_BODY_SOURCE": {"gone": True}}),
        read("a_browser_page", {"RENDERED_BODY_SOURCE": {"unavailable": True}}),
        read("a_reply_that_is_no_object", {"RENDERED_BODY_SOURCE": value([])}),
        read(
            "parts_that_are_no_list",
            {"RENDERED_BODY_SOURCE": value({"frames": [], "parts": None})},
        ),
        part("no_object", ["x"]),
        part("a_control_out_of_range", [{"control": 1}]),
        part("a_control_that_is_no_integer", [{"control": "0"}]),
        part("a_control_that_is_true", [{"control": True}]),
        part("a_value_that_is_no_text", [{"control": 0, "value": 1}]),
        part("nothing_named", [{}]),
        part("a_frame_that_is_no_integer", [{"frame": 0.0}]),
        read(
            "a_pdf_tab_is_read_from_its_viewer",
            {
                "RENDERED_BODY_SOURCE": {"viewer": True},
                "viewer_text": {"text": PAPER_TEXT, "whole": True},
            },
        ),
        *(
            read(
                f"a_viewer_reply/{name}",
                {"RENDERED_BODY_SOURCE": {"viewer": True}, "viewer_text": reply},
            )
            for name, reply in cast(
                "dict[str, object]",
                {
                    "still_loading": {"loading": True},
                    "gone": {"gone": True},
                    "no_object": None,
                    "no_text": {"whole": True},
                    "cut_short": {"text": PAPER_TEXT, "whole": False},
                    "not_said_whole": {"text": PAPER_TEXT},
                    "loading_wins_over_text": {
                        "loading": True,
                        "text": "x",
                        "whole": True,
                    },
                },
            ).items()
        ),
        read(
            "a_pdf_tab_refuses_an_element",
            {
                "RENDERED_ELEMENT_SOURCE": {"viewer": True},
                "CONNECTED_SOURCE": {"viewer": True},
            },
            root,
        ),
    ]


def view_cases() -> list[dict[str, object]]:
    marks = [
        token(0, TOP, "a"),
        token(0, TOP, "covered"),
        token(CHILD_FRAME, CHILD, "b"),
        token(0, TOP, "tiny"),
        token(0, TOP, "itself"),
        token(0, TOP, "absorbed"),
        token(0, TOP, "boxless"),
    ]
    media = [
        token(0, TOP, "img"),
        token(CHILD_FRAME, CHILD, "video"),
        token(0, TOP, "a"),
    ]
    boxes: dict[str, object] = {
        "a": [10, 20, 100, 40],
        "b": [5, 5, 50, 20.5],
        "tiny": [0, 0, 3, 30],
        "itself": [0, 0, 1280, 2000],
        "absorbed": [300, 300, 60, 60],
        "boxless": None,
        "img": [600.25, 700.5, 400, 300],
        "video": [0, 0, 300, 150],
        "target": [-20, 100, 400, 200],
    }

    def handle(call: Mapping[str, object]) -> str:
        return cast("dict[str, str]", call["receiver"])["$element"]

    def clickables(call: Mapping[str, object]) -> object:
        if call["frame"] == CHILD_FRAME:
            return value(
                {
                    "found": [marker(CHILD_FRAME, CHILD, "k3"), "x"],
                    "described": {
                        "details": [[1, 2, 30, 10, "Inner"], [0, 0, 10, 10, ""]],
                        "absorbed": [0, 4],
                    },
                }
            )
        return value(
            {
                "found": [
                    marker(0, TOP, "k1"),
                    marker(0, TOP, "k2"),
                    marker(0, TOP, "k4"),
                    marker(0, TOP, "k5"),
                    marker(0, TOP, "k6"),
                ],
                "described": {
                    "details": [
                        [1200, 700, 200, 100, "Edge"],
                        [5000, 5000, 10, 10, "Outside"],
                        [10, 10, 20, 20, 7],
                        [10, 10, 20, "20", "Bad"],
                        [10, 10, 20, 20],
                    ],
                    "absorbed": [3, 9],
                },
            }
        )

    def origin(call: Mapping[str, object]) -> object:
        return value(
            {CHILD_FRAME: [100, 200], INNER_FRAME: [5000, 0]}[cast("int", call["arg"])]
        )

    def holders(call: Mapping[str, object]) -> object:
        return value(
            {
                0: [
                    [CHILD_FRAME, 100, 200, 300, 150],
                    [12, 9000, 0, 10, 10],
                    ["x", 0, 0, 10, 10],
                    [13, 0, 0, 10],
                ],
                CHILD_FRAME: [[INNER_FRAME, 5000, 0, 100, 100], [14, 0, 0, 50, 50]],
            }[cast("int", call["frame"])]
        )

    table: dict[str, Answer] = {
        "LOOK_SETTLE_SCRIPT": value(None),
        "VIEWPORT_SCRIPT": value([1280, 720]),
        "SCROLL_SCRIPT": value([0, 340.5]),
        "UNCOVERED_SCRIPT": lambda call: value(handle(call) != "covered"),
        "BOX_SOURCE": lambda call: value(boxes[handle(call)]),
        "FRAME_ORIGIN_SOURCE": origin,
        "SAME_ELEMENT_SCRIPT": value([2, "x"]),
        "CLICKABLES_SOURCE": clickables,
        "FRAME_BOXES_SOURCE": holders,
        "SAVEABLE_MEDIA_SCRIPT": by_frame(
            {0: value([True, False]), CHILD_FRAME: value([True])}
        ),
        "SCALE_SOURCE": value(2),
    }
    region = {"x": 10.5, "y": 20.25, "width": 400, "height": 200}

    def look(
        name: str,
        changes: Mapping[str, Answer] | None = None,
        target: str | None = None,
        region: Mapping[str, float] | None = None,
        marks: list[str] = marks,
        media: list[str] = media,
    ) -> dict[str, object]:
        return element(
            name,
            "capture_view",
            {"target": target, "marks": marks, "media": media, "region": region},
            {**table, **(changes or {})},
        )

    viewer: dict[str, Answer] = {
        "LOOK_SETTLE_SCRIPT": {"viewer": True},
        "viewer_view": {"viewport": [1440, 739], "scale": 2, "scroll": [0, 912]},
        "page_image": {"png": base64.b64encode(b"viewer-pixels").decode()},
    }

    def pixels(
        name: str, box: Mapping[str, float], changes: Mapping[str, Answer] | None = None
    ) -> dict[str, object]:
        return element(
            name,
            "capture_pixels",
            {"box": box},
            {
                "VIEWPORT_SCRIPT": value([800, 600]),
                "SCALE_SOURCE": value(2.0),
                **(changes or {}),
            },
        )

    return [
        look("the_page_with_marks_clickables_frames_and_media"),
        look("an_element", target=token(0, TOP, "target")),
        look("an_element_in_a_frame", target=token(CHILD_FRAME, CHILD, "video")),
        look("a_region_of_the_page", region=region),
        look("a_region_of_an_element", target=token(0, TOP, "target"), region=region),
        look(
            "a_region_outside_the_page",
            region={"x": 5000, "y": 0, "width": 10, "height": 10},
        ),
        look("an_element_without_a_box", target=token(0, TOP, "boxless")),
        look(
            "an_element_out_of_view",
            {"BOX_SOURCE": value([0, 9000, 10, 10])},
            target=token(0, TOP, "target"),
        ),
        look(
            "a_stale_element",
            {"BOX_SOURCE": {"stale": True}},
            target=token(0, TOP, "target"),
        ),
        look(
            "a_box_that_threw_on_a_detached_element",
            {"BOX_SOURCE": {"thrown": "x"}, "CONNECTED_SOURCE": value(False)},
            target=token(0, TOP, "target"),
        ),
        look("a_viewport_that_is_no_size", {"VIEWPORT_SCRIPT": value([0, 720])}),
        look("a_scroll_that_is_no_point", {"SCROLL_SCRIPT": value([0])}),
        look(
            "clickables_of_the_wrong_shape", {"CLICKABLES_SOURCE": value({"found": []})}
        ),
        look(
            "absorbed_indices_that_are_no_integers",
            {
                "CLICKABLES_SOURCE": value(
                    {"found": [], "described": {"details": [], "absorbed": ["0"]}}
                )
            },
        ),
        look("a_device_scale_of_zero", {"SCALE_SOURCE": value(0)}),
        look("an_image_that_is_no_base64", {"page_image": {"png": "not base64!"}}),
        look("an_image_reply_without_pixels", {"page_image": {}}),
        look("a_settle_that_threw", {"LOOK_SETTLE_SCRIPT": {"thrown": "x"}}),
        look("a_browser_page", {"LOOK_SETTLE_SCRIPT": {"unavailable": True}}),
        look("no_marks_and_no_media", marks=[], media=[]),
        look(
            "frames_whose_holders_cannot_be_read",
            {"FRAME_BOXES_SOURCE": {"gone": True}},
        ),
        look(
            "a_frame_whose_clickables_cannot_be_read",
            {
                "CLICKABLES_SOURCE": lambda call: (
                    {"thrown": "x"}
                    if call["frame"] == CHILD_FRAME
                    else clickables(call)
                )
            },
        ),
        look("a_pdf_tab_is_imaged_through_its_viewer", viewer, marks=[], media=[]),
        look("a_pdf_tab_gives_no_marks", viewer),
        look(
            "a_region_of_a_pdf_tab_is_enlarged",
            viewer,
            region={"x": 10, "y": 20, "width": 400, "height": 200},
            marks=[],
            media=[],
        ),
        look(
            "a_small_region_of_a_pdf_tab",
            viewer,
            region={"x": 10.5, "y": 20.5, "width": 45, "height": 23},
        ),
        look(
            "a_region_outside_a_pdf_tab",
            viewer,
            region={"x": 5000, "y": 20, "width": 400, "height": 200},
        ),
        look("a_pdf_tab_refuses_an_element", viewer, target=token(0, TOP, "target")),
        *(
            look(
                f"a_viewer_frame/{name}",
                {**viewer, "viewer_view": reply},
                marks=[],
                media=[],
            )
            for name, reply in cast(
                "dict[str, object]",
                {
                    "checked": {"viewport": [800, 600], "scale": 1, "scroll": [0, 0]},
                    "a_scale_of_zero": {
                        "viewport": [800, 600],
                        "scale": 0,
                        "scroll": [0, 0],
                    },
                    "a_scale_that_is_true": {
                        "viewport": [800, 600],
                        "scale": True,
                        "scroll": [0, 0],
                    },
                    "an_empty_viewport": {
                        "viewport": [0, 600],
                        "scale": 1,
                        "scroll": [0, 0],
                    },
                    "no_scroll": {"viewport": [800, 600], "scale": 1.5},
                    "gone": {"gone": True},
                    "no_object": [],
                },
            ).items()
        ),
        *(
            look(
                f"a_region_renders_at_its_enlargement_or_the_device_scale/{name}",
                {"SCALE_SOURCE": value(scale)},
                region={"x": 0, "y": 0, "width": width, "height": height},
                marks=[],
                media=[],
            )
            for name, scale, width, height in (
                ("small", 1.0, 45, 23),
                ("medium", 1.0, 400, 200),
                ("whole", 2.0, 800, 600),
            )
        ),
        pixels(
            "pixels_are_read_at_css_scale_from_the_whole_pixels_in_view",
            {"x": 790.5, "y": -4.2, "width": 20, "height": 10},
        ),
        pixels(
            "pixels_outside_the_view", {"x": 900, "y": 10, "width": 20, "height": 10}
        ),
        pixels(
            "pixels_of_a_gone_document",
            {"x": 0, "y": 0, "width": 20, "height": 10},
            {"VIEWPORT_SCRIPT": {"gone": True}},
        ),
        pixels(
            "pixels_that_are_no_base64",
            {"x": 0, "y": 0, "width": 20, "height": 10},
            {"page_image": {"png": "@@@@"}},
        ),
    ]


def held(**fields: object) -> dict[str, object]:
    return {"page": False, "tooLarge": False, "loading": False, "name": "", **fields}


def document_cases() -> list[dict[str, object]]:
    body = base64.urlsafe_b64encode(PDF).decode()

    def shown(name: str, reply: object) -> dict[str, object]:
        return answered(
            f"shown_document/{name}",
            "shown_document",
            {},
            page({"document_shown": reply}),
        )

    def described(name: str, reply: object) -> dict[str, object]:
        return answered(
            f"shown_file/{name}", "shown_file", {}, page({"document_described": reply})
        )

    def received(name: str, reply: object) -> dict[str, object]:
        return answered(
            f"received_media/{name}",
            "received_media",
            {"url": PDF_URL},
            page({"media_received": reply}),
        )

    return [
        shown(
            "kept_bytes_are_decoded_with_their_type_and_name",
            {
                "url": PDF_URL,
                "type": "application/pdf",
                "held": held(name="survey.pdf", body=body, type="application/pdf"),
            },
        ),
        shown("a_web_page", {"url": PDF_URL, "held": held(page=True)}),
        shown("still_loading", {"url": PDF_URL, "held": held(loading=True)}),
        shown("too_large", {"url": PDF_URL, "held": held(tooLarge=True)}),
        shown(
            "a_body_that_is_no_base64",
            {"url": PDF_URL, "held": held(body="not base64!")},
        ),
        shown(
            "kept_without_a_name_or_type",
            {"url": PDF_URL, "held": {"body": body, "name": 1}},
        ),
        shown(
            "a_page_wins_over_its_body",
            {"url": PDF_URL, "held": held(page=True, body=body)},
        ),
        shown("not_received_markup", {"url": PDF_URL, "type": "text/html"}),
        shown(
            "not_received_markup_with_parameters",
            {"url": PDF_URL, "type": "Text/HTML ; charset=utf-8"},
        ),
        shown("not_received_a_pdf", {"url": PDF_URL, "type": "application/pdf"}),
        shown("no_reply", None),
        shown("an_address_that_is_no_text", {"url": 7, "held": held(loading=True)}),
        described(
            "a_file_is_described_by_type_name_and_size_when_known",
            {"url": PDF_URL, "type": "application/pdf", "name": "", "size": 599},
        ),
        described(
            "the_disposition_name_wins_and_an_unknown_size_is_left_out",
            {"url": PDF_URL, "type": "application/pdf", "name": "survey", "size": None},
        ),
        described(
            "a_tab_without_a_kept_record_is_still_described_by_its_type",
            {"url": PDF_URL, "type": "text/plain"},
        ),
        described("a_web_page", {"url": PDF_URL, "type": "text/html"}),
        described(
            "markup_with_a_name_and_size",
            {"url": PDF_URL, "type": "application/xhtml+xml", "name": "", "size": 9},
        ),
        described("no_type", {"url": PDF_URL, "type": None}),
        described("an_empty_type", {"url": PDF_URL, "type": ""}),
        described("no_reply", None),
        described("a_negative_size", {"url": PDF_URL, "type": "image/png", "size": -1}),
        described(
            "a_size_that_is_true", {"url": PDF_URL, "type": "image/png", "size": True}
        ),
        received("a_body_and_its_type", {"body": body, "type": "application/pdf"}),
        received(
            "a_body_in_the_plain_alphabet",
            {"body": base64.b64encode(b"\xfb\xff\xfe").decode()},
        ),
        received(
            "a_body_in_the_url_alphabet",
            {"body": base64.urlsafe_b64encode(b"\xfb\xff\xfe").decode()},
        ),
        received("an_empty_body", {"body": "", "type": 3}),
        received("a_body_without_its_padding", {"body": "QQ"}),
        received("a_body_with_a_line_break", {"body": "QUJD\n"}),
        received("nothing_received", {"body": None}),
        received("no_reply", None),
    ]


def signal_cases() -> list[dict[str, object]]:
    def signals(
        name: str,
        cookies: object,
        url: str = SIGNAL_URL,
        body: object = SIGNAL_BODY,
        load: Mapping[str, object] | None = None,
        frames: object = None,
    ) -> dict[str, object]:
        respond = page(
            {
                "describe_tab": {"url": url, "title": ""},
                "page_frames": frames
                or [
                    {"frame": 0, "parent": None, "url": url},
                    {"frame": 7, "parent": 0, "url": SIGNAL_FRAME_URL},
                ],
                "PAGE_SIGNALS_SOURCE": value(["Just a moment...", body]),
                "page_cookies": cookies,
            }
        )
        if load is None:
            return answered(
                f"signals/{name}",
                "read_current_page_signals",
                {},
                respond,
                "handle-tab-1",
            )
        return answered(
            f"signals/{name}",
            "read_page_signals",
            {"load": load},
            respond,
            "handle-tab-1",
        )

    absent = {"names": [], "abck": "absent"}
    return [
        signals(
            "the_request_carries_only_the_tab_patterns_and_markers",
            {"names": ["_abck"], "abck": "valid"},
        ),
        signals(
            "only_names_and_the_derived_abck_state_are_accepted",
            {"names": ["datadome", "_abck", "session"], "abck": "invalid"},
        ),
        *(
            signals(f"a_reply_carrying_more_than_names_and_the_state/{name}", reply)
            for name, reply in cast(
                "dict[str, object]",
                {
                    "values": {
                        "names": ["_abck"],
                        "abck": "valid",
                        "values": ["x~0~y"],
                    },
                    "a_raw_value": {"names": ["_abck"], "abck": "x~0~y"},
                    "named_values": {
                        "names": [{"name": "_abck", "value": "x~0~y"}],
                        "abck": "valid",
                    },
                    "no_state": {"names": ["_abck"]},
                    "pairs": [["_abck", "x~0~y"]],
                    "a_state_that_is_no_text": {"names": [], "abck": 1},
                    "a_state_in_another_case": {"names": [], "abck": "Valid"},
                },
            ).items()
        ),
        signals(
            "title_body_frames_and_cookies_become_page_signals",
            {"names": ["cf_clearance"], "abck": "absent"},
            load={"url": SIGNAL_URL, "status": 403},
        ),
        signals("the_current_read_carries_no_status", absent),
        signals(
            "a_state_the_browser_could_not_tell",
            {"names": ["_abck"], "abck": "unknown"},
        ),
        signals(
            "a_tab_that_left_the_loaded_document_yields_only_the_status",
            absent,
            url=SIGNAL_URL + "/next",
            load={"url": SIGNAL_URL, "status": 503},
        ),
        signals(
            "a_fragment_change_keeps_the_loaded_document",
            absent,
            url=SIGNAL_URL + "#done",
            load={"url": SIGNAL_URL, "status": 200},
        ),
        signals(
            "a_malformed_page_read_fails_the_read",
            absent,
            body=["Checking your browser", "21", 1, 2, "text/html"],
        ),
        signals("a_body_of_four_fields", absent, body=["x", 1, 1, 1]),
        signals(
            "frames_the_browser_lists_badly_are_left_out",
            absent,
            frames=[
                {"frame": 0, "url": SIGNAL_URL},
                {"frame": "7", "url": SIGNAL_FRAME_URL},
                {"frame": 8},
                "x",
                {"frame": 0, "url": SIGNAL_URL + "?again"},
                {"frame": 3, "url": "about:blank"},
            ],
        ),
    ]


def scripted_cases() -> list[dict[str, object]]:
    return [
        *capture_cases(),
        *find_cases(),
        *element_cases(),
        *geometry_cases(),
        *rendered_cases(),
        *view_cases(),
        *document_cases(),
        *signal_cases(),
    ]


def _token_cases() -> list[dict[str, object]]:
    cases: list[dict[str, object]] = []
    for target in (
        FirefoxTarget(0, "top", "e1"),
        FirefoxTarget(4294967303, 'd"o\\c', "é \U0001f600 \x00"),
        FirefoxTarget(-1, "", ""),
    ):
        cases.append(
            {
                "frame": target.frame,
                "document": target.document,
                "handle": target.handle,
                "token": target_token(target),
                "marker": target.marker(),
            }
        )
    return cases


def _refused_tokens() -> list[str]:
    refused = [
        "",
        "[]",
        '[0, "top"]',
        '["0", "top", "e1"]',
        '[true, "top", "e1"]',
        '[0.0, "top", "e1"]',
        '[0, 1, "e1"]',
        '[0, "top", null]',
        '{"frame": 0}',
        "7",
        "not json",
        '[0, "top", "e1"] x',
    ]
    for item in refused:
        try:
            token_target(item)
        except (ValueError, TypeError):
            continue
        raise AssertionError(item)
    return refused


def _key_or_none(url: str) -> str | None:
    try:
        return _document_key(url)
    except ValueError:
        return None


GLOB_NAMES: Final = (
    "",
    "a",
    "b",
    "z",
    "-",
    "]",
    "[",
    "\\",
    "^",
    "!",
    "&",
    "abc",
    "_px3",
    "_px",
    "_p",
    "incap_ses_1_2",
    "x\ny",
    "\u00e9",
    "\u00ea",
    "https://h.example.test/a?b",
)
GLOB_PATTERNS: Final = (
    "_px*",
    "incap_ses_*",
    "*",
    "",
    "?",
    "a?c",
    "a*c",
    "**c",
    "*a*b*c*",
    "x?y",
    "[abc]",
    "[!abc]",
    "[a-c]",
    "[!a-c]",
    "[]a]",
    "[!]a]",
    "[!]",
    "[]",
    "[]-]",
    "[",
    "[a",
    "a[",
    "[z-a]",
    "[a-c-e]",
    "[--0]",
    "[a--b]",
    "[a-]",
    "[!-]",
    "[\\]",
    "[a\\-z]",
    "[^a]",
    "[[a]",
    "[&-z]",
    "[\u00e9-\u00ea]",
    "*.example.test/*",
    "https://*/a?b",
)


def _globs() -> dict[str, object]:
    return {
        "names": list(GLOB_NAMES),
        "patterns": [
            {
                "pattern": pattern,
                "matches": [fnmatchcase(name, pattern) for name in GLOB_NAMES],
            }
            for pattern in GLOB_PATTERNS
        ],
    }


def function_tables() -> dict[str, object]:
    zooms = [
        (45.0, 23.0),
        (400.0, 200.0),
        (800.0, 600.0),
        (1280.0, 720.0),
        (2000.0, 100.0),
        (1.0, 1.0),
        (640.0, 640.0),
        (333.3, 1000.7),
    ]
    urls = [
        "http://127.0.0.1/challenge",
        "http://127.0.0.1/challenge#done",
        "http://127.0.0.1/challenge?x=1#a#b",
        "#only",
        "",
        "about:blank#x",
        "http://[::1]/#",
        "HTTP://Example.TEST/a b#c",
        "//host/path#f",
        "path;params?q#f",
        "http://host?#",
        "http://host/#?",
        " http://host/a#b ",
        "http://ho\tst/a\n#b",
        "mailto:a@b#c",
        "é://x#y",
        "http://host/a?",
        "http://[::1/#x",
        "http://::1]/#x",
        "http://[1.2.3.4]/#x",
        "http://[v1.x]/#x",
        "http://[v1x]/#x",
        "http://a[::1]/#x",
        "http://[::1]x/#x",
        "http://user@[fe80::1%eth0]:80/#x",
        "http://[::ffff:1.2.3.4]/#x",
        "http://[::1/x",
        "x:#",
        "1x://h#f",
        "a+b.c-d://h#f",
        ":x#f",
        "http://h/a;#f",
        "http://h/a;b#f",
        "http://h/a;/b;#f",
        "http://h/a;b;#f",
        "x:/a;#f",
        "a;#f",
        ";#f",
    ]
    types: list[object] = [
        "text/html",
        "text/html; charset=utf-8",
        " Application/XHTML+XML ;q=1",
        "application/pdf",
        "text/plain",
        "",
        None,
        7,
    ]
    document = cast("dict[str, object]", data_watch_request()["document"])
    return {
        "tokens": _token_cases(),
        "refused_tokens": _refused_tokens(),
        "look_zoom": [
            {
                "width": width,
                "height": height,
                "zoom": look_zoom(
                    width,
                    height,
                    max_edge=registry.LOOK_MAX_EDGE,
                    max_zoom=registry.LOOK_MAX_ZOOM,
                    zoom_edge=registry.LOOK_ZOOM_EDGE,
                ),
            }
            for width, height in zooms
        ],
        "document_key": [{"url": url, "key": _key_or_none(url)} for url in urls],
        "page_type": [{"type": shown, "page": is_page_type(shown)} for shown in types],
        "document_watch": document,
        "aria_roles": sorted(ARIA_ROLES),
        "fnmatch": _globs(),
        "constants": {
            "engine_timeout_ms": UNBOUND_ENGINE_TIMEOUT_MS,
            "hard_output_bytes": HARD_OUTPUT_BYTES,
            "download_max_bytes": DOWNLOAD_MAX_BYTES,
            "media_wait_ms": MEDIA_WAIT_MS,
            "look_clickable_limit": registry.LOOK_CLICKABLE_LIMIT,
            "look_frame_limit": page_scripts.LOOK_FRAME_LIMIT,
            "wait_poll_ms": round(firefox_page.WAIT_POLL_SECONDS * 1000),
            "replacement_poll_ms": round(firefox_page.REPLACEMENT_POLL_SECONDS * 1000),
            "frame_ready_ms": round(firefox_page.FRAME_READY_SECONDS * 1000),
        },
    }


def recorded_files() -> list[Path]:
    return sorted(RECORDED_ROOT.glob("*.json"))


def rederived(path: Path) -> str:
    content = json.loads(path.read_text(encoding="utf-8"))
    return render_cases([with_outcome(case) for case in content["cases"]])


def generated() -> dict[str, str]:
    return {
        SCRIPTED_FILE: render_cases(scripted_cases()),
        FUNCTIONS_FILE: render(function_tables()),
    }


def write() -> None:
    FIXTURE_ROOT.mkdir(parents=True, exist_ok=True)
    for name, text in generated().items():
        (FIXTURE_ROOT / name).write_text(text, encoding="utf-8")
    for path in recorded_files():
        path.write_text(rederived(path), encoding="utf-8")


if __name__ == "__main__":
    write()
    sys.stdout.write(f"wrote {FIXTURE_ROOT}\n")
