from __future__ import annotations

import json
import os
import re
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox observation tests",
)
class CamoufoxObservationEdgeCaseTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_observation_edge_cases_over_the_pinned_camoufox_core(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.delayed_url
            )
            self.assertEqual(
                "tab", str(tab["tab_id"])[:3], "the first tab must be created"
            )
            self.assertEqual(
                {}, self.workspace_result(workspace_path, "wait", "--text", "after")
            )
            delayed_read = self.workspace_result(workspace_path, "read")
            self.assertEqual({"content": "after"}, delayed_read)

            self.workspace_result(workspace_path, "tab", "new", self.pages.detach_url)
            detach_snapshot = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            remove_ref = snapshot_ref(
                str(detach_snapshot["content"]), 'button "Remove me"'
            )
            hide_ref = snapshot_ref(str(detach_snapshot["content"]), 'button "Hide me"')
            self.workspace_result(workspace_path, "wait", "--text", "changed")
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "wait", f"@{hide_ref}", "--state", "hidden"
                ),
            )
            detached = self.workspace_error(
                workspace_path, "read", f"@{remove_ref}", "--json"
            )
            self.assertEqual("stale_ref", detached["code"])
            self.assertNotIn("playwright", str(detached).lower())

            self.workspace_result(
                workspace_path, "tab", "new", self.pages.frame_order_url
            )
            self.workspace_result(workspace_path, "wait", "--text", "Child link")
            ordered = self.workspace_result(
                workspace_path, "find", "role", "link", "--limit", "2", "--json"
            )
            self.assertEqual(
                ["Before", "Child link"],
                [match["name"] for match in ordered["matches"]],
            )
            self.assertTrue(ordered["has_more"])

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.rich_url
            )
            rich_tab = str(tab["tab_id"])
            rich_header = f'[tab={rich_tab} url="{self.pages.rich_url}"]'
            self.workspace_result(
                workspace_path, "wait", "--text", "frames ready", "--json"
            )
            text_matches = self.workspace_result(
                workspace_path, "find", "text", "frames ready", "--json"
            )["matches"]
            self.assertEqual(1, len(text_matches))
            self.assertEqual("generic", text_matches[0]["role"])
            self.assertIsNone(text_matches[0]["name"])
            self.assertEqual(
                {"content": "frames ready"},
                self.workspace_result(
                    workspace_path, "read", str(text_matches[0]["ref"]), "--json"
                ),
            )
            links_without_urls = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            self.assertTrue(links_without_urls["matches"])
            self.assertTrue(
                all("url" not in match for match in links_without_urls["matches"])
            )
            snapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            snapshot_ref(str(snapshot["content"]), 'button "Save"')
            self.workspace_result(workspace_path, "read", "--json")
            find = self.workspace_result(
                workspace_path, "find", "role", "button", "--json"
            )
            self.assertEqual(2, len(find["matches"]))
            resnapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            save_ref = snapshot_ref(str(resnapshot["content"]), 'button "Save"')
            scoped = self.workspace_result(
                workspace_path, "snapshot", f"@{save_ref}", "--json"
            )
            self.assertTrue(
                scoped["content"].startswith(f'{rich_header}\n- button "Save" [ref='),
                scoped["content"],
            )

            interactive = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            password_ref = snapshot_ref(
                str(interactive["content"]), 'textbox "Password"'
            )
            sensitive = self.workspace_error(
                workspace_path, "get", "value", f"@{password_ref}", "--json"
            )
            self.assertEqual("sensitive_input", sensitive["code"])
            labeled = self.workspace_result(
                workspace_path, "find", "label", "Password", "--json"
            )
            self.assertEqual(1, len(labeled["matches"]))
            for observed in (snapshot, resnapshot, interactive, find, labeled):
                self.assertNotIn("seeded-secret", json.dumps(observed))

            self.workspace_result(workspace_path, "open", self.pages.next_url)
            error = self.workspace_error(
                workspace_path, "snapshot", f"@{save_ref}", "--json"
            )
            self.assertEqual("stale_ref", error["code"])

            url_tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.url_links_url
            )
            self.workspace_result(
                workspace_path,
                "wait",
                "--text",
                "Frame relative",
                "--tab",
                str(url_tab["tab_id"]),
            )
            projected = self.workspace_result(
                workspace_path,
                "find",
                "role",
                "link",
                "--with-url",
                "--tab",
                str(url_tab["tab_id"]),
            )
            self.assertEqual(
                [
                    ("Top relative", self.pages.next_url),
                    ("No destination", None),
                    ("Frame relative", self.pages.frame_target_url),
                ],
                [(match["name"], match["url"]) for match in projected["matches"]],
            )

            replacement_tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.replacement_url
            )
            replacement_tab_id = str(replacement_tab["tab_id"])
            before = self.workspace_result(
                workspace_path,
                "find",
                "role",
                "link",
                "--with-url",
                "--tab",
                replacement_tab_id,
            )
            self.assertEqual(self.pages.before_target_url, before["matches"][0]["url"])
            before_ref = str(before["matches"][0]["ref"])
            self.workspace_result(
                workspace_path,
                "wait",
                "--text",
                "after replacement",
                "--tab",
                replacement_tab_id,
            )
            after = self.workspace_result(
                workspace_path,
                "find",
                "role",
                "link",
                "--with-url",
                "--tab",
                replacement_tab_id,
            )
            self.assertEqual(self.pages.after_target_url, after["matches"][0]["url"])
            replaced_ref = self.workspace_error(
                workspace_path,
                "read",
                before_ref,
                "--tab",
                replacement_tab_id,
            )
            self.assertEqual("stale_ref", replaced_ref["code"])

            self.stop_browser(admin_path)

    def test_repeated_observation_without_dom_mutation_is_stable(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)
            self.workspace_result(workspace_path, "tab", "new", self.pages.rich_url)
            self.workspace_result(workspace_path, "wait", "--text", "frames ready")
            self.assertTrue(
                self.pages.wait_for_mutation_event("observer-ready", 5),
                "fixture observer did not report readiness",
            )
            self.assertEqual(["observer-ready"], self.pages.mutation_events())
            self.pages.clear_mutation_events()

            first_snapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            first_find = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            first_read = self.workspace_result(workspace_path, "read", "--json")
            second_snapshot = self.workspace_result(
                workspace_path, "snapshot", "--json"
            )
            second_find = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            second_read = self.workspace_result(workspace_path, "read", "--json")

            def without_refs(content: object) -> str:
                return re.sub(r" \[ref=e\d+\]", "", str(content))

            self.assertEqual(
                without_refs(first_snapshot["content"]),
                without_refs(second_snapshot["content"]),
            )
            self.assertEqual(
                [(match["role"], match.get("name")) for match in first_find["matches"]],
                [
                    (match["role"], match.get("name"))
                    for match in second_find["matches"]
                ],
            )
            self.assertEqual(first_read, second_read)
            self.assertEqual([], self.pages.mutation_events())

            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
