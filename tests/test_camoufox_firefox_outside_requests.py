from __future__ import annotations

import re
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final, cast

from live_web.browser_processes import PsProcessTable
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness, snapshot_ref
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.live_engines import engine_specific
from tests.macos_windows import OnScreenWindow, on_screen_windows
from tests.test_camoufox_native_windows import (
    OPEN_AND_SAVE_PANEL_OWNER,
    browser_processes,
)

CAMOUFOX_GAP: Final = "#211 and #212"
LAUNCHD_PID: Final = 1
APPLICATION_EXECUTABLE: Final = re.compile(
    r"/(?:System/)?Applications/[^/]+\.app/Contents/MacOS/[^/]+"
)
WATCH_POLL_SECONDS: Final = 0.05
LATE_WINDOW_SECONDS: Final = 2.0
UNKNOWN_SCHEME: Final = "x-live-web-unknown"
PRINT_ANSWER_MIN_MS: Final = 1000
RECEIPT_NAME: Final = "receipt.txt"
RECEIPT: Final = "receipt 42\n"

OUTSIDE_PAGE: Final = (
    "<html><head><title>Outside requests</title></head><body>"
    '<p id="status">outside ready</p><p id="log">events: none</p>'
    '<a href="mailto:someone@example.invalid">Write to us</a> '
    f'<a href="{UNKNOWN_SCHEME}:open">Open the desktop app</a> '
    f'<a href="{RECEIPT_NAME}" download>Save receipt</a> '
    '<button type="button" id="print">Print receipt</button> '
    '<button type="button" id="ping">Ping</button> '
    '<label>Portrait <input type="file" id="portrait"></label> '
    '<button type="button" id="paste">Paste the code</button> '
    '<label>Accent <input type="color" id="accent"></label> '
    '<label>Day <input type="date" id="day"></label> '
    '<label>Size <select id="size"><option>Small</option>'
    "<option>Large</option></select></label>"
    "<script>"
    "const status=document.getElementById('status');"
    "const log=[];"
    "const note=(name)=>{log.push(name);"
    "document.getElementById('log').textContent='events: '+log.join(' ');};"
    "for(const name of ['pagehide','beforeunload','beforeprint','afterprint']){"
    "addEventListener(name,()=>note(name));}"
    "document.addEventListener('visibilitychange',"
    "()=>note('visibility-'+document.visibilityState));"
    "document.getElementById('print').addEventListener('click',()=>{"
    "const started=performance.now();window.print();note('print-returned');"
    "status.textContent='print returned after '"
    "+Math.round(performance.now()-started)+' ms';});"
    "document.getElementById('ping').addEventListener('click',()=>{"
    "status.textContent='pinged '+Date.now();});"
    "document.getElementById('accent').addEventListener('input',"
    "()=>note('accent-input'));"
    "document.getElementById('paste').addEventListener('click',()=>{"
    "navigator.clipboard.readText().then(()=>note('pasted'),"
    "(error)=>note('paste-refused'));});"
    "</script></body></html>"
)


