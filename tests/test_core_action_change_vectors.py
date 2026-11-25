from __future__ import annotations

import functools
import unittest
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, replace
from typing import Final, cast

from betake.action_changes import Change, diff_elements
from betake.observation import (
    DescribedElement,
    ElementDescriptor,
    ObservationPage,
    describe_page,
)
from tests.core_vectors import assert_recorded
from tests.test_observation_vectors import (
    Entry,
    Target,
    Tokens,
    button,
    covered_test_exists,
    frame,
    node,
    tree,
)

MODULE: Final = "tests.test_core_action_change_vectors"
VECTORS: Final = "action-changes.json"
URL: Final = "https://a.test/"
DIFFS: Final = "tests.test_action_changes.DiffTests"
DESCRIBED: Final = "tests.test_action_changes.DescribePageTests"


@dataclass(frozen=True)
class Element:
    role: str
    name: str | None
    token: str | None
    reportable: bool = True
    path: tuple[tuple[str, str], ...] | None = ()


def described(element: Element) -> DescribedElement:
    return DescribedElement(
        ElementDescriptor(element.role, element.name, element.path, True),
        None if element.token is None else Target(element.token),
        reportable=element.reportable,
    )


def element_entry(element: DescribedElement) -> Entry:
    path = element.descriptor.path
    return {
        "role": element.descriptor.role,
        "name": element.descriptor.name,
        "path": None if path is None else [list(step) for step in path],
        "unique": element.descriptor.unique,
        "reportable": element.reportable,
        "states": list(element.states),
        "target": Tokens.token(element.target),
    }


def position(elements: Sequence[DescribedElement], change: Change) -> int:
    return next(
        index for index, element in enumerate(elements) if element is change.element
    )


def diff_case(
    name: str,
    covers: str,
    before: Sequence[Element],
    after: Sequence[Element | int],
    same: Mapping[int, int] | None = None,
) -> Entry:
    earlier = [described(element) for element in before]
    later = [
        earlier[element] if isinstance(element, int) else described(element)
        for element in after
    ]
    recorded: Entry = {
        "name": name,
        "covers": [f"{DIFFS}.{covers}"],
        "before": [element_entry(element) for element in earlier],
        "after": [element_entry(element) for element in later],
        "same": [[index, match] for index, match in (same or {}).items()],
    }
    try:
        diff = diff_elements(earlier, later, same or {})
    except IndexError:
        return {**recorded, "raises": "IndexError"}
    return {
        **recorded,
        "appeared": [
            {
                "index": position(later, change),
                "among": change.among,
                "restored": change.restored,
            }
            for change in diff.appeared
        ],
        "disappeared": [
            {
                "index": position(earlier, change),
                "among": change.among,
                "restored": change.restored,
            }
            for change in diff.disappeared
        ],
    }


