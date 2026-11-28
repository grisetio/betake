from __future__ import annotations

import asyncio
import itertools
import json
import sqlite3
import sys
import threading
import time
from collections.abc import Iterator, Mapping, Sequence
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import TYPE_CHECKING, Final, Self, cast

from tests.firefox_live_support import AdapterConfig, FirefoxCase
from tests.live_adapter import AdapterError, LiveAdapter
from tests.live_engines import (
    Engine,
    Platform,
    engine_neutral,
    engine_specific,
    parallel_live,
    quarantined,
    serial_live,
)
from tests.macos_windows import OnScreenWindow, on_screen_windows
from tests.test_live_native_windows import (
    OPEN_AND_SAVE_PANEL_OWNER,
    browser_processes,
)

POINTER_TESTS = "tests.test_live_pointer.LivePointerTests"
RECORDED_EVENTS = (
    "pointerrawupdate",
    "pointermove",
    "mousemove",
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
    "cancel",
)
DOCTYPE = "<!doctype html>"
BUSY_MS = 30_000
QUIRKS_PATH = "/quirks"
SHADOW_PATH = "/shadow"
SHADOW_PAGE = (
    f"{DOCTYPE}<title>shadow</title>"
    '<div id="outer"></div><div id="nested"></div><div id="closed"></div>'
    "<script>(()=>{"
    "const field=(root,value)=>{const input=document.createElement('input');"
    "input.value=value;root.append(input);return input;};"
    "field(document.getElementById('outer').attachShadow({mode:'open'}),'seed');"
    "const middle=document.createElement('div');"
    "document.getElementById('nested').attachShadow({mode:'open'}).append(middle);"
    "field(middle.attachShadow({mode:'open'}),'ab');"
    "const host=document.getElementById('closed');"
    "const kept=field(host.attachShadow({mode:'closed'}),'kept');"
    "kept.addEventListener('input',()=>{host.dataset.value=kept.value;});"
    "})();</script>"
)
OUTER_FIELD = "() => document.querySelector('#outer').shadowRoot.querySelector('input')"
NESTED_FIELD = (
    "() => document.querySelector('#nested').shadowRoot.querySelector('div')"
    ".shadowRoot.querySelector('input')"
)
SHADOW_VALUES = (
    "() => [(" + OUTER_FIELD + ")().value, (" + NESTED_FIELD + ")().value, "
    "document.querySelector('#closed').dataset.value ?? null]"
)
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
    '<input id="trap" class="at" style="left:60px;top:420px" '
    'onmousedown="event.preventDefault()">'
    '<label id="agree" class="at" style="left:300px;top:420px">Agree '
    '<input id="hidden-box" type="checkbox" style="opacity:0"></label>'
    '<input id="file" type="file" class="at" style="left:60px;top:480px">'
    '<input id="file-two" type="file" class="at" style="left:60px;top:540px">'
    '<p id="words" class="at" style="left:300px;top:600px">quick brown</p>'
    '<button id="confirm" class="at" style="left:700px;top:120px" '
    "onclick=\"confirm('sure?')\">Confirm</button>"
    '<form class="at" style="left:700px;top:200px" action="/">'
    '<input id="submit-field" name="landed"></form>'
    '<input id="date" type="date" class="at" style="left:700px;top:300px">'
    '<button id="below-date" class="at" '
    'style="left:700px;top:340px;width:200px;height:40px">Below</button>'
    '<button id="zoomed" class="at" '
    'style="left:600px;top:500px;width:40px;height:30px">Z</button>'
    "<script>(()=>{"
    "const name=node=>node&&node.id?node.id:node&&node.nodeName?"
    "node.nodeName.toLowerCase():'window';"
    "let pending=[];let dispatched=0;"
    "const [cancel,cancelKey]=(new URLSearchParams(location.search).get('cancel')"
    "||'').split(':');"
    "if(cancel)window.addEventListener(cancel,event=>{"
    "if(!cancelKey||event.key===cancelKey)event.preventDefault();},true);"
    "const params=new URLSearchParams(location.search);"
    "if(params.get('busy'))window.addEventListener(params.get('busy'),()=>{"
    f"const begun=performance.now();while(performance.now()-begun<{BUSY_MS}){{}}"
    "},true);"
    "if(params.get('shift'))window.addEventListener('mousemove',()=>setTimeout(()=>{"
    "const moved=document.getElementById(params.get('shift'));"
    "moved.style.left='700px';moved.style.top='400px';},30),{once:true});"
    "if(params.get('swap'))window.addEventListener('mousemove',()=>setTimeout(()=>{"
    "const old=document.getElementById('click');const twin=old.cloneNode(true);"
    "if(params.get('swap')==='other')twin.textContent='Other';"
    "old.replaceWith(twin);},30),{once:true});"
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
    "meta:event.metaKey??null,href:location.search,"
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
PARKED = "#below-date"
MIN_HOLD_MS = 40
CENTRE_TOLERANCE_PX = 1.0
SCROLL_ROUNDING_PX = 1.0
FOCUS_TO_TEXT_MS = 50
QUIET_SECONDS = 0.5
UNANSWERED_CHOOSER_SECONDS = 6.0
WINDOW_POLL_SECONDS = 0.05
CHOOSER_TIMEOUT_SECONDS = 5.0
CHOOSER_POLL_SECONDS = 0.1
DOM_CONTENT_LOADED = "domcontentloaded"
OPEN_CHOOSERS = (
    "() => [...document.querySelectorAll('input[type=file]:open')].map(i => i.id)"
)
RECORD_TIMEOUT_SECONDS = 20.0
WEDGED_BUDGET_MS = 8_000
WEDGED_SLACK_SECONDS = 1.0
DIALOG_BUDGET_MS = 8_000
QUICK_FIND_KEYS = ("b", "Escape", "/", "q", "u", "Escape", "b")
PAGE_FOCUS_AND_SELECTION = "() => [document.hasFocus(), String(getSelection())]"
PRESSED = ["keydown", "keypress", "keyup"]
TAKEN_BY_FIND = ["keydown", "keypress"]
QUICK_FIND_SEEN = [
    ("b", PRESSED, [True, ""]),
    ("Escape", ["keydown", "keyup"], [True, ""]),
    ("/", TAKEN_BY_FIND, [False, ""]),
    ("q", TAKEN_BY_FIND, [False, "q"]),
    ("u", TAKEN_BY_FIND, [False, "u"]),
    ("Escape", ["keydown", "keyup"], [True, "u"]),
    ("b", TAKEN_BY_FIND, [False, "b"]),
]
ZOOM_POLL_SECONDS = 0.1
ZOOM_TIMEOUT_SECONDS = 5.0
APP_UNITS_PER_CSS_PIXEL = 60
SITE_ZOOMS = (1.1, 0.9)
FULL_ZOOM_SETTING = "browser.content.full-zoom"
FIXTURE_HOST = "127.0.0.1"
OTHER_SITE_HOST = "localhost"
OPEN_SELECT = "() => document.querySelector('#choose').matches(':open')"
OPEN_DATE = "() => document.querySelector('#date').matches(':open')"
DATE_ICON_INSET_PX = 10
MACOS = sys.platform == "darwin"
EDITING_COMMAND = "Meta" if MACOS else "Control"
HISTORY_BACK_CHORD = "Meta+ArrowLeft" if MACOS else "Alt+ArrowLeft"
DOUBLE_CLICK_SECONDS = 0.5
INVALID_TARGET = "invalid_target"
STALE_REF = "stale_ref"
DEADLINE_EXPIRED = "deadline_expired"
CLIPBOARD_READ_PREFS: Final[Mapping[str, object]] = {
    "dom.events.testing.asyncClipboard": True
}
READ_CLIPBOARD = "() => navigator.clipboard.readText()"
REFUSED_CHORDS = (
    *(f"{EDITING_COMMAND}+{key}" for key in "twlqv"),
    HISTORY_BACK_CHORD,
    f"{EDITING_COMMAND}+Shift+Delete",
    "Shift+Escape",
    "F6",
)

