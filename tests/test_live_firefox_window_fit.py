from __future__ import annotations

import asyncio
import math
import time
from collections.abc import Callable, Mapping
from typing import Any, Final, NamedTuple, cast

from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import (
    Engine,
    Platform,
    engine_specific,
    quarantined,
    serial_live,
)


class ViewerArea(NamedTuple):
    width: float
    height: float


WINDOW_TESTS: Final = "crates/betake-firefox-adapter/src/handoff/tests.rs"
WINDOW_STEP: Final = 40
MIN_WINDOW_WIDTH: Final = 600
MIN_WINDOW_HEIGHT: Final = 600
H264: Final = "h264"
FOLDED: Final = ViewerArea(475, 605)
UNFOLDED: Final = ViewerArea(840, 700)
SETTLE_MS: Final = 500
WAIT_SECONDS: Final = 15.0
POLL_SECONDS: Final = 0.02
TAP_SLOP_PX: Final = 1.0
RESIZE_EVENTS: Final = frozenset({"resize", "visualViewport.resize"})
POP_UPS_ALLOWED: Final = {"dom.disable_open_during_load": False}
MEASURE_PAGE: Final = f"""<!doctype html><meta charset="utf-8"><title>measure</title>
<style>html,body{{margin:0;height:100%;overflow:hidden}}
#corner{{position:fixed;right:24px;bottom:24px;width:64px;height:40px}}</style>
<button id="corner">tap</button>
<script>
const seen = [];
const own = event => event.target === window || event.target === document;
for (const name of ["resize", "visibilitychange", "focus", "blur", "pagehide",
                    "pageshow", "orientationchange", "fullscreenchange", "scroll"]) {{
  window.addEventListener(name, event => {{ if (own(event)) seen.push(name); }}, true);
}}
visualViewport.addEventListener("resize", () => seen.push("visualViewport.resize"));
visualViewport.addEventListener("scroll", () => seen.push("visualViewport.scroll"));
const post = body => fetch("/report", {{method: "POST", body: JSON.stringify(body)}});
const box = element => {{
  const rect = element.getBoundingClientRect();
  return [rect.left, rect.top, rect.width, rect.height];
}};
const matches = query => matchMedia(query).matches;
function reading(kind) {{
  const root = document.documentElement;
  return {{
    page: location.pathname,
    kind,
    inner: [innerWidth, innerHeight],
    outer: [outerWidth, outerHeight],
    position: [screenX, screenY],
    client: [root.clientWidth, root.clientHeight],
    visual: [visualViewport.width, visualViewport.height, visualViewport.scale],
    media: [
      matches(`(width: ${{innerWidth}}px)`),
      matches(`(height: ${{innerHeight}}px)`),
      matches(`(min-width: ${{innerWidth}}px) and (max-width: ${{innerWidth}}px)`),
      matches(`(aspect-ratio: ${{innerWidth}}/${{innerHeight}})`),
      matches(`(device-width: ${{screen.width}}px)`),
      matches(`(device-height: ${{screen.height}}px)`),
    ],
    screen: [screen.width, screen.height, screen.availWidth, screen.availHeight,
             screen.availLeft, screen.availTop],
    ratio: devicePixelRatio,
    focused: document.hasFocus(),
    visibility: document.visibilityState,
    corner: box(document.getElementById("corner")),
    events: seen.splice(0),
  }};
}}
let settling = 0;
window.addEventListener("resize", () => {{
  clearTimeout(settling);
  settling = setTimeout(() => post(reading("settled")), {SETTLE_MS});
}});
document.addEventListener("click", event => post({{
  page: location.pathname, kind: "click", target: event.target.id,
  x: event.clientX, y: event.clientY,
}}));
addEventListener("pageshow", () => setTimeout(() => post(reading("loaded")), {SETTLE_MS}));
</script>"""
PAGES: Final = {
    "/measure": MEASURE_PAGE,
    "/sibling": MEASURE_PAGE,
    "/opens-sibling": MEASURE_PAGE
    + "<script>window.open('/sibling', '_blank');</script>",
}
VISIBLE_SIZE_READING: Final = (
    "() => [document.visibilityState, innerWidth, innerHeight, outerWidth, outerHeight]"
)
COMPARED: Final = (
    "inner",
    "outer",
    "position",
    "client",
    "visual",
    "media",
    "screen",
    "ratio",
    "focused",
    "visibility",
    "corner",
)

Reading = dict[str, object]
WindowSize = dict[str, int]


