from __future__ import annotations

import asyncio
import base64
import os
import sys
import tempfile
import threading
from collections.abc import Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, cast

from betake.driver import LoadState
from betake.firefox_driver import FirefoxBuild, FirefoxDriver
from betake.firefox_page import FirefoxTarget
from betake.observation import (
    ObservationFrame,
    ObservationNode,
    ObservationPage,
)
from tests.firefox_page_replay import (
    OPERATIONS,
    PAGE_RUN,
    Arguments,
    ScriptedPage,
    recorded_call,
    render_cases,
    target_token,
    with_outcome,
)
from tests.firefox_page_vectors import RECORDED_ROOT
from tests.live_engines import BrowsingSettings, firefox_config, release_tree_acls
from tests.paper_site import PLATE_TEXTS, pdf_document

BROWSER_DIR_ENV: Final = "BETAKE_FIREFOX_PATCHED_BROWSER_DIR"
PORT: Final = 47631
ORIGIN: Final = f"http://127.0.0.1:{PORT}"
OTHER_ORIGIN: Final = f"http://localhost:{PORT}"
SETTLE_QUIET_MS: Final = 300
SETTLE_TIMEOUT_MS: Final = 10_000
PDF_TIMEOUT_MS: Final = 30_000
IMAGE_STUB: Final = base64.b64encode(b"png").decode()
RECORDED_METHODS: Final = frozenset(
    {
        PAGE_RUN,
        "page_frames",
        "describe_tab",
        "page_image",
        "page_cookies",
        "viewer_text",
        "viewer_view",
        "document_shown",
        "document_described",
        "media_received",
    }
)
PICTURE: Final = (
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='80' "
    "height='40'%3E%3Crect width='80' height='40' fill='teal'/%3E%3C/svg%3E"
)

FORM_PAGE: Final = f"""<!doctype html><html lang="en"><title>Order form</title>
<style>body {{ font: 16px sans-serif; margin: 20px; }}</style>
<h1>Order a survey</h1>
<p>Fill the form and <a href="/table">see the plates</a>.</p>
<img src="{PICTURE}" alt="Estuary map" width="80" height="40">
<form action="/form">
<label>Name <input name="name" value="Ada"></label>
<label>Email <input type="email" name="email" placeholder="you@example.test"></label>
<label><input type="checkbox" name="gift" checked> Gift wrap</label>
<fieldset><legend>Size</legend>
<label><input type="radio" name="size" value="s"> Small</label>
<label><input type="radio" name="size" value="l" checked> Large</label>
</fieldset>
<label>Paper <select name="paper"><option>Matte</option><option selected>Gloss</option>
</select></label>
<label>Notes <textarea name="notes">Leave at the door</textarea></label>
<button type="submit">Send order</button>
<button type="button" disabled>Save draft</button>
</form></html>"""

INNER_PAGE: Final = """<!doctype html><html lang="en"><title>Inner</title>
<style>body { font: 14px sans-serif; margin: 8px; }</style>
<p>Inner note</p><button>Inner action</button>
<label>Inner field <input value="inside"></label></html>"""

NESTING_PAGE: Final = """<!doctype html><html lang="en"><title>Nesting</title>
<style>body { font: 14px sans-serif; margin: 8px; }</style>
<p>Middle note</p>
<iframe src="/inner" title="Innermost" width="260" height="90"></iframe></html>"""

FRAMES_PAGE: Final = f"""<!doctype html><html lang="en"><title>Frames</title>
<style>body {{ font: 16px sans-serif; margin: 20px; }} iframe {{ display: block;
margin: 10px 0; border: 1px solid gray; }}</style>
<h1>Framed plates</h1>
<button>Outer action</button>
<iframe src="/inner" title="Same origin" width="300" height="100"></iframe>
<iframe src="{OTHER_ORIGIN}/nesting" title="Other origin" width="320" height="180">
</iframe>
<p>After the frames</p></html>"""

