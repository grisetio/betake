from __future__ import annotations

import asyncio
import itertools
import json
import re
import socket
import threading
import time
import unittest
from collections.abc import Mapping
from contextlib import AbstractContextManager
from dataclasses import dataclass
from typing import Final, cast
from unittest import mock

import betake.handoff as handoff_module
from betake.driver import (
    DriverPoint,
    ForwardedInput,
    KeyPress,
    PathPoint,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
)
from betake.firefox_driver import FirefoxDriver
from betake.firefox_input import Plan, key_named
from betake.handoff import (
    FAST_POINTER_GAP_MS,
    MAX_PATH_SPAN_MS,
    ViewerEvent,
    motion_run,
)
from betake.private_browsing import PrivateBrowsing
from tests.broker_test_support import RunningBroker, receive_message, result_of
from tests.camoufox_live_support import looked_refs, snapshot_ref
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.handoff_live_support import (
    EVENT_TIMEOUT,
    READY_PREFIX,
    REASON,
    HandoffLiveHarness,
)
from tests.handoff_viewer_support import (
    ScriptedViewer,
    authority_of,
    http_request,
    wait_until,
)
from tests.live_engines import Engine, engine_neutral, engine_specific

SIGN_IN = (
    "<html><head><title>Sign in</title><style>"
    "body{margin:0;font-family:sans-serif}"
    "#code{position:absolute;left:40px;top:40px;width:200px;height:30px}"
    "#pad{position:absolute;left:300px;top:200px;width:200px;height:120px;"
    "background:#9ad}"
    "#spinner{position:absolute;left:40px;top:120px;width:40px;height:40px;"
    "background:#d9a;animation:spin 0.5s linear infinite}"
    "@keyframes spin{to{transform:rotate(360deg)}}"
    "#go{position:absolute;left:40px;top:400px}"
    "</style></head><body>"
    '<input id="code" aria-label="Code"><div id="pad"></div><div id="spinner"></div>'
    '<button id="go" type="button">Continue</button>'
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "report('size:'+innerWidth+'x'+innerHeight);"
    "addEventListener('resize',()=>report('resize'));"
    "document.getElementById('pad').addEventListener('click',(event)=>"
    "report('click:'+event.isTrusted+':'+event.clientX+','+event.clientY));"
    "const code=document.getElementById('code');"
    "code.addEventListener('input',(event)=>"
    "report('input:'+event.isTrusted+':'+code.value));"
    "code.addEventListener('keydown',(event)=>{"
    "if(event.key==='Enter')report('enter:'+event.isTrusted);});"
    "</script></body></html>"
)

DOUBLE_CLICK = (
    "<html><head><title>Rename</title><style>"
    "body{margin:0}"
    "#name{position:absolute;left:100px;top:100px;width:200px;height:60px;"
    "background:#9ad}"
    "</style></head><body><div id='name'></div><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "report('size:'+innerWidth+'x'+innerHeight);"
    "const name=document.getElementById('name');"
    "name.addEventListener('click',(event)=>report('click:'+event.detail));"
    "name.addEventListener('dblclick',(event)=>"
    "report('dblclick:'+event.isTrusted+':'+event.detail));"
    "</script></body></html>"
)

