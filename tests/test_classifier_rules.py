from __future__ import annotations

import asyncio
import unittest
from dataclasses import replace
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import quote_plus

from betake.page_classifier import (
    CLASS_PRECEDENCE,
    CONTENT_RULES,
    FLAG_NAMES,
    NOTE_NAMES,
    PROTECTION_COOKIE_PATTERNS,
    RULE_NAMES,
    SUSPECT_CLASSES,
    UNCLASSIFIED,
    AbckState,
    ChallengeKind,
    Classification,
    PageClass,
    PageSignals,
    Rule,
    abck_state,
    challenge_kind,
    classify,
    classify_within_budget,
    protection_cookie_names,
)


def signals(
    *,
    url: str = "https://example.com/",
    title: str = "Example",
    status: int | None = 200,
    frames: tuple[str, ...] = (),
    cookies: tuple[str, ...] = (),
    abck: AbckState = AbckState.ABSENT,
    body: str = "Welcome",
    body_length: int | None = None,
) -> PageSignals:
    return PageSignals(
        url=url,
        title=title,
        status=status,
        frame_urls=frames,
        cookie_names=cookies,
        abck_state=abck,
        body_prefix=body,
        body_length=len(body) if body_length is None else body_length,
    )


def triple(result: Classification) -> tuple[PageClass, str | None, str | None]:
    return result.page_class, result.vendor, result.rule


