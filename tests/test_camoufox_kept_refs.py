from __future__ import annotations

import os
import re
import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

SHEET = (
    "<html><head><title>Sheet</title></head><body>"
    "<h1>Projects</h1>"
    '<ul><li>Tidewater <button type="button">Edit project</button></li>'
    '<li>Kelp <button type="button">Edit project</button></li></ul>'
    '<div role="dialog" aria-label="Edit Tidewater">'
    '<p><label for="title">Title</label><input id="title" value="Tidewater"></p>'
    '<p><label for="tagline">Tagline</label><input id="tagline"></p>'
    '<p><label for="notes">Notes</label><textarea id="notes"></textarea></p>'
    '<button type="button" id="cancel">Cancel</button>'
    '<button type="button" id="save">Save</button>'
    "</div>"
    '<p id="status">sheet ready</p>'
    "<script>document.getElementById('save').addEventListener('click',()=>{"
    "document.getElementById('status').textContent='saved';});</script>"
    "</body></html>"
)


def read_refs(content: str) -> list[str]:
    return re.findall(r"\[(@e\d+)", content)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox kept-ref tests",
)
class CamoufoxKeptRefTests(CamoufoxLiveHarness, unittest.TestCase):
    def open_sheet(self, admin_path: Path) -> str:
        (self.root / "fixture-pages" / "sheet.html").write_text(SHEET, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/sheet.html"
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", "sheet ready")
        return session

    def admin(self) -> Path:
        return seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )

    def test_a_save_ref_still_clicks_after_a_find_that_lists_other_elements(
        self,
    ) -> None:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_sheet(admin_path)
            saves = self.session_result(
                session, "find", "role", "button", "--name", "Save"
            )
            dialogs = self.session_result(session, "find", "role", "dialog")
            save = str(cast("list[dict[str, object]]", saves["matches"])[0]["ref"])
            clicked = self.cli(session, "click", save)
            self.assertEqual(0, clicked.returncode, clicked.stdout + clicked.stderr)
            self.session_result(session, "wait", "--text", "saved")
            again = self.session_result(
                session, "find", "role", "button", "--name", "Save"
            )
            self.stop_browser(admin_path)

        self.assertEqual(
            ["Edit Tidewater"],
            [m["name"] for m in cast("list[dict[str, object]]", dialogs["matches"])],
        )
        self.assertEqual(
            [save],
            [m["ref"] for m in cast("list[dict[str, object]]", again["matches"])],
        )

    def test_reading_the_same_open_form_twice_keeps_each_field_ref(self) -> None:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_sheet(admin_path)
            first = self.session_result(session, "read")
            second = self.session_result(session, "read")
            dialog = self.session_result(session, "find", "role", "dialog")
            scoped = self.session_result(
                session,
                "read",
                str(cast("list[dict[str, object]]", dialog["matches"])[0]["ref"]),
            )
            self.stop_browser(admin_path)

        first_refs = read_refs(str(first["content"]))
        self.assertEqual(7, len(first_refs), first["content"])
        self.assertEqual(first_refs, read_refs(str(second["content"])))
        self.assertEqual(first_refs[2:], read_refs(str(scoped["content"])))


if __name__ == "__main__":
    unittest.main()
