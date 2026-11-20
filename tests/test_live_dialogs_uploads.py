from __future__ import annotations

import re
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from benchmark.checks import Evidence, judge_all
from benchmark.server import FixtureServer
from benchmark.studio_fixtures import (
    COVER_NAME,
    COVER_PATH,
    GALLERY_PATH,
    GALLERY_TARGET,
    PHOTO_PATH,
    PORTRAIT_NAME,
    PROJECT_TITLE,
    RENAME_PATH,
    TARGET_PROJECT_TITLE,
)
from benchmark.tasks import KNOWN_TASKS
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.live_support import (
    snapshot_ref,
)

RECEIPT = re.compile(r"REF-[0-9A-F]{6}")

WIDGETS = (
    "<html><head><title>Widgets</title><style>"
    ".portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}"
    ".portal>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}"
    "</style></head><body>"
    '<div id="app"><button type="button" id="clear">Clear widgets</button>'
    '<p id="status">widgets ready</p></div>'
    "<script>"
    "const app=document.getElementById('app');"
    "const status=document.getElementById('status');"
    "document.getElementById('clear').addEventListener('click',()=>{"
    "status.textContent=confirm('Clear every widget?')?'widgets cleared'"
    ":'widgets kept';});"
    "const cover=(inner,closed)=>{"
    "const portal=document.createElement('div');portal.className='portal';"
    'portal.innerHTML=\'<div role="dialog" aria-labelledby="title">\'+inner'
    '+\'<button type="button" aria-label="Close">×</button></div>\';'
    "document.body.append(portal);app.setAttribute('aria-hidden','true');"
    "document.body.style.pointerEvents='none';"
    "const remove=()=>{portal.remove();app.removeAttribute('aria-hidden');"
    "document.body.style.pointerEvents='';if(closed)closed();};"
    "portal.querySelector('[aria-label=Close]').addEventListener('click',remove);"
    "return {portal,remove};};"
    "__COVER__"
    "</script></body></html>"
)
EDITING = (
    'const editing=cover(\'<h2 id="title">Edit widget</h2>'
    '<label>Title <input type="text"></label> '
    '<button type="button" id="delete">Delete widget</button>\');'
    "editing.portal.querySelector('#delete').addEventListener('click',()=>{"
    "if(confirm('Delete this widget?')){editing.remove();"
    "status.textContent='widget deleted';}});"
)
CHOOSERS = (
    "<html><head><title>Choosers</title></head><body>"
    '<label>First file <input type="file" id="first"></label> '
    '<label>Second file <input type="file" id="second"></label>'
    '<p id="activation">activation idle</p><p id="log">events:</p>'
    '<p id="files">first: none; second: none</p>'
    "<script>"
    "const log=[];const note=(name)=>{log.push(name);"
    "document.getElementById('log').textContent='events: '+log.join(' ');};"
    "const names=(id)=>[...document.getElementById(id).files]"
    ".map((file)=>file.name).join(',')||'none';"
    "let pressed=-Infinity;"
    "for(const id of ['first','second']){"
    "for(const kind of ['input','change','cancel']){"
    "document.getElementById(id).addEventListener(kind,()=>{note(id+'-'+kind);"
    "pressed=performance.now();"
    "document.getElementById('files').textContent='first: '+names('first')"
    "+'; second: '+names('second');});}}"
    "for(const kind of ['pointerdown','mousedown','pointerup','mouseup','keydown']){"
    "addEventListener(kind,(event)=>{if(event.isTrusted)pressed=performance.now();},"
    "true);}"
    "let active=false;"
    "setInterval(()=>{const now=navigator.userActivation.isActive;"
    "if(now&&!active&&performance.now()-pressed>__GRACE__)"
    "note('activation-without-input');"
    "active=now;document.getElementById('activation').textContent="
    "now?'activation live':'activation idle';},10);"
    "</script></body></html>"
)
CHOOSERS_ACTIVATION_GRACE_MS = 100
NEWSLETTER = (
    "const offer=(again)=>cover('<h2 id=\"title\">Widgets has a newsletter</h2>',"
    "again?()=>setTimeout(()=>offer(false),400):null);"
    "setTimeout(()=>offer(true),300);"
)


