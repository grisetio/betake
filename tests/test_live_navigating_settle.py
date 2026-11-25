from __future__ import annotations

import time
import unittest
from typing import Final, cast

from betake.registry import CHANGE_REPORT_LIMITS
from tests.broker_test_support import RunningBroker
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import LiveHarness, snapshot_ref

REPLY_SECONDS: Final = CHANGE_REPORT_LIMITS.settle_ms / 1000
SHOWN: Final = (
    '<p id="shown">loading</p><p id="globals">globals unchecked</p>'
    '<button type="button" id="check">Check globals</button>'
    "<script>"
    "const known=new Set(Object.getOwnPropertyNames(window));"
    "addEventListener('pageshow',(event)=>{"
    "document.getElementById('shown').textContent="
    "event.persisted?'shown from cache':'shown fresh';});"
    "document.getElementById('check').addEventListener('click',()=>{"
    "const added=Object.getOwnPropertyNames(window).filter((name)=>!known.has(name));"
    "document.getElementById('globals').textContent="
    "added.length?'globals added '+added.join(' '):'no globals added';});"
    "</script>"
)
DOCS: Final = (
    "<html><head><title>Docs</title></head><body><h1>Docs</h1>"
    '<a href="./">Home</a> <a href="other.html">Other</a>' + SHOWN + "</body></html>"
)
OTHER: Final = (
    "<html><head><title>Other</title></head><body><h1>Other</h1>"
    '<a href="./">Docs</a>' + SHOWN + "</body></html>"
)


class NavigatingSettleCase(LiveHarness):
    def setUp(self) -> None:
        super().setUp()
        docs = self.root / "fixture-pages" / "docs"
        docs.mkdir()
        (docs / "index.html").write_text(DOCS, encoding="utf-8")
        (docs / "other.html").write_text(OTHER, encoding="utf-8")
        self.docs_url = self.pages.index_url.rsplit("/", 1)[0] + "/docs/"
        self.other_url = self.docs_url + "other.html"

    def open_docs(self) -> str:
        self.start_browser()
        session = self.session_name()
        self.session_result(session, "tab", "new", self.docs_url)
        self.session_result(session, "wait", "--text", "shown fresh")
        return session

    def link(self, session: str, name: str) -> str:
        content = cast("str", self.session_result(session, "snapshot", "-i")["content"])
        return f"@{snapshot_ref(content, f'link "{name}"')}"

    def timed(self, session: str, *arguments: str) -> tuple[dict[str, object], float]:
        started = time.monotonic()
        result = self.session_result(session, *arguments)
        return result, time.monotonic() - started


@serial_live(
    reason="asserts settle replies finish within CHANGE_REPORT_LIMITS.settle_ms"
)
@engine_neutral
class LiveNavigatingSettleTests(NavigatingSettleCase, unittest.TestCase):
    def test_a_link_to_the_same_url_reports_the_reload_before_the_settle_budget(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_docs()

            for attempt in range(3):
                with self.subTest(attempt=attempt):
                    result, elapsed = self.timed(
                        session, "click", self.link(session, "Home")
                    )

                    self.assertEqual(
                        {
                            "changed": True,
                            "navigated": {"url": self.docs_url, "title": "Docs"},
                        },
                        result,
                    )
                    self.assertLess(elapsed, REPLY_SECONDS)
            self.stop_browser()

    def test_a_link_to_another_document_reports_it_before_the_settle_budget(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_docs()

            for attempt in range(3):
                with self.subTest(attempt=attempt):
                    self.session_result(session, "open", self.docs_url)
                    result, elapsed = self.timed(
                        session, "click", self.link(session, "Other")
                    )

                    self.assertEqual(
                        {
                            "changed": True,
                            "navigated": {"url": self.other_url, "title": "Other"},
                        },
                        result,
                    )
                    self.assertLess(elapsed, REPLY_SECONDS)
            self.stop_browser()

    def test_settling_after_clicks_adds_no_page_globals(self) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_docs()
            self.session_result(session, "click", self.link(session, "Home"))
            content = self.session_result(session, "snapshot", "-i")["content"]
            check = snapshot_ref(cast("str", content), 'button "Check globals"')

            self.session_result(session, "click", f"@{check}")

            self.session_result(session, "wait", "--text", "no globals added")
            self.stop_browser()


@serial_live(
    reason="asserts settle replies finish within CHANGE_REPORT_LIMITS.settle_ms"
)
@engine_neutral
class FirefoxCachedHistoryTests(NavigatingSettleCase, unittest.TestCase):
    def test_history_moves_into_cached_pages_keep_them_cacheable_and_reply_promptly(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
            session = self.open_docs()
            self.session_result(session, "click", self.link(session, "Other"))
            self.session_result(session, "wait", "--text", "shown fresh")

            for step, url in (("back", self.docs_url), ("forward", self.other_url)):
                with self.subTest(step=step):
                    _, elapsed = self.timed(session, step)

                    self.assertLess(elapsed, REPLY_SECONDS)
                    self.assertEqual(
                        url, self.session_result(session, "get", "url")["url"]
                    )
                    self.session_result(session, "wait", "--text", "shown from cache")
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