CLOUDFLARE_BLOCK = "Sorry, you have been blocked"
RULE_SAMPLES: dict[str, tuple[PageSignals, PageClass, str]] = {
    "google_sorry_url": (
        signals(url="https://www.google.com/sorry/index?continue=x"),
        PageClass.CHALLENGE,
        "google",
    ),
    "google_unusual_traffic_text": (
        signals(body="Our systems have detected unusual traffic"),
        PageClass.CHALLENGE,
        "google",
    ),
    "google_consent_url": (
        signals(url="https://consent.google.com/m?continue=x"),
        PageClass.CONSENT,
        "google",
    ),
    "google_consent_text": (
        signals(body="Before you continue to Google"),
        PageClass.CONSENT,
        "google",
    ),
    "google_account_challenge_url": (
        signals(url="https://accounts.google.com/v3/signin/challenge/pwd"),
        PageClass.VERIFICATION,
        "google",
    ),
    "google_verify_its_you_text": (
        signals(body="Verify it's you"),
        PageClass.VERIFICATION,
        "google",
    ),
    "cloudflare_challenge_title": (
        signals(title="Just a moment...", status=403),
        PageClass.CHALLENGE,
        "cloudflare",
    ),
    "cloudflare_challenge_url": (
        signals(url="https://example.com/?__cf_chl_tk=abc"),
        PageClass.CHALLENGE,
        "cloudflare",
    ),
    "cloudflare_security_verification_text": (
        signals(body="Performing security verification"),
        PageClass.CHALLENGE,
        "cloudflare",
    ),
    "cloudflare_turnstile_widget": (
        signals(frames=("https://challenges.cloudflare.com/turnstile/v0/api.js",)),
        PageClass.CHALLENGE,
        "cloudflare",
    ),
    "cloudflare_blocked_text": (
        signals(body=CLOUDFLARE_BLOCK),
        PageClass.BLOCKED,
        "cloudflare",
    ),
    "datadome_interstitial_frame": (
        signals(frames=("https://geo.captcha-delivery.com/interstitial/?x=1",)),
        PageClass.CHALLENGE,
        "datadome",
    ),
    "datadome_captcha_delivery": (
        signals(frames=("https://geo.captcha-delivery.com/captcha/",)),
        PageClass.CHALLENGE,
        "datadome",
    ),
    "datadome_device_check_frame": (
        signals(body="Verifying the device..."),
        PageClass.CHALLENGE,
        "datadome_probable",
    ),
    "datadome_access_restricted_frame": (
        signals(body="Access is temporarily restricted"),
        PageClass.BLOCKED,
        "datadome_probable",
    ),
    "datadome_blocked_text": (
        signals(body="Please enable JS and disable any ad blocker"),
        PageClass.BLOCKED,
        "datadome",
    ),
    "akamai_reference_text": (
        signals(body="Reference #18.2d351ab8.1557333295.a4e16ab"),
        PageClass.BLOCKED,
        "akamai",
    ),
    "akamai_access_denied_title": (
        signals(title="Access Denied"),
        PageClass.BLOCKED,
        "akamai",
    ),
    "imperva_incapsula_text": (
        signals(body="Pardon Our Interruption"),
        PageClass.BLOCKED,
        "imperva",
    ),
    "imperva_incapsula_url": (
        signals(url="https://example.com/_Incapsula_Resource?x=1"),
        PageClass.CHALLENGE,
        "imperva",
    ),
    "sucuri_text": (
        signals(body="Access Denied - Sucuri Website Firewall"),
        PageClass.BLOCKED,
        "sucuri",
    ),
    "kasada_text": (
        signals(frames=("https://example.com/149e/2d20/ips.js?KPSDK",)),
        PageClass.CHALLENGE,
        "kasada",
    ),
    "awswaf_captcha": (
        signals(body="Solve the puzzle to continue"),
        PageClass.CHALLENGE,
        "aws_waf",
    ),
    "awswaf_captcha_frame": (
        signals(frames=("https://abc.us-east-1.captcha.awswaf.com/abc/captcha",)),
        PageClass.CHALLENGE,
        "aws_waf",
    ),
    "vercel_checkpoint": (
        signals(title="Vercel Security Checkpoint"),
        PageClass.CHALLENGE,
        "vercel",
    ),
    "vercel_checkpoint_text": (
        signals(body="We're verifying your browser"),
        PageClass.CHALLENGE,
        "vercel",
    ),
    "anubis_pow": (
        signals(body="Making sure you're not a bot"),
        PageClass.CHALLENGE,
        "anubis",
    ),
    "nginx_lua_anti_ddos_title": (
        signals(title="www.example.fr | Anti-DDoS Flood Protection and Firewall"),
        PageClass.CHALLENGE,
        "nginx_lua_anti_ddos",
    ),
    "perimeterx_press_hold": (
        signals(body="Press & Hold to confirm"),
        PageClass.CHALLENGE,
        "perimeterx",
    ),
    "perimeterx_url": (
        signals(url="https://example.com/px/captcha?x=1"),
        PageClass.CHALLENGE,
        "perimeterx",
    ),
    "amazon_robot_check_text": (
        signals(body="Enter the characters you see below"),
        PageClass.CHALLENGE,
        "amazon",
    ),
    "amazon_validatecaptcha_url": (
        signals(url="https://www.amazon.com/errors/validateCaptcha"),
        PageClass.CHALLENGE,
        "amazon",
    ),
    "hcaptcha_challenge": (
        signals(frames=("https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html",)),
        PageClass.CHALLENGE,
        "hcaptcha",
    ),
    "hcaptcha_challenge_text": (
        signals(body="Please complete the security check"),
        PageClass.CHALLENGE,
        "hcaptcha",
    ),
    "recaptcha_image_grid": (
        signals(body="Select all squares with traffic lights"),
        PageClass.CHALLENGE,
        "recaptcha",
    ),
    "recaptcha_challenge": (
        signals(body="I'm not a robot"),
        PageClass.CHALLENGE,
        "recaptcha",
    ),
    "recaptcha_challenge_frame": (
        signals(frames=("https://www.google.com/recaptcha/api2/bframe?hl=en",)),
        PageClass.CHALLENGE,
        "recaptcha",
    ),
    "geetest_captcha": (
        signals(frames=("https://static.geetest.com/geetest_slide.js",)),
        PageClass.CHALLENGE,
        "geetest",
    ),
    "brave_search_pow": (
        signals(body="Verifying you're not a bot"),
        PageClass.CHALLENGE,
        "brave",
    ),
    "bot_check_title": (
        signals(title="Verification Required"),
        PageClass.CHALLENGE,
        "unidentified",
    ),
    "duckduckgo_anomaly_challenge": (
        signals(body="Select all squares containing a duck"),
        PageClass.CHALLENGE,
        "duckduckgo",
    ),
    "bing_solve_challenge_text": (
        signals(body="Please solve the challenge below to continue"),
        PageClass.CHALLENGE,
        "microsoft_bing",
    ),
    "bot_check_text": (
        signals(body="Let's confirm you are human"),
        PageClass.CHALLENGE,
        "unidentified",
    ),
    "http_403_title": (
        signals(title="403 Forbidden"),
        PageClass.BLOCKED,
        "origin_or_waf",
    ),
    "http_429_title": (
        signals(title="429 Too Many Requests"),
        PageClass.BLOCKED,
        "origin_or_waf",
    ),
    "http_403_text": (
        signals(body="Access Denied (Error 403)"),
        PageClass.BLOCKED,
        "origin_or_waf",
    ),
    "http_429_text": (
        signals(body="You have exceeded the rate limit"),
        PageClass.BLOCKED,
        "origin_or_waf",
    ),
    "ip_blocked_text": (
        signals(body="Your IP address has been blocked"),
        PageClass.BLOCKED,
        "origin_or_waf",
    ),
    "account_verification_text": (
        signals(body="Enter the code we sent to your phone"),
        PageClass.VERIFICATION,
        "account",
    ),
    "account_verification_url": (
        signals(url="https://example.com/checkpoint/"),
        PageClass.VERIFICATION,
        "account",
    ),
    "consent_wall_url": (
        signals(url="https://example.com/consent?next=/"),
        PageClass.CONSENT,
        "consent",
    ),
    "consent_wall_title": (
        signals(title="Your privacy choices"),
        PageClass.CONSENT,
        "consent",
    ),
    "akamai_abck_rejected": (
        signals(status=403, cookies=("_abck",), abck=AbckState.INVALID),
        PageClass.BLOCKED,
        "akamai",
    ),
    "cloudflare_cookie_forbidden": (
        signals(status=403, cookies=("cf_clearance",)),
        PageClass.BLOCKED,
        "cloudflare",
    ),
    "datadome_cookie_forbidden": (
        signals(status=403, cookies=("datadome",)),
        PageClass.BLOCKED,
        "datadome",
    ),
    "perimeterx_cookie_forbidden": (
        signals(status=403, cookies=("_px3",)),
        PageClass.BLOCKED,
        "perimeterx",
    ),
    "imperva_cookie_forbidden": (
        signals(status=429, cookies=("incap_ses_123_456",)),
        PageClass.BLOCKED,
        "imperva",
    ),
    "aws_waf_cookie_forbidden": (
        signals(status=405, cookies=("aws-waf-token",)),
        PageClass.BLOCKED,
        "aws_waf",
    ),
    "http_429_status": (signals(status=429), PageClass.BLOCKED, "origin_or_waf"),
    "http_403_status": (signals(status=403), PageClass.BLOCKED, "origin_or_waf"),
    "http_5xx_status": (signals(status=503), PageClass.ERROR, "origin"),
}
FLAG_SAMPLES: dict[str, PageSignals] = {
    "cookie_banner_buttons": signals(body="We use cookies\nAccept all\nReject all"),
    "captcha_badge_or_form": signals(body="This form is protected by reCAPTCHA"),
    "login_wall": signals(url="https://example.com/login?next=/"),
}


