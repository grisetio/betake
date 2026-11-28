from __future__ import annotations

import asyncio
import time
from collections.abc import Callable
from dataclasses import dataclass
from typing import Final, cast

from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import Engine, engine_specific, serial_live

FIXTURE_HOST: Final = "127.0.0.1"
TOP_HOST: Final = "www.site.localhost"
SAME_SITE_HOST: Final = "accounts.site.localhost"
CROSS_SITE_HOST: Final = FIXTURE_HOST
FRAME_LEFT: Final = 320
CROSS_TOP: Final = 10
SAME_TOP: Final = 170
NESTED_TOP: Final = 330
USERNAME_ROLE: Final = "username"
CURRENT_PASSWORD: Final = "current-password"
NEW_PASSWORD: Final = "new-password"
ONE_TIME_CODE: Final = "one-time-code"
NO_ROLE: Final = "none"

type Point = dict[str, float]
type Input = dict[str, object]


def point(x: float, y: float) -> Point:
    return {"x": x, "y": y}


def pointer_tap(at: Point) -> Input:
    return {"kind": "pointer_tap", "point": at, "button": "left", "clicks": 1}


def filled_login(
    username: str | None = None, password: str | None = None, code: str | None = None
) -> Input:
    return {
        "kind": "filled_login",
        "username": username,
        "password": password,
        "code": code,
    }


def text_entry(text: str) -> Input:
    return {"kind": "text_entry", "text": text}


def pasted_text(text: str) -> Input:
    return {"kind": "pasted_text", "text": text, "chord": False}


def framed(name: str, host: str, path: str, top: int, left: int = FRAME_LEFT) -> str:
    return (
        f'<iframe name="{name}" style="left:{left}px;top:{top}px"></iframe>'
        f'<script>document.getElementsByName("{name}")[0].src = '
        f"`http://{host}:${{location.port}}/{path}`;</script>"
    )


REPORTER: Final = """<script>
const doc = window === top ? "top" : name;
let sequence = 0;
const post = body => fetch("/report",
  {method: "POST", body: JSON.stringify({doc, sequence: sequence++, ...body})});
const report = event => {
  const target = event.composedPath()[0];
  const valued = event.type === "input" || event.type === "change";
  post({
    kind: event.type,
    target: target.id || target.localName,
    trusted: event.isTrusted,
    cancelable: event.cancelable,
    key: event.key ?? null,
    inputType: event.inputType ?? null,
    value: valued ? target.value : null,
  });
  if (event.type === "input") {
    setTimeout(() => post({
      kind: "autofill", target: target.id, filled: target.matches(":autofill"),
    }));
  }
};
for (const type of ["keydown", "keypress", "keyup", "paste", "beforeinput", "input",
  "change", "focusin", "mousedown"]) {
  addEventListener(type, report, true);
}
for (const id of ["buser", "bpass"]) {
  document.getElementById(id)?.addEventListener("paste", event => event.preventDefault());
}
addEventListener("load", () => post({kind: "loaded"}));
</script>"""
STYLE: Final = """<style>
body{margin:0;height:100vh}
input{position:absolute;left:20px;width:260px;height:28px;margin:0;padding:0;border:1px solid}
iframe{position:absolute;width:300px;height:130px;border:0}
</style>"""
PAGE: Final = (
    """<!doctype html><meta charset="utf-8"><title>login</title>"""
    + STYLE
    + """
<form><input id="user" name="username" style="top:10px">
<input id="pass" name="password" type="password" style="top:50px"></form>
<form><input id="user2" name="login" value="typo" style="top:90px">
<input id="pass2" name="password" type="password" style="top:130px"></form>
<form><input id="user3" name="username" style="top:170px">
<input id="pass3" name="password" type="password" style="top:210px"></form>
<form><input id="mail" name="email" type="email" style="top:250px">
<input id="mailpass" name="password" type="password" style="top:290px"></form>
<form><input id="lone" name="password" type="password" style="top:330px"></form>
<form><input id="buser" name="username" style="top:370px">
<input id="bpass" name="password" type="password" style="top:410px"></form>
<form><input id="auser" name="username" style="top:450px">
<input id="apass" name="password" type="password" style="top:490px"></form>
<form><input id="nuser" name="username" autocomplete="username" style="top:530px">
<input id="npass" name="password" type="password" autocomplete="new-password"
 style="top:570px"></form>
<input id="otc" name="otp" autocomplete="one-time-code" style="top:610px">
<form><input id="search" name="q" type="search" style="top:650px"></form>
<form><input id="shown" name="password" type="password" style="top:490px;left:340px">
</form>
<script>document.getElementById("shown").type = "text";</script>
"""
    + framed("cross", CROSS_SITE_HOST, "frame", CROSS_TOP)
    + framed("same", SAME_SITE_HOST, "frame", SAME_TOP)
    + framed("outer", CROSS_SITE_HOST, "outer", NESTED_TOP)
    + REPORTER
)
OUTER: Final = (
    """<!doctype html><meta charset="utf-8"><title>outer</title>"""
    + STYLE
    + framed("nested", SAME_SITE_HOST, "frame", 0, 0)
)
FRAME: Final = (
    """<!doctype html><meta charset="utf-8"><title>frame</title>"""
    + STYLE
    + """
<form><input id="fuser" name="username" style="top:10px">
<input id="fpass" name="password" type="password" style="top:50px"></form>
<input id="fotc" name="otp" autocomplete="one-time-code" style="top:90px">
"""
    + REPORTER
)
BLANK: Final = point(700, 500)
WAIT_SECONDS: Final = 15.0
POLL_SECONDS: Final = 0.02
SETTLE_SECONDS: Final = 0.3
FILLED_WITHIN_SECONDS: Final = 0.5
KEY_EVENTS: Final = frozenset({"keydown", "keypress", "keyup", "paste"})
FILL_EVENTS: Final = frozenset({"beforeinput", "input", "change"})
USERNAME: Final = "ada@example.com"
PASSWORD: Final = "c0rrect horse é"
CODE: Final = "482913"
TYPED: Final = "typed"
PASTED: Final = " pasted"


