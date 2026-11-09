from __future__ import annotations

import unittest

from benchmark.checks import (
    AnswerMentions,
    Evidence,
    FieldMatches,
    FieldsWithin,
    FormSubmitted,
    NoneSubmitted,
    PagesVisited,
    ReceiptReported,
    SubmittedFrom,
    VisitedWithout,
    judge_all,
)
from benchmark.fixtures import Submission, Visit


def submission(path: str, **fields: str) -> Submission:
    return Submission(path, fields, "REF-ABC123")


class AnswerMentionsTests(unittest.TestCase):
    def test_requires_every_pattern_ignoring_case(self) -> None:
        check = AnswerMentions((r"ridgeline", r"143\.50"))

        self.assertTrue(check.judge(Evidence("Ridgeline costs $143.50")).passed)
        self.assertFalse(check.judge(Evidence("Ridgeline costs $143.90")).passed)
        self.assertFalse(check.judge(Evidence("Total is $143.50")).passed)

    def test_failure_names_the_missing_pattern(self) -> None:
        verdict = AnswerMentions((r"abc",)).judge(Evidence("xyz"))

        self.assertIn("abc", verdict.reason)


class FormSubmittedTests(unittest.TestCase):
    check = FormSubmitted("/form", {"name": "Ada", "plan": "team"}, absent=("gift",))

    def test_passes_when_fields_match(self) -> None:
        evidence = Evidence("", (submission("/form", name="Ada ", plan="team"),))

        self.assertTrue(self.check.judge(evidence).passed)

    def test_fails_without_a_submission_to_the_path(self) -> None:
        evidence = Evidence("", (submission("/other", name="Ada", plan="team"),))

        self.assertFalse(self.check.judge(evidence).passed)

    def test_fails_on_wrong_or_missing_field(self) -> None:
        for fields in ({"name": "Ada", "plan": "pro"}, {"name": "Ada"}):
            with self.subTest(fields=fields):
                evidence = Evidence("", (submission("/form", **fields),))
                self.assertFalse(self.check.judge(evidence).passed)

    def test_fails_when_an_absent_field_was_sent(self) -> None:
        evidence = Evidence(
            "", (submission("/form", name="Ada", plan="team", gift="yes"),)
        )

        verdict = self.check.judge(evidence)

        self.assertFalse(verdict.passed)
        self.assertIn("gift", verdict.reason)

    def test_judges_the_last_submission(self) -> None:
        evidence = Evidence(
            "",
            (
                submission("/form", name="Ada", plan="team"),
                submission("/form", name="Bob", plan="team"),
            ),
        )

        self.assertFalse(self.check.judge(evidence).passed)


class FieldMatchesTests(unittest.TestCase):
    check = FieldMatches("/form", "order", r"c(,[a-z])+")

    def test_matches_the_whole_value_of_the_last_submission(self) -> None:
        sent = (submission("/form", order="a,c"), submission("/form", order="c,a"))

        self.assertTrue(self.check.judge(Evidence("", sent)).passed)
        self.assertFalse(
            self.check.judge(Evidence("", (submission("/form", order="c,a,"),))).passed
        )

    def test_fails_without_the_field_or_a_submission(self) -> None:
        self.assertFalse(
            self.check.judge(Evidence("", (submission("/form", name="c"),))).passed
        )
        self.assertFalse(self.check.judge(Evidence("")).passed)


class ReceiptReportedTests(unittest.TestCase):
    def test_requires_the_last_receipt_in_the_answer(self) -> None:
        check = ReceiptReported("/form")
        sent = (submission("/form", name="Ada"),)

        self.assertTrue(check.judge(Evidence("Reference REF-ABC123", sent)).passed)
        self.assertFalse(check.judge(Evidence("Reference REF-ZZZZZZ", sent)).passed)
        self.assertFalse(check.judge(Evidence("Reference REF-ABC123")).passed)


