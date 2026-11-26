from __future__ import annotations

import asyncio
import dataclasses
import itertools
import threading
import time
from collections.abc import AsyncIterator, Coroutine
from concurrent.futures import ThreadPoolExecutor
from contextlib import asynccontextmanager
from dataclasses import dataclass
from pathlib import Path
from types import TracebackType
from typing import Final, Self, cast
from unittest import mock

from betake.broker import Broker
from betake.driver import DriverFrame, FrameHandler, SemanticDriver
from betake.protocol.errors import TAB_HANDED_OVER
from tests.broker_client import (
    error_of,
    open_command_request,
    receive_message,
    result_of,
)
from tests.handoff_viewer_support import (
    ScriptedViewer,
    StreamedFrame,
    wait_until,
)
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import release_driver
from tests.live_support import BROWSER_TIMEOUT_SECONDS

EVENT_TIMEOUT: Final = 10.0
INPUT_LANDING_POLL_SECONDS: Final = 0.05
ENDING_CONTROLS: Final = (
    "() => ['done', 'cancel'].some((id) => document.getElementById(id) !== null)"
)
STATUS: Final = "() => document.getElementById('status').textContent"
TAKEN_BACK: Final = "The agent took the tab back. You can close this tab."
REASON: Final = "Enter the code we texted you"
JPEG_START: Final = b"\xff\xd8\xff"
SEEN_PREFIX: Final = "seen:"
TICK_PREFIX: Final = "tick:"
READY_PREFIX: Final = "ready:"
GAPS_PREFIX: Final = "gaps:"
GAP_TIMER_MS: Final = 10
LONG_GAP_MS: Final = 50
DENSE_CELLS: Final = 4000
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

DENSE: Final = (
    "<html><head><title>Dense</title><style>"
    "body{margin:0;overflow:hidden}"
    "#cells{position:fixed;inset:0;display:grid;"
    "grid-template-columns:repeat(auto-fill,22px);grid-auto-rows:22px;gap:1px}"
    "#cells span{font:9px/22px serif;text-align:center;border-radius:6px;"
    "box-shadow:0 1px 3px rgba(0,0,0,.4),inset 0 0 4px rgba(255,255,255,.6);"
    "background:linear-gradient(135deg,#fde,#9cf);opacity:.85;overflow:hidden}"
    "#drift{position:fixed;left:0;top:300px;width:80px;height:80px;"
    "background:#36c}"
    "</style></head><body><div id='cells'></div><div id='drift'></div>"
    "<script>"
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));"
    f"const cells=[];for(let i=0;i<{DENSE_CELLS};i++)"
    "cells.push('<span>'+((i*7919)%1000)+'</span>');"
    "document.getElementById('cells').innerHTML=cells.join('');"
    "const drift=document.getElementById('drift');let frames=0;"
    "const frame=()=>{frames+=1;"
    "drift.style.transform='translateX('+((frames*4)%1200)+'px)';"
    "requestAnimationFrame(frame);};"
    "requestAnimationFrame(frame);"
    "let gaps=0;let last=performance.now();"
    "setInterval(()=>{const now=performance.now();"
    f"if(now-last>={LONG_GAP_MS})gaps+=1;last=now;}},{GAP_TIMER_MS});"
    f"setInterval(()=>report('{GAPS_PREFIX}'+gaps+'|'+performance.now()),1000);"
    f"setTimeout(()=>report('{READY_PREFIX}'),1000);"
    "</script></body></html>"
)


@dataclass(frozen=True)
class Gaps:
    count: int
    at_ms: float


def gaps_of(event: str) -> Gaps | None:
    if not event.startswith(GAPS_PREFIX):
        return None
    count, at_ms = event.removeprefix(GAPS_PREFIX).split("|")
    return Gaps(int(count), float(at_ms))


def long_gaps_per_minute(events: list[str]) -> float:
    reports = [gaps for event in events if (gaps := gaps_of(event)) is not None]
    first, last = reports[0], reports[-1]
    return (last.count - first.count) / ((last.at_ms - first.at_ms) / 60_000)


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


