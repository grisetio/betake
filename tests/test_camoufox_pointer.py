from __future__ import annotations

import os
import unittest

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

CANVAS = (
    "<html><head><title>Canvas</title><style>body{margin:0}"
    "#board{position:absolute;left:40px;top:40px;width:400px;height:200px;"
    "cursor:pointer}</style></head><body>"
    '<canvas id="board" width="400" height="200"></canvas>'
    '<p id="status" style="position:absolute;top:260px">idle</p>'
    "<script>"
    "const board=document.getElementById('board');"
    "const paint=board.getContext('2d');"
    "paint.fillStyle='#2a6';paint.fillRect(0,0,200,200);"
    "paint.fillStyle='#a26';paint.fillRect(200,0,200,200);"
    "board.addEventListener('click',(event)=>{"
    "document.getElementById('status').textContent="
    "event.offsetX<200?'left side':'right side';});"
    "</script></body></html>"
)

TILES = (
    "<html><head><title>Tiles</title><style>body{margin:0;font-family:sans-serif}"
    "#grid{display:flex;gap:12px;padding:20px}"
    ".tile{width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;"
    "display:flex;align-items:center;justify-content:center}"
    '</style></head><body><div id="grid">'
    '<div class="tile" data-id="about">About</div>'
    '<div class="tile" data-id="projects">Projects</div>'
    '<div class="tile" data-id="contact">Contact</div>'
    '</div><p id="order">about,projects,contact</p>'
    "<script>"
    "const grid=document.getElementById('grid');let held=null;"
    "grid.addEventListener('pointerdown',(event)=>{"
    "held=event.target.closest('.tile');});"
    "document.addEventListener('pointerup',(event)=>{"
    "if(!held)return;"
    "const below=document.elementFromPoint(event.clientX,event.clientY);"
    "const over=below&&below.closest('.tile');"
    "if(over&&over!==held)grid.insertBefore(held,over);held=null;"
    "document.getElementById('order').textContent="
    "[...grid.children].map((tile)=>tile.dataset.id).join(',');});"
    "</script></body></html>"
)

SLIDER = (
    '<html><head><title>Slider</title></head><body style="margin:0">'
    '<label style="display:block;margin:20px">Volume '
    '<input id="volume" type="range" min="0" max="100" value="0" '
    'style="width:200px;margin:0;padding:0"></label>'
    "</body></html>"
)

MODAL = (
    "<html><head><title>Modal</title><style>"
    "#promo{position:fixed;inset:0;background:rgba(0,0,0,.5)}"
    "#promo[hidden]{display:none}</style></head><body>"
    '<p id="status">open</p><div id="promo"><p>Sale!</p></div>'
    "<script>"
    "document.addEventListener('keydown',(event)=>{"
    "if(event.key==='Escape'){document.getElementById('promo').hidden=true;"
    "document.getElementById('status').textContent='closed';}});"
    "</script></body></html>"
)

LAYERED = (
    "<html><head><title>Layered</title><style>body{margin:0}"
    "#tile{position:absolute;left:20px;top:20px;width:300px;height:160px;"
    "background:#9ad;cursor:grab}"
    "#toolbar{position:absolute;left:220px;top:24px;display:flex;gap:4px}"
    "#toolbar span{display:block;width:24px;height:24px;background:#333;"
    "cursor:pointer}</style></head><body>"
    '<div id="tile"></div><div id="toolbar"><span id="wide"></span>'
    '<span id="tall"></span></div><p id="status" style="margin-top:200px">idle</p>'
    "<script>"
    "document.getElementById('tall').addEventListener('click',()=>{"
    "document.getElementById('status').textContent='tall chosen';});"
    "</script></body></html>"
)

