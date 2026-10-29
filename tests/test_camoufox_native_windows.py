from __future__ import annotations

import os
import threading
import time
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final, cast

from live_web.browser_processes import PsProcessTable
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import (
    SMOKE_ENV,
    CamoufoxLiveHarness,
    snapshot_ref,
)
from tests.macos_windows import OnScreenWindow, on_screen_windows

OPEN_AND_SAVE_PANEL_OWNER: Final = "Open and Save Panel Service"
WINDOW_POLL_SECONDS: Final = 0.05
LATE_WINDOW_SECONDS: Final = 1.5
PORTRAIT: Final = b"portrait bytes"

NATIVE_PAGE: Final = (
    "<html><head><title>Native pickers</title></head><body>"
    '<label>Portrait <input type="file" id="portrait"></label>'
    '<input type="file" id="cover" hidden>'
    '<button type="button" id="choose">Choose a cover</button>'
    '<button type="button" id="paste">Paste the code</button>'
    '<label>Accent <input type="color" id="accent"></label>'
    '<button type="button" id="ping">Ping</button>'
    '<p id="status">pickers ready</p><p id="pasting">no paste yet</p>'
    "<script>"
    "const status=document.getElementById('status');"
    "const pasting=document.getElementById('pasting');"
    "for(const id of ['portrait','cover']){"
    "document.getElementById(id).addEventListener('change',(event)=>{"
    "status.textContent='Chosen: '+event.target.files[0].name;});"
    "document.getElementById(id).addEventListener('cancel',()=>{"
    "status.textContent='chooser cancelled';});}"
    "document.getElementById('choose').addEventListener('click',()=>{"
    "document.getElementById('cover').click();});"
    "document.getElementById('paste').addEventListener('click',()=>{"
    "pasting.textContent='paste pending';"
    "navigator.clipboard.readText().then("
    "()=>{pasting.textContent='pasted';},"
    "(error)=>{pasting.textContent='paste refused: '+error.name;});});"
    "document.getElementById('accent').addEventListener('input',()=>{"
    "status.textContent='accent picked';});"
    "document.getElementById('ping').addEventListener('click',()=>{"
    "status.textContent='pinged '+Date.now();});"
    "</script></body></html>"
)


