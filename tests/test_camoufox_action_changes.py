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

TOOLBAR_STYLE = (
    "article{position:relative;border:1px solid #888;margin:48px 8px;"
    "padding:8px;width:300px;height:60px}"
    ".bar{position:absolute;left:0;top:-30px;display:flex;gap:4px}"
)
EDIT_STATUS = (
    "document.addEventListener('click',(event)=>{"
    "const button=event.target.closest('button');"
    "if(!button||button.textContent!=='Edit widget')return;"
    "const tile=button.closest('article')||document.querySelector("
    "'[aria-label=\"'+button.parentElement.dataset.tile+'\"]');"
    "document.getElementById('status').textContent='editing '"
    "+tile.getAttribute('aria-label');});"
)
FADING_TOOLBARS = (
    '<html><head><meta charset="utf-8"><title>Fading</title><style>'
    + TOOLBAR_STYLE
    + ".bar{opacity:0;transition:opacity 150ms}article:hover .bar{opacity:1}"
    "[aria-label=Ask] .bar{transition-delay:400ms}"
    "</style></head><body>"
    + "".join(
        f'<article aria-label="{name}"><p>{name}</p><div class="bar">'
        '<button type="button">Delete</button>'
        '<button type="button">Bar (4×1)</button>'
        '<button type="button">Edit widget</button></div></article>'
        for name in ("Intro", "Quote", "Ask")
    )
    + '<p id="status">tiles ready</p><script>'
    + EDIT_STATUS
    + "</script></body></html>"
)
SHARED_TOOLBAR = (
    "<html><head><title>Shared</title><style>" + TOOLBAR_STYLE + "#bar{display:none}"
    "</style></head><body>"
    '<article aria-label="Toolkit"><p>Toolkit</p></article>'
    '<article aria-label="Selected work"><p>Selected work</p></article>'
    '<div id="bar" class="bar"><button type="button">Delete</button>'
    '<button type="button">Edit widget</button></div>'
    '<p id="status">tiles ready</p><script>'
    "const bar=document.getElementById('bar');"
    "for(const tile of document.querySelectorAll('article'))"
    "tile.addEventListener('mouseenter',()=>{"
    "const box=tile.getBoundingClientRect();bar.style.display='flex';"
    "bar.style.left=(box.left+scrollX)+'px';"
    "bar.style.top=(box.top+scrollY-30)+'px';"
    "bar.dataset.tile=tile.getAttribute('aria-label');});"
    + EDIT_STATUS
    + "</script></body></html>"
)
REMOUNTED_TOOLBAR = (
    '<html><head><meta charset="utf-8"><title>Remounted</title><style>'
    + TOOLBAR_STYLE
    + "</style></head><body>"
    '<article aria-label="Toolkit" data-first="Delete"><p>Toolkit</p></article>'
    '<article aria-label="Selected work" data-first="Remove from page">'
    "<p>Selected work</p></article>"
    '<p id="status">tiles ready</p><script>'
    "for(const tile of document.querySelectorAll('article'))"
    "tile.addEventListener('mouseenter',()=>{"
    "for(const old of document.querySelectorAll('.bar'))old.remove();"
    "const bar=document.createElement('div');bar.className='bar';"
    "bar.innerHTML='<button type=button>'+tile.dataset.first+'</button>"
    "<button type=button>Large (4×4)</button>"
    "<button type=button>Edit widget</button>';tile.append(bar);});"
    + EDIT_STATUS
    + "</script></body></html>"
)

