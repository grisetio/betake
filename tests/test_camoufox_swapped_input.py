from __future__ import annotations

import unittest
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.live_engines import engine_neutral

TEXT = "Psychiatre"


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
