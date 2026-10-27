from __future__ import annotations

import shlex
import unittest

from live_web.cli import parse_command
from live_web.page_content import (
    PASSAGE_GAP,
    compact_text,
    content_window,
    find_passages,
    parse_article,
)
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


PAGE = (
    "# Madrid\n"
    "Intro line\n"
    "## Demographics\n"
    "Area 604 km2\n"
    "Population (2025)\n"
    "• City 3,477,497\n"
    "• Metro 6,125,583\n"
    "Filler one\n"
    "Filler two\n"
    "Filler three\n"
    "Filler four\n"
    "## Economy\n"
    "Gross product\n"
    "Tourism grew, as did the population of visitors"
)


class FindPassagesTests(unittest.TestCase):
    def test_a_match_keeps_its_neighbours_and_nearest_heading(self) -> None:
        passages = find_passages(PAGE, "POPULATION (", 1)

        self.assertEqual(1, passages.matches)
        self.assertEqual(
            "## Demographics\nArea 604 km2\nPopulation (2025)\n• City 3,477,497",
            passages.text,
        )

    def test_separate_matches_are_split_by_a_gap_and_overlaps_merge(self) -> None:
        passages = find_passages(PAGE, "population", 1)

        self.assertEqual(2, passages.matches)
        self.assertEqual(
            [
                "## Demographics\nArea 604 km2\nPopulation (2025)\n• City 3,477,497",
                (
                    "## Economy\nGross product\n"
                    "Tourism grew, as did the population of visitors"
                ),
            ],
            passages.text.split(f"\n{PASSAGE_GAP}\n"),
        )
        self.assertEqual(
            1, find_passages(PAGE, "3,477", 2).text.count("## Demographics")
        )

    def test_blank_lines_take_no_share_of_the_context(self) -> None:
        passages = find_passages(
            "Releases\n\nPick a version\n\n158.0\n\n158.0.1\n157.0", "pick", 2
        )

        self.assertEqual("Releases\nPick a version\n158.0\n158.0.1", passages.text)

    def test_alternatives_find_lines_with_any_of_them(self) -> None:
        passages = find_passages(PAGE, "area 6[0-9]+|gross PRODUCT", 0)

        self.assertEqual(2, passages.matches)
        self.assertEqual(
            f"## Demographics\nArea 604 km2\n{PASSAGE_GAP}\n## Economy\nGross product",
            passages.text,
        )

    def test_a_pattern_also_matches_its_literal_text(self) -> None:
        for pattern in ("Population (2025)", "• City 3,477,497", "Population (20"):
            with self.subTest(pattern=pattern):
                self.assertEqual(1, find_passages(PAGE, pattern, 0).matches)

    def test_no_match_returns_nothing(self) -> None:
        self.assertEqual(
            ("", 0), tuple(vars(find_passages(PAGE, "absent", 2)).values())
        )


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

    def test_the_continuation_keeps_the_find_text(self) -> None:
        line = fetch_continuation("https://a.test/", 900, full=False, find="it's here")
        command = parse_command(shlex.split(line)[1:])

        self.assertEqual("it's here", command.arguments["find"])
        self.assertEqual(900, command.arguments["from_byte"])


if __name__ == "__main__":
    unittest.main()
