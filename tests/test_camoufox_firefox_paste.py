from __future__ import annotations

import asyncio
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Final, cast

from betake.driver import DriverPoint, KeyPress, KeyStroke, PastedText, PointerTap
from betake.protocol.errors import INVALID_TARGET, ProtocolError
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import Engine, engine_specific
from tests.test_camoufox_firefox_input import pasteboard_change_count

PAGE: Final = """<!doctype html><meta charset="utf-8"><title>paste</title>
<style>
body{margin:0;height:100vh}
.field{position:absolute;left:20px;width:300px;height:40px;margin:0}
#text{top:20px}#password{top:80px}#area{top:140px;height:80px}
#editable{top:240px;border:1px solid}#refused{top:300px}
</style>
<input id="text" class="field">
<input id="password" class="field" type="password">
<textarea id="area" class="field"></textarea>
<div id="editable" class="field" contenteditable="true"></div>
<input id="refused" class="field">
<script>
let sequence = 0;
const post = body => fetch("/report",
  {method: "POST", body: JSON.stringify({sequence: sequence++, ...body})});
const valueOf = target =>
  target && "value" in target ? target.value : target ? target.innerText : null;
const report = event => {
  const target = event.composedPath()[0];
  post({
    kind: event.type,
    target: target.id || target.localName,
    trusted: event.isTrusted,
    key: event.key ?? null,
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
addEventListener("load", () => post({kind: "loaded"}));
</script>"""
BLANK: Final = DriverPoint(600, 500)
TYPING_LENGTHS: Final = (20, 200)
WAIT_SECONDS: Final = 15.0
POLL_SECONDS: Final = 0.02
PASTED_WITHIN_SECONDS: Final = 0.5


@dataclass(frozen=True)
class Field:
    name: str
    point: DriverPoint
    text: str
    value: str


FIELDS: Final = (
    Field("text", DriverPoint(170, 40), "one-time 4821", "one-time 4821"),
    Field("password", DriverPoint(170, 100), "c0rrect\thorse é", "c0rrect\thorse é"),
    Field(
        "area",
        DriverPoint(170, 180),
        "first line\nsecond\tline\nthird",
        "first line\nsecond\tline\nthird",
    ),
    Field("editable", DriverPoint(170, 260), "pasted words", "pasted words"),
)
KEY_EVENTS: Final = frozenset({"keydown", "keypress", "keyup"})


@engine_specific(
    Engine.FIREFOX_PATCHED,
    covered_by="tests.test_camoufox_input_units.CamoufoxForwardedTextTests",
)
class FirefoxPasteTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(FixtureServer(pages={"/paste": PAGE}))
        self.driver = await self.started()
        self.tab = (await self.driver.create_tab(f"{self.server.url}paste")).tab_id
        await self.until(lambda seen: any(r["kind"] == "loaded" for r in seen))
        self.pasteboard = await asyncio.to_thread(pasteboard_change_count)

    async def asyncTearDown(self) -> None:
        self.assertEqual(
            self.pasteboard,
            await asyncio.to_thread(pasteboard_change_count),
            "the system clipboard is left untouched",
        )

    def seen(self, start: int = 0) -> list[dict[str, object]]:
        reports = [
            cast("dict[str, object]", report)
            for report in self.server.reports
            if isinstance(report, dict)
        ]
        return sorted(
            (r for r in reports if cast("int", r["sequence"]) >= start),
            key=lambda r: cast("int", r["sequence"]),
        )

    def reported(self) -> int:
        return 1 + max((cast("int", r["sequence"]) for r in self.seen()), default=-1)

    async def until(
        self, done: Callable[[list[dict[str, object]]], bool], start: int = 0
    ) -> list[dict[str, object]]:
        deadline = time.monotonic() + WAIT_SECONDS
        while not done(self.seen(start)):
            if time.monotonic() > deadline:
                self.fail(f"the page did not report in time: {self.seen(start)}")
            await asyncio.sleep(POLL_SECONDS)
        return self.seen(start)

    async def focused(self, point: DriverPoint, name: str) -> int:
        start = self.reported()
        await self.driver.forward_input(self.tab, PointerTap(point))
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
                await self.driver.forward_input(self.tab, PastedText(field.text))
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
        start = await self.focused(DriverPoint(170, 320), "refused")
        await self.driver.forward_input(self.tab, PastedText("refused text"))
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
        with self.assertRaises(ProtocolError) as raised:
            await self.driver.forward_input(self.tab, PastedText("nowhere"))
        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertNotIn("nowhere", str(raised.exception))
        await asyncio.sleep(0.5)
        self.assertEqual([], self.seen(start))

    async def test_a_paste_while_meta_is_held_lands_with_meta_released(
        self,
    ) -> None:
        start = await self.focused(FIELDS[0].point, FIELDS[0].name)
        for event in (
            KeyPress("Meta", pressed=True),
            PastedText("4821"),
            KeyPress("Meta", pressed=False),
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
            PointerTap(FIELDS[0].point),
            PastedText("4821"),
            KeyStroke("Enter"),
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