SHADOW_PAGE: Final = """<!doctype html><html lang="en"><title>Shadow roots</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Widgets</h1>
<open-card><span>Slotted text</span><a href="/form" slot="more">Slotted link</a>
</open-card>
<closed-card></closed-card>
<script>
customElements.define("open-card", class extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    root.innerHTML = "<section><h2>Open card</h2><slot></slot>"
      + "<button>Open action</button><slot name='more'></slot>"
      + "<label>Open field <input value='in shadow'></label></section>";
  }
});
customElements.define("closed-card", class extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: "closed" });
    root.innerHTML = "<section><h2>Closed card</h2>"
      + "<button>Closed action</button></section>";
  }
});
</script></html>"""

DIALOG_PAGE: Final = """<!doctype html><html lang="en"><title>Dialog</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Behind the dialog</h1>
<button id="behind">Behind action</button>
<a href="/form">Behind link</a>
<dialog id="ask" aria-label="Confirm order"><p>Send the order now?</p>
<form method="dialog"><button value="yes">Confirm</button>
<button value="no">Cancel</button></form></dialog>
<script>document.getElementById("ask").showModal();</script></html>"""

TABLE_PAGE: Final = """<!doctype html><html lang="en"><title>Plates</title>
<style>body { font: 16px sans-serif; margin: 20px; } td, th { padding: 4px 12px; }
</style>
<h1>Plates</h1>
<table><caption>Survey plates</caption>
<thead><tr><th>Plate</th><th>Region</th><th>Action</th></tr></thead>
<tbody>
<tr><td>One</td><td>Northern delta</td><td><button>Open</button></td></tr>
<tr><td>Two</td><td>Southern marsh</td><td><button>Open</button></td></tr>
<tr><td>Three</td><td><a href="/form">Tidal flats</a></td>
<td><button>Open</button></td></tr>
</tbody></table>
<div style="height: 1600px"></div>
<p id="deep">Below the fold <button>Deep action</button></p></html>"""

PAGES: Final[Mapping[str, tuple[str, bytes]]] = {
    "/form": ("text/html; charset=utf-8", FORM_PAGE.encode()),
    "/inner": ("text/html; charset=utf-8", INNER_PAGE.encode()),
    "/nesting": ("text/html; charset=utf-8", NESTING_PAGE.encode()),
    "/frames": ("text/html; charset=utf-8", FRAMES_PAGE.encode()),
    "/shadow": ("text/html; charset=utf-8", SHADOW_PAGE.encode()),
    "/dialog": ("text/html; charset=utf-8", DIALOG_PAGE.encode()),
    "/table": ("text/html; charset=utf-8", TABLE_PAGE.encode()),
    "/plates.pdf": ("application/pdf", pdf_document(*PLATE_TEXTS)),
}


class Site:
    def __init__(self) -> None:
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                found = PAGES.get(self.path.split("?", 1)[0])
                if found is None:
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                kind, body = found
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


def _stubbed(method: str, reply: object) -> object:
    if method == "page_image" and isinstance(reply, dict) and "png" in reply:
        return {**cast("dict[str, object]", reply), "png": IMAGE_STUB}
    return reply


class Recorder:
    def __init__(self, driver: FirefoxDriver) -> None:
        self.driver = driver
        self.cases: list[dict[str, object]] = []
        self._calls: list[dict[str, object]] | None = None
        self._revealing = 0
        call, reveal = driver._call, driver._reveal

        async def recording_call(
            method: str, params: Mapping[str, object] | None = None
        ) -> object:
            reply = await call(method, params)
            if (
                self._calls is not None
                and not self._revealing
                and method in RECORDED_METHODS
            ):
                self._calls.append(
                    recorded_call(method, params or {}, _stubbed(method, reply))
                )
            return reply

        async def quiet_reveal(tab_id: str, target: FirefoxTarget) -> None:
            self._revealing += 1
            try:
                await reveal(tab_id, target)
            finally:
                self._revealing -= 1

        driver._call = recording_call  # type: ignore[method-assign]
        driver._reveal = quiet_reveal  # type: ignore[method-assign]

    async def record(
        self, tab_id: str, name: str, operation: str, arguments: Arguments
    ) -> object:
        self._calls = []
        value: object = None
        try:
            value = await OPERATIONS[operation](
                cast("ScriptedPage", self.driver),
                tab_id,
                arguments,
            )
        except Exception:  # noqa: BLE001, S110
            pass
        finally:
            calls, self._calls = self._calls, None
        self.cases.append(
            {
                "name": name,
                "operation": operation,
                "tab": self.driver._handle(tab_id),
                "arguments": dict(arguments),
                "calls": calls,
            }
        )
        return value