def window_size(area: ViewerArea, room: Any) -> WindowSize | None:
    normal = room.normal
    if area.width >= normal.width:
        return None
    lowest_width = min(MIN_WINDOW_WIDTH, normal.width)
    highest = room.available_height
    lowest_height = min(MIN_WINDOW_HEIGHT, highest)
    aspect = area.height / area.width

    def width_within(width: int) -> int:
        return min(max(width, lowest_width), normal.width)

    def height_for(width: int) -> float:
        return (width - room.chrome.width) * aspect + room.chrome.height

    def width_for(height: int) -> float:
        return (height - room.chrome.height) / aspect + room.chrome.width

    width = width_within(WINDOW_STEP * math.floor(area.width / WINDOW_STEP + 0.5))
    height = WINDOW_STEP * math.floor(height_for(width) / WINDOW_STEP)
    if height > highest:
        height = highest
        width = width_within(WINDOW_STEP * math.ceil(width_for(height) / WINDOW_STEP))
    elif height < lowest_height:
        height = WINDOW_STEP * math.ceil(lowest_height / WINDOW_STEP)
        width = width_within(WINDOW_STEP * math.ceil(width_for(height) / WINDOW_STEP))
    if (width, height) == (normal.width, normal.height):
        return None
    return {"width": width, "height": height}


def pair(reading: Reading, name: str) -> tuple[float, float]:
    first, second = cast("list[float]", reading[name])[:2]
    return first, second


def comparable(reading: Reading) -> Reading:
    return {name: reading[name] for name in COMPARED}


def corner_center(reading: Reading) -> dict[str, float]:
    left, top, width, height = cast("list[float]", reading["corner"])
    return {"x": left + width / 2, "y": top + height / 2}


