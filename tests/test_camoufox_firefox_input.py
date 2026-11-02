from __future__ import annotations

import asyncio
import dataclasses
import itertools
import json
import subprocess
import sys
import threading
import unittest
from collections.abc import Sequence
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import TYPE_CHECKING, Self, cast

from live_web.driver import ScrollDirection
from live_web.firefox_driver import FirefoxDriver
from live_web.firefox_page import FirefoxTarget
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase
from tests.live_engines import Engine, engine_specific

REAL_INPUT_TESTS = "tests.test_camoufox_real_input.CamoufoxRealInputTests"
POINTER_TESTS = "tests.test_camoufox_pointer.CamoufoxPointerTests"
RECORDED_EVENTS = (
    "pointerrawupdate",
    "pointermove",
    "pointerdown",
    "pointerup",
    "mousedown",
    "mouseup",
    "click",
    "dblclick",
    "keydown",
    "keypress",
    "keyup",
    "beforeinput",
    "input",
    "change",
    "compositionend",
    "focus",
    "wheel",
    "scroll",
    "dragstart",
    "drop",
    "dragend",
    "copy",
    "cut",
    "paste",
)
DOCTYPE = "<!doctype html>"
QUIRKS_PATH = "/quirks"
PAGE = (
    f"{DOCTYPE}<title>input</title><style>"
    "body{margin:0;height:3000px}.at{position:absolute}"
    "</style>"
    '<button id="click" class="at" style="left:60px;top:60px;width:160px;height:60px">'
    "Click</button>"
    '<input id="fill" class="at" style="left:60px;top:160px" value="seed">'
    '<input id="type" class="at" style="left:60px;top:200px" value="ab">'
    '<input id="check" type="checkbox" class="at" style="left:300px;top:60px">'
    '<select id="choose" class="at" style="left:300px;top:120px">'
    "<option>Alpha</option><option>Beta</option><option>Big Apple</option></select>"
    '<div id="handle" class="at" draggable="true" '
    'style="left:60px;top:260px;width:80px;height:60px;background:#9ad"></div>'
    '<div id="drop" class="at" style="left:240px;top:260px;width:120px;height:90px;'
    'background:#ddd"></div>'
    '<div id="pane" class="at" style="left:420px;top:260px;width:200px;height:120px;'
    'overflow:auto"><div style="height:1200px">pane</div></div>'
    '<button id="far" class="at" style="left:60px;top:2200px">Far</button>'
    '<button id="peek" class="at" style="left:700px;top:-12px;height:40px">'
    "Peek</button>"
    "<script>(()=>{"
    "const name=node=>node&&node.id?node.id:node&&node.nodeName?"
    "node.nodeName.toLowerCase():'window';"
    "let pending=[];let dispatched=0;"
    "const [cancel,cancelKey]=(new URLSearchParams(location.search).get('cancel')"
    "||'').split(':');"
    "if(cancel)window.addEventListener(cancel,event=>{"
    "if(!cancelKey||event.key===cancelKey)event.preventDefault();},true);"
    "const flush=()=>{const batch=pending;pending=[];"
    "fetch('/events',{method:'POST',body:JSON.stringify(batch)});};"
    "setInterval(()=>{if(pending.length)flush();},50);"
    "document.getElementById('handle').addEventListener('dragstart',"
    "event=>event.dataTransfer.setData('text/plain','handle'));"
    "document.getElementById('drop').addEventListener('dragover',"
    "event=>event.preventDefault());"
    "const placed=event=>event.screenX===undefined?null:"
    "Math.abs(event.screenX-event.clientX-window.mozInnerScreenX)<=1&&"
    "Math.abs(event.screenY-event.clientY-window.mozInnerScreenY)<=1;"
    "const record=event=>{const box=event.target.getBoundingClientRect?"
    "event.target.getBoundingClientRect():null;pending.push({"
    "seq:dispatched++,type:event.type,target:name(event.target),trusted:event.isTrusted,"
    "activated:navigator.userActivation.isActive,placed:placed(event),"
    "pointer:event.pointerType??null,buttons:event.buttons??null,"
    "pressure:event.pressure??null,key:event.key??null,code:event.code??null,"
    "inputType:event.inputType??null,data:event.data??null,time:event.timeStamp,"
    "clip:event.clipboardData?event.clipboardData.getData('text/plain'):null,"
    "clipTypes:event.clipboardData?[...event.clipboardData.types]:null,"
    "meta:event.metaKey??null,"
    "x:event.clientX??null,y:event.clientY??null,detail:event.detail??null,"
    "value:'value' in event.target?String(event.target.value):null,"
    "box:box&&[box.left,box.top,box.width,box.height],"
    "scroller:event.type==='wheel'?(event.target.closest('#pane')?'pane':'document'):"
    "event.type==='scroll'?(event.target===document?'document':name(event.target)):null,"
    "offset:event.type!=='scroll'?null:event.target===document?window.scrollY:"
    "event.target.scrollTop,delta:event.deltaY??null,"
    "stack:event.type==='pointerdown'||event.type==='keydown'?"
    "String(new Error().stack):null});};"
    f"for(const type of {json.dumps(RECORDED_EVENTS)})"
    "window.addEventListener(type,record,{capture:true,passive:true});"
    "})();</script>"
)
APPROACH_WINDOW_MS = 1000
APPROACH_MOVES = 5
MIN_HOLD_MS = 40
CENTRE_TOLERANCE_PX = 1.0
SCROLL_ROUNDING_PX = 1.0
FOCUS_TO_TEXT_MS = 50
QUIET_SECONDS = 0.5
RECORD_TIMEOUT_SECONDS = 20.0