class ClassifierRuleTests(unittest.TestCase):
    def test_every_rule_has_a_sample_and_every_sample_names_a_rule(self) -> None:
        self.assertEqual(RULE_NAMES - NOTE_NAMES, set(RULE_SAMPLES))
        self.assertEqual(NOTE_NAMES, set(FLAG_SAMPLES))
        self.assertLessEqual(NOTE_NAMES, FLAG_NAMES)

    def test_each_rule_classifies_its_sample_with_class_vendor_and_rule(self) -> None:
        for name, (sample, page_class, vendor) in RULE_SAMPLES.items():
            with self.subTest(rule=name):
                result = classify(sample)
                self.assertEqual((page_class, vendor, name), triple(result))

    def test_every_page_class_with_rules_is_exercised(self) -> None:
        produced = {page_class for _, page_class, _ in RULE_SAMPLES.values()}
        self.assertEqual(set(CLASS_PRECEDENCE), produced)

    def test_note_rules_flag_the_page_without_changing_its_class(self) -> None:
        for name, sample in FLAG_SAMPLES.items():
            with self.subTest(rule=name):
                result = classify(sample)
                self.assertEqual(PageClass.OK, result.page_class)
                self.assertEqual((name,), result.flags)
                self.assertIsNone(result.vendor)
                self.assertIsNone(result.rule)

    def test_flags_accompany_a_non_ok_class(self) -> None:
        result = classify(
            signals(
                title="Just a moment...",
                status=403,
                body="This form is protected by reCAPTCHA",
            )
        )
        self.assertEqual(PageClass.CHALLENGE, result.page_class)
        self.assertEqual(("captcha_badge_or_form",), result.flags)

    def test_a_normal_page_is_ok_without_vendor_or_rule(self) -> None:
        result = classify(signals())
        self.assertEqual(PageClass.OK, result.page_class)
        self.assertIsNone(result.vendor)
        self.assertIsNone(result.rule)

    def test_statuses_without_protection_signals_stay_ok(self) -> None:
        for status in (200, 301, 404, 410, None):
            with self.subTest(status=status):
                self.assertEqual(
                    PageClass.OK, classify(signals(status=status)).page_class
                )

    def test_rule_data_is_unique_and_names_page_vendors_only(self) -> None:
        names = [rule.name for rule in CONTENT_RULES]
        self.assertEqual(len(names), len(set(names)))
        self.assertTrue(all(rule.vendor for rule in CONTENT_RULES))
        self.assertNotIn("betake", {rule.vendor for rule in CONTENT_RULES})