def application_processes() -> dict[int, str]:
    return {
        record.pid: record.command
        for record in PsProcessTable().snapshot()
        if not record.defunct
        and record.parent_pid == LAUNCHD_PID
        and APPLICATION_EXECUTABLE.match(record.command)
    }


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_GAP)
class FirefoxOutsideRequestTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def outside(self, *private: str) -> Iterator[tuple[str, str]]:
        pages = self.root / "fixture-pages"
        (pages / "outside.html").write_text(OUTSIDE_PAGE, encoding="utf-8")
        (pages / RECEIPT_NAME).write_text(RECEIPT, encoding="utf-8")
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            url = self.pages.index_url.rsplit("/", 1)[0] + "/outside.html"
            opened = self.session_result(session, "tab", "new", *private, url)
            tab = str(opened["tab_id"])
            self.session_result(
                session, "wait", "--text", "outside ready", "--tab", tab
            )
            yield session, tab
            self.stop_browser()

    @contextmanager
    def nothing_outside_the_browser(self) -> Iterator[None]:
        browser = browser_processes()
        self.assertTrue(browser, "the browser runs under the test process")
        applications = application_processes()
        before = {window.window_id for window in on_screen_windows()}
        appeared: list[OnScreenWindow] = []
        started: dict[int, str] = {}
        stopped = threading.Event()

        def watch() -> None:
            while not stopped.is_set():
                launched = {
                    pid: command
                    for pid, command in application_processes().items()
                    if pid not in applications
                }
                started.update(launched)
                appeared.extend(
                    window
                    for window in on_screen_windows()
                    if window.window_id not in before
                    and (
                        window.pid in browser
                        or window.pid in started
                        or window.owner == OPEN_AND_SAVE_PANEL_OWNER
                    )
                    and window not in appeared
                )
                time.sleep(WATCH_POLL_SECONDS)

        watcher = threading.Thread(target=watch, daemon=True)
        watcher.start()
        try:
            yield
            time.sleep(LATE_WINDOW_SECONDS)
        finally:
            stopped.set()
            watcher.join()
        self.assertEqual(([], {}), (appeared, started))

    def ref(self, session: str, tab: str, needle: str) -> str:
        content = cast(
            "str",
            self.session_result(session, "snapshot", "-i", "--tab", tab)["content"],
        )
        return f"@{snapshot_ref(content, needle)}"

    def page_text(self, session: str, tab: str) -> str:
        return cast(
            "str", self.session_result(session, "read", "--tab", tab)["content"]
        )

    def assert_page_usable(self, session: str, tab: str) -> None:
        self.session_result(
            session, "click", self.ref(session, tab, 'button "Ping"'), "--tab", tab
        )
        self.session_result(session, "wait", "--text", "pinged", "--tab", tab)

    def test_a_mailto_link_opens_no_application_and_the_report_says_so(
        self,
    ) -> None:
        with self.outside() as (session, tab):
            write = self.ref(session, tab, 'link "Write to us"')
            url = self.session_result(session, "tab", "list")

            with self.nothing_outside_the_browser():
                clicked = self.session_result(session, "click", write, "--tab", tab)

            self.assertEqual(
                [{"scheme": "mailto", "opened": False}], clicked["external_apps"]
            )
            self.assertNotIn("navigated", clicked)
            self.assertEqual(url, self.session_result(session, "tab", "list"))
            self.assertIn("events: none", self.page_text(session, tab))
            self.assert_page_usable(session, tab)
            plain = self.cli(session, "click", write, "--tab", tab)
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertIn(
                "the page asked another application to open a mailto: link; "
                "live-web did not open it\n",
                plain.stdout,
            )

    def test_an_unknown_scheme_link_opens_no_application_and_the_report_says_so(
        self,
    ) -> None:
        with self.outside() as (session, tab):
            link = self.ref(session, tab, 'link "Open the desktop app"')

            with self.nothing_outside_the_browser():
                clicked = self.session_result(session, "click", link, "--tab", tab)

            self.assertEqual(
                [{"scheme": UNKNOWN_SCHEME, "opened": False}], clicked["external_apps"]
            )
            self.assertNotIn("navigated", clicked)
            self.assertIn("events: beforeunload\n", self.page_text(session, tab))
            self.assert_page_usable(session, tab)

    def test_print_returns_reports_and_leaves_the_tab_usable(self) -> None:
        with self.outside() as (session, tab):
            receipt = self.ref(session, tab, 'button "Print receipt"')

            with self.nothing_outside_the_browser():
                clicked = self.session_result(session, "click", receipt, "--tab", tab)

            self.assertEqual("cancelled", clicked["print"])
            self.session_result(
                session, "wait", "--text", "print returned after", "--tab", tab
            )
            text = self.page_text(session, tab)
            self.assertIn("events: beforeprint afterprint print-returned", text)
            waited = int(text.split("print returned after ", 1)[1].split(" ms", 1)[0])
            self.assertGreaterEqual(waited, PRINT_ANSWER_MIN_MS)
            self.assert_page_usable(session, tab)
            plain = self.cli(session, "click", receipt, "--tab", tab)
            self.assertEqual(0, plain.returncode, plain.stderr)
            self.assertIn(
                "the page asked to print; live-web closed the print preview "
                "without printing\n",
                plain.stdout,
            )

    def test_a_private_tab_refuses_apps_cancels_prints_and_stores_downloads(
        self,
    ) -> None:
        with self.outside("--private") as (session, tab):
            write = self.ref(session, tab, 'link "Write to us"')
            receipt = self.ref(session, tab, 'button "Print receipt"')
            save = self.ref(session, tab, 'link "Save receipt"')

            with self.nothing_outside_the_browser():
                wrote = self.session_result(session, "click", write, "--tab", tab)
                printed = self.session_result(session, "click", receipt, "--tab", tab)
                saved = self.session_result(session, "click", save, "--tab", tab)

            self.assertEqual(
                [{"scheme": "mailto", "opened": False}], wrote["external_apps"]
            )
            self.assertEqual("cancelled", printed["print"])
            downloads = cast("list[dict[str, object]]", saved["downloads"])
            self.assertEqual(
                [(RECEIPT_NAME, len(RECEIPT))],
                [(item["name"], item["size"]) for item in downloads],
            )
            self.assertEqual(
                RECEIPT,
                Path(cast("str", downloads[0]["path"])).read_text(encoding="utf-8"),
            )
            self.assert_page_usable(session, tab)

    def test_no_page_trigger_puts_a_window_on_screen_or_starts_an_application(
        self,
    ) -> None:
        with self.outside() as (session, tab):
            triggers = [
                self.ref(session, tab, needle)
                for needle in (
                    "Portrait",
                    'button "Paste the code"',
                    "Accent",
                    "Day",
                    "Size",
                    'link "Write to us"',
                    'link "Open the desktop app"',
                    'button "Print receipt"',
                )
            ]

            with self.nothing_outside_the_browser():
                for trigger in triggers:
                    self.session_result(session, "click", trigger, "--tab", tab)

            self.session_result(
                session, "wait", "--text", "print returned after", "--tab", tab
            )
            self.assertIn(
                "events: beforeunload beforeprint afterprint print-returned\n",
                self.page_text(session, tab),
            )
            self.assert_page_usable(session, tab)


if __name__ == "__main__":
    unittest.main()