def targets(page: ObservationPage) -> dict[tuple[str, str | None], list[str]]:
    found: dict[tuple[str, str | None], list[str]] = {}
    pending: list[ObservationNode | ObservationFrame] = list(
        reversed(page.document.parts)
    )
    while pending:
        part = pending.pop()
        if isinstance(part, ObservationFrame):
            if isinstance(part.target, FirefoxTarget):
                found.setdefault(("iframe", None), []).append(target_token(part.target))
            if part.document is not None:
                pending.extend(reversed(part.document.parts))
            continue
        if isinstance(part.target, FirefoxTarget):
            found.setdefault((part.role, part.name), []).append(
                target_token(part.target)
            )
        pending.extend(reversed(part.children))
    return found


def chosen(
    found: Mapping[tuple[str, str | None], list[str]], *keys: tuple[str, str | None]
) -> list[str]:
    return [token for key in keys for token in found[key]]


async def opened(driver: FirefoxDriver, path: str) -> str:
    tab = await driver.create_tab()
    await driver.navigate(
        tab.tab_id, ORIGIN + path, wait_until=LoadState.DOM_CONTENT_LOADED
    )
    await driver.settle(
        tab.tab_id, quiet_ms=SETTLE_QUIET_MS, timeout_ms=SETTLE_TIMEOUT_MS
    )
    return tab.tab_id


async def page_reads(
    recorder: Recorder,
    tab_id: str,
    page: str,
    marks: list[str],
    media: list[str],
) -> None:
    async def record(name: str, operation: str, arguments: Arguments) -> object:
        return await recorder.record(tab_id, f"{page}/{name}", operation, arguments)

    await record(
        "read",
        "read_rendered_text",
        {"target": None, "controls": marks, "media": media},
    )
    await record("geometry", "geometry", {"targets": marks, "shown": False})
    await record(
        "geometry_shown", "geometry", {"targets": [*marks, *media], "shown": True}
    )
    await record("rows", "row_texts", {"targets": marks})
    await record(
        "same", "same_elements", {"known": marks, "found": list(reversed(marks))}
    )
    await record("inertness", "inertness", {"dialogs": []})
    await record("consent", "consent_handler_busy", {})
    await record(
        "look",
        "capture_view",
        {"target": None, "marks": marks, "media": media, "region": None},
    )
    await record(
        "look_region",
        "capture_view",
        {
            "target": None,
            "marks": marks,
            "media": media,
            "region": {"x": 10.5, "y": 30.0, "width": 320.0, "height": 180.0},
        },
    )
    await record(
        "pixels",
        "capture_pixels",
        {"box": {"x": 20.5, "y": 20.0, "width": 8.0, "height": 6.0}},
    )
    await record("shown_document", "shown_document", {})
    await record("shown_file", "shown_file", {})
    await record("signals", "read_current_page_signals", {})


