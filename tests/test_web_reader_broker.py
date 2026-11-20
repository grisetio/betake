from __future__ import annotations

import asyncio
import itertools
import shlex
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from typing import cast
from unittest.mock import patch
from urllib.parse import quote

from betake import web_reader
from betake.broker import Broker
from betake.cli import parse_command
from betake.driver import (
    DriverPageLoad,
    DriverRenderedText,
    DriverTab,
    DriverTextChunk,
    LoadState,
)
from betake.journal import SQLiteJournal
from betake.page_classifier import AbckState, PageSignals
from betake.page_text import PageText
from betake.protocol import ProtocolError
from betake.read_refs import MAIN_TEXT_PROBE_MS
from betake.reference import page_text_notice
from betake.registry import (
    FETCH_LIMITS,
    MAIN_TEXT_WAIT_MS,
    SEARCH_ENGINES,
    SEARCH_LIMITS,
)
from betake.shown_documents import ViewerShown
from tests.broker_client import (
    open_command_request,
    receive_message,
    run_cli,
)
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    main_text_waits,
)

SESSION = "reader-session"
ENGINE_HOSTS = ("ddg.test", "bing.test")
ENGINES = tuple(
    replace(
        engine,
        host=host,
        url_template=f"https://{host}/search?q={{query}}",
    )
    for engine, host in zip(SEARCH_ENGINES, ENGINE_HOSTS, strict=True)
)
WAIT_SECONDS = 0.3


def signals(url: str, title: str) -> PageSignals:
    return PageSignals(url, title, 200, (), (), AbckState.ABSENT, "body", 4)


def error_of_page(page: dict[str, object]) -> dict[str, str]:
    return cast("dict[str, str]", page["error"])


def raw_result(host: str, path: str, title: str) -> dict[str, str]:
    return {"href": f"https://{host}/{path}", "title": title, "snippet": f"{title}."}


def article(
    text: str, title: str = "Article", coverage: float = 1.0
) -> dict[str, object]:
    return {"title": title, "text": text, "coverage": coverage}


class ReaderDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.current_signals = self.scripted_signals
        self.script_results = self.run_script
        self.engine_results: dict[str, list[dict[str, str]]] = {}
        self.articles: dict[str, dict[str, object] | None] = {}
        self.titles: dict[str, str] = {}
        self.delays: dict[str, float] = {}
        self.broken_hosts: set[str] = set()
        self.challenged_hosts: set[str] = set()
        self.popup_on_navigation = False
        self.script_failures: dict[str, int] = {}
        self.blocked_hosts: set[str] = set()
        self.page_signals = self.loaded_signals
        self.active = 0
        self.peak = 0
        self.rendered_text = DriverRenderedText((DriverTextChunk("fallback body\n"),))
        self.viewer_urls: set[str] = set()

    async def scripted_signals(self, tab_id: str) -> PageSignals:
        url = self.tabs[tab_id].url
        host = url.split("/")[2]
        if host in self.challenged_hosts:
            return signals(url, "Just a moment...")
        return signals(url, "Home")

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        self.active += 1
        self.peak = max(self.peak, self.active)
        if self.popup_on_navigation:
            await self.emit_page(tab_id)
        try:
            await asyncio.sleep(self.delays.get(url, 0.0))
        finally:
            self.active -= 1
        if url.split("/")[2] in self.broken_hosts:
            raise ProtocolError("navigation_failed", "navigation failed: failed")
        tab = DriverTab(tab_id, url, "")
        self.tabs[tab_id] = tab
        if url.split("/")[2] in self.blocked_hosts:
            self.queue_page_load(tab_id, url, 403)
        return tab

    async def loaded_signals(self, load: DriverPageLoad) -> PageSignals:
        if load.url.split("/")[2] in self.blocked_hosts:
            return PageSignals(
                load.url,
                "Attention Required",
                403,
                (),
                (),
                AbckState.ABSENT,
                "Sorry, you have been blocked. Error 1020",
                4,
            )
        return signals(load.url, "Home")

    async def get_title(self, tab_id: str) -> str:
        return self.titles.get(self.tabs[tab_id].url, "")

    async def run_script(
        self, tab_id: str, script: str, argument: object | None
    ) -> object:
        url = self.tabs[tab_id].url
        if url in self.viewer_urls:
            raise ViewerShown
        if isinstance(argument, dict) and "resultSelector" in argument:
            host = url.split("/")[2]
            if self.script_failures.get(host, 0) > 0:
                self.script_failures[host] -= 1
                raise ProtocolError(
                    "observation_failed", "the page script could not run"
                )
            return self.engine_results.get(url.split("/")[2], [])
        return self.articles.get(url)


