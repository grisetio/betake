from __future__ import annotations

import json
import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox smoke test",
)
class CamoufoxSmokeTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.identity_path = self.profile_dir / "identity.json"

    def test_public_command_surface_over_the_pinned_camoufox_core(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("stopped", status["result"]["browser_state"])

            self.start_browser(admin_path)
            self.assertTrue(
                self.identity_path.exists(), "setup must persist the identity"
            )
            identity_before = self.identity_path.read_bytes()

            workspace_path = self.create_workspace(admin_path)

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.index_url
            )
            tab_id = tab["tab_id"]
            self.assertTrue(str(tab_id).startswith("tab-"))
            self.workspace_result(workspace_path, "wait", "--text", "child frame")

            rendered = self.workspace_result(workspace_path, "read")
            self.assertEqual(
                "index\nbefore frame\n[frame 1]\nchild frame\n[/frame 1]\n"
                "after frame\nnext",
                rendered["content"],
            )

            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.index_url, url["url"])
            title = self.workspace_result(workspace_path, "get", "title")
            self.assertEqual("Fixture Index", title["title"])

            self.workspace_result(workspace_path, "open", self.pages.next_url)
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.next_url, url["url"])

            self.workspace_result(workspace_path, "back")
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.index_url, url["url"])

            self.workspace_result(workspace_path, "forward")
            url = self.workspace_result(workspace_path, "get", "url")
            self.assertEqual(self.pages.next_url, url["url"])

            self.workspace_result(workspace_path, "reload")
            title = self.workspace_result(workspace_path, "get", "title")
            self.assertEqual("Fixture Next", title["title"])

            listing = self.workspace_result(workspace_path, "tab", "list")
            self.assertTrue(listing["tabs"])

            self.workspace_result(workspace_path, "tab", "close", str(tab_id))
            self.workspace_result(workspace_path, "open", self.pages.profile_state_url)
            self.workspace_result(
                workspace_path, "wait", "--text", "profile state seeded"
            )

            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("running", status["result"]["browser_state"])

            self.stop_browser(admin_path)
            status = json.loads(self.admin_cli(admin_path, "status").stdout)
            self.assertEqual("stopped", status["result"]["browser_state"])

            self.start_browser(admin_path)
            self.assertEqual(
                identity_before,
                self.identity_path.read_bytes(),
                "restart must reuse the persisted identity",
            )
            self.workspace_result(workspace_path, "open", self.pages.profile_state_url)
            self.workspace_result(
                workspace_path, "wait", "--text", "profile state restored"
            )

            self.stop_browser(admin_path)

    def test_public_observations_over_the_pinned_camoufox_core(self) -> None:

        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            workspace_path = self.create_workspace(admin_path)

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.rich_url
            )
            rich_tab = str(tab["tab_id"])
            rich_header = f'[tab={rich_tab} url="{self.pages.rich_url}"]'

            self.workspace_result(
                workspace_path, "wait", "--text", "frames ready", "--json"
            )

            read = self.workspace_result(workspace_path, "read")
            self.assertEqual(
                "frames ready\nDocs\n\nHome\nFixture Controls\nEmail\n"
                "Password\nSave\nfirst item\nsecond item\nProfile body text\n"
                "R1C1\n[frame 1]\nChild action\nChild link\n[/frame 1]\n"
                "[frame 2 unavailable]\n",
                read["content"],
            )

            snapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            self.assertEqual(
                "\n".join(  # noqa: FLY002 - line list mirrors snapshot structure
                    [
                        rich_header,
                        "- document",
                        "  - generic",
                        '    - text "frames ready"',
                        "  - navigation",
                        "    - paragraph",
                        '      - link "Docs" [ref=e1]',
                        "    - paragraph",
                        '      - link "Home" [ref=e2]',
                        '  - heading "Fixture Controls" [ref=e3] [level=1]',
                        "  - generic",
                        '    - text "Email"',
                        '    - textbox "Email" [ref=e4]',
                        "  - generic",
                        '    - text "Password"',
                        '    - textbox "Password" [ref=e5]',
                        '  - button "Save" [ref=e6]',
                        "  - list",
                        "    - listitem",
                        '      - text "first item"',
                        "    - listitem",
                        '      - text "second item"',
                        '  - article "Profile" [ref=e7]',
                        "    - paragraph",
                        '      - text "Profile body text"',
                        "  - table",
                        "    - rowgroup",
                        "      - row",
                        '        - cell "R1C1" [ref=e8]',
                        "  [frame 1]",
                        '    - button "Child action" [ref=e9]',
                        "    - paragraph",
                        '      - link "Child link" [ref=e10]',
                        "  [/frame 1]",
                        "  [frame 2]",
                        "    [frame 3]",
                        "    [/frame 3]",
                        "  [/frame 2]",
                    ]
                ),
                snapshot["content"],
            )
            self.assertNotIn("truncated", snapshot)

            interactive = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            self.assertEqual(
                "\n".join(  # noqa: FLY002 - line list mirrors snapshot structure
                    [
                        rich_header,
                        '- link "Docs" [ref=e11]',
                        '- link "Home" [ref=e12]',
                        '- heading "Fixture Controls" [ref=e13] [level=1]',
                        '- textbox "Email" [ref=e14]',
                        '- textbox "Password" [ref=e15]',
                        '- button "Save" [ref=e16]',
                        '- article "Profile" [ref=e17]',
                        '- cell "R1C1" [ref=e18]',
                        "[frame 1]",
                        '  - button "Child action" [ref=e19]',
                        '  - link "Child link" [ref=e20]',
                        "[/frame 1]",
                        "[frame 2]",
                        "  [frame 3]",
                        "  [/frame 3]",
                        "[/frame 2]",
                    ]
                ),
                interactive["content"],
            )

            self.assertEqual(
                {}, self.workspace_result(workspace_path, "wait", "@e16", "--json")
            )
            error = self.workspace_error(
                workspace_path,
                "wait",
                "@e16",
                "--state",
                "hidden",
                "--timeout",
                "100ms",
            )
            self.assertEqual("wait_timeout", error["code"])

            self.assertEqual(
                {"value": "seeded@example.test"},
                self.workspace_result(workspace_path, "get", "value", "@e14", "--json"),
            )
            self.assertEqual(
                {"value": "text"},
                self.workspace_result(
                    workspace_path, "get", "attribute", "@e14", "type", "--json"
                ),
            )
            self.assertEqual(
                "not_found",
                self.workspace_error(
                    workspace_path, "get", "attribute", "@e14", "data-missing"
                )["code"],
            )
            self.assertEqual(
                {"content": "Save"},
                self.workspace_result(workspace_path, "get", "text", "@e16", "--json"),
            )

            sensitive = self.workspace_error(
                workspace_path, "get", "value", "@e15", "--json"
            )
            self.assertEqual("sensitive_input", sensitive["code"])

            scoped = self.workspace_result(workspace_path, "snapshot", "@e16", "--json")
            self.assertEqual(
                f'{rich_header}\n- button "Save" [ref=e21]',
                scoped["content"],
            )

            links = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            self.assertEqual(
                [
                    {"ref": "@e22", "role": "link", "name": "Docs"},
                    {"ref": "@e23", "role": "link", "name": "Home"},
                    {"ref": "@e24", "role": "link", "name": "Child link"},
                ],
                links["matches"],
            )
            self.assertEqual(
                {"content": "Docs"},
                self.workspace_result(workspace_path, "read", "@e22", "--json"),
            )
            buttons = self.workspace_result(
                workspace_path, "find", "role", "button", "--name", "Save", "--json"
            )
            self.assertEqual(
                [{"ref": "@e25", "role": "button", "name": "Save"}],
                buttons["matches"],
            )
            labeled = self.workspace_result(
                workspace_path, "find", "label", "Email", "--json"
            )
            self.assertEqual(
                [{"ref": "@e26", "role": "textbox", "name": "Email"}],
                labeled["matches"],
            )
            items = self.workspace_result(
                workspace_path, "find", "text", "first item", "--json"
            )
            self.assertEqual(
                [{"ref": "@e27", "role": "listitem", "name": None}],
                items["matches"],
            )
            self.assertEqual(
                {"content": "first item"},
                self.workspace_result(workspace_path, "read", "@e27", "--json"),
            )

            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "wait", "--url", "*rich.html", "--json"
                ),
            )
            self.assertEqual(
                "wait_timeout",
                self.workspace_error(
                    workspace_path,
                    "wait",
                    "--url",
                    "*no-such-path*",
                    "--timeout",
                    "100ms",
                )["code"],
            )
            self.assertEqual(
                {},
                self.workspace_result(
                    workspace_path, "wait", "--text", "Fixture Controls"
                ),
            )
            self.assertEqual(
                "wait_timeout",
                self.workspace_error(
                    workspace_path,
                    "wait",
                    "--text",
                    "never-appears",
                    "--timeout",
                    "100ms",
                )["code"],
            )

            self.workspace_result(workspace_path, "open", self.pages.next_url)
            self.assertEqual(
                "stale_ref",
                self.workspace_error(workspace_path, "read", "@e27", "--json")["code"],
            )

            tab = self.workspace_result(
                workspace_path, "tab", "new", self.pages.markers_url
            )
            markers_tab = str(tab["tab_id"])
            markers_header = f'[tab={markers_tab} url="{self.pages.markers_url}"]'
            before = self.workspace_result(workspace_path, "read", "--json")
            self.assertEqual({"content": "Marker Check\nstable"}, before)
            markers_snapshot = self.workspace_result(
                workspace_path, "snapshot", "--json"
            )
            self.assertEqual(
                "\n".join(  # noqa: FLY002 - line list mirrors snapshot structure
                    [
                        markers_header,
                        "- document",
                        '  - heading "Marker Check" [ref=e28] [level=1]',
                        "  - list",
                        "    - listitem",
                        '      - text "stable"',
                    ]
                ),
                markers_snapshot["content"],
            )
            markers_interactive = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            self.assertEqual(
                f'{markers_header}\n- heading "Marker Check" [ref=e29] [level=1]',
                markers_interactive["content"],
            )
            found = self.workspace_result(
                workspace_path, "find", "text", "stable", "--json"
            )
            self.assertEqual(
                [{"ref": "@e30", "role": "listitem", "name": None}],
                found["matches"],
            )
            by_role = self.workspace_result(
                workspace_path, "find", "role", "heading", "--name", "marker check"
            )
            self.assertEqual(
                [{"ref": "@e31", "role": "heading", "name": "Marker Check"}],
                by_role["matches"],
            )
            absent = self.workspace_result(
                workspace_path, "find", "text", "absent-text", "--json"
            )
            self.assertEqual([], absent["matches"])
            self.assertEqual(
                before, self.workspace_result(workspace_path, "read", "--json")
            )

            self.assertNotIn(
                "seeded-secret",
                json.dumps([snapshot, interactive, scoped, links, buttons, labeled]),
            )

            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