SPIN_MS: Final = 1500
MID_PASTE_SECONDS: Final = 0.5
PASTE_END: Final = (
    "<html><head><title>Code</title><style>"
    "body{margin:0}#code{position:absolute;left:40px;top:40px;width:200px;height:30px}"
    "</style></head><body><input id='code' aria-label='Code'><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "const code=document.getElementById('code');"
    "code.addEventListener('focus',()=>report('focus'));"
    "code.addEventListener('keydown',(event)=>{if(event.key==='v'){"
    f"const until=performance.now()+{SPIN_MS};while(performance.now()<until){{}}}}}});"
    "code.addEventListener('paste',(event)=>{"
    "report('pasted-at:'+Date.now());"
    "report('paste:'+event.clipboardData.getData('text/plain'));});"
    "report('paste-ready');"
    "</script></body></html>"
)
CLIPBOARD_PROBE: Final = (
    "<html><head><title>Probe</title><style>"
    "body{margin:0}#clip{position:absolute;left:40px;top:40px;width:200px;height:30px}"
    "</style></head><body><input id='clip' aria-label='Clip'><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "document.getElementById('clip').addEventListener('paste',(event)=>"
    "report('clip:'+event.clipboardData.getData('text/plain')));"
    "report('probe-ready');"
    "</script></body></html>"
)
POINTER_PREFIX: Final = "pointer:"
POINTER: Final = (
    "<html><head><title>Pointer</title><style>"
    "body{margin:0;height:100vh;background:#eee}"
    "</style></head><body><script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "let batch=[];let sent=0;let frame=0;"
    "const tick=()=>{frame+=1;requestAnimationFrame(tick);};"
    "requestAnimationFrame(tick);"
    "const now=()=>performance.timeOrigin+performance.now();"
    "addEventListener('pointermove',(event)=>batch.push(['move',frame,now(),"
    "event.getCoalescedEvents().map((each)=>"
    "[each.clientX,each.clientY,each.timeStamp])]),true);"
    "for(const type of ['pointerdown','pointerup'])addEventListener(type,"
    "(event)=>batch.push([type,frame,now(),event.button]),true);"
    "for(const type of ['keydown','keyup'])addEventListener(type,"
    "(event)=>batch.push([type,frame,now(),event.key]),true);"
    "setInterval(()=>{if(batch.length){"
    f"report('{POINTER_PREFIX}'+(sent++)+':'+JSON.stringify(batch));batch=[];}}}},50);"
    f"setTimeout(()=>report('{READY_PREFIX}'),1000);"
    "</script></body></html>"
)
BURST_POINTS: Final = 20
BURST_SPACING_MS: Final = 2.0
BURST_START: Final = DriverPoint(500, 400)
POINT_TOLERANCE_PX: Final = 0.75
MOVE_HZ: Final = 120
LOADED_MOVES: Final = range(20, 140)
PRESSED_AT: Final = 40
KEYED_AT: Final = 80
RELEASED_AT: Final = 120
MOVES: Final = 180
SLOW_FORWARD_SECONDS: Final = 0.04
TIMER_PRECISION_MS: Final = 1.0
POLL_SECONDS: Final = 0.001
CATCH_UP_FRAMES: Final = 2
HISTORY_SCRIPT: Final = (
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value),"
    "{keepalive:true});"
    "addEventListener('pageshow',(event)=>{"
    "const entry=performance.getEntriesByType('navigation')[0];"
    "const kind=event.persisted||entry.type==='back_forward'?'history':entry.type;"
    "report('shown:'+document.title+':'+kind);"
    "report('length:'+document.title+':'+history.length);});"
    "addEventListener('pagehide',()=>report('hidden:'+document.title));"
    "</script>"
)
QUIET_SECONDS: Final = 1.0
SLOW_SCRIPT: Final = (
    "<script>"
    "const loads=Number(sessionStorage.getItem('loads')||0)+1;"
    "sessionStorage.setItem('loads',loads);"
    "addEventListener('unload',()=>{});"
    "fetch('/input-event?value=loading:S:'+loads,{keepalive:true});"
    "document.write('<script src=\"/release?name=slow-'+loads+'\"><'+'/script>');"
    "</script>"
)


def history_page(title: str, link: str = "") -> str:
    return (
        f"<html><head><title>{title}</title><style>body{{margin:0}}"
        "a{position:absolute;left:0;top:0;width:400px;height:200px;display:block;"
        "background:#9ad}</style></head><body>"
        f"{link}{HISTORY_SCRIPT}</body></html>"
    )


FIREFOX_POINTER_TESTS: Final = (
    "tests.test_handoff.HandoffBrokerTests"
    ".test_moves_queued_behind_a_slow_forward_go_together_in_order"
)


@dataclass(frozen=True)
class PageInput:
    kind: str
    frame: int
    at_ms: float
    points: tuple[DriverPoint, ...]
    stamps: tuple[float, ...]


def page_input(entry: list[object]) -> PageInput:
    kind, frame, at_ms, detail = entry
    assert isinstance(kind, str) and isinstance(frame, int), entry
    assert isinstance(at_ms, (int, float)), entry
    points = cast("list[list[float]]", detail) if kind == "move" else []
    return PageInput(
        kind,
        frame,
        float(at_ms),
        tuple(DriverPoint(x, y) for x, y, _ in points),
        tuple(stamp for _, _, stamp in points),
    )


def page_inputs(events: list[str]) -> list[PageInput]:
    batches: dict[int, list[list[object]]] = {}
    for event in events:
        if event.startswith(POINTER_PREFIX):
            number, batch = event.removeprefix(POINTER_PREFIX).split(":", 1)
            batches[int(number)] = json.loads(batch)
    return [
        page_input(entry) for number in sorted(batches) for entry in batches[number]
    ]


def page_points(inputs: list[PageInput]) -> list[DriverPoint]:
    return [point for each in inputs for point in each.points]


def path_points(paths: list[PointerPath]) -> list[DriverPoint]:
    return [sample.point for path in paths for sample in path.points]


def queued_together(
    paths: list[PointerPath], runs: list[ForwardedInput]
) -> list[list[PointerPath]]:
    queued = iter(paths)
    groups: list[list[PointerPath]] = []
    for run in runs:
        count = len(run.points) if isinstance(run, PointerPath) else 0
        group: list[PointerPath] = []
        while sum(len(each.points) for each in group) < count:
            group.append(next(queued))
        groups.append(group)
    return groups


def planned_offsets(
    runs: list[ForwardedInput],
) -> dict[DriverPoint, tuple[int, float]]:
    return {
        sample.point: (index, sample.at_ms)
        for index, run in enumerate(runs)
        if isinstance(run, PointerPath)
        for sample in run.points
    }


