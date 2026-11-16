from __future__ import annotations

import time
import unittest
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import (
    RELEASED_SCRIPT,
    CamoufoxLiveHarness,
    snapshot_ref,
)
from tests.live_engines import Engine, engine_neutral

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
    "<script>" + RELEASED_SCRIPT + "const app=document.getElementById('app');"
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
    "if(after)released(after,remove);},__DELAY__);"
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
INVITE = (
    "const invite=document.createElement('button');invite.type='button';"
    "invite.textContent='Invite';document.querySelector('header').append(invite);"
    "invite.addEventListener('click',()=>" + PROMO.removesuffix(";") + ");"
)
TICKING = (
    "const tick=document.createElement('span');document.body.append(tick);"
    "let ticks=0;const ticker=setInterval(()=>{tick.textContent=String(++ticks);},50);"
    "setTimeout(()=>clearInterval(ticker),__DELAY__);"
)
SAVING = "cover('alertdialog','<h2 id=\"title\">Saving your portfolio</h2>','saving');"

NATIVE = (
    "<html><head><title>Native</title></head><body>"
    '<button type="button" id="add">Add Widget</button>'
    '<dialog id="signup"><h2>Sign up</h2><form method="dialog">'
    '<label>Email <input type="email"></label> <button>Subscribe</button>'
    "</form></dialog>"
    "<script>setTimeout(()=>document.getElementById('signup').showModal(),300);"
    "</script></body></html>"
)

TIMED = (
    "<html><head><title>Tiles</title><style>body{margin:0;font-family:sans-serif}"
    "#grid{display:flex;gap:12px;padding:20px}"
    ".tile{width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;"
    "display:flex;align-items:center;justify-content:center}"
    "#promo{position:fixed;inset:0;background:rgba(0,0,0,.4)}"
    "#promo>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}"
    "#promo[hidden]{display:none}"
    '</style></head><body><div id="shell"><div id="grid">'
    '<div class="tile" data-id="about">About</div>'
    '<div class="tile" data-id="projects">Projects</div>'
    '<div class="tile" data-id="contact">Contact</div>'
    '</div><p id="order">about,projects,contact</p></div>'
    '<div id="promo" hidden><div role="dialog" aria-modal="true" '
    'aria-labelledby="promo-title"><h2 id="promo-title">Join our community</h2>'
    '<button id="promo-close" type="button">Close</button></div></div>'
    "<script>"
    "const grid=document.getElementById('grid');"
    "const shell=document.getElementById('shell');"
    "const promo=document.getElementById('promo');"
    "let held=null;let shown=false;"
    "grid.addEventListener('pointerdown',(event)=>{"
    "held=event.target.closest('.tile');"
    "if(!shown){shown=true;setTimeout(()=>{promo.hidden=false;"
    "shell.inert=true;},0);}});"
    "document.addEventListener('pointerup',(event)=>{"
    "if(!held||!promo.hidden){held=null;return;}"
    "const below=document.elementFromPoint(event.clientX,event.clientY);"
    "const over=below&&below.closest('.tile');"
    "if(over&&over!==held)grid.insertBefore(held,over);held=null;"
    "document.getElementById('order').textContent="
    "[...grid.children].map((tile)=>tile.dataset.id).join(',');});"
    "document.getElementById('promo-close').addEventListener('click',()=>{"
    "promo.hidden=true;shell.inert=false;});"
    "</script></body></html>"
)


