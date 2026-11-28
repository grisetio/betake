from __future__ import annotations

import asyncio
import subprocess
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Final, cast

from boundary.adapter_client import Cancel
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_adapter import CODEC, AdapterError, LiveAdapter, request_arguments
from tests.live_engines import (
    Engine,
    Platform,
    engine_specific,
    platform_specific,
    serial_live,
)
from tests.test_live_firefox_input import ClipboardReadable, at, clipboard_text

PASTEBOARD_PROBE: Final = (
    "osascript",
    "-l",
    "JavaScript",
    "-e",
    "ObjC.import('AppKit'); $.NSPasteboard.generalPasteboard.changeCount",
)
BUSY_MS: Final = 4000
SLOW_MS: Final = 1000
PAGE: Final = """<!doctype html><meta charset="utf-8"><title>paste</title>
<style>
body{margin:0;height:100vh}
.field{position:absolute;left:20px;width:300px;height:40px;margin:0}
#text{top:20px}#password{top:80px}#area{top:140px;height:80px}
#editable{top:240px;border:1px solid}#refused{top:300px}
#keyless{top:360px}#busy{top:420px}#slow{top:480px}
</style>
<input id="text" class="field">
<input id="password" class="field" type="password">
<textarea id="area" class="field"></textarea>
<div id="editable" class="field" contenteditable="true"></div>
<input id="refused" class="field">
<input id="keyless" class="field">
<input id="busy" class="field" data-busy="BUSY_MS">
<input id="slow" class="field" data-busy="SLOW_MS">
<script>
let sequence = 0;
const post = body => fetch("/report",
  {method: "POST", body: JSON.stringify({sequence: sequence++, ...body})});
const valueOf = target =>
  target && "value" in target ? target.value : target ? target.innerText : null;
const report = event => {
  const target = event.composedPath()[0];
  post({
    page: location.pathname,
    kind: event.type,
    target: target.id || target.localName,
    trusted: event.isTrusted,
    key: event.key ?? null,
    meta: event.metaKey ?? null,
    ctrl: event.ctrlKey ?? null,
    inputType: event.inputType ?? null,
    pasted: event.clipboardData ? event.clipboardData.getData("text/plain") : null,
    flavors: event.clipboardData ? [...event.clipboardData.types] : null,
    value: event.type === "input" ? valueOf(target) : null,
  });
};
for (const type of ["keydown", "keypress", "keyup", "paste", "beforeinput", "input",
  "focusin", "mousedown"]) {
  addEventListener(type, report, true);
}
document.getElementById("refused").addEventListener("paste",
  event => event.preventDefault());
document.getElementById("keyless").addEventListener("keydown", event => {
  if (event.key === "v") {
    event.preventDefault();
  }
});
addEventListener("keydown", event => {
  if (event.key === "v" && event.target.dataset.busy) {
    const until = performance.now() + Number(event.target.dataset.busy);
    while (performance.now() < until) {}
  }
});
addEventListener("load", () => post({page: location.pathname, kind: "loaded"}));
</script>""".replace("BUSY_MS", str(BUSY_MS)).replace("SLOW_MS", str(SLOW_MS))
type Point = dict[str, float]


def point(x: float, y: float) -> Point:
    return {"x": x, "y": y}


def tap(place: Point) -> dict[str, object]:
    return {"kind": "pointer_tap", "point": place, "button": "left", "clicks": 1}


def key_press(key: str, *, pressed: bool) -> dict[str, object]:
    return {"kind": "key_press", "key": key, "pressed": pressed}


def key_stroke(key: str) -> dict[str, object]:
    return {"kind": "key_stroke", "key": key, "count": 1}


def pasted_text(text: str, *, chord: bool = False) -> dict[str, object]:
    return {"kind": "pasted_text", "text": text, "chord": chord}


def pasteboard_change_count() -> int:
    probe = subprocess.run(
        PASTEBOARD_PROBE,
        check=True,
        capture_output=True,
        text=True,
    )
    return int(probe.stdout)