Event = dict[str, object]


class RecordingServer:
    def __init__(self) -> None:
        self.events: list[Event] = []
        self._arrived = threading.Condition()
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                page = {
                    QUIRKS_PATH: PAGE.removeprefix(DOCTYPE),
                    SHADOW_PATH: SHADOW_PAGE,
                }.get(self.path, PAGE)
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


def plain(value: object) -> object:
    if isinstance(value, Mapping):
        return {
            key: plain(item)
            for key, item in cast("Mapping[str, object]", value).items()
        }
    if isinstance(value, tuple):
        return [plain(item) for item in cast("tuple[object, ...]", value)]
    return value


async def run_script(driver: LiveAdapter, tab: str, script: str) -> object:
    return plain(await driver.run_page_script(tab, script, None))


def element_target(value: object) -> str:
    assert isinstance(value, Mapping), value
    marker = cast("Mapping[str, object]", value)
    assert set(marker) == {"$element", "$document"}, marker
    return json.dumps([0, marker["$document"], marker["$element"]])


async def at(driver: LiveAdapter, tab: str, selector: str) -> str:
    return element_target(
        await run_script(
            driver, tab, f"() => document.querySelector({json.dumps(selector)})"
        )
    )


async def found(driver: LiveAdapter, tab: str, script: str) -> str:
    return element_target(await run_script(driver, tab, script))


