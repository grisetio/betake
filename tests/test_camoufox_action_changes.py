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

TILES = (
    "<html><head><title>Tiles</title><style>"
    "article{border:1px solid #888;margin:8px;padding:8px;width:300px}"
    "</style></head><body>"
    '<article aria-label="Skills"><p>Skills</p></article>'
    '<article aria-label="First question"><p>First question</p>'
    '<button type="button">Edit widget</button></article>'
    '<article aria-label="Second question"><p>Second question</p>'
    '<button type="button">Edit widget</button></article>'
    '<p id="status">tiles ready</p>'
    "<script>"
    "const skills=document.querySelector('[aria-label=Skills]');"
    "skills.addEventListener('mouseenter',()=>{"
    "if(skills.querySelector('button'))return;"
    "const bar=document.createElement('div');"
    "bar.innerHTML='<button type=button>Remove from page</button>"
    "<button type=button>Edit widget</button>';skills.append(bar);});"
    "document.addEventListener('click',(event)=>{"
    "const button=event.target.closest('button');"
    "if(!button||button.textContent!=='Edit widget')return;"
    "document.getElementById('status').textContent='editing '"
    "+button.closest('article').getAttribute('aria-label');});"
    "</script></body></html>"
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox action change tests",
)
class CamoufoxActionChangeTests(CamoufoxLiveHarness, unittest.TestCase):
    def open_fixture(self, admin_path: Path, name: str, source: str, ready: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        self.start_browser(admin_path)
        session = self.session_name()
        url = self.pages.index_url.rsplit("/", 1)[0] + "/" + name
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", ready)
        return session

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

    def test_a_hover_reports_the_inserted_button_among_same_named_ones(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(admin_path, "tiles.html", TILES, "tiles ready")
            content = cast("str", self.session_result(session, "snapshot")["content"])
            skills = f"@{snapshot_ref(content, 'article "Skills"')}"

            hovered = self.session_result(session, "hover", skills)

            appeared = cast("list[dict[str, str]]", hovered["appeared"])
            self.assertEqual(
                [("button", "Remove from page"), ("button", "Edit widget")],
                [(row["role"], row["name"]) for row in appeared],
            )
            self.session_result(session, "click", appeared[1]["ref"])
            self.session_result(session, "wait", "--text", "editing Skills")
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
