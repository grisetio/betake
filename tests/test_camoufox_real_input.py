from __future__ import annotations

import itertools
import json
import os
import subprocess
import sys
import threading
import time
import unittest
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from http.server import ThreadingHTTPServer
from typing import cast
from urllib.parse import parse_qs, urlparse

from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    QuietHandler,
    looked_refs,
    snapshot_ref,
)

RECORDED_EVENTS = (
    "pointerover",
    "pointerenter",
    "pointerdown",
    "pointermove",
    "pointerup",
    "pointerout",
    "pointerleave",
    "pointercancel",
    "gotpointercapture",
    "lostpointercapture",
    "mouseover",
    "mouseenter",
    "mousedown",
    "mousemove",
    "mouseup",
    "mouseout",
    "mouseleave",
    "click",
    "dblclick",
    "auxclick",
    "contextmenu",
    "keydown",
    "keypress",
    "keyup",
    "beforeinput",
    "input",
    "change",
    "select",
    "compositionstart",
    "compositionupdate",
    "compositionend",
    "focus",
    "blur",
    "focusin",
    "focusout",
    "wheel",
    "scroll",
    "scrollend",
    "dragstart",
    "drag",
    "dragenter",
    "dragover",
    "dragleave",
    "drop",
    "dragend",
    "touchstart",
    "touchmove",
    "touchend",
    "touchcancel",
    "copy",
    "cut",
    "paste",
)

RECORDING_PAGE = (
    "<html><head><title>Input Record</title><style>"
    "body{margin:0;height:3000px;font-family:sans-serif}"
    "#spot{position:absolute;left:0;top:0;width:240px;height:140px;"
    "background:#cde}"
    "#controls{position:absolute;left:280px;top:20px;width:320px}"
    "#controls>*,#choices>*{display:block;margin:6px 0}"
    "#choices{position:absolute;left:640px;top:20px;width:240px}"
    "#handle{position:absolute;left:40px;top:220px;width:120px;height:80px;"
    "background:#9ad;cursor:grab;user-select:none;touch-action:none}"
    "#pane{position:absolute;left:280px;top:330px;width:240px;height:160px;"
    "overflow:auto}#pane-content{height:1200px}"
    "</style></head><body>"
    '<div id="spot"></div>'
    '<div id="controls">'
    '<button id="click-target" type="button">Click target</button>'
    '<button id="hover-target" type="button">Hover target</button>'
    '<label for="type-field">Type field</label><input id="type-field" value="ab">'
    '<label for="fill-field">Fill field</label><input id="fill-field" value="seed">'
    '<label for="press-field">Press field</label><input id="press-field">'
    "</div>"
    '<div id="choices">'
    '<label><input id="check-target" type="checkbox">Check target</label>'
    '<button id="upload-target" type="button">Upload target</button>'
    '<input id="upload-file" type="file" hidden>'
    "</div>"
    '<div id="handle"></div>'
    '<div id="pane" role="region" aria-label="Scroll pane" tabindex="0">'
    '<div id="pane-content">pane content</div></div>'
    "<script>(()=>{"
    "document.getElementById('upload-target').addEventListener('click',()=>"
    "document.getElementById('upload-file').showPicker());"
    "const load=new URLSearchParams(location.search).get('load');"
    "const name=node=>node===window?'window':node&&node.id?node.id:"
    "node&&node.nodeName?node.nodeName.toLowerCase():String(node);"
    "const mutations=[];"
    "new MutationObserver(records=>{for(const record of records){"
    "mutations.push({type:record.type,target:name(record.target),"
    "attribute:record.attributeName,"
    "added:[...record.addedNodes].map(name),"
    "removed:[...record.removedNodes].map(name)});}})"
    ".observe(document,{subtree:true,childList:true,attributes:true,"
    "characterData:true});"
    "const state=at=>JSON.stringify({at,"
    "globals:Object.getOwnPropertyNames(window).sort(),"
    "documentProperties:Object.getOwnPropertyNames(document).sort(),"
    "expandos:[...document.querySelectorAll('*')].flatMap(element=>"
    "Object.getOwnPropertyNames(element).map(key=>name(element)+'.'+key)),"
    "markup:document.documentElement.outerHTML,"
    "styleSheets:document.styleSheets.length,"
    "adoptedStyleSheets:document.adoptedStyleSheets.length,"
    "mutations});"
    "const report=at=>navigator.sendBeacon("
    "'/report?load='+encodeURIComponent(load),state(at));"
    "let sequence=0,pending=[],timer=null;"
    "const flush=()=>{timer=null;const batch=pending;pending=[];"
    "fetch('/events?load='+encodeURIComponent(load),"
    "{method:'POST',body:JSON.stringify(batch),keepalive:true});};"
    "const placed=event=>event.screenX===undefined||event.clientX===undefined?"
    "null:Math.abs(event.screenX-event.clientX-window.mozInnerScreenX)<=1&&"
    "Math.abs(event.screenY-event.clientY-window.mozInnerScreenY)<=1;"
    "const record=event=>{pending.push({sequence:sequence++,"
    "type:event.type,target:name(event.target),trusted:event.isTrusted,"
    "activated:navigator.userActivation.isActive,placed:placed(event),"
    "pointer:event.pointerType===undefined?null:event.pointerType,"
    "key:event.key===undefined?null:event.key,"
    "code:event.code===undefined?null:event.code,"
    "editing:event instanceof InputEvent,"
    "inputType:event.inputType===undefined?null:event.inputType,"
    "time:event.timeStamp,"
    "data:event.data===undefined?null:event.data,"
    "value:event.type==='input'&&'value' in event.target?event.target.value:null,"
    "x:event.clientX===undefined?null:event.clientX,"
    "y:event.clientY===undefined?null:event.clientY,"
    "box:event.type==='pointerdown'&&event.target.getBoundingClientRect?"
    "(({left,top,width,height})=>[left,top,width,height])("
    "event.target.getBoundingClientRect()):null});"
    "if(timer===null)timer=setTimeout(flush,20);};"
    f"for(const type of {json.dumps(RECORDED_EVENTS)})"
    "window.addEventListener(type,record,{capture:true,passive:true});"
    "window.addEventListener('load',()=>report('load'));"
    "window.addEventListener('pagehide',()=>{if(timer!==null){"
    "clearTimeout(timer);flush();}report('leave');});"
    "})();</script></body></html>"
)