PURPOSES = ("Mesure d'audience", "Personnalisation", "Publicité")
CONSENT = (
    '<html><head><meta charset="utf-8"><title>Clinic</title><style>'
    "body{margin:0;font-family:sans-serif}"
    ".layer{position:fixed;inset:0;background:rgba(0,0,0,.4)}"
    "#preferences{z-index:2}#notice{z-index:1}"
    ".view{position:fixed;left:20%;top:5%;width:60%;background:#fff;padding:16px}"
    "</style></head><body>"
    '<div id="app"><button type="button" id="book">Prendre rendez-vous</button>'
    '<p id="status">clinic ready</p></div>'
    '<div id="preferences" class="layer"><div class="view" role="dialog" '
    'aria-modal="true" aria-labelledby="preferences-title">'
    '<h2 id="preferences-title">Vos données, vos choix</h2>'
    '<button type="button" aria-label="fermer et revenir à la vue de gestion de '
    'consentement">×</button>'
    + "".join(
        f'<div role="radiogroup" aria-label="{purpose}"><span>{purpose}</span> '
        f'<button type="button" role="radio" aria-checked="false" '
        f'aria-label="Refuser {purpose}" data-purpose="{purpose}" '
        f'data-choice="refuse">Refuser</button> '
        f'<button type="button" role="radio" aria-checked="false" '
        f'aria-label="Accepter {purpose}" data-purpose="{purpose}" '
        f'data-choice="accept">Accepter</button></div>'
        for purpose in PURPOSES
    )
    + '<button type="button" id="save" disabled>Enregistrer vos préférences et '
    "fermer</button></div></div>"
    '<div id="notice" class="layer"><div class="view" role="dialog" '
    'aria-modal="true" aria-label="Gestion du consentement">'
    "<h2>Nous respectons votre vie privée</h2>"
    '<button type="button">En savoir plus: Configurer vos consentements</button> '
    '<button type="button" id="reject" aria-label="Refuser: Refuser notre '
    'traitement des données et fermer">Refuser</button> '
    '<button type="button" id="accept" aria-label="Accepter: Accepter notre '
    'traitement des données et fermer">Accepter</button></div></div>'
    "<script>"
    "const app=document.getElementById('app');app.inert=true;"
    "const status=document.getElementById('status');"
    "const save=document.getElementById('save');"
    "const choices=new Map();"
    "const finish=(result)=>{document.getElementById('preferences').remove();"
    "document.getElementById('notice').remove();app.inert=false;"
    "status.textContent='consent '+result;};"
    "const choose=(radio)=>{for(const other of radio.parentNode.querySelectorAll("
    "'[role=radio]'))other.setAttribute('aria-checked',String(other===radio));"
    "choices.set(radio.dataset.purpose,radio.dataset.choice);"
    "save.disabled=choices.size<" + str(len(PURPOSES)) + ";};"
    "for(const radio of document.querySelectorAll('[role=radio]'))"
    "radio.addEventListener('click',()=>choose(radio));"
    "choose(document.querySelector('[data-purpose=Publicité][data-choice=refuse]'));"
    "save.addEventListener('click',()=>finish([...choices.values()]"
    ".includes('accept')?'accepted':'refused'));"
    "document.getElementById('reject').addEventListener('click',"
    "()=>finish('refused'));"
    "document.getElementById('accept').addEventListener('click',"
    "()=>finish('accepted'));"
    "document.getElementById('book').addEventListener('click',()=>{"
    "status.textContent='booking opened';});"
    "</script></body></html>"
)
HANDLER_MS = 4_000
HANDLED_CONSENT = CONSENT.replace(
    '<p id="status">clinic ready</p>',
    '<p id="status">clinic ready</p><p id="race">no race</p>',
).replace(
    "</script>",
    "const handler=document.createElement('div');"
    "handler.className='ConsentOMatic-Progress-Dialog-Modal';"
    "document.body.append(handler);"
    f"setTimeout(()=>handler.remove(),{HANDLER_MS});"
    "document.addEventListener('click',()=>{if(handler.isConnected)"
    "document.getElementById('race').textContent='raced the handler';},true);"
    "</script>",
)


CLOSE_BUTTON = '<button id="promo-close" type="button">Close</button>'
SHEET_BUTTONS = (
    '<label>Role <input type="text" value="Designer"></label> '
    '<button id="promo-close" type="button">Cancel</button> '
    '<button type="button">Save</button>'
)


def invite(
    block: str,
    *,
    backdrop: bool = True,
    title: str = "Join our community",
    controls: str = CLOSE_BUTTON,
    after_ms: int = 0,
) -> str:
    opens = "promo.hidden=false;" + block
    if after_ms:
        opens = f"setTimeout(()=>{{{opens}}},{after_ms});"
    placed = "inset:0;background:rgba(0,0,0,.4)" if backdrop else "right:0;bottom:0"
    return (
        "<html><head><title>Invite</title><style>"
        f"#promo{{position:fixed;{placed}}}"
        "#promo>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}"
        "#promo[hidden]{display:none}</style></head><body>"
        '<div id="shell"><button type="button" id="invite">Invite</button> '
        '<button type="button" id="add">Add Widget</button>'
        '<p id="status">editor ready</p></div>'
        '<div id="promo" hidden><div role="dialog" aria-modal="true" '
        f'aria-labelledby="promo-title"><h2 id="promo-title">{title}</h2>'
        f"{controls}</div></div>"
        "<script>"
        "const shell=document.getElementById('shell');"
        "const promo=document.getElementById('promo');"
        "document.getElementById('add').addEventListener('click',()=>{"
        "document.getElementById('status').textContent='widget added';});"
        "document.getElementById('invite').addEventListener('click',()=>{"
        + opens
        + "});"
        "document.getElementById('promo-close')?.addEventListener('click',()=>{"
        "promo.hidden=true;shell.inert=false;});"
        "</script></body></html>"
    )


