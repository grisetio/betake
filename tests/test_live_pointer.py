from __future__ import annotations

import itertools
import math
import re
import unittest
from pathlib import Path
from typing import TypedDict, cast

from betake.device_identity import WINDOW_WIDTH
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import Platform, engine_neutral, quarantined
from tests.live_support import (
    looked_refs,
)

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

TALL_CANVAS = (
    "<html><head><title>Tall canvas</title><style>body{margin:0}"
    "#board{display:block;width:400px;height:3000px;cursor:pointer}</style></head>"
    '<body><canvas id="board" width="400" height="3000"></canvas></body></html>'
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

GEOMETRY = (
    "<html><head><title>Geometry</title><style>"
    "body{margin:0;height:3000px;font-family:sans-serif}"
    "#tile{position:absolute;left:20px;top:20px;width:200px;height:100px;"
    "background:#9ad;cursor:grab}"
    "#tile.big{width:400px;height:200px}#tile.shifted{left:300px}"
    "#controls{position:absolute;left:20px;top:240px}"
    "#list{position:absolute;left:20px;top:300px;width:200px;height:120px;"
    "overflow:auto}#list button{display:block;width:180px;height:40px}"
    "#handle{position:absolute;left:500px;top:300px;width:80px;height:80px;"
    "background:#d9a;cursor:grab}"
    "</style></head><body>"
    '<div id="tile"></div><div id="controls">'
    '<button id="grow" type="button">Grow</button>'
    '<button id="shift" type="button">Shift</button>'
    '<button type="button">Nothing</button>'
    '<button id="roll" type="button">Roll</button>'
    '<button id="ask" type="button">Ask</button></div>'
    '<div id="list">'
    + "".join(f'<button type="button">Item {index}</button>' for index in range(1, 7))
    + '</div><div id="handle"></div>'
    "<script>"
    "const tile=document.getElementById('tile');"
    "document.getElementById('grow').addEventListener('click',()=>{"
    "tile.classList.toggle('big');});"
    "document.getElementById('shift').addEventListener('click',()=>{"
    "tile.classList.toggle('shifted');});"
    "document.getElementById('roll').addEventListener('click',()=>{"
    "document.getElementById('list').scrollTop=80;});"
    "document.getElementById('ask').addEventListener('click',()=>{"
    "tile.classList.toggle('shifted');window.scrollTo(0,200);"
    "confirm('Keep the move?');});"
    "const handle=document.getElementById('handle');let held=false;"
    "handle.addEventListener('pointerdown',()=>{held=true;});"
    "window.addEventListener('pointermove',()=>{"
    "if(held&&window.scrollY===0){window.scrollTo(0,330);}});"
    "window.addEventListener('pointerup',()=>{held=false;});"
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

FREE = (
    "<html><head><title>Free</title><style>body{margin:0}"
    "#tile{position:absolute;left:300px;top:200px;width:160px;height:90px;"
    "background:#9ad;cursor:grab;touch-action:none;user-select:none}"
    '</style></head><body><div id="tile"></div>'
    "<script>"
    "const tile=document.getElementById('tile');let held=null;"
    "tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,"
    "y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});"
    "document.addEventListener('pointermove',(event)=>{if(!held)return;"
    "tile.style.left=held.left+event.clientX-held.x+'px';"
    "tile.style.top=held.top+event.clientY-held.y+'px';});"
    "document.addEventListener('pointerup',()=>{held=null;});"
    "</script></body></html>"
)

MARKER = (
    "<html><head><title>Marker</title><style>body{margin:0}"
    "#board{position:absolute;left:40px;top:40px;width:300px;height:200px;"
    "background:#9ad}.dot{position:absolute;width:16px;height:16px;"
    "margin:-8px 0 0 -8px;border-radius:8px;background:#d33}"
    '</style></head><body><div id="board"></div>'
    "<script>"
    "const board=document.getElementById('board');"
    "board.addEventListener('click',(event)=>{"
    "const dot=document.createElement('div');dot.className='dot';"
    "dot.style.left=event.offsetX+'px';dot.style.top=event.offsetY+'px';"
    "board.appendChild(dot);});"
    "</script></body></html>"
)

POINTS = (
    "<html><head><title>Points</title><style>"
    "body{margin:0;height:100vh;background:#eee}"
    "#status{position:absolute;left:600px;top:400px}</style></head><body>"
    '<p id="status">idle</p>'
    "<script>"
    "document.body.addEventListener('click',(event)=>{"
    "document.getElementById('status').textContent="
    "'at '+event.clientX+','+event.clientY;});"
    "</script></body></html>"
)

HELD = FREE.replace(
    '<div id="tile"></div>', '<div id="tile"></div><p id="status">idle</p>'
).replace(
    "document.addEventListener('pointerup',()=>{held=null;});",
    "tile.addEventListener('pointerdown',()=>{"
    "document.getElementById('status').textContent='pressed';});"
    "document.addEventListener('pointerup',(event)=>{held=null;"
    "document.getElementById('status').textContent="
    "'released at '+event.clientX+','+event.clientY;});",
)

TRACED = (
    HELD.replace('<p id="status">', '<p id="press">idle</p><p id="status">')
    .replace(
        "document.getElementById('status').textContent='pressed';",
        "document.getElementById('press').textContent="
        "'pressed at '+event.clientX+','+event.clientY;",
    )
    .replace(
        "tile.addEventListener('pointerdown',()=>{",
        "tile.addEventListener('pointerdown',(event)=>{",
    )
)

GEARED = (
    "<html><head><title>Geared</title><style>body{margin:0}"
    "#handle{position:absolute;left:300px;top:320px;width:80px;height:40px;"
    "background:#36c;cursor:grab;touch-action:none;user-select:none}"
    "#piece{position:absolute;left:300px;top:120px;width:60px;height:60px;"
    "background:#c63;cursor:pointer}"
    '</style></head><body><div id="piece"></div><div id="handle"></div>'
    "<script>"
    "const handle=document.getElementById('handle');"
    "const piece=document.getElementById('piece');let held=null;"
    "handle.addEventListener('pointerdown',(event)=>{held={x:event.clientX,"
    "handle:handle.offsetLeft,piece:piece.offsetLeft};});"
    "document.addEventListener('pointermove',(event)=>{if(!held)return;"
    "const moved=event.clientX-held.x;"
    "handle.style.left=held.handle+moved+'px';"
    "piece.style.left=held.piece+moved*1.06+'px';});"
    "document.addEventListener('pointerup',()=>{held=null;});"
    "</script></body></html>"
)

PARTLY = FREE.replace("top:200px", "top:calc(100vh - 54px)").replace(
    "body{margin:0}", "body{margin:0;height:2400px}"
)

CENTRE_IN_VIEW = FREE.replace(
    "top:200px;width:160px;height:90px",
    "top:calc(100vh - 100px);width:160px;height:160px",
).replace("body{margin:0}", "body{margin:0;height:2400px}")

CENTRE_BELOW_VIEW = CENTRE_IN_VIEW.replace("100vh - 100px", "100vh - 40px")


SHAPES = (
    "<html><head><title>Shapes</title><style>body{margin:0}"
    "#field{position:absolute;left:0;top:0;width:800px;height:400px;"
    "background:repeating-linear-gradient(45deg,#7a9 0 14px,#596 14px 30px)}"
    '</style></head><body><svg id="field" width="800" height="400">'
    '<g fill="rgba(255,255,255,.6)" stroke="#fff" stroke-width="2">'
    '<rect x="40" y="150" width="60" height="60"/>'
    '<circle cx="100" cy="180" r="14"/></g>'
    '<g fill="rgba(0,0,0,.45)" stroke="#eee" stroke-width="2">'
    '<rect x="300" y="150" width="60" height="60"/>'
    '<circle cx="330" cy="150" r="14"/>'
    '<rect x="560" y="152" width="60" height="60"/>'
    '<circle cx="620" cy="182" r="14"/></g>'
    "</svg></body></html>"
)

SYMBOLS = (
    "<html><head><title>Symbols</title><style>body{margin:0}"
    "svg{position:absolute;left:0;top:0}</style></head><body>"
    '<svg width="800" height="480" font-family="sans-serif" font-weight="bold" '
    'text-anchor="middle" dominant-baseline="central">'
    '<rect width="800" height="360" fill="#596"/>'
    '<g stroke="#7a9" stroke-width="14">'
    '<path d="M0 60 L800 300 M0 300 L800 20 M120 0 L640 360"/></g>'
    '<text x="200" y="150" font-size="56" fill="#fd3" '
    'transform="rotate(30 200 150)">F</text>'
    '<text x="380" y="110" font-size="56" fill="#fd3" '
    'transform="rotate(10 380 110)">K</text>'
    '<text x="560" y="230" font-size="56" fill="#fd3" '
    'transform="rotate(-45 560 230)">4</text>'
    '<rect y="400" width="200" height="70" fill="#fff"/>'
    '<text x="60" y="435" font-size="32" fill="#36d">F</text>'
    '<text x="130" y="435" font-size="32" fill="#36d">4</text>'
    "</svg></body></html>"
)

ROUND = (
    "<html><head><title>Round</title><style>body{margin:0}"
    ".scene{position:absolute;left:0;top:0;width:800px;height:480px;background:"
    "radial-gradient(circle at 30% 40%,#e33 0 60px,transparent 61px),"
    "radial-gradient(circle at 62% 38%,#3c6 0 70px,transparent 71px),"
    "linear-gradient(35deg,#224 0 30%,#fd3 30% 45%,#3af 45% 70%,#a5c 70%)}"
    "#disc{position:absolute;left:300px;top:140px;width:200px;height:200px;"
    "border-radius:50%;overflow:hidden;transform:rotate(40deg);"
    "box-shadow:0 0 0 4px #fff}"
    "#disc .scene{left:-300px;top:-140px}"
    '</style></head><body><div class="scene"></div>'
    '<div id="disc"><div class="scene"></div></div></body></html>'
)

DIAL = (
    "<html><head><title>Dial</title><style>body{margin:0}"
    "#disc{position:absolute;left:300px;top:120px;width:200px;height:200px;"
    "border-radius:50%;background:conic-gradient(#d33 0 40deg,#fd3 40deg 75deg,"
    "#3a6 75deg 160deg,#36d 160deg 230deg,#222 230deg 260deg,#eee 260deg)}"
    "#knob{position:absolute;left:300px;top:400px;width:40px;height:40px;"
    "background:#555;cursor:grab;touch-action:none}"
    '</style></head><body><div id="disc"></div><div id="knob"></div>'
    "<script>"
    "const disc=document.getElementById('disc');"
    "const knob=document.getElementById('knob');let held=null;let angle=0;"
    "knob.addEventListener('pointerdown',(event)=>{"
    "held={x:event.clientX,angle:angle};});"
    "document.addEventListener('pointermove',(event)=>{if(!held)return;"
    "angle=held.angle+(event.clientX-held.x)/2;"
    "disc.style.transform='rotate('+angle+'deg)';"
    "knob.style.left=300+angle*2+'px';});"
    "document.addEventListener('pointerup',()=>{held=null;});"
    "</script></body></html>"
)

BUTTONS = (
    "<html><head><title>Buttons</title><style>"
    "body{margin:0;height:100vh;background:#eee}</style></head><body>"
    '<p id="status">idle</p>'
    "<script>"
    "const seen=new Set();"
    "document.addEventListener('pointermove',(event)=>{seen.add(event.buttons);});"
    "document.addEventListener('pointerdown',()=>{"
    "document.getElementById('status').textContent="
    "'buttons '+JSON.stringify([...seen]);});"
    "</script></body></html>"
)

STRIPES = (
    "<html><head><title>Stripes</title><style>body{margin:0}"
    "#fine{position:absolute;left:0;top:0;width:400px;height:200px;"
    "background:repeating-linear-gradient(90deg,#000 0 0.25px,#fff 0.25px 0.5px)}"
    '</style></head><body><div id="fine"></div></body></html>'
)


class MovedRef(TypedDict):
    ref: str
    by: list[int]


class OutOfStep(TypedDict):
    ref: str
    by: list[int]
    pointer: list[int]
    times: float
    correct_by: list[int]


@engine_neutral
class LivePointerTests(InProcessLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def opened(self, name: str, source: str) -> str:
        url = self.fixture_url(name, source)
        self.start_browser()
        session = self.session_name()
        self.session_result(session, "tab", "new", url)
        return session

    def zoom_of(self, session: str, ref: str) -> float:
        looked = self.session_result(session, "look", ref)
        return float(str(looked["zoom"]))

    def test_a_click_lands_on_the_point_seen_in_the_refs_look(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("canvas.html", CANVAS)
            self.session_result(session, "look")
            scoped = self.session_result(session, "look", "@e1")
            assert isinstance(scoped, dict)
            self.assertEqual((640, 320), (scoped["width"], scoped["height"]))

            self.session_result(session, "click", "@e1", "--at", "480,160")
            self.session_result(session, "wait", "--text", "right side")
            self.session_result(session, "click", "@e1", "--at", "64,160")
            self.session_result(session, "wait", "--text", "left side")
            self.assertEqual(
                "invalid_target",
                self.session_error(session, "click", "@e1", "--at", "700,10")["code"],
            )

    def test_a_click_in_a_zoomed_region_lands_on_the_page_pixel_it_shows(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("points.html", POINTS)
            page = self.session_result(session, "look")
            assert isinstance(page, dict)
            self.assertEqual(WINDOW_WIDTH * 8 // 9, page["width"])

            region = self.session_result(session, "look", "--region", "200,100,40,20")
            assert isinstance(region, dict)
            self.assertEqual(
                (180, 92, 4, [200, 100, 40, 20], 4.5),
                (
                    region["width"],
                    region["height"],
                    region["zoom"],
                    region["region"],
                    region["enlarged"],
                ),
            )
            self.session_result(session, "click", "--at", "12,8")
            self.session_result(session, "wait", "--text", "at 228,114")
            self.session_result(session, "click", "--at", "16,8")
            self.session_result(session, "wait", "--text", "at 229,114")

            beside = self.session_result(session, "look", "--region", "190,100,40,20")
            assert isinstance(beside, dict)
            self.assertEqual([189, 100, 41, 20], beside["region"])
            self.session_result(session, "click", "--at", "12,8")
            self.session_result(session, "wait", "--text", "at 216,114")

            self.session_result(session, "look")
            self.session_result(session, "click", "--at", "200,104")
            self.session_result(session, "wait", "--text", "at 225,117")

    def test_a_point_click_says_when_it_drew_something_without_a_new_control(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("marker.html", MARKER)
            self.session_result(session, "look")

            drawn = self.session_result(session, "click", "--at", "150,120")
            blank = self.session_result(session, "click", "--at", "600,500")

        self.assertIs(False, drawn["changed"])
        self.assertIs(True, drawn["drawn_at_point"])
        self.assertIs(False, blank["drawn_at_point"])

    def test_a_click_point_off_screen_on_a_ref_taller_than_the_viewport_is_refused(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("tall-canvas.html", TALL_CANVAS)
            self.session_result(session, "look")
            zoom = self.zoom_of(session, "@e1")

            refused = self.session_error(
                session,
                "click",
                "@e1",
                "--at",
                f"{round(200 * zoom)},{round(2900 * zoom)}",
            )

            self.assertEqual("invalid_target", refused["code"])
            self.assertIn("click point is outside the viewport", str(refused["detail"]))

    def test_a_drag_onto_another_tile_reorders_the_grid(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("tiles.html", TILES)
            self.session_result(session, "look")

            self.session_result(session, "drag", "@e3", "@e1")

            self.session_result(session, "wait", "--text", "contact,about,projects")

    def test_a_drag_without_a_ref_moves_between_points_of_the_pages_look(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("tiles.html", TILES)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            centers = {
                str(listed["name"]): (
                    listed["box"][0] + listed["box"][2] // 2,
                    listed["box"][1] + listed["box"][3] // 2,
                )
                for listed in looked_refs(looked)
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

    def test_drags_from_a_zoomed_page_look_move_and_report_image_pixels(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("free.html", FREE)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            self.assertNotEqual(1, looked["zoom"])
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            x, y, width, height = tile["box"]

            by_ref = self.session_result(
                session, "drag", tile["ref"], "--by", "200,120"
            )
            relooked = self.session_result(session, "look")
            assert isinstance(relooked, dict)
            box = next(
                listed["box"]
                for listed in looked_refs(relooked)
                if listed["ref"] == tile["ref"]
            )
            start = (box[0] + box[2] // 2, box[1] + box[3] // 2)
            by_points = self.session_result(
                session,
                "drag",
                "--from",
                f"{start[0]},{start[1]}",
                "--to",
                f"{start[0] - 150},{start[1] - 60}",
            )

        self.assertAlmostEqual(x + 200, box[0], delta=1)
        self.assertAlmostEqual(y + 120, box[1], delta=1)
        self.assertEqual([width, height], box[2:])
        for report, expected in ((by_ref, (200, 120)), (by_points, (-150, -60))):
            with self.subTest(expected=expected):
                self.assertEqual(looked["zoom"], report["zoom"])
                moved = cast("list[MovedRef]", report["moved"])
                self.assertEqual([tile["ref"]], [row["ref"] for row in moved])
                for got, wanted in zip(moved[0]["by"], expected, strict=True):
                    self.assertAlmostEqual(wanted, got, delta=1)

    def test_match_finds_the_dark_twin_of_a_light_shape(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("shapes.html", SHAPES)
            self.session_result(session, "look")
            matched = self.session_result(session, "match", "30,128,80,64")

        templates = cast("list[dict[str, object]]", matched["templates"])
        matches = cast("list[dict[str, object]]", templates[0]["matches"])
        best = cast("list[int]", matches[0]["box"])
        self.assertAlmostEqual(492, best[0], delta=3)
        self.assertAlmostEqual(130, best[1], delta=3)
        self.assertGreater(
            cast("float", matches[0]["score"]), cast("float", matches[1]["score"])
        )

    def test_loose_match_finds_turned_larger_recoloured_symbols_in_order(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("symbols.html", SYMBOLS)
            self.session_result(session, "look")
            matched = self.session_result(
                session,
                "match",
                "32,365,43,43",
                "94,365,43,43",
                "--in",
                "0,0,711,320",
                "--loose",
            )

        self.assertEqual([0, 0], matched["picks"])
        templates = cast("list[dict[str, object]]", matched["templates"])
        for template, (x, y), clockwise in zip(
            templates, ((178, 133), (498, 204)), (30, -45), strict=True
        ):
            best = cast("list[dict[str, object]]", template["matches"])[0]
            left, top, width, height = cast("list[int]", best["box"])
            self.assertAlmostEqual(x, left + width / 2, delta=6)
            self.assertAlmostEqual(y, top + height / 2, delta=6)
            self.assertAlmostEqual(clockwise, cast("float", best["turned"]), delta=12)

    def test_orient_ranks_the_turn_that_returns_a_round_part_to_its_picture(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("round.html", ROUND)
            self.session_result(session, "look")
            found = self.session_result(session, "orient", "267,124,178,178")

        centre = cast("list[float]", found["centre"])
        self.assertAlmostEqual(355.6, centre[0], delta=2)
        self.assertAlmostEqual(213.3, centre[1], delta=2)
        turns = cast("list[dict[str, object]]", found["turns"])
        self.assertAlmostEqual(-40, cast("float", turns[0]["turned"]), delta=4)

    def test_a_held_step_and_two_looks_measure_how_far_a_dial_turned(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("dial.html", DIAL)
            self.session_result(session, "look")
            stepped = self.session_result(
                session,
                "drag",
                "--from",
                "284,373",
                "--by",
                "80,0",
                "--hold",
                "--measure",
                "268,108,176,176",
            )
            self.session_result(session, "look")
            self.session_result(session, "drag", "--by", "-40,0", "--hold")
            self.session_result(session, "look")
            measured = self.session_result(session, "measure", "268,108,176,176")
            self.session_result(session, "drag", "--release")

        step = cast("dict[str, object]", stepped["measured"])
        self.assertAlmostEqual(45, cast("float", step["turned"]), delta=2)
        self.assertGreater(cast("float", step["turn_score"]), 0.8)
        self.assertAlmostEqual(-22.5, cast("float", measured["turned"]), delta=2)

    def test_a_held_drag_keeps_the_button_down_until_it_is_released(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("held.html", HELD)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            x, y, width, height = tile["box"]
            start = f"{x + width // 2},{y + height // 2}"

            held = self.session_result(
                session, "drag", "--from", start, "--by", "120,0", "--hold"
            )
            self.session_result(session, "wait", "--text", "pressed")
            refused = self.session_error(session, "click", "--at", start)
            nudged = self.session_result(session, "drag", "--by", "-40,0", "--hold")
            self.session_result(session, "wait", "--text", "pressed")
            released = self.session_result(session, "drag", "--release")
            self.session_result(session, "wait", "--text", "released at")
            relooked = self.session_result(session, "look")
            assert isinstance(relooked, dict)
            box = next(
                listed["box"]
                for listed in looked_refs(relooked)
                if listed["ref"] == tile["ref"]
            )

        self.assertIs(True, held["holding"])
        self.assertIs(True, nudged["holding"])
        self.assertNotIn("out_of_step", held)
        self.assertNotIn("holding", released)
        self.assertNotIn("released_out_of_step", released)
        self.assertIs(True, released["redrawn_on_release"])
        self.assertEqual("invalid_target", refused["code"])
        self.assertIn("drag --release", str(refused["detail"]))
        for report, expected in ((held, 120), (nudged, -40)):
            moved = cast("list[MovedRef]", report["moved"])
            self.assertEqual([tile["ref"]], [row["ref"] for row in moved])
            self.assertAlmostEqual(expected, moved[0]["by"][0], delta=1)
        self.assertAlmostEqual(x + 80, box[0], delta=1)
        self.assertEqual(y, box[1])

    def test_a_held_step_says_how_to_correct_a_part_out_of_step_with_the_pointer(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("geared.html", GEARED)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            piece, handle = sorted(looked_refs(looked), key=lambda ref: ref["box"][1])
            x, y, width, height = handle["box"]
            start = f"{x + width // 2},{y + height // 2}"
            held = self.session_result(
                session, "drag", "--from", start, "--by", "120,0", "--hold"
            )
            lagged = cast("list[OutOfStep]", held["out_of_step"])
            correction = lagged[0]["correct_by"]
            corrected = self.session_result(
                session,
                "drag",
                "--by",
                f"{correction[0]},{correction[1]}",
                "--hold",
            )
            relooked = self.session_result(session, "look")
            assert isinstance(relooked, dict)
            placed = next(
                listed["box"]
                for listed in looked_refs(relooked)
                if listed["ref"] == piece["ref"]
            )
            checked = self.session_result(session, "drag", "--release")
            final = self.session_result(session, "look")
            assert isinstance(final, dict)
            x, y, width, height = next(
                listed["box"]
                for listed in looked_refs(final)
                if listed["ref"] == handle["ref"]
            )
            self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{y + height // 2}",
                "--by",
                "-60,0",
                "--hold",
            )
            unchecked = self.session_result(session, "drag", "--release")

        self.assertEqual([piece["ref"]], [row["ref"] for row in lagged])
        self.assertEqual([120, 0], lagged[0]["pointer"])
        self.assertAlmostEqual(1.06, lagged[0]["times"], delta=0.01)
        self.assertAlmostEqual(127, lagged[0]["by"][0], delta=1)
        self.assertAlmostEqual(-7, correction[0], delta=1)
        self.assertEqual(0, correction[1])
        self.assertNotIn("out_of_step", corrected)
        self.assertAlmostEqual(piece["box"][0] + 120, placed[0], delta=1)
        self.assertNotIn("released_out_of_step", checked)
        self.assertEqual([piece["ref"]], unchecked["released_out_of_step"])

    def test_small_held_nudges_move_by_the_pixels_asked_and_say_so(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("traced.html", TRACED)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            x, y, width, height = tile["box"]
            start = f"{x + width // 2},{y + height // 2}"
            self.session_result(
                session, "drag", "--from", start, "--by", "40,0", "--hold"
            )
            self.session_result(session, "wait", "--text", "pressed at")
            steps = ((40, 0), (1, 0), (-1, 0), (3, 0), (0, 2), (4, 0))
            nudges = [
                self.session_result(session, "drag", "--by", f"{dx},{dy}", "--hold")
                for dx, dy in steps[1:]
            ]
            self.session_result(session, "drag", "--release")
            self.session_result(session, "wait", "--text", "released at")
            read = self.session_result(session, "read")

        scale = WINDOW_WIDTH / cast("int", looked["width"])
        pressed, released = (
            [float(value) for value in match.groups()]
            for match in re.finditer(
                r"(?:pressed|released) at ([\d.]+),([\d.]+)", str(read)
            )
        )
        self.assertEqual(
            [
                sum(math.copysign(round(abs(dx * scale)), dx) for dx, _dy in steps),
                sum(math.copysign(round(abs(dy * scale)), dy) for _dx, dy in steps),
            ],
            [released[0] - pressed[0], released[1] - pressed[1]],
        )
        for (dx, dy), report in zip(steps[1:], nudges, strict=True):
            self.assertNotIn("no_effect", report)
            self.assertEqual(
                [{"ref": tile["ref"], "by": [dx, dy]}], report["moved"], report
            )

    def test_closing_a_tab_whose_drag_holds_the_button_lets_go_of_it(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            holding_tab = str(
                self.session_result(
                    session, "tab", "new", self.fixture_url("held.html", HELD)
                )["tab_id"]
            )
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            x, y, width, height = next(
                listed["box"]
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            held = self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{y + height // 2}",
                "--by",
                "80,0",
                "--hold",
            )
            self.session_result(session, "wait", "--text", "pressed")
            self.session_result(session, "tab", "close", holding_tab)
            self.session_result(
                session, "tab", "new", self.fixture_url("buttons.html", BUTTONS)
            )
            self.session_result(session, "look")
            self.session_result(session, "click", "--at", "300,300")
            self.session_result(session, "wait", "--text", "buttons [0]")

        self.assertIs(True, held["holding"])

    def test_a_drag_from_an_empty_point_says_it_had_no_effect(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("free.html", FREE)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            x, y, width, _height = next(
                listed["box"]
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )

            empty = self.session_result(
                session, "drag", "--from", f"{x + width + 60},{y}", "--by", "100,0"
            )
            plain = self.cli(
                session, "drag", "--from", f"{x + width + 60},{y}", "--by", "100,0"
            )

        self.assertEqual({"changed": False, "no_effect": True}, empty)
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual("the gesture had no effect: nothing moved\n", plain.stdout)

    def test_a_drag_from_a_partly_visible_tile_moves_it_or_says_why_not(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("partly.html", PARTLY)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            x, _y, width, _height = tile["box"]
            by_point = self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{cast('int', looked['height']) - 4}",
                "--by",
                "0,-200",
            )
            self.session_result(
                session, "tab", "new", self.fixture_url("partly.html", PARTLY)
            )
            again = self.session_result(session, "look")
            assert isinstance(again, dict)
            ref = next(
                str(listed["ref"])
                for listed in looked_refs(again)
                if listed["role"] == "clickable"
            )
            by_ref = self.session_result(session, "drag", ref, "--by", "0,-200")

        self.assertTrue(
            "moved" in by_point or by_point.get("partly_in_view") == tile["ref"],
            by_point,
        )
        self.assertNotIn("no_effect", by_ref)
        moved = cast("list[MovedRef]", by_ref["moved"])
        self.assertEqual([ref], [row["ref"] for row in moved])
        self.assertAlmostEqual(-200, moved[0]["by"][1], delta=1)

    def test_a_ref_drag_with_both_ends_in_view_moves_a_partly_visible_tile_in_place(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("centre-in-view.html", CENTRE_IN_VIEW)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )
            _x, y, width, height = tile["box"]
            self.assertEqual(looked["height"], y + height)
            self.assertLess(height, width)

            dragged = self.session_result(
                session, "drag", str(tile["ref"]), "--by", "0,-300"
            )
            self.session_result(session, "click", "--at", "4,4")

        self.assertNotIn("scrolled", dragged)
        moved = cast("list[MovedRef]", dragged["moved"])
        self.assertEqual([tile["ref"]], [row["ref"] for row in moved])
        self.assertAlmostEqual(-300, moved[0]["by"][1], delta=1)

    @quarantined(572, Platform.LINUX)
    def test_a_drag_refused_after_scrolling_its_ref_into_view_says_so(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("centre-below-view.html", CENTRE_BELOW_VIEW)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            tile = next(
                listed
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )

            refused = self.session_error(
                session, "drag", str(tile["ref"]), "--by", f"0,-{looked['height']}"
            )
            stale_point = self.session_error(session, "click", "--at", "4,4")

        self.assertEqual("invalid_target", refused["code"])
        scrolled = re.search(r"the page scrolled down (\d+) px", str(refused["detail"]))
        assert scrolled is not None, refused
        self.assertGreater(int(scrolled.group(1)), 0)
        self.assertIn(
            "points from the previous page image no longer apply",
            str(refused["detail"]),
        )
        self.assertIn("run look again", str(stale_point["detail"]))

    def test_a_slider_drag_by_an_offset_sets_its_value(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("modal.html", MODAL)

            self.session_result(session, "press", "Escape")

            self.session_result(session, "wait", "--text", "closed")

    def test_a_point_click_presses_whatever_is_on_top_there(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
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
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("sortable.html", SORTABLE)
            self.session_result(session, "look")

            self.session_result(session, "drag", "@e3", "@e1")

            self.session_result(session, "wait", "--text", "three,one,two")

    @quarantined(572, Platform.LINUX)
    def test_a_click_without_a_ref_lands_on_the_point_seen_in_the_pages_look(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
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
            self.assertIn("run look again", str(scrolled["detail"]))

            self.session_result(session, "look")
            self.session_result(session, "click", "--at", "20,20")
            self.session_result(session, "wait", "--text", "lower hit")

    def test_reports_name_refs_that_moved_resized_or_scrolled_with_the_page(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("geometry.html", GEOMETRY)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            refs = {
                str(listed["name"]): str(listed["ref"])
                for listed in looked_refs(looked)
            }
            tile, handle = (
                str(listed["ref"])
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )

            resized = self.session_result(session, "click", refs["Grow"])
            moved = self.session_result(session, "click", refs["Shift"])
            unchanged = self.session_result(session, "click", refs["Nothing"])
            rolled = self.session_result(session, "click", refs["Roll"])
            stale_point = self.session_error(session, "click", "--at", "40,40")
            relooked = self.session_result(session, "look")
            assert isinstance(relooked, dict)
            x, y, width, height = next(
                listed["box"]
                for listed in looked_refs(relooked)
                if listed["ref"] == handle
            )
            dragged = self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{y + height // 2}",
                "--by",
                "0,-60",
            )
            scrolled_point = self.session_error(session, "click", "--at", "40,40")

        self.assertEqual(
            {
                "changed": True,
                "resized": [{"ref": tile, "from": [178, 89], "to": [356, 178]}],
                "zoom": 0.89,
            },
            resized,
        )
        self.assertEqual(
            {"changed": True, "moved": [{"ref": tile, "by": [249, 0]}], "zoom": 0.89},
            moved,
        )
        self.assertEqual({"changed": False}, unchanged)
        self.assertEqual(
            {
                "changed": True,
                "scrolled_within": [{"ref": refs["Item 1"], "by": [0, 80]}],
            },
            rolled,
        )
        self.assertEqual({"changed": True, "scrolled": [0, 330]}, dragged)
        for refused in (stale_point, scrolled_point):
            self.assertEqual("invalid_target", refused["code"])
            self.assertIn("run look again", str(refused["detail"]))

    def test_geometry_behind_a_held_dialog_is_reported_when_it_is_answered(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            session = self.opened("geometry.html", GEOMETRY)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)
            refs = {
                str(listed["name"]): str(listed["ref"])
                for listed in looked_refs(looked)
            }
            tile = next(
                str(listed["ref"])
                for listed in looked_refs(looked)
                if listed["role"] == "clickable"
            )

            held = self.session_result(session, "click", refs["Ask"])
            answered = self.session_result(session, "dialog", "accept")
            refused = self.session_error(session, "click", "--at", "40,40")

        self.assertEqual(
            {
                "changed": True,
                "dialog": {"kind": "confirm", "message": "Keep the move?"},
            },
            held,
        )
        self.assertEqual(
            {
                "changed": True,
                "scrolled": [0, 200],
                "moved": [{"ref": tile, "by": [249, 0]}],
                "zoom": 0.89,
            },
            answered,
        )
        self.assertEqual("invalid_target", refused["code"])
        self.assertIn("run look again", str(refused["detail"]))


@engine_neutral
class FirefoxRegionTests(InProcessLiveHarness, unittest.TestCase):
    def test_a_region_is_rendered_at_its_enlargement_not_scaled_up(self) -> None:
        from PIL import Image

        (self.root / "fixture-pages" / "stripes.html").write_text(
            STRIPES, encoding="utf-8"
        )
        url = self.pages.index_url.rsplit("/", 1)[0] + "/stripes.html"
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "look")
            region = self.session_result(session, "look", "--region", "0,0,40,20")
            with Image.open(Path(str(region["path"]))) as opened:
                image = opened.convert("L")

        width = cast("int", region["width"])
        self.assertEqual(4, region["zoom"])
        self.assertEqual((width, region["height"]), image.size)
        row = [
            cast("int", image.getpixel((column, image.height // 2)))
            for column in range(width)
        ]
        flips = sum(
            (left < 128) != (right < 128) for left, right in itertools.pairwise(row)
        )
        self.assertGreater(flips, width // 3, row)