async def cancelled_forward(
    driver: LiveAdapter, tab: str, event: dict[str, object], after: float
) -> AdapterError:
    request_id, result = driver._send(
        "forward_input", request_arguments("forward_input", (tab, event), {})
    )
    await asyncio.sleep(after)
    driver._write(CODEC.encode(Cancel(request_id)))
    try:
        await result
    except AdapterError as error:
        return error
    raise AssertionError("the cancelled forward finished")


BLANK: Final = point(600, 500)
TYPING_LENGTHS: Final = (20, 200)
WAIT_SECONDS: Final = 15.0
POLL_SECONDS: Final = 0.02
PASTED_WITHIN_SECONDS: Final = 0.5


@dataclass(frozen=True)
class Field:
    name: str
    point: Point
    text: str
    value: str


FIELDS: Final = (
    Field("text", point(170, 40), "one-time 4821", "one-time 4821"),
    Field("password", point(170, 100), "c0rrect\thorse é", "c0rrect\thorse é"),
    Field(
        "area",
        point(170, 180),
        "first line\nsecond\tline\nthird",
        "first line\nsecond\tline\nthird",
    ),
    Field("editable", point(170, 260), "pasted words", "pasted words"),
)
KEY_EVENTS: Final = frozenset({"keydown", "keypress", "keyup"})
CHORD_EVENTS: Final = frozenset({*KEY_EVENTS, "paste", "beforeinput", "input"})
PASTE_PAGE: Final = "/paste"
OTHER_PAGE: Final = "/other"
KEYLESS: Final = point(170, 380)
BUSY: Final = point(170, 440)
SLOW: Final = point(170, 500)
WEDGED_BUDGET_MS: Final = 2800
CANCEL_AFTER_SECONDS: Final = 0.5
CROSSINGS: Final = 3
INVALID_TARGET: Final = "invalid_target"
DEADLINE_EXPIRED: Final = "deadline_expired"
CANCELLED: Final = "cancelled"


def chord_sequence(seen: list[dict[str, object]]) -> list[tuple[object, ...]]:
    return [
        (r["kind"], r["key"], r["meta"], r["ctrl"], r["inputType"], r["pasted"])
        for r in seen
        if r["kind"] in CHORD_EVENTS
    ]


def key(kind: str, name: str, *, meta: bool, ctrl: bool = False) -> tuple[object, ...]:
    return (kind, name, meta, ctrl, None, None)


def pasted(text: str) -> list[tuple[object, ...]]:
    return [
        ("paste", None, None, None, None, text),
        ("beforeinput", None, None, None, "insertFromPaste", None),
        ("input", None, None, None, "insertFromPaste", None),
    ]


def command_v(text: str) -> list[tuple[object, ...]]:
    return [
        key("keydown", "Meta", meta=True),
        key("keydown", "v", meta=True),
        *pasted(text),
        key("keyup", "v", meta=True),
        key("keyup", "Meta", meta=False),
    ]