def editor(cover: str, delay_ms: int) -> str:
    return EDITOR.replace("__COVER__", cover).replace("__DELAY__", str(delay_ms))


@engine_neutral
class CamoufoxModalTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def open_tab(self, name: str, source: str, ready: str) -> str:
        self.start_browser()
        session = self.session_name()
        self.session_result(session, "tab", "new", self.fixture_url(name, source))
        self.session_result(session, "wait", "--text", ready)
        return session

    def listed(self, look: dict[str, object]) -> dict[str, str]:
        rows = cast("list[dict[str, str]]", look["refs"])
        return {row["name"]: row["ref"] for row in rows if row.get("name")}

    def test_a_consent_dialog_left_half_done_is_refused_and_frees_the_page(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("consent.html", CONSENT, "Vos données, vos choix")

            read = self.session_result(session, "read")

            self.assertEqual(
                [
                    {
                        "role": "dialog",
                        "name": "Gestion du consentement",
                        "consent": "refused",
                    }
                ],
                read["modal_dismissed"],
            )
            self.assertNotIn("modal", read)
            self.assertIn("consent refused", cast("str", read["content"]))
            listed = self.listed(self.session_result(session, "look"))
            self.session_result(session, "click", listed["Prendre rendez-vous"])
            self.session_result(session, "wait", "--text", "booking opened")
            self.stop_browser()

    def test_a_consent_dialog_is_left_alone_while_the_consent_handler_works(
        self,
    ) -> None:
        if self.engine.name is Engine.CAMOUFOX:
            self.skipTest(
                "only the Firefox driver reads the consent handler's progress"
            )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
                "handled.html", HANDLED_CONSENT, "Vos données, vos choix"
            )

            read = self.session_result(session, "read")

            content = cast("str", read["content"])
            [dismissed] = cast("list[dict[str, str]]", read["modal_dismissed"])
            self.assertEqual("refused", dismissed["consent"])
            self.assertIn("consent refused", content)
            self.assertIn("no race", content)
            self.stop_browser()

    def test_a_delayed_promotion_is_dismissed_before_the_look_and_reported(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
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
            self.stop_browser()

    def test_a_promotion_that_opens_while_the_look_settles_is_dismissed(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
                "late.html", editor(TICKING + PROMO, 1500), "editor ready"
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
            self.stop_browser()

    def test_a_form_modal_is_reported_with_its_refs_and_left_open(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
                "waitlist.html", editor(WAITLIST, 300), "Join the waitlist"
            )

            missed = self.session_error(
                session, "find", "role", "button", "--name", "Add Widget"
            )
            plain = self.cli(session, "find", "role", "button", "--name", "Add Widget")
            snapshot = self.session_result(session, "snapshot", "-i")

            self.assertEqual("not_found", missed["code"])
            self.assertIn(
                'dialog "Join the waitlist" is open and', str(missed["detail"])
            )
            self.assertEqual(1, plain.returncode)
            content = cast("str", snapshot["content"])
            self.assertIn('textbox "Email"', content)
            snapshot_modal = cast("dict[str, object]", snapshot["modal"])
            self.assertEqual(
                f"@{snapshot_ref(content, 'button "Close"')}", snapshot_modal["close"]
            )
            self.assertEqual("", plain.stdout)
            self.assertIn(
                "no matches: --name must match the whole name, ignoring case; "
                'dialog "Join the waitlist" is open',
                plain.stderr,
            )
            self.assertIn("close it with: betake click @e", plain.stderr)

            closed = self.session_result(session, "click", str(snapshot_modal["close"]))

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
            self.stop_browser()

    def test_a_dialog_holding_a_vendor_challenge_frame_stays_open(self) -> None:
        frame_url = self.fixture_url(
            "puzzle-frame.html",
            '<html><body><button type="button">Slide to verify</button></body></html>',
        ).replace("127.0.0.1", "static.geetest.com.localhost")
        controls = (
            f'<iframe src="{frame_url}?widget=geetest_v4" width="300" '
            f'height="120"></iframe>{CLOSE_BUTTON}'
        )
        puzzle = invite(
            "shell.inert=true;",
            title="Verify you are human",
            controls=controls,
            after_ms=1500,
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("puzzle.html", puzzle, "editor ready")
            listed = self.listed(self.session_result(session, "look"))
            self.session_result(session, "click", listed["Invite"])
            self.session_result(session, "wait", "--text", "Verify you are human")

            look = self.session_result(session, "look")
            snapshot = self.session_result(session, "snapshot", "-i")

            self.assertNotIn("modal_dismissed", look)
            self.assertNotIn("modal_dismissed", snapshot)
            look_modal = cast("dict[str, object]", look["modal"])
            self.assertEqual("Verify you are human", look_modal["name"])
            self.assertIn("close", look_modal)
            content = cast("str", snapshot["content"])
            self.assertIn('button "Slide to verify"', content)
            snapshot_modal = cast("dict[str, object]", snapshot["modal"])
            self.assertEqual("Verify you are human", snapshot_modal["name"])
            self.assertEqual(
                f"@{snapshot_ref(content, 'button "Close"')}", snapshot_modal["close"]
            )
            self.stop_browser()

    def test_the_look_after_a_modal_closes_waits_for_the_page_behind_it(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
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
            self.pages.release("saving")
            self.session_result(session, "wait", "--text", "closed")

            look = self.session_result(session, "look")

            self.assertNotIn("modal", look)
            listed = self.listed(look)
            for name in COVERED:
                self.assertIn(name, listed)
            self.stop_browser()

    def test_a_native_modal_is_named_by_a_timed_out_wait_and_a_covered_click(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("native.html", NATIVE, "Add Widget")
            add = f"@{snapshot_ref(cast('str', self.session_result(session, 'snapshot', '-i')['content']), 'Add Widget')}"
            self.session_result(session, "wait", "--text", "Sign up")

            timed_out = self.session_error(
                session, "wait", "--text", "widget added", "--timeout", "3s"
            )
            covered = self.session_error(session, "click", add, "--timeout", "20s")

            self.assertEqual("wait_timeout", timed_out["code"])
            self.assertIn('dialog "Sign up" is open', str(timed_out["detail"]))
            self.assertEqual("covered_by_modal", covered["code"])
            self.assertEqual(
                f'{add} is covered by the modal: dialog "Sign up" is open and '
                "1 control behind it is inert; it has no close control",
                covered["detail"],
            )
            self.stop_browser()

    def test_a_click_behind_a_kept_modal_fails_at_once_and_leaves_it_open(
        self,
    ) -> None:
        pages = (
            ("pointerless.html", editor(INVITE, 0), "Fastfolio has a Discord"),
            ("inert.html", invite("shell.inert=true;"), "Join our community"),
            ("overlay.html", invite(""), "Join our community"),
        )
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("blank.html", "<p>ready</p>", "ready")
            for name, source, title in pages:
                with self.subTest(page=name):
                    self.session_result(
                        session, "tab", "new", self.fixture_url(name, source)
                    )
                    self.session_result(session, "wait", "--text", "editor ready")
                    listed = self.listed(self.session_result(session, "look"))
                    opened = self.session_result(session, "click", listed["Invite"])
                    modal = cast("dict[str, object]", opened["modal"])
                    self.assertEqual(title, modal["name"])

                    started = time.monotonic()
                    error = self.session_error(
                        session, "click", listed["Add Widget"], "--timeout", "20s"
                    )
                    elapsed = time.monotonic() - started

                    self.assertEqual("covered_by_modal", error["code"])
                    self.assertLess(elapsed, 5.0)
                    detail = str(error["detail"])
                    self.assertIn(f'dialog "{title}" is open', detail)
                    self.assertIn(
                        f"close it with: betake click {modal['close']}", detail
                    )
                    look = self.session_result(session, "look")
                    self.assertNotIn("modal_dismissed", look)
                    self.assertEqual(
                        title, cast("dict[str, object]", look["modal"])["name"]
                    )
                    self.assertNotIn(
                        "widget added", str(self.session_result(session, "read"))
                    )
            self.stop_browser()

    def test_a_click_behind_a_sheet_without_a_close_control_fails_at_once(
        self,
    ) -> None:
        sheet = invite("shell.inert=true;", title="Experience", controls=SHEET_BUTTONS)
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("sheet.html", sheet, "editor ready")
            listed = self.listed(self.session_result(session, "look"))
            opened = self.session_result(session, "click", listed["Invite"])
            modal = cast("dict[str, object]", opened["modal"])
            self.assertEqual("Experience", modal["name"])
            self.assertNotIn("close", modal)

            started = time.monotonic()
            error = self.session_error(
                session, "click", listed["Add Widget"], "--timeout", "20s"
            )
            elapsed = time.monotonic() - started

            self.assertEqual("covered_by_modal", error["code"])
            self.assertLess(elapsed, 5.0)
            self.assertRegex(
                str(error["detail"]),
                rf"^{listed['Add Widget']} is covered by the modal: dialog "
                r'"Experience" is open and \d+ controls behind it are inert; '
                r"it has no close control$",
            )
            look = self.session_result(session, "look")
            self.assertNotIn("modal_dismissed", look)
            self.assertEqual(
                "Experience", cast("dict[str, object]", look["modal"])["name"]
            )
            self.assertNotIn("widget added", str(self.session_result(session, "read")))
            self.stop_browser()

    def test_a_declared_modal_without_a_backdrop_lets_a_visible_click_through(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab(
                "corner.html", invite("", backdrop=False), "editor ready"
            )
            listed = self.listed(self.session_result(session, "look"))
            opened = self.session_result(session, "click", listed["Invite"])
            self.assertEqual(
                "Join our community",
                cast("dict[str, object]", opened["modal"])["name"],
            )

            self.session_result(session, "click", listed["Add Widget"])

            self.session_result(session, "wait", "--text", "widget added")
            self.stop_browser()

    def test_a_drag_a_timed_modal_interrupts_reports_that_it_moved_nothing(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("timed.html", TIMED, "about,projects,contact")
            listed = self.listed(self.session_result(session, "look"))

            interrupted = self.session_result(
                session, "drag", listed["Contact"], listed["About"]
            )

            self.assertIs(True, interrupted["no_effect"])
            self.assertNotIn("moved", interrupted)
            self.assertEqual(
                "Join our community",
                cast("dict[str, object]", interrupted["modal"])["name"],
            )
            plain = self.cli(session, "look")
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertIn('dismissed dialog "Join our community"', plain.stdout)
            self.session_result(session, "wait", "--text", "about,projects,contact")
            listed = self.listed(self.session_result(session, "look"))
            moved = self.session_result(
                session, "drag", listed["Contact"], listed["About"]
            )
            self.assertIn("moved", moved)
            self.assertNotIn("no_effect", moved)
            self.session_result(session, "wait", "--text", "contact,about,projects")
            self.stop_browser()

    def test_the_close_a_drag_report_prints_closes_the_promotion(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("timed.html", TIMED, "about,projects,contact")
            listed = self.listed(self.session_result(session, "look"))
            interrupted = self.session_result(
                session, "drag", listed["Contact"], listed["About"]
            )
            close = cast("dict[str, object]", interrupted["modal"])["close"]
            assert isinstance(close, str)

            started = time.monotonic()
            closing = self.cli(session, "click", close)
            closed = self.session_result(session, "look")
            elapsed = time.monotonic() - started

            self.assertEqual(0, closing.returncode, closing.stderr)
            self.assertLess(elapsed, 5.0)
            self.assertIn('dialog "Join our community" closed', closing.stdout)
            self.assertNotIn("dismissed", closing.stdout)
            self.assertNotIn("modal", closed)
            self.assertNotIn("modal_dismissed", closed)
            moved = self.session_result(
                session, "drag", listed["Contact"], listed["About"]
            )
            self.assertIn("moved", moved)
            self.session_result(session, "wait", "--text", "contact,about,projects")
            self.stop_browser()

    def test_a_ref_inside_a_dismissed_promotion_fails_at_once_and_names_it(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_tab("timed.html", TIMED, "about,projects,contact")
            listed = self.listed(self.session_result(session, "look"))
            interrupted = self.session_result(
                session, "drag", listed["Contact"], listed["About"]
            )
            close = cast("dict[str, object]", interrupted["modal"])["close"]
            assert isinstance(close, str)
            look = self.session_result(session, "look")
            self.assertEqual(
                [{"role": "dialog", "name": "Join our community"}],
                look["modal_dismissed"],
            )

            started = time.monotonic()
            error = self.session_error(session, "click", close, "--timeout", "20s")
            elapsed = time.monotonic() - started

            self.assertEqual("stale_ref", error["code"])
            self.assertLess(elapsed, 5.0)
            self.assertEqual(
                'ref is stale: betake dismissed dialog "Join our community", '
                "which held it",
                error["detail"],
            )
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
