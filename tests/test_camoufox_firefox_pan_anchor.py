from __future__ import annotations

import asyncio
import time
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Final, cast
from unittest import mock

from betake.driver import DriverPoint, PanGesture, PanPhase, PointerAim, PointerMove
from betake.firefox_driver import FirefoxDriver
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase, FixtureServer
from tests.live_engines import engine_specific

PAGE: Final = """<!doctype html><meta charset="utf-8"><title>pan</title>
<style>
body{margin:0;height:5000px}
.box{position:absolute;left:20px;width:160px;height:80px;margin:0;border:0}
#plainA{top:20px}#plainB{top:120px}#wheely{top:220px}#framed{top:320px}
#host{top:420px}
#rootA,#rootB,#rootC{left:220px;width:160px}
#rootA{top:320px}#rootB{top:420px}#rootC{top:520px}
#nested{position:absolute;left:220px;top:20px;width:200px;height:200px;
overflow:auto}
#inner{height:2000px}#innerA,#innerB{height:80px}#innerB{margin-top:20px}
#escape{position:fixed;left:460px;top:20px;width:120px;height:80px}
#still,#held,#sideways{left:460px;width:120px;overflow:auto}
#still{top:120px}#held{top:220px;overscroll-behavior:contain}#sideways{top:320px}
#still div,#held div{height:40px}#sideways div{width:600px;height:40px}
</style>
<div id="plainA" class="box"></div>
<div id="plainB" class="box"></div>
<div id="wheely" class="box"></div>
<iframe id="framed" class="box" srcdoc="<body style='height:3000px'>"></iframe>
<div id="host" class="box"></div>
<div id="still" class="box"><div></div></div>
<div id="held" class="box"><div></div></div>
<div id="sideways" class="box"><div></div></div>
<div id="root"><div id="rootA" class="box"></div><div id="rootB" class="box"></div>
<div id="rootC" class="box"></div></div>
<div id="nested"><div id="inner"><div id="innerA"></div><div id="innerB"></div>
<div id="escape"></div></div></div>
<script>
const post = body => fetch("/report", {method: "POST", body: JSON.stringify(
  {page: location.pathname, ...body})});
let moved = null;
addEventListener("mousemove", event => {
  if (!moved) post({kind: "moved"});
  moved = [event.clientX, event.clientY];
}, true);
addEventListener("wheel", event => post({kind: "wheel",
  at: [event.clientX, event.clientY], moved, trusted: event.isTrusted}),
  {capture: true, passive: true});
document.getElementById("wheely").addEventListener("wheel", () => {},
  {passive: true});
const root = document.getElementById("root");
for (const capture of [true, false]) {
  for (const type of ["wheel", "touchstart", "touchmove"]) {
    root.addEventListener(type, () => {}, {capture, passive: true});
  }
  for (const type of ["pointerdown", "pointermove", "mousedown", "mousemove"]) {
    root.addEventListener(type, () => {}, {capture});
  }
}
document.getElementById("rootC").addEventListener("pointerdown", () => {});
const shadow = document.getElementById("host").attachShadow({mode: "closed"});
shadow.innerHTML = "<div style='width:160px;height:80px'></div>";
shadow.firstChild.addEventListener("pointerdown", () => {});
addEventListener("load", () => post({kind: "loaded"}));
</script>"""
PLAIN_A: Final = DriverPoint(100, 60)
PLAIN_B: Final = DriverPoint(100, 160)
WHEELY: Final = DriverPoint(100, 260)
FRAMED: Final = DriverPoint(100, 360)
SHADOWED: Final = DriverPoint(100, 460)
INNER_A: Final = DriverPoint(320, 60)
INNER_B: Final = DriverPoint(320, 160)
ESCAPED: Final = DriverPoint(520, 60)
ROOT_A: Final = DriverPoint(300, 360)
ROOT_B: Final = DriverPoint(300, 460)
ROOT_C: Final = DriverPoint(300, 560)
STILL: Final = DriverPoint(520, 160)
HELD: Final = DriverPoint(520, 260)
SIDEWAYS: Final = DriverPoint(520, 360)
BELOW: Final = DriverPoint(100, 540)
MID_AIM_SECONDS: Final = 0.1
PAN_DELTA: Final = DriverPoint(0, 30)
WAIT_SECONDS: Final = 15.0
POLL_SECONDS: Final = 0.02
SAME_PX: Final = 1.0


