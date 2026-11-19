from __future__ import annotations

import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.live_engines import Platform, engine_neutral, quarantined
from tests.live_support import (
    LiveHarness,
    snapshot_ref,
)

PAGE_SCROLLS = {
    "down": [0, 120],
    "up": [0, -120],
    "right": [120, 0],
    "left": [-120, 0],
}
PERSON_TYPING_TIMEOUT = "100s"
TWO_TYPED_SPANS_SECONDS = 150


@engine_neutral
class LiveActionTests(LiveHarness, unittest.TestCase):
    @quarantined(573, Platform.LINUX)
    @quarantined(529, Platform.DARWIN)
    def test_public_input_commands_on_the_live_browser(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.actions_url)
            self.session_result(session, "wait", "--text", "actions ready")

            def role_ref(role: str, name: str) -> str:
                result = self.session_result(
                    session,
                    "find",
                    "role",
                    role,
                    "--name",
                    name,
                    "--json",
                )
                matches_value = result["matches"]
                self.assertIsInstance(matches_value, list)
                matches = cast("list[object]", matches_value)
                self.assertEqual(1, len(matches))
                self.assertIsInstance(matches[0], dict)
                match = cast("dict[str, object]", matches[0])
                ref = match["ref"]
                self.assertIsInstance(ref, str)
                return cast("str", ref)

            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session, "click", role_ref("button", "Click target")
                ),
            )
            self.session_result(session, "wait", "--text", "clicked")
            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session, "hover", role_ref("button", "Hover target")
                ),
            )
            self.session_result(session, "wait", "--text", "hovered")
            self.assertEqual(
                {"changed": False},
                self.session_result(session, "check", role_ref("checkbox", "Toggle")),
            )
            self.session_result(session, "wait", "--text", "checked")
            self.assertEqual(
                {"changed": False},
                self.session_result(session, "uncheck", role_ref("checkbox", "Toggle")),
            )
            self.session_result(session, "wait", "--text", "unchecked")

            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session,
                    "fill",
                    role_ref("textbox", "Fill input"),
                    "replacement",
                ),
            )
            self.assertEqual(
                {"value": "replacement"},
                self.session_result(
                    session,
                    "get",
                    "value",
                    role_ref("textbox", "Fill input"),
                    "--json",
                ),
            )
            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session,
                    "type",
                    role_ref("textbox", "Type input"),
                    " appended",
                ),
            )
            self.assertEqual(
                {"value": "start appended"},
                self.session_result(
                    session,
                    "get",
                    "value",
                    role_ref("textbox", "Type input"),
                    "--json",
                ),
            )
            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session,
                    "press",
                    role_ref("textbox", "Press input"),
                    "Enter",
                ),
            )
            self.session_result(session, "wait", "--text", "pressed")
            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session,
                    "select",
                    role_ref("combobox", "Choice"),
                    "two",
                ),
            )
            self.session_result(session, "wait", "--text", "selected-two")
            self.assertEqual(
                {"value": "two"},
                self.session_result(
                    session,
                    "get",
                    "value",
                    role_ref("combobox", "Choice"),
                    "--json",
                ),
            )

            pane_ref = role_ref("region", "Scroll pane")
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="element", direction=direction):
                    self.assertEqual(
                        {
                            "changed": True,
                            "scroll": {"direction": direction, "moved": 80},
                        },
                        self.session_result(
                            session,
                            "scroll",
                            pane_ref,
                            direction,
                            "80",
                        ),
                    )
                    self.session_result(session, "wait", "--text", f"pane-{direction}")

            self.assertEqual(
                {"changed": False},
                self.session_result(session, "hover", pane_ref),
            )
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="page", direction=direction):
                    self.assertEqual(
                        {
                            "changed": True,
                            "scrolled": PAGE_SCROLLS[direction],
                            "scroll": {"direction": direction, "moved": 120},
                        },
                        self.session_result(session, "scroll", direction, "120"),
                    )
                    self.session_result(session, "wait", "--text", f"page-{direction}")

            self.assertEqual(
                {"changed": False},
                self.session_result(
                    session,
                    "hover",
                    role_ref("region", "Shadow scroll pane"),
                ),
            )
            for direction in ("down", "up", "right", "left"):
                with self.subTest(scroll="page-shadow", direction=direction):
                    self.assertEqual(
                        {
                            "changed": True,
                            "scrolled": PAGE_SCROLLS[direction],
                            "scroll": {"direction": direction, "moved": 120},
                        },
                        self.session_result(session, "scroll", direction, "120"),
                    )
                    self.session_result(session, "wait", "--text", f"page-{direction}")

            self.session_result(
                session,
                "tab",
                "new",
                self.pages.shadow_route_exhausted_url,
            )
            self.session_result(
                session, "wait", "--text", "shadow route exhaustion ready"
            )
            exhausted = self.session_error(session, "scroll", "down", "120", "--json")
            self.assertEqual("browser_crashed", exhausted["code"])
            self.assertEqual(
                "action failed before visible input started", exhausted["detail"]
            )

            self.session_result(
                session,
                "tab",
                "new",
                self.pages.closed_shadow_route_url,
            )
            self.session_result(
                session, "wait", "--text", "shadow route exhaustion ready"
            )
            hidden_route = self.session_error(
                session, "scroll", "down", "120", "--json"
            )
            self.assertEqual("unknown_outcome", hidden_route["code"])
            self.assertEqual(
                "action outcome is unknown; inspect page state before continuing",
                hidden_route["detail"],
            )

            self.session_result(session, "tab", "new", self.pages.detach_url)
            detached_snapshot = self.session_result(session, "snapshot", "-i", "--json")
            remove_ref = snapshot_ref(
                str(detached_snapshot["content"]), 'button "Remove me"'
            )
            self.pages.release("detach")
            self.session_result(session, "wait", "--text", "changed")
            stale = self.session_error(session, "click", f"@{remove_ref}", "--json")
            self.assertEqual("stale_ref", stale["code"])
            self.assertNotIn("playwright", str(stale).lower())

            self.stop_browser()

    def test_concurrent_type_commands_in_two_sessions_keep_their_own_text(
        self,
    ) -> None:
        texts = {
            "first": ("first-" * 40)[:200],
            "second": ("second-" * 40)[:200],
        }
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            paths = {name: self.session_name(name) for name in texts}
            refs: dict[str, str] = {}
            for name, path in paths.items():
                self.session_result(path, "tab", "new", self.pages.actions_url)
                self.session_result(path, "wait", "--text", "actions ready")
                snapshot = self.session_result(path, "snapshot", "-i")
                refs[name] = snapshot_ref(
                    str(snapshot["content"]), 'textbox "Type input"'
                )

            def timed_type(name: str) -> tuple[float, float]:
                started = time.monotonic()
                self.session_result(
                    paths[name],
                    "type",
                    f"@{refs[name]}",
                    texts[name],
                    "--timeout",
                    PERSON_TYPING_TIMEOUT,
                )
                return started, time.monotonic()

            with ThreadPoolExecutor(max_workers=2) as executor:
                spans = {name: executor.submit(timed_type, name) for name in texts}
                first_span = spans["first"].result(TWO_TYPED_SPANS_SECONDS)
                second_span = spans["second"].result(TWO_TYPED_SPANS_SECONDS)

            for name, path in paths.items():
                self.assertEqual(
                    {"value": f"start{texts[name]}"},
                    self.session_result(
                        path, "get", "value", f"@{refs[name]}", "--json"
                    ),
                )
            self.assertLess(first_span[0], second_span[1])
            self.assertLess(second_span[0], first_span[1])

            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