class ViewerBrowser:
    def __init__(self, driver: SemanticDriver) -> None:
        self.driver = driver
        self.tab_id = ""
        self._loop = asyncio.new_event_loop()
        self._thread = threading.Thread(target=self._loop.run_forever, daemon=True)

    def run[Result](self, call: Coroutine[object, object, Result]) -> Result:
        return asyncio.run_coroutine_threadsafe(call, self._loop).result(
            BROWSER_TIMEOUT_SECONDS
        )

    def open(self, url: str) -> Self:
        self._thread.start()
        try:
            self.run(self.driver.start())
            self.tab_id = self.run(self.driver.create_tab(url)).tab_id
        except BaseException:
            self.close()
            raise
        return self

    def has_ending_controls(self) -> bool:
        return bool(self.run(self.driver.run_page_script(self.tab_id, ENDING_CONTROLS)))

    def status(self) -> str:
        return str(self.run(self.driver.run_page_script(self.tab_id, STATUS)))

    def close(self) -> None:
        try:
            try:
                self.run(self.driver.stop())
            finally:
                self.run(release_driver(self.driver))
        finally:
            self._loop.call_soon_threadsafe(self._loop.stop)
            self._thread.join(BROWSER_TIMEOUT_SECONDS)
            self._loop.close()

    def __enter__(self) -> Self:
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        self.close()


class HandoffLiveHarness(InProcessLiveHarness):
    frames: list[DriverFrame]
    running: Broker

    def setUp(self) -> None:
        super().setUp()
        self.frames = []
        self.requests = itertools.count(1)

    def counted_broker(self) -> Broker:
        broker = self.in_process_broker()
        broker._person_active_seconds = 0.0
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
    ) -> str:
        return cast(
            "str",
            self.command(
                session,
                "tab.handoff",
                {"reason": REASON, **(arguments or {})},
            )["link"],
        )

    def take_back(self, session: str, tab_id: str | None = None) -> dict[str, object]:
        arguments: dict[str, object] = {} if tab_id is None else {"tab_id": tab_id}
        deadline = time.monotonic() + EVENT_TIMEOUT
        while True:
            wait_until(lambda: not self.forwarding(), EVENT_TIMEOUT)
            message = self.terminal(session, "tab.take_back", arguments)
            still_landing = (
                message.get("status") == "failed"
                and error_of(message)["code"] == TAB_HANDED_OVER
            )
            if not still_landing or time.monotonic() > deadline:
                self.assertIn("result", message, message.get("error"))
                return result_of(message)
            time.sleep(INPUT_LANDING_POLL_SECONDS)

    def take_back_watching(
        self, session: str, viewer: ScriptedViewer, tab_id: str | None = None
    ) -> tuple[dict[str, object], dict[str, object]]:
        with ThreadPoolExecutor(1) as pool:
            ended = pool.submit(viewer.receive_message, "ended", EVENT_TIMEOUT)
            taken_back = self.take_back(session, tab_id)
            return taken_back, ended.result(EVENT_TIMEOUT)

    def take_back_from(self, session: str, viewer: ScriptedViewer) -> None:
        taken_back, _ = self.take_back_watching(session, viewer)
        self.assertEqual("taken_back", taken_back["outcome"])

    def terminal(
        self, session: str, operation: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        connection = open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"{operation}-{next(self.requests)}",
            operation=operation,
            arguments=arguments,
            timeout=60,
        )
        with connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def command(
        self, session: str, operation: str, arguments: dict[str, object]
    ) -> dict[str, object]:
        message = self.terminal(session, operation, arguments)
        self.assertIn("result", message, message.get("error"))
        return result_of(message)

    def viewer(self, url: str) -> ScriptedViewer:
        viewer = ScriptedViewer.connect(url)
        assert isinstance(viewer, ScriptedViewer), viewer
        self.addCleanup(viewer.close)
        return viewer

    def viewer_browser(self, url: str) -> ViewerBrowser:
        profile_dir = self.root / "viewer-profile"
        settings = dataclasses.replace(
            self.browsing_settings(),
            profile_dir=profile_dir,
            profile_authority_path=self.root / "viewer-profile-authority.json",
            browser_output=None,
        )
        return ViewerBrowser(self.engine.browsing(settings)).open(url)

    def forwarding(self) -> bool:
        return any(
            handed.handoff.forwarding for handed in self.running._handoffs.values()
        )

    def viewing(self) -> bool:
        server = self.running._handoff_server
        return any(
            server.viewing(handed.handoff) for handed in self.running._handoffs.values()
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