EXPERIENCE = (
    "<html><head><title>Experience</title><style>"
    "#portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}"
    "#portal>div{position:fixed;left:20%;top:10%;background:#fff;padding:20px}"
    "#options{position:fixed;left:25%;top:60%;background:#fff;"
    "border:1px solid #888;pointer-events:auto}"
    "</style></head><body>"
    '<div id="app"><button type="button" id="open">Edit experience</button>'
    '<p id="status">editor ready</p></div>'
    "<script>"
    "const app=document.getElementById('app');"
    "const status=document.getElementById('status');"
    "let portal=null;"
    "const hideOthers=(keep)=>{for(const child of document.body.children){"
    "if(child!==keep&&child.tagName!=='SCRIPT')"
    "child.setAttribute('aria-hidden','true');}};"
    "document.getElementById('open').addEventListener('click',()=>{"
    "portal=document.createElement('div');portal.id='portal';"
    'portal.innerHTML=\'<div role="dialog" aria-modal="true" '
    'aria-labelledby="title"><h2 id="title">Experience</h2>'
    '<label>Title <input id="role"></label> '
    '<label>Company <input id="company"></label> '
    '<label id="kind-label">Employment type</label> '
    '<button type="button" role="combobox" aria-labelledby="kind-label" '
    'aria-expanded="false" id="kind">Full-time</button> '
    '<button type="button" id="cancel">Cancel</button> '
    '<button type="button" id="save">Save</button></div>\';'
    "document.body.append(portal);hideOthers(portal);"
    "document.body.style.pointerEvents='none';"
    "const kind=document.getElementById('kind');"
    "kind.addEventListener('click',()=>{"
    "const options=document.createElement('div');options.id='options';"
    "options.setAttribute('role','listbox');"
    "options.innerHTML=['Full-time','Freelance','Contract'].map((name)=>"
    "'<div role=\"option\" aria-selected=\"false\">'+name+'</div>').join('');"
    "document.body.append(options);hideOthers(options);"
    "kind.setAttribute('aria-expanded','true');"
    "options.addEventListener('click',(event)=>{"
    "const option=event.target.closest('[role=option]');if(!option)return;"
    "kind.textContent=option.textContent;options.remove();"
    "portal.removeAttribute('aria-hidden');"
    "kind.setAttribute('aria-expanded','false');});});"
    "document.getElementById('save').addEventListener('click',()=>{"
    "status.textContent='saved '+document.getElementById('role').value+' at '"
    "+document.getElementById('company').value+' as '+kind.textContent;"
    "portal.remove();app.removeAttribute('aria-hidden');"
    "document.body.style.pointerEvents='';});});"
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

    def hover_tile(self, session: str, name: str) -> dict[str, object]:
        content = cast("str", self.session_result(session, "snapshot")["content"])
        return self.session_result(
            session, "hover", f"@{snapshot_ref(content, f'article "{name}"')}"
        )

    def edit_with(self, session: str, rows: object, name: str) -> None:
        listed = cast("list[dict[str, str]]", rows)
        edit = next(row["ref"] for row in listed if row["name"] == "Edit widget")
        self.session_result(session, "click", edit)
        self.session_result(session, "wait", "--text", f"editing {name}")

    def test_a_hover_reports_a_toolbar_that_fades_in_over_the_tile(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(
                admin_path, "fading.html", FADING_TOOLBARS, "tiles ready"
            )

            hovered = self.hover_tile(session, "Quote")

            appeared = cast("list[dict[str, str]]", hovered["appeared"])
            self.assertEqual(
                [
                    ("button", "Delete"),
                    ("button", "Bar (4×1)"),
                    ("button", "Edit widget"),
                ],
                [(row["role"], row["name"]) for row in appeared],
            )
            self.edit_with(session, appeared, "Quote")
            self.stop_browser(admin_path)

    def test_a_hover_waits_for_a_toolbar_that_starts_fading_in_late(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(
                admin_path, "fading.html", FADING_TOOLBARS, "tiles ready"
            )

            hovered = self.hover_tile(session, "Ask")

            appeared = cast("list[dict[str, str]]", hovered["appeared"])
            self.assertEqual(
                ["Delete", "Bar (4×1)", "Edit widget"],
                [row["name"] for row in appeared],
            )
            self.assertNotIn("unobserved_near", hovered)
            self.edit_with(session, appeared, "Ask")
            self.stop_browser(admin_path)

    def test_a_hover_reports_a_shared_toolbar_moved_onto_the_tile(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(
                admin_path, "shared.html", SHARED_TOOLBAR, "tiles ready"
            )
            first = self.hover_tile(session, "Toolkit")
            self.assertEqual(
                ["Delete", "Edit widget"],
                [
                    row["name"]
                    for row in cast("list[dict[str, str]]", first["appeared"])
                ],
            )

            content = cast("str", self.session_result(session, "snapshot")["content"])
            tile = f"@{snapshot_ref(content, 'article "Selected work"')}"
            hovered = self.session_result(session, "hover", tile)

            moved = cast("list[dict[str, object]]", hovered["moved"])
            self.assertEqual(
                [("button", "Delete", tile), ("button", "Edit widget", tile)],
                [(row["role"], row["name"], row["onto"]) for row in moved],
            )
            self.assertNotIn("appeared", hovered)
            self.edit_with(session, moved, "Selected work")
            self.stop_browser(admin_path)

    def test_a_hover_reports_a_toolbar_remounted_on_the_next_tile(self) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(
                admin_path, "remounted.html", REMOUNTED_TOOLBAR, "tiles ready"
            )
            self.hover_tile(session, "Toolkit")

            hovered = self.hover_tile(session, "Selected work")

            appeared = cast("list[dict[str, str]]", hovered["appeared"])
            self.assertEqual(
                ["Remove from page", "Large (4×4)", "Edit widget"],
                [row["name"] for row in appeared],
            )
            self.assertEqual(
                [("button", "Delete")],
                [
                    (row["role"], row["name"])
                    for row in cast("list[dict[str, str]]", hovered["disappeared"])
                ],
            )
            self.edit_with(session, appeared, "Selected work")
            self.stop_browser(admin_path)

    def test_a_listbox_closing_inside_a_dialog_keeps_the_dialog_refs(
        self,
    ) -> None:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_fixture(
                admin_path, "experience.html", EXPERIENCE, "editor ready"
            )
            content = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )
            self.session_result(
                session, "click", f"@{snapshot_ref(content, 'Edit experience')}"
            )
            content = cast(
                "str", self.session_result(session, "snapshot", "-i")["content"]
            )
            refs = {
                label: f"@{snapshot_ref(content, needle)}"
                for label, needle in {
                    "title": 'textbox "Title"',
                    "company": 'textbox "Company"',
                    "kind": 'combobox "Employment type"',
                    "save": 'button "Save"',
                }.items()
            }

            opened = self.session_result(session, "click", refs["kind"])
            options = {
                row["name"]: row["ref"]
                for row in cast("list[dict[str, str]]", opened.get("appeared", []))
            }
            chosen = self.session_result(session, "click", options["Freelance"])

            listbox = [
                ("listbox", None),
                ("option", "Full-time"),
                ("option", "Freelance"),
                ("option", "Contract"),
            ]
            self.assertEqual(
                listbox,
                [
                    (row["role"], row["name"])
                    for row in cast("list[dict[str, str]]", opened["appeared"])
                ],
            )
            self.assertEqual(
                listbox,
                [
                    (row["role"], row["name"])
                    for row in cast("list[dict[str, str]]", chosen["disappeared"])
                ],
            )
            for report in (opened, chosen):
                self.assertNotIn("modal_closed", report)
            self.assertNotIn("disappeared", opened)
            self.assertNotIn("appeared", chosen)
            self.session_result(session, "fill", refs["title"], "Designer")
            self.session_result(session, "fill", refs["company"], "Acme")
            self.session_result(session, "find", "role", "heading")
            error = self.session_error(session, "click", refs["save"])
            detail = str(error["detail"])
            self.assertEqual("stale_ref", error["code"])
            self.assertRegex(
                detail, r"^ref is stale: a later find replaced it; .* now @e\d+$"
            )
            save = detail.rsplit(" ", 1)[-1]
            self.session_result(session, "click", save)
            self.session_result(
                session, "wait", "--text", "saved Designer at Acme as Freelance"
            )
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
