from __future__ import annotations

import os
import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox action change tests",
)
class CamoufoxActionChangeTests(CamoufoxLiveHarness, unittest.TestCase):
    def open_page(self, admin_path: Path) -> tuple[Path, dict[str, str]]:
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", self.pages.action_changes_url)
        self.session_result(session, "wait", "--text", "changes ready")
        content = cast("str", self.session_result(session, "snapshot", "-i")["content"])
        refs = {
            label: f"@{snapshot_ref(content, needle)}"
            for label, needle in {
                "next": "Go next",
                "delete": 'button "Delete"',
                "reveal": 'button "Reveal"',
                "rerender": 'button "Rerender"',
                "apply": 'button "Apply"',
                "split": 'button "Split"',
                "share": 'button "Share"',
            }.items()
        }
        return session, refs

    def test_a_navigating_click_reports_the_new_url_and_title(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session, refs = self.open_page(admin_path)

            result = self.session_result(session, "click", refs["next"])

            self.assertEqual(
                {
                    "changed": True,
                    "navigated": {
                        "url": self.pages.next_url,
                        "title": "Fixture Next",
                    },
                },
                result,
            )
            self.stop_browser(admin_path)

    def test_a_click_that_opens_a_dialog_reports_it_open(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session, refs = self.open_page(admin_path)

            result = self.session_result(session, "click", refs["delete"])

            self.assertEqual(
                {
                    "changed": True,
                    "dialog": {"kind": "confirm", "message": "Delete everything?"},
                },
                result,
            )
            self.session_result(session, "dialog", "dismiss")
            self.session_result(session, "wait", "--text", "kept")
            self.stop_browser(admin_path)

    def test_a_click_reports_controls_it_revealed_with_usable_refs(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session, refs = self.open_page(admin_path)

            result = self.session_result(session, "click", refs["reveal"])

            appeared = cast("list[dict[str, str]]", result["appeared"])
            self.assertEqual(True, result["changed"])
            self.assertEqual(
                [("button", "Confirm"), ("button", "Dismiss")],
                [(row["role"], row["name"]) for row in appeared],
            )
            self.session_result(session, "click", appeared[0]["ref"])
            self.session_result(session, "wait", "--text", "confirm")
            self.stop_browser(admin_path)

    def test_a_rerendered_element_is_found_again_and_clicked(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session, refs = self.open_page(admin_path)
            self.session_result(session, "click", refs["rerender"])

            result = self.session_result(session, "click", refs["apply"])

            self.assertEqual({"changed": False}, result)
            self.session_result(session, "wait", "--text", "applied")
            self.stop_browser(admin_path)

    def test_an_ambiguous_rerender_fails_with_a_fresh_listing(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session, refs = self.open_page(admin_path)
            self.session_result(session, "click", refs["split"])

            error = self.session_error(session, "click", refs["share"])

            self.assertEqual("stale_ref", error["code"])
            self.assertEqual(2, str(error["detail"]).count('button "Share"'))
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
