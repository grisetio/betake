from __future__ import annotations

import unittest
from dataclasses import replace

from live_web.page_classifier import (
    CONFIRMING_STATUSES,
    CONTENT_RULES,
    FLAG_NAMES,
    INTERSTITIAL_MAX_CHARS,
    INTERSTITIAL_MAX_CONTROLS,
    INTERSTITIAL_MAX_LINKS,
    STATUS_RULES,
    SUSPECT_CLASSES,
    SUSPECT_NAMES,
    AbckState,
    Evidence,
    PageClass,
    PageSignals,
    Zone,
    classify,
    interstitial_shaped,
)
from live_web.site_pacing import opens_breaker
from tests.interstitial_fixtures import INTERSTITIALS
from tests.mention_corpus import (
    MENTION_WORDING,
    forum_post,
    mention_pages,
    results_page,
)

RICH_LINKS = 40


def page(
    *,
    url: str = "https://www.example.com/",
    title: str = "Example",
    status: int | None = 200,
    frames: tuple[str, ...] = (),
    body: str = "Welcome",
    link_count: int = 0,
    control_count: int = 0,
    content_type: str = "text/html",
) -> PageSignals:
    return PageSignals(
        url,
        title,
        status,
        frames,
        (),
        AbckState.ABSENT,
        body,
        len(body),
        link_count,
        control_count,
        content_type,
    )


def stops(signals: PageSignals) -> bool:
    page_class = classify(signals).page_class
    return page_class is PageClass.REFUSED or opens_breaker(page_class, None)


class EvidenceDeclarationTests(unittest.TestCase):
    def test_page_text_rules_are_wording_and_vendor_artifacts_are_vendor(self) -> None:
        for rule in CONTENT_RULES:
            with self.subTest(rule=rule.name):
                expected = (
                    Evidence.WORDING
                    if rule.zone in {Zone.TITLE, Zone.BODY}
                    else Evidence.VENDOR
                )
                self.assertIs(expected, rule.evidence)
        for rule in STATUS_RULES:
            with self.subTest(rule=rule.name):
                self.assertIs(Evidence.VENDOR, rule.evidence)

    def test_suspects_are_the_wording_rules_that_would_stop_a_site(self) -> None:
        self.assertEqual(
            {
                rule.name
                for rule in CONTENT_RULES
                if rule.evidence is Evidence.WORDING
                and rule.page_class in SUSPECT_CLASSES
            },
            SUSPECT_NAMES,
        )
        self.assertLessEqual(SUSPECT_NAMES, FLAG_NAMES)
        self.assertEqual(
            {PageClass.REFUSED, PageClass.CHALLENGE, PageClass.BLOCKED},
            SUSPECT_CLASSES,
        )


class ConfirmationTests(unittest.TestCase):
    def test_an_unconfirmed_suspect_is_an_ok_page_flagged_with_its_rule(self) -> None:
        result = classify(
            page(body="Sorry, you have been blocked", link_count=RICH_LINKS)
        )
        self.assertEqual(PageClass.OK, result.page_class)
        self.assertIsNone(result.vendor)
        self.assertIsNone(result.rule)
        self.assertEqual(("cloudflare_blocked_text",), result.flags)

    def test_suspect_flags_keep_registry_order_beside_note_flags(self) -> None:
        body = "Please verify you are a human\nThis form is protected by reCAPTCHA"
        result = classify(page(body=body, link_count=RICH_LINKS))
        self.assertEqual(
            ("perimeterx_press_hold", "bot_check_text", "captcha_badge_or_form"),
            result.flags,
        )

    def test_a_blocking_status_confirms_wording_on_any_page(self) -> None:
        for status in sorted(CONFIRMING_STATUSES):
            with self.subTest(status=status):
                result = classify(
                    page(
                        status=status,
                        body="Sorry, you have been blocked",
                        link_count=RICH_LINKS,
                    )
                )
                self.assertEqual(
                    (PageClass.BLOCKED, "cloudflare_blocked_text", ()),
                    (result.page_class, result.rule, result.flags),
                )

    def test_an_interstitial_shape_confirms_wording_without_a_status(self) -> None:
        result = classify(page(status=None, title="Just a moment...", link_count=1))
        self.assertEqual(
            (PageClass.CHALLENGE, "cloudflare_challenge_title"),
            (result.page_class, result.rule),
        )

    def test_the_interstitial_shape_is_bounded_in_links_controls_and_text(
        self,
    ) -> None:
        edge = page(
            body="x" * INTERSTITIAL_MAX_CHARS,
            link_count=INTERSTITIAL_MAX_LINKS,
            control_count=INTERSTITIAL_MAX_CONTROLS,
        )
        self.assertTrue(interstitial_shaped(edge))
        for beyond in (
            replace(edge, link_count=INTERSTITIAL_MAX_LINKS + 1),
            replace(edge, control_count=INTERSTITIAL_MAX_CONTROLS + 1),
            replace(edge, body_length=INTERSTITIAL_MAX_CHARS + 1),
            replace(edge, content_type="text/plain"),
        ):
            with self.subTest(beyond=beyond):
                self.assertFalse(interstitial_shaped(beyond))

    def test_a_plain_text_document_never_confirms_wording(self) -> None:
        result = classify(
            page(body="Sorry, you have been blocked", content_type="text/plain")
        )
        self.assertEqual(
            (PageClass.OK, ("cloudflare_blocked_text",)),
            (result.page_class, result.flags),
        )

    def test_vendor_evidence_classifies_whatever_the_page_shape(self) -> None:
        for signals, rule in (
            (
                page(
                    url="https://www.google.com/sorry/index?continue=x",
                    link_count=RICH_LINKS,
                ),
                "google_sorry_url",
            ),
            (
                page(
                    frames=("https://geo.captcha-delivery.com/captcha/?cid=x",),
                    link_count=RICH_LINKS,
                ),
                "datadome_captcha_delivery",
            ),
            (
                page(
                    frames=(
                        "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/",
                    ),
                    link_count=RICH_LINKS,
                ),
                "cloudflare_turnstile_widget",
            ),
        ):
            with self.subTest(rule=rule):
                result = classify(signals)
                self.assertEqual(
                    (PageClass.CHALLENGE, rule), (result.page_class, result.rule)
                )

    def test_a_suspect_does_not_raise_the_kind_of_a_vendor_challenge(self) -> None:
        result = classify(
            page(
                frames=("https://geo.captcha-delivery.com/interstitial/?cid=x",),
                body="Access is temporarily restricted",
                link_count=RICH_LINKS,
            )
        )
        self.assertEqual("datadome_interstitial_frame", result.rule)
        self.assertEqual(("datadome_access_restricted_frame",), result.flags)

    def test_a_refusal_shown_inside_full_site_chrome_needs_its_status(self) -> None:
        notice = "AI agents are not permitted on this site."
        self.assertEqual(
            PageClass.OK, classify(page(body=notice, link_count=RICH_LINKS)).page_class
        )
        self.assertEqual(
            PageClass.REFUSED,
            classify(page(status=403, body=notice, link_count=RICH_LINKS)).page_class,
        )


