from __future__ import annotations

import os
import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness, snapshot_ref

COVERED = ("Home", "Settings", "View Portfolio", "Add Widget")

EDITOR = (
    "<html><head><title>Editor</title><style>"
    "body{margin:0;font-family:sans-serif}"
    "nav{position:fixed;left:0;top:0;width:150px;display:flex;flex-direction:column}"
    "header,main{margin-left:170px;padding:8px}"
    ".portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}"
    ".portal>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}"
    "</style></head><body>"
    '<div id="app"><nav><a href="#home">Home</a><a href="#settings">Settings</a>'
    '</nav><header><a href="#view">View Portfolio</a></header>'
    '<main><button type="button" id="add">Add Widget</button>'
    '<p id="status">editor ready</p></main></div>'
    "<script>"
    "const app=document.getElementById('app');"
    "const status=document.getElementById('status');"
    "document.getElementById('add').addEventListener('click',()=>{"
    "status.textContent='widget added';});"
    "const release=()=>setTimeout(()=>{app.removeAttribute('aria-hidden');"
    "document.body.style.pointerEvents='';},1500);"
    "const cover=(role,inner,after)=>setTimeout(()=>{"
    "const portal=document.createElement('div');portal.className='portal';"
    "portal.innerHTML='<div role=\"'+role+'\" aria-labelledby=\"title\">'+inner"
    "+'</div>';document.body.append(portal);"
    "app.setAttribute('aria-hidden','true');"
    "document.body.style.pointerEvents='none';"
    "const close=portal.querySelector('[aria-label=Close]');"
    "const remove=()=>{portal.remove();status.textContent='closed';release();};"
    "if(close)close.addEventListener('click',remove);"
    "if(after)setTimeout(remove,after);},__DELAY__);"
    "__COVER__"
    "</script></body></html>"
)

PROMO = (
    "cover('dialog','<h2 id=\"title\">Fastfolio has a Discord</h2>"
    '<p>Chat with other creators.</p><a href="#discord">Join Discord</a> '
    '<button type="button" aria-label="Close">×</button>\');'
)
WAITLIST = (
    "cover('dialog','<h2 id=\"title\">Join the waitlist</h2>"
    '<label>Email <input type="email"></label> '
    '<button type="button">Join</button> '
    '<button type="button" aria-label="Close">×</button>\');'
)
SAVING = "cover('alertdialog','<h2 id=\"title\">Saving your portfolio</h2>',1200);"

NATIVE = (
    "<html><head><title>Native</title></head><body>"
    '<button type="button" id="add">Add Widget</button>'
    '<dialog id="signup"><h2>Sign up</h2><form method="dialog">'
    '<label>Email <input type="email"></label> <button>Subscribe</button>'
    "</form></dialog>"
    "<script>setTimeout(()=>document.getElementById('signup').showModal(),300);"
    "</script></body></html>"
)


def editor(cover: str, delay_ms: int) -> str:
    return EDITOR.replace("__COVER__", cover).replace("__DELAY__", str(delay_ms))


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox modal tests",
)
class CamoufoxModalTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def open_tab(self, name: str, source: str, ready: str) -> tuple[Path, str]:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", self.fixture_url(name, source))
        self.session_result(session, "wait", "--text", ready)
        return admin_path, session

    def listed(self, look: dict[str, object]) -> dict[str, str]:
        rows = cast("list[dict[str, str]]", look["refs"])
        return {row["name"]: row["ref"] for row in rows if row.get("name")}

    def test_a_delayed_promotion_is_dismissed_before_the_look_and_reported(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            admin_path, session = self.open_tab(
                "promo.html", editor(PROMO, 600), "Fastfolio has a Discord"
            )

            look = self.session_result(session, "look")

            self.assertEqual(
                [{"role": "dialog", "name": "Fastfolio has a Discord"}],
                look["modal_dismissed"],
            )
            self.assertNotIn("modal", look)
            listed = self.listed(look)
            for name in COVERED:
                self.assertIn(name, listed)
            self.assertNotIn("Join Discord", listed)
            self.session_result(session, "click", listed["Add Widget"])
            self.session_result(session, "wait", "--text", "widget added")
            plain = self.cli(session, "look")
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertNotIn("dismissed", plain.stdout)
            self.stop_browser(admin_path)

    def test_a_form_modal_is_reported_with_its_refs_and_left_open(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            admin_path, session = self.open_tab(
                "waitlist.html", editor(WAITLIST, 300), "Join the waitlist"
            )

            found = self.session_result(
                session, "find", "role", "button", "--name", "Add Widget"
            )
            plain = self.cli(session, "find", "role", "button", "--name", "Add Widget")
            snapshot = self.session_result(session, "snapshot", "-i")

            self.assertEqual([], found["matches"])
            modal = cast("dict[str, object]", found["modal"])
            self.assertEqual(
                ("dialog", "Join the waitlist"), (modal["role"], modal["name"])
            )
            self.assertGreaterEqual(cast("int", modal["inert"]), len(COVERED))
            self.assertNotIn("modal_dismissed", found)
            content = cast("str", snapshot["content"])
            self.assertIn('textbox "Email"', content)
            snapshot_modal = cast("dict[str, object]", snapshot["modal"])
            self.assertEqual(
                f"@{snapshot_ref(content, 'button "Close"')}", snapshot_modal["close"]
            )
            self.assertEqual("", plain.stdout)
            self.assertIn(
                'no matches: dialog "Join the waitlist" is open', plain.stderr
            )
            self.assertIn("close it with: live-web click @e", plain.stderr)

            closed = self.session_result(session, "click", snapshot_modal["close"])

            self.assertEqual(
                {"role": "dialog", "name": "Join the waitlist"}, closed["modal_closed"]
            )
            self.assertNotIn("modal", closed)
            restored = {
                row["name"]
                for row in cast("list[dict[str, str]]", closed.get("appeared", []))
            }
            self.assertLessEqual(set(COVERED), restored)
            listed = self.listed(self.session_result(session, "look"))
            for name in COVERED:
                self.assertIn(name, listed)
            self.stop_browser(admin_path)

    def test_the_look_after_a_modal_closes_waits_for_the_page_behind_it(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            admin_path, session = self.open_tab(
                "saving.html", editor(SAVING, 300), "Saving your portfolio"
            )
            reported = self.session_result(session, "read")
            self.assertEqual(
                ("alertdialog", "Saving your portfolio"),
                (
                    cast("dict[str, object]", reported["modal"])["role"],
                    cast("dict[str, object]", reported["modal"])["name"],
                ),
            )
            self.assertNotIn("close", cast("dict[str, object]", reported["modal"]))
            self.session_result(session, "wait", "--text", "closed")

            look = self.session_result(session, "look")

            self.assertNotIn("modal", look)
            listed = self.listed(look)
            for name in COVERED:
                self.assertIn(name, listed)
            self.stop_browser(admin_path)

    def test_a_timed_out_click_names_the_modal_covering_the_page(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            admin_path, session = self.open_tab("native.html", NATIVE, "Add Widget")
            add = f"@{snapshot_ref(cast('str', self.session_result(session, 'snapshot', '-i')['content']), 'Add Widget')}"
            self.session_result(session, "wait", "--text", "Sign up")

            error = self.session_error(session, "click", add, "--timeout", "3s")

            self.assertEqual("wait_timeout", error["code"])
            self.assertIn('dialog "Sign up" is open', str(error["detail"]))
            self.stop_browser(admin_path)


if __name__ == "__main__":
    unittest.main()