Event = dict[str, object]


class RecordingServer:
    def __init__(self) -> None:
        self.events: list[Event] = []
        self._arrived = threading.Condition()
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                page = PAGE.removeprefix(DOCTYPE) if self.path == QUIRKS_PATH else PAGE
                body = page.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                batch = json.loads(self.rfile.read(length))
                with server._arrived:
                    server.events.extend(batch)
                    server._arrived.notify_all()
                self.send_response(204)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/"

    def _quiet(self) -> list[Event]:
        with self._arrived:
            seen = -1
            while seen != len(self.events):
                seen = len(self.events)
                self._arrived.wait(QUIET_SECONDS)
            taken, self.events = self.events, []
            return sorted(taken, key=lambda event: cast("int", event["seq"]))

    async def take(self) -> list[Event]:
        return await asyncio.wait_for(
            asyncio.to_thread(self._quiet), RECORD_TIMEOUT_SECONDS
        )

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


async def at(driver: FirefoxDriver, tab: str, selector: str) -> FirefoxTarget:
    target = await driver.run_page_script(
        tab, f"() => document.querySelector({json.dumps(selector)})"
    )
    assert isinstance(target, FirefoxTarget)
    return target


def unmarked() -> None:
    return None


def of(events: Sequence[Event], kind: str) -> list[Event]:
    return [event for event in events if event["type"] == kind]


def seq(event: Event) -> int:
    return cast("int", event["seq"])


SEQUENCE_EVENTS = ("keydown", "keypress", "keyup", "paste", "beforeinput", "input")


def sequence(events: Sequence[Event]) -> list[tuple[object, ...]]:
    return [
        (
            e["type"],
            e["key"],
            e["meta"],
            e["inputType"],
            e["data"],
            e["clip"],
            e["clipTypes"],
        )
        for e in events
        if e["type"] in SEQUENCE_EVENTS
    ]


def command(key: str) -> tuple[list[tuple[object, ...]], list[tuple[object, ...]]]:
    return (
        [
            ("keydown", "Meta", True, None, None, None, None),
            ("keydown", key, True, None, None, None, None),
        ],
        [
            ("keyup", key, True, None, None, None, None),
            ("keyup", "Meta", False, None, None, None, None),
        ],
    )


def command_v(text: str) -> list[tuple[object, ...]]:
    press, release = command("v")
    return [
        *press,
        ("paste", None, None, None, None, text, ["text/plain"]),
        ("beforeinput", None, None, "insertFromPaste", text, None, None),
        ("input", None, None, "insertFromPaste", text, None, None),
        *release,
    ]


def wheel_travel(events: Sequence[Event], scroller: object) -> float:
    return sum(
        abs(cast("float", event["delta"]))
        for event in of(events, "wheel")
        if event["scroller"] == scroller
    )


