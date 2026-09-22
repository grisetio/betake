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
import subprocess
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.camoufox_driver import CamoufoxDriver, CamoufoxDriverConfig
from tests.broker_test_support import RunningBroker, run_cli, seed_credential_file
from tests.test_camoufox_smoke import (
    _ADMIN_CREDENTIAL,
    _BROWSER_DIR_ENV,
    _BROWSER_TIMEOUT,
    _PROCESS_TIMEOUT,
    _FixturePages,
)

_SMOKE_ENV = "LIVE_WEB_CAMOUFOX_SMOKE"


@unittest.skipUnless(
    os.environ.get(_SMOKE_ENV) == "1",
    f"set {_SMOKE_ENV}=1 to run the live Camoufox observation tests",
)
class CamoufoxObservationEdgeCaseTests(unittest.TestCase):
    admin_credential = _ADMIN_CREDENTIAL

    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.pages = _FixturePages(self.root)
        browser_dir = os.environ.get(_BROWSER_DIR_ENV)
        if browser_dir is None:
            raise RuntimeError(f"set {_BROWSER_DIR_ENV} to `uv run camoufox path`")
        self.browser_dir = Path(browser_dir)
        self.profile_dir = self.root / "profile"

    def tearDown(self) -> None:
        self.pages.close()
        self._temporary.cleanup()

    def cli(
        self, credential_path: Path, *arguments: str, admin: bool = False
    ) -> subprocess.CompletedProcess[str]:
        return run_cli(
            self.root,
            arguments,
            credential_path=credential_path,
            administrator_tty=admin,
            timeout=_PROCESS_TIMEOUT,
        )

    def admin_cli(
        self, admin_path: Path, *arguments: str
    ) -> subprocess.CompletedProcess[str]:
        return self.cli(admin_path, "admin", *arguments, "--json", admin=True)

    def workspace_result(
        self, workspace_path: Path, *arguments: str
    ) -> dict[str, object]:
        if "--json" not in arguments:
            arguments = (*arguments, "--json")
        completed = self.cli(workspace_path, *arguments)
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        payload = json.loads(completed.stdout)
        self.assertEqual("succeeded", payload["status"], payload)
        return payload["result"]

    def workspace_error(
        self, workspace_path: Path, *arguments: str
    ) -> dict[str, object]:
        if "--json" not in arguments:
            arguments = (*arguments, "--json")
        completed = self.cli(workspace_path, *arguments)
        self.assertEqual(1, completed.returncode, completed.stdout + completed.stderr)
        payload = json.loads(completed.stdout)
        self.assertEqual("failed", payload["status"], payload)
        return payload["error"]

    def create_workspace(self, admin_path: Path) -> Path:
        created = json.loads(self.admin_cli(admin_path, "workspace", "create").stdout)
        return seed_credential_file(
            self.root / "workspace.credential", created["result"]["credential"]
        )

    def broker(self) -> Broker:
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=self.profile_dir,
                browser_dir=self.browser_dir,
            )
        )
        return Broker(
            self.root / "broker.sock",
            credentials=(),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="smoke-administrator",
                    credential=self.admin_credential,
                ),
            ),
            workspace_authority_path=self.root / "data" / "workspace-authority.json",
            driver=driver,
        )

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
                admin_path, "browser", "start", "--timeout", _BROWSER_TIMEOUT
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
                admin_path, "browser", "stop", "--timeout", _BROWSER_TIMEOUT
            )
            self.assertEqual(0, completed.returncode, completed.stderr)


if __name__ == "__main__":
    unittest.main()