def browser_processes() -> frozenset[int]:
    records = PsProcessTable().snapshot()
    tree = {os.getpid()}
    grew = True
    while grew:
        grew = False
        for record in records:
            if record.parent_pid in tree and record.pid not in tree:
                tree.add(record.pid)
                grew = True
    tree.discard(os.getpid())
    return frozenset(tree)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox native window tests",
)
class CamoufoxNativeWindowTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def pickers(self) -> Iterator[tuple[str, str]]:
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        pages = self.root / "fixture-pages"
        (pages / "native.html").write_text(NATIVE_PAGE, encoding="utf-8")
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            session = self.session_name()
            tab = self.open_pickers(session)
            yield session, tab
            self.stop_browser(admin_path)

    def open_pickers(self, session: str) -> str:
        opened = self.session_result(session, "tab", "new", self.native_url)
        tab = str(opened["tab_id"])
        self.session_result(session, "wait", "--text", "pickers ready", "--tab", tab)
        return tab

    @property
    def native_url(self) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/native.html"

    @contextmanager
    def no_new_window(self) -> Iterator[None]:
        browser = browser_processes()
        self.assertTrue(browser, "the browser runs under the test process")
        before = {window.window_id for window in on_screen_windows()}
        appeared: list[OnScreenWindow] = []
        stopped = threading.Event()

        def watch() -> None:
            while not stopped.is_set():
                appeared.extend(
                    window
                    for window in on_screen_windows()
                    if window.window_id not in before
                    and (
                        window.pid in browser
                        or window.owner == OPEN_AND_SAVE_PANEL_OWNER
                    )
                    and window not in appeared
                )
                time.sleep(WINDOW_POLL_SECONDS)

        watcher = threading.Thread(target=watch, daemon=True)
        watcher.start()
        try:
            yield
            time.sleep(LATE_WINDOW_SECONDS)
        finally:
            stopped.set()
            watcher.join()
        self.assertEqual([], appeared)

    def ref(self, session: str, tab: str, needle: str) -> str:
        content = cast(
            "str",
            self.session_result(session, "snapshot", "-i", "--tab", tab)["content"],
        )
        return f"@{snapshot_ref(content, needle)}"

    def portrait_file(self) -> Path:
        path = self.root / "uploads" / "portrait.png"
        path.parent.mkdir(exist_ok=True)
        path.write_bytes(PORTRAIT)
        return path

    def assert_page_usable(self, session: str, tab: str) -> None:
        ping = self.ref(session, tab, 'button "Ping"')
        self.session_result(session, "click", ping, "--tab", tab)
        self.session_result(session, "wait", "--text", "pinged", "--tab", tab)

    def assert_paste_still_pending(self, session: str, tab: str) -> None:
        time.sleep(LATE_WINDOW_SECONDS)
        read = self.session_result(session, "read", "--tab", tab)
        self.assertIn("paste pending", cast("str", read["content"]))

    def test_a_file_input_click_opens_no_panel_and_upload_answers_it(self) -> None:
        with self.pickers() as (session, tab):
            portrait = self.ref(session, tab, "Portrait")

            with self.no_new_window():
                clicked = self.session_result(session, "click", portrait)

            self.assertEqual("unanswered", clicked["file_chooser"])
            self.assert_page_usable(session, tab)
            self.session_result(session, "upload", portrait, str(self.portrait_file()))
            self.session_result(session, "wait", "--text", "Chosen: portrait.png")

    def test_a_chooser_opened_from_script_opens_no_panel_and_upload_answers_it(
        self,
    ) -> None:
        with self.pickers() as (session, tab):
            choose = self.ref(session, tab, 'button "Choose a cover"')

            with self.no_new_window():
                clicked = self.cli(session, "click", choose)

            self.assertEqual(0, clicked.returncode, clicked.stdout + clicked.stderr)
            self.assertEqual(
                "file chooser opened with nothing chosen; give the control that "
                "opened it a file with live-web upload @REF FILE\n",
                clicked.stdout,
            )
            self.assert_page_usable(session, tab)
            uploaded = self.session_result(
                session, "upload", choose, str(self.portrait_file())
            )
            self.assertNotIn("file_chooser", uploaded)
            self.session_result(session, "wait", "--text", "Chosen: portrait.png")

    def test_a_clipboard_read_opens_no_popup_and_waits_like_an_unanswered_one(
        self,
    ) -> None:
        with self.pickers() as (session, first):
            paste = self.ref(session, first, 'button "Paste the code"')
            with self.no_new_window():
                self.session_result(session, "click", paste, "--tab", first)

            self.assert_paste_still_pending(session, first)
            self.assert_page_usable(session, first)
            self.assert_paste_still_pending(session, first)
            second = self.open_pickers(session)
            paste = self.ref(session, second, 'button "Paste the code"')
            with self.no_new_window():
                self.session_result(session, "click", paste, "--tab", second)
            self.session_result(
                session,
                "wait",
                "--text",
                "paste refused: NotAllowedError",
                "--tab",
                second,
            )
            self.session_result(session, "open", self.pages.index_url, "--tab", first)
            self.session_result(session, "click", paste, "--tab", second)
            self.assert_paste_still_pending(session, second)

    def test_a_colour_input_opens_no_picker_window(self) -> None:
        with self.pickers() as (session, tab):
            with self.no_new_window():
                self.session_result(
                    session, "click", self.ref(session, tab, "Accent"), "--tab", tab
                )

            self.assert_page_usable(session, tab)


if __name__ == "__main__":
    unittest.main()
