from __future__ import annotations

import asyncio
import json
import re
import tempfile
import unittest
from collections.abc import Sequence
from pathlib import Path
from typing import Final, cast

from betake.broker import Broker
from betake.deadlines import Deadline, engine_deadline
from betake.driver import (
    DriverAccessibilityNode,
    DriverChildFrame,
    DriverControlMark,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    SemanticDriver,
)
from betake.output_bounds import render_page_text
from betake.page_scripts import MAIN_TEXT_NODE_LIMIT, MAIN_TEXT_SCRIPT
from betake.protocol import ProtocolError
from betake.protocol.errors import OBSERVATION_FAILED
from betake.read_refs import MAIN_TEXT_PROBE_MS, main_text_arrived
from betake.registry import (
    MAIN_TEXT_DEADLINE_RESERVE_MS,
    MAIN_TEXT_IDLE_MS,
    MAIN_TEXT_WAIT_MS,
    READ_REF_LIMIT,
)
from tests.broker_client import (
    run_cli,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
)

URL = "https://example.test/"


def broker(root: Path, driver: FakeDriver) -> Broker:
    return Broker(
        root / "broker.sock",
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


class SteppedClock:
    def __init__(self) -> None:
        self.now = 0.0

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        self.now = max(self.now, deadline)


class MeasuredDocument:
    def __init__(
        self, clock: SteppedClock, results: Sequence[object], requests: int = 0
    ) -> None:
        self.clock = clock
        self.results = list(results)
        self.requests = requests
        self.waits: list[int] = []

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        assert script == MAIN_TEXT_SCRIPT
        assert isinstance(argument, dict)
        assert argument["limit"] == MAIN_TEXT_NODE_LIMIT
        self.waits.append(argument["waitMs"])
        result = self.results.pop(0) if len(self.results) > 1 else self.results[0]
        if isinstance(result, ProtocolError):
            self.clock.now += 0.5
            raise result
        self.clock.now += argument["waitMs"] / 1000
        return result

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int:
        assert started_within_ms == MAIN_TEXT_WAIT_MS
        return self.requests


def arrived(
    driver: MeasuredDocument, clock: SteppedClock, deadline_ms: int | None = None
) -> bool:
    async def wait() -> bool:
        deadline = None if deadline_ms is None else Deadline(clock, deadline_ms)
        with engine_deadline(deadline):
            return await main_text_arrived(
                cast("SemanticDriver", driver), "tab-1", clock
            )

    return asyncio.run(wait())


def no_text(**activity: object) -> dict[str, object]:
    return {
        "text": 4,
        "main": 0,
        "complete": True,
        "changed": False,
        "loading": False,
        "loadedMs": None,
        **activity,
    }


MAIN_TEXT: Final = {"text": 9, "main": 9, "complete": True}


class MainTextWaitTests(unittest.TestCase):
    def test_a_page_quiet_since_it_loaded_is_not_waited_on(self) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(clock, [no_text(loadedMs=MAIN_TEXT_WAIT_MS)])

        self.assertFalse(arrived(driver, clock))
        self.assertEqual([MAIN_TEXT_PROBE_MS], driver.waits)

    def test_a_page_without_load_timing_or_activity_is_not_waited_on(self) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(clock, [no_text()])

        self.assertFalse(arrived(driver, clock))
        self.assertEqual([MAIN_TEXT_PROBE_MS], driver.waits)

    def test_a_page_that_just_loaded_is_waited_on_until_it_has_been_idle(
        self,
    ) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(
            clock,
            [no_text(loadedMs=loaded) for loaded in (300, 550, 800, 1_000)],
        )

        self.assertFalse(arrived(driver, clock))
        self.assertAlmostEqual(
            (MAIN_TEXT_PROBE_MS + MAIN_TEXT_IDLE_MS - 300) / 1000, clock.now
        )

    def test_a_page_whose_dom_keeps_changing_is_waited_on_to_the_bound(
        self,
    ) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(clock, [no_text(changed=True)])

        self.assertFalse(arrived(driver, clock))
        self.assertAlmostEqual(MAIN_TEXT_WAIT_MS / 1000, clock.now)

    def test_a_loading_page_is_waited_on_until_main_text_arrives(self) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(
            clock, [no_text(loading=True), no_text(loading=True), MAIN_TEXT]
        )

        self.assertTrue(arrived(driver, clock))

    def test_requests_in_flight_keep_a_quiet_page_waiting(self) -> None:
        clock = SteppedClock()
        quiet = no_text(loadedMs=MAIN_TEXT_WAIT_MS)
        driver = MeasuredDocument(clock, [quiet] * 8 + [MAIN_TEXT], requests=1)

        self.assertTrue(arrived(driver, clock))
        self.assertGreater(clock.now, MAIN_TEXT_IDLE_MS / 1000)

    def test_a_wait_outlives_the_document_it_started_in(self) -> None:
        clock = SteppedClock()
        replaced = ProtocolError(OBSERVATION_FAILED, "the document was replaced")
        driver = MeasuredDocument(clock, [replaced, MAIN_TEXT])

        self.assertTrue(arrived(driver, clock))

    def test_a_document_that_keeps_failing_ends_the_wait_at_its_bound(self) -> None:
        clock = SteppedClock()
        failing = ProtocolError(OBSERVATION_FAILED, "the page script could not run")
        driver = MeasuredDocument(clock, [failing])

        self.assertFalse(arrived(driver, clock))
        self.assertLessEqual(clock.now, MAIN_TEXT_WAIT_MS / 1000 + 0.5)

    def test_the_wait_ends_early_enough_to_finish_before_the_deadline(
        self,
    ) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(clock, [no_text(changed=True)])
        deadline_ms = MAIN_TEXT_DEADLINE_RESERVE_MS + 1_000

        self.assertFalse(arrived(driver, clock, deadline_ms))
        self.assertLessEqual(
            clock.now, (deadline_ms - MAIN_TEXT_DEADLINE_RESERVE_MS) / 1000 + 1e-9
        )

    def test_no_wait_starts_when_the_deadline_leaves_no_room(self) -> None:
        clock = SteppedClock()
        driver = MeasuredDocument(clock, [no_text(changed=True)])

        self.assertFalse(arrived(driver, clock, MAIN_TEXT_DEADLINE_RESERVE_MS))
        self.assertEqual([], driver.waits)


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

        rendered = render_page_text(
            document, lambda control, _before, _after: markers.get(id(control.target))
        )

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

        rendered = render_page_text(
            document, lambda control, _before, _after: markers.get(id(control.target))
        )

        self.assertEqual("One [@e1] Two [@e2] Close [@e3].", rendered)

    def test_each_marker_sees_the_text_around_it_up_to_other_markers(
        self,
    ) -> None:
        first, second = object(), object()
        document = DriverRenderedText(
            (
                DriverTextChunk("Intro\nOne"),
                DriverControlMark(first),
                DriverTextChunk(" two"),
                DriverTextChunk("\nThree"),
                DriverControlMark(second),
                DriverTextChunk(" end"),
            )
        )
        contexts: list[tuple[str, str]] = []

        def marker(_control: DriverControlMark, before: str, after: str) -> str:
            contexts.append((before, after))
            return f"[@e{len(contexts)}]"

        rendered = render_page_text(document, marker)

        self.assertEqual("Intro\nOne [@e1] two\nThree [@e2] end", rendered)
        self.assertEqual(
            [("Intro\nOne", " two\nThree"), (" two\nThree", " end")], contexts
        )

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

        rendered = render_page_text(document, lambda _control, _before, _after: "[@e9]")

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

    def test_controls_show_accessible_names_their_text_does_not(self) -> None:
        bold, strike, redo, save, field, menu = (object() for _ in range(6))
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            control("button", "Bold", bold),
            control("button", "Strikethrough", strike),
            DriverAccessibilityNode("button", None, target=redo, interactive=True),
            control("button", "Save", save),
            control("textbox", "Email", field),
            control("button", "Open menu", menu),
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Bold"),
                DriverControlMark(bold),
                DriverTextChunk("\nS"),
                DriverControlMark(strike),
                DriverTextChunk("\n↷"),
                DriverControlMark(redo),
                DriverTextChunk("\nSAVE"),
                DriverControlMark(save),
                DriverTextChunk("\nEmail\n"),
                DriverControlMark(field),
                DriverTextChunk("\nOpen\n  menu"),
                DriverControlMark(menu),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual(
            'Bold [@e1]\nS [@e2 "Strikethrough"]\n↷ [@e3]\nSAVE [@e4]\n'
            "Email\n[@e5 textbox]\nOpen\n  menu [@e6]",
            content,
        )

    def test_names_in_the_text_after_a_control_are_not_repeated(self) -> None:
        full, part = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            control("radio", "Full", full), control("radio", "Part-time", part)
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverControlMark(full),
                DriverTextChunk(" Full "),
                DriverControlMark(part),
                DriverTextChunk(" Part-time\nPart-time work is paid hourly."),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual(
            "[@e1 radio] Full [@e2 radio] Part-time\nPart-time work is paid hourly.",
            content,
        )

    def test_fields_read_with_their_values_and_checked_state(self) -> None:
        name, age, email, secret, notes, full, mixed = (object() for _ in range(7))
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            control("textbox", "Name", name),
            control("spinbutton", "Age", age),
            control("textbox", "Email", email),
            control("textbox", "Password", secret),
            control("textbox", "Notes", notes),
            DriverAccessibilityNode(
                "radio", "Full", ("checked",), target=full, interactive=True
            ),
            DriverAccessibilityNode(
                "checkbox", "All", ("checked=mixed",), target=mixed, interactive=True
            ),
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Name"),
                DriverControlMark(name, "Ada", "Raphael"),
                DriverTextChunk("\nAge"),
                DriverControlMark(age, "", "21"),
                DriverTextChunk("\n"),
                DriverControlMark(email, "", "Email"),
                DriverTextChunk("\nPassword"),
                DriverControlMark(secret, None, "Secret"),
                DriverTextChunk("\nNotes"),
                DriverControlMark(notes, 'Line "one"\nLine two'),
                DriverTextChunk("\n"),
                DriverControlMark(full),
                DriverTextChunk(" Full\n"),
                DriverControlMark(mixed),
                DriverTextChunk(" All"),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual(
            'Name [@e1 textbox value "Ada"]\n'
            "Age [@e2 spinbutton empty]\n"
            '[@e3 textbox placeholder "Email" empty]\n'
            "Password [@e4 textbox]\n"
            'Notes [@e5 textbox value "Line \\"one\\"\\nLine two"]\n'
            "[@e6 radio checked] Full\n"
            "[@e7 checkbox mixed] All",
            content,
        )

    def test_disabled_controls_read_as_disabled(self) -> None:
        save, refuse, agree = object(), object(), object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            DriverAccessibilityNode(
                "button", "Enregistrer", ("disabled",), target=save, interactive=True
            ),
            control("button", "Refuser", refuse),
            DriverAccessibilityNode(
                "checkbox",
                "Mesure d'audience",
                ("checked", "disabled"),
                target=agree,
                interactive=True,
            ),
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverControlMark(save),
                DriverTextChunk("\n"),
                DriverControlMark(refuse),
                DriverTextChunk("\n"),
                DriverControlMark(agree),
                DriverTextChunk(" Mesure d'audience"),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual(
            '[@e1 "Enregistrer" disabled]\n'
            '[@e2 "Refuser"]\n'
            "[@e3 checkbox checked disabled] Mesure d'audience",
            content,
        )

    def test_names_are_not_found_inside_longer_words(self) -> None:
        go = object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(control("link", "Go", go))
        driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Google →"), DriverControlMark(go))
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual('Google → [@e1 "Go"]', content)

    def test_reading_again_keeps_each_control_ref(self) -> None:
        name, save = object(), object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            control("textbox", "Name", name), control("button", "Save", save)
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Name "),
                DriverControlMark(name),
                DriverTextChunk("\n"),
                DriverControlMark(save),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                first = read_json(root)["content"]
                snapshot = run_cli(root, ("snapshot", "-i"))
                second = read_json(root)["content"]

        self.assertEqual('Name [@e1 textbox]\n[@e2 "Save"]', first)
        self.assertIn("[ref=e1]", snapshot.stdout)
        self.assertIn("[ref=e2]", snapshot.stdout)
        self.assertEqual(first, second)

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

    def test_read_marks_named_media_beside_their_text_alternative_or_caption(
        self,
    ) -> None:
        photo, swatch, link, decor, emoji = (object() for _ in range(5))
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            DriverAccessibilityNode("img", "Harbor at dawn", target=photo),
            DriverAccessibilityNode("figure", "Harbor green", target=swatch),
            DriverAccessibilityNode("img", None, target=decor),
            DriverAccessibilityNode("img", "Thumbs up", target=emoji),
            control("link", "Next", link),
        )
        driver.rendered_text = DriverRenderedText(
            (
                DriverTextChunk("Press kit\n"),
                DriverControlMark(photo, shown_text=""),
                DriverTextChunk("\nHarbor green"),
                DriverControlMark(swatch, shown_text="Harbor green"),
                DriverTextChunk("\n\N{THUMBS UP SIGN} Liked\nNext"),
                DriverControlMark(link),
            )
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual(
            "Press kit\nHarbor at dawn [@e1]\nHarbor green [@e2]\n"
            "\N{THUMBS UP SIGN} Liked\nNext [@e3]",
            content,
        )
        self.assertEqual([(link,)], driver.read_controls)
        self.assertEqual([(photo, swatch, emoji)], driver.read_media)

    def test_media_alone_are_marked_without_controls(self) -> None:
        photo = object()
        driver = FakeDriver()
        driver.page_snapshot = page_with(
            DriverAccessibilityNode("img", "Harbor at dawn", target=photo)
        )
        driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Press kit\n"), DriverControlMark(photo, shown_text=""))
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(broker(root, driver)):
                content = read_json(root)["content"]

        self.assertEqual("Press kit\nHarbor at dawn [@e1]", content)
        self.assertEqual([()], driver.read_controls)

    def test_media_take_only_the_ref_budget_controls_leave(self) -> None:
        for controls, marked_media in ((READ_REF_LIMIT, 0), (READ_REF_LIMIT - 2, 2)):
            with self.subTest(controls=controls):
                links = [object() for _ in range(controls)]
                photos = [object() for _ in range(3)]
                driver = FakeDriver()
                driver.page_snapshot = page_with(
                    *(
                        DriverAccessibilityNode("img", f"Photo {index}", target=photo)
                        for index, photo in enumerate(photos)
                    ),
                    *(
                        control("link", f"Item {index}", link)
                        for index, link in enumerate(links)
                    ),
                )
                parts: list[DriverTextChunk | DriverControlMark] = []
                for photo in photos:
                    parts += [
                        DriverControlMark(photo, shown_text=""),
                        DriverTextChunk("\n"),
                    ]
                for index, link in enumerate(links):
                    parts += [DriverTextChunk(f"Item {index}"), DriverControlMark(link)]
                    parts.append(DriverTextChunk("\n"))
                driver.rendered_text = DriverRenderedText(tuple(parts))
                with tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    with RunningBroker(broker(root, driver)):
                        content = str(read_json(root, "--full")["content"])

                self.assertEqual(READ_REF_LIMIT, len(re.findall(r"\[@e\d+\]", content)))
                self.assertEqual(
                    marked_media,
                    len(re.findall(r"^Photo \d \[@e\d+\]$", content, re.MULTILINE)),
                )
                self.assertNotIn("controls unmarked", content)
                self.assertTrue(
                    content.endswith(
                        f"[{3 - marked_media} more media unmarked: betake snapshot]"
                    ),
                    content,
                )
                self.assertIn(f"Item {controls - 1} [@e{READ_REF_LIMIT}]", content)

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
