from __future__ import annotations

import unittest
from pathlib import Path
from typing import cast

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.live_support import (
    looked_refs,
)

STUDIO = (
    "<html><head><title>Studio</title><style>"
    "body{margin:0;font-family:sans-serif}"
    "#save{position:absolute;left:20px;top:20px;width:120px;height:40px}"
    "#hidden{position:absolute;left:200px;top:20px;width:120px;height:40px}"
    "#cover{position:absolute;left:190px;top:10px;width:150px;height:60px;"
    "background:#333}"
    "#swatch{position:absolute;left:0;top:40vh;width:100vw;height:20vh}"
    "#far{position:absolute;left:20px;top:4000px}"
    "</style></head><body>"
    '<button id="save" type="button">Save</button>'
    '<button id="hidden" type="button">Hidden</button><div id="cover"></div>'
    '<canvas id="swatch" width="200" height="100"></canvas>'
    '<a id="far" href="#end">Far away</a>'
    '<p id="status" style="position:absolute;left:20px;top:80px">idle</p>'
    "<script>"
    "const swatch=document.getElementById('swatch').getContext('2d');"
    "swatch.fillStyle='#d01010';swatch.fillRect(0,0,200,100);"
    "document.getElementById('save').addEventListener('click',()=>{"
    "document.getElementById('status').textContent='saved';});"
    "</script></body></html>"
)

BUILDER = (
    "<html><head><title>Builder</title><style>"
    "body{margin:0;font-family:sans-serif}"
    ".trim{border:2px solid #ccc;margin:8px;padding:12px;width:200px;cursor:pointer}"
    ".trim input{display:none}"
    ".swatch{display:inline-block;width:36px;height:36px;margin:8px;"
    "border-radius:50%;cursor:pointer}"
    ".tile{width:160px;height:60px;margin:8px;background:#9ad;cursor:grab;"
    "display:flex;align-items:center;justify-content:center}"
    ".tile button{all:unset;pointer-events:none}"
    "</style></head><body>"
    '<label class="trim"><input type="radio" name="trim" value="standard">'
    "Standard</label>"
    '<label class="trim"><input type="radio" name="trim" value="long">'
    "Long range</label>"
    '<div><div class="swatch" style="background:#c22"></div>'
    '<div class="swatch" style="background:#22c"></div></div>'
    '<div class="tile"><button type="button" disabled>About me</button></div>'
    '<p id="status">idle</p>'
    "<script>"
    "const status=document.getElementById('status');"
    "const swatches=document.querySelectorAll('.swatch');"
    "swatches[0].addEventListener('click',()=>{status.textContent='red';});"
    "swatches[1].addEventListener('click',()=>{status.textContent='blue';});"
    "document.querySelector('.tile').addEventListener('click',()=>{"
    "status.textContent='tile';});"
    "document.querySelectorAll('input').forEach((input)=>input.addEventListener("
    "'change',()=>{status.textContent=input.value;}));"
    "</script></body></html>"
)

CHOICES = (
    "<html><head><title>Choices</title><style>"
    "body{margin:0;font-family:sans-serif}"
    ".hidden-choice{position:absolute;width:1px;height:1px;overflow:hidden;"
    "clip:rect(0 0 0 0)}"
    ".card{display:block;border:2px solid #ccc;margin:8px;padding:16px;width:220px}"
    "</style></head><body>"
    '<input class="hidden-choice" type="radio" name="trim" id="standard" '
    'value="standard">'
    '<input class="hidden-choice" type="radio" name="trim" id="long" value="long">'
    '<label class="card" for="standard">Standard</label>'
    '<label class="card" for="long">Long range</label>'
    '<p id="status">idle</p>'
    "<script>"
    "document.querySelectorAll('input').forEach((input)=>input.addEventListener("
    "'change',()=>{document.getElementById('status').textContent="
    "'chose '+input.value;}));"
    "</script></body></html>"
)

COMPONENTS = (
    "<html><head><title>Components</title><style>"
    "body{margin:0;font-family:sans-serif}"
    ".swatch{width:60px;height:36px;margin:8px;background:#22c;cursor:pointer}"
    "</style></head><body>"
    '<div id="temperature"></div>'
    '<div id="panel"><button type="button">Toggle</button></div>'
    '<div id="palette"><div class="swatch"></div></div>'
    '<p id="status">idle</p>'
    "<script>"
    "const status=document.getElementById('status');"
    "const attach=(id,html)=>{const root=document.getElementById(id)"
    ".attachShadow({mode:'open'});root.innerHTML=html;return root;};"
    "attach('temperature','<div tabindex=\"0\" style=\"cursor:pointer;"
    'margin:8px;padding:16px;border:1px solid #999;width:200px">'
    "Temperature</div>').firstElementChild.addEventListener('click',()=>{"
    "status.textContent='temperature';});"
    "attach('panel','<div style=\"cursor:pointer;margin:8px;padding:16px;"
    "border:1px solid #999;width:200px\"><slot></slot></div>');"
    "attach('palette','<div style=\"margin:8px\"><slot></slot></div>');"
    "document.querySelector('#panel button').addEventListener('click',()=>{"
    "status.textContent='toggled';});"
    "document.querySelector('.swatch').addEventListener('click',()=>{"
    "status.textContent='blue';});"
    "</script></body></html>"
)

