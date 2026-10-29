from __future__ import annotations

import os
import shlex
import threading
import time
import unittest
from dataclasses import replace
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final, TypedDict, cast
from urllib.parse import parse_qs, quote, urlparse

from live_web.registry import FETCH_LIMITS, SEARCH_ENGINES, SEARCH_LIMITS
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

ENGINE_FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "search-engines"
SLOW_SECONDS = 1.0
EMPTY_RESULTS = b"<html><body><p>Nothing matched.</p></body></html>"
CONSENT_WALL_SECONDS = SEARCH_LIMITS.render_wait_ms / 1000 + 1.0


class SearchResult(TypedDict):
    title: str
    url: str
    snippet: str


FetchedPage = TypedDict(
    "FetchedPage",
    {
        "url": str,
        "title": str,
        "extraction": str,
        "content": str,
        "truncated": bool,
        "continue": str,
        "error": dict[str, str],
    },
)


def search_results(result: dict[str, object]) -> list[SearchResult]:
    return cast("list[SearchResult]", result["results"])


def fetched_pages(result: dict[str, object]) -> list[FetchedPage]:
    return cast("list[FetchedPage]", result["pages"])


def consent_wall(destination: str) -> bytes:
    return (
        "<html><head><title>Personalization settings &amp; cookies</title></head>"
        "<body><button>Reject all</button><button>Accept all</button><script>"
        f"setTimeout(() => location.replace({destination!r}), "
        f"{int(CONSENT_WALL_SECONDS * 1000)});"
        "</script></body></html>"
    ).encode()


EXPECTED = {
    "duckduckgo": [
        (
            "DuckDuckGo Result One",
            "https://example.org/ddg/one?a=1&b=2",
            "The first organic snippet.",
        ),
        (
            "DuckDuckGo Result Two",
            "https://example.net/ddg/two",
            "The second organic snippet.",
        ),
        (
            "DuckDuckGo Direct Link",
            "https://example.com/ddg/three",
            "A result that is not wrapped.",
        ),
    ],
    "bing": [
        (
            "Bing Result One",
            "https://example.org/bing/guide?topic=a&page=2",
            "The first organic snippet.",
        ),
        (
            "Bing Result Two",
            "https://example.net/bing/reference",
            "The second organic snippet.",
        ),
        (
            "Bing Direct Link",
            "https://example.com/bing/three",
            "A result that is not wrapped.",
        ),
    ],
}


def paragraph(index: int) -> str:
    links = (
        ' See <a href="/products/widget">the widget page</a> or'
        ' <a href="#top">back to top</a>.'
        if index == 1
        else ""
    )
    return (
        f"<p>Paragraph {index} explains, in plain words, how the fixture article "
        "keeps its sentences long, its commas frequent, and its structure "
        f"ordinary, so that main content extraction has enough text to score.{links}</p>"
    )


def article_page(title: str, paragraphs: int) -> bytes:
    body = "".join(paragraph(index) for index in range(paragraphs))
    return (
        f"<html><head><title>{title} | Fixture Site</title></head><body>"
        '<nav><a href="/">Home</a><a href="/about">About us</a>'
        '<a href="/pricing">Pricing</a></nav>'
        '<div class="cookie-banner">We use cookies. Accept all cookies.</div>'
        f"<article><h1>{title}</h1>{body}</article>"
        '<aside class="sidebar"><h3>Related</h3><ul><li>Sidebar link one</li>'
        "<li>Sidebar link two</li></ul></aside>"
        "<footer>Copyright footer boilerplate. All rights reserved.</footer>"
        "</body></html>"
    ).encode()


HIDDEN_NOTICES: Final[tuple[str, ...]] = (
    "Hidden by a stylesheet rule.",
    "Hidden by its visibility.",
    "Hidden by its attribute.",
)


def hidden_text_article() -> bytes:
    body = "".join(paragraph(index) for index in range(8))
    return (
        "<html><head><title>Hidden Text | Fixture Site</title>"
        "<style>.nojs { display: none; } .ghost { visibility: hidden; }</style>"
        "</head><body><article><h1>Hidden Text</h1>"
        f'<div class="nojs"><p>{HIDDEN_NOTICES[0]}</p></div>{body}'
        f'<p class="ghost">{HIDDEN_NOTICES[1]}</p><p hidden>{HIDDEN_NOTICES[2]}</p>'
        "</article></body></html>"
    ).encode()


