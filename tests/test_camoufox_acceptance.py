from __future__ import annotations

import os
import socket
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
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
    def wait_for_popup(self, workspace_path: Path) -> dict[str, object]:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            tabs = self.workspace_result(workspace_path, "tab", "list")["tabs"]
            self.assertIsInstance(tabs, list)
            for tab in cast("list[dict[str, object]]", tabs):
                if tab["url"] == self.pages.popup_target_url:
                    return tab
            time.sleep(0.05)
        self.fail("popup did not enter the workspace tab list")

    def test_agent_navigation_popup_frame_and_bounded_observation_workflow(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            opener = self.workspace_result(
                workspace_path, "tab", "new", self.pages.popup_url
            )
            opener_tab = str(opener["tab_id"])
            self.workspace_result(workspace_path, "wait", "--text", "popup ready")
            opener_snapshot = self.workspace_result(workspace_path, "snapshot", "-i")
            popup_ref = snapshot_ref(
                str(opener_snapshot["content"]), 'button "Open popup"'
            )
            self.workspace_result(workspace_path, "click", f"@{popup_ref}")
            popup = self.wait_for_popup(workspace_path)
            popup_tab = str(popup["tab_id"])

            self.workspace_result(workspace_path, "tab", "select", popup_tab)
            self.assertEqual(
                {"url": self.pages.popup_target_url},
                self.workspace_result(workspace_path, "get", "url"),
            )
            self.assertEqual(
                {"content": "popup target"},
                self.workspace_result(workspace_path, "read"),
            )
            self.workspace_result(workspace_path, "tab", "select", opener_tab)
            listing = self.workspace_result(workspace_path, "tab", "list")
            current = next(
                tab
                for tab in cast("list[dict[str, object]]", listing["tabs"])
                if tab["current"]
            )
            self.assertEqual(opener_tab, current["tab_id"])

            frame_tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.rich_url
            )
            self.workspace_result(workspace_path, "wait", "--text", "frames ready")
            frame_snapshot = self.workspace_result(
                workspace_path,
                "snapshot",
                "-i",
                "--tab",
                str(frame_tab["tab_id"]),
            )
            child_ref = snapshot_ref(
                str(frame_snapshot["content"]), 'button "Child action"'
            )
            self.workspace_result(
                workspace_path,
                "click",
                f"@{child_ref}",
                "--tab",
                str(frame_tab["tab_id"]),
            )
            self.workspace_result(
                workspace_path,
                "wait",
                "--text",
                "child clicked",
                "--tab",
                str(frame_tab["tab_id"]),
            )

            self.workspace_result(workspace_path, "tab", "new", self.pages.bounds_url)
            bounded_read = self.workspace_result(workspace_path, "read")
            self.assertTrue(bounded_read["truncated"])
            self.assertLessEqual(int(bounded_read["returned_bytes"]), 16_384)
            self.assertGreater(
                int(bounded_read["total_bytes"]),
                int(bounded_read["returned_bytes"]),
            )
            self.assertTrue(bounded_read["recovery"])
            full_read = self.workspace_result(workspace_path, "read", "--full")
            self.assertFalse(full_read.get("truncated", False))
            self.assertTrue(str(full_read["content"]).endswith("bounds tail"))

            bounded_snapshot = self.workspace_result(workspace_path, "snapshot")
            self.assertTrue(bounded_snapshot["truncated"])
            full_snapshot = self.workspace_result(workspace_path, "snapshot", "--full")
            self.assertFalse(full_snapshot.get("truncated", False))
            self.assertIn('button "Bounded button 139', full_snapshot["content"])

            bounded_find = self.workspace_result(
                workspace_path, "find", "role", "button"
            )
            self.assertEqual(100, len(bounded_find["matches"]))
            self.assertTrue(bounded_find["has_more"])
            limited_find = self.workspace_result(
                workspace_path, "find", "role", "button", "--limit", "2"
            )
            self.assertEqual(2, len(limited_find["matches"]))
            self.assertTrue(limited_find["has_more"])
            full_find = self.workspace_result(
                workspace_path, "find", "role", "button", "--full"
            )
            self.assertEqual(140, len(full_find["matches"]))

            self.workspace_result(
                workspace_path, "tab", "new", self.pages.hard_bounds_url
            )
            oversized = self.workspace_error(workspace_path, "read", "--full")
            self.assertEqual("output_too_large", oversized["code"])

            self.workspace_result(
                workspace_path, "tab", "new", self.pages.hard_link_bounds_url
            )
            oversized_links = self.workspace_error(
                workspace_path, "find", "role", "link", "--with-url", "--full"
            )
            self.assertEqual("output_too_large", oversized_links["code"])

            self.stop_browser(admin_path)

    def test_dogfood_s5_public_cli_workflow(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            original = self.workspace_result(
                workspace_path, "tab", "new", self.pages.rich_url
            )
            original_tab = str(original["tab_id"])
            self.workspace_result(workspace_path, "wait", "--text", "frames ready")
            email_matches = self.workspace_result(
                workspace_path, "find", "label", "Email"
            )["matches"]
            self.assertEqual(1, len(email_matches))
            email_ref = str(email_matches[0]["ref"])
            self.workspace_result(
                workspace_path, "fill", email_ref, "dogfood@example.test"
            )

            interactive = self.workspace_result(workspace_path, "snapshot", "-i")
            child_ref = snapshot_ref(
                str(interactive["content"]), 'button "Child action"'
            )
            self.workspace_result(workspace_path, "click", f"@{child_ref}")
            self.workspace_result(workspace_path, "wait", "--text", "child clicked")
            clicked_matches = self.workspace_result(
                workspace_path, "find", "text", "child clicked"
            )["matches"]
            self.assertEqual(1, len(clicked_matches))
            self.assertEqual(
                {"content": "child clicked"},
                self.workspace_result(
                    workspace_path, "read", str(clicked_matches[0]["ref"])
                ),
            )

            second = self.workspace_result(
                workspace_path, "tab", "new", self.pages.next_url
            )
            second_tab = str(second["tab_id"])
            self.workspace_result(workspace_path, "tab", "select", original_tab)

            listing = self.workspace_result(workspace_path, "tab", "list")
            tabs = cast("list[dict[str, object]]", listing["tabs"])
            self.assertEqual(
                {original_tab, second_tab},
                {str(tab["tab_id"]) for tab in tabs},
            )
            current = next(tab for tab in tabs if tab["current"])
            self.assertEqual(original_tab, current["tab_id"])
            self.assertEqual(
                {"url": self.pages.rich_url},
                self.workspace_result(workspace_path, "get", "url"),
            )

            final_email_matches = self.workspace_result(
                workspace_path, "find", "label", "Email"
            )["matches"]
            self.assertEqual(1, len(final_email_matches))
            self.assertEqual(
                {"value": "dogfood@example.test"},
                self.workspace_result(
                    workspace_path,
                    "get",
                    "value",
                    str(final_email_matches[0]["ref"]),
                ),
            )

            self.stop_browser(admin_path)

    def test_workspace_isolation_concurrent_input_and_takeover_workflow(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            first_path = self.create_workspace(admin_path, "first.credential")
            second_path = self.create_workspace(admin_path, "second.credential")
            first_credential = first_path.read_text(encoding="utf-8").strip()
            second_credential = second_path.read_text(encoding="utf-8").strip()

            first_tab = str(
                self.workspace_result(
                    first_path,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("first"),
                )["tab_id"]
            )
            second_tab = str(
                self.workspace_result(
                    second_path,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("second"),
                )["tab_id"]
            )
            self.workspace_result(first_path, "wait", "--text", "sequence ready")
            self.workspace_result(second_path, "wait", "--text", "sequence ready")

            foreign_tab = self.workspace_error(
                first_path, "get", "url", "--tab", second_tab
            )
            self.assertEqual("not_found", foreign_tab["code"])
            first_snapshot = self.workspace_result(first_path, "snapshot", "-i")
            first_ref = snapshot_ref(
                str(first_snapshot["content"]), 'button "Record input"'
            )
            foreign_ref = self.workspace_error(second_path, "click", f"@{first_ref}")
            self.assertEqual("not_found", foreign_ref["code"])
            second_snapshot = self.workspace_result(second_path, "snapshot", "-i")
            second_ref = snapshot_ref(
                str(second_snapshot["content"]), 'button "Record input"'
            )

            self.pages.clear_input_events()
            with ThreadPoolExecutor(max_workers=2) as executor:
                first_action = executor.submit(
                    self.workspace_result, first_path, "click", f"@{first_ref}"
                )
                self.assertTrue(self.pages.wait_for_input_event("first:start", 5))
                second_action = executor.submit(
                    self.workspace_result, second_path, "click", f"@{second_ref}"
                )
                self.assertEqual({}, first_action.result(10))
                self.assertEqual({}, second_action.result(10))
            self.assertCountEqual(
                ["first:start", "first:end", "second:start", "second:end"],
                self.pages.input_events(),
            )
            self.workspace_result(first_path, "wait", "--text", "clicks 1")
            self.workspace_result(second_path, "wait", "--text", "clicks 1")

            begun = self.admin_cli(admin_path, "takeover", "begin")
            self.assertEqual(0, begun.returncode, begun.stdout + begun.stderr)
            parked = open_command_request(
                self.root / "broker.sock",
                first_credential,
                request_id="parked-live-snapshot",
                operation="page.snapshot",
                arguments={"tab_id": first_tab, "interactive": True},
                timeout=5,
            )
            stale_action = open_command_request(
                self.root / "broker.sock",
                second_credential,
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

            blocked = self.workspace_error(
                second_path, "scroll", "down", "10", "--tab", second_tab
            )
            self.assertEqual("browser_state_changed", blocked["code"])
            fresh_second = self.workspace_result(
                second_path, "snapshot", "-i", "--tab", second_tab
            )
            fresh_second_ref = snapshot_ref(
                str(fresh_second["content"]), 'button "Record input"'
            )
            self.workspace_result(
                second_path, "click", f"@{fresh_second_ref}", "--tab", second_tab
            )
            self.workspace_result(
                first_path, "click", f"@{parked_ref}", "--tab", first_tab
            )
            self.workspace_result(
                first_path, "wait", "--text", "clicks 2", "--tab", first_tab
            )
            self.workspace_result(
                second_path, "wait", "--text", "clicks 2", "--tab", second_tab
            )

            self.stop_browser(admin_path)

    def test_disconnected_action_is_completed_once_and_never_replayed(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)
            credential = workspace_path.read_text(encoding="utf-8").strip()
            tab_id = str(
                self.workspace_result(
                    workspace_path,
                    "tab",
                    "new",
                    self.pages.input_sequence_url("disconnect"),
                )["tab_id"]
            )
            self.workspace_result(workspace_path, "wait", "--text", "sequence ready")
            snapshot = self.workspace_result(workspace_path, "snapshot", "-i")
            button_ref = snapshot_ref(str(snapshot["content"]), 'button "Record input"')
            arguments = {"tab_id": tab_id, "ref": f"@{button_ref}"}

            self.pages.clear_input_events()
            disconnected = open_command_request(
                self.root / "broker.sock",
                credential,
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
                credential,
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
                {"content": "sequence ready\nRecord input\nclicks 1"},
                self.workspace_result(workspace_path, "read", "--tab", tab_id),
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
            workspace_path = self.create_workspace(admin_path)
            tab_id = str(self.workspace_result(workspace_path, "tab", "new")["tab_id"])

            for url, expected_text in (
                (self.pages.index_url, "index"),
                (self.pages.next_url, "next"),
                (self.pages.index_url, "index"),
            ):
                self.workspace_result(workspace_path, "open", url)
                self.assertEqual(
                    {"url": url}, self.workspace_result(workspace_path, "get", "url")
                )
                self.assertIn(
                    expected_text,
                    str(self.workspace_result(workspace_path, "read")["content"]),
                )

            self.workspace_result(workspace_path, "tab", "close", tab_id)
            tabs = self.workspace_result(workspace_path, "tab", "list")["tabs"]
            self.assertIsInstance(tabs, list)
            self.assertEqual(1, len(tabs))
            current = cast("list[dict[str, object]]", tabs)[0]
            self.assertTrue(current["current"])
            self.assertEqual("about:blank", current["url"])
            self.workspace_result(workspace_path, "open", self.pages.next_url)
            self.assertEqual(
                "next",
                self.workspace_result(workspace_path, "read")["content"],
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