class InterstitialFixtureTests(unittest.TestCase):
    def test_every_suspect_rule_has_a_realistic_interstitial(self) -> None:
        self.assertEqual(SUSPECT_NAMES, {fixture.rule for fixture in INTERSTITIALS})

    def test_interstitials_classify_at_their_status_at_200_and_while_polled(
        self,
    ) -> None:
        for fixture in INTERSTITIALS:
            for status in (fixture.signals.status, 200, None):
                with self.subTest(rule=fixture.rule, status=status):
                    result = classify(replace(fixture.signals, status=status))
                    self.assertEqual(
                        (fixture.page_class, fixture.vendor, fixture.rule),
                        (result.page_class, result.vendor, result.rule),
                    )

    def test_interstitials_are_shaped_like_one(self) -> None:
        for fixture in INTERSTITIALS:
            with self.subTest(rule=fixture.rule):
                self.assertTrue(interstitial_shaped(fixture.signals))


class MentionCorpusTests(unittest.TestCase):
    def test_every_suspect_rule_is_quoted_by_the_corpus(self) -> None:
        self.assertLessEqual(SUSPECT_NAMES, set(MENTION_WORDING))

    def test_each_corpus_wording_shown_alone_classifies_as_its_rule(self) -> None:
        for rule in CONTENT_RULES:
            for phrase in MENTION_WORDING.get(rule.name, ()):
                alone = (
                    page(title=phrase)
                    if rule.zone is Zone.TITLE
                    else page(title="", body=phrase)
                )
                with self.subTest(rule=rule.name, phrase=phrase):
                    self.assertEqual(rule.name, classify(alone).rule)

    def test_no_page_that_quotes_the_wording_stops_its_site(self) -> None:
        stopped = [
            (
                mention.genre,
                mention.size,
                mention.phrase,
                classify(mention.signals).rule,
            )
            for mention in mention_pages()
            if stops(mention.signals)
        ]
        self.assertEqual([], stopped)

    def test_every_suspect_rule_leaves_a_flag_on_some_mention(self) -> None:
        flagged = {
            flag
            for mention in mention_pages()
            for flag in classify(mention.signals).flags
        }
        self.assertLessEqual(SUSPECT_NAMES, flagged)

    def test_short_pages_that_quote_generic_wording_stay_open(self) -> None:
        for phrase in (
            "Our systems have detected unusual traffic from your computer network",
            "Verifying your connection",
            "Sorry, you have been blocked",
        ):
            for signals in (forum_post(phrase, 1), results_page(phrase, 1)):
                with self.subTest(phrase=phrase, url=signals.url):
                    self.assertLess(signals.body_length, 1500)
                    self.assertFalse(stops(signals))
                    self.assertTrue(set(classify(signals).flags) & SUSPECT_NAMES)


if __name__ == "__main__":
    unittest.main()
