from __future__ import annotations

import socket
import time
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Final, cast
from unittest import mock

from live_web.broker import Broker
from live_web.driver import DriverFrame, FrameHandler
from tests.broker_test_support import open_command_request, receive_message
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.handoff_viewer_support import (
    RecordingNotifier,
    ScriptedViewer,
    StreamedFrame,
    wait_until,
)

EVENT_TIMEOUT: Final = 10.0
REASON: Final = "Enter the code we texted you"
JPEG_START: Final = b"\xff\xd8\xff"
SEEN_PREFIX: Final = "seen:"
TICK_PREFIX: Final = "tick:"
READY_PREFIX: Final = "ready:"
ANIMATING: Final = (
    "<html><head><title>Animating</title><style>"
    "body{margin:0;font-family:sans-serif}"
    "#spin{position:absolute;left:40px;top:40px;width:80px;height:80px;"
    "background:#d9a;animation:spin 0.5s linear infinite}"
    "@keyframes spin{to{transform:rotate(360deg)}}"
    "#drift{position:absolute;left:0;top:200px;width:60px;height:60px;"
    "background:#36c}"
    "#watched{position:absolute;left:300px;top:300px;width:100px;height:100px;"
    "background:#9ad}"
    "</style></head><body>"
    '<div id="spin"></div><div id="drift"></div><div id="watched"></div>'
    '<p id="count">0</p>'
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    "let settled=false;let frames=0;"
    "const seen=(what)=>{if(settled)report('seen:'+what);};"
    "const state=()=>[innerWidth,innerHeight,outerWidth,outerHeight,"
    "devicePixelRatio,screen.width,screen.height,document.visibilityState,"
    "document.hasFocus()].join(',');"
    "const drift=document.getElementById('drift');"
    "const count=document.getElementById('count');"
    "const frame=()=>{frames+=1;"
    "drift.style.transform='translateX('+((frames*4)%600)+'px)';"
    "count.textContent=String(frames);requestAnimationFrame(frame);};"
    "requestAnimationFrame(frame);"
    "for(const type of ['visibilitychange','focus','blur','resize','scroll',"
    "'pagehide','pageshow','freeze','resume'])"
    "addEventListener(type,()=>seen(type),true);"
    "document.addEventListener('visibilitychange',()=>seen('document-visibility'));"
    "new IntersectionObserver(()=>seen('intersection-observer'))"
    ".observe(document.getElementById('watched'));"
    "new ResizeObserver(()=>seen('resize-observer'))"
    ".observe(document.documentElement);"
    "try{new PerformanceObserver((list)=>{for(const entry of list.getEntries())"
    "seen('long-task');}).observe({type:'longtask'});}catch(error){}"
    "const gaps=[];let last=performance.now();"
    "setInterval(()=>{const now=performance.now();const gap=now-last;last=now;"
    "const usual=gaps.length?[...gaps].sort((a,b)=>a-b)[gaps.length>>1]:10;"
    "if(gap-usual>=50)seen('long-task');"
    "gaps.push(gap);if(gaps.length>20)gaps.shift();},10);"
    "setInterval(()=>{if(settled)"
    "report('tick:'+state()+'|'+frames+'|'+performance.now());},1000);"
    "setTimeout(()=>{settled=true;report('ready:'+state());},1000);"
    "</script></body></html>"
)


@dataclass(frozen=True)
class Tick:
    state: str
    frames: int
    at_ms: float


def tick_of(event: str) -> Tick | None:
    if not event.startswith(TICK_PREFIX):
        return None
    state, frames, at_ms = event.removeprefix(TICK_PREFIX).split("|")
    return Tick(state, int(frames), float(at_ms))


def frame_rate(ticks: list[Tick]) -> float:
    first, last = ticks[0], ticks[-1]
    return (last.frames - first.frames) / ((last.at_ms - first.at_ms) / 1000)


def jpeg_files(root: Path) -> list[Path]:
    found: list[Path] = []
    for path in root.rglob("*"):
        if path.is_file() and not path.is_symlink():
            try:
                with path.open("rb") as file:
                    start = file.read(len(JPEG_START))
            except OSError:
                continue
            if start == JPEG_START:
                found.append(path)
    return found


class HandoffLiveHarness(CamoufoxLiveHarness):
    notifier: RecordingNotifier
    frames: list[DriverFrame]
    running: Broker

    def setUp(self) -> None:
        super().setUp()
        self.notifier = RecordingNotifier()
        self.handoff_notifier = self.notifier
        self.frames = []

    def counted_broker(self) -> Broker:
        broker = self.broker()
        stream_tab = broker._driver.stream_tab

        @asynccontextmanager
        async def counted(tab_id: str, on_frame: FrameHandler) -> AsyncIterator[None]:
            def count(frame: DriverFrame) -> None:
                self.frames.append(frame)
                on_frame(frame)

            async with stream_tab(tab_id, count):
                yield

        patcher = mock.patch.object(broker._driver, "stream_tab", counted)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.running = broker
        return broker

    def page_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + f"/{name}"

    def opened(self, name: str, html: str, loaded_prefix: str) -> tuple[str, str]:
        (self.root / "fixture-pages" / name).write_text(html, encoding="utf-8")
        self.start_browser()
        session = self.session_name()
        opened = self.session_result(session, "tab", "new", self.page_url(name))
        wait_until(
            lambda: any(
                event.startswith(loaded_prefix) for event in self.pages.input_events()
            ),
            EVENT_TIMEOUT,
        )
        return session, cast("str", opened["tab_id"])

    def begin_handoff(
        self, session: str, arguments: dict[str, object] | None = None
    ) -> tuple[socket.socket, str]:
        count = len(self.notifier.notices) + 1
        connection = open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"handoff-{count}",
            operation="tab.handoff",
            arguments={"reason": REASON, **(arguments or {})},
            timeout=60,
        )
        self.addCleanup(connection.close)
        self.assertEqual("accepted", receive_message(connection)["type"])
        return connection, self.notifier.wait_for_url(count)

    def viewer(self, url: str) -> ScriptedViewer:
        viewer = ScriptedViewer.connect(url)
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        return viewer

    def viewing(self) -> bool:
        server = self.running._handoff_server
        return any(
            server.viewing(handoff) for handoff in self.running._handoffs.values()
        )

    def assert_event(self, event: str) -> None:
        self.assertTrue(
            self.pages.wait_for_input_event(event, EVENT_TIMEOUT),
            self.pages.input_events(),
        )

    def events_since(self, start: int) -> list[str]:
        return self.pages.input_events()[start:]

    def idle_for(self, seconds: float) -> list[str]:
        start = len(self.pages.input_events())
        time.sleep(seconds)
        return self.events_since(start)

    def watch_stream(
        self, viewer: ScriptedViewer, seconds: float
    ) -> tuple[list[str], list[StreamedFrame]]:
        start = len(self.pages.input_events())
        received: list[StreamedFrame] = []
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            received.append(viewer.receive_frame())
        return self.events_since(start), received

    def end_stream(self, viewer: ScriptedViewer) -> None:
        viewer.close()
        wait_until(lambda: not self.viewing())
