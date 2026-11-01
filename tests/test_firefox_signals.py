from __future__ import annotations

import importlib.resources
import json
import re
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Final

from live_web.driver import DriverPageLoad
from live_web.firefox_driver import (
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
)
from live_web.firefox_page import TOP_FRAME, _Malformed
from live_web.firefox_signals import (
    PAGE_LOAD_EVENT,
    PAGE_SIGNALS_SOURCE,
    FirefoxPageLoads,
    FirefoxPageSignals,
)
from live_web.page_classifier import (
    ABCK_COOKIE,
    ABCK_MARKERS,
    BODY_PREFIX_LIMIT,
    PROTECTION_COOKIE_PATTERNS,
    AbckState,
    PageSignals,
    abck_state,
)
from live_web.page_loads import MAX_PENDING_LOADS_PER_TAB

URL: Final = "http://127.0.0.1/challenge"
FRAME_URL: Final = "http://challenges.cloudflare.com.localhost/frame"
BODY: Final = ["Checking your browser", 21, 1, 2, "text/html"]
GLOB_CHARACTERS: Final = re.compile(r"[A-Za-z0-9_\-]+\*?")


class SignalPage(FirefoxPageSignals):
    def __init__(self, cookies: object, url: str = URL, body: object = BODY) -> None:
        self.cookies = cookies
        self.url = url
        self.body = body
        self.calls: list[tuple[str, Mapping[str, object]]] = []

    def _handle(self, tab_id: str) -> str:
        return f"handle-{tab_id}"

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        assert params is not None
        self.calls.append((method, params))
        if method == "describe_tab":
            return {"url": self.url, "title": ""}
        if method == "page_frames":
            return [
                {"frame": TOP_FRAME, "parent": None, "url": self.url},
                {"frame": 7, "parent": TOP_FRAME, "url": FRAME_URL},
            ]
        if method == "page_run":
            return {"value": ["Just a moment...", self.body]}
        assert method == "page_cookies"
        return self.cookies

    def methods(self) -> list[str]:
        return [method for method, _ in self.calls]


class CookieChannelTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_request_carries_only_the_tab_patterns_and_markers(self) -> None:
        page = SignalPage({"names": ["_abck"], "abck": "valid"})
        await page.read_current_page_signals("tab-1")
        [request] = [
            params for method, params in page.calls if method == "page_cookies"
        ]
        self.assertEqual(
            {
                "tab": "handle-tab-1",
                "patterns": list(PROTECTION_COOKIE_PATTERNS),
                "abck": {
                    "name": ABCK_COOKIE,
                    "markers": [
                        [marker, state.value] for marker, state in ABCK_MARKERS
                    ],
                },
            },
            request,
        )

    async def test_only_names_and_the_derived_abck_state_are_accepted(self) -> None:
        page = SignalPage(
            {"names": ["datadome", "_abck", "session"], "abck": "invalid"}
        )
        signals = await page.read_current_page_signals("tab-1")
        self.assertEqual(("_abck", "datadome"), signals.cookie_names)
        self.assertIs(AbckState.INVALID, signals.abck_state)

    async def test_a_reply_carrying_more_than_names_and_the_state_is_refused(
        self,
    ) -> None:
        for reply in (
            {"names": ["_abck"], "abck": "valid", "values": ["x~0~y"]},
            {"names": ["_abck"], "abck": "x~0~y"},
            {"names": [{"name": "_abck", "value": "x~0~y"}], "abck": "valid"},
            {"names": ["_abck"]},
            [["_abck", "x~0~y"]],
        ):
            with self.subTest(reply=reply), self.assertRaises(_Malformed):
                await SignalPage(reply).read_current_page_signals("tab-1")

    def test_the_markers_sent_to_the_parent_derive_what_abck_state_derives(
        self,
    ) -> None:
        for marker, state in ABCK_MARKERS:
            self.assertIs(state, abck_state(f"0~{marker}~1"))
        self.assertIs(AbckState.UNKNOWN, abck_state("0~2~1"))
        self.assertIs(AbckState.ABSENT, abck_state(None))

    def test_patterns_use_only_the_globs_the_parent_matches(self) -> None:
        for pattern in PROTECTION_COOKIE_PATTERNS:
            self.assertIsNotNone(GLOB_CHARACTERS.fullmatch(pattern), pattern)


