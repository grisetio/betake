from __future__ import annotations

import unittest
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.live_engines import engine_neutral, engine_specific

TEXT = "Psychiatre"
SWAPPED_INPUT_TESTS = "tests.test_camoufox_swapped_input.CamoufoxSwappedInputTests"


@engine_neutral
class CamoufoxSwappedInputTests(CamoufoxLiveHarness, unittest.TestCase):
    def opened(self) -> str:
        session = self.session_name()
        self.session_result(session, "tab", "new", self.pages.swapped_input_url)
        self.session_result(session, "wait", "--text", "swap ready")
        return session

    def ref(self, session: str, name: str) -> str:
        result = self.session_result(session, "find", "role", "textbox", "--name", name)
        matches = cast("list[dict[str, object]]", result["matches"])
        self.assertEqual(1, len(matches), result)
        return cast("str", matches[0]["ref"])

    def value(self, session: str, ref: str) -> object:
        return self.session_result(session, "get", "value", ref)["value"]

    def test_typing_into_a_field_replaced_on_focus_types_into_the_replacement(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            typed = self.session_result(
                session, "type", self.ref(session, "Replaced field"), TEXT
            )
            replacement = self.ref(session, "Replacement field")
            self.assertEqual(replacement, typed.get("typed_into"), typed)
            self.assertEqual(TEXT, self.value(session, replacement))

    def test_typing_where_the_combobox_hands_focus_on_types_into_its_field(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            handed = self.ref(session, "Handed field")
            filled = self.session_result(session, "fill", handed, TEXT)
            search = self.ref(session, "Handed search")
            self.assertEqual(search, filled.get("typed_into"), filled)
            self.assertEqual(TEXT, self.value(session, search))
            self.assertEqual("", self.value(session, handed))

    def test_typing_where_focus_moves_to_another_field_or_frame_sends_no_keys(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            for name in ("Leaving field", "Framing field"):
                with self.subTest(name=name):
                    error = self.session_error(
                        session, "type", self.ref(session, name), TEXT
                    )
                    self.assertEqual("invalid_target", error["code"], error)
            for name in ("Unrelated field", "Inner"):
                self.assertEqual("", self.value(session, self.ref(session, name)))


@engine_specific(*FIREFOX_ENGINES, covered_by=SWAPPED_INPUT_TESTS)
class FirefoxSwappedInputRefusalTests(CamoufoxLiveHarness, unittest.TestCase):
    def opened(self) -> str:
        session = self.session_name()
        self.session_result(session, "tab", "new", self.pages.swapped_refusals_url)
        self.session_result(session, "wait", "--text", "refusals ready")
        return session

    def ref(self, session: str, name: str) -> str:
        result = self.session_result(session, "find", "role", "textbox", "--name", name)
        matches = cast("list[dict[str, object]]", result["matches"])
        self.assertEqual(1, len(matches), result)
        return cast("str", matches[0]["ref"])

    def refused(self, session: str, code: str, *command: str) -> None:
        error = self.session_error(session, *command)
        self.assertEqual(code, error["code"], error)
        log = self.session_result(session, "get", "value", self.ref(session, "Key log"))
        self.assertEqual("", log["value"], log)

    def test_a_field_of_another_kind_never_stands_in_for_the_ref(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            for name, text in (
                ("Text to password", TEXT),
                ("Password to text", TEXT),
                ("Date to time", "2026-11-02"),
            ):
                for command in ("type", "fill"):
                    with self.subTest(name=name, command=command):
                        session = self.opened()
                        self.refused(
                            session,
                            "stale_ref",
                            command,
                            self.ref(session, name),
                            text,
                        )

    def test_focus_outside_the_one_popup_the_combobox_names_sends_no_keys(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            for name in ("Wrapped field", "Several field", "Shadow field"):
                with self.subTest(name=name):
                    self.refused(
                        session, "invalid_target", "type", self.ref(session, name), TEXT
                    )

    def test_a_field_that_already_had_focus_before_the_press_takes_no_keys(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            kept = self.ref(session, "Kept field")
            self.refused(
                session, "stale_ref", "type", self.ref(session, "Overlay field"), TEXT
            )
            self.assertEqual(
                "", self.session_result(session, "get", "value", kept)["value"]
            )

    def test_focus_that_moves_on_after_the_press_takes_no_keys(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            self.refused(
                session,
                "invalid_target",
                "type",
                self.ref(session, "Wandering field"),
                TEXT,
            )

    def test_press_toward_a_field_that_took_focus_sends_no_key(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.opened()
            self.refused(
                session, "stale_ref", "press", self.ref(session, "Press field"), "Enter"
            )