def forwarded_items(run: ForwardedInput) -> list[object]:
    match run:
        case PointerMove(point=point):
            return [point]
        case PointerPath(points=samples):
            return [sample.point for sample in samples]
        case PointerPress(pressed=pressed):
            return ["pointerdown" if pressed else "pointerup"]
        case KeyPress(pressed=pressed):
            return ["keydown" if pressed else "keyup"]
        case _:
            return [run]


def paced(index: int, start: float) -> None:
    due = start + index / MOVE_HZ
    while (left := due - time.monotonic()) > 0:
        time.sleep(min(0.001, left))


@engine_neutral
class CamoufoxHandoffTests(HandoffLiveHarness, unittest.TestCase):
    def opened_sign_in(self) -> tuple[str, str]:
        return self.opened("sign-in.html", SIGN_IN, "size:")

    @property
    def sign_in_url(self) -> str:
        return self.page_url("sign-in.html")

    def viewport(self) -> str:
        return next(
            event for event in self.pages.input_events() if event.startswith("size:")
        )

    def click(self, viewer: ScriptedViewer, x: int, y: int) -> None:
        viewer.send({"type": "move", "x": x, "y": y})
        for kind in ("down", "up"):
            viewer.send({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1})

    def test_the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened_sign_in()
            snapshot = self.session_result(session, "snapshot", "-i")
            stale = snapshot_ref(str(snapshot["content"]), "Continue")
            connection, url = self.begin_handoff(session)
            token = url.split("/")[-2]
            port = authority_of(url).rsplit(":", 1)[1]

            self.assertRegex(url, r"^http://127\.0\.0\.1:\d+/h/[A-Za-z0-9_-]{43}/$")
            self.assertEqual(200, http_request(url).status)
            self.assertEqual(404, http_request(url.replace(token, "A" * 43)).status)
            for host in (f"attacker.example:{port}", f"localhost:{port}"):
                with self.subTest(host=host):
                    self.assertEqual(421, http_request(url, host=host).status)
                    self.assertEqual(421, ScriptedViewer.connect(url, host=host))
            for origin in ("http://attacker.example", f"http://localhost:{port}"):
                with self.subTest(origin=origin):
                    self.assertEqual(403, ScriptedViewer.connect(url, origin=origin))
            self.assertEqual(403, ScriptedViewer.connect(url, origin=None))

            self.assertEqual(
                "tab_handed_over",
                self.session_error(session, "read", "--tab", tab_id)["code"],
            )
            other = self.session_result(session, "tab", "new", self.pages.index_url)
            self.assertNotEqual(tab_id, other["tab_id"])
            self.assertIn("index", str(self.session_result(session, "read")["content"]))
            elsewhere = self.session_name("other")
            self.session_result(elsewhere, "open", self.pages.index_url)
            self.assertIn(
                "index", str(self.session_result(elsewhere, "read")["content"])
            )
            self.assertEqual([], self.frames)

            earlier = self.viewer(url)
            viewer = self.viewer(url)
            earlier.receive_message("replaced")
            handoff = viewer.receive_message("handoff")
            self.assertEqual(REASON, handoff["reason"])
            self.assertEqual("127.0.0.1", handoff["site"])
            frame = viewer.receive_frame()
            self.assertEqual(f"size:{frame.width}x{frame.height}", self.viewport())
            self.assertEqual(b"\xff\xd8", frame.jpeg[:2])

            self.click(viewer, 400, 260)
            self.assert_event("click:true:400,260")
            self.click(viewer, 140, 55)
            viewer.send({"type": "text", "text": "otp 4821"})
            self.assert_event("input:true:otp 4821")
            viewer.send({"type": "keydown", "key": "Enter"})
            viewer.send({"type": "keyup", "key": "Enter"})
            self.assert_event("enter:true")

            viewer.close()
            wait_until(lambda: not self.viewing())
            streamed = len(self.frames)
            time.sleep(1)
            self.assertEqual(streamed, len(self.frames))
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "done"})
            self.assertEqual(
                {"type": "ended", "outcome": "done"}, viewer.receive_message("ended")
            )

            terminal = receive_message(connection)
            self.assertEqual(
                {
                    "tab_id": tab_id,
                    "outcome": "done",
                    "url": self.sign_in_url,
                    "title": "Sign in",
                    "recovery": [f"betake read --tab {tab_id}"],
                },
                result_of(terminal),
            )
            self.assertNotIn(token, str(terminal))
            self.assertTrue(self.notifier.withdrawn.wait(5))
            with self.assertRaises(OSError):
                http_request(url)
            self.assertNotIn("resize", self.pages.input_events())

            self.assertEqual(
                "stale_ref",
                self.session_error(session, "click", f"@{stale}", "--tab", tab_id)[
                    "code"
                ],
            )
            fresh = self.session_result(session, "snapshot", "-i", "--tab", tab_id)
            self.assertNotEqual(stale, snapshot_ref(str(fresh["content"]), "Continue"))
            self.session_result(session, "tab", "select", tab_id)

    def hand_back(self, session: str) -> dict[str, object]:
        connection, url = self.begin_handoff(session)
        viewer = self.viewer(url)
        viewer.receive_message("handoff")
        viewer.send({"type": "done"})
        viewer.receive_message("ended")
        return result_of(receive_message(connection))

    def read_ref(self, session: str, needle: str) -> str:
        content = str(self.session_result(session, "read")["content"])
        for line in content.splitlines():
            found = re.search(r"\[@?(?:ref=)?(e\d+)\]", line)
            if needle in line and found is not None:
                return "@" + found[1]
        raise AssertionError(f"no ref for {needle!r} in {content!r}")

    def test_after_a_handoff_fresh_refs_act_old_ones_are_stale_and_read_is_next(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _ = self.opened_sign_in()
            held = self.read_ref(session, "Continue")

            def found_code() -> tuple[str, ...]:
                matches = cast(
                    "list[dict[str, object]]",
                    self.session_result(session, "find", "label", "Code")["matches"],
                )
                return ("fill", str(matches[0]["ref"]), "4821")

            def looked_continue() -> tuple[str, ...]:
                looked = looked_refs(self.session_result(session, "look"))
                ref = next(item["ref"] for item in looked if item["name"] == "Continue")
                return ("click", ref)

            for name, observed in (
                ("read", lambda: ("click", self.read_ref(session, "Continue"))),
                ("find", found_code),
                ("look", looked_continue),
            ):
                with self.subTest(observation=name):
                    self.assertEqual(
                        ["betake read"], self.hand_back(session)["recovery"]
                    )
                    self.assertEqual(
                        "stale_ref",
                        self.session_error(session, "click", held)["code"],
                    )
                    refused = self.cli(session, "press", "Tab")
                    self.assertEqual(1, refused.returncode, refused.stderr)
                    self.assertRegex(
                        refused.stderr,
                        r"^browser_state_changed: .*\nTry:\n  betake read\n",
                    )
                    action = observed()
                    self.session_result(session, *action)
                    held = action[1]

    def test_text_entered_while_command_is_held_is_typed_into_the_open_tab(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened_sign_in()
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()

            self.click(viewer, 140, 55)
            for modifier in ("Meta", "Control"):
                with self.subTest(modifier=modifier):
                    viewer.send({"type": "keydown", "key": modifier})
                    viewer.send({"type": "text", "text": f"wq{modifier[0]}"})
                    viewer.send({"type": "keyup", "key": modifier})
            self.assert_event("input:true:wqMwqC")
            viewer.send({"type": "keydown", "key": "Meta"})
            viewer.send({"type": "keydown", "key": "w"})
            viewer.send({"type": "keyup", "key": "w"})
            viewer.send({"type": "keyup", "key": "Meta"})
            viewer.send({"type": "text", "text": "!"})
            self.assert_event("input:true:wqMwqC!")
            viewer.send({"type": "done"})
            self.assertEqual(
                {"type": "ended", "outcome": "done"}, viewer.receive_message("ended")
            )

            self.assertEqual(
                {"tab_id": tab_id, "outcome": "done"},
                {
                    name: value
                    for name, value in result_of(receive_message(connection)).items()
                    if name in {"tab_id", "outcome"}
                },
            )

    def test_a_paste_from_the_viewer_lands_in_the_field_as_one_input(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _tab_id = self.opened_sign_in()
            _connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            start = len(self.pages.input_events())

            self.click(viewer, 140, 55)
            viewer.send({"type": "paste", "text": "otp 4821"})
            viewer.send({"type": "keydown", "key": "Enter"})
            viewer.send({"type": "keyup", "key": "Enter"})
            self.assert_event("enter:true")
            self.assertEqual(
                ["input:true:otp 4821", "enter:true"],
                [
                    event
                    for event in self.events_since(start)
                    if event.startswith(("input:", "enter:"))
                ],
            )
            viewer.send({"type": "done"})
            viewer.receive_message("ended")

    def test_cancel_and_timeout_return_the_tab_and_end_the_token(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened_sign_in()
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "cancel"})
            self.assertEqual(
                {"type": "ended", "outcome": "cancelled"},
                viewer.receive_message("ended"),
            )
            cancelled = result_of(receive_message(connection))
            self.assertEqual(
                ("cancelled", tab_id), (cancelled["outcome"], cancelled["tab_id"])
            )
            with self.assertRaises(OSError):
                http_request(url)

            connection, url = self.begin_handoff(session, {"timeout_ms": 3_000})
            timed_out = receive_message(connection)
            self.assertEqual("timed_out", result_of(timed_out)["outcome"], timed_out)
            self.assertEqual(tab_id, result_of(timed_out)["tab_id"])
            with self.assertRaises(OSError):
                http_request(url)
            self.assertEqual(
                "Sign in", self.session_result(session, "get", "title")["title"]
            )


@engine_specific(
    Engine.FIREFOX_PATCHED,
    covered_by="tests.test_camoufox_input_units.CamoufoxForwardedTextTests",
)
class HandoffPasteEndTests(HandoffLiveHarness, unittest.TestCase):
    def browser_clipboard(self, tab_id: str) -> None:
        driver = cast(
            "FirefoxDriver", cast("PrivateBrowsing", self.running._driver)._main
        )

        async def press_command_v() -> None:
            await driver.forward_input(tab_id, PointerTap(DriverPoint(140, 55)))
            plan = Plan(driver._input.rng)
            plan.chord((key_named("Meta"), key_named("v")))
            await driver._send(tab_id, plan, (0,))

        asyncio.run_coroutine_threadsafe(
            press_command_v(), RunningBroker.of(self.running).loop
        ).result(EVENT_TIMEOUT)

    def test_a_handoff_that_ends_mid_paste_leaves_the_browser_clipboard_empty(
        self,
    ) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False) as running:
            session, probe_tab = self.opened(
                "probe.html", CLIPBOARD_PROBE, "probe-ready"
            )
            (self.root / "fixture-pages" / "paste-end.html").write_text(
                PASTE_END, encoding="utf-8"
            )
            self.session_result(session, "tab", "new", self.page_url("paste-end.html"))
            self.assert_event("paste-ready")
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "move", "x": 140, "y": 55})
            for kind in ("down", "up"):
                viewer.send(
                    {"type": kind, "x": 140, "y": 55, "button": "left", "clicks": 1}
                )
            self.assert_event("focus")
            viewer.send({"type": "keydown", "key": "Meta"})
            viewer.send({"type": "paste", "text": "otp 4821", "chord": True})
            time.sleep(MID_PASTE_SECONDS)
            (handoff,) = self.running._handoffs.values()
            ended_at_ms = time.time() * 1000
            running.loop.call_soon_threadsafe(
                handoff.finish, handoff_module.HandoffOutcome.TIMED_OUT
            )
            self.assertEqual(
                "timed_out", result_of(receive_message(connection))["outcome"]
            )
            self.assert_event("paste:otp 4821")
            (pasted_at,) = [
                float(event.removeprefix("pasted-at:"))
                for event in self.pages.input_events()
                if event.startswith("pasted-at:")
            ]
            self.assertLess(ended_at_ms, pasted_at)
            self.browser_clipboard(probe_tab)
            self.assert_event("clip:")
            self.assertEqual(
                ["clip:"],
                [
                    event
                    for event in self.pages.input_events()
                    if event.startswith("clip:")
                ],
            )