def landing_page() -> bytes:
    menu = "".join(
        f'<li><a href="/section/{index}">Section {index} overview and guides</a></li>'
        for index in range(60)
    )
    body = "".join(paragraph(index) for index in range(3))
    return (
        "<html><head><title>Downloads | Fixture Site</title>"
        "<style>.nojs { display: none; }</style></head><body>"
        f'<div class="nojs"><p>{HIDDEN_NOTICES[0]}</p></div>'
        '<header><div class="banner"><h1>Download the latest release</h1>'
        '<a class="button" href="/get">Download Fixture 9.9.9</a></div></header>'
        f"<nav><ul>{menu}</ul></nav>"
        f"<section><h2>How to verify your download</h2>{body}</section>"
        f"<footer><ul>{menu}</ul></footer></body></html>"
    ).encode()


class SearchFetchPages:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._in_flight = 0
        self.peak_in_flight = 0
        pages = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                parsed = urlparse(self.path)
                status, body = pages.respond(parsed.path, parse_qs(parsed.query))
                if status == 302:
                    self.send_response(status)
                    self.send_header("Location", body.decode())
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(status)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def origin(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}"

    def respond(self, path: str, query: dict[str, list[str]]) -> tuple[int, bytes]:
        if path.startswith("/engine/"):
            name = path.removeprefix("/engine/")
            asked = " ".join(query.get("q", [])).lower()
            fixture = ENGINE_FIXTURES / f"{name}.html"
            if name in asked and "walled" in asked and "passed" not in query:
                destination = f"{path}?q={quote(name)}&passed=1"
                return 302, f"/consent?continue={quote(destination)}".encode()
            if name in asked and fixture.is_file():
                return 200, fixture.read_bytes()
            return 200, EMPTY_RESULTS
        if path == "/consent":
            return 200, consent_wall(query["continue"][0])
        if path == "/article":
            return 200, article_page("Fixture Article", 8)
        if path == "/long":
            return 200, article_page("Long Fixture Article", 160)
        if path == "/hidden-text":
            return 200, hidden_text_article()
        if path == "/landing":
            return 200, landing_page()
        if path == "/plain":
            return 200, b"<html><body><p>Tiny page.</p></body></html>"
        if path.startswith("/slow/"):
            with self._lock:
                self._in_flight += 1
                self.peak_in_flight = max(self.peak_in_flight, self._in_flight)
            try:
                time.sleep(SLOW_SECONDS)
            finally:
                with self._lock:
                    self._in_flight -= 1
            return 200, article_page(f"Slow Article {path.removeprefix('/slow/')}", 8)
        return 404, b"not found"

    def url(self, path: str) -> str:
        return f"{self.origin}{path}"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox search and fetch tests",
)
class CamoufoxSearchFetchTests(CamoufoxLiveHarness, unittest.TestCase):
    def setUp(self) -> None:
        super().setUp()
        self.web = SearchFetchPages()
        self.addCleanup(self.web.close)
        self.search_engines = tuple(
            replace(
                engine,
                host="127.0.0.1",
                url_template=f"{self.web.origin}/engine/{engine.name}?q={{query}}",
            )
            for engine in SEARCH_ENGINES
        )
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        self.running = RunningBroker(self.broker(), start_browser=False)
        self.running.__enter__()
        self.start_browser(admin_path)

    def tearDown(self) -> None:
        self.running.__exit__(None, None, None)
        super().tearDown()

    def test_each_engine_is_parsed_with_redirects_decoded(self) -> None:
        session = self.session_name()
        for name, expected in EXPECTED.items():
            with self.subTest(engine=name):
                result = self.session_result(session, "search", name)
                self.assertEqual(name, result["engine"])
                self.assertEqual(
                    expected,
                    [
                        (item["title"], item["url"], item["snippet"])
                        for item in search_results(result)
                    ],
                )

    def test_an_engine_without_results_falls_through_to_the_next(self) -> None:
        session = self.session_name()

        result = self.session_result(session, "search", "bing")
        plain = self.cli(session, "search", "bing")

        self.assertEqual("bing", result["engine"])
        self.assertEqual(
            [{"engine": "duckduckgo", "reason": "no_results"}],
            result["skipped"],
        )
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(
            "engine: bing (skipped: duckduckgo no_results)\n"
            "1. Bing Result One\n"
            "   https://example.org/bing/guide?topic=a&page=2\n"
            "   The first organic snippet.\n",
            plain.stdout[: plain.stdout.index("2. ")],
        )

    def test_results_behind_a_consent_wall_are_read_after_it_redirects(
        self,
    ) -> None:
        session = self.session_name()

        result = self.session_result(session, "search", "bing walled")

        self.assertEqual("bing", result["engine"])
        self.assertEqual(
            EXPECTED["bing"],
            [
                (item["title"], item["url"], item["snippet"])
                for item in search_results(result)
            ],
        )

    def test_the_limit_bounds_the_results(self) -> None:
        session = self.session_name()

        result = self.session_result(session, "search", "duckduckgo", "--limit", "2")

        self.assertEqual(2, len(search_results(result)))

    def test_fetch_returns_main_content_without_boilerplate(self) -> None:
        session = self.session_name()

        [page] = fetched_pages(
            self.session_result(session, "fetch", self.web.url("/article"))
        )

        self.assertEqual("article", page["extraction"])
        self.assertIn("Paragraph 0 explains", page["content"])
        self.assertIn("Paragraph 7 explains", page["content"])
        for boilerplate in (
            "Accept all cookies",
            "Sidebar link",
            "Copyright footer boilerplate",
            "About us",
        ):
            self.assertNotIn(boilerplate, page["content"])
        self.assertNotIn("truncated", page)

    def test_fetched_content_keeps_link_targets_but_not_in_page_anchors(
        self,
    ) -> None:
        session = self.session_name()

        [page] = fetched_pages(
            self.session_result(session, "fetch", self.web.url("/article"))
        )

        self.assertIn(
            f"[the widget page]({self.web.url('/products/widget')})", page["content"]
        )
        self.assertIn("or back to top.", page["content"])

    def test_pages_without_an_article_fall_back_to_rendered_text(self) -> None:
        session = self.session_name()

        [page] = fetched_pages(
            self.session_result(session, "fetch", self.web.url("/plain"))
        )

        self.assertEqual("page", page["extraction"])
        self.assertEqual("Tiny page.", page["content"])

    def test_text_the_page_does_not_render_is_never_fetched(self) -> None:
        session = self.session_name()

        [page] = fetched_pages(
            self.session_result(session, "fetch", self.web.url("/hidden-text"))
        )

        self.assertEqual("article", page["extraction"])
        self.assertIn("Paragraph 7 explains", page["content"])
        for notice in HIDDEN_NOTICES:
            self.assertNotIn(notice, page["content"])

    def test_a_page_whose_article_is_a_minor_section_is_fetched_as_rendered(
        self,
    ) -> None:
        session = self.session_name()

        [page] = fetched_pages(
            self.session_result(session, "fetch", self.web.url("/landing"))
        )

        self.assertEqual("page", page["extraction"])
        self.assertIn("Download Fixture 9.9.9", page["content"])
        self.assertIn("How to verify your download", page["content"])
        self.assertNotIn(HIDDEN_NOTICES[0], page["content"])

    def test_parallel_fetches_overlap_and_leave_no_tabs_behind(self) -> None:
        session = self.session_name()
        before = self.session_result(session, "tab", "list")
        urls = [self.web.url(f"/slow/{index}") for index in range(4)]

        pages = fetched_pages(self.session_result(session, "fetch", *urls))
        after = self.session_result(session, "tab", "list")

        self.assertEqual(urls, [page["url"] for page in pages])
        self.assertEqual(
            [f"Slow Article {index}" for index in range(4)],
            [page["title"].split(" |")[0] for page in pages],
        )
        self.assertGreaterEqual(self.web.peak_in_flight, 2)
        self.assertLessEqual(self.web.peak_in_flight, FETCH_LIMITS.concurrency)
        self.assertEqual(before["tabs"], after["tabs"])

    def test_one_unreachable_url_is_a_line_and_the_rest_still_return(self) -> None:
        session = self.session_name()

        pages = fetched_pages(
            self.session_result(
                session,
                "fetch",
                "http://127.0.0.1:9/unreachable",
                self.web.url("/article"),
            )
        )

        self.assertEqual("navigation_failed", pages[0]["error"]["code"])
        self.assertEqual("article", pages[1]["extraction"])
        plain = self.cli(
            session,
            "fetch",
            "http://127.0.0.1:9/unreachable",
            self.web.url("/plain"),
        )
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertEqual(1, plain.stdout.count("failed: navigation_failed"))
        self.assertIn("Tiny page.", plain.stdout)

    def test_long_pages_truncate_and_the_continuation_resumes_them(self) -> None:
        session = self.session_name()
        url = self.web.url("/long")

        [first] = fetched_pages(self.session_result(session, "fetch", url))
        pieces = [first["content"]]
        page = first
        while page.get("truncated"):
            tokens = shlex.split(page["continue"])
            self.assertEqual(["live-web", "fetch", url], tokens[:3])
            [page] = fetched_pages(self.session_result(session, *tokens[1:]))
            pieces.append(page["content"])
        [full] = fetched_pages(self.session_result(session, "fetch", url, "--full"))

        self.assertTrue(first["truncated"])
        self.assertLessEqual(len(first["content"].encode()), FETCH_LIMITS.content_bytes)
        self.assertGreater(len(pieces), 1)
        self.assertNotIn("truncated", full)
        self.assertEqual(full["content"], "".join(pieces))
        plain = self.cli(session, "fetch", url)
        self.assertRegex(
            plain.stdout.splitlines()[-1],
            r"^truncated at byte \d+ of \d+; continue: live-web fetch \S+ --from \d+$",
        )


if __name__ == "__main__":
    unittest.main()