def at(top: int, left: int = 0) -> Point:
    return point(left + 150, top + 14)


def in_frame(frame_top: int, top: int) -> Point:
    return at(frame_top + top, FRAME_LEFT)


@dataclass(frozen=True)
class Fill:
    name: str
    doc: str
    focus: Point
    focused: str
    login: Input
    events: tuple[tuple[str, str], ...]
    values: dict[str, str]


FILLS: Final = (
    Fill(
        "both fields with focus on the password",
        "top",
        at(50),
        "pass",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "user"),
            ("input", "user"),
            ("change", "user"),
            ("beforeinput", "pass"),
            ("input", "pass"),
        ),
        {"user": USERNAME, "pass": PASSWORD},
    ),
    Fill(
        "both fields with focus on the username, replacing its text",
        "top",
        at(90),
        "user2",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "user2"),
            ("input", "user2"),
            ("beforeinput", "pass2"),
            ("input", "pass2"),
            ("change", "pass2"),
        ),
        {"user2": USERNAME, "pass2": PASSWORD},
    ),
    Fill(
        "only the password",
        "top",
        at(210),
        "pass3",
        filled_login(password=PASSWORD),
        (("beforeinput", "pass3"), ("input", "pass3")),
        {"pass3": PASSWORD},
    ),
    Fill(
        "an email username",
        "top",
        at(290),
        "mailpass",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "mail"),
            ("input", "mail"),
            ("change", "mail"),
            ("beforeinput", "mailpass"),
            ("input", "mailpass"),
        ),
        {"mail": USERNAME, "mailpass": PASSWORD},
    ),
    Fill(
        "a password with no username field",
        "top",
        at(330),
        "lone",
        filled_login(USERNAME, PASSWORD),
        (("beforeinput", "lone"), ("input", "lone")),
        {"lone": PASSWORD},
    ),
    Fill(
        "a form that blocks paste",
        "top",
        at(410),
        "bpass",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "buser"),
            ("input", "buser"),
            ("change", "buser"),
            ("beforeinput", "bpass"),
            ("input", "bpass"),
        ),
        {"buser": USERNAME, "bpass": PASSWORD},
    ),
    Fill(
        "a form in a same-site cross-origin frame",
        "same",
        in_frame(SAME_TOP, 50),
        "fpass",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "fuser"),
            ("input", "fuser"),
            ("change", "fuser"),
            ("beforeinput", "fpass"),
            ("input", "fpass"),
        ),
        {"fuser": USERNAME, "fpass": PASSWORD},
    ),
    Fill(
        "a one-time code in a same-site cross-origin frame",
        "same",
        in_frame(SAME_TOP, 90),
        "fotc",
        filled_login(code=CODE),
        (("beforeinput", "fotc"), ("input", "fotc")),
        {"fotc": CODE},
    ),
    Fill(
        "a form in a same-site frame inside a cross-site frame",
        "nested",
        in_frame(NESTED_TOP, 10),
        "fuser",
        filled_login(USERNAME, PASSWORD),
        (
            ("beforeinput", "fuser"),
            ("input", "fuser"),
            ("beforeinput", "fpass"),
            ("input", "fpass"),
            ("change", "fpass"),
        ),
        {"fuser": USERNAME, "fpass": PASSWORD},
    ),
)
ROLES: Final = (
    ("top", at(10), "user", USERNAME_ROLE, True),
    ("top", at(50), "pass", CURRENT_PASSWORD, True),
    ("top", at(250), "mail", USERNAME_ROLE, True),
    ("top", at(330), "lone", CURRENT_PASSWORD, False),
    ("top", at(530), "nuser", USERNAME_ROLE, True),
    ("top", at(570), "npass", NEW_PASSWORD, True),
    ("top", at(610), "otc", ONE_TIME_CODE, False),
    ("top", at(650), "search", NO_ROLE, False),
    ("top", at(490, FRAME_LEFT), "shown", CURRENT_PASSWORD, False),
    ("cross", in_frame(CROSS_TOP, 10), "fuser", NO_ROLE, False),
    ("cross", in_frame(CROSS_TOP, 50), "fpass", NO_ROLE, False),
    ("cross", in_frame(CROSS_TOP, 90), "fotc", NO_ROLE, False),
    ("same", in_frame(SAME_TOP, 10), "fuser", USERNAME_ROLE, True),
    ("same", in_frame(SAME_TOP, 50), "fpass", CURRENT_PASSWORD, True),
    ("same", in_frame(SAME_TOP, 90), "fotc", ONE_TIME_CODE, False),
    ("nested", in_frame(NESTED_TOP, 10), "fuser", USERNAME_ROLE, True),
    ("nested", in_frame(NESTED_TOP, 50), "fpass", CURRENT_PASSWORD, True),
)
REFUSED: Final = (
    ("fpass", in_frame(CROSS_TOP, 50), filled_login(USERNAME, PASSWORD)),
    ("fuser", in_frame(CROSS_TOP, 10), filled_login(USERNAME, PASSWORD)),
    ("fotc", in_frame(CROSS_TOP, 90), filled_login(code=CODE)),
)