async def clipboard_text(driver: LiveAdapter, tab: str) -> object:
    return await run_script(driver, tab, READ_CLIPBOARD)


def of(events: Sequence[Event], kind: str) -> list[Event]:
    return [event for event in events if event["type"] == kind]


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


def seed_site_zoom(profile: Path, host: str, zoom: float) -> None:
    database = profile / "content-prefs.sqlite"
    if not database.exists():
        raise AssertionError("the browser kept no content preferences")
    with closing(sqlite3.connect(database)) as prefs, prefs:
        prefs.execute("INSERT INTO groups(name) VALUES (?)", (host,))
        prefs.execute("INSERT INTO settings(name) VALUES (?)", (FULL_ZOOM_SETTING,))
        prefs.execute(
            "INSERT INTO prefs(groupID, settingID, value, timestamp) "
            "SELECT groups.id, settings.id, ?, 0 FROM groups, settings "
            "WHERE groups.name = ? AND settings.name = ?",
            (zoom, host, FULL_ZOOM_SETTING),
        )


def keyed(events: Sequence[Event], key: str) -> list[Event]:
    return [e for e in events if e["type"] == "keydown" and e["key"] == key]


def clicked(events: Sequence[Event], target: str) -> list[Event]:
    return [e for e in of(events, "click") if e["target"] == target]


if TYPE_CHECKING:
    _FixtureBase = FirefoxCase
else:
    _FixtureBase = object


class ClipboardReadable(_FixtureBase):
    def _config_under(self, base: Path, run: int, **changes: object) -> AdapterConfig:
        prefs = cast("Mapping[str, object]", changes.pop("firefox_prefs", {}))
        return super()._config_under(
            base, run, firefox_prefs={**CLIPBOARD_READ_PREFS, **prefs}, **changes
        )