LEFT_PAGE = "<html><head><title>Left</title></head><body><p>left</p></body></html>"

APPROACH_WINDOW_MS = 1000
APPROACH_MOVES = 5
MIN_HOLD_MS = 40
CENTRE_TOLERANCE_PX = 1.0
MIN_KEY_HOLD_MS = 40
MIN_KEY_INTERVAL_MS = 60
FOCUS_TO_TEXT_MS = 50
COMMAND_KEY = "Meta" if sys.platform == "darwin" else "Control"
CLOSEST_PASTE_INPUT_TYPE = "insertText"
CLIPBOARD_EVENTS = ("copy", "cut", "paste")
QUIET_SECONDS = 0.4
RECORD_TIMEOUT = 20.0
PRESS = ("pointerdown", "mousedown", "pointerup", "mouseup", "click")
KEYSTROKE = ("keydown", "keypress", "beforeinput", "input", "keyup")
REPORTED_STATE = (
    "globals",
    "documentProperties",
    "expandos",
    "markup",
    "styleSheets",
    "adoptedStyleSheets",
    "mutations",
)

Event = dict[str, object]
Report = dict[str, object]
Expected = tuple[str, str | None]


def delivered(expected: Sequence[Expected], events: Sequence[Event]) -> bool:
    remaining = list(expected)
    for event in events:
        if not remaining:
            break
        kind, target = remaining[0]
        if event["type"] == kind and target in {None, event["target"]}:
            remaining.pop(0)
    return not remaining


def activates(event: Event) -> bool:
    key = event["key"]
    return event["type"] in {"pointerdown", "mousedown"} or (
        event["type"] == "keydown"
        and isinstance(key, str)
        and (len(key) == 1 or key == "Enter")
    )