def diff_cases() -> list[Entry]:
    save, nxt = Element("button", "Save", "save"), Element("link", "Next", "next")
    edits = [Element("button", "Edit", "edit-1"), Element("button", "Edit", "edit-2")]
    adds = [Element("button", "Add", f"add-{n}") for n in range(1, 4)]
    title = Element("textbox", "Title", "title")
    nameless = Element("textbox", None, "title")
    return [
        diff_case(
            "appeared-and-disappeared-by-role-and-name",
            "test_appeared_and_disappeared_are_matched_by_role_and_name",
            [save, nxt],
            [0, Element("button", "Undo", "undo")],
        ),
        diff_case(
            "an-inserted-same-named-element-by-identity",
            "test_an_inserted_same_named_element_is_told_apart_by_identity",
            edits,
            [Element("button", "Edit", "edit-new"), 0, 1],
            {1: 0, 2: 1},
        ),
        diff_case(
            "a-removed-same-named-element-by-identity",
            "test_a_removed_same_named_element_is_told_apart_by_identity",
            adds[:2],
            [1],
            {0: 1},
        ),
        diff_case(
            "same-named-elements-without-identity-appear-among-many",
            "test_same_named_elements_without_identity_say_how_many_it_could_be",
            adds[:1],
            [Element("button", "Add", "add-x"), Element("button", "Add", "add-y")],
        ),
        diff_case(
            "same-named-elements-without-identity-disappear-among-many",
            "test_same_named_elements_without_identity_say_how_many_it_could_be",
            adds,
            [Element("button", "Add", "add-x")],
        ),
        diff_case(
            "an-element-that-loses-its-name-is-still-itself",
            "test_an_element_that_loses_or_regains_its_name_is_still_itself",
            [title],
            [nameless],
            {0: 0},
        ),
        diff_case(
            "an-element-that-regains-its-name-is-restored",
            "test_an_element_that_loses_or_regains_its_name_is_still_itself",
            [nameless],
            [title],
            {0: 0},
        ),
        diff_case(
            "a-quiet-element-that-regains-its-name-is-not-restored",
            "test_an_element_that_loses_or_regains_its_name_is_still_itself",
            [replace(nameless, reportable=False)],
            [replace(title, reportable=False)],
            {0: 0},
        ),
        diff_case(
            "an-identity-across-roles-does-not-continue",
            "test_a_removed_same_named_element_is_told_apart_by_identity",
            [Element("button", "Go", "go")],
            [Element("link", "Go", "go")],
            {0: 0},
        ),
        diff_case(
            "a-renamed-element-does-not-continue",
            "test_an_element_that_loses_or_regains_its_name_is_still_itself",
            [Element("button", "Go", "go")],
            [Element("button", "Stop", "go")],
            {0: 0},
        ),
        diff_case(
            "identical-targetless-elements-by-position",
            "test_identical_elements_are_told_apart_by_position",
            [Element("button", "Edit", None)],
            [Element("button", "Edit", None), Element("button", "Edit", None)],
            {0: 0},
        ),
        diff_case(
            "a-pair-past-the-elements-after",
            "test_a_pair_outside_either_list_is_an_error",
            [save],
            [save],
            {1: 0},
        ),
        diff_case(
            "a-pair-past-the-elements-before",
            "test_a_pair_outside_either_list_is_an_error",
            [save],
            [save],
            {0: 1},
        ),
        diff_case(
            "unreportable-elements-never-appear",
            "test_unreportable_elements_never_appear_in_a_diff",
            [],
            [Element("heading", "Title", "title", reportable=False)],
        ),
        diff_case(
            "unchanged-counts-report-nothing",
            "test_appeared_and_disappeared_are_matched_by_role_and_name",
            [save, Element("link", "Next", "next", path=None)],
            [Element("link", "Next", "next-2"), 0],
        ),
    ]


def describe_case(
    name: str, covers: str, entries: Sequence[Entry], *, whole: bool = True
) -> Entry:
    page = ObservationPage(URL, tree(entries, Tokens()))
    return {
        "name": name,
        "covers": [f"{DESCRIBED}.{covers}"],
        "page": {"url": URL, "document": {"entries": list(entries)}},
        "whole": whole,
        "elements": [
            element_entry(element) for element in describe_page(page, whole=whole)
        ],
    }


def describe_cases() -> list[Entry]:
    return [
        describe_case(
            "identical-siblings-under-a-named-ancestor",
            "test_identical_siblings_are_not_unique_and_paths_follow_named_ancestors",
            [
                node(0, "document"),
                node(1, "region", "Cart", target="cart"),
                button(2, "Remove", "remove-1"),
                button(2, "Remove", "remove-2"),
                button(1, "Checkout", "checkout"),
            ],
        ),
        describe_case(
            "frames-are-part-of-the-path",
            "test_frames_are_part_of_the_path",
            [
                node(0, "document"),
                button(1, "Top", "top-1"),
                frame(1, target="frame"),
                button(2, "Top", "top-2"),
            ],
        ),
        describe_case(
            "scoped-pages-never-claim-uniqueness",
            "test_scoped_pages_never_claim_uniqueness",
            [node(0, "document"), button(1, "Only", "only")],
            whole=False,
        ),
    ]


@functools.cache
def vectors() -> dict[str, object]:
    return {"diffs": diff_cases(), "described": describe_cases()}


class CoreActionChangeVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_python_produces(self) -> None:
        assert_recorded(self, VECTORS, MODULE, vectors())

    def test_case_names_are_unique_and_cover_existing_tests(self) -> None:
        cases = [
            *cast("list[Entry]", vectors()["diffs"]),
            *cast("list[Entry]", vectors()["described"]),
        ]
        names = [case["name"] for case in cases]
        self.assertEqual(len(names), len(set(names)))
        for case in cases:
            for covered in cast("list[str]", case["covers"]):
                with self.subTest(case=case["name"], covers=covered):
                    self.assertTrue(covered_test_exists(covered))


if __name__ == "__main__":
    unittest.main()