@serial_live("sensitive to compositor window sizing under load")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=WINDOW_TESTS)
class FirefoxWindowFitTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(FixtureServer(pages=PAGES))
        self.opened: list[Any] = []
        driver = self.adapter(self.config(firefox_prefs=POP_UPS_ALLOWED))
        driver.set_page_opened_handler(self.opened.append)
        self.driver = await self.started(driver)

    async def eventually(self, condition: Callable[[], bool], what: str) -> None:
        deadline = time.monotonic() + WAIT_SECONDS
        while not condition():
            if time.monotonic() > deadline:
                self.fail(what)
            await asyncio.sleep(POLL_SECONDS)

    def reports(self, page: str, kind: str) -> list[Reading]:
        return [
            cast("Reading", report)
            for report in self.server.reports
            if isinstance(report, dict)
            and report.get("page") == page
            and report.get("kind") == kind
        ]

    async def next_report(self, page: str, kind: str, seen: int) -> Reading:
        await self.eventually(
            lambda: len(self.reports(page, kind)) > seen, f"no {kind} report"
        )
        return self.reports(page, kind)[seen]

    async def opened_measure(self) -> tuple[str, Reading, Any]:
        tab = (await self.driver.create_tab(f"{self.server.url}measure")).tab_id
        loaded = await self.next_report("/measure", "loaded", 0)
        room = await self.driver.window_room(tab)
        assert room is not None
        return tab, loaded, room

    async def resized(self, tab: str, size: WindowSize | None) -> Reading:
        seen = len(self.reports("/measure", "settled"))
        await self.driver.size_window(tab, size)
        return await self.next_report("/measure", "settled", seen)

    def assert_consistent(self, reading: Reading, chrome: tuple[float, float]) -> None:
        inner = pair(reading, "inner")
        outer = pair(reading, "outer")
        self.assertEqual(chrome, (outer[0] - inner[0], outer[1] - inner[1]), reading)
        self.assertEqual(inner, pair(reading, "client"), reading)
        self.assertEqual([*inner, 1], reading["visual"], reading)
        self.assertEqual([True] * 6, reading["media"], reading)
        left, top = pair(reading, "position")
        screen = cast("list[float]", reading["screen"])
        avail_width, avail_height, avail_left, avail_top = screen[2:6]
        self.assertGreaterEqual(left, avail_left, reading)
        self.assertGreaterEqual(top, avail_top, reading)
        self.assertLessEqual(left + outer[0], avail_left + avail_width, reading)
        self.assertLessEqual(top + outer[1], avail_top + avail_height, reading)

    def assert_only_resizes(self, reading: Reading) -> None:
        events = cast("list[str]", reading["events"])
        self.assertIn("resize", events, reading)
        self.assertLessEqual(set(events), RESIZE_EVENTS, reading)

    @quarantined(576, Platform.LINUX)
    async def test_every_size_a_page_reads_agrees_and_returns_exactly(
        self,
    ) -> None:
        tab, before, room = await self.opened_measure()
        outer = pair(before, "outer")
        inner = pair(before, "inner")
        chrome = (outer[0] - inner[0], outer[1] - inner[1])
        self.assertEqual((room.normal.width, room.normal.height), outer)
        self.assertEqual((room.chrome.width, room.chrome.height), chrome)
        self.assert_consistent(before, chrome)
        size = window_size(FOLDED, room)
        assert size is not None

        after = await self.resized(tab, size)

        self.assertEqual((size["width"], size["height"]), pair(after, "outer"))
        self.assert_consistent(after, chrome)
        for kept in ("position", "screen", "ratio", "focused", "visibility"):
            self.assertEqual(before[kept], after[kept], kept)
        self.assert_only_resizes(after)

        restored = await self.resized(tab, None)

        self.assertEqual(comparable(before), comparable(restored))
        self.assert_only_resizes(restored)

    async def test_a_tap_lands_on_its_target_before_after_and_back(self) -> None:
        tab, loaded, room = await self.opened_measure()
        frames: list[Any] = []
        size = window_size(UNFOLDED, room)
        assert size is not None
        async with self.driver.stream_tab(tab, frames.append):
            await self.tapped(tab, loaded, 0)
            after = await self.resized(tab, size)
            await self.shown_at(frames, after)
            await self.tapped(tab, after, 1)
            restored = await self.resized(tab, None)
            await self.shown_at(frames, restored)
            await self.tapped(tab, restored, 2)

    async def tapped(self, tab: str, reading: Reading, seen: int) -> None:
        center = corner_center(reading)
        await self.driver.forward_input(
            tab, {"kind": "pointer_tap", "point": center, "button": "left", "clicks": 1}
        )
        click = await self.next_report("/measure", "click", seen)
        self.assertEqual("corner", click["target"], click)
        self.assertAlmostEqual(
            center["x"], cast("float", click["x"]), delta=TAP_SLOP_PX
        )
        self.assertAlmostEqual(
            center["y"], cast("float", click["y"]), delta=TAP_SLOP_PX
        )

    async def shown_at(self, frames: list[Any], reading: Reading) -> None:
        inner = pair(reading, "inner")
        await self.eventually(
            lambda: bool(frames) and (frames[-1].width, frames[-1].height) == inner,
            f"no frame showed the {inner} viewport",
        )

    @quarantined(575, Platform.LINUX)
    async def test_the_encoded_stream_follows_the_new_viewport(self) -> None:
        tab, loaded, room = await self.opened_measure()
        messages: list[Any] = []
        size = window_size(FOLDED, room)
        assert size is not None
        ratio = cast("float", loaded["ratio"])

        def shows(reading: Reading) -> Callable[[], bool]:
            width, height = pair(reading, "inner")

            def check() -> bool:
                units = [m for m in messages if m.header["type"] == "frame"]
                if not units:
                    return False
                source = cast("Mapping[str, int]", units[-1].header["source"])
                return (source["width"], source["height"]) == (
                    round(width * ratio),
                    round(height * ratio),
                )

            return check

        async with self.driver.stream_encoded(tab, messages.append, codec=H264):
            await self.eventually(shows(loaded), "no unit showed the normal viewport")
            after = await self.resized(tab, size)
            await self.eventually(shows(after), "no unit showed the fitted viewport")
            restored = await self.resized(tab, None)
            await self.eventually(
                shows(restored), "no unit showed the restored viewport"
            )

    async def opened_sibling(self) -> tuple[str, str, Any, WindowSize]:
        opener = (
            await self.driver.create_tab(f"{self.server.url}opens-sibling")
        ).tab_id
        await self.eventually(lambda: bool(self.opened), "no sibling tab opened")
        sibling = self.opened[0].tab.tab_id
        await self.next_report("/sibling", "loaded", 0)
        await self.next_report("/opens-sibling", "loaded", 0)
        room = await self.driver.window_room(opener)
        assert room is not None
        size = window_size(FOLDED, room)
        assert size is not None
        return opener, sibling, room, size

    async def test_the_shown_sibling_follows_the_window_and_a_hidden_one_waits(
        self,
    ) -> None:
        opener, _, room, size = await self.opened_sibling()
        normal = [room.normal.width, room.normal.height]
        hidden = await self.visible_size(opener)

        await self.driver.size_window(opener, size)
        during = await self.next_report("/sibling", "settled", 0)
        hidden_during = await self.visible_size(opener)
        await self.driver.size_window(opener, None)
        after = await self.next_report("/sibling", "settled", 1)

        self.assertEqual("hidden", hidden[0])
        self.assertEqual([size["width"], size["height"]], during["outer"])
        self.assert_only_resizes(during)
        self.assertEqual(hidden, hidden_during)
        self.assertEqual(normal, after["outer"])
        self.assert_only_resizes(after)
        self.assertEqual([], self.reports("/opens-sibling", "settled"))

    async def test_closing_the_fitted_tab_restores_its_window_for_the_others(
        self,
    ) -> None:
        opener, sibling, _, size = await self.opened_sibling()
        before = await self.visible_size(opener)
        await self.driver.size_window(sibling, size)
        during = await self.next_report("/sibling", "settled", 0)

        await self.driver.close_tab(sibling)

        self.assertEqual([size["width"], size["height"]], during["outer"])
        shown = ["visible", *before[1:]]
        await self.eventually_reads(opener, shown)
        await asyncio.sleep(SETTLE_MS * 2 / 1000)
        self.assertEqual(shown, await self.visible_size(opener))
        self.assertEqual([], self.reports("/opens-sibling", "settled"))

    async def visible_size(self, tab: str) -> list[object]:
        return list(await self.driver.run_page_script(tab, VISIBLE_SIZE_READING, None))

    async def eventually_reads(self, tab: str, expected: list[object]) -> None:
        deadline = time.monotonic() + WAIT_SECONDS
        while await self.visible_size(tab) != expected:
            if time.monotonic() > deadline:
                self.fail(f"{tab} never read {expected}")
            await asyncio.sleep(POLL_SECONDS)