def missing_marks(event: Event) -> list[str]:
    checks = (
        ("isTrusted", event["trusted"] is True),
        ("user activation", not activates(event) or event["activated"] is True),
        ("screen position", event["placed"] in {None, True}),
        (
            "mouse pointer",
            not str(event["type"]).startswith("pointer") or event["pointer"] == "mouse",
        ),
        (
            "physical key",
            event["type"] not in {"keydown", "keypress", "keyup"}
            or bool(event["code"]),
        ),
        (
            "input type",
            event["type"] not in {"beforeinput", "input"}
            or (event["type"] == "input" and event["editing"] is False)
            or bool(event["inputType"]),
        ),
    )
    return [mark for mark, present in checks if not present]


def count(events: Sequence[Event], kind: str) -> int:
    return sum(1 for event in events if event["type"] == kind)


@dataclass(frozen=True)
class Press:
    approach_moves: int
    hold_ms: float
    off_centre_px: float


def only_press(events: Sequence[Event]) -> Press:
    downs = [event for event in events if event["type"] == "pointerdown"]
    ups = [event for event in events if event["type"] == "pointerup"]
    assert len(downs) == 1 and len(ups) == 1, events
    down, up = downs[0], ups[0]
    pressed_at = cast("float", down["time"])
    left, top, width, height = cast("list[float]", down["box"])
    return Press(
        approach_moves=sum(
            1
            for event in events
            if event["type"] == "pointermove"
            and pressed_at - APPROACH_WINDOW_MS <= cast("float", event["time"])
            and cast("float", event["time"]) <= pressed_at
        ),
        hold_ms=cast("float", up["time"]) - pressed_at,
        off_centre_px=max(
            abs(cast("float", down["x"]) - (left + width / 2)),
            abs(cast("float", down["y"]) - (top + height / 2)),
        ),
    )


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


def last_index(
    events: Sequence[Event], before: int, wanted: Callable[[Event], bool]
) -> int:
    return next(
        (index for index in range(before - 1, -1, -1) if wanted(events[index])), -1
    )


def times(events: Sequence[Event]) -> list[float]:
    return [cast("float", event["time"]) for event in events]


class EventRecord:
    def __init__(self) -> None:
        self._condition = threading.Condition()
        self._events: dict[str, list[Event]] = {}
        self._reports: dict[str, list[Report]] = {}
        self._last_arrival = time.monotonic()
        record = self

        class RecordingHandler(QuietHandler):
            def do_GET(self) -> None:
                pages = {"/record.html": RECORDING_PAGE, "/left.html": LEFT_PAGE}
                page = pages.get(urlparse(self.path).path)
                if page is None:
                    self.send_error(404)
                    return
                body = page.encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                _ = self.wfile.write(body)

            def do_POST(self) -> None:
                parsed = urlparse(self.path)
                loads = parse_qs(parsed.query).get("load", [])
                payload = json.loads(
                    self.rfile.read(int(self.headers.get("Content-Length", "0")))
                )
                if len(loads) != 1 or parsed.path not in {"/events", "/report"}:
                    self.send_error(400)
                    return
                if parsed.path == "/events":
                    record._add_events(loads[0], cast("list[Event]", payload))
                else:
                    record._add_report(loads[0], cast("Report", payload))
                self.send_response(204)
                self.end_headers()

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), RecordingHandler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def url(self, page: str, load: str | None = None) -> str:
        host, port = self._server.server_address[:2]
        query = "" if load is None else f"?load={load}"
        return f"http://{host}:{port}/{page}{query}"

    def _add_events(self, load: str, events: list[Event]) -> None:
        with self._condition:
            self._events.setdefault(load, []).extend(events)
            self._last_arrival = time.monotonic()
            self._condition.notify_all()

    def _add_report(self, load: str, report: Report) -> None:
        with self._condition:
            self._reports.setdefault(load, []).append(report)
            self._condition.notify_all()

    def count(self, load: str) -> int:
        with self._condition:
            return len(self._events.get(load, []))

    def events_after(
        self, load: str, start: int, arrived: Callable[[list[Event]], bool]
    ) -> list[Event]:
        deadline = time.monotonic() + RECORD_TIMEOUT
        with self._condition:
            while True:
                events = sorted(
                    self._events.get(load, []),
                    key=lambda event: cast("int", event["sequence"]),
                )[start:]
                quiet = time.monotonic() - self._last_arrival >= QUIET_SECONDS
                remaining = deadline - time.monotonic()
                if (quiet and arrived(events)) or remaining <= 0:
                    return events
                self._condition.wait(min(remaining, QUIET_SECONDS))

    def report(self, load: str, at: str) -> Report:
        deadline = time.monotonic() + RECORD_TIMEOUT
        with self._condition:
            while True:
                for report in self._reports.get(load, []):
                    if report["at"] == at:
                        return report
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise AssertionError(f"the {load} page sent no {at} report")
                self._condition.wait(remaining)

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