UNMARKED = (
    "<html><head><title>Unmarked</title><style>body{margin:0;height:3000px}"
    "#upper,#lower{position:absolute;left:0;width:50vw;height:200px}"
    "#upper{top:0;background:#c84}#lower{top:300px;background:#48c}"
    "#status{position:fixed;right:20px;bottom:20px}"
    "</style></head><body>"
    '<div id="upper"></div><div id="lower"></div><p id="status">idle</p>'
    "<script>"
    "const status=document.getElementById('status');"
    "for(const id of ['upper','lower']){document.getElementById(id)"
    ".addEventListener('click',()=>{status.textContent=id+' hit';});}"
    "</script></body></html>"
)

RESIZING = (
    "<html><head><title>Resizing</title><style>body{margin:0;height:3000px}"
    "#tile{position:absolute;left:20px;top:20px;width:200px;height:100px;"
    "background:#9ad;cursor:grab}"
    "#tile.big{left:50px;width:400px;height:200px}"
    "#jump{position:absolute;left:20px;top:400px}"
    "</style></head><body>"
    '<div id="tile"></div><button id="jump" type="button">Jump</button>'
    "<script>"
    "document.getElementById('tile').addEventListener('click',(event)=>{"
    "event.currentTarget.classList.toggle('big');});"
    "document.getElementById('jump').addEventListener('click',()=>{"
    "window.scrollTo(0,500);});"
    "</script></body></html>"
)