class FirefoxInputFixture(ClipboardReadable):
    async def asyncSetUp(self) -> None:
        self.server = RecordingServer()
        self.addCleanup(self.server.__exit__)

    async def opened(
        self, prefs: dict[str, object] | None = None, path: str = "/"
    ) -> tuple[LiveAdapter, str]:
        if prefs is None:
            driver = await self.started()
        else:
            driver = await self.started(self.adapter(self.config(firefox_prefs=prefs)))
        tab = await driver.create_tab(self.server.url + path.removeprefix("/"))
        await self.server.take()
        return driver, tab.tab_id

    @property
    def patched(self) -> bool:
        return self.engine.name == Engine.FIREFOX_PATCHED

    async def zoomed_to(self, driver: LiveAdapter, tab: str, ratio: float) -> None:
        loop = asyncio.get_running_loop()
        until = loop.time() + ZOOM_TIMEOUT_SECONDS
        while True:
            current = await run_script(driver, tab, "() => devicePixelRatio")
            if round(APP_UNITS_PER_CSS_PIXEL / cast("float", current)) == round(
                APP_UNITS_PER_CSS_PIXEL / ratio
            ):
                return
            if loop.time() >= until:
                self.fail(f"the page zoom stayed at {current}, not {ratio}")
            await asyncio.sleep(ZOOM_POLL_SECONDS)

    async def elsewhere(self, driver: LiveAdapter) -> str:
        url = self.server.url.replace(FIXTURE_HOST, OTHER_SITE_HOST)
        tab = (await driver.create_tab(url)).tab_id
        await self.server.take()
        return tab

    async def press(
        self,
        driver: LiveAdapter,
        tab: str,
        selector: str,
        deadline_ms: int | None = None,
    ) -> None:
        await driver.click(
            tab, target=await at(driver, tab, selector), deadline_ms=deadline_ms
        )

    def assert_real(self, events: Sequence[Event]) -> None:
        self.assertTrue(events)
        for event in events:
            self.assertEqual([], missing_marks(event, self.server.url), event)