@engine_specific(
    Engine.CAMOUFOX,
    Engine.FIREFOX_PATCHED,
    covered_by="the 0005 behaviour test on Mozilla's build",
)
class HandoffDoubleClickTests(HandoffLiveHarness, unittest.TestCase):
    def test_a_persons_double_click_reaches_the_page_as_one(self) -> None:
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _tab_id = self.opened("rename.html", DOUBLE_CLICK, "size:")
            _connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "move", "x": 200, "y": 130})
            for clicks in (1, 2):
                for kind in ("down", "up"):
                    viewer.send(
                        {
                            "type": kind,
                            "x": 200,
                            "y": 130,
                            "button": "left",
                            "clicks": clicks,
                        }
                    )

            self.assert_event("dblclick:true:2")
            self.assertEqual(
                ["click:1", "click:2"],
                [
                    event
                    for event in self.pages.input_events()
                    if event.startswith("click:")
                ],
            )
            viewer.send({"type": "cancel"})
            viewer.receive_message("ended")


@engine_neutral
class HandoffHistoryTests(HandoffLiveHarness, unittest.TestCase):
    def count(self, event: str) -> int:
        return self.pages.input_events().count(event)

    def step(self, viewer: ScriptedViewer, direction: str, event: str) -> None:
        seen = self.count(event)
        viewer.send({"type": "history", "direction": direction})
        wait_until(lambda: self.count(event) > seen, EVENT_TIMEOUT)

    def step_into_nothing(self, viewer: ScriptedViewer, direction: str) -> None:
        seen = len(self.pages.input_events())
        viewer.send({"type": "history", "direction": direction})
        time.sleep(QUIET_SECONDS)
        self.assertEqual([], self.pages.input_events()[seen:])

    def test_back_and_forward_from_the_viewer_walk_the_tabs_own_history(
        self,
    ) -> None:
        (self.root / "fixture-pages" / "history-b.html").write_text(
            history_page("B"), encoding="utf-8"
        )
        page_a = history_page("A", '<a href="history-b.html">Next</a>')
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, tab_id = self.opened("history-a.html", page_a, "length:A:")
            length = next(
                int(event.removeprefix("length:A:"))
                for event in self.pages.input_events()
                if event.startswith("length:A:")
            )
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            viewer.send({"type": "tap", "x": 100, "y": 100})
            self.assert_event("shown:B:navigate")

            self.step(viewer, "back", "shown:A:history")
            self.step(viewer, "forward", "shown:B:history")
            self.step_into_nothing(viewer, "forward")
            self.step(viewer, "back", "shown:A:history")
            for _ in range(length - 1):
                self.step(viewer, "back", "hidden:A")
            self.step_into_nothing(viewer, "back")
            for _ in range(length - 1):
                self.step(viewer, "forward", "shown:A:history")
            self.assertEqual(1, self.count("shown:A:navigate"))
            self.assertEqual(1, self.count("shown:B:navigate"))

            viewer.send({"type": "done"})
            viewer.receive_message("ended")
            result = result_of(receive_message(connection))
            self.assertEqual(
                ("done", tab_id, self.page_url("history-a.html"), "A"),
                (result["outcome"], result["tab_id"], result["url"], result["title"]),
            )

    def shown_last(self, start: int) -> str | None:
        shown = [
            event for event in self.events_since(start) if event.startswith("shown:")
        ]
        return shown[-1] if shown else None

    def burst(self, viewer: ScriptedViewer, directions: str, title: str) -> None:
        start = len(self.pages.input_events())
        for direction in directions.split():
            viewer.send({"type": "history", "direction": direction})
        wanted = f"shown:{title}:history"
        wait_until(lambda: self.shown_last(start) == wanted, EVENT_TIMEOUT)
        time.sleep(QUIET_SECONDS)
        self.assertEqual(wanted, self.shown_last(start))
        landed = self.events_since(start)
        self.assertNotIn(
            f"hidden:{title}", landed[len(landed) - landed[::-1].index(wanted) :]
        )

    def test_rapid_steps_from_the_viewer_land_where_the_person_stepped(self) -> None:
        pages = self.root / "fixture-pages"
        (pages / "rapid-b.html").write_text(
            history_page("B", '<a href="rapid-c.html">Next</a>'), encoding="utf-8"
        )
        (pages / "rapid-c.html").write_text(history_page("C"), encoding="utf-8")
        page_a = history_page("A", '<a href="rapid-b.html">Next</a>')
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _tab_id = self.opened("rapid-a.html", page_a, "length:A:")
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            for title in "BC":
                viewer.send({"type": "tap", "x": 100, "y": 100})
                self.assert_event(f"shown:{title}:navigate")

            self.burst(viewer, "back back", "A")
            self.burst(viewer, "forward forward back", "B")
            self.burst(viewer, "forward", "C")

            viewer.send({"type": "done"})
            viewer.receive_message("ended")
            result = result_of(receive_message(connection))
            self.assertEqual("C", result["title"])

    def test_a_step_while_the_last_one_still_loads_interrupts_it(self) -> None:
        pages = self.root / "fixture-pages"
        (pages / "slow-a.html").write_text(
            history_page("A", '<a href="slow-s.html">Next</a>'), encoding="utf-8"
        )
        (pages / "slow-s.html").write_text(
            history_page("S", f'<a href="slow-c.html">Next</a>{SLOW_SCRIPT}'),
            encoding="utf-8",
        )
        (pages / "slow-c.html").write_text(history_page("C"), encoding="utf-8")
        page_z = history_page("Z", '<a href="slow-a.html">Next</a>')
        self.pages.release("slow-1")
        with RunningBroker(self.counted_broker(), start_browser=False):
            session, _tab_id = self.opened("slow-z.html", page_z, "length:Z:")
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_frame()
            for title in "ASC":
                viewer.send({"type": "tap", "x": 100, "y": 100})
                self.assert_event(f"shown:{title}:navigate")

            start = len(self.pages.input_events())
            viewer.send({"type": "history", "direction": "back"})
            self.assert_event("loading:S:2")
            viewer.send({"type": "history", "direction": "back"})
            self.assert_event("shown:A:history")
            self.pages.release("slow-2")
            time.sleep(QUIET_SECONDS)
            self.assertEqual("shown:A:history", self.shown_last(start))
            self.assertNotIn("hidden:A", self.events_since(start))

            viewer.send({"type": "done"})
            viewer.receive_message("ended")
            result = result_of(receive_message(connection))
            self.assertEqual("A", result["title"])