async def record_form(recorder: Recorder) -> None:
    tab_id = await opened(recorder.driver, "/form")
    page = "form"

    async def record(name: str, operation: str, arguments: Arguments) -> object:
        return await recorder.record(tab_id, f"{page}/{name}", operation, arguments)

    captured = cast(
        "ObservationPage", await record("capture", "capture", {"target": None})
    )
    found = targets(captured)
    name, email, send = (
        found[("textbox", "Name")][0],
        found[("textbox", "Email")][0],
        found[("button", "Send order")][0],
    )
    link = found[("link", "see the plates")][0]
    picture = found[("img", "Estuary map")][0]
    marks = chosen(
        found,
        ("textbox", "Name"),
        ("textbox", "Email"),
        ("checkbox", "Gift wrap"),
        ("radio", "Large"),
        ("combobox", "Paper"),
        ("textbox", "Notes"),
        ("button", "Send order"),
        ("link", "see the plates"),
    )
    await record(
        "capture_form",
        "capture",
        {"target": found[("form", None)][0] if ("form", None) in found else send},
    )
    for kind, query, wanted in (
        ("role", "button", None),
        ("role", "textbox", "name"),
        ("role", "button", "send"),
        ("label", "Email", None),
        ("label", "Gift wrap", None),
        ("text", "survey", None),
        ("text", "Gloss", None),
    ):
        await record(
            f"find_{kind}_{query.replace(' ', '_')}_{wanted}",
            "find",
            {"kind": kind, "query": query, "name": wanted, "limit": None},
        )
    await record(
        "find_limited",
        "find",
        {"kind": "role", "query": "radio", "name": None, "limit": 1},
    )
    await record("resolve_url", "resolve_url", {"target": link})
    await record("resolve_url_of_a_button", "resolve_url", {"target": send})
    for kind, target, attribute in (
        ("text", send, None),
        ("text", name, None),
        ("value", name, None),
        ("value", email, None),
        ("value", link, None),
        ("attribute", link, "href"),
        ("attribute", email, "placeholder"),
        ("attribute", email, "missing"),
    ):
        await record(
            f"inspect_{kind}_{len(recorder.cases)}",
            "inspect_element",
            {"target": target, "kind": kind, "attribute_name": attribute},
        )
    await record(
        "read_element",
        "read_rendered_text",
        {"target": send, "controls": marks, "media": []},
    )
    await record(
        "look_element",
        "capture_view",
        {"target": name, "marks": marks, "media": [picture], "region": None},
    )
    await page_reads(recorder, tab_id, page, marks, [picture])
    await record(
        "signals_of_its_load",
        "read_page_signals",
        {"load": {"url": ORIGIN + "/form", "status": 200}},
    )
    await record(
        "signals_of_another_load",
        "read_page_signals",
        {"load": {"url": ORIGIN + "/table", "status": 404}},
    )
    await recorder.driver.close_tab(tab_id)


async def record_page(
    recorder: Recorder,
    page: str,
    marked: tuple[tuple[str, str | None], ...],
    finds: tuple[tuple[str, str, str | None], ...],
) -> dict[tuple[str, str | None], list[str]]:
    tab_id = await opened(recorder.driver, f"/{page}")
    captured = cast(
        "ObservationPage",
        await recorder.record(tab_id, f"{page}/capture", "capture", {"target": None}),
    )
    found = targets(captured)
    marks = chosen(found, *marked)
    for kind, query, wanted in finds:
        await recorder.record(
            tab_id,
            f"{page}/find_{kind}_{query.replace(' ', '_')}_{wanted}",
            "find",
            {"kind": kind, "query": query, "name": wanted, "limit": None},
        )
    await recorder.record(
        tab_id, f"{page}/capture_first_mark", "capture", {"target": marks[0]}
    )
    await recorder.record(
        tab_id,
        f"{page}/look_last_mark",
        "capture_view",
        {"target": marks[-1], "marks": marks, "media": [], "region": None},
    )
    await recorder.record(
        tab_id,
        f"{page}/read_last_mark",
        "read_rendered_text",
        {"target": marks[-1], "controls": marks, "media": []},
    )
    await page_reads(recorder, tab_id, page, marks, [])
    if page == "dialog":
        dialog = found[("dialog", "Confirm order")][0]
        await recorder.record(
            tab_id, "dialog/covers", "inertness", {"dialogs": [dialog]}
        )
        await recorder.record(
            tab_id,
            "dialog/behind",
            "behind_dialog",
            {"dialog": dialog, "targets": marks},
        )
    await recorder.driver.close_tab(tab_id)
    return found