class SignalReadTests(unittest.IsolatedAsyncioTestCase):
    async def test_title_body_frames_and_cookies_become_page_signals(self) -> None:
        page = SignalPage({"names": ["cf_clearance"], "abck": "absent"})
        signals = await page.read_page_signals("tab-1", DriverPageLoad(URL, 403))
        self.assertEqual(
            PageSignals(
                url=URL,
                title="Just a moment...",
                status=403,
                frame_urls=(URL, FRAME_URL),
                cookie_names=("cf_clearance",),
                abck_state=AbckState.ABSENT,
                body_prefix="Checking your browser",
                body_length=21,
                link_count=1,
                control_count=2,
                content_type="text/html",
            ),
            signals,
        )
        [run] = [params for method, params in page.calls if method == "page_run"]
        self.assertEqual(
            (TOP_FRAME, PAGE_SIGNALS_SOURCE, BODY_PREFIX_LIMIT, None),
            (run["frame"], run["source"], run["arg"], run["receiver"]),
        )

    async def test_the_current_read_carries_no_status(self) -> None:
        page = SignalPage({"names": [], "abck": "absent"})
        self.assertIsNone((await page.read_current_page_signals("tab-1")).status)

    async def test_a_tab_that_left_the_loaded_document_yields_only_the_status(
        self,
    ) -> None:
        page = SignalPage({"names": [], "abck": "absent"}, url=URL + "/next")
        signals = await page.read_page_signals("tab-1", DriverPageLoad(URL, 503))
        self.assertEqual((URL, 503, ""), (signals.url, signals.status, signals.title))
        self.assertEqual(["describe_tab"], page.methods())

    async def test_a_fragment_change_keeps_the_loaded_document(self) -> None:
        page = SignalPage({"names": [], "abck": "absent"}, url=URL + "#done")
        signals = await page.read_page_signals("tab-1", DriverPageLoad(URL, 200))
        self.assertEqual("Just a moment...", signals.title)

    async def test_a_malformed_page_read_fails_the_read(self) -> None:
        page = SignalPage(
            {"names": [], "abck": "absent"},
            body=["Checking your browser", "21", 1, 2, "text/html"],
        )
        with self.assertRaises(_Malformed):
            await page.read_current_page_signals("tab-1")


class PageLoadTests(unittest.TestCase):
    def test_loads_are_kept_per_tab_and_taken_once(self) -> None:
        loads = FirefoxPageLoads()
        loads.loaded("tab-1", {"url": URL, "status": 403})
        loads.loaded("tab-1", {"url": URL, "status": 200})
        loads.loaded("tab-2", {"url": "status", "status": "200"})
        self.assertEqual(("tab-1",), loads.tab_ids())
        self.assertEqual(
            (DriverPageLoad(URL, 403), DriverPageLoad(URL, 200)), loads.take("tab-1")
        )
        self.assertEqual((), loads.take("tab-1"))
        self.assertEqual((), loads.tab_ids())

    def test_a_tab_keeps_only_its_latest_loads(self) -> None:
        loads = FirefoxPageLoads()
        for status in range(MAX_PENDING_LOADS_PER_TAB + 2):
            loads.loaded("tab-1", {"url": URL, "status": status})
        taken = loads.take("tab-1")
        self.assertEqual(MAX_PENDING_LOADS_PER_TAB, len(taken))
        self.assertEqual(MAX_PENDING_LOADS_PER_TAB + 1, taken[-1].status)


class ExperimentManifestTests(unittest.TestCase):
    def test_every_api_loaded_at_startup_answers_the_startup_event(self) -> None:
        package = importlib.resources.files("live_web.firefox_experiment")
        manifest = json.loads(package.joinpath("manifest.json").read_text())
        for name, api in manifest["experiment_apis"].items():
            parent = api["parent"]
            if "startup" in parent.get("events", ()):
                script = package.joinpath(parent["script"]).read_text()
                self.assertRegex(script, r"\bonStartup\(", name)


class DriverPageLoadEventTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.driver = FirefoxDriver(
            FirefoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                build=FirefoxBuild.SIGNED,
                release=FirefoxRelease("153.6.0", "20261022211647"),
                profile_authority_path=root / "authority.json",
            )
        )
        self.driver._tabs["tab-1"] = "1"
        self.driver._handles["1"] = "tab-1"

    def test_a_page_load_event_reaches_its_tab(self) -> None:
        self.driver._on_event(
            {"name": PAGE_LOAD_EVENT, "tab": "1", "url": URL, "status": 403}
        )
        self.driver._on_event(
            {"name": PAGE_LOAD_EVENT, "tab": "9", "url": URL, "status": 200}
        )
        self.assertEqual(("tab-1",), self.driver.page_load_tab_ids())
        self.assertEqual(
            (DriverPageLoad(URL, 403),), self.driver.take_page_loads("tab-1")
        )

    def test_a_closed_tab_drops_its_loads(self) -> None:
        self.driver._on_event(
            {"name": PAGE_LOAD_EVENT, "tab": "1", "url": URL, "status": 200}
        )
        self.driver._on_event({"name": "tab_closed", "tab": "1"})
        self.assertEqual((), self.driver.page_load_tab_ids())


if __name__ == "__main__":
    unittest.main()