@dataclass(frozen=True)
class Delivery:
    command: tuple[str, ...]
    expected: tuple[Expected, ...]
    presses: int
    received: list[Event]


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox real input tests",
)
class CamoufoxRealInputTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.record = EventRecord()
        self.addCleanup(self.record.close)

    def started(self) -> None:
        self.start_browser(
            seed_credential_file(self.root / "admin.credential", self.admin_credential)
        )

    def opened(self, session: str, load: str) -> Report:
        self.session_result(session, "tab", "new", self.record.url("record.html", load))
        return self.record.report(load, "load")

    def left(self, session: str, load: str) -> Report:
        self.session_result(session, "open", self.record.url("left.html"))
        return self.record.report(load, "leave")

    def observe(self, session: str) -> None:
        self.session_result(session, "read")
        self.session_result(session, "snapshot")
        self.session_result(session, "look")
        self.session_result(session, "find", "role", "button", "--name", "Click target")
        self.session_result(session, "find", "label", "Type field")
        self.session_result(session, "find", "text", "pane content")

    def deliver(self, session: str, load: str) -> list[Delivery]:
        snapshot = str(self.session_result(session, "snapshot", "-i")["content"])
        refs = {
            name: "@" + snapshot_ref(snapshot, needle)
            for name, needle in (
                ("click", 'button "Click target"'),
                ("hover", 'button "Hover target"'),
                ("type", 'textbox "Type field"'),
                ("fill", 'textbox "Fill field"'),
                ("press", 'textbox "Press field"'),
                ("check", 'checkbox "Check target"'),
                ("upload", 'button "Upload target"'),
                ("pane", 'region "Scroll pane"'),
            )
        }
        upload = self.root / "uploads" / "note.txt"
        upload.parent.mkdir(exist_ok=True)
        _ = upload.write_text("note")
        handle = next(
            listed["ref"]
            for listed in looked_refs(self.session_result(session, "look"))
            if listed["role"] == "clickable"
        )
        commands: tuple[tuple[tuple[str, ...], tuple[Expected, ...], int], ...] = (
            (
                ("click", refs["click"]),
                (
                    ("mousemove", "click-target"),
                    *((kind, "click-target") for kind in PRESS),
                ),
                1,
            ),
            (
                ("click", "--at", "20,20"),
                (("mousemove", "spot"), *((kind, "spot") for kind in PRESS)),
                1,
            ),
            (
                ("check", refs["check"]),
                (
                    ("mousemove", "check-target"),
                    *((kind, "check-target") for kind in PRESS),
                ),
                1,
            ),
            (
                ("upload", refs["upload"], str(upload)),
                (
                    ("mousemove", "upload-target"),
                    *((kind, "upload-target") for kind in PRESS),
                ),
                1,
            ),
            (
                ("hover", refs["hover"]),
                (
                    ("pointerover", "hover-target"),
                    ("mouseover", "hover-target"),
                    ("mousemove", "hover-target"),
                ),
                0,
            ),
            (
                ("type", refs["type"], "cd"),
                (
                    *((kind, "type-field") for kind in PRESS),
                    *((kind, "type-field") for _ in "cd" for kind in KEYSTROKE),
                ),
                1,
            ),
            (
                ("fill", refs["fill"], "filled"),
                (
                    *((kind, "fill-field") for kind in PRESS),
                    ("beforeinput", "fill-field"),
                    ("input", "fill-field"),
                ),
                1,
            ),
            (
                ("press", refs["press"], "Enter"),
                (
                    ("keydown", "press-field"),
                    ("keypress", "press-field"),
                    ("keyup", "press-field"),
                ),
                0,
            ),
            (
                ("press", "Escape"),
                (("keydown", "press-field"), ("keyup", "press-field")),
                0,
            ),
            (
                ("drag", handle, "--by", "0,150"),
                (
                    ("pointerdown", "handle"),
                    ("mousedown", "handle"),
                    ("pointermove", None),
                    ("mousemove", None),
                    ("pointerup", None),
                    ("mouseup", None),
                ),
                1,
            ),
            (
                ("scroll", refs["pane"], "down", "200"),
                (("wheel", "pane-content"), ("scroll", "pane")),
                0,
            ),
            (
                ("scroll", "down", "400"),
                (("wheel", None), ("scroll", "#document")),
                0,
            ),
        )
        deliveries: list[Delivery] = []
        for command, expected, presses in commands:
            start = self.record.count(load)
            self.session_result(session, *command)
            received = self.record.events_after(
                load, start, lambda events, wanted=expected: delivered(wanted, events)
            )
            deliveries.append(Delivery(command, expected, presses, received))
        return deliveries

    def test_pages_receive_each_command_as_real_user_input(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.started()
            session = self.session_name()
            self.opened(session, "input")
            deliveries = self.deliver(session, "input")

        for delivery in deliveries:
            received = delivery.received
            with self.subTest(command=delivery.command):
                self.assertEqual(
                    [],
                    [
                        (event["type"], event["target"], missing)
                        for event in received
                        if (missing := missing_marks(event))
                    ],
                )
                self.assertTrue(delivered(delivery.expected, received), received)
                presses = [
                    (event["type"], event["target"])
                    for event in received
                    if event["type"] in PRESS
                ]
                self.assertEqual(
                    (delivery.presses, delivery.presses),
                    (count(received, "pointerdown"), count(received, "mousedown")),
                    presses,
                )
                self.assertEqual(
                    count(received, "pointerup"), count(received, "mouseup"), presses
                )

    def test_element_presses_approach_aim_off_centre_and_hold(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.started()
            session = self.session_name()
            self.opened(session, "presses")
            snapshot = str(self.session_result(session, "snapshot", "-i")["content"])
            click = "@" + snapshot_ref(snapshot, 'button "Click target"')
            check = "@" + snapshot_ref(snapshot, 'checkbox "Check target"')
            presses: list[tuple[tuple[str, ...], Press]] = []
            for command in (
                ("click", click),
                ("check", check),
                ("click", click),
                ("uncheck", check),
                ("click", click),
                ("check", check),
                ("uncheck", check),
            ):
                start = self.record.count("presses")
                self.session_result(session, *command)
                received = self.record.events_after(
                    "presses",
                    start,
                    lambda events: delivered((("pointerup", None),), events),
                )
                presses.append((command, only_press(received)))

        for command, press in presses:
            with self.subTest(command=command):
                self.assertGreaterEqual(press.approach_moves, APPROACH_MOVES, press)
                self.assertGreaterEqual(press.hold_ms, MIN_HOLD_MS, press)
        centred = [
            command
            for command, press in presses
            if press.off_centre_px < CENTRE_TOLERANCE_PX
        ]
        self.assertLess(len(centred) * 2, len(presses), presses)

    def entered(self, load: str, needle: str, command: str, text: str) -> list[Event]:
        session = self.session_name()
        self.opened(session, load)
        snapshot = str(self.session_result(session, "snapshot", "-i")["content"])
        ref = "@" + snapshot_ref(snapshot, needle)
        start = self.record.count(load)
        self.session_result(session, command, ref, text)
        return self.record.events_after(
            load,
            start,
            lambda events: any(
                event["type"] == "input" and str(event["value"]).endswith(text)
                for event in events
            ),
        )

    def test_fill_presses_the_field_then_pastes_without_the_clipboard(self) -> None:
        value = "pasted value"
        clipboard = pasteboard_change_count()
        with RunningBroker(self.broker(), start_browser=False):
            self.started()
            received = self.entered("fill", 'textbox "Fill field"', "fill", value)
        self.assertEqual(clipboard, pasteboard_change_count())

        self.assertEqual(
            [], [event for event in received if event["type"] in CLIPBOARD_EVENTS]
        )
        inserts = [
            index
            for index, event in enumerate(received)
            if event["type"] == "beforeinput"
        ]
        self.assertEqual(1, len(inserts), received)
        insert = inserts[0]
        self.assertEqual(
            (value, CLOSEST_PASTE_INPUT_TYPE),
            (received[insert]["data"], received[insert]["inputType"]),
        )
        command_down = last_index(
            received, insert, lambda event: event["type"] in {"keydown", "keyup"}
        )
        self.assertEqual(
            ("keydown", COMMAND_KEY),
            (received[command_down]["type"], received[command_down]["key"]),
            received,
        )
        self.assertTrue(
            any(
                event["type"] == "keyup" and event["key"] == COMMAND_KEY
                for event in received[insert:]
            ),
            received,
        )
        press = last_index(
            received, insert, lambda event: event["type"] == "pointerdown"
        )
        self.assertGreaterEqual(press, 0, received)
        self.assertEqual("fill-field", received[press]["target"])
        self.assertEqual(
            value,
            [event for event in received if event["type"] == "input"][-1]["value"],
        )

    def test_type_presses_the_field_then_keys_each_character_at_a_human_pace(
        self,
    ) -> None:
        text = "Ab c!"
        with RunningBroker(self.broker(), start_browser=False):
            self.started()
            received = self.entered("type", 'textbox "Type field"', "type", text)

        inserts = [
            index
            for index, event in enumerate(received)
            if event["type"] == "beforeinput"
        ]
        self.assertEqual(
            text, "".join(str(received[index]["data"]) for index in inserts)
        )
        keydowns: list[Event] = []
        holds: list[float] = []
        for index in inserts:
            keydown = last_index(
                received,
                index,
                lambda event: event["type"] == "keydown" and event["key"] != "Shift",
            )
            self.assertGreaterEqual(keydown, 0, received)
            down = received[keydown]
            self.assertEqual(received[index]["data"], down["key"], received)
            up = next(
                event
                for event in received[keydown:]
                if event["type"] == "keyup" and event["code"] == down["code"]
            )
            keydowns.append(down)
            holds.append(cast("float", up["time"]) - cast("float", down["time"]))
        pressed = times(keydowns)
        intervals = [later - earlier for earlier, later in itertools.pairwise(pressed)]
        self.assertGreaterEqual(min(holds), MIN_KEY_HOLD_MS, holds)
        self.assertGreaterEqual(min(intervals), MIN_KEY_INTERVAL_MS, intervals)
        self.assertGreater(len(set(holds)), 1, holds)
        self.assertGreater(len(set(intervals)), 1, intervals)

        first = inserts[0]
        press = last_index(
            received, first, lambda event: event["type"] == "pointerdown"
        )
        self.assertGreaterEqual(press, 0, received)
        self.assertEqual("type-field", received[press]["target"])
        focus = last_index(
            received,
            first,
            lambda event: event["type"] == "focus" and event["target"] == "type-field",
        )
        if focus >= 0:
            self.assertGreaterEqual(
                cast("float", received[first]["time"])
                - cast("float", received[focus]["time"]),
                FOCUS_TO_TEXT_MS,
            )
        self.assertEqual(
            "ab" + text,
            [event for event in received if event["type"] == "input"][-1]["value"],
        )

    def test_a_session_of_observation_and_actions_adds_nothing_the_page_can_see(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            self.started()
            baseline = self.session_name("baseline")
            baseline_load = self.opened(baseline, "baseline")
            baseline_leave = self.left(baseline, "baseline")

            session = self.session_name()
            session_load = self.opened(session, "session")
            self.observe(session)
            self.deliver(session, "session")
            self.observe(session)
            session_leave = self.left(session, "session")

        self.assertIn("HTMLElement", cast("list[str]", baseline_leave["globals"]))
        self.assertIn("Click target", str(baseline_leave["markup"]))
        self.assertEqual([], baseline_leave["mutations"])
        for key in REPORTED_STATE:
            with self.subTest(state=key):
                self.assertEqual(baseline_load[key], session_load[key])
                self.assertEqual(baseline_leave[key], session_leave[key])


if __name__ == "__main__":
    unittest.main()