async def record_pdf(recorder: Recorder) -> None:
    driver = recorder.driver
    tab = await driver.create_tab()
    tab_id = tab.tab_id
    await driver.navigate(
        tab_id, ORIGIN + "/plates.pdf", wait_until=LoadState.DOM_CONTENT_LOADED
    )
    await driver.wait_for_text(tab_id, PLATE_TEXTS[-1], timeout_ms=PDF_TIMEOUT_MS)

    async def record(name: str, operation: str, arguments: Arguments) -> object:
        return await recorder.record(tab_id, f"pdf/{name}", operation, arguments)

    await record("capture", "capture", {"target": None})
    await record(
        "find", "find", {"kind": "text", "query": "Atlas", "name": None, "limit": None}
    )
    await record(
        "read", "read_rendered_text", {"target": None, "controls": [], "media": []}
    )
    await record(
        "look",
        "capture_view",
        {"target": None, "marks": [], "media": [], "region": None},
    )
    await record(
        "look_region",
        "capture_view",
        {
            "target": None,
            "marks": [],
            "media": [],
            "region": {"x": 40.0, "y": 60.5, "width": 200.0, "height": 120.0},
        },
    )
    await record("geometry", "geometry", {"targets": [], "shown": False})
    await record("inertness", "inertness", {"dialogs": []})
    await record("consent", "consent_handler_busy", {})
    await record(
        "pixels",
        "capture_pixels",
        {"box": {"x": 20.0, "y": 20.0, "width": 8.0, "height": 6.0}},
    )
    await record("shown_document", "shown_document", {})
    await record("shown_file", "shown_file", {})
    await record("received_media", "received_media", {"url": ORIGIN + "/plates.pdf"})
    await record("signals", "read_current_page_signals", {})
    await driver.close_tab(tab_id)


def written(recorder: Recorder) -> list[Path]:
    RECORDED_ROOT.mkdir(parents=True, exist_ok=True)
    by_page: dict[str, list[dict[str, object]]] = {}
    for case in recorder.cases:
        by_page.setdefault(cast("str", case["name"]).split("/", 1)[0], []).append(case)
    paths: list[Path] = []
    for page, cases in by_page.items():
        path = RECORDED_ROOT / f"{page}.json"
        path.write_text(
            render_cases([with_outcome(case) for case in cases]), encoding="utf-8"
        )
        paths.append(path)
    return paths


async def recorded(root: Path) -> Recorder:
    config = firefox_config(
        FirefoxBuild.PATCHED,
        Path(os.environ[BROWSER_DIR_ENV]),
        BrowsingSettings(
            profile_dir=root / "profile",
            profile_authority_path=root / "profile-authority.json",
            ignore_https_errors=False,
            disable_addons=True,
            idle_stop_seconds=0,
        ),
    )
    driver = FirefoxDriver(config)
    await driver.start()
    try:
        recorder = Recorder(driver)
        await record_form(recorder)
        await record_page(
            recorder,
            "frames",
            (
                ("button", "Outer action"),
                ("button", "Inner action"),
                ("textbox", "Inner field"),
            ),
            (
                ("role", "button", None),
                ("text", "note", None),
                ("label", "Inner field", None),
            ),
        )
        await record_page(
            recorder,
            "shadow",
            (
                ("button", "Open action"),
                ("link", "Slotted link"),
                ("textbox", "Open field"),
            ),
            (
                ("role", "button", None),
                ("text", "Slotted", None),
                ("role", "heading", "open card"),
            ),
        )
        await record_page(
            recorder,
            "dialog",
            (
                ("button", "Confirm"),
                ("button", "Cancel"),
                ("button", "Behind action"),
                ("link", "Behind link"),
            ),
            (
                ("role", "dialog", None),
                ("role", "button", "behind action"),
                ("text", "order", None),
            ),
        )
        await record_page(
            recorder,
            "table",
            (("button", "Open"), ("link", "Tidal flats"), ("button", "Deep action")),
            (
                ("role", "row", None),
                ("text", "marsh", None),
                ("role", "columnheader", "region"),
            ),
        )
        await record_pdf(recorder)
    finally:
        await driver.stop()
    return recorder


def main() -> None:
    site = Site()
    try:
        with tempfile.TemporaryDirectory(prefix="betake-page-record-") as directory:
            root = Path(directory)
            try:
                recorder = asyncio.run(recorded(root))
            finally:
                release_tree_acls(root)
    finally:
        site.close()
    for path in written(recorder):
        sys.stdout.write(f"wrote {path}\n")


if __name__ == "__main__":
    main()
