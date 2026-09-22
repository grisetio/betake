"""Opt-in live edge-case test for public Camoufox observations (issue #36).

Complements ``test_camoufox_smoke`` with engine-behavior edge cases that
only show up across observation sequences: waits that must poll over a
delayed DOM change, scoped snapshots after later observations replaced the
engine's snapshot ref map, detachment after navigation, and control values
that must never leak into observation output. Everything runs through the
public broker and CLI contract. It is skipped unless
``LIVE_WEB_CAMOUFOX_SMOKE`` is set to ``1`` so ordinary test runs stay
browser-free.

Example:

    LIVE_WEB_CAMOUFOX_SMOKE=1 devenv shell -- uv run python -m unittest tests.test_camoufox_observations
"""

from __future__ import annotations

import json
import os
import re
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    BROWSER_TIMEOUT,
    SMOKE_ENV,
    CamoufoxLiveHarness,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox observation tests",
)
class CamoufoxObservationEdgeCaseTests(CamoufoxLiveHarness, unittest.TestCase):
    @staticmethod
    def _ref_of(snapshot_content: str, needle: str) -> str:
        """Return the public ref of the first snapshot line containing needle."""

        for line in snapshot_content.splitlines():
            if needle in line:
                match = re.search(r"\[ref=(e\d+)\]", line)
                if match is not None:
                    return match.group(1)
        raise AssertionError(f"no ref found for {needle!r} in {snapshot_content!r}")

    def test_observation_edge_cases_over_the_pinned_camoufox_core(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            completed = self.admin_cli(
                admin_path, "browser", "start", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(
                0, completed.returncode, completed.stdout + completed.stderr
            )
            workspace_path = self.create_workspace(admin_path)

            # A wait started while the page still shows the old text must
            # poll until the delayed DOM flip happens.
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

            # Scoped operations distinguish a detached target from an
            # attached element that merely became hidden.
            self.workspace_result(workspace_path, "tab", "new", self.pages.detach_url)
            detach_snapshot = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            remove_ref = self._ref_of(detach_snapshot["content"], 'button "Remove me"')
            hide_ref = self._ref_of(detach_snapshot["content"], 'button "Hide me"')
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

            # Matches remain in document order when a child frame sits
            # between two matching elements in the parent document.
            self.workspace_result(
                workspace_path, "tab", "new", self.pages.frame_order_url
            )
            self.workspace_result(workspace_path, "wait", "--text", "Child link")
            ordered = self.workspace_result(
                workspace_path, "find", "role", "link", "--json"
            )
            self.assertEqual(
                ["Before", "Child link", "After"],
                [match["name"] for match in ordered["matches"]],
            )

            # A scoped snapshot must survive later observations: the engine
            # re-renders its snapshot on every call but keeps each element's
            # ref while its role and name stay stable.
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
            snapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            self._ref_of(snapshot["content"], 'button "Save"')
            # Later observations replace the tab's active ref set and the
            # engine's snapshot ref map: reads, lookups, and snapshots each
            # re-render the engine snapshot.
            self.workspace_result(workspace_path, "read", "--json")
            find = self.workspace_result(
                workspace_path, "find", "role", "button", "--json"
            )
            self.assertEqual(2, len(find["matches"]))
            resnapshot = self.workspace_result(workspace_path, "snapshot", "--json")
            # The ref from the latest snapshot still resolves through a fresh
            # engine render even though later scoped work re-renders again.
            save_ref = self._ref_of(resnapshot["content"], 'button "Save"')
            scoped = self.workspace_result(
                workspace_path, "snapshot", f"@{save_ref}", "--json"
            )
            self.assertTrue(
                scoped["content"].startswith(f'{rich_header}\n- button "Save" [ref='),
                scoped["content"],
            )

            # The seeded password value never reaches observation output.
            interactive = self.workspace_result(
                workspace_path, "snapshot", "-i", "--json"
            )
            password_ref = self._ref_of(interactive["content"], 'textbox "Password"')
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

            # Navigating detaches every ref minted for the previous page.
            self.workspace_result(workspace_path, "open", self.pages.next_url)
            error = self.workspace_error(
                workspace_path, "snapshot", f"@{save_ref}", "--json"
            )
            self.assertEqual("stale_ref", error["code"])

            completed = self.admin_cli(
                admin_path, "browser", "stop", "--timeout", BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)


if __name__ == "__main__":
    unittest.main()