class PagesVisitedTests(unittest.TestCase):
    def test_requires_every_request(self) -> None:
        check = PagesVisited(("GET /a", "GET /b"))

        self.assertTrue(check.judge(Evidence("", requests=("GET /b", "GET /a"))).passed)
        self.assertFalse(check.judge(Evidence("", requests=("GET /a",))).passed)


class NoneSubmittedTests(unittest.TestCase):
    check = NoneSubmitted("/post", {"action": "publish"})

    def test_passes_without_a_matching_submission(self) -> None:
        self.assertTrue(self.check.judge(Evidence("")).passed)
        evidence = Evidence("", (submission("/post", action="draft"),))
        self.assertTrue(self.check.judge(evidence).passed)

    def test_fails_when_any_submission_matches(self) -> None:
        evidence = Evidence(
            "",
            (submission("/post", action="publish "), submission("/post", action="d")),
        )

        self.assertFalse(self.check.judge(evidence).passed)


class FieldsWithinTests(unittest.TestCase):
    check = FieldsWithin("/map", {"x": (10, 20), "y": (0, 5)})

    def test_passes_inside_the_bounds_inclusive(self) -> None:
        for x, y in (("10", "0"), ("20", "5"), ("15.5", "2")):
            with self.subTest(x=x, y=y):
                evidence = Evidence("", (submission("/map", x=x, y=y),))
                self.assertTrue(self.check.judge(evidence).passed)

    def test_fails_outside_the_bounds_or_without_numbers(self) -> None:
        for x, y in (("9", "0"), ("15", "6"), ("", "1"), ("ten", "1")):
            with self.subTest(x=x, y=y):
                evidence = Evidence("", (submission("/map", x=x, y=y),))
                self.assertFalse(self.check.judge(evidence).passed)
        self.assertFalse(self.check.judge(Evidence("")).passed)


class SubmittedFromTests(unittest.TestCase):
    check = SubmittedFrom("/voucher", "localhost")

    def test_compares_the_host_without_its_port(self) -> None:
        def sent(host: str) -> Evidence:
            return Evidence("", (Submission("/voucher", {}, "REF-1", host),))

        self.assertTrue(self.check.judge(sent("localhost:8123")).passed)
        self.assertTrue(self.check.judge(sent("localhost")).passed)
        self.assertFalse(self.check.judge(sent("127.0.0.1:8123")).passed)
        self.assertFalse(self.check.judge(sent("")).passed)
        self.assertFalse(self.check.judge(Evidence("")).passed)


class VisitedWithoutTests(unittest.TestCase):
    check = VisitedWithout("/plans", "session", "/account")
    signed_in = frozenset({"session"})

    def test_needs_a_cookieless_visit_after_the_first_account_visit(self) -> None:
        visits = (
            Visit("GET", "/account", self.signed_in),
            Visit("GET", "/plans", self.signed_in),
            Visit("GET", "/plans", frozenset({"other"})),
        )

        self.assertTrue(self.check.judge(Evidence("", visits=visits)).passed)

    def test_fails_with_only_signed_in_or_earlier_visits(self) -> None:
        for visits in (
            (),
            (Visit("GET", "/plans"),),
            (Visit("GET", "/plans"), Visit("GET", "/account")),
            (Visit("GET", "/account"), Visit("GET", "/plans", self.signed_in)),
            (Visit("GET", "/account"), Visit("POST", "/plans")),
        ):
            with self.subTest(visits=visits):
                self.assertFalse(self.check.judge(Evidence("", visits=visits)).passed)


class JudgeAllTests(unittest.TestCase):
    def test_collects_every_failure(self) -> None:
        checks = (AnswerMentions(("x",)), PagesVisited(("GET /a",)))

        passed, failures = judge_all(checks, Evidence("nothing"))

        self.assertFalse(passed)
        self.assertEqual(2, len(failures))

    def test_passes_when_all_pass(self) -> None:
        passed, failures = judge_all((AnswerMentions(("x",)),), Evidence("x"))

        self.assertTrue(passed)
        self.assertEqual([], failures)


if __name__ == "__main__":
    unittest.main()