class ReaderBrokerTestCase(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.driver = ReaderDriver()

    def broker(self) -> Broker:
        return Broker(
            self.root / "broker.sock",
            driver=self.driver,
            supervision=FIRST_RESTART_ONLY,
            challenge_wait_seconds=WAIT_SECONDS,
            search_engines=ENGINES,
        )

    def request(
        self,
        operation: str,
        arguments: dict[str, object] | None = None,
        *,
        session: str = SESSION,
        timeout: float = 20,
    ) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"request-{next(self.request_ids)}",
            operation=operation,
            arguments={} if arguments is None else arguments,
            timeout=timeout,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def result_of(self, terminal: dict[str, object]) -> dict[str, object]:
        self.assertEqual("succeeded", terminal["status"], terminal)
        result = terminal["result"]
        assert isinstance(result, dict)
        return result

    def error_of(self, terminal: dict[str, object]) -> dict[str, str]:
        self.assertEqual("failed", terminal["status"], terminal)
        error = terminal["error"]
        assert isinstance(error, dict)
        return error

    def search(self, query: str = "python", limit: int = 8) -> dict[str, object]:
        return self.request("web.search", {"query": query, "limit": limit})

    def fetch(self, *urls: str, **options: object) -> dict[str, object]:
        return self.request("web.fetch", {"urls": list(urls), **options})

    def pages_of(self, terminal: dict[str, object]) -> list[dict[str, object]]:
        return cast("list[dict[str, object]]", self.result_of(terminal)["pages"])

    def assert_no_temporary_tabs(self) -> None:
        self.assertEqual({}, self.driver.tabs)
        self.assertEqual(
            self.driver.create_tab_calls,
            len(self.driver.closed_tabs),
        )


class SearchTests(ReaderBrokerTestCase):
    def test_the_first_engine_answers_in_one_call_and_its_tab_is_closed(self) -> None:
        self.driver.engine_results["ddg.test"] = [
            raw_result("example.org", "a", "First"),
            raw_result("example.net", "b", "Second"),
        ]
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("duckduckgo", result["engine"])
        self.assertEqual([], result["skipped"])
        self.assertEqual(
            [
                {"title": "First", "url": "https://example.org/a", "snippet": "First."},
                {
                    "title": "Second",
                    "url": "https://example.net/b",
                    "snippet": "Second.",
                },
            ],
            result["results"],
        )
        self.assertEqual(
            [
                (
                    "tab-1",
                    "https://ddg.test/search?q=python",
                    LoadState.DOM_CONTENT_LOADED,
                )
            ],
            self.driver.navigation_calls,
        )
        self.assert_no_temporary_tabs()

    def test_the_query_is_encoded_and_the_limit_bounds_the_results(self) -> None:
        self.driver.engine_results["ddg.test"] = [
            raw_result("example.org", str(index), f"Result {index}")
            for index in range(10)
        ]
        with RunningBroker(self.broker()):
            result = self.result_of(self.search("c++ & rust", limit=3))

        self.assertEqual(3, len(cast("list[object]", result["results"])))
        self.assertEqual(
            f"https://ddg.test/search?q={quote('c++ & rust').replace('%20', '+')}",
            self.driver.navigation_calls[0][1],
        )

    def test_redirect_wrappers_are_decoded_before_results_are_returned(self) -> None:
        self.driver.engine_results["ddg.test"] = [
            {
                "href": "https://ddg.test/l/?uddg=https%3A%2F%2Fexample.org%2Fx&rut=1",
                "title": "Wrapped",
                "snippet": "",
            }
        ]
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual(
            ["https://example.org/x"],
            [
                item["url"]
                for item in cast("list[dict[str, object]]", result["results"])
            ],
        )

    def test_a_challenged_engine_falls_through_and_is_not_asked_again(self) -> None:
        self.driver.challenged_hosts.add("ddg.test")
        self.driver.engine_results["bing.test"] = [
            raw_result("example.org", "b", "From Bing")
        ]
        with RunningBroker(self.broker()):
            first = self.result_of(self.search())
            second = self.result_of(self.search("again"))

        self.assertEqual("bing", first["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "challenge_needs_human"}],
            first["skipped"],
        )
        self.assertEqual("bing", second["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "site_cooling_down"}],
            second["skipped"],
        )
        navigated = [url.split("/")[2] for _, url, _ in self.driver.navigation_calls]
        self.assertEqual(["ddg.test", "bing.test", "bing.test"], navigated)
        self.assertEqual(3, self.driver.create_tab_calls)
        self.assert_no_temporary_tabs()

    def test_an_engine_that_lists_nothing_falls_through(self) -> None:
        self.driver.engine_results["bing.test"] = [
            raw_result("example.org", "b", "From Bing")
        ]
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("bing", result["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "no_results"}],
            result["skipped"],
        )

    def test_a_script_interrupted_by_a_page_navigation_is_retried_once(self) -> None:
        self.driver.engine_results["ddg.test"] = [raw_result("example.org", "a", "A")]
        self.driver.script_failures["ddg.test"] = 1
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("duckduckgo", result["engine"])
        self.assertEqual(1, len(self.driver.settle_calls))

    def test_a_script_that_keeps_failing_falls_through(self) -> None:
        self.driver.engine_results["bing.test"] = [
            raw_result("example.org", "b", "From Bing")
        ]
        self.driver.script_failures["ddg.test"] = SEARCH_LIMITS.script_attempts
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("bing", result["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "observation_failed"}],
            result["skipped"],
        )
        self.assert_no_temporary_tabs()

    def test_every_engine_empty_is_a_successful_empty_answer(self) -> None:
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("bing", result["engine"])
        self.assertEqual([], result["results"])
        self.assertEqual(
            ["duckduckgo"],
            [
                item["engine"]
                for item in cast("list[dict[str, object]]", result["skipped"])
            ],
        )

    def test_every_engine_unavailable_fails_with_each_reason(self) -> None:
        self.driver.broken_hosts.update(ENGINE_HOSTS)
        with RunningBroker(self.broker()):
            error = self.error_of(self.search())

        self.assertEqual("navigation_failed", error["code"])
        for host in ("duckduckgo", "bing"):
            self.assertIn(host, error["detail"])
        self.assert_no_temporary_tabs()

    def test_temporary_tabs_do_not_count_against_the_session_tab_limit(self) -> None:
        self.driver.engine_results["ddg.test"] = [raw_result("example.org", "a", "A")]
        with RunningBroker(self.broker()):
            for _ in range(7):
                self.result_of(self.request("tab.new"))
            listed = self.result_of(self.request("tab.list"))
            result = self.result_of(self.search())
            after = self.result_of(self.request("tab.list"))

        self.assertEqual(7, listed["count"])
        self.assertEqual("duckduckgo", result["engine"])
        self.assertEqual(7, after["count"])
        self.assertEqual(listed["tabs"], after["tabs"])

    def test_a_search_is_available_when_the_session_already_holds_eight_tabs(
        self,
    ) -> None:
        self.driver.engine_results["ddg.test"] = [raw_result("example.org", "a", "A")]
        with RunningBroker(self.broker()):
            for _ in range(7):
                self.result_of(self.request("tab.new"))
            self.result_of(self.request("tab.list"))
            self.result_of(self.request("tab.new"))
            result = self.result_of(self.search())
            refused = self.error_of(self.request("tab.new"))

        self.assertEqual("duckduckgo", result["engine"])
        self.assertEqual("tab_limit_reached", refused["code"])

    def test_a_search_that_exceeds_its_deadline_closes_its_tab(self) -> None:
        self.driver.delays["https://ddg.test/search?q=python"] = 5.0
        with RunningBroker(self.broker()):
            error = self.error_of(
                self.request(
                    "web.search",
                    {"query": "python", "limit": 8, "timeout_ms": 300},
                )
            )

        self.assertEqual("wait_timeout", error["code"])
        self.assert_no_temporary_tabs()


class FetchTests(ReaderBrokerTestCase):
    def test_pages_return_main_content_in_request_order(self) -> None:
        self.driver.articles["https://a.test/one"] = article("Alpha " * 100, "One")
        self.driver.articles["https://b.test/two"] = article("Beta " * 100, "Two")
        self.driver.titles["https://a.test/one"] = "One page"
        with RunningBroker(self.broker()):
            pages = self.pages_of(
                self.fetch("https://a.test/one", "https://b.test/two")
            )

        self.assertEqual(
            ["https://a.test/one", "https://b.test/two"],
            [page["url"] for page in pages],
        )
        self.assertEqual("One page", pages[0]["title"])
        self.assertEqual("Two", pages[1]["title"] or "Two")
        self.assertEqual(["article", "article"], [page["extraction"] for page in pages])
        self.assertTrue(str(pages[0]["content"]).startswith("Alpha Alpha"))
        self.assertNotIn("truncated", pages[0])
        self.assert_no_temporary_tabs()

    def test_pages_without_an_article_fall_back_to_rendered_text(self) -> None:
        self.driver.articles["https://a.test/none"] = None
        self.driver.articles["https://a.test/short"] = article("tiny")
        with RunningBroker(self.broker()):
            pages = self.pages_of(
                self.fetch("https://a.test/none", "https://a.test/short")
            )

        for page in pages:
            self.assertEqual("page", page["extraction"])
            self.assertEqual("fallback body", page["content"])

    def test_a_pdf_in_the_browser_viewer_is_fetched_as_its_text(self) -> None:
        url = "https://journal.test/papers/atlas.pdf"
        self.driver.viewer_urls.add(url)
        self.driver.rendered_text = DriverRenderedText(
            (DriverTextChunk("Atlas of estuary channels\n\nPlate two shows the delta"),)
        )
        with RunningBroker(self.broker()):
            (page,) = self.pages_of(self.fetch(url, find="delta"))

        self.assertEqual("page", page["extraction"])
        self.assertEqual(1, page["matches"])
        self.assertIn("Plate two shows the delta", str(page["content"]))
        self.assertNotIn("error", page)

    def test_a_page_without_text_is_fetched_with_a_notice_and_reused(self) -> None:
        self.driver.articles["https://a.test/empty"] = None
        self.driver.rendered_text = DriverRenderedText(())
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch("https://a.test/empty"))
            [again] = self.pages_of(self.fetch("https://a.test/empty"))
            plain = run_cli(
                self.root, ("fetch", "https://a.test/other"), session=SESSION
            )

        self.assertEqual("empty", page["page_text"])
        self.assertEqual("empty", again["page_text"])
        self.assertIn("loaded_seconds_ago", again)
        self.assertEqual(
            "== https://a.test/other\n" + page_text_notice(PageText.EMPTY) + "\n",
            plain.stdout,
        )
        self.assertEqual(2, len(self.driver.navigation_calls))

    def test_a_page_without_text_waits_for_main_text_while_requests_run(
        self,
    ) -> None:
        self.driver.articles["https://a.test/late"] = None
        self.driver.rendered_text = DriverRenderedText(())
        self.driver.requests_pending = 1
        self.driver.arriving_text = (
            DriverRenderedText((DriverTextChunk("Late Section"),)),
            {"text": 12, "main": 12, "complete": True},
        )
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch("https://a.test/late"))

        self.assertEqual("Late Section", page["content"])
        self.assertNotIn("page_text", page)
        self.assertEqual(2, len(self.driver.settle_calls))
        self.assertEqual(1, len(main_text_waits(self.driver)))

    def test_a_quiet_page_without_text_is_neither_waited_on_nor_settled_again(
        self,
    ) -> None:
        self.driver.articles["https://a.test/empty"] = None
        self.driver.rendered_text = DriverRenderedText(())
        self.driver.main_text = {"text": 0, "main": 0, "complete": True}
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch("https://a.test/empty"))

        self.assertEqual("empty", page["page_text"])
        self.assertEqual(1, len(self.driver.settle_calls))
        self.assertEqual([MAIN_TEXT_PROBE_MS], main_text_waits(self.driver))

    def test_an_extracted_page_is_returned_when_little_of_its_deadline_is_left(
        self,
    ) -> None:
        self.driver.articles["https://a.test/busy"] = None
        self.driver.rendered_text = DriverRenderedText(())
        self.driver.requests_pending = 1
        self.driver.main_text_sleeps = True
        short = replace(FETCH_LIMITS, url_timeout_ms=MAIN_TEXT_WAIT_MS * 3 // 4)
        with (
            patch.object(web_reader, "FETCH_LIMITS", short),
            RunningBroker(self.broker()),
        ):
            [page] = self.pages_of(self.fetch("https://a.test/busy"))

        self.assertNotIn("error", page)
        self.assertEqual("empty", page["page_text"])

    def test_a_page_showing_only_its_chrome_is_fetched_with_a_notice(self) -> None:
        self.driver.articles["https://a.test/shell"] = None
        self.driver.main_text = {"text": 40, "main": 0, "complete": True}
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch("https://a.test/shell"))

        self.assertEqual("chrome_only", page["page_text"])
        self.assertEqual("fallback body", page["content"])

    def test_an_article_covering_little_of_the_visible_page_yields_rendered_text(
        self,
    ) -> None:
        sparse = FETCH_LIMITS.min_article_coverage / 2
        self.driver.articles["https://a.test/landing"] = article(
            "Side section " * 100, coverage=sparse
        )
        self.driver.articles["https://a.test/story"] = article(
            "Story body " * 100, coverage=FETCH_LIMITS.min_article_coverage
        )
        with RunningBroker(self.broker()):
            landing, story = self.pages_of(
                self.fetch("https://a.test/landing", "https://a.test/story")
            )

        self.assertEqual(
            ("page", "fallback body"), (landing["extraction"], landing["content"])
        )
        self.assertEqual("article", story["extraction"])

    def test_fetches_run_in_parallel_up_to_the_concurrency_limit(self) -> None:
        urls = [f"https://site{index}.test/page" for index in range(8)]
        for url in urls:
            self.driver.delays[url] = 0.2
            self.driver.articles[url] = article("Body " * 200)
        with RunningBroker(self.broker()):
            pages = self.pages_of(self.fetch(*urls))

        self.assertEqual(urls, [page["url"] for page in pages])
        self.assertEqual(FETCH_LIMITS.concurrency, self.driver.peak)
        self.assertEqual(8, self.driver.create_tab_calls)
        self.assert_no_temporary_tabs()

    def test_one_failing_url_is_a_line_and_the_others_still_return(self) -> None:
        self.driver.challenged_hosts.add("shield.test")
        self.driver.broken_hosts.add("dead.test")
        self.driver.articles["https://ok.test/page"] = article("Fine " * 200)
        with RunningBroker(self.broker()):
            pages = self.pages_of(
                self.fetch(
                    "https://shield.test/page",
                    "https://ok.test/page",
                    "https://dead.test/page",
                )
            )

        errors = [cast("dict[str, str] | None", page.get("error")) for page in pages]
        assert errors[0] is not None
        assert errors[2] is not None
        self.assertEqual("challenge_needs_human", errors[0]["code"])
        self.assertIsNone(errors[1])
        self.assertEqual("navigation_failed", errors[2]["code"])
        self.assertEqual("article", pages[1]["extraction"])
        self.assert_no_temporary_tabs()

    def test_a_cooling_site_is_refused_before_any_tab_opens(self) -> None:
        self.driver.challenged_hosts.add("shield.test")
        with RunningBroker(self.broker()):
            self.fetch("https://shield.test/page")
            opened = self.driver.create_tab_calls
            pages = self.pages_of(self.fetch("https://shield.test/again"))

        self.assertEqual("site_cooling_down", error_of_page(pages[0])["code"])
        self.assertEqual(opened, self.driver.create_tab_calls)

    def test_a_slow_url_times_out_alone(self) -> None:
        self.driver.delays["https://slow.test/page"] = 5.0
        self.driver.articles["https://ok.test/page"] = article("Fine " * 200)
        short = replace(FETCH_LIMITS, url_timeout_ms=300)
        with (
            patch.object(web_reader, "FETCH_LIMITS", short),
            RunningBroker(self.broker()),
        ):
            pages = self.pages_of(
                self.fetch("https://slow.test/page", "https://ok.test/page")
            )

        self.assertEqual("wait_timeout", error_of_page(pages[0])["code"])
        self.assertEqual("article", pages[1]["extraction"])
        self.assert_no_temporary_tabs()

    def test_a_request_deadline_closes_every_temporary_tab(self) -> None:
        urls = [f"https://site{index}.test/page" for index in range(4)]
        for url in urls:
            self.driver.delays[url] = 5.0
        with RunningBroker(self.broker()):
            error = self.error_of(self.fetch(*urls, timeout_ms=300))

        self.assertEqual("wait_timeout", error["code"])
        self.assert_no_temporary_tabs()

    def test_temporary_tabs_never_appear_in_the_session_tab_list(self) -> None:
        self.driver.delays["https://a.test/page"] = 0.3
        self.driver.articles["https://a.test/page"] = article("Body " * 200)
        with RunningBroker(self.broker()):
            self.result_of(self.request("tab.new"))
            before = self.result_of(self.request("tab.list"))
            self.fetch("https://a.test/page")
            after = self.result_of(self.request("tab.list"))

        self.assertEqual(before["tabs"], after["tabs"])

    def test_find_searches_the_whole_page_or_falls_back_to_the_page_itself(
        self,
    ) -> None:
        url = "https://long.test/facts"
        lines = [f"Line {index:05d} " + "x" * 60 for index in range(600)]
        lines[590] = "Population 3,477,497"
        self.driver.articles[url] = article("\n".join(lines))
        self.driver.articles["https://long.test/none"] = article(
            "\n".join(lines[:590] + lines[591:])
        )
        with RunningBroker(self.broker()):
            found, missing = self.pages_of(
                self.fetch(url, "https://long.test/none", find="population")
            )

        self.assertEqual(1, found["matches"])
        self.assertEqual(
            "\n".join(
                lines[
                    590 - FETCH_LIMITS.find_context_lines : 591
                    + FETCH_LIMITS.find_context_lines
                ]
            ),
            found["content"],
        )
        self.assertNotIn("truncated", found)
        self.assertEqual(0, missing["matches"])
        self.assertTrue(str(missing["content"]).startswith(lines[0]))
        self.assertTrue(missing["truncated"])
        self.assertNotIn("--find", str(missing["continue"]))

    def test_fetching_a_page_again_reuses_its_load_within_the_session(self) -> None:
        url = "https://a.test/page"
        lines = [f"Line {index:03d} " + "x" * 40 for index in range(300)]
        lines[200] = "Price 42"
        self.driver.articles[url] = article("\n".join(lines))
        with RunningBroker(self.broker()):
            [first] = self.pages_of(self.fetch(url, find="line 010"))
            [again] = self.pages_of(self.fetch(url, find="price"))
            [other] = self.pages_of(
                self.request("web.fetch", {"urls": [url]}, session="other-session")
            )

        self.assertEqual(
            [url, url], [loaded for _, loaded, _ in self.driver.navigation_calls]
        )
        self.assertNotIn("loaded_seconds_ago", first)
        self.assertEqual(0, again["loaded_seconds_ago"])
        self.assertIn("Price 42", str(again["content"]))
        self.assertNotIn("loaded_seconds_ago", other)

    def test_an_action_in_the_session_makes_the_next_fetch_load_again(self) -> None:
        url = "https://a.test/page"
        self.driver.articles[url] = article("Body " * 200)
        with RunningBroker(self.broker()):
            self.pages_of(self.fetch(url))
            self.request("page.click", {"ref": "@e1"})
            [again] = self.pages_of(self.fetch(url))

        self.assertEqual(2, len(self.driver.navigation_calls))
        self.assertNotIn("loaded_seconds_ago", again)

    def test_long_pages_truncate_and_the_continuation_resumes_exactly(self) -> None:
        url = "https://long.test/page"
        lines = [f"Line {index:05d} " + "x" * 60 for index in range(600)]
        text = "\n".join(lines)
        self.driver.articles[url] = article(text)
        with RunningBroker(self.broker()):
            [first] = self.pages_of(self.fetch(url))
            collected = [first]
            while collected[-1].get("truncated"):
                command = parse_command(shlex.split(str(collected[-1]["continue"]))[1:])
                [following] = self.pages_of(
                    self.fetch(
                        *cast("list[str]", command.arguments["urls"]),
                        from_byte=command.arguments["from_byte"],
                    )
                )
                collected.append(following)

        self.assertGreater(len(collected), 2)
        self.assertLessEqual(
            len(str(first["content"]).encode()), FETCH_LIMITS.content_bytes
        )
        self.assertEqual(len(text.encode()), first["total_bytes"])
        self.assertEqual(
            f"betake fetch {url} --from {first['returned_bytes']}",
            first["continue"],
        )
        self.assertEqual(first["returned_bytes"], collected[1]["from"])
        self.assertEqual(text, "".join(str(page["content"]) for page in collected))

    def test_full_lifts_the_default_bound(self) -> None:
        url = "https://long.test/page"
        lines = [f"Line {index:05d} " + "x" * 60 for index in range(600)]
        self.driver.articles[url] = article("\n".join(lines))
        with RunningBroker(self.broker()):
            [bounded] = self.pages_of(self.fetch(url))
            [full] = self.pages_of(self.fetch(url, full=True))

        self.assertTrue(bounded["truncated"])
        self.assertNotIn("truncated", full)
        self.assertGreater(len(str(full["content"])), FETCH_LIMITS.content_bytes)

    def test_a_continuation_beyond_the_end_returns_no_content(self) -> None:
        url = "https://a.test/page"
        self.driver.articles[url] = article("Body " * 200)
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch(url, from_byte=999_999))

        self.assertEqual("", page["content"])
        self.assertEqual(page["total_bytes"], page["from"])

    def test_popups_from_a_temporary_tab_are_closed_without_a_warning(self) -> None:
        url = "https://a.test/page"
        self.driver.popup_on_navigation = True
        self.driver.articles[url] = article("Body " * 200)
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch(url))

        self.assertEqual("article", page["extraction"])
        self.assertNotIn("warnings", page)
        self.assertEqual({}, self.driver.tabs)
        self.assertEqual(2, len(self.driver.closed_tabs))

    def test_a_redirected_page_reports_its_final_url(self) -> None:
        url = "https://a.test/start"
        self.driver.articles[url] = article("Body " * 200)
        with RunningBroker(self.broker()):
            [page] = self.pages_of(self.fetch(url))

        self.assertEqual(url, page["final_url"])