SORTABLE = (
    "<html><head><title>Sortable</title><style>body{margin:0;font-family:sans-serif}"
    "#list{padding:20px}.item{width:240px;height:48px;margin:8px 0;background:#ddd;"
    "cursor:grab;user-select:none;touch-action:none}"
    '</style></head><body><div id="list">'
    '<div class="item" data-id="one">One</div>'
    '<div class="item" data-id="two">Two</div>'
    '<div class="item" data-id="three">Three</div>'
    '</div><p id="order">one,two,three</p>'
    "<script>"
    "const list=document.getElementById('list');let pending=null;let active=null;"
    "list.addEventListener('pointerdown',(event)=>{"
    "const item=event.target.closest('.item');if(!item)return;"
    "const x=event.clientX,y=event.clientY;"
    "pending={item,x,y,timer:setTimeout(()=>{active=item;"
    "item.setPointerCapture(event.pointerId);pending=null;},250)};});"
    "document.addEventListener('pointermove',(event)=>{"
    "if(pending&&Math.hypot(event.clientX-pending.x,event.clientY-pending.y)>5){"
    "clearTimeout(pending.timer);pending=null;}});"
    "document.addEventListener('pointerup',(event)=>{"
    "if(pending){clearTimeout(pending.timer);pending=null;}"
    "if(!active)return;"
    "const over=document.elementsFromPoint(event.clientX,event.clientY)"
    ".map((node)=>node.closest&&node.closest('.item'))"
    ".find((node)=>node&&node!==active);"
    "if(over)list.insertBefore(active,over);active=null;"
    "document.getElementById('order').textContent="
    "[...list.children].map((node)=>node.dataset.id).join(',');});"
    "</script></body></html>"
)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox pointer tests",
)
class CamoufoxPointerTests(CamoufoxLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def opened(self, name: str, source: str) -> str:
        url = self.fixture_url(name, source)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        self.start_browser(admin_path)
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        return session

    def zoom_of(self, session: str, ref: str) -> float:
        looked = self.session_result(session, "look", ref)
        return float(str(looked["zoom"]))

    def test_a_click_lands_on_the_point_seen_in_the_refs_look(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("canvas.html", CANVAS)
            self.session_result(session, "look")
            scoped = self.session_result(session, "look", "@e1")
            assert isinstance(scoped, dict)
            self.assertEqual((1280, 640), (scoped["width"], scoped["height"]))

            self.session_result(session, "click", "@e1", "--at", "960,320")
            self.session_result(session, "wait", "--text", "right side")
            self.session_result(session, "click", "@e1", "--at", "128,320")
            self.session_result(session, "wait", "--text", "left side")
            self.assertEqual(
                "invalid_target",
                self.session_error(session, "click", "@e1", "--at", "1300,10")["code"],
            )

    def test_a_drag_onto_another_tile_reorders_the_grid(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("tiles.html", TILES)
            self.session_result(session, "look")

            self.session_result(session, "drag", "@e3", "@e1")

            self.session_result(session, "wait", "--text", "contact,about,projects")

    def test_a_drag_without_a_ref_moves_between_points_of_the_pages_look(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("tiles.html", TILES)
            looked = self.session_result(session, "look", "--no-marks")
            assert isinstance(looked, dict)
            centers = {
                str(listed["name"]): (
                    listed["box"][0] + listed["box"][2] // 2,
                    listed["box"][1] + listed["box"][3] // 2,
                )
                for listed in looked["refs"]
            }
            start, end = centers["Contact"], centers["About"]

            self.session_result(
                session,
                "drag",
                "--from",
                f"{start[0]},{start[1]}",
                "--to",
                f"{end[0]},{end[1]}",
            )

            self.session_result(session, "wait", "--text", "contact,about,projects")

    def test_a_slider_drag_by_an_offset_sets_its_value(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("slider.html", SLIDER)
            self.session_result(session, "snapshot", "-i")
            zoom = self.zoom_of(session, "@e1")

            self.session_result(
                session,
                "drag",
                "@e1",
                "--from",
                f"{round(4 * zoom)},{round(8 * zoom)}",
                "--by",
                f"{round(100 * zoom)},0",
            )

            value = self.session_result(session, "get", "value", "@e1")
            assert isinstance(value, dict)
            self.assertTrue(40 <= int(str(value["value"])) <= 60, value)

    def test_escape_without_a_ref_reaches_the_page(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("modal.html", MODAL)

            self.session_result(session, "press", "Escape")

            self.session_result(session, "wait", "--text", "closed")

    def test_a_point_click_presses_whatever_is_on_top_there(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("layered.html", LAYERED)
            self.session_result(session, "look")
            zoom = self.zoom_of(session, "@e1")

            self.session_result(
                session,
                "click",
                "@e1",
                "--at",
                f"{round(240 * zoom)},{round(16 * zoom)}",
            )

            self.session_result(session, "wait", "--text", "tall chosen")

    def test_a_drag_holds_long_enough_for_delay_activated_sorting(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("sortable.html", SORTABLE)
            self.session_result(session, "look")

            self.session_result(session, "drag", "@e3", "@e1")

            self.session_result(session, "wait", "--text", "three,one,two")

    def test_a_click_without_a_ref_lands_on_the_point_seen_in_the_pages_look(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("unmarked.html", UNMARKED)
            self.assertEqual(
                "invalid_target",
                self.session_error(session, "click", "--at", "20,20")["code"],
            )
            self.session_result(session, "look")

            self.session_result(session, "click", "--at", "20,20")
            self.session_result(session, "wait", "--text", "upper hit")

            self.session_result(session, "scroll", "down", "300")
            scrolled = self.session_error(session, "click", "--at", "20,20")
            self.assertEqual("invalid_target", scrolled["code"])
            self.assertIn("run look again", scrolled["detail"])

            self.session_result(session, "look")
            self.session_result(session, "click", "--at", "20,20")
            self.session_result(session, "wait", "--text", "lower hit")

    def test_reports_say_when_the_page_scrolled_or_the_ref_moved_or_resized(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.opened("resizing.html", RESIZING)
            self.session_result(session, "look")

            resized = self.session_result(session, "click", "@e2")
            scrolled = self.session_result(session, "click", "@e1")

        self.assertEqual(
            {
                "changed": True,
                "moved": {"ref": "@e2", "by": [30, 0]},
                "resized": {"ref": "@e2", "from": [200, 100], "to": [400, 200]},
            },
            resized,
        )
        self.assertEqual({"changed": True, "scrolled": [0, 500]}, scrolled)
