from __future__ import annotations

import json
import re
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverChildFrame,
    DriverControlMark,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
)
from live_web.output_bounds import render_page_text
from live_web.registry import READ_REF_LIMIT
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)

URL = "https://example.test/"


def broker(root: Path, driver: FakeDriver) -> Broker:
    return Broker(
        root / "broker.sock",
        administrator_credentials=(
            AdministratorCredential.create(
                principal="test-administrator",
                credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
            ),
        ),
        driver=driver,
    )


def page_with(*nodes: DriverAccessibilityNode) -> DriverPageSnapshot:
    return DriverPageSnapshot(URL, DriverSnapshotDocument(nodes))


def control(role: str, name: str, target: object) -> DriverAccessibilityNode:
    return DriverAccessibilityNode(role, name, target=target, interactive=True)


def read_json(root: Path, *arguments: str) -> dict[str, object]:
    completed = run_cli(root, ("read", *arguments, "--json"))
    assert completed.returncode == 0, completed.stdout + completed.stderr
    return json.loads(completed.stdout)["result"]


def error_code(root: Path, *arguments: str) -> str:
    completed = run_cli(root, (*arguments, "--json"))
    return json.loads(completed.stdout)["error"]["code"]


class RenderedControlMarkTests(unittest.TestCase):
    def test_marker_follows_text_and_stands_alone_at_a_line_start(self) -> None:
        first, second, third = object(), object(), object()
        document = DriverRenderedText(
            (
                DriverTextChunk("Go to next"),
                DriverControlMark(first),
                DriverTextChunk(" page.\n"),
                DriverControlMark(second),
                DriverTextChunk("\nEmail "),
                DriverControlMark(third),
            )
        )
        markers = {id(first): "[@e1]", id(second): "[@e2]"}

        rendered = render_page_text(document, lambda target: markers.get(id(target)))

        self.assertEqual("Go to next [@e1] page.\n[@e2]\nEmail ", rendered)

    def test_words_after_a_marker_are_separated_from_it(self) -> None:
        first, second, third = object(), object(), object()
        document = DriverRenderedText(
            (
                DriverTextChunk("One"),
                DriverControlMark(first),
                DriverTextChunk("Two"),
                DriverControlMark(second),
                DriverTextChunk("Close"),
                DriverControlMark(third),
                DriverTextChunk("."),
            )
        )
        markers = {id(first): "[@e1]", id(second): "[@e2]", id(third): "[@e3]"}

        rendered = render_page_text(document, lambda target: markers.get(id(target)))

        self.assertEqual("One [@e1] Two [@e2] Close [@e3].", rendered)

    def test_marks_are_ignored_without_a_marker_source(self) -> None:
        document = DriverRenderedText(
            (DriverTextChunk("Save"), DriverControlMark(object()))
        )

        self.assertEqual("Save", render_page_text(document))

    def test_marks_inside_child_frames_use_the_same_marker_source(self) -> None:
        inner = object()
        document = DriverRenderedText(
            (
                DriverChildFrame(
                    DriverRenderedText(
                        (DriverTextChunk("Child"), DriverControlMark(inner))
                    )
                ),
            )
        )

        rendered = render_page_text(document, lambda _target: "[@e9]")

        self.assertEqual("[frame 1]\nChild [@e9]\n[/frame 1]\n", rendered)


class ReadRefContractTests(unittest.TestCase):
    def test_read_marks_controls_with_refs_that_act_on_the_right_element(
        self,
    ) -> None:
        link, field = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            control("link", "Next page", link), control("textbox", "Email", field)
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Page 1\nNext page"),
                DriverControlMark(link),
                DriverTextChunk("\nEmail"),
                DriverControlMark(field),
                DriverTextChunk("\nend"),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]
                clicked = run_cli(root, ("click", "@e1", "--json"))
                filled = run_cli(root, ("fill", "@e2", "me@example.test", "--json"))

        self.assertEqual("Page 1\nNext page [@e1]\nEmail [@e2 textbox]\nend", content)
        self.assertEqual(0, clicked.returncode, clicked.stdout)
        self.assertEqual(0, filled.returncode, filled.stdout)
        self.assertEqual(
            [("click", link), ("fill", field)],
            [(call[0], call[2]) for call in driver.action_calls],
        )
        self.assertEqual([(link, field)], driver.read_controls)

    def test_read_refs_are_stale_after_the_document_changes(self) -> None:
        link = object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(control("link", "Next page", link))
        driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Next page"), DriverControlMark(link))
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                self.assertEqual("Next page [@e1]", read_json(root)["content"])
                driver.emit_document_changed("tab-1")
                code = error_code(root, "click", "@e1")

        self.assertEqual("stale_ref", code)

    def test_inline_refs_are_bounded_and_the_rest_are_announced_once(self) -> None:
        total = READ_REF_LIMIT + 7
        targets = [object() for _ in range(total)]
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            *(control("link", f"Item {index}", t) for index, t in enumerate(targets))
        )
        parts: list[DriverTextChunk | DriverControlMark] = []
        for index, target in enumerate(targets):
            parts.append(DriverTextChunk(f"Item {index}\n" if index else "Item 0"))
            parts.append(DriverControlMark(target))
        driver.rendered_text = DriverRenderedText(tuple(parts))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = str(read_json(root, "--full")["content"])
                beyond = error_code(root, "click", f"@e{READ_REF_LIMIT + 1}")

        self.assertEqual(READ_REF_LIMIT, len(re.findall(r"\[@e\d+\]", content)))
        self.assertEqual(1, content.count("7 more controls unmarked"))
        self.assertTrue(content.rstrip().endswith("]"))
        self.assertIn("Item 106", content)
        self.assertNotIn("Item 106 [@", content)
        self.assertEqual("not_found", beyond)

    def test_text_without_controls_reads_as_before_and_keeps_earlier_refs(
        self,
    ) -> None:
        button = object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(control("button", "Save", button))
        driver.rendered_text = DriverRenderedText((DriverTextChunk("plain text"),))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                run_cli(root, ("snapshot",))
                content = read_json(root)
                clicked = run_cli(root, ("click", "@e1", "--json"))

        self.assertEqual({"content": "plain text"}, content)
        self.assertEqual(0, clicked.returncode, clicked.stdout)

    def test_page_without_interactive_elements_reads_without_marking_work(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.page_snapshot = page_with(DriverAccessibilityNode("paragraph", "Hi"))
        driver.rendered_text = DriverRenderedText((DriverTextChunk("Hi"),))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)

        self.assertEqual({"content": "Hi"}, content)
        self.assertEqual([()], driver.read_controls)


if __name__ == "__main__":
    unittest.main()