@serial_live(reason="asserts login fill completes within 500 ms")
@engine_specific(
    Engine.FIREFOX_PATCHED,
    covered_by="tests.test_live_input_units.LiveForwardedTextTests",
)
class FirefoxLoginFillTests(FirefoxCase):
    shared_driver = True

    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(
            FixtureServer(pages={"/login": PAGE, "/frame": FRAME, "/outer": OUTER})
        )
        self.driver = await self.started()
        url = self.server.url.replace(FIXTURE_HOST, TOP_HOST)
        self.tab = (await self.driver.create_tab(f"{url}login")).tab_id
        await self.until(
            lambda seen: (
                {"top", "cross", "same", "nested"}
                <= {r["doc"] for r in seen if r["kind"] == "loaded"}
            )
        )

    def seen(self, start: int = 0) -> list[dict[str, object]]:
        reports = [
            cast("dict[str, object]", report)
            for report in self.server.reports[start:]
            if isinstance(report, dict)
        ]
        return sorted(
            reports,
            key=lambda r: (cast("str", r["doc"]), cast("int", r["sequence"])),
        )

    async def until(
        self, done: Callable[[list[dict[str, object]]], bool], start: int = 0
    ) -> list[dict[str, object]]:
        deadline = time.monotonic() + WAIT_SECONDS
        while not done(self.seen(start)):
            if time.monotonic() > deadline:
                self.fail(f"the page did not report in time: {self.seen(start)}")
            await asyncio.sleep(POLL_SECONDS)
        return self.seen(start)

    async def focus(self, point: Point, doc: str, target: str) -> int:
        start = len(self.server.reports)
        await self.driver.forward_input(self.tab, pointer_tap(point))
        await self.until(
            lambda seen: any(
                (r["doc"], r["kind"], r["target"]) == (doc, "focusin", target)
                for r in seen
            ),
            start,
        )
        await asyncio.sleep(SETTLE_SECONDS)
        return len(self.server.reports)

    async def test_a_fill_lands_in_the_focused_login_form_as_firefoxs_own_fill(
        self,
    ) -> None:
        for fill in FILLS:
            with self.subTest(fill=fill.name):
                start = await self.focus(fill.focus, fill.doc, fill.focused)
                begun = time.monotonic()
                await self.driver.forward_input(self.tab, fill.login)
                took = time.monotonic() - begun
                seen = await self.until(
                    lambda seen, fill=fill: (
                        sum(r["kind"] == "autofill" for r in seen) >= len(fill.values)
                    ),
                    start,
                )
                await asyncio.sleep(SETTLE_SECONDS)
                seen = [r for r in self.seen(start) if r["doc"] == fill.doc]
                self.assertLess(took, FILLED_WITHIN_SECONDS)
                self.assertEqual([], [r for r in seen if r["kind"] in KEY_EVENTS])
                fired = [r for r in seen if r["kind"] in FILL_EVENTS]
                self.assertEqual(
                    list(fill.events), [(r["kind"], r["target"]) for r in fired]
                )
                for event in fired:
                    self.assertTrue(event["trusted"])
                    if event["kind"] != "change":
                        self.assertEqual("insertReplacementText", event["inputType"])
                self.assertEqual(
                    [False],
                    list(
                        {r["cancelable"] for r in fired if r["kind"] == "beforeinput"}
                    ),
                )
                self.assertEqual(
                    fill.values,
                    {r["target"]: r["value"] for r in fired if r["kind"] == "input"},
                )
                self.assertEqual(
                    {target: True for target in fill.values},
                    {r["target"]: r["filled"] for r in seen if r["kind"] == "autofill"},
                )

    async def test_a_fill_after_focus_left_the_form_is_dropped_quietly(
        self,
    ) -> None:
        await self.focus(at(490), "top", "apass")
        start = len(self.server.reports)
        await self.driver.forward_input(self.tab, pointer_tap(BLANK))
        await self.until(
            lambda seen: any(r["kind"] == "mousedown" for r in seen), start
        )
        await asyncio.sleep(SETTLE_SECONDS)
        start = len(self.server.reports)
        await self.driver.forward_input(self.tab, filled_login(USERNAME, PASSWORD))
        await asyncio.sleep(0.5)
        self.assertEqual([], self.seen(start))

    async def test_the_focused_fields_login_role_comes_from_the_tabs_markup(
        self,
    ) -> None:
        for doc, point, target, role, paired in ROLES:
            with self.subTest(doc=doc, target=target):
                await self.focus(point, doc, target)
                field = await self.driver.focused_field(self.tab)
                self.assertEqual((role, paired), (field.login, field.paired))

    async def test_a_cross_site_frame_takes_no_fill_but_still_takes_typing_and_paste(
        self,
    ) -> None:
        for target, point, login in REFUSED:
            with self.subTest(target=target):
                start = await self.focus(point, "cross", target)
                await self.driver.forward_input(self.tab, login)
                await asyncio.sleep(SETTLE_SECONDS)
                self.assertEqual([], self.seen(start))
                await self.driver.forward_input(self.tab, text_entry(TYPED))
                await self.driver.forward_input(self.tab, pasted_text(PASTED))
                seen = await self.until(
                    lambda seen, target=target: (
                        [r["value"] for r in seen if r["kind"] == "input"][-1:]
                        == [TYPED + PASTED]
                    ),
                    start,
                )
                self.assertEqual(
                    {("cross", target)},
                    {(r["doc"], r["target"]) for r in seen if r["kind"] == "input"},
                )
                self.assertEqual(
                    [], [r for r in seen if r["kind"] == "autofill" and r["filled"]]
                )
