from __future__ import annotations

import os
import re
import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

ROWS = (
    "<html><head><title>Roles</title></head><body>"
    "<h1>Roles</h1><ul>"
    '<li><span>Designer at Acme</span> <button type="button">Edit</button></li>'
    '<li><span>Engineer at Globex</span> <button type="button">Edit</button></li>'
    '<li><span>Writer at Initech</span> <button type="button">Edit</button></li>'
    '</ul><button type="button">Add role</button>'
    '<p id="status">roles ready</p></body></html>'
)

TILES = (
    '<html><head><meta charset="utf-8"><title>Tiles</title><style>'
    ".tile{display:inline-block;width:160px;height:80px;margin:10px}"
    "</style></head><body>"
    '<div class="tile"><button type="button">Bar (4×1)</button></div>'
    '<div class="tile"><button type="button">Bar (4×1)</button></div>'
    '<p id="status">tiles ready</p></body></html>'
)

SHEETS = (
    "<html><head><title>Sheets</title><style>"
    ".portal{position:fixed;inset:0;background:rgba(0,0,0,.3);pointer-events:auto}"
    ".portal>div{position:fixed;left:20%;top:10%;background:#fff;padding:20px}"
    "</style></head><body>"
    '<div id="app"><h1>Editor</h1><p id="status">sheets ready</p></div>'
    "<script>"
    "const app=document.getElementById('app');"
    "const status=document.getElementById('status');"
    "const projects=document.createElement('div');projects.className='portal';"
    'const list=\'<div role="dialog" aria-modal="true" aria-label="Projects">'
    '<p>Tidewater <button type="button" class="open">Edit project</button></p>'
    '<p>Kelp <button type="button" class="open">Edit project</button></p>'
    '<button type="button">Cancel</button> <button type="button">Save</button>'
    "</div>';"
    "projects.innerHTML=list;document.body.append(projects);"
    "app.setAttribute('aria-hidden','true');"
    "document.body.style.pointerEvents='none';"
    "const open=()=>{"
    "const sheet=document.createElement('div');sheet.className='portal';"
    'sheet.innerHTML=\'<div role="dialog" aria-modal="true" aria-label="Project">'
    '<label>Title <input value="Tidewater"></label> '
    '<button type="button" id="cancel">Cancel</button> '
    '<button type="button" id="save">Save</button></div>\';'
    "document.body.append(sheet);"
    "sheet.querySelector('#save').addEventListener('click',()=>{"
    "status.textContent='project saved';});"
    "__BENEATH__};"
    "const wire=()=>projects.querySelector('.open')"
    ".addEventListener('click',open);wire();"
    "</script></body></html>"
)
HIDDEN_BENEATH = "projects.setAttribute('aria-hidden','true');"
RERENDERED_BENEATH = "projects.innerHTML=list;projects.setAttribute('inert','');"
CANCELLED_BENEATH = (
    HIDDEN_BENEATH + "sheet.querySelector('#cancel').addEventListener('click',()=>{"
    "sheet.remove();projects.removeAttribute('aria-hidden');"
    "status.textContent='project cancelled';});"
)
ADDED_BENEATH = (
    "projects.firstChild.insertAdjacentHTML('beforeend',"
    "'<button type=\"button\">Archive</button>');"
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox repeated-name tests",
)
class CamoufoxRepeatedNameTests(CamoufoxLiveHarness, unittest.TestCase):
    def admin(self) -> Path:
        return seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )

    def open_page(self, admin_path: Path, name: str, html: str, ready: str) -> str:
        (self.root / "fixture-pages" / name).write_text(html, encoding="utf-8")
        url = self.pages.index_url.rsplit("/", 1)[0] + "/" + name
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", ready)
        return session

    def test_a_find_for_repeated_buttons_gives_each_line_its_row_text(
        self,
    ) -> None:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_page(admin_path, "rows.html", ROWS, "roles ready")
            edits = self.cli(session, "find", "role", "button", "--name", "Edit")
            unique = self.cli(session, "find", "role", "button", "--name", "Add role")
            headings = self.cli(session, "find", "role", "heading")
            edit_rows = self.session_result(
                session, "find", "role", "button", "--name", "Edit"
            )
            self.stop_browser(admin_path)

        self.assertEqual(0, edits.returncode, edits.stderr)
        lines = edits.stdout.splitlines()
        self.assertEqual(
            [
                '\tbutton\t"Edit"\tin "Designer at Acme"',
                '\tbutton\t"Edit"\tin "Engineer at Globex"',
                '\tbutton\t"Edit"\tin "Writer at Initech"',
            ],
            [re.sub(r"^@e\d+", "", line) for line in lines],
        )
        self.assertEqual(
            ["Designer at Acme", "Engineer at Globex", "Writer at Initech"],
            [
                match["within"]
                for match in cast("list[dict[str, object]]", edit_rows["matches"])
            ],
        )
        self.assertRegex(unique.stdout, r'^@e\d+\tbutton\t"Add role"\n$')
        self.assertRegex(headings.stdout, r'^@e\d+\theading\t"Roles"\n$')

    def test_repeated_buttons_without_row_text_are_told_apart_by_their_boxes(
        self,
    ) -> None:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_page(admin_path, "tiles.html", TILES, "tiles ready")
            bars = self.session_result(
                session, "find", "role", "button", "--name", "Bar (4×1)"
            )
            plain = self.cli(session, "find", "role", "button", "--name", "Bar (4×1)")
            look = self.session_result(session, "look")
            self.stop_browser(admin_path)

        matches = cast("list[dict[str, object]]", bars["matches"])
        boxes = [match["box"] for match in matches]
        self.assertEqual(2, len(boxes))
        self.assertNotEqual(boxes[0], boxes[1])
        looked = {
            row["ref"]: row["box"]
            for row in cast("list[dict[str, object]]", look["refs"])
        }
        for match in matches:
            self.assertNotIn("within", match)
            self.assertEqual(looked[match["ref"]], match["box"])
        for line, box in zip(plain.stdout.splitlines(), boxes, strict=True):
            x, y, width, height = cast("list[int]", box)
            self.assertTrue(
                line.endswith(f'"Bar (4×1)"\tat {x},{y} size {width}x{height}'), line
            )

    def check_nested_sheet(self, beneath: str) -> None:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_page(
                admin_path,
                "sheets.html",
                SHEETS.replace("__BENEATH__", beneath),
                "sheets ready",
            )
            edit = self.session_result(
                session, "find", "role", "button", "--name", "Edit project"
            )
            opened = self.session_result(
                session,
                "click",
                str(cast("list[dict[str, object]]", edit["matches"])[0]["ref"]),
            )
            appeared = cast("list[dict[str, object]]", opened.get("appeared", []))
            named = {
                (row["role"], row["name"]): row
                for row in appeared
                if "among" not in row
            }
            self.assertIn(("dialog", "Project"), named, appeared)
            for name in ("Save", "Cancel"):
                self.assertIn(("button", name), named, opened)
                self.assertIn("ref", named[("button", name)], appeared)
            self.session_result(session, "click", str(named[("button", "Save")]["ref"]))
            self.session_result(session, "wait", "--text", "project saved")
            self.stop_browser(admin_path)

    def test_a_sheet_over_a_hidden_sheet_reports_its_save_and_cancel(self) -> None:
        self.check_nested_sheet(HIDDEN_BENEATH)

    def test_a_sheet_over_a_rerendered_sheet_reports_its_save_and_cancel(
        self,
    ) -> None:
        self.check_nested_sheet(RERENDERED_BENEATH)

    def cancel_nested_sheet(self, beneath: str) -> dict[str, object]:
        admin_path = self.admin()
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_page(
                admin_path,
                "sheets.html",
                SHEETS.replace("__BENEATH__", CANCELLED_BENEATH + beneath),
                "sheets ready",
            )
            self.session_result(session, "snapshot", "-i")
            edit = self.session_result(
                session, "find", "role", "button", "--name", "Edit project"
            )
            opened = self.session_result(
                session,
                "click",
                str(cast("list[dict[str, object]]", edit["matches"])[0]["ref"]),
            )
            cancel = next(
                row
                for row in cast("list[dict[str, object]]", opened["appeared"])
                if row.get("name") == "Cancel"
            )
            cancelled = self.session_result(session, "click", str(cancel["ref"]))
            self.session_result(session, "wait", "--text", "project cancelled")
            self.stop_browser(admin_path)
        self.assertEqual(
            {
                "role": "dialog",
                "name": "Project",
                "onto": {"role": "dialog", "name": "Projects"},
            },
            cancelled["modal_closed"],
        )
        self.assertEqual(
            "Projects", cast("dict[str, object]", cancelled["modal"])["name"]
        )
        self.assertNotIn("more_appeared", cancelled)
        return cancelled

    def test_cancelling_a_sheet_over_a_list_sheet_returns_to_it_in_one_line(
        self,
    ) -> None:
        cancelled = self.cancel_nested_sheet("")

        self.assertNotIn("appeared", cancelled)

    def test_a_control_added_beneath_a_cancelled_sheet_is_still_listed(
        self,
    ) -> None:
        cancelled = self.cancel_nested_sheet(ADDED_BENEATH)

        self.assertEqual(
            [("button", "Archive")],
            [
                (row["role"], row["name"])
                for row in cast("list[dict[str, object]]", cancelled["appeared"])
            ],
        )


if __name__ == "__main__":
    unittest.main()