@parallel_live
@engine_neutral
class FirefoxInputLiveTests(FirefoxInputFixture, FirefoxCase):
    shared_driver = True

    async def test_presses_approach_aim_off_centre_hold_and_carry_buttons(
        self,
    ) -> None:
        driver, tab = await self.opened()
        offsets: list[float] = []
        for _ in range(3):
            await driver.hover(tab, target=await at(driver, tab, PARKED))
            await self.server.take()
            await driver.click(tab, target=await at(driver, tab, "#click"))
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
        await driver.check(tab, target=await at(driver, tab, "#check"))
        await driver.check(tab, target=await at(driver, tab, "#check"))
        await driver.uncheck(tab, target=await at(driver, tab, "#check"))
        events = await self.server.take()
        self.assert_real(events)
        self.assertEqual(2, len(of(events, "pointerdown")))
        self.assertEqual(2, len(of(events, "change")))

    async def test_fill_and_type_reach_fields_inside_open_shadow_roots(
        self,
    ) -> None:
        driver, tab = await self.opened(path=SHADOW_PATH)
        for script, text, more in (
            (OUTER_FIELD, "ops@example.test", "x"),
            (NESTED_FIELD, "deep", "er"),
        ):
            await driver.fill(tab, text, target=await found(driver, tab, script))
            await driver.type_text(tab, more, target=await found(driver, tab, script))
        self.assertEqual(
            ["ops@example.testx", "deeper", None],
            await run_script(driver, tab, SHADOW_VALUES),
        )

    async def test_a_closed_shadow_root_stays_out_of_reach(self) -> None:
        driver, tab = await self.opened(path=SHADOW_PATH)
        for operation in (driver.fill, driver.type_text):
            with self.assertRaises(AdapterError) as raised:
                await operation(tab, "x", target=await at(driver, tab, "#closed"))
            self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertEqual(
            ["seed", "ab", None], await run_script(driver, tab, SHADOW_VALUES)
        )

    async def test_type_presses_the_field_then_keys_each_character_at_a_human_pace(
        self,
    ) -> None:
        driver, tab = await self.opened()
        text = "Hi there!"
        await driver.type_text(tab, text, target=await at(driver, tab, "#type"))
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

    @quarantined(573, Platform.LINUX)
    async def test_select_chooses_from_the_open_dropdown_with_one_change(
        self,
    ) -> None:
        driver, tab = await self.opened()
        await driver.select(tab, "Big Apple", target=await at(driver, tab, "#choose"))
        await driver.click(tab, target=await at(driver, tab, "#click"))
        events = await self.server.take()
        self.assert_real(events)
        chosen = [e for e in events if e["type"] in {"input", "change"}]
        self.assertEqual(
            [("input", "Big Apple"), ("change", "Big Apple")],
            [(e["type"], e["value"]) for e in chosen],
        )
        *tabs, opener = of(events, "keydown")
        self.assertEqual({"Tab"}, {e["key"] for e in tabs})
        self.assertEqual(
            ("ArrowDown", "choose", "Alpha"),
            (opener["key"], opener["target"], opener["value"]),
        )
        self.assertEqual(
            1, len([e for e in of(events, "click") if e["target"] == "click"])
        )

    @quarantined(572, Platform.LINUX)
    async def test_scrolls_turn_the_wheel(self) -> None:
        driver, tab = await self.opened()
        page = await driver.scroll(tab, "down", 400)
        pane = await driver.scroll(
            tab, "down", 300, target=await at(driver, tab, "#pane")
        )
        await driver.click(tab, target=await at(driver, tab, "#far"))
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

    @quarantined(572, Platform.LINUX)
    async def test_a_quirks_mode_page_is_clicked_in_place_and_revealed_by_wheel(
        self,
    ) -> None:
        driver, tab = await self.opened(path=QUIRKS_PATH)
        self.assertEqual(
            "BackCompat", await run_script(driver, tab, "() => document.compatMode")
        )
        await driver.click(tab, target=await at(driver, tab, "#click"))
        near = await self.server.take()
        await driver.click(tab, target=await at(driver, tab, "#far"))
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
        await driver.click(tab, target=await at(driver, tab, "#peek"))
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
        await driver.click(tab, target=await at(driver, tab, "#click"))
        events = await self.server.take()
        self.assert_real(events)
        positions = [cast("float", e["x"]) for e in of(events, "pointerrawupdate")]
        self.assertTrue(any(position % 1 == 0.5 for position in positions), positions)

    async def test_a_page_that_stops_answering_frees_input_and_the_clipboard(
        self,
    ) -> None:
        driver, tab = await self.opened(path="/?busy=input")
        other = await self.elsewhere(driver)
        field = await at(driver, tab, "#fill")
        loop = asyncio.get_running_loop()
        begun = loop.time()
        with self.assertRaises(AdapterError) as caught:
            await driver.fill(tab, "secret", target=field, deadline_ms=WEDGED_BUDGET_MS)
        self.assertEqual(DEADLINE_EXPIRED, caught.exception.kind)
        self.assertLess(
            loop.time() - begun, WEDGED_BUDGET_MS / 1000 + WEDGED_SLACK_SECONDS
        )
        await self.press(driver, other, "#click")
        self.assertEqual(1, len(clicked(await self.server.take(), "click")))
        self.assertEqual("", await clipboard_text(driver, other))
        await self.discard_shared_driver()

    async def test_a_click_that_opens_confirm_frees_input_for_the_next_session(
        self,
    ) -> None:
        driver, tab = await self.opened()
        other = await self.elsewhere(driver)
        loop = asyncio.get_running_loop()
        begun = loop.time()
        await self.press(driver, tab, "#confirm", deadline_ms=DIALOG_BUDGET_MS)
        self.assertLess(loop.time() - begun, DIALOG_BUDGET_MS / 1000)
        await self.press(driver, other, "#click")
        self.assertEqual(1, len(clicked(await self.server.take(), "click")))

    async def test_a_target_that_moves_during_the_glide_is_not_pressed(
        self,
    ) -> None:
        driver, tab = await self.opened(path="/?shift=click")
        with self.assertRaises(AdapterError) as caught:
            await self.press(driver, tab, "#click")
        self.assertEqual(STALE_REF, caught.exception.code)
        events = await self.server.take()
        self.assertTrue(of(events, "mousemove"))
        self.assertEqual([], of(events, "pointerdown") + of(events, "mousedown"))

    async def test_a_target_replaced_by_its_twin_during_the_glide_is_pressed(
        self,
    ) -> None:
        driver, tab = await self.opened(path="/?swap=same")
        await self.press(driver, tab, "#click")
        self.assertEqual(1, len(clicked(await self.server.take(), "click")))

    async def test_a_target_replaced_by_another_control_is_not_pressed(
        self,
    ) -> None:
        driver, tab = await self.opened(path="/?swap=other")
        with self.assertRaises(AdapterError) as caught:
            await self.press(driver, tab, "#click")
        self.assertEqual(STALE_REF, caught.exception.code)
        events = await self.server.take()
        self.assertEqual([], of(events, "pointerdown") + of(events, "mousedown"))

    async def test_a_return_that_submits_stops_the_rest_of_the_text(self) -> None:
        driver, tab = await self.opened()
        field = await at(driver, tab, "#submit-field")
        with self.assertRaises(AdapterError) as caught:
            await driver.type_text(tab, "ab\ncdefghijklmnop", target=field)
        self.assertEqual(STALE_REF, caught.exception.code)
        events = await self.server.take()
        landed = [e for e in events if "landed" in str(e["href"])]
        self.assertTrue(landed, "the form submitted and the next page loaded")
        self.assertEqual(
            [],
            [
                (e["type"], e["key"])
                for e in landed
                if e["key"] and (e["type"], e["key"]) != ("keyup", "Enter")
            ],
        )

    async def test_a_press_that_does_not_focus_the_field_sends_no_keys(
        self,
    ) -> None:
        driver, tab = await self.opened()
        await driver.click(tab, target=await at(driver, tab, "#type"))
        await self.server.take()
        with self.assertRaises(AdapterError) as raised:
            await driver.fill(tab, "secret", target=await at(driver, tab, "#trap"))
        events = await self.server.take()
        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertEqual([], of(events, "keydown") + of(events, "input"))
        self.assertEqual(1, len(of(events, "pointerdown")))
        self.assertEqual(
            ["ab", ""],
            await run_script(
                driver,
                tab,
                "() => ['#type', '#trap'].map(s => document.querySelector(s).value)",
            ),
        )

    async def test_presses_land_on_target_at_site_zoom(self) -> None:
        for zoom in SITE_ZOOMS:
            with self.subTest(zoom=zoom):
                config = self.config()
                seeding = self.adapter(config)
                await seeding.start()
                try:
                    await seeding.create_tab(self.server.url)
                finally:
                    await seeding.stop()
                seed_site_zoom(
                    Path(cast("str", config["profile_dir"])), FIXTURE_HOST, zoom
                )
                driver = await self.started(self.adapter(config))
                tab = (await driver.create_tab(self.server.url)).tab_id
                identity = cast(
                    "Mapping[str, object] | None", config["machine_identity"]
                )
                base = 1 if identity is None else cast("int", identity["pixel_ratio"])
                await self.zoomed_to(driver, tab, zoom * base)
                await self.server.take()
                await driver.click(tab, target=await at(driver, tab, "#zoomed"))
                events = await self.server.take()
                self.assert_real(events)
                self.assertEqual(1, len(clicked(events, "zoomed")))
                (down,) = of(events, "pointerdown")
                self.assertEqual("zoomed", down["target"])
                await driver.stop()

    async def test_browser_shortcuts_are_refused_before_any_key(self) -> None:
        driver, tab = await self.opened()
        field = await at(driver, tab, "#type")
        for chord in REFUSED_CHORDS:
            for target in (None, field):
                with self.subTest(chord=chord, target=target is not None):
                    with self.assertRaises(AdapterError) as raised:
                        await driver.press(tab, chord, target=target)
                    self.assertEqual(INVALID_TARGET, raised.exception.code)
        events = await self.server.take()
        self.assertEqual([], of(events, "keydown"))
        self.assertEqual(
            self.server.url,
            await run_script(driver, tab, "() => location.href"),
        )

    async def test_a_hidden_checkbox_is_pressed_through_its_label(self) -> None:
        driver, tab = await self.opened()
        await driver.check(tab, target=await at(driver, tab, "#hidden-box"))
        events = await self.server.take()
        self.assert_real(events)
        (down,) = of(events, "pointerdown")
        self.assertIn(down["target"], {"agree", "hidden-box"})
        self.assertEqual([], keyed(events, "Tab") + keyed(events, " "))
        self.assertTrue(
            await run_script(
                driver, tab, "() => document.querySelector('#hidden-box').checked"
            )
        )

    async def test_quick_presses_on_one_spot_stay_single_clicks(self) -> None:
        driver, tab = await self.opened()
        for _ in range(2):
            await driver.click(
                tab,
                target=await at(driver, tab, "#click"),
                point={"x": 40, "y": 30},
            )
        events = await self.server.take()
        self.assert_real(events)
        first, second = of(events, "pointerdown")
        self.assertGreaterEqual(
            cast("float", second["time"]) - cast("float", first["time"]),
            DOUBLE_CLICK_SECONDS * 1000,
        )
        self.assertEqual([1, 1], [e["detail"] for e in clicked(events, "click")])
        self.assertEqual([], of(events, "dblclick"))

    async def test_the_pointer_never_moves_in_place(self) -> None:
        driver, tab = await self.opened()
        for selector in ("#click", "#check", "#click"):
            await driver.hover(tab, target=await at(driver, tab, selector))
            await driver.click(tab, target=await at(driver, tab, selector))
        events = await self.server.take()
        self.assert_real(events)
        moves = [(e["x"], e["y"]) for e in events if e["type"] in {"pointerrawupdate"}]
        self.assertTrue(moves)
        self.assertEqual(
            [], [pair for pair in itertools.pairwise(moves) if pair[0] == pair[1]]
        )

    @quarantined(573, Platform.LINUX)
    async def test_an_open_dropdown_takes_the_approach_and_closes_at_the_press(
        self,
    ) -> None:
        driver, tab = await self.opened()
        await driver.click(tab, target=await at(driver, tab, "#choose"))
        opened = await self.server.take()
        self.assertEqual([], clicked(opened, "choose"))
        self.assertTrue(await run_script(driver, tab, OPEN_SELECT))
        await driver.click(tab, target=await at(driver, tab, "#click"))
        events = await self.server.take()
        self.assert_real(events)
        (down,) = of(events, "pointerdown")
        self.assertEqual("click", down["target"])
        self.assertEqual(1, len(of(events, "pointerup")))
        self.assertEqual(1, len(of(events, "mouseup")))
        self.assertEqual([], of(events[: events.index(down)], "pointerrawupdate"))
        self.assertEqual([1], [e["detail"] for e in clicked(events, "click")])
        self.assertEqual(
            [False, "Alpha"],
            await run_script(
                driver,
                tab,
                "() => [document.querySelector('#choose').matches(':open'), "
                "document.querySelector('#choose').value]",
            ),
        )

    async def test_an_open_date_panel_closes_before_a_press_beneath_it(
        self,
    ) -> None:
        driver, tab = await self.opened()
        width, height = cast(
            "list[float]",
            await run_script(
                driver,
                tab,
                "() => { const box = document.querySelector('#date')"
                ".getBoundingClientRect(); return [box.width, box.height]; }",
            ),
        )
        await driver.click(
            tab,
            target=await at(driver, tab, "#date"),
            point={"x": width - DATE_ICON_INSET_PX, "y": height / 2},
        )
        self.assertTrue(await run_script(driver, tab, OPEN_DATE))
        await self.server.take()
        await driver.click(tab, target=await at(driver, tab, "#below-date"))
        events = await self.server.take()
        self.assertEqual(1, len(clicked(events, "below-date")))
        self.assertFalse(await run_script(driver, tab, OPEN_DATE))

    async def test_a_slash_opens_quick_find_which_then_takes_each_letter(
        self,
    ) -> None:
        driver, tab = await self.opened()
        seen: list[tuple[str, list[str], object]] = []
        for key in QUICK_FIND_KEYS:
            await driver.press(tab, key, target=None)
            await asyncio.sleep(QUIET_SECONDS)
            events = [e for e in await self.server.take() if e["key"] == key]
            self.assert_real(events)
            seen.append(
                (
                    key,
                    [str(event["type"]) for event in events],
                    await run_script(driver, tab, PAGE_FOCUS_AND_SELECTION),
                )
            )
        self.assertEqual(QUICK_FIND_SEEN, seen)