EXPECTED_KINDS: dict[str, ChallengeKind] = {
    "cloudflare_challenge_title": ChallengeKind.AUTOMATIC,
    "cloudflare_challenge_url": ChallengeKind.AUTOMATIC,
    "cloudflare_security_verification_text": ChallengeKind.AUTOMATIC,
    "cloudflare_turnstile_widget": ChallengeKind.CHECKBOX,
    "datadome_interstitial_frame": ChallengeKind.AUTOMATIC,
    "datadome_device_check_frame": ChallengeKind.AUTOMATIC,
    "datadome_captcha_delivery": ChallengeKind.PUZZLE,
    "vercel_checkpoint": ChallengeKind.AUTOMATIC,
    "vercel_checkpoint_text": ChallengeKind.AUTOMATIC,
    "anubis_pow": ChallengeKind.AUTOMATIC,
    "nginx_lua_anti_ddos_title": ChallengeKind.AUTOMATIC,
    "brave_search_pow": ChallengeKind.AUTOMATIC,
    "recaptcha_challenge": ChallengeKind.CHECKBOX,
    "recaptcha_challenge_frame": ChallengeKind.CHECKBOX,
    "recaptcha_image_grid": ChallengeKind.PUZZLE,
    "bing_solve_challenge_text": ChallengeKind.CHECKBOX,
    "hcaptcha_challenge": ChallengeKind.PUZZLE,
    "hcaptcha_challenge_text": ChallengeKind.PUZZLE,
    "google_sorry_url": ChallengeKind.PUZZLE,
    "google_unusual_traffic_text": ChallengeKind.PUZZLE,
    "perimeterx_press_hold": ChallengeKind.PUZZLE,
    "perimeterx_url": ChallengeKind.PUZZLE,
    "amazon_robot_check_text": ChallengeKind.PUZZLE,
    "amazon_validatecaptcha_url": ChallengeKind.PUZZLE,
    "geetest_captcha": ChallengeKind.PUZZLE,
    "duckduckgo_anomaly_challenge": ChallengeKind.PUZZLE,
}


class ChallengeKindTests(unittest.TestCase):
    def test_challenge_rules_declare_their_kind_as_data(self) -> None:
        declared = {
            rule.name: rule.challenge_kind
            for rule in CONTENT_RULES
            if rule.challenge_kind is not None
        }
        self.assertEqual(EXPECTED_KINDS, declared)

    def test_only_challenge_rules_declare_a_kind(self) -> None:
        self.assertTrue(
            all(
                rule.page_class is PageClass.CHALLENGE
                for rule in CONTENT_RULES
                if rule.challenge_kind is not None
            )
        )

    def test_each_declared_sample_classifies_with_its_kind(self) -> None:
        for name, kind in EXPECTED_KINDS.items():
            if name not in RULE_SAMPLES:
                continue
            with self.subTest(rule=name):
                result = classify(RULE_SAMPLES[name][0])
                self.assertEqual(name, result.rule)
                self.assertIs(kind, result.challenge_kind)

    def test_a_challenge_without_a_declared_kind_counts_as_a_puzzle(self) -> None:
        undeclared = [
            rule
            for rule in CONTENT_RULES
            if rule.page_class is PageClass.CHALLENGE and rule.challenge_kind is None
        ]
        self.assertTrue(undeclared)
        for rule in undeclared:
            with self.subTest(rule=rule.name):
                self.assertIs(ChallengeKind.PUZZLE, challenge_kind(rule, [rule]))
        result = classify(signals(title="Verification Required"))
        self.assertEqual("bot_check_title", result.rule)
        self.assertIs(ChallengeKind.PUZZLE, result.challenge_kind)

    def test_unchallenged_pages_carry_no_kind(self) -> None:
        for sample in (
            signals(),
            signals(body=CLOUDFLARE_BLOCK),
            signals(status=503),
            signals(url="https://consent.google.com/m"),
        ):
            with self.subTest(url=sample.url, body=sample.body_prefix):
                self.assertIsNone(classify(sample).challenge_kind)

    def test_the_most_demanding_kind_of_the_same_vendor_wins(self) -> None:
        waiting = classify(signals(title="Just a moment..."))
        self.assertEqual("cloudflare_challenge_title", waiting.rule)
        self.assertIs(ChallengeKind.AUTOMATIC, waiting.challenge_kind)
        widget = classify(
            signals(
                title="Just a moment...",
                frames=("https://challenges.cloudflare.com/cdn-cgi/x",),
            )
        )
        self.assertEqual("cloudflare_challenge_title", widget.rule)
        self.assertIs(ChallengeKind.CHECKBOX, widget.challenge_kind)

    def test_other_vendors_rules_do_not_raise_the_kind(self) -> None:
        result = classify(
            signals(title="Just a moment...", body="Please verify you are human")
        )
        self.assertEqual("cloudflare_challenge_title", result.rule)
        self.assertIs(ChallengeKind.AUTOMATIC, result.challenge_kind)

    def test_a_datadome_device_check_is_not_a_puzzle(self) -> None:
        interstitial = classify(
            signals(frames=("https://geo.captcha-delivery.com/interstitial/?x=1",))
        )
        puzzle = classify(
            signals(frames=("https://geo.captcha-delivery.com/captcha/?x=1",))
        )
        self.assertIs(ChallengeKind.AUTOMATIC, interstitial.challenge_kind)
        self.assertIs(ChallengeKind.PUZZLE, puzzle.challenge_kind)

    def test_the_rule_type_defaults_to_no_declared_kind(self) -> None:
        rule = Rule("sample", "vendor", PageClass.CHALLENGE)
        self.assertIsNone(rule.challenge_kind)
        self.assertIs(ChallengeKind.PUZZLE, challenge_kind(rule, [rule]))