@engine_specific(*FIREFOX_ENGINES, covered_by=FIREFOX_POINTER_TESTS)
class HandoffPointerTests(HandoffLiveHarness, unittest.TestCase):
    def opened_pointer(self) -> str:
        session, _tab_id = self.opened("pointer.html", POINTER, READY_PREFIX)
        return session

    def inputs_since(self, start: int) -> list[PageInput]:
        return page_inputs(self.pages.input_events())[start:]

    def recording_runs(
        self, runs: list[tuple[FirefoxDriver, ForwardedInput]]
    ) -> AbstractContextManager[object]:
        forward = FirefoxDriver.forward_input

        async def forwarded_run(
            driver: FirefoxDriver, tab_id: str, event: ForwardedInput
        ) -> None:
            runs.append((driver, event))
            await forward(driver, tab_id, event)

        return mock.patch.object(FirefoxDriver, "forward_input", forwarded_run)

    def target_runs(
        self, runs: list[tuple[FirefoxDriver, ForwardedInput]], start: int
    ) -> list[ForwardedInput]:
        target = cast("PrivateBrowsing", self.running._driver)._main
        return [event for driver, event in runs[start:] if driver is target]

    def cancel(self, connection: socket.socket, viewer: ScriptedViewer) -> None:
        viewer.send({"type": "cancel"})
        viewer.receive_message("ended")
        self.assertEqual("cancelled", result_of(receive_message(connection))["outcome"])

    def test_coalesced_points_from_the_viewer_page_reach_the_tab_in_order(
        self,
    ) -> None:
        paths: list[PointerPath] = []
        parse = handoff_module.parse_viewer_message

        def recorded(payload: str) -> ViewerEvent:
            parsed = parse(payload)
            if isinstance(parsed, PointerPath):
                paths.append(parsed)
            return parsed

        runs: list[tuple[FirefoxDriver, ForwardedInput]] = []
        with (
            mock.patch.object(handoff_module, "parse_viewer_message", recorded),
            self.recording_runs(runs),
            RunningBroker(self.counted_broker(), start_browser=False),
        ):
            session = self.opened_pointer()
            connection, url = self.begin_handoff(session)
            with self.viewer_browser(url) as viewer:
                wait_until(lambda: bool(self.frames), EVENT_TIMEOUT)
                hover = 0

                def hovered() -> bool:
                    nonlocal hover
                    hover += 1
                    point = DriverPoint(BURST_START.x - 100 + hover, BURST_START.y)
                    viewer.run(
                        viewer.driver.forward_input(viewer.tab_id, PointerMove(point))
                    )
                    return any(each.kind == "move" for each in self.inputs_since(0))

                wait_until(hovered, EVENT_TIMEOUT)
                time.sleep(0.5)
                start = len(page_inputs(self.pages.input_events()))
                sent = len(paths)
                ran = len(runs)
                burst = PointerPath(
                    tuple(
                        PathPoint(
                            DriverPoint(
                                BURST_START.x + 3 * index, BURST_START.y + 2 * index
                            ),
                            index * BURST_SPACING_MS,
                        )
                        for index in range(BURST_POINTS)
                    )
                )
                viewer.run(viewer.driver.forward_input(viewer.tab_id, burst))
                wait_until(
                    lambda: len(page_points(self.inputs_since(start))) >= BURST_POINTS,
                    EVENT_TIMEOUT,
                )
                time.sleep(0.5)
            forwarded = path_points(paths[sent:])
            target_runs = self.target_runs(runs, ran)
            received = self.inputs_since(start)
            wait_until(lambda: not self.viewing())
            self.cancel(connection, self.viewer(url))

        self.assertEqual(BURST_POINTS, len(forwarded), paths[sent:])
        self.assertLess(len(paths) - sent, BURST_POINTS, paths[sent:])
        for path in paths[sent:]:
            self.assertLess(
                path.points[-1].at_ms - path.points[0].at_ms, MAX_PATH_SPAN_MS
            )
        groups = queued_together(paths[sent:], target_runs)
        self.assertEqual(paths[sent:], [path for group in groups for path in group])
        self.assertEqual([motion_run(group) for group in groups], target_runs)
        for group, run in zip(groups, target_runs, strict=True):
            stamps = [sample.at_ms for path in group for sample in path.points]
            if stamps[-1] - stamps[0] <= MAX_PATH_SPAN_MS:
                self.assertEqual(
                    [round(stamp - stamps[0], 3) for stamp in stamps],
                    [sample.at_ms for sample in cast("PointerPath", run).points],
                )
        self.assertEqual(sorted(forwarded, key=lambda point: point.x), forwarded)
        landed = page_points(received)
        self.assertEqual(len(forwarded), len(landed), received)
        for expected, actual in zip(forwarded, landed, strict=True):
            self.assertAlmostEqual(expected.x, actual.x, delta=POINT_TOLERANCE_PX)
            self.assertAlmostEqual(expected.y, actual.y, delta=POINT_TOLERANCE_PX)
        frames = [each.frame for each in received if each.kind == "move"]
        self.assertEqual(len(set(frames)), len(frames), received)

    def test_moves_held_up_by_slow_forwards_catch_up_in_order(self) -> None:
        loaded = threading.Event()
        unloaded = threading.Event()
        call = FirefoxDriver._call

        async def slowed(
            driver: FirefoxDriver,
            method: str,
            params: Mapping[str, object] | None = None,
        ) -> object:
            result = await call(driver, method, params)
            if method == "input_run":
                if loaded.is_set():
                    deadline = time.monotonic() + SLOW_FORWARD_SECONDS
                    while time.monotonic() < deadline and not unloaded.is_set():
                        await asyncio.sleep(POLL_SECONDS)
                if unloaded.is_set() and not released:
                    released.append((time.time() * 1000, len(runs)))
            return result

        points = [DriverPoint(100 + 2 * index, 300) for index in range(MOVES)]
        caught_up = points[LOADED_MOVES.stop - 1]
        expected: list[object] = []
        runs: list[tuple[FirefoxDriver, ForwardedInput]] = []
        released: list[tuple[float, int]] = []
        with (
            mock.patch.object(FirefoxDriver, "_call", slowed),
            self.recording_runs(runs),
            RunningBroker(self.counted_broker(), start_browser=False),
        ):
            session = self.opened_pointer()
            connection, url = self.begin_handoff(session)
            viewer = self.viewer(url)
            viewer.receive_message("handoff")
            viewer.receive_frame()
            viewer.send({"type": "move", "x": 50, "y": 300})
            wait_until(lambda: bool(self.inputs_since(0)), EVENT_TIMEOUT)
            time.sleep(0.5)
            start = len(page_inputs(self.pages.input_events()))
            ran = len(runs)
            began = time.monotonic()
            for index, point in enumerate(points):
                if index == LOADED_MOVES.start:
                    loaded.set()
                if index == LOADED_MOVES.stop:
                    loaded.clear()
                    unloaded.set()
                if index in (PRESSED_AT, RELEASED_AT):
                    pressed = index == PRESSED_AT
                    viewer.send(
                        {
                            "type": "down" if pressed else "up",
                            "x": points[index - 1].x,
                            "y": points[index - 1].y,
                            "button": "left",
                            "clicks": 1,
                        }
                    )
                    expected.append("pointerdown" if pressed else "pointerup")
                if index == KEYED_AT:
                    for kind in ("keydown", "keyup"):
                        viewer.send({"type": kind, "key": "a"})
                        expected.append(kind)
                paced(index, began)
                viewer.send(
                    {
                        "type": "moves",
                        "points": [
                            {
                                "x": point.x,
                                "y": point.y,
                                "t": (time.monotonic() - began) * 1000,
                            }
                        ],
                    }
                )
                expected.append(point)
            wait_until(
                lambda: points[-1] in page_points(self.inputs_since(start)),
                EVENT_TIMEOUT,
            )
            time.sleep(0.5)
            received = self.inputs_since(start)
            target_runs = self.target_runs(runs, ran)
            released_ms, released_at = released[0]
            drained = self.target_runs(runs, released_at)
            self.cancel(connection, viewer)

        self.assertEqual(
            expected, [item for run in target_runs for item in forwarded_items(run)]
        )
        delivered = [
            item
            for each in received
            for item in (each.points if each.kind == "move" else [each.kind])
        ]
        backlogs = [
            run
            for run in target_runs
            if isinstance(run, PointerPath) and len(run.points) > 1
        ]
        compressible = {sample.point for run in backlogs for sample in run.points}
        missing = set(points) - set(delivered)
        self.assertLessEqual(missing, compressible, received)
        self.assertEqual([item for item in expected if item not in missing], delivered)
        moves = [each for each in received if each.kind == "move"]
        frame_ms = (moves[-1].at_ms - moves[0].at_ms) / (
            moves[-1].frame - moves[0].frame
        )
        for each in moves:
            self.assertGreaterEqual(
                each.stamps[-1] - each.stamps[0],
                (len(each.stamps) - 1) * FAST_POINTER_GAP_MS - TIMER_PRECISION_MS,
                each,
            )
        planned = planned_offsets(target_runs)
        stamped = [
            (*planned[point], stamp)
            for each in moves
            for point, stamp in zip(each.points, each.stamps, strict=True)
        ]
        for early, late in itertools.pairwise(stamped):
            run, early_ms, early_stamp = early
            later_run, late_ms, late_stamp = late
            if run == later_run:
                self.assertGreater(
                    late_stamp - early_stamp,
                    late_ms - early_ms - 2 * TIMER_PRECISION_MS,
                    (run, early_ms, late_ms, received),
                )
        reached_ms = next(
            each.at_ms
            for each in moves
            if any(point.x >= caught_up.x for point in each.points)
        )
        replay_ms = 0.0
        for run in drained:
            if isinstance(run, PointerPath):
                offsets = {sample.point: sample.at_ms for sample in run.points}
                if caught_up in offsets:
                    replay_ms += offsets[caught_up]
                    break
                replay_ms += run.points[-1].at_ms
        self.assertLessEqual(
            reached_ms - released_ms,
            replay_ms + CATCH_UP_FRAMES * frame_ms,
            (frame_ms, received),
        )