def scrolls_ahead_of_their_wheels(events: Sequence[Event]) -> list[Event]:
    ahead = []
    for index, event in enumerate(events):
        if event["type"] != "scroll":
            continue
        scroller = event["scroller"]
        in_flight = next(
            (
                [later]
                for later in of(events[index + 1 :], "wheel")
                if later["scroller"] == scroller
            ),
            [],
        )
        reach = wheel_travel([*events[:index], *in_flight], scroller)
        if cast("float", event["offset"]) > reach + SCROLL_ROUNDING_PX:
            ahead.append(event)
    return ahead


def missing_marks(event: Event, page: str) -> list[str]:
    stack = event["stack"]
    checks = (
        ("isTrusted", event["trusted"] is True),
        (
            "user activation",
            event["type"] not in {"pointerdown", "mousedown"}
            or event["activated"] is True,
        ),
        ("screen position", event["placed"] in {None, True}),
        (
            "mouse pointer",
            not str(event["type"]).startswith("pointer") or event["pointer"] == "mouse",
        ),
        (
            "physical key",
            event["type"] not in {"keydown", "keyup"} or bool(event["code"]),
        ),
        (
            "page-only stack",
            not isinstance(stack, str)
            or all(page in line for line in stack.splitlines() if line),
        ),
    )
    return [mark for mark, present in checks if not present]


def pasteboard_change_count() -> int:
    if sys.platform != "darwin":
        raise unittest.SkipTest("the system clipboard probe needs macOS")
    probe = subprocess.run(
        (
            "osascript",
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('AppKit'); $.NSPasteboard.generalPasteboard.changeCount",
        ),
        check=True,
        capture_output=True,
        text=True,
    )
    return int(probe.stdout)


if TYPE_CHECKING:
    _FixtureBase = FirefoxCase
else:
    _FixtureBase = object


class FirefoxInputFixture(_FixtureBase):
    async def asyncSetUp(self) -> None:
        self.server = RecordingServer()
        self.addCleanup(self.server.__exit__)

    async def opened(
        self, prefs: dict[str, object] | None = None, path: str = "/"
    ) -> tuple[FirefoxDriver, str]:
        config = self.config()
        driver = await self.started(
            FirefoxDriver(
                dataclasses.replace(
                    config, extra_prefs={**config.extra_prefs, **(prefs or {})}
                )
            )
        )
        tab = await driver.create_tab(self.server.url + path.removeprefix("/"))
        await self.server.take()
        return driver, tab.tab_id

    @property
    def patched(self) -> bool:
        return self.engine.name == Engine.FIREFOX_PATCHED

    def assert_real(self, events: Sequence[Event]) -> None:
        self.assertTrue(events)
        for event in events:
            self.assertEqual([], missing_marks(event, self.server.url), event)