@dataclass(frozen=True)
class Case:
    name: str
    pointer: DriverPoint
    finger: DriverPoint
    alike: bool
    page_sees_wheel: bool = True


INTERRUPTED: Final = Case("interrupted", PLAIN_A, BELOW, alike=True)
CASES: Final = (
    Case("plain", PLAIN_A, PLAIN_B, alike=True),
    Case("nested", INNER_A, INNER_B, alike=True),
    Case("into-nested", PLAIN_A, INNER_A, alike=False),
    Case("escaped", INNER_A, ESCAPED, alike=False),
    Case("wheel-listener", PLAIN_A, WHEELY, alike=False),
    Case("frame", PLAIN_A, FRAMED, alike=False, page_sees_wheel=False),
    Case("shadow-listener", PLAIN_A, SHADOWED, alike=False),
    Case("unscrollable", PLAIN_A, STILL, alike=True),
    Case("unscrollable-contained", PLAIN_A, HELD, alike=False),
    Case("sideways", PLAIN_A, SIDEWAYS, alike=False),
    Case("delegated-root", ROOT_A, ROOT_B, alike=True),
    Case("delegated-root-child-listener", ROOT_A, ROOT_C, alike=False),
)


@engine_specific(
    *FIREFOX_ENGINES,
    covered_by="tests.test_firefox_handoff.TouchPlanTests",
)
class FirefoxPanAnchorTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(
            FixtureServer(
                pages={f"/{case.name}": PAGE for case in (*CASES, INTERRUPTED)}
            )
        )
        self.driver = await self.started()
        self.calls: list[tuple[str, dict[str, object], object]] = []
        call = FirefoxDriver._call

        async def recorded(
            driver: FirefoxDriver,
            method: str,
            params: Mapping[str, object] | None = None,
        ) -> object:
            result = await call(driver, method, params)
            self.calls.append((method, dict(params or {}), result))
            return result

        self.enterContext(mock.patch.object(FirefoxDriver, "_call", recorded))

    def reports(self, case: Case, kind: str) -> list[dict[str, object]]:
        return [
            cast("dict[str, object]", report)
            for report in self.server.reports
            if isinstance(report, dict)
            and report.get("page") == f"/{case.name}"
            and report.get("kind") == kind
        ]

    async def eventually(self, case: Case, kind: str) -> list[dict[str, object]]:
        deadline = time.monotonic() + WAIT_SECONDS
        while not self.reports(case, kind):
            if time.monotonic() > deadline:
                self.fail(f"{case.name}: no {kind} report")
            await asyncio.sleep(POLL_SECONDS)
        return self.reports(case, kind)

    async def panned(
        self, case: Case
    ) -> tuple[DriverPoint, list[list[dict[str, object]]]]:
        tab = (await self.driver.create_tab(f"{self.server.url}{case.name}")).tab_id
        await self.eventually(case, "loaded")
        moving = len(self.calls)
        await self.driver.forward_input(tab, PointerMove(case.pointer))
        await self.eventually(case, "moved")
        start = len(self.calls)
        [move] = [
            step
            for method, params, _ in self.calls[moving:start]
            if method == "input_run"
            for step in cast("list[dict[str, object]]", params["steps"])
        ]
        screen = DriverPoint(
            cast("float", move["x"]) - case.pointer.x,
            cast("float", move["y"]) - case.pointer.y,
        )
        for phase, delta in (
            (PanPhase.BEGIN, DriverPoint(0, 0)),
            (PanPhase.UPDATE, PAN_DELTA),
            (PanPhase.END, DriverPoint(0, 0)),
        ):
            await self.driver.forward_input(tab, PanGesture(case.finger, phase, delta))
        asked = [
            result for method, _, result in self.calls[start:] if method == "pan_alike"
        ]
        self.assertEqual([case.alike], asked, case.name)
        return screen, [
            cast("list[dict[str, object]]", params["steps"])
            for method, params, _ in self.calls[start:]
            if method == "input_run"
        ]

    def assert_at(self, step: Mapping[str, object], point: DriverPoint) -> None:
        self.assertAlmostEqual(point.x, cast("float", step["x"]), delta=SAME_PX)
        self.assertAlmostEqual(point.y, cast("float", step["y"]), delta=SAME_PX)

    async def test_a_pan_runs_at_the_pointer_only_where_the_page_scrolls_it_alike(
        self,
    ) -> None:
        for case in CASES:
            screen, runs = await self.panned(case)
            begin = [step["kind"] for step in runs[0]]
            pans = [step for run in runs for step in run if step["kind"] == "pan"]
            self.assertEqual(["begin", "update", "end"], [p["phase"] for p in pans])
            if case.alike:
                self.assertEqual(["pan"], begin, case.name)
            else:
                self.assertEqual("pan", begin[-1], case.name)
                self.assertGreater(begin.count("move"), 1, case.name)
            expected = case.pointer if case.alike else case.finger
            for step in pans:
                self.assert_at(
                    step, DriverPoint(expected.x + screen.x, expected.y + screen.y)
                )
            if not case.page_sees_wheel:
                continue
            for wheel in await self.eventually(case, "wheel"):
                at = cast("list[float]", wheel["at"])
                self.assertTrue(wheel["trusted"], case.name)
                self.assertEqual(wheel["moved"], at, case.name)
                self.assertAlmostEqual(expected.x, at[0], delta=SAME_PX, msg=case.name)
                self.assertAlmostEqual(expected.y, at[1], delta=SAME_PX, msg=case.name)

    async def test_a_pan_begun_mid_aim_stops_the_glide_and_scrolls_where_it_stopped(
        self,
    ) -> None:
        case = INTERRUPTED
        tab = (await self.driver.create_tab(f"{self.server.url}{case.name}")).tab_id
        await self.eventually(case, "loaded")
        await self.driver.forward_input(tab, PointerMove(case.pointer))
        await self.eventually(case, "moved")
        start = len(self.calls)
        await self.driver.forward_input(tab, PointerAim(case.finger))
        await asyncio.sleep(MID_AIM_SECONDS)
        for phase, delta in (
            (PanPhase.BEGIN, DriverPoint(0, 0)),
            (PanPhase.UPDATE, PAN_DELTA),
            (PanPhase.END, DriverPoint(0, 0)),
        ):
            await self.driver.forward_input(tab, PanGesture(case.finger, phase, delta))

        calls = self.calls[start:]
        [(aim, ran)] = [
            (params, result)
            for method, params, result in calls
            if method == "input_run" and "stop" in params
        ]
        self.assertIn(("input_stop", {"token": aim["stop"]}), [c[:2] for c in calls])
        reply = cast("dict[str, object]", ran)
        self.assertIs(True, reply["stopped"])
        stopped = cast("list[float]", reply["pointer"])
        steps = cast("list[dict[str, object]]", aim["steps"])
        top, bottom = (cast("float", steps[i]["y"]) for i in (0, -1))
        self.assertLess(top, stopped[1])
        self.assertLess(stopped[1], bottom)
        self.assertEqual(
            [True], [result for method, _, result in calls if method == "pan_alike"]
        )
        pans = [
            step
            for method, params, _ in calls
            if method == "input_run" and "stop" not in params
            for step in cast("list[dict[str, object]]", params["steps"])
        ]
        self.assertEqual(["pan"] * 3, [step["kind"] for step in pans])
        for step in pans:
            self.assert_at(step, DriverPoint(stopped[0], stopped[1]))
        for wheel in await self.eventually(case, "wheel"):
            self.assertTrue(wheel["trusted"])
            self.assertEqual(wheel["moved"], wheel["at"])