@serial_live("probes system pasteboard changeCount")
@engine_specific(
    Engine.FIREFOX_PATCHED,
    covered_by="crates/betake-firefox-adapter/src/handoff/tests.rs",
)
@platform_specific(Platform.DARWIN, needs=PASTEBOARD_PROBE[0])
class FirefoxPasteTests(ClipboardReadable, FirefoxCase):
    shared_driver = True

    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(
            FixtureServer(pages={PASTE_PAGE: PAGE, OTHER_PAGE: PAGE})
        )
        self.driver = await self.started()
        self.tab = await self.loaded(PASTE_PAGE)
        self.other: str | None = None
        self.pasteboard = await asyncio.to_thread(pasteboard_change_count)

    async def asyncTearDown(self) -> None:
        self.assertEqual(
            self.pasteboard,
            await asyncio.to_thread(pasteboard_change_count),
            "the system clipboard is left untouched",
        )

    def seen(self, start: int = 0, page: str = PASTE_PAGE) -> list[dict[str, object]]:
        reports = [
            cast("dict[str, object]", report)
            for report in self.server.reports
            if isinstance(report, dict) and report.get("page") == page
        ]
        return sorted(
            (r for r in reports if cast("int", r["sequence"]) >= start),
            key=lambda r: cast("int", r["sequence"]),
        )

    def reported(self, page: str = PASTE_PAGE) -> int:
        return 1 + max(
            (cast("int", r["sequence"]) for r in self.seen(page=page)), default=-1
        )

    async def until(
        self,
        done: Callable[[list[dict[str, object]]], bool],
        start: int = 0,
        page: str = PASTE_PAGE,
    ) -> list[dict[str, object]]:
        deadline = time.monotonic() + WAIT_SECONDS
        while not done(self.seen(start, page)):
            if time.monotonic() > deadline:
                self.fail(f"the page did not report in time: {self.seen(start, page)}")
            await asyncio.sleep(POLL_SECONDS)
        return self.seen(start, page)

    async def loaded(self, page: str) -> str:
        tab = (await self.driver.create_tab(self.server.url + page[1:])).tab_id
        await self.until(
            lambda seen: any(r["kind"] == "loaded" for r in seen), page=page
        )
        return tab

    async def clipboard(self) -> object:
        if self.other is None:
            self.other = await self.loaded(OTHER_PAGE)
        return await clipboard_text(self.driver, self.other)

    async def focused(self, point: Point, name: str) -> int:
        start = self.reported()
        await self.driver.forward_input(self.tab, tap(point))
        await self.until(
            lambda seen: any(r["kind"] == "mousedown" for r in seen), start
        )
        await asyncio.sleep(0.2)
        focus = [r for r in self.seen(start) if r["kind"] == "focusin"]
        if name != "body":
            self.assertEqual(name, focus[-1]["target"])
        return self.reported()

    async def test_a_paste_reaches_each_kind_of_field_as_one_trusted_paste(
        self,
    ) -> None:
        for field in FIELDS:
            with self.subTest(field=field.name):
                start = await self.focused(field.point, field.name)
                begun = time.monotonic()
                await self.driver.forward_input(self.tab, pasted_text(field.text))
                took = time.monotonic() - begun
                seen = await self.until(
                    lambda seen: any(r["kind"] == "input" for r in seen), start
                )
                await asyncio.sleep(0.2)
                seen = self.seen(start)
                self.assertLess(took, PASTED_WITHIN_SECONDS)
                self.assertEqual([], [r for r in seen if r["kind"] in KEY_EVENTS])
                self.assertEqual(
                    ["paste", "beforeinput", "input"], [r["kind"] for r in seen]
                )
                paste, before, entered = seen
                self.assertEqual(
                    (True, field.text, ["text/plain"]),
                    (paste["trusted"], paste["pasted"], paste["flavors"]),
                )
                for event in (before, entered):
                    self.assertEqual(
                        (True, "insertFromPaste"),
                        (event["trusted"], event["inputType"]),
                    )
                self.assertEqual(field.value, entered["value"])

    async def test_a_paste_the_page_cancels_inserts_nothing(self) -> None:
        start = await self.focused(point(170, 320), "refused")
        await self.driver.forward_input(self.tab, pasted_text("refused text"))
        await self.until(lambda seen: any(r["kind"] == "paste" for r in seen), start)
        await asyncio.sleep(0.3)
        seen = self.seen(start)
        self.assertEqual(["paste"], [r["kind"] for r in seen])
        self.assertEqual(
            (True, "refused text"), (seen[0]["trusted"], seen[0]["pasted"])
        )

    async def test_a_paste_with_no_field_focused_fires_nothing_and_says_so(
        self,
    ) -> None:
        start = await self.focused(BLANK, "body")
        with self.assertRaises(AdapterError) as raised:
            await self.driver.forward_input(self.tab, pasted_text("nowhere"))
        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertNotIn("nowhere", str(raised.exception))
        await asyncio.sleep(0.5)
        self.assertEqual([], self.seen(start))

    async def test_a_paste_while_meta_is_held_lands_with_meta_released(
        self,
    ) -> None:
        start = await self.focused(FIELDS[0].point, FIELDS[0].name)
        for event in (
            key_press("Meta", pressed=True),
            pasted_text("4821"),
            key_press("Meta", pressed=False),
        ):
            await self.driver.forward_input(self.tab, event)
        seen = await self.until(
            lambda seen: sum(r["kind"] == "keyup" for r in seen) == 2, start
        )
        self.assertEqual(
            [
                ("keydown", "Meta"),
                ("keyup", "Meta"),
                ("paste", None),
                ("beforeinput", None),
                ("input", None),
                ("keydown", "Meta"),
                ("keyup", "Meta"),
            ],
            [(r["kind"], r["key"]) for r in seen],
        )
        self.assertEqual("4821", next(r for r in seen if r["kind"] == "input")["value"])

    async def test_a_tap_a_paste_and_enter_act_in_that_order(self) -> None:
        start = self.reported()
        for event in (
            tap(FIELDS[0].point),
            pasted_text("4821"),
            key_stroke("Enter"),
        ):
            await self.driver.forward_input(self.tab, event)
        seen = await self.until(
            lambda seen: any(r["kind"] == "keyup" for r in seen), start
        )
        order = [
            r["kind"]
            for r in seen
            if r["kind"] in {"mousedown", "focusin", "paste", "input", "keydown"}
        ]
        self.assertEqual(
            ["mousedown", "focusin", "paste", "input", "keydown"], order, seen
        )
        self.assertEqual(["Enter"], [r["key"] for r in seen if r["kind"] == "keydown"])
        self.assertEqual("4821", next(r for r in seen if r["kind"] == "input")["value"])

    async def chord_paste(self, modifier: str, text: str) -> None:
        for event in (
            key_press(modifier, pressed=True),
            pasted_text(text, chord=True),
            key_press(modifier, pressed=False),
        ):
            await self.driver.forward_input(self.tab, event)

    async def keyups(self, count: int, start: int) -> list[dict[str, object]]:
        return await self.until(
            lambda seen: sum(r["kind"] == "keyup" for r in seen) >= count, start
        )

    async def test_the_paste_chord_from_a_mac_view_is_command_v_as_fill_presses_it(
        self,
    ) -> None:
        for field in FIELDS:
            with self.subTest(field=field.name):
                start = await self.focused(field.point, field.name)
                await self.chord_paste("Meta", field.text)
                seen = await self.keyups(2, start)
                self.assertEqual(command_v(field.text), chord_sequence(seen))
                self.assertTrue(all(r["trusted"] for r in seen))
                self.assertEqual(
                    ["text/plain"],
                    next(r for r in seen if r["kind"] == "paste")["flavors"],
                )
                self.assertEqual(
                    field.value, next(r for r in seen if r["kind"] == "input")["value"]
                )
        start = self.reported()
        await self.driver.fill(
            self.tab,
            FIELDS[0].text,
            target=await at(self.driver, self.tab, "#text"),
        )
        filled = chord_sequence(await self.keyups(4, start))
        self.assertEqual(
            [
                key("keydown", "Meta", meta=True),
                key("keydown", "a", meta=True),
                key("keyup", "a", meta=True),
                key("keyup", "Meta", meta=False),
            ],
            filled[:4],
        )
        self.assertEqual(command_v(FIELDS[0].text), filled[4:])
        self.assertEqual("", await self.clipboard())

    async def test_the_paste_chord_from_a_control_keyboard_lifts_control_for_command_v(
        self,
    ) -> None:
        start = await self.focused(FIELDS[0].point, FIELDS[0].name)
        await self.chord_paste("Control", "4821")
        seen = await self.keyups(4, start)
        self.assertEqual(
            [
                key("keydown", "Control", meta=False, ctrl=True),
                key("keyup", "Control", meta=False),
                *command_v("4821"),
                key("keydown", "Control", meta=False, ctrl=True),
                key("keyup", "Control", meta=False),
            ],
            chord_sequence(seen),
        )
        self.assertEqual("4821", next(r for r in seen if r["kind"] == "input")["value"])
        self.assertEqual("", await self.clipboard())

    async def test_a_page_that_cancels_the_paste_key_press_gets_no_paste(self) -> None:
        start = await self.focused(KEYLESS, "keyless")
        await self.chord_paste("Meta", "refused 4821")
        await self.keyups(2, start)
        await asyncio.sleep(0.3)
        self.assertEqual(
            [
                key("keydown", "Meta", meta=True),
                key("keydown", "v", meta=True),
                key("keyup", "v", meta=True),
                key("keyup", "Meta", meta=False),
            ],
            chord_sequence(self.seen(start)),
        )
        self.assertEqual("", await self.clipboard())

    async def test_a_paste_chord_nothing_took_says_so_and_empties_the_clipboard(
        self,
    ) -> None:
        start = await self.focused(BLANK, "body")
        await self.driver.forward_input(self.tab, key_press("Meta", pressed=True))
        with self.assertRaises(AdapterError) as raised:
            await self.driver.forward_input(
                self.tab, pasted_text("nowhere 4821", chord=True)
            )
        await self.driver.forward_input(self.tab, key_press("Meta", pressed=False))
        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertNotIn("nowhere", str(raised.exception))
        await self.keyups(2, start)
        await asyncio.sleep(0.3)
        self.assertEqual(
            [
                key("keydown", "Meta", meta=True),
                key("keydown", "v", meta=True),
                *pasted("nowhere 4821")[:1],
                key("keyup", "v", meta=True),
                key("keyup", "Meta", meta=False),
            ],
            chord_sequence(self.seen(start)),
        )
        self.assertEqual(
            "body", next(r for r in self.seen(start) if r["kind"] == "paste")["target"]
        )
        self.assertEqual("", await self.clipboard())

    async def test_a_paste_the_page_holds_past_the_deadline_empties_the_clipboard(
        self,
    ) -> None:
        start = await self.focused(BUSY, "busy")
        with self.assertRaises(AdapterError) as raised:
            await self.driver.forward_input(
                self.tab,
                pasted_text("held 4821", chord=True),
                deadline_ms=WEDGED_BUDGET_MS,
            )
        self.assertEqual(DEADLINE_EXPIRED, raised.exception.kind)
        self.assertEqual("", await self.clipboard())
        seen = await self.until(
            lambda seen: any(r["kind"] == "paste" for r in seen), start
        )
        self.assertEqual(
            [key("keydown", "v", meta=True), *pasted("")[:1]],
            chord_sequence(seen)[1:3],
        )

    async def test_a_paste_whose_forward_is_cancelled_empties_the_clipboard(
        self,
    ) -> None:
        start = await self.focused(SLOW, "slow")
        cancelled = await cancelled_forward(
            self.driver,
            self.tab,
            pasted_text("cancelled 4821", chord=True),
            CANCEL_AFTER_SECONDS,
        )
        self.assertEqual(CANCELLED, cancelled.kind)
        self.assertEqual("", await self.clipboard())
        self.assertEqual(
            command_v("cancelled 4821"), chord_sequence(await self.keyups(2, start))
        )

    async def test_a_viewer_paste_and_a_fill_on_another_tab_keep_their_own_text(
        self,
    ) -> None:
        self.other = await self.loaded(OTHER_PAGE)
        fill_target = await at(self.driver, self.other, "#text")
        start = await self.focused(FIELDS[0].point, FIELDS[0].name)
        other_start = self.reported(OTHER_PAGE)
        for crossing in range(CROSSINGS):
            await asyncio.gather(
                self.driver.forward_input(
                    self.tab, pasted_text(f"viewer {crossing}", chord=True)
                ),
                self.driver.fill(
                    self.other,
                    f"fill {crossing}",
                    target=fill_target,
                ),
            )
        await asyncio.sleep(0.3)
        for page, begun, text in (
            (PASTE_PAGE, start, "viewer"),
            (OTHER_PAGE, other_start, "fill"),
        ):
            with self.subTest(page=page):
                seen = self.seen(begun, page)
                self.assertEqual(
                    [f"{text} {crossing}" for crossing in range(CROSSINGS)],
                    [r["pasted"] for r in seen if r["kind"] == "paste"],
                )
        self.assertEqual(
            "viewer 0viewer 1viewer 2",
            [r for r in self.seen(start) if r["kind"] == "input"][-1]["value"],
        )
        self.assertEqual("", await self.clipboard())