@engine_specific(*FIREFOX_ENGINES, covered_by=REAL_INPUT_TESTS)
class FirefoxInputLiveTests(FirefoxInputFixture, FirefoxCase):
    async def test_presses_approach_aim_off_centre_hold_and_carry_buttons(
        self,
    ) -> None:
        driver, tab = await self.opened()
        offsets: list[float] = []
        for _ in range(3):
            await driver.click(
                tab, target=await at(driver, tab, "#click"), mark_visible_input=unmarked
            )
            events = await self.server.take()
            self.assert_real(events)
            (down,) = of(events, "pointerdown")
            (up,) = of(events, "pointerup")
            pressed = cast("float", down["time"])
            approach = [
                event
                for event in of(events, "pointerrawupdate")
                if pressed - APPROACH_WINDOW_MS
                <= cast("float", event["time"])
                <= pressed
            ]
            self.assertGreaterEqual(len(approach), APPROACH_MOVES)
            self.assertGreaterEqual(cast("float", up["time"]) - pressed, MIN_HOLD_MS)
            left, top, width, height = cast("list[float]", down["box"])
            offsets.append(
                max(
                    abs(cast("float", down["x"]) - (left + width / 2)),
                    abs(cast("float", down["y"]) - (top + height / 2)),
                )
            )
            self.assertEqual(1, len(of(events, "click")))
            if self.patched:
                self.assertEqual(1, down["buttons"])
                self.assertEqual(0.5, down["pressure"])
                self.assertEqual(0, up["buttons"])
        self.assertGreater(max(offsets), CENTRE_TOLERANCE_PX)

    async def test_check_and_uncheck_press_the_box(self) -> None:
        driver, tab = await self.opened()
        await driver.check(
            tab, target=await at(driver, tab, "#check"), mark_visible_input=unmarked
        )
        await driver.check(
            tab, target=await at(driver, tab, "#check"), mark_visible_input=unmarked
        )
        await driver.uncheck(
            tab, target=await at(driver, tab, "#check"), mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual(2, len(of(events, "pointerdown")))
        self.assertEqual(2, len(of(events, "change")))

    async def stock_paste(
        self, driver: FirefoxDriver, tab: str
    ) -> tuple[list[Event], FirefoxTarget]:
        source = await at(driver, tab, "#fill")
        for chord in ("Meta+a", "Meta+c"):
            await driver.press(tab, chord, target=source, mark_visible_input=unmarked)
        await self.server.take()
        field = await at(driver, tab, "#type")
        await driver.press(tab, "Meta+v", target=field, mark_visible_input=unmarked)
        return await self.server.take(), field

    async def test_fill_presses_command_v_on_the_browser_clipboard_as_stock_does(
        self,
    ) -> None:
        driver, tab = await self.opened()
        pasteboard = pasteboard_change_count()
        stock, field = await self.stock_paste(driver, tab)
        self.assertEqual(pasteboard, pasteboard_change_count())
        await driver.fill(
            tab, "pasted value", target=field, mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assertEqual(pasteboard, pasteboard_change_count())
        self.assert_real(stock)
        self.assert_real(events)

        self.assertEqual(command_v("seed"), sequence(stock))
        select_all = [*command("a")[0], *command("a")[1]]
        self.assertEqual([*select_all, *command_v("pasted value")], sequence(events))
        self.assertEqual("pasted value", of(events, "input")[-1]["value"])
        self.assertEqual([], of(events, "copy") + of(events, "cut"))

        await driver.press(
            tab,
            "Meta+v",
            target=await at(driver, tab, "#fill"),
            mark_visible_input=unmarked,
        )
        later = await self.server.take()
        self.assertEqual(pasteboard, pasteboard_change_count())
        self.assertEqual(
            "pasted value",
            of(later, "paste")[0]["clip"],
            "a person's clipboard keeps it",
        )

    async def test_fill_inserts_nothing_when_the_page_cancels_the_paste(
        self,
    ) -> None:
        for cancelled in ("keydown:v", "paste", "beforeinput"):
            with self.subTest(cancelled=cancelled):
                driver, tab = await self.opened(path=f"/?cancel={cancelled}")
                stock, field = await self.stock_paste(driver, tab)
                await driver.fill(
                    tab, "pasted value", target=field, mark_visible_input=unmarked
                )
                events = await self.server.take()
                kind, _, key = cancelled.partition(":")
                for seen in (stock, events):
                    (event,) = [e for e in of(seen, kind) if not key or e["key"] == key]
                    self.assertTrue(event["trusted"])
                    self.assertEqual([], of(seen, "input"))
                    if kind == "keydown":
                        self.assertEqual([], of(seen, "paste"))
                self.assertEqual(
                    "ab",
                    await driver.run_page_script(
                        tab, "() => document.querySelector('#type').value"
                    ),
                )
                await driver.stop()

    async def test_type_presses_the_field_then_keys_each_character_at_a_human_pace(
        self,
    ) -> None:
        driver, tab = await self.opened()
        text = "Hi there!"
        await driver.type_text(
            tab,
            text,
            target=await at(driver, tab, "#type"),
            mark_visible_input=unmarked,
        )
        events = await self.server.take()
        self.assert_real(events)
        inserts = [e for e in of(events, "input") if e["inputType"] == "insertText"]
        self.assertEqual(list(text), [e["data"] for e in inserts])
        self.assertEqual("ab" + text, inserts[-1]["value"])
        focus = next(
            e for e in events if e["type"] == "focus" and e["target"] == "type"
        )
        self.assertLess(events.index(of(events, "pointerdown")[0]), events.index(focus))
        self.assertGreaterEqual(
            cast("float", inserts[0]["time"]) - cast("float", focus["time"]),
            FOCUS_TO_TEXT_MS,
        )
        holds: list[float] = []
        downs: list[float] = []
        for insert in inserts:
            index = events.index(insert)
            down = next(
                e
                for e in reversed(events[:index])
                if e["type"] == "keydown" and e["key"] == insert["data"]
            )
            up = next(
                e
                for e in events[index:]
                if e["type"] == "keyup" and e["key"] == insert["data"]
            )
            downs.append(cast("float", down["time"]))
            holds.append(cast("float", up["time"]) - cast("float", down["time"]))
        gaps = [later - earlier for earlier, later in itertools.pairwise(downs)]
        self.assertGreater(len(set(holds)), 1)
        self.assertGreater(len(set(gaps)), 1)

    async def test_select_types_the_option_label_into_the_closed_select(self) -> None:
        driver, tab = await self.opened()
        await driver.select(
            tab,
            "Big Apple",
            target=await at(driver, tab, "#choose"),
            mark_visible_input=unmarked,
        )
        await driver.click(
            tab, target=await at(driver, tab, "#click"), mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual("Big Apple", of(events, "change")[-1]["value"])
        self.assertEqual(
            1, len([e for e in of(events, "click") if e["target"] == "click"])
        )

    async def test_scrolls_turn_the_wheel(self) -> None:
        driver, tab = await self.opened()
        page = await driver.scroll(
            tab, ScrollDirection.DOWN, 400, mark_visible_input=unmarked
        )
        pane = await driver.scroll(
            tab,
            ScrollDirection.DOWN,
            300,
            target=await at(driver, tab, "#pane"),
            mark_visible_input=unmarked,
        )
        await driver.click(
            tab, target=await at(driver, tab, "#far"), mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual(400, page.moved if page else None)
        self.assertEqual(300, pane.moved if pane else None)
        self.assertTrue(of(events, "wheel"))
        self.assertEqual(
            1, len([e for e in of(events, "click") if e["target"] == "far"])
        )
        self.assertEqual(
            {"document", "pane"}, {e["scroller"] for e in of(events, "scroll")}
        )
        self.assertEqual([], scrolls_ahead_of_their_wheels(events))

    async def test_a_quirks_mode_page_is_clicked_in_place_and_revealed_by_wheel(
        self,
    ) -> None:
        driver, tab = await self.opened(path=QUIRKS_PATH)
        self.assertEqual(
            "BackCompat", await driver.run_page_script(tab, "() => document.compatMode")
        )
        await driver.click(
            tab, target=await at(driver, tab, "#click"), mark_visible_input=unmarked
        )
        near = await self.server.take()
        await driver.click(
            tab, target=await at(driver, tab, "#far"), mark_visible_input=unmarked
        )
        far = await self.server.take()
        self.assert_real([*near, *far])
        self.assertEqual([], of(near, "scroll"))
        self.assertEqual(
            1, len([e for e in of(near, "click") if e["target"] == "click"])
        )
        self.assertEqual(1, len([e for e in of(far, "click") if e["target"] == "far"]))
        self.assertTrue(of(far, "wheel"))
        self.assertEqual([], scrolls_ahead_of_their_wheels(far))

    async def test_a_target_cut_off_by_the_document_edge_is_clicked_where_seen(
        self,
    ) -> None:
        driver, tab = await self.opened()
        await driver.click(
            tab, target=await at(driver, tab, "#peek"), mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual([], of(events, "wheel"))
        self.assertEqual(
            1, len([e for e in of(events, "click") if e["target"] == "peek"])
        )

    async def test_pointer_positions_keep_half_pixels_at_two_device_pixels(
        self,
    ) -> None:
        driver, tab = await self.opened({"layout.css.devPixelsPerPx": "2"})
        await driver.click(
            tab, target=await at(driver, tab, "#click"), mark_visible_input=unmarked
        )
        events = await self.server.take()
        self.assert_real(events)
        positions = [cast("float", e["x"]) for e in of(events, "pointerrawupdate")]
        self.assertTrue(any(position % 1 == 0.5 for position in positions), positions)


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=POINTER_TESTS)
class FirefoxDragLiveTests(FirefoxInputFixture, FirefoxCase):
    async def test_drag_carries_a_drag_session_to_the_drop_target(self) -> None:
        driver, tab = await self.opened()
        await driver.drag(
            tab,
            target=await at(driver, tab, "#handle"),
            destination=await at(driver, tab, "#drop"),
            mark_visible_input=unmarked,
        )
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual(
            ["dragstart", "drop", "dragend"],
            [
                e["type"]
                for e in events
                if e["type"] in {"dragstart", "drop", "dragend"}
            ],
        )
        self.assertEqual("drop", of(events, "drop")[0]["target"])
