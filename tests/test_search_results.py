from __future__ import annotations

import base64
import unittest
from urllib.parse import quote

from live_web.registry import SEARCH_ENGINES, SEARCH_LIMITS
from live_web.search_results import decode_result_url, parse_results, search_url

DUCKDUCKGO, GOOGLE, BING = SEARCH_ENGINES
TARGET = "https://example.org/docs?a=1&b=2"


def bing_wrapped(target: str) -> str:
    payload = base64.urlsafe_b64encode(target.encode()).decode().rstrip("=")
    return f"https://www.bing.com/ck/a?!&&p=abc&u=a1{payload}&ntb=1"


class EngineOrderTests(unittest.TestCase):
    def test_duckduckgo_leads_and_google_is_not_first(self) -> None:
        self.assertEqual(
            ["duckduckgo", "google", "bing"], [engine.name for engine in SEARCH_ENGINES]
        )

    def test_queries_are_form_encoded_into_the_engine_url(self) -> None:
        self.assertEqual(
            "https://duckduckgo.com/?q=c%2B%2B+%26+rust",
            search_url(DUCKDUCKGO, "c++ & rust"),
        )
        self.assertTrue(search_url(GOOGLE, "x").startswith("https://www.google.com/"))
        self.assertTrue(search_url(BING, "x").startswith("https://www.bing.com/"))


class RedirectDecodingTests(unittest.TestCase):
    def test_each_engine_wrapper_decodes_to_the_real_url(self) -> None:
        cases = {
            "duckduckgo": (
                DUCKDUCKGO,
                f"https://duckduckgo.com/l/?uddg={quote(TARGET, safe='')}&rut=9",
            ),
            "google": (
                GOOGLE,
                f"https://www.google.com/url?sa=t&q={quote(TARGET, safe='')}&ved=1",
            ),
            "bing": (BING, bing_wrapped(TARGET)),
        }
        for name, (engine, href) in cases.items():
            with self.subTest(engine=name):
                self.assertEqual(TARGET, decode_result_url(engine, href))

    def test_direct_links_pass_through_unchanged(self) -> None:
        for engine in SEARCH_ENGINES:
            with self.subTest(engine=engine.name):
                self.assertEqual(TARGET, decode_result_url(engine, TARGET))

    def test_links_back_into_the_engine_are_dropped(self) -> None:
        cases = (
            (GOOGLE, "https://www.google.com/search?q=related"),
            (BING, "https://www.bing.com/images/search?q=x"),
            (DUCKDUCKGO, "https://duckduckgo.com/?q=x&ia=web"),
        )
        for engine, href in cases:
            with self.subTest(href=href):
                self.assertIsNone(decode_result_url(engine, href))

    def test_wrappers_pointing_back_into_the_engine_are_dropped(self) -> None:
        href = "https://www.google.com/url?q=https%3A%2F%2Fwww.google.com%2Fmaps"
        self.assertIsNone(decode_result_url(GOOGLE, href))

    def test_malformed_wrappers_and_non_web_schemes_are_dropped(self) -> None:
        cases = (
            (DUCKDUCKGO, "https://duckduckgo.com/l/?rut=1"),
            (BING, "https://www.bing.com/ck/a?u=not-base64-marker"),
            (BING, "https://www.bing.com/ck/a?u=a1***"),
            (GOOGLE, "https://www.google.com/url?q=javascript%3Aalert(1)"),
            (DUCKDUCKGO, "javascript:void(0)"),
            (DUCKDUCKGO, "mailto:a@example.org"),
            (DUCKDUCKGO, "http://[bad"),
        )
        for engine, href in cases:
            with self.subTest(href=href):
                self.assertIsNone(decode_result_url(engine, href))

    def test_a_wrapper_path_on_a_foreign_host_is_not_decoded(self) -> None:
        href = "https://example.org/url?q=https%3A%2F%2Fother.example%2F"
        self.assertEqual(href, decode_result_url(GOOGLE, href))


class ParseResultsTests(unittest.TestCase):
    def raw(self, count: int) -> list[dict[str, str]]:
        return [
            {
                "href": f"https://site{index}.example/",
                "title": f"Title {index}",
                "snippet": f"Snippet {index}",
            }
            for index in range(count)
        ]

    def test_results_keep_order_and_respect_the_limit(self) -> None:
        results = parse_results(DUCKDUCKGO, self.raw(10), 3)
        self.assertEqual(
            [
                "https://site0.example/",
                "https://site1.example/",
                "https://site2.example/",
            ],
            [item.url for item in results],
        )
        self.assertEqual("Title 0", results[0].title)
        self.assertEqual("Snippet 0", results[0].snippet)

    def test_duplicates_untitled_and_foreign_entries_are_dropped(self) -> None:
        raw = [
            {"href": "https://a.example/", "title": "A", "snippet": ""},
            {"href": "https://a.example/", "title": "A again", "snippet": ""},
            {"href": "https://b.example/", "title": "   ", "snippet": "x"},
            {"href": "https://duckduckgo.com/about", "title": "About", "snippet": ""},
            {"href": 7, "title": "Bad", "snippet": ""},
            "not a mapping",
            {"href": "https://c.example/", "title": "C"},
        ]
        results = parse_results(DUCKDUCKGO, raw, 8)
        self.assertEqual(["A", "C"], [item.title for item in results])
        self.assertEqual("", results[1].snippet)

    def test_whitespace_collapses_and_long_text_is_bounded(self) -> None:
        raw = [
            {
                "href": "https://a.example/",
                "title": "  Many\n  spaces\t here ",
                "snippet": "word " * 200,
            }
        ]
        [result] = parse_results(DUCKDUCKGO, raw, 8)
        self.assertEqual("Many spaces here", result.title)
        self.assertLessEqual(len(result.snippet), SEARCH_LIMITS.snippet_chars)
        self.assertTrue(result.snippet.endswith("..."))

    def test_non_list_input_yields_nothing(self) -> None:
        for raw in (None, "text", b"bytes", {"href": "x"}, 4):
            with self.subTest(raw=raw):
                self.assertEqual((), parse_results(DUCKDUCKGO, raw, 8))


if __name__ == "__main__":
    unittest.main()
