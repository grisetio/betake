"""Opt-in live test for the pinned Camoufox driver (issues #35 and #36).

This test launches a real headed persistent Camoufox context through the
public broker and CLI contract. It is skipped unless ``LIVE_WEB_CAMOUFOX_SMOKE``
is set to ``1`` so ordinary test runs stay browser-free.

Prerequisites:

- the pinned optional extra is installed: ``devenv shell -- uv sync --extra camoufox``
- fetch the pinned browser build with
  ``devenv shell -- uv run camoufox fetch official/152.0.4-beta.30``
- set ``LIVE_WEB_CAMOUFOX_BROWSER_DIR`` to ``uv run camoufox path``

Example:

    LIVE_WEB_CAMOUFOX_SMOKE=1 devenv shell -- uv run python -m unittest tests.test_camoufox_smoke
"""

from __future__ import annotations

import json
import os
import unittest
from pathlib import Path

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    BROWSER_TIMEOUT,
    SMOKE_ENV,
    CamoufoxLiveHarness,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox smoke test",
)
class CamoufoxSmokeTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.identity_path = self.profile_dir / "identity.json"

    def start_browser(self, admin_path: Path) -> None:
        completed = self.admin_cli(
            admin_path, "browser", "start", "--timeout", BROWSER_TIMEOUT
        )
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        self.assertEqual("succeeded", json.loads(completed.stdout)["status"])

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

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)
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

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)

    def test_public_observations_over_the_pinned_camoufox_core(self) -> None:
        """Exercise every issue #36 observation through the public CLI."""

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

            # The fixture flips its status text in the page load event, which
            # fires only after both child frames have committed, so every
            # later observation sees a settled document.
            self.workspace_result(
                workspace_path, "wait", "--text", "frames ready", "--json"
            )

            # Rendered reads return normalized text with attached and
            # unreadable child frames in document order.
            read = self.workspace_result(workspace_path, "read")
            self.assertEqual(
                "frames ready\nDocs\n\nHome\nFixture Controls\nEmail\n"
                "Password\nSave\nfirst item\nsecond item\nProfile body text\n"
                "R1C1\n[frame 1]\nChild action\nChild link\n[/frame 1]\n"
                "[frame 2 unavailable]\n",
                read["content"],
            )

            # Full snapshots render the engine's own accessibility tree:
            # container roles stay visible, one text runs become text nodes,
            # and list items are unnamed, so they carry no public refs.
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

            # Interactive snapshots keep interactive nodes and frames only.
            interactive = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            self.assertEqual(
                "\n".join(  # noqa: FLY002 - line list mirrors snapshot structure
                    [
                        rich_header,
                        '- link "Docs" [ref=e11]',
                        '- link "Home" [ref=e12]',
                        '- textbox "Email" [ref=e13]',
                        '- textbox "Password" [ref=e14]',
                        '- button "Save" [ref=e15]',
                        "[frame 1]",
                        '  - button "Child action" [ref=e16]',
                        '  - link "Child link" [ref=e17]',
                        "[/frame 1]",
                        "[frame 2]",
                        "  [frame 3]",
                        "  [/frame 3]",
                        "[/frame 2]",
                    ]
                ),
                interactive["content"],
            )

            # Element waits resolve the exact observed element.
            self.assertEqual(
                {}, self.workspace_result(workspace_path, "wait", "@e15", "--json")
            )
            error = self.workspace_error(
                workspace_path,
                "wait",
                "@e15",
                "--state",
                "hidden",
                "--timeout",
                "100ms",
            )
            self.assertEqual("wait_timeout", error["code"])

            # Inspections read the requested property and input type.
            self.assertEqual(
                {"value": "seeded@example.test"},
                self.workspace_result(workspace_path, "get", "value", "@e13", "--json"),
            )
            self.assertEqual(
                {"value": "text"},
                self.workspace_result(
                    workspace_path, "get", "attribute", "@e13", "type", "--json"
                ),
            )
            self.assertEqual(
                "not_found",
                self.workspace_error(
                    workspace_path, "get", "attribute", "@e13", "data-missing"
                )["code"],
            )
            self.assertEqual(
                {"content": "Save"},
                self.workspace_result(workspace_path, "get", "text", "@e15", "--json"),
            )

            # The broker rejects password value inspection even though the
            # engine renders the control in its tree.
            sensitive = self.workspace_error(
                workspace_path, "get", "value", "@e14", "--json"
            )
            self.assertEqual("sensitive_input", sensitive["code"])

            # Scoped snapshots resolve the exact element behind the ref.
            scoped = self.workspace_result(workspace_path, "snapshot", "@e15", "--json")
            self.assertEqual(
                f'{rich_header}\n- button "Save" [ref=e18]',
                scoped["content"],
            )

            # Semantic lookups return every match in document order across
            # the main document and attached child frames.
            links = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            self.assertEqual(
                [
                    {"ref": "@e19", "role": "link", "name": "Docs"},
                    {"ref": "@e20", "role": "link", "name": "Home"},
                    {"ref": "@e21", "role": "link", "name": "Child link"},
                ],
                links["matches"],
            )
            self.assertEqual(
                {"content": "Docs"},
                self.workspace_result(workspace_path, "read", "@e19", "--json"),
            )
            buttons = self.workspace_result(
                workspace_path, "find", "role", "button", "--name", "Save", "--json"
            )
            self.assertEqual(
                [{"ref": "@e22", "role": "button", "name": "Save"}],
                buttons["matches"],
            )
            labeled = self.workspace_result(
                workspace_path, "find", "label", "Email", "--json"
            )
            self.assertEqual(
                [{"ref": "@e23", "role": "textbox", "name": "Email"}],
                labeled["matches"],
            )
            items = self.workspace_result(
                workspace_path, "find", "text", "first item", "--json"
            )
            self.assertEqual(
                [{"ref": "@e24", "role": "listitem", "name": None}],
                items["matches"],
            )
            self.assertEqual(
                {"content": "first item"},
                self.workspace_result(workspace_path, "read", "@e24", "--json"),
            )

            # URL and text waits use full-URL globs and literal substrings.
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

            # Navigation detaches the observed elements.
            self.workspace_result(workspace_path, "open", self.pages.next_url)
            self.assertEqual(
                "stale_ref",
                self.workspace_error(workspace_path, "read", "@e24", "--json")["code"],
            )

            # Observations leave no markers in the page DOM: repeated reads
            # of an observed page stay byte-identical.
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
                        '  - heading "Marker Check" [ref=e25] [level=1]',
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
            self.assertEqual(markers_header, markers_interactive["content"])
            found = self.workspace_result(
                workspace_path, "find", "text", "stable", "--json"
            )
            self.assertEqual(
                [{"ref": "@e26", "role": "listitem", "name": None}],
                found["matches"],
            )
            by_role = self.workspace_result(
                workspace_path, "find", "role", "heading", "--name", "marker check"
            )
            self.assertEqual(
                [{"ref": "@e27", "role": "heading", "name": "Marker Check"}],
                by_role["matches"],
            )
            absent = self.workspace_result(
                workspace_path, "find", "text", "absent-text", "--json"
            )
            self.assertEqual([], absent["matches"])
            self.assertEqual(
                before, self.workspace_result(workspace_path, "read", "--json")
            )

            # No observation output ever carries the seeded control value.
            self.assertNotIn(
                "seeded-secret",
                json.dumps([snapshot, interactive, scoped, links, buttons, labeled]),
            )

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)


if __name__ == "__main__":
    unittest.main()