TILE_TOOLS = (
    "<html><head><title>Tile tools</title><style>"
    "body{margin:0;font-family:sans-serif}#grid{display:flex;gap:4px;padding:20px}"
    ".tile{width:300px;height:120px;background:#9ad;cursor:grab}"
    ".tool{display:inline-block;margin:8px;padding:6px;background:#fff}"
    '</style></head><body><div id="grid">'
    '<div class="tile" aria-label="Experiments tile">'
    '<div class="tool" onclick="choose(\'pinned\')">Pin</div>'
    '<div class="tool" onclick="choose(\'hidden\')">Hide</div></div>'
    '<div class="tile" aria-label="Contact tile"></div>'
    '</div><p id="status">idle</p>'
    "<script>const choose=(word)=>{"
    "document.getElementById('status').textContent=word;};</script>"
    "</body></html>"
)

FADING = (
    "<html><head><title>Fading</title><style>body{margin:0}"
    "#panel{position:absolute;left:0;top:60px;width:100vw;height:300px;"
    "background:#d01010;transition:opacity 600ms linear}"
    "#panel.closing{opacity:0}</style></head><body>"
    '<button id="close" type="button">Close panel</button><div id="panel"></div>'
    "<script>"
    "const panel=document.getElementById('panel');"
    "document.getElementById('close').addEventListener('click',()=>{"
    "panel.classList.add('closing');"
    "panel.addEventListener('transitionend',()=>panel.remove(),{once:true});});"
    "</script></body></html>"
)


EDGES = (
    "<html><head><title>Edges</title><style>"
    "body{margin:0;height:4000px;font-family:sans-serif}"
    ".tile{position:absolute;left:300px;width:160px;height:90px;background:#9ad;"
    "cursor:grab}#upper{top:960px}#lower{top:calc(1000px + 100vh - 40px)}"
    "#beyond{top:calc(1000px + 100vh + 100px)}"
    '</style></head><body><div class="tile" id="upper">Upper</div>'
    '<div class="tile" id="lower">Lower</div>'
    '<div class="tile" id="beyond">Beyond</div>'
    "<script>scrollTo(0,1000);</script></body></html>"
)