@contextmanager
def watched_windows() -> Iterator[list[OnScreenWindow]]:
    browser = browser_processes()
    if not browser:
        raise AssertionError("the browser runs under the test process")
    before = {window.window_id for window in on_screen_windows()}
    appeared: list[OnScreenWindow] = []
    stopped = threading.Event()

    def watch() -> None:
        while not stopped.is_set():
            appeared.extend(
                window
                for window in on_screen_windows()
                if window.window_id not in before
                and (window.pid in browser or window.owner == OPEN_AND_SAVE_PANEL_OWNER)
                and window not in appeared
            )
            time.sleep(WINDOW_POLL_SECONDS)

    watcher = threading.Thread(target=watch, daemon=True)
    watcher.start()
    try:
        yield appeared
    finally:
        stopped.set()
        watcher.join()


@serial_live("watches host on-screen windows")
@engine_neutral
class FirefoxInputWindowTests(FirefoxInputFixture, FirefoxCase):
    async def until_open_choosers(
        self, driver: LiveAdapter, tab: str, expected: list[str]
    ) -> None:
        loop = asyncio.get_running_loop()
        until = loop.time() + CHOOSER_TIMEOUT_SECONDS
        while (found := await run_script(driver, tab, OPEN_CHOOSERS)) != expected:
            if loop.time() >= until:
                self.fail(f"the page held {found} open, not {expected}")
            await asyncio.sleep(CHOOSER_POLL_SECONDS)

    async def chooser_reported(self, driver: LiveAdapter, tab: str) -> bool:
        loop = asyncio.get_running_loop()
        until = loop.time() + CHOOSER_TIMEOUT_SECONDS
        while not driver.take_unanswered_file_chooser(tab):
            if loop.time() >= until:
                return False
            await asyncio.sleep(CHOOSER_POLL_SECONDS)
        return True

    async def test_a_file_chooser_stays_open_unanswered_without_a_panel(self) -> None:
        driver, tab = await self.opened()
        with watched_windows() as appeared:
            await self.press(driver, tab, "#file")
            await self.until_open_choosers(driver, tab, ["file"])
            self.assertTrue(await self.chooser_reported(driver, tab))
            await asyncio.sleep(UNANSWERED_CHOOSER_SECONDS)
            self.assertEqual(["file"], await run_script(driver, tab, OPEN_CHOOSERS))
            await self.press(driver, tab, "#file")
            await asyncio.sleep(QUIET_SECONDS)
            self.assertEqual(["file"], await run_script(driver, tab, OPEN_CHOOSERS))
            self.assertFalse(driver.take_unanswered_file_chooser(tab))
            await self.press(driver, tab, "#file-two")
            await self.until_open_choosers(driver, tab, ["file", "file-two"])
            self.assertTrue(await self.chooser_reported(driver, tab))
            await self.press(driver, tab, "#click")
            events = await self.server.take()
            self.assertEqual(1, len(clicked(events, "click")))
            self.assertEqual(
                [], [e for e in events if e["type"] in ("cancel", "change")]
            )
            await driver.navigate(tab, self.server.url, wait_until=DOM_CONTENT_LOADED)
            await self.server.take()
            await self.press(driver, tab, "#file")
            await self.until_open_choosers(driver, tab, ["file"])
            self.assertTrue(await self.chooser_reported(driver, tab))
            await driver.close_tab(tab)
            other = (await driver.create_tab(self.server.url)).tab_id
            await self.server.take()
            await self.press(driver, other, "#click")
            self.assertEqual(1, len(clicked(await self.server.take(), "click")))
        self.assertEqual([], appeared)
        self.assertFalse(driver.take_unanswered_file_chooser(other))


@parallel_live
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=POINTER_TESTS)
class FirefoxDragLiveTests(FirefoxInputFixture, FirefoxCase):
    @quarantined(574, Platform.LINUX)
    async def test_drag_carries_a_drag_session_to_the_drop_target(self) -> None:
        driver, tab = await self.opened()
        await driver.drag(
            tab,
            target=await at(driver, tab, "#handle"),
            destination=await at(driver, tab, "#drop"),
            hold=False,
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
