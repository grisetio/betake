from __future__ import annotations

import os
import re
import socket
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from typing import cast

from tests.broker_test_support import (
    RunningBroker,
    open_command_request,
    receive_message,
    seed_credential_file,
)
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox acceptance tests",
)
class CamoufoxAcceptanceTests(CamoufoxLiveHarness, unittest.TestCase):
    def wait_for_popup(self, session: str) -> dict[str, object]:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            tabs = self.session_result(session, "tab", "list")["tabs"]
            self.assertIsInstance(tabs, list)
            for tab in cast("list[dict[str, object]]", tabs):
                if tab["url"] == self.pages.popup_target_url:
                    return tab
            time.sleep(0.05)
        self.fail("popup did not enter the session tab list")

    def test_agent_navigation_popup_frame_and_bounded_observation_workflow(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            opener = self.session_result(session, "tab", "new", self.pages.popup_url)
            opener_tab = str(opener["tab_id"])
            self.session_result(session, "wait", "--text", "popup ready")
            opener_snapshot = self.session_result(session, "snapshot", "-i")
            popup_ref = snapshot_ref(
                str(opener_snapshot["content"]), 'button "Open popup"'
            )
            self.session_result(session, "click", f"@{popup_ref}")
            popup = self.wait_for_popup(session)
            popup_tab = str(popup["tab_id"])

            self.session_result(session, "tab", "select", popup_tab)
            self.assertEqual(
                {"url": self.pages.popup_target_url},
                self.session_result(session, "get", "url"),
            )
            self.assertEqual(
                {"content": "popup target"},
                self.session_result(session, "read"),
            )
            self.session_result(session, "tab", "select", opener_tab)
            listing = self.session_result(session, "tab", "list")
            current = next(
                tab
                for tab in cast("list[dict[str, object]]", listing["tabs"])
                if tab["current"]
            )
            self.assertEqual(opener_tab, current["tab_id"])

            frame_tab = self.session_result(session, "tab", "new", self.pages.rich_url)
            self.session_result(session, "wait", "--text", "frames ready")
            frame_snapshot = self.session_result(
                session,
                "snapshot",
                "-i",
                "--tab",
                str(frame_tab["tab_id"]),
            )
            child_ref = snapshot_ref(
                str(frame_snapshot["content"]), 'button "Child action"'
            )
            self.session_result(
                session,
                "click",
                f"@{child_ref}",
                "--tab",
                str(frame_tab["tab_id"]),
            )
            self.session_result(
                session,
                "wait",
                "--text",
                "child clicked",
                "--tab",
                str(frame_tab["tab_id"]),
            )

            self.session_result(session, "tab", "new", self.pages.bounds_url)
            bounded_read = self.session_result(session, "read")
            self.assertTrue(bounded_read["truncated"])
            self.assertLessEqual(cast("int", bounded_read["returned_bytes"]), 16_384)
            self.assertGreater(
                cast("int", bounded_read["total_bytes"]),
                cast("int", bounded_read["returned_bytes"]),
            )
            self.assertTrue(bounded_read["recovery"])
            full_read = self.session_result(session, "read", "--full")
            self.assertFalse(full_read.get("truncated", False))
            self.assertIn("bounds tail", str(full_read["content"]))
            self.assertIn("40 more controls unmarked", str(full_read["content"]))

            bounded_snapshot = self.session_result(session, "snapshot")
            self.assertTrue(bounded_snapshot["truncated"])
            full_snapshot = self.session_result(session, "snapshot", "--full")
            self.assertFalse(full_snapshot.get("truncated", False))
            self.assertIn(
                'button "Bounded button 139', cast("str", full_snapshot["content"])
            )

            bounded_find = self.session_result(session, "find", "role", "button")
            self.assertEqual(100, len(cast("list[object]", bounded_find["matches"])))
            self.assertTrue(bounded_find["has_more"])
            limited_find = self.session_result(
                session, "find", "role", "button", "--limit", "2"
            )
            self.assertEqual(2, len(cast("list[object]", limited_find["matches"])))
            self.assertTrue(limited_find["has_more"])
            full_find = self.session_result(session, "find", "role", "button", "--full")
            self.assertEqual(140, len(cast("list[object]", full_find["matches"])))

            self.session_result(session, "tab", "new", self.pages.hard_bounds_url)
            oversized = self.session_error(session, "read", "--full")
            self.assertEqual("output_too_large", oversized["code"])

            self.session_result(session, "tab", "new", self.pages.hard_link_bounds_url)
            oversized_links = self.session_error(
                session, "find", "role", "link", "--with-url", "--full"
            )
            self.assertEqual("output_too_large", oversized_links["code"])

            self.stop_browser(admin_path)

    def test_dogfood_s5_public_cli_workflow(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()

            original = self.session_result(session, "tab", "new", self.pages.rich_url)
            original_tab = str(original["tab_id"])
            self.session_result(session, "wait", "--text", "frames ready")
            email_matches = cast(
                "list[dict[str, object]]",
                self.session_result(session, "find", "label", "Email")["matches"],
            )
            self.assertEqual(1, len(email_matches))
            email_ref = str(email_matches[0]["ref"])
            self.session_result(session, "fill", email_ref, "dogfood@example.test")

            interactive = self.session_result(session, "snapshot", "-i")
            child_ref = snapshot_ref(
                str(interactive["content"]), 'button "Child action"'
            )
            self.session_result(session, "click", f"@{child_ref}")
            self.session_result(session, "wait", "--text", "child clicked")
            clicked_matches = cast(
                "list[dict[str, object]]",
                self.session_result(session, "find", "text", "child clicked")[
                    "matches"
                ],
            )
            self.assertEqual(1, len(clicked_matches))
            self.assertEqual("child clicked", clicked_matches[0]["text"])
            self.assertEqual(
                {"content": "child clicked"},
                self.session_result(session, "read", str(clicked_matches[0]["ref"])),
            )

            second = self.session_result(session, "tab", "new", self.pages.next_url)
            second_tab = str(second["tab_id"])
            self.session_result(session, "tab", "select", original_tab)

            listing = self.session_result(session, "tab", "list")
            tabs = cast("list[dict[str, object]]", listing["tabs"])
            self.assertEqual(
                {original_tab, second_tab},
                {str(tab["tab_id"]) for tab in tabs},
            )
            current = next(tab for tab in tabs if tab["current"])
            self.assertEqual(original_tab, current["tab_id"])
            self.assertEqual(
                {"url": self.pages.rich_url},
                self.session_result(session, "get", "url"),
            )

            final_email_matches = cast(
                "list[dict[str, object]]",
                self.session_result(session, "find", "label", "Email")["matches"],
            )
            self.assertEqual(1, len(final_email_matches))
            self.assertEqual(
                {"value": "dogfood@example.test"},
                self.session_result(
                    session,
                    "get",
                    "value",
                    str(final_email_matches[0]["ref"]),
                ),
            )

            self.stop_browser(admin_path)

    def test_session_isolation_concurrent_input_and_takeover_workflow(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            first_session = self.session_name("first")
            second_session = self.session_name("second")

            first_tab = str(
                self.session_result(
                    first_session,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("first"),
                )["tab_id"]
            )
            second_tab = str(
                self.session_result(
                    second_session,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("second"),
                )["tab_id"]
            )
            self.session_result(first_session, "wait", "--text", "sequence ready")
            self.session_result(second_session, "wait", "--text", "sequence ready")

            foreign_tab = self.session_error(
                first_session, "get", "url", "--tab", second_tab
            )
            self.assertEqual("not_found", foreign_tab["code"])
            first_snapshot = self.session_result(first_session, "snapshot", "-i")
            first_ref = snapshot_ref(
                str(first_snapshot["content"]), 'button "Record input"'
            )
            foreign_ref = self.session_error(second_session, "click", f"@{first_ref}")
            self.assertEqual("not_found", foreign_ref["code"])
            second_snapshot = self.session_result(second_session, "snapshot", "-i")
            second_ref = snapshot_ref(
                str(second_snapshot["content"]), 'button "Record input"'
            )

            self.pages.clear_input_events()
            with ThreadPoolExecutor(max_workers=2) as executor:
                first_action = executor.submit(
                    self.session_result, first_session, "click", f"@{first_ref}"
                )
                self.assertTrue(self.pages.wait_for_input_event("first:start", 5))
                second_action = executor.submit(
                    self.session_result, second_session, "click", f"@{second_ref}"
                )
                self.assertEqual({"changed": False}, first_action.result(10))
                self.assertEqual({"changed": False}, second_action.result(10))
            self.assertCountEqual(
                ["first:start", "first:end", "second:start", "second:end"],
                self.pages.input_events(),
            )
            self.session_result(first_session, "wait", "--text", "clicks 1")
            self.session_result(second_session, "wait", "--text", "clicks 1")

            begun = self.admin_cli(admin_path, "takeover", "begin")
            self.assertEqual(0, begun.returncode, begun.stdout + begun.stderr)
            parked = open_command_request(
                self.root / "broker.sock",
                session=first_session,
                request_id="parked-live-snapshot",
                operation="page.snapshot",
                arguments={"tab_id": first_tab, "interactive": True},
                timeout=5,
            )
            stale_action = open_command_request(
                self.root / "broker.sock",
                session=second_session,
                request_id="stale-live-action",
                operation="page.click",
                arguments={"tab_id": second_tab, "ref": f"@{second_ref}"},
                timeout=5,
            )
            with parked, stale_action:
                self.assertEqual("accepted", receive_message(parked)["type"])
                self.assertEqual("accepted", receive_message(stale_action)["type"])
                parked.settimeout(0.2)
                with self.assertRaises(socket.timeout):
                    receive_message(parked)
                parked.settimeout(5)

                released = self.admin_cli(admin_path, "takeover", "release")
                self.assertEqual(
                    0, released.returncode, released.stdout + released.stderr
                )
                parked_terminal = receive_message(parked)
                stale_terminal = receive_message(stale_action)

            self.assertEqual("succeeded", parked_terminal["status"])
            parked_result = cast("dict[str, object]", parked_terminal["result"])
            parked_ref = snapshot_ref(
                str(parked_result["content"]), 'button "Record input"'
            )
            self.assertEqual("failed", stale_terminal["status"])
            stale_error = cast("dict[str, object]", stale_terminal["error"])
            self.assertEqual("browser_state_changed", stale_error["code"])

            blocked = self.session_error(
                second_session, "scroll", "down", "10", "--tab", second_tab
            )
            self.assertEqual("browser_state_changed", blocked["code"])
            fresh_second = self.session_result(
                second_session, "snapshot", "-i", "--tab", second_tab
            )
            fresh_second_ref = snapshot_ref(
                str(fresh_second["content"]), 'button "Record input"'
            )
            self.session_result(
                second_session, "click", f"@{fresh_second_ref}", "--tab", second_tab
            )
            self.session_result(
                first_session, "click", f"@{parked_ref}", "--tab", first_tab
            )
            self.session_result(
                first_session, "wait", "--text", "clicks 2", "--tab", first_tab
            )
            self.session_result(
                second_session, "wait", "--text", "clicks 2", "--tab", second_tab
            )

            self.stop_browser(admin_path)

    def test_disconnected_action_is_completed_once_and_never_replayed(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            tab_id = str(
                self.session_result(
                    session,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("disconnect"),
                )["tab_id"]
            )
            self.session_result(session, "wait", "--text", "sequence ready")
            snapshot = self.session_result(session, "snapshot", "-i")
            button_ref = snapshot_ref(str(snapshot["content"]), 'button "Record input"')
            arguments = {"tab_id": tab_id, "ref": f"@{button_ref}"}

            self.pages.clear_input_events()
            disconnected = open_command_request(
                self.root / "broker.sock",
                session=session,
                request_id="disconnect-after-live-input",
                operation="page.click",
                arguments=arguments,
                timeout=5,
            )
            self.assertEqual("accepted", receive_message(disconnected)["type"])
            self.assertTrue(
                self.pages.wait_for_input_event("disconnect:start", 5),
                "the client must disconnect only after visible input started",
            )
            disconnected.close()

            with open_command_request(
                self.root / "broker.sock",
                session=session,
                request_id="disconnect-after-live-input",
                operation="page.click",
                arguments=arguments,
                timeout=5,
            ) as repeated:
                self.assertEqual("accepted", receive_message(repeated)["type"])
                terminal = receive_message(repeated)
            self.assertEqual("succeeded", terminal["status"])
            self.assertTrue(self.pages.wait_for_input_event("disconnect:end", 5))
            self.assertEqual(
                ["disconnect:start", "disconnect:end"], self.pages.input_events()
            )
            self.assertEqual(
                "sequence ready\nRecord input\nclicks 1",
                re.sub(
                    r" \[@e\d+\]",
                    "",
                    str(
                        self.session_result(session, "read", "--tab", tab_id)["content"]
                    ),
                ),
            )

            self.stop_browser(admin_path)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox acceptance tests",
)
class CamoufoxDisabledAddonsTests(CamoufoxLiveHarness, unittest.TestCase):
    disable_addons = True

    def test_disabled_addons_allow_repeated_local_navigation_and_tab_closure(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            tab_id = str(self.session_result(session, "tab", "new")["tab_id"])

            for url, expected_text in (
                (self.pages.index_url, "index"),
                (self.pages.next_url, "next"),
                (self.pages.index_url, "index"),
            ):
                self.session_result(session, "open", url)
                self.assertEqual(
                    {"url": url}, self.session_result(session, "get", "url")
                )
                self.assertIn(
                    expected_text,
                    str(self.session_result(session, "read")["content"]),
                )

            self.session_result(session, "tab", "close", tab_id)
            tabs = self.session_result(session, "tab", "list")["tabs"]
            self.assertIsInstance(tabs, list)
            self.assertEqual(1, len(cast("list[object]", tabs)))
            current = cast("list[dict[str, object]]", tabs)[0]
            self.assertTrue(current["current"])
            self.assertEqual("about:blank", current["url"])
            self.session_result(session, "open", self.pages.next_url)
            self.assertEqual(
                "next",
                self.session_result(session, "read")["content"],
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