CHALLENGE_PAGES = Path(__file__).resolve().parents[1] / "fixtures" / "challenge-pages"
BLOCK_TAGS = frozenset({"br", "div", "h1", "h2", "h3", "li", "p"})
CONTROL_TAGS = frozenset({"button", "input", "select", "textarea"})


class RecordedPage(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.title: list[str] = []
        self.lines: list[list[str]] = [[]]
        self.links = 0
        self.controls = 0
        self._in_title = False

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        self.links += tag == "a" and any(name == "href" for name, _ in attrs)
        self.controls += tag in CONTROL_TAGS
        self._in_title = tag == "title"
        if tag in BLOCK_TAGS:
            self.lines.append([])

    def handle_endtag(self, tag: str) -> None:
        self._in_title = False
        if tag in BLOCK_TAGS:
            self.lines.append([])

    def handle_data(self, data: str) -> None:
        (self.title if self._in_title else self.lines[-1]).append(data)


def recorded_page(name: str, url: str, status: int) -> PageSignals:
    page = RecordedPage()
    page.feed((CHALLENGE_PAGES / name).read_text(encoding="utf-8"))
    collapsed = (" ".join("".join(line).split()) for line in page.lines)
    body = "\n".join(line for line in collapsed if line)
    return replace(
        signals(
            url=url,
            title=" ".join("".join(page.title).split()),
            status=status,
            frames=(url,),
            body=body,
        ),
        link_count=page.links,
        control_count=page.controls,
    )


STRATIS_CHECK = recorded_page(
    "nginx-lua-anti-ddos-stratis.html", "https://www.ghu-paris.fr/", 418
)
CHECK_WORDING_PAGES: dict[str, tuple[str, ...]] = {
    "fr_resend_code": (
        "Vérification de votre identité - Example",
        "Saisissez le code reçu par SMS.",
        "Veuillez patienter jusqu'à 30 secondes avant de demander un nouveau code.",
        "Renvoyer le code",
    ),
    "fr_login_throttle": (
        "Connexion - Example",
        "Trop de tentatives de connexion.",
        "Veuillez patienter jusqu'à 60 secondes avant de réessayer.",
    ),
    "fr_download_countdown": (
        "Téléchargement - Example",
        "Votre téléchargement va commencer.",
        "Veuillez patienter jusqu'à 10 secondes ...",
        "Cliquez ici si le téléchargement ne démarre pas.",
    ),
    "fr_short_post": (
        "Message étrange sur un site - Forum",
        "En ouvrant le site j'ai « Nous vérifions que vous n'êtes pas un robot.",
        "Veuillez patienter jusqu'à 3 secondes ... » C'est normal ?",
    ),
    "en_resend_code": (
        "Verify your identity - Example",
        "Enter the code we sent by SMS.",
        "Please wait up to 30 seconds before requesting a new code.",
        "Resend code",
    ),
    "en_login_throttle": (
        "Sign in - Example",
        "Too many sign-in attempts.",
        "Please allow up to 60 seconds before trying again.",
    ),
    "en_download_countdown": (
        "Download - Example",
        "Your download will start shortly.",
        "Please allow up to 10 seconds…",
        "Click here if the download does not start.",
    ),
    "en_short_post": (
        "Odd page on a site - Forum",
        "I keep seeing “Checking your browser.",
        "Please wait a moment while we verify your request.",
        "Please allow up to 5 seconds…” Is that normal?",
    ),
}


class AntiDdosCheckTests(unittest.TestCase):
    def test_the_recorded_check_page_is_an_automatic_challenge(self) -> None:
        self.assertEqual(
            "Nous vérifions que vous n'êtes pas un robot.\n"
            "Veuillez patienter jusqu'à 3 secondes ...",
            "\n".join(STRATIS_CHECK.body_prefix.splitlines()[1:3]),
        )
        result = classify(STRATIS_CHECK)
        self.assertEqual(
            (PageClass.CHALLENGE, "nginx_lua_anti_ddos", "nginx_lua_anti_ddos_title"),
            triple(result),
        )
        self.assertIs(ChallengeKind.AUTOMATIC, result.challenge_kind)

    def test_the_recorded_check_text_under_another_title_is_not_a_challenge(
        self,
    ) -> None:
        result = classify(
            replace(STRATIS_CHECK, title="Message étrange sur un site - Forum")
        )
        self.assertNotIn(result.page_class, SUSPECT_CLASSES)

    def test_ordinary_pages_with_the_check_wording_are_not_challenges(self) -> None:
        for name, (title, *lines) in CHECK_WORDING_PAGES.items():
            with self.subTest(page=name):
                result = classify(signals(title=title, body="\n".join(lines)))
                self.assertNotIn(result.page_class, SUSPECT_CLASSES)
                self.assertNotEqual("nginx_lua_anti_ddos", result.vendor)

    def test_the_content_page_behind_the_check_is_ok(self) -> None:
        body = (
            "Aller au contenu principal\n"
            "Accueil\n"
            "Trouver un lieu de soins\n"
            "Prendre rendez-vous\n"
            "Actualités\n"
            "Veuillez patienter pendant le chargement de la carte.\n"
            "Le GHU Paris psychiatrie & neurosciences accueille les "
            "patients dans plus de 100 lieux de soins à Paris."
        )
        result = classify(
            signals(
                url="https://www.example.fr/",
                title="GHU Paris psychiatrie & neurosciences",
                body=body,
            )
        )
        self.assertEqual(PageClass.OK, result.page_class)
        self.assertEqual((), result.flags)


class ClassifierPrecedenceTests(unittest.TestCase):
    def test_blocked_beats_challenge(self) -> None:
        result = classify(signals(title="Just a moment...", body=CLOUDFLARE_BLOCK))
        self.assertEqual(
            (PageClass.BLOCKED, "cloudflare", "cloudflare_blocked_text"), triple(result)
        )

    def test_challenge_beats_verification_consent_and_error(self) -> None:
        result = classify(
            signals(
                status=503,
                title="Your privacy choices",
                body="Verify your identity\nPerforming security verification",
            )
        )
        self.assertEqual(PageClass.CHALLENGE, result.page_class)

    def test_verification_beats_consent_and_consent_beats_error(self) -> None:
        both = classify(
            signals(title="Your privacy choices", body="Verify your account")
        )
        self.assertEqual(PageClass.VERIFICATION, both.page_class)
        consent = classify(signals(status=500, title="Your privacy choices"))
        self.assertEqual(PageClass.CONSENT, consent.page_class)

    def test_the_first_rule_in_registry_order_wins_within_a_class(self) -> None:
        result = classify(
            signals(url="https://accounts.google.com/v3/signin/challenge/pwd")
        )
        self.assertEqual("google_account_challenge_url", result.rule)
        order = [rule.name for rule in CONTENT_RULES]
        self.assertLess(
            order.index("google_account_challenge_url"),
            order.index("account_verification_url"),
        )

    def test_content_rules_beat_status_rules(self) -> None:
        result = classify(signals(status=403, title="Just a moment..."))
        self.assertEqual(
            (PageClass.CHALLENGE, "cloudflare", "cloudflare_challenge_title"),
            triple(result),
        )

    def test_vendor_cookies_attribute_a_forbidden_status_before_the_generic_rule(
        self,
    ) -> None:
        generic = classify(signals(status=403))
        attributed = classify(signals(status=403, cookies=("datadome",)))
        self.assertEqual("http_403_status", generic.rule)
        self.assertEqual("datadome_cookie_forbidden", attributed.rule)

    def test_a_valid_abck_does_not_attribute_a_forbidden_status_to_akamai(self) -> None:
        result = classify(signals(status=403, cookies=("_abck",), abck=AbckState.VALID))
        self.assertEqual("origin_or_waf", result.vendor)

    def test_rules_are_skipped_when_the_block_exceeds_their_limit(self) -> None:
        phrase = "Press & Hold"
        self.assertEqual(PageClass.CHALLENGE, classify(signals(body=phrase)).page_class)
        self.assertEqual(
            PageClass.OK,
            classify(signals(body=phrase, body_length=1_000_000)).page_class,
        )

    def test_rules_are_skipped_when_their_exclusion_pattern_matches(self) -> None:
        self.assertEqual(
            PageClass.CHALLENGE, classify(signals(body="I'm not a robot")).page_class
        )
        self.assertEqual(
            PageClass.OK,
            classify(signals(body="I'm not a robot\nPassword")).page_class,
        )


VENDOR_NAMES: tuple[str, ...] = (
    "DataDome",
    "datadome captcha",
    "geo.captcha-delivery.com",
    "captcha-delivery.com/interstitial",
    "dd-captcha",
    "Cloudflare",
    "challenges.cloudflare.com",
    "cf-turnstile",
    "Cloudflare Error 1020",
    "/cdn-cgi/challenge-platform",
    "Akamai",
    "errors.edgesuite.net",
    "Imperva Incapsula incident ID",
    "_Incapsula_Resource",
    "Sucuri Website Firewall",
    "PerimeterX",
    "HUMAN Security",
    "perimeterx.net",
    "px-cdn.net",
    "px-captcha",
    "/px/captcha",
    "Kasada",
    "KPSDK",
    "x-kpsdk-ct",
    "hCaptcha",
    "hcaptcha challenge",
    "newassets.hcaptcha.com",
    "Arkose Labs",
    "FunCaptcha",
    "reCAPTCHA",
    "google.com/recaptcha/api2/bframe",
    "GeeTest",
    "geetest_",
    "AWS WAF",
    "awswaf",
    "aws-waf-token",
    "AwsWafIntegration",
    "Vercel Security Checkpoint",
    "Protected by Anubis",
    "amazon.com/errors/validateCaptcha",
)


def search_url(engine: str, query: str) -> str:
    return f"https://{engine}/?q={quote_plus(query)}&raw={query}"


class VendorMentionTests(unittest.TestCase):
    def test_a_results_page_that_mentions_a_vendor_is_ok(self) -> None:
        for engine in ("duckduckgo.com", "www.bing.com"):
            for name in VENDOR_NAMES:
                url = search_url(engine, name)
                page = signals(
                    url=url,
                    title=f"{name} at DuckDuckGo",
                    frames=(url,),
                    body=f"Results for {name}\n{name} bot protection explained",
                )
                with self.subTest(engine=engine, name=name):
                    self.assertEqual(PageClass.OK, classify(page).page_class)

    def test_an_article_or_doc_that_mentions_a_vendor_is_ok(self) -> None:
        for name in VENDOR_NAMES:
            url = f"https://docs.example.com/guides/{name}"
            page = signals(
                url=url,
                title=f"How {name} works",
                frames=(url, "https://www.youtube.com/embed/clip"),
                body=f"How {name} works\nThis guide covers {name} in depth.",
            )
            with self.subTest(name=name):
                self.assertEqual(PageClass.OK, classify(page).page_class)

    def test_a_child_frame_whose_query_names_a_vendor_is_not_its_challenge(
        self,
    ) -> None:
        for name in VENDOR_NAMES:
            frame = f"https://widgets.example.com/search?q={name}"
            with self.subTest(name=name):
                self.assertEqual(
                    PageClass.OK, classify(signals(frames=(frame,))).page_class
                )

    def test_vendor_frames_still_classify_when_served_from_the_vendor_origin(
        self,
    ) -> None:
        for frame, rule in (
            (
                "https://geo.captcha-delivery.com/captcha/?cid=x",
                "datadome_captcha_delivery",
            ),
            (
                "https://geo.captcha-delivery.com/interstitial/?cid=x",
                "datadome_interstitial_frame",
            ),
            (
                "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/b/turnstile/if/",
                "cloudflare_turnstile_widget",
            ),
            (
                "http://challenges.cloudflare.com.localhost:8080/challenge/frame",
                "cloudflare_turnstile_widget",
            ),
            (
                "https://newassets.hcaptcha.com/captcha/v1/abc/static/hcaptcha.html#frame=challenge",
                "hcaptcha_challenge",
            ),
            (
                "https://www.google.com/recaptcha/enterprise/anchor?k=x",
                "recaptcha_challenge_frame",
            ),
            ("https://static.geetest.com/v4/geetest_box.html", "geetest_captcha"),
            ("https://shop.example/149e/2d20/fp?x-kpsdk-v=j-1.0.0", "kasada_text"),
        ):
            with self.subTest(frame=frame):
                self.assertEqual(rule, classify(signals(frames=(frame,))).rule)

    def test_the_page_url_is_not_read_as_a_child_frame(self) -> None:
        url = "https://geo.captcha-delivery.com/captcha/?cid=x"
        self.assertEqual(
            PageClass.OK, classify(signals(url=url, frames=(url,))).page_class
        )

    def test_vendor_markers_in_the_page_url_need_their_real_position(self) -> None:
        for url, rule in (
            ("https://shop.example/item?__cf_chl_tk=abc", "cloudflare_challenge_url"),
            (
                "https://shop.example/cdn-cgi/challenge-platform/h/g/orchestrate",
                "cloudflare_challenge_url",
            ),
            ("https://shop.example/_Incapsula_Resource?x=1", "imperva_incapsula_url"),
            ("https://captcha.px-cdn.net/x", "perimeterx_url"),
            ("https://www.amazon.co.uk/ap/cvf/request", "amazon_validatecaptcha_url"),
        ):
            with self.subTest(url=url):
                self.assertEqual(rule, classify(signals(url=url)).rule)

    def test_real_block_pages_keep_their_vendor_evidence(self) -> None:
        for body, rule in (
            (
                "Access denied\nError code 1020\nCloudflare Ray ID: 7d0f6a1c9b2e3f4a",
                "cloudflare_blocked_text",
            ),
            (
                "Access Denied\nhttps://errors.edgesuite.net/18.2d351ab8.1557333295.a4e16ab",
                "akamai_reference_text",
            ),
            (
                "Request unsuccessful. Incapsula incident ID: 123000-456",
                "imperva_incapsula_text",
            ),
            ("Sucuri WebSite Firewall - Access Denied", "sucuri_text"),
        ):
            with self.subTest(rule=rule):
                self.assertEqual(rule, classify(signals(body=body)).rule)


class ProtectionCookieTests(unittest.TestCase):
    def test_abck_validity_is_read_from_the_sensor_status_marker(self) -> None:
        self.assertEqual(AbckState.ABSENT, abck_state(None))
        self.assertEqual(AbckState.VALID, abck_state("A~0~B~C"))
        self.assertEqual(AbckState.INVALID, abck_state("A~-1~B~C"))
        self.assertEqual(AbckState.UNKNOWN, abck_state("opaque"))

    def test_only_known_protection_cookie_names_are_kept(self) -> None:
        names = (
            "session",
            "datadome",
            "_px3",
            "incap_ses_1_2",
            "cf_clearance",
            "theme",
            "_abck",
        )
        self.assertEqual(
            ("_abck", "_px3", "cf_clearance", "datadome", "incap_ses_1_2"),
            protection_cookie_names(names),
        )
        self.assertIn("_abck", PROTECTION_COOKIE_PATTERNS)


class ClassificationBudgetTests(unittest.IsolatedAsyncioTestCase):
    async def test_signals_read_within_budget_are_classified(self) -> None:
        async def read() -> PageSignals:
            return signals(title="Just a moment...")

        result = await classify_within_budget(read, 1.0)
        self.assertEqual("cloudflare_challenge_title", result.rule)

    async def test_a_read_that_exceeds_the_budget_records_unclassified(self) -> None:
        cancelled = asyncio.Event()

        async def read() -> PageSignals:
            try:
                await asyncio.sleep(30)
            except asyncio.CancelledError:
                cancelled.set()
                raise
            return signals()

        loop = asyncio.get_running_loop()
        started = loop.time()
        result = await classify_within_budget(read, 0.02)

        self.assertEqual(UNCLASSIFIED, result)
        self.assertLess(loop.time() - started, 1.0)
        self.assertTrue(cancelled.is_set())

    async def test_a_failing_read_records_unclassified(self) -> None:
        async def read() -> PageSignals:
            raise RuntimeError("page vanished")

        self.assertEqual(UNCLASSIFIED, await classify_within_budget(read, 1.0))

    async def test_an_exhausted_budget_skips_the_read(self) -> None:
        reads: list[None] = []

        async def read() -> PageSignals:
            reads.append(None)
            return signals()

        self.assertEqual(UNCLASSIFIED, await classify_within_budget(read, 0.0))
        self.assertEqual([], reads)


if __name__ == "__main__":
    unittest.main()