class BlockedPageTests(ReaderBrokerTestCase):
    def broker(self) -> Broker:
        return Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            supervision=FIRST_RESTART_ONLY,
            challenge_wait_seconds=WAIT_SECONDS,
            search_engines=ENGINES,
        )

    def test_a_blocked_fetch_reports_the_block_and_later_urls_are_refused(
        self,
    ) -> None:
        self.driver.blocked_hosts.add("walled.test")
        self.driver.articles["https://ok.test/page"] = article("Fine " * 200)
        with RunningBroker(self.broker()):
            first = self.pages_of(
                self.fetch("https://walled.test/page", "https://ok.test/page")
            )
            opened = self.driver.create_tab_calls
            second = self.pages_of(self.fetch("https://walled.test/again"))

        self.assertEqual("site_blocked", error_of_page(first[0])["code"])
        self.assertIn(
            "walled.test blocked this load and offers nothing to solve",
            error_of_page(first[0])["detail"],
        )
        self.assertEqual("article", first[1]["extraction"])
        self.assertEqual("site_cooling_down", error_of_page(second[0])["code"])
        self.assertIn(
            "walled.test is cooling down after a block or challenge",
            error_of_page(second[0])["detail"],
        )
        self.assertEqual(opened, self.driver.create_tab_calls)
        self.assert_no_temporary_tabs()

    def test_a_blocked_engine_falls_through_to_the_next(self) -> None:
        self.driver.blocked_hosts.add("ddg.test")
        self.driver.engine_results["bing.test"] = [
            raw_result("example.org", "b", "From Bing")
        ]
        with RunningBroker(self.broker()):
            result = self.result_of(self.search())

        self.assertEqual("bing", result["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "site_blocked"}],
            result["skipped"],
        )
        self.assert_no_temporary_tabs()


class PlainOutputTests(ReaderBrokerTestCase):
    def cli(self, *arguments: str) -> tuple[int, str, str]:
        completed = run_cli(self.root, arguments, session=SESSION)
        return completed.returncode, completed.stdout, completed.stderr

    def test_search_prints_the_engine_line_then_numbered_results(self) -> None:
        self.driver.challenged_hosts.add("ddg.test")
        self.driver.engine_results["bing.test"] = [
            raw_result("example.org", "b", "From Bing")
        ]
        with RunningBroker(self.broker()):
            code, out, err = self.cli("search", "python")

        self.assertEqual(0, code, err)
        self.assertEqual(
            "engine: bing (skipped: duckduckgo challenge_needs_human)\n"
            "1. From Bing\n"
            "   https://example.org/b\n"
            "   From Bing.\n",
            out,
        )

    def test_fetch_prints_a_header_per_url_and_a_single_failure_line(self) -> None:
        self.driver.broken_hosts.add("dead.test")
        self.driver.articles["https://a.test/one"] = article("Alpha\nBeta" + "." * 400)
        self.driver.titles["https://a.test/one"] = "One"
        with RunningBroker(self.broker()):
            code, out, err = self.cli(
                "fetch", "https://a.test/one", "https://dead.test/x"
            )

        self.assertEqual(0, code, err)
        lines = out.splitlines()
        self.assertEqual('== https://a.test/one "One"', lines[0])
        self.assertEqual("Alpha", lines[1])
        self.assertEqual(
            "== https://dead.test/x failed: navigation_failed: "
            "navigation failed: failed",
            lines[-1],
        )

    def test_truncated_output_ends_with_one_continuation_line(self) -> None:
        url = "https://long.test/page"
        text = "\n".join(f"Line {index:05d} " + "x" * 60 for index in range(600))
        self.driver.articles[url] = article(text)
        with RunningBroker(self.broker()):
            code, out, err = self.cli("fetch", url)

        self.assertEqual(0, code, err)
        last = out.splitlines()[-1]
        self.assertRegex(
            last,
            rf"^truncated at byte \d+ of {len(text.encode())}; "
            rf"continue: betake fetch {url} --from \d+$",
        )


if __name__ == "__main__":
    unittest.main()
