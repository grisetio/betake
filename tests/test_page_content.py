from __future__ import annotations

import shlex
import unittest

from live_web.cli import parse_command
from live_web.page_content import compact_text, content_window, parse_article
from live_web.reference import fetch_continuation


class ArticleTests(unittest.TestCase):
    def test_only_well_formed_articles_are_accepted(self) -> None:
        article = parse_article({"title": " T ", "text": "body", "coverage": 0.5})
        assert article is not None
        self.assertEqual(
            ("T", "body", 0.5), (article.title, article.text, article.coverage)
        )
        for raw in (
            None,
            "x",
            {"title": "T"},
            {"title": 1, "text": "b"},
            {"title": "T", "text": "b"},
            {"title": "T", "text": "b", "coverage": True},
            [],
        ):
            with self.subTest(raw=raw):
                self.assertIsNone(parse_article(raw))


class CompactTextTests(unittest.TestCase):
    def test_blank_runs_and_trailing_space_collapse(self) -> None:
        self.assertEqual("a\n\nb\nc", compact_text("\n\na   \n\n\n\n\nb\nc  \n\n"))


class ContentWindowTests(unittest.TestCase):
    def test_short_text_is_returned_whole(self) -> None:
        window = content_window("hello", 0, 100)
        self.assertEqual("hello", window.content)
        self.assertEqual((0, 5, 5), (window.start, window.end, window.total_bytes))
        self.assertFalse(window.truncated)

    def test_windows_chain_without_gaps_or_overlap(self) -> None:
        text = "\n".join(f"line {index} é✓" for index in range(400))
        pieces: list[str] = []
        start = 0
        while True:
            window = content_window(text, start, 500)
            self.assertLessEqual(len(window.content.encode()), 500)
            pieces.append(window.content)
            if not window.truncated:
                break
            self.assertGreater(window.end, start)
            start = window.end
        self.assertEqual(text, "".join(pieces))

    def test_a_start_inside_a_character_moves_to_its_end(self) -> None:
        window = content_window("a✓b", 2, 100)
        self.assertEqual("b", window.content)
        self.assertEqual(4, window.start)

    def test_a_start_past_the_end_is_empty(self) -> None:
        window = content_window("abc", 99, 100)
        self.assertEqual("", window.content)
        self.assertEqual((3, 3), (window.start, window.total_bytes))
        self.assertFalse(window.truncated)


class ContinuationTests(unittest.TestCase):
    def test_the_continuation_parses_back_to_the_same_request(self) -> None:
        url = "https://example.org/a?x=1&y='2'"
        for full in (False, True):
            with self.subTest(full=full):
                line = fetch_continuation(url, 12_000, full=full)
                tokens = shlex.split(line)
                self.assertEqual("live-web", tokens[0])
                command = parse_command(tokens[1:])
                self.assertEqual("web.fetch", command.operation)
                self.assertEqual([url], command.arguments["urls"])
                self.assertEqual(12_000, command.arguments["from_byte"])
                self.assertEqual(full, bool(command.arguments.get("full")))


if __name__ == "__main__":
    unittest.main()