@engine_neutral
class LiveLookTests(InProcessLiveHarness, unittest.TestCase):
    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_look_marks_only_uncovered_controls_in_view_and_shows_canvas_pixels(
        self,
    ) -> None:
        from PIL import Image

        url = self.fixture_url("studio.html", STUDIO)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)

            result = self.session_result(session, "look")
            assert isinstance(result, dict)
            image_path = Path(str(result["path"]))
            with Image.open(image_path) as opened:
                image = opened.convert("RGB")
            width, height = cast("int", result["width"]), cast("int", result["height"])

            self.assertEqual((width, height), image.size)
            self.assertLessEqual(max(width, height), 1280)
            red, green, blue = cast(
                "tuple[int, int, int]", image.getpixel((width // 2, height // 2))
            )
            self.assertGreater(red, 180)
            self.assertLess(max(green, blue), 60)

            self.session_result(session, "click", "@e1")
            self.session_result(session, "wait", "--text", "saved")
            self.assertEqual(
                "not_found", self.session_error(session, "click", "@e2")["code"]
            )

            scoped = self.session_result(session, "look", "@e1")
            assert isinstance(scoped, dict)
            self.assertEqual((480, 160), (scoped["width"], scoped["height"]))
            self.assertTrue(Path(str(scoped["path"])).is_file())

    def test_look_gives_refs_to_clickable_elements_the_page_leaves_unnamed(
        self,
    ) -> None:
        url = self.fixture_url("builder.html", BUILDER)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)

            self.session_result(session, "look")

            self.session_result(session, "click", "@e2")
            self.session_result(session, "wait", "--text", "long")
            self.session_result(session, "click", "@e4")
            self.session_result(session, "wait", "--text", "blue")
            self.session_result(session, "click", "@e5")
            self.session_result(session, "wait", "--text", "tile")
            self.assertEqual(
                "not_found", self.session_error(session, "click", "@e6")["code"]
            )

    def test_look_gives_refs_to_the_visible_labels_of_hidden_choices(self) -> None:
        url = self.fixture_url("choices.html", CHOICES)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)

            self.session_result(session, "look")

            self.session_result(session, "click", "@e2")
            self.session_result(session, "wait", "--text", "chose long")
            self.assertEqual(
                "not_found", self.session_error(session, "click", "@e3")["code"]
            )

    def test_look_gives_refs_to_clickable_elements_inside_open_shadow_roots(
        self,
    ) -> None:
        url = self.fixture_url("components.html", COMPONENTS)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)

            self.session_result(session, "look")

            self.session_result(session, "click", "@e2")
            self.session_result(session, "wait", "--text", "temperature")
            self.session_result(session, "click", "@e3")
            self.session_result(session, "wait", "--text", "blue")
            self.session_result(session, "click", "@e1")
            self.session_result(session, "wait", "--text", "toggled")
            self.assertEqual(
                "not_found", self.session_error(session, "click", "@e4")["code"]
            )

    def test_a_refs_look_keeps_its_ref_and_lists_only_controls_inside_it(
        self,
    ) -> None:
        url = self.fixture_url("tile-tools.html", TILE_TOOLS)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            page = self.session_result(session, "look")
            assert isinstance(page, dict)
            tile = next(
                str(listed["ref"])
                for listed in looked_refs(page)
                if listed["name"] == "Experiments tile"
            )

            scoped = self.session_result(session, "look", tile)
            assert isinstance(scoped, dict)
            listed = {str(entry["name"]): entry for entry in looked_refs(scoped)}
            self.session_result(session, "click", str(listed["Hide"]["ref"]))
            self.session_result(session, "wait", "--text", "hidden")

        self.assertEqual(
            {"Experiments tile", "Pin", "Hide"},
            set(listed),
        )
        self.assertEqual(
            {"ref": tile, "box": [0, 0, scoped["width"], scoped["height"]]},
            {key: listed["Experiments tile"][key] for key in ("ref", "box")},
        )

    def test_elements_keep_their_refs_across_page_and_ref_looks(self) -> None:
        url = self.fixture_url("tile-tools.html", TILE_TOOLS)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            first = self.session_result(session, "look")
            second = self.session_result(session, "look")
            assert isinstance(first, dict)
            assert isinstance(second, dict)
            tile = next(
                str(entry["ref"])
                for entry in looked_refs(first)
                if entry["name"] == "Experiments tile"
            )
            scoped = self.session_result(session, "look", tile)
            again = self.session_result(session, "look", tile)
            assert isinstance(scoped, dict)
            assert isinstance(again, dict)

        self.assertEqual(
            [(entry["ref"], entry["name"]) for entry in looked_refs(first)],
            [(entry["ref"], entry["name"]) for entry in looked_refs(second)],
        )
        self.assertEqual(
            [(entry["ref"], entry["name"]) for entry in looked_refs(scoped)],
            [(entry["ref"], entry["name"]) for entry in looked_refs(again)],
        )

    def test_look_lists_clickables_cut_by_the_viewport_edges_and_not_those_beyond(
        self,
    ) -> None:
        url = self.fixture_url("edges.html", EDGES)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            looked = self.session_result(session, "look")
            assert isinstance(looked, dict)

        zoom = float(str(looked["zoom"]))
        listed = {str(entry["name"]): entry for entry in looked_refs(looked)}
        self.assertEqual({"Upper", "Lower"}, set(listed))
        self.assertEqual({"clickable"}, {entry["role"] for entry in listed.values()})
        _x, upper_y, _width, upper_height = listed["Upper"]["box"]
        _x, lower_y, _width, lower_height = listed["Lower"]["box"]
        self.assertEqual(0, upper_y)
        self.assertAlmostEqual(50 * zoom, upper_height, delta=2)
        self.assertAlmostEqual(
            cast("int", looked["height"]), lower_y + lower_height, delta=1
        )
        self.assertAlmostEqual(40 * zoom, lower_height, delta=2)

    def test_look_waits_for_a_closing_panel_to_finish(self) -> None:
        from PIL import Image

        url = self.fixture_url("fading.html", FADING)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", url)
            self.session_result(session, "read")
            self.session_result(session, "click", "@e1")

            result = self.session_result(session, "look")
            assert isinstance(result, dict)
            with Image.open(Path(str(result["path"]))) as opened:
                pixel = opened.convert("RGB").getpixel((400, 200))

        self.assertEqual((255, 255, 255), pixel)