@engine_neutral
class LiveDialogUploadTests(InProcessLiveHarness, unittest.TestCase):
    @contextmanager
    def studio(self) -> Iterator[tuple[FixtureServer, str]]:
        with (
            FixtureServer() as server,
            RunningBroker(self.in_process_broker(), start_browser=False),
        ):
            self.start_browser()
            yield server, self.session_name()
            self.stop_browser()

    def open_widgets(self, session: str, cover: str, ready: str) -> None:
        pages = self.root / "fixture-pages"
        (pages / "widgets.html").write_text(
            WIDGETS.replace("__COVER__", cover), encoding="utf-8"
        )
        url = self.pages.index_url.rsplit("/", 1)[0] + "/widgets.html"
        self.session_result(session, "tab", "new", url)
        self.session_result(session, "wait", "--text", ready)

    def open_studio(self, server: FixtureServer, session: str, path: str) -> str:
        self.session_result(session, "tab", "new", server.base_url + path)
        self.session_result(session, "wait", "--text", "Save")
        return self.snapshot(session)

    def snapshot(self, session: str) -> str:
        return cast("str", self.session_result(session, "snapshot", "-i")["content"])

    def ref(self, content: str, needle: str) -> str:
        return f"@{snapshot_ref(content, needle)}"

    def task_file(self, task_id: str, name: str) -> Path:
        task = next(task for task in KNOWN_TASKS if task.id == task_id)
        path = self.root / "uploads" / name
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(dict(task.files)[name])
        return path

    def assert_task_passes(
        self, server: FixtureServer, session: str, task_id: str, save: str
    ) -> None:
        self.session_result(session, "click", self.ref(self.snapshot(session), save))
        self.session_result(session, "wait", "--text", "REF-")
        content = cast("str", self.session_result(session, "read")["content"])
        submissions, requests = server.site.snapshot()
        task = next(task for task in KNOWN_TASKS if task.id == task_id)
        answer = " ".join(RECEIPT.findall(content))
        passed, failures = judge_all(
            task.checks, Evidence(answer, submissions, requests)
        )
        self.assertTrue(passed, failures)

    def test_accepting_a_confirm_lets_the_page_continue(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)

            result = self.session_result(
                session, "click", self.ref(content, f"Delete {GALLERY_TARGET}")
            )

            self.assertEqual(
                {
                    "kind": "confirm",
                    "message": f'Delete "{GALLERY_TARGET}"? This cannot be undone.',
                },
                result["dialog"],
            )
            accepted = self.session_result(session, "dialog", "accept")
            self.assertEqual(True, accepted["changed"])
            self.assertNotIn(GALLERY_TARGET, self.snapshot(session))
            self.assert_task_passes(server, session, "studio-delete", "Save gallery")

    def test_a_prompt_is_answered_with_text_or_dismissed(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, RENAME_PATH)
            rename = self.ref(content, "Rename project")

            opened = self.session_result(session, "click", rename)
            self.assertEqual(
                {
                    "kind": "prompt",
                    "message": "New project name",
                    "default": PROJECT_TITLE,
                },
                opened["dialog"],
            )
            self.session_result(session, "dialog", "dismiss")
            self.session_result(session, "wait", "--text", PROJECT_TITLE)
            self.session_result(session, "click", rename)
            self.session_result(session, "dialog", "accept", TARGET_PROJECT_TITLE)
            self.session_result(session, "wait", "--text", TARGET_PROJECT_TITLE)
            self.assert_task_passes(server, session, "studio-rename", "Save project")

    def test_an_unanswered_dialog_is_dismissed_when_the_session_next_acts(
        self,
    ) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)
            self.session_result(
                session, "click", self.ref(content, f"Delete {GALLERY_TARGET}")
            )

            self.assertIn(GALLERY_TARGET, self.snapshot(session))
            error = self.session_error(session, "dialog", "accept")
            self.assertEqual("not_found", error["code"])
            self.assertIn(GALLERY_TARGET, self.snapshot(session))

    def test_the_click_report_for_a_prompt_says_the_next_command_dismisses_it(
        self,
    ) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, RENAME_PATH)

            clicked = self.cli(session, "click", self.ref(content, "Rename project"))

            self.assertEqual(0, clicked.returncode, clicked.stdout + clicked.stderr)
            self.assertEqual(
                f'dialog open: prompt "New project name" default "{PROJECT_TITLE}"\n'
                "answer with betake dialog accept [TEXT] or betake dialog dismiss; "
                "any other command that uses the browser dismisses it\n",
                clicked.stdout,
            )

    def test_read_says_it_dismissed_the_prompt_a_click_left_open(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, RENAME_PATH)
            self.session_result(session, "click", self.ref(content, "Rename project"))

            read = self.cli(session, "read")

            self.assertEqual(0, read.returncode, read.stdout + read.stderr)
            self.assertEqual(
                'dismissed prompt "New project name", which was left unanswered, '
                "before running the command\n",
                read.stderr,
            )
            self.assertIn(PROJECT_TITLE, read.stdout)
            self.assertIn("Rename project", read.stdout)
            error = self.session_error(session, "dialog", "accept")
            self.assertEqual("not_found", error["code"])

    def test_a_file_input_takes_a_file(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, PHOTO_PATH)
            portrait = self.task_file("studio-photo", PORTRAIT_NAME)

            self.session_result(
                session, "upload", self.ref(content, "Profile photo"), str(portrait)
            )

            self.session_result(session, "wait", "--text", f"Chosen: {PORTRAIT_NAME}")
            self.assert_task_passes(server, session, "studio-photo", "Save photo")

    def test_a_hidden_file_input_takes_a_file_through_its_drop_zone(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, COVER_PATH)
            cover = self.task_file("studio-cover", COVER_NAME)

            self.session_result(
                session, "upload", self.ref(content, "Drop a cover image"), str(cover)
            )

            self.session_result(session, "wait", "--text", f"Chosen: {COVER_NAME}")
            self.assert_task_passes(server, session, "studio-cover", "Save cover")

    def test_an_upload_past_an_unanswered_chooser_changes_only_its_own_control(
        self,
    ) -> None:
        with self.studio() as (_server, session):
            pages = self.root / "fixture-pages"
            (pages / "choosers.html").write_text(
                CHOOSERS.replace("__GRACE__", str(CHOOSERS_ACTIVATION_GRACE_MS)),
                encoding="utf-8",
            )
            url = self.pages.index_url.rsplit("/", 1)[0] + "/choosers.html"
            self.session_result(session, "tab", "new", url)
            content = self.snapshot(session)
            first, second = (
                self.ref(content, "First file"),
                self.ref(content, "Second file"),
            )
            uploads = self.root / "uploads"
            uploads.mkdir(exist_ok=True)
            files = {
                name: uploads / name for name in ("one.txt", "two.txt", "three.txt")
            }
            for name, path in files.items():
                path.write_text(name, encoding="utf-8")

            self.session_result(session, "upload", first, str(files["one.txt"]))
            self.session_result(session, "wait", "--text", "first: one.txt")
            self.session_result(session, "click", first)
            self.session_result(session, "wait", "--text", "activation idle")
            self.session_result(session, "upload", second, str(files["two.txt"]))
            self.session_result(session, "wait", "--text", "second: two.txt")
            self.session_result(session, "click", second)
            self.session_result(session, "wait", "--text", "activation idle")
            self.session_result(session, "upload", second, str(files["three.txt"]))
            self.session_result(session, "wait", "--text", "second: three.txt")

            text = cast("str", self.session_result(session, "read")["content"])
            self.assertIn(
                "events: first-input first-change second-input second-change "
                "second-input second-change\n",
                text,
            )
            self.assertIn("first: one.txt; second: three.txt", text)

    def test_a_control_that_opens_no_file_chooser_is_refused(self) -> None:
        with self.studio() as (server, session):
            content = self.open_studio(server, session, GALLERY_PATH)
            cover = self.task_file("studio-cover", COVER_NAME)

            error = self.session_error(
                session, "upload", self.ref(content, "Save gallery"), str(cover)
            )

            self.assertEqual("invalid_target", error["code"])

    def test_a_confirm_inside_a_covering_modal_is_held_and_answered(self) -> None:
        with self.studio() as (_server, session):
            self.open_widgets(session, EDITING, "Edit widget")
            content = self.snapshot(session)

            clicked = self.session_result(
                session, "click", self.ref(content, 'button "Delete widget"')
            )

            self.assertEqual(
                {"kind": "confirm", "message": "Delete this widget?"},
                clicked["dialog"],
            )
            modal = cast("dict[str, object]", clicked["modal"])
            self.assertEqual("Edit widget", modal["name"])
            answered = self.session_result(session, "dialog", "accept")
            self.assertEqual(
                {"role": "dialog", "name": "Edit widget"}, answered["modal_closed"]
            )
            self.session_result(session, "wait", "--text", "widget deleted")

    def test_a_held_confirm_is_dismissed_before_the_modal_is_checked(self) -> None:
        with self.studio() as (_server, session):
            self.open_widgets(session, EDITING, "Edit widget")
            content = self.snapshot(session)
            self.session_result(
                session, "click", self.ref(content, 'button "Delete widget"')
            )

            shown = self.session_result(session, "snapshot", "-i")

            modal = cast("dict[str, object]", shown["modal"])
            self.assertEqual("Edit widget", modal["name"])
            self.assertNotIn("widget deleted", cast("str", shown["content"]))
            error = self.session_error(session, "dialog", "accept")
            self.assertEqual("not_found", error["code"])

    def test_a_dismissed_modal_and_the_confirm_behind_it_are_both_reported(
        self,
    ) -> None:
        with self.studio() as (_server, session):
            self.open_widgets(session, NEWSLETTER, "Widgets has a newsletter")
            first = self.session_result(session, "snapshot", "-i")
            self.assertEqual(
                [{"role": "dialog", "name": "Widgets has a newsletter"}],
                first["modal_dismissed"],
            )
            clear = self.ref(cast("str", first["content"]), 'button "Clear widgets"')
            self.session_result(session, "wait", "--text", "Widgets has a newsletter")

            clicked = self.session_result(session, "click", clear)

            self.assertEqual(
                [{"role": "dialog", "name": "Widgets has a newsletter"}],
                clicked["modal_dismissed"],
            )
            self.assertEqual(
                {"kind": "confirm", "message": "Clear every widget?"},
                clicked["dialog"],
            )
            self.session_result(session, "dialog", "accept")
            self.session_result(session, "wait", "--text", "widgets cleared")


if __name__ == "__main__":
    unittest.main()
