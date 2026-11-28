from __future__ import annotations

import re
import unittest
from typing import cast

from tests.live_engines import engine_neutral, parallel_live
from tests.live_support import LiveHarness

CHALLENGE = (
    "<html><body><p id=prompt>Pick every tile</p><div id=tiles>"
    + "".join(f"<button type=button>Tile {index}</button>" for index in range(1, 4))
    + "<button type=button id=redraw>Redraw</button>"
    "<button type=button id=next>Next challenge</button>"
    "<button type=button id=finish>Finish</button></div><script>"
    "const tiles=document.getElementById('tiles');"
    "document.addEventListener('click',event=>{const id=event.target.id;"
    "if(id==='redraw'){tiles.innerHTML=tiles.innerHTML;"
    "document.getElementById('prompt').textContent='Pick every redrawn tile';}"
    "if(id==='next')location.href='frame.html?round=2';"
    "if(id==='finish')location.href='frame-done.html';});"
    "</script></body></html>"
)
RANGE = (
    "<html><body style='margin:0'><label style='display:block;margin:20px'>Volume "
    "<input id=volume type=range min=0 max=100 value=0 "
    "style='width:200px;margin:0;padding:0'></label><p id=state>volume 0</p><script>"
    "const volume=document.getElementById('volume');"
    "volume.addEventListener('input',()=>{"
    "document.getElementById('state').textContent='volume '+volume.value;});"
    "</script></body></html>"
)
KNOB = (
    "<html><head><style>body{margin:0}"
    "#track{position:relative;width:300px;height:40px;background:#ddd;margin:20px}"
    "#knob{position:absolute;left:0;top:0;width:40px;height:40px;background:#36c;"
    "cursor:pointer}</style></head><body><div id=track><div id=knob></div></div>"
    "<p id=state>slide to verify</p><button type=button>Refresh</button><script>"
    "const knob=document.getElementById('knob');let from=null;"
    "knob.addEventListener('pointerdown',event=>{"
    "from=event.clientX-knob.offsetLeft;knob.setPointerCapture(event.pointerId);});"
    "knob.addEventListener('pointermove',event=>{if(from===null)return;"
    "knob.style.left=Math.max(0,Math.min(260,event.clientX-from))+'px';});"
    "knob.addEventListener('pointerup',()=>{from=null;"
    "document.getElementById('state').textContent='slid to '+knob.style.left;});"
    "</script></body></html>"
)
DONE = "<html><body><p>Verified</p><button type=button>Done</button></body></html>"
WATCHED = (
    "<html><body><p id=state>waiting</p><button type=button>Probe</button><script>"
    "const before=new Set(Object.getOwnPropertyNames(window));"
    "document.querySelector('button').addEventListener('click',()=>setTimeout(()=>{"
    "const added=Object.getOwnPropertyNames(window).filter(name=>!before.has(name));"
    "document.getElementById('state').textContent="
    "'added: '+(added.join(' ')||'none');},50));"
    "</script></body></html>"
)


def marker_ref(content: str, label: str) -> str:
    match = re.search(rf"{re.escape(label)} \[(@e\d+)[^\]]*\]", content)
    if match is None:
        raise AssertionError(f"no marker for {label!r} in {content!r}")
    return match.group(1)


@parallel_live
@engine_neutral
class LiveFrameChangeTests(LiveHarness, unittest.TestCase):
    shared_broker = True

    def fixture_url(self, name: str, source: str) -> str:
        (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def open_gate(self, frame: str, ready: str) -> str:
        frame_url = self.fixture_url("frame.html", frame).replace(
            "//127.0.0.1:", "//localhost:"
        )
        gate_url = self.fixture_url(
            "gate.html",
            "<html><head><title>Gate</title></head><body style='margin:0'>"
            "<h1>Gate</h1><button type=button>Outer</button><br>"
            f'<iframe width="480" height="240" src="{frame_url}"></iframe>'
            "</body></html>",
        )
        session = self.session_name()
        self.session_result(session, "tab", "new", gate_url)
        self.session_result(session, "wait", "--text", ready)
        return session

    def test_a_control_a_navigated_frame_shows_keeps_its_ref(self) -> None:
        self.fixture_url("frame-done.html", DONE)
        with self.broker():
            session = self.open_gate(CHALLENGE, "Pick every tile")
            content = str(self.session_result(session, "read")["content"])

            report = self.session_result(
                session, "click", marker_ref(content, "Finish")
            )

            appeared = cast("list[dict[str, str]]", report["appeared"])
            self.assertEqual(
                [("button", "Done")], [(row["role"], row["name"]) for row in appeared]
            )
            done_ref = appeared[0]["ref"]
            read = str(self.session_result(session, "read")["content"])
            self.assertEqual(done_ref, marker_ref(read, "Done"))
            snapshot = str(self.session_result(session, "snapshot", "-i")["content"])
            self.assertIn(f'button "Done" [ref={done_ref.removeprefix("@")}]', snapshot)

    def test_a_point_drag_on_a_slider_in_a_frame_is_not_called_ineffective(
        self,
    ) -> None:
        with self.broker():
            session = self.open_gate(RANGE, "volume 0")
            looked = self.session_result(session, "look")
            slider = next(
                row
                for row in cast("list[dict[str, object]]", looked["refs"])
                if row["role"] == "slider"
            )
            x, y, _width, height = cast("list[int]", slider["box"])

            report = self.session_result(
                session, "drag", "--from", f"{x + 4},{y + height // 2}", "--by", "90,0"
            )

            self.assertNotIn("no_effect", report)
            self.assertNotIn("volume 0", str(self.session_result(session, "read")))

    def test_a_drag_of_a_frame_slider_without_a_role_reports_it_moved(self) -> None:
        with self.broker():
            session = self.open_gate(KNOB, "slide to verify")
            looked = self.session_result(session, "look")
            knob = next(
                row
                for row in cast("list[dict[str, object]]", looked["refs"])
                if row["role"] == "clickable"
            )
            x, y, width, height = cast("list[int]", knob["box"])

            report = self.session_result(
                session,
                "drag",
                "--from",
                f"{x + width // 2},{y + height // 2}",
                "--by",
                "120,0",
            )

            self.assertNotIn("no_effect", report)
            moved = cast("list[dict[str, object]]", report["moved"])
            self.assertEqual([knob["ref"]], [row["ref"] for row in moved])
            self.assertIn("slid to", str(self.session_result(session, "read")))

    def test_a_click_that_replaces_a_frames_controls_reports_it(self) -> None:
        replaced = {"changed": True, "replaced": [{"frame": 1, "controls": 6}]}
        with self.broker():
            session = self.open_gate(CHALLENGE, "Pick every tile")
            content = str(self.session_result(session, "read")["content"])

            redrawn = self.session_result(
                session, "click", marker_ref(content, "Redraw")
            )
            self.session_result(session, "wait", "--text", "redrawn tile")
            content = str(self.session_result(session, "read")["content"])
            reloaded = self.session_result(
                session, "click", marker_ref(content, "Next challenge")
            )

        self.assertEqual(replaced, redrawn)
        self.assertEqual(replaced, reloaded)

    def test_the_page_cannot_see_the_navigation_watch(self) -> None:
        with self.broker():
            session = self.open_gate(WATCHED, "waiting")
            content = str(self.session_result(session, "read")["content"])

            self.session_result(session, "click", marker_ref(content, "Probe"))
            self.session_result(session, "wait", "--text", "added:")

            self.assertIn(
                "added: none", str(self.session_result(session, "read")["content"])
            )


if __name__ == "__main__":
    unittest.main()
