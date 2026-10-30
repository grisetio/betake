from __future__ import annotations

import asyncio
import ipaddress
import re
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from enum import StrEnum
from fnmatch import fnmatchcase
from typing import Final
from urllib.parse import urlsplit

from publicsuffixlist import PublicSuffixList

LOOPBACK_SITE: Final[str] = "<loopback>"
PRIVATE_SITE: Final[str] = "<private>"
MAX_SITE_LENGTH: Final[int] = 253
BODY_PREFIX_LIMIT: Final[int] = 8_192
INTERSTITIAL_MAX_LINKS: Final[int] = 8
INTERSTITIAL_MAX_CONTROLS: Final[int] = 20
INTERSTITIAL_MAX_CHARS: Final[int] = 2_500
CONFIRMING_STATUSES: Final[frozenset[int]] = frozenset({403, 405, 429, 503})
HTML_CONTENT_TYPES: Final[frozenset[str]] = frozenset(
    {"text/html", "application/xhtml+xml"}
)
CLASSIFICATION_BUDGET_SECONDS: Final[float] = 0.25
_HTTP_SCHEMES: Final[frozenset[str]] = frozenset({"http", "https"})
_PRIVATE_SUFFIXES: Final[tuple[str, ...]] = (
    "local",
    "internal",
    "lan",
    "localdomain",
    "home.arpa",
)
_SUFFIX_LIST: Final[PublicSuffixList] = PublicSuffixList()


class PageClass(StrEnum):
    OK = "ok"
    REFUSED = "refused"
    CHALLENGE = "challenge"
    BLOCKED = "blocked"
    CONSENT = "consent"
    VERIFICATION = "verification"
    ERROR = "error"
    UNCLASSIFIED = "unclassified"


class ChallengeKind(StrEnum):
    AUTOMATIC = "automatic"
    CHECKBOX = "checkbox"
    PUZZLE = "puzzle"


class ChallengeOutcome(StrEnum):
    CLEARED_AUTOMATICALLY = "cleared_automatically"
    CLEARED_BY_CLICK = "cleared_by_click"
    UNRESOLVED = "unresolved"


CLEARED_OUTCOMES: Final[frozenset[ChallengeOutcome]] = frozenset(
    {ChallengeOutcome.CLEARED_AUTOMATICALLY, ChallengeOutcome.CLEARED_BY_CLICK}
)


class Zone(StrEnum):
    TITLE = "title"
    URL = "url"
    BODY = "body"
    FRAME = "frame"


class Evidence(StrEnum):
    VENDOR = "vendor"
    WORDING = "wording"


_ZONE_EVIDENCE: Final[dict[Zone, Evidence]] = {
    Zone.TITLE: Evidence.WORDING,
    Zone.BODY: Evidence.WORDING,
    Zone.URL: Evidence.VENDOR,
    Zone.FRAME: Evidence.VENDOR,
}


class AbckState(StrEnum):
    ABSENT = "absent"
    VALID = "valid"
    INVALID = "invalid"
    UNKNOWN = "unknown"


CLASS_PRECEDENCE: Final[tuple[PageClass, ...]] = (
    PageClass.REFUSED,
    PageClass.BLOCKED,
    PageClass.CHALLENGE,
    PageClass.VERIFICATION,
    PageClass.CONSENT,
    PageClass.ERROR,
)


SUSPECT_CLASSES: Final[frozenset[PageClass]] = frozenset(
    {PageClass.REFUSED, PageClass.CHALLENGE, PageClass.BLOCKED}
)


CHALLENGE_KIND_SEVERITY: Final[tuple[ChallengeKind, ...]] = (
    ChallengeKind.AUTOMATIC,
    ChallengeKind.CHECKBOX,
    ChallengeKind.PUZZLE,
)


@dataclass(frozen=True, slots=True)
class PageSignals:
    url: str
    title: str
    status: int | None
    frame_urls: tuple[str, ...]
    cookie_names: tuple[str, ...]
    abck_state: AbckState
    body_prefix: str
    body_length: int
    link_count: int = 0
    control_count: int = 0
    content_type: str = "text/html"


@dataclass(frozen=True, slots=True)
class Classification:
    page_class: PageClass
    vendor: str | None = None
    rule: str | None = None
    flags: tuple[str, ...] = ()
    challenge_kind: ChallengeKind | None = None


UNCLASSIFIED: Final[Classification] = Classification(PageClass.UNCLASSIFIED)


@dataclass(frozen=True, slots=True)
class Rule:
    name: str
    vendor: str
    page_class: PageClass | None
    zone: Zone | None = None
    pattern: re.Pattern[str] | None = None
    exclude: re.Pattern[str] | None = None
    max_block_chars: int | None = None
    statuses: frozenset[int] = frozenset()
    cookies: tuple[str, ...] = ()
    abck: AbckState | None = None
    challenge_kind: ChallengeKind | None = None
    evidence: Evidence = Evidence.VENDOR


def _content(
    name: str,
    vendor: str,
    page_class: PageClass | None,
    zone: Zone,
    pattern: str,
    *,
    flags: str = "i",
    max_block_chars: int | None = None,
    exclude: str | None = None,
    kind: ChallengeKind | None = None,
) -> Rule:
    compiled_flags = sum(
        {"i": re.IGNORECASE, "m": re.MULTILINE}[flag] for flag in flags
    )
    return Rule(
        name,
        vendor,
        page_class,
        zone,
        re.compile(pattern, compiled_flags),
        None if exclude is None else re.compile(exclude, compiled_flags),
        max_block_chars,
        challenge_kind=kind,
        evidence=_ZONE_EVIDENCE[zone],
    )


def _origin(domains: str, path: str = "(?:[/?#]|$)") -> str:
    return f"^https?://(?:[^/?#]*\\.)?(?:{domains})(?:[.:][^/?#]*)?{path}"


def _status(
    name: str,
    vendor: str,
    page_class: PageClass,
    statuses: range | tuple[int, ...],
    *,
    cookies: tuple[str, ...] = (),
    abck: AbckState | None = None,
) -> Rule:
    return Rule(
        name,
        vendor,
        page_class,
        statuses=frozenset(statuses),
        cookies=cookies,
        abck=abck,
    )


_SPACE: Final[str] = "[ \\t]+"
_AGENTS: Final[str] = (
    "(?:unauthori[sz]ed )?(?:automated|AI|artificial intelligence|third.party AI) "
    "agents?(?: (?:or|and) (?:AI )?(?:assistants|bots))?"
)
_PLACE: Final[str] = "(?:this|our) (?:site|website|service|store|app|platform)"
_NOTICE_END: Final[str] = "[ \\t]*[.!]?[ \\t]*$"


def _notice_line(*sentences: str) -> str:
    return "|".join(
        f"^[ \\t]*{sentence.replace(' ', _SPACE)}{_NOTICE_END}"
        for sentence in sentences
    )


CONTENT_RULES: Final[tuple[Rule, ...]] = (
    _content(
        "amazon_unauthorized_agent_text",
        "amazon",
        PageClass.REFUSED,
        Zone.BODY,
        _notice_line(
            "(?:Continued )?access by an? unauthori[sz]ed AI agents? violates "
            "Amazon.s Conditions of Use"
        ),
        flags="im",
        max_block_chars=4000,
    ),
    _content(
        "agent_refusal_text",
        "site",
        PageClass.REFUSED,
        Zone.BODY,
        _notice_line(
            f"{_AGENTS} (?:are|is) not (?:permitted|allowed)"
            f"(?: (?:on|to use|to access) {_PLACE})?",
            f"(?:Continued )?(?:access|use) (?:(?:to|of) {_PLACE} )?by (?:an? )?"
            f"{_AGENTS} (?:is|are) (?:not permitted|not allowed|prohibited)",
            f"We do not (?:permit|allow) {_AGENTS}"
            '(?: to [^\\n.,;:!?|"\u201c\u201d\u2013\u2014\u00b7]{1,80}\\.)?',
        ),
        flags="im",
        max_block_chars=2500,
    ),
    _content(
        "google_sorry_url",
        "google",
        PageClass.CHALLENGE,
        Zone.URL,
        "^https?://[^/]*google\\.[a-z.]+/sorry/",
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "google_unusual_traffic_text",
        "google",
        PageClass.CHALLENGE,
        Zone.BODY,
        "unusual traffic from your computer network|Our systems have detected unusual traffic",
        max_block_chars=6000,
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "google_consent_url",
        "google",
        PageClass.CONSENT,
        Zone.URL,
        "^https?://(consent\\.(google|youtube)\\.[a-z.]+|[^/]*google\\.[a-z.]+/consent)",
    ),
    _content(
        "google_consent_text",
        "google",
        PageClass.CONSENT,
        Zone.BODY,
        "Before you continue to (Google|YouTube)|Avant d.acc.der . (Google|YouTube)|Bevor Sie zu (Google|YouTube)",
        max_block_chars=4000,
    ),
    _content(
        "google_account_challenge_url",
        "google",
        PageClass.VERIFICATION,
        Zone.URL,
        "^https?://accounts\\.google\\.[a-z.]+/(signin/v2/challenge|v3/signin/challenge|signin/rejected|signin/confirmidentifier|speedbump)",
    ),
    _content(
        "google_verify_its_you_text",
        "google",
        PageClass.VERIFICATION,
        Zone.BODY,
        "Verify it.s you|Confirm it.s you|Confirmez que c.est bien vous|V.rifiez qu.il s.agit bien de vous|This browser or app may not be secure|Couldn.t sign you in",
        max_block_chars=2500,
    ),
    _content(
        "cloudflare_challenge_title",
        "cloudflare",
        PageClass.CHALLENGE,
        Zone.TITLE,
        "^(Just a moment\\.\\.\\.|Un instant\\.\\.\\.|Einen Moment[^.]*\\.\\.\\.|Un momento[^.]*\\.\\.\\.|Attention Required! \\| Cloudflare|Checking your browser[^.]*|V.rification de s.curit.)$",
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "cloudflare_challenge_url",
        "cloudflare",
        PageClass.CHALLENGE,
        Zone.URL,
        "[?&]__cf_chl_(rt_tk|tk|jschl_tk|f_tk)=|^https?://[^/?#]+/cdn-cgi/challenge-platform/|"
        + _origin("challenges\\.cloudflare\\.com"),
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "cloudflare_security_verification_text",
        "cloudflare",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Performing security verification|Verify you are human by completing the action below|needs to review the security of your connection|Checking if the site connection is secure|Verifying you are human\\. This may take a few seconds|This website uses a security service to protect against malicious bots",
        max_block_chars=6000,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "cloudflare_turnstile_widget",
        "cloudflare",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("challenges\\.cloudflare\\.com"),
        max_block_chars=3000,
        kind=ChallengeKind.CHECKBOX,
    ),
    _content(
        "cloudflare_blocked_text",
        "cloudflare",
        PageClass.BLOCKED,
        Zone.BODY,
        "Sorry, you have been blocked|used Cloudflare to restrict access|You are being rate limited|Error (code )?(1005|1006|1010|1012|1015|1020)\\b[\\s\\S]*Ray ID: ?[0-9a-f]{16}",
        max_block_chars=6000,
    ),
    _content(
        "datadome_interstitial_frame",
        "datadome",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("captcha-delivery\\.com", "/interstitial"),
        max_block_chars=8000,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "datadome_captcha_delivery",
        "datadome",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("captcha-delivery\\.com"),
        max_block_chars=8000,
        exclude="captcha-delivery\\.com/interstitial",
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "datadome_device_check_frame",
        "datadome_probable",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Verifying the device\\.\\.\\.|The requested content will be available after verification",
        max_block_chars=3000,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "datadome_access_restricted_frame",
        "datadome_probable",
        PageClass.BLOCKED,
        Zone.BODY,
        "Access is temporarily restricted|Access to this page has been denied because we believe you are using automation tools|We detected unusual activity from your device or network",
        max_block_chars=6000,
    ),
    _content(
        "datadome_blocked_text",
        "datadome",
        PageClass.BLOCKED,
        Zone.BODY,
        "Please enable JS and disable any ad blocker",
        max_block_chars=2500,
    ),
    _content(
        "akamai_reference_text",
        "akamai",
        PageClass.BLOCKED,
        Zone.BODY,
        'Reference #\\d+\\.[0-9a-f]+\\.\\d+\\.[0-9a-f]+|errors\\.edgesuite\\.net/\\d+\\.[0-9a-f]+\\.\\d+\\.[0-9a-f]+|You don.t have permission to access "https?://[^"]*" on this server',
        max_block_chars=3000,
    ),
    _content(
        "akamai_access_denied_title",
        "akamai",
        PageClass.BLOCKED,
        Zone.TITLE,
        "^Access Denied$",
    ),
    _content(
        "imperva_incapsula_text",
        "imperva",
        PageClass.BLOCKED,
        Zone.BODY,
        "Pardon Our Interruption|Incapsula incident ID: ?\\d",
        max_block_chars=4000,
    ),
    _content(
        "imperva_incapsula_url",
        "imperva",
        PageClass.CHALLENGE,
        Zone.URL,
        "^https?://[^/?#]+/_Incapsula_Resource",
    ),
    _content(
        "sucuri_text",
        "sucuri",
        PageClass.BLOCKED,
        Zone.BODY,
        "Access Denied - Sucuri Website Firewall|Sucuri Website Firewall - Access Denied",
        max_block_chars=4000,
    ),
    _content(
        "kasada_text",
        "kasada",
        PageClass.CHALLENGE,
        Zone.FRAME,
        "[?&](x-kpsdk-[a-z]+|KPSDK)([=&#]|$)",
        max_block_chars=4000,
    ),
    _content(
        "awswaf_captcha",
        "aws_waf",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Solve the puzzle to continue",
        max_block_chars=6000,
    ),
    _content(
        "awswaf_captcha_frame",
        "aws_waf",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("awswaf\\.com"),
        max_block_chars=6000,
    ),
    _content(
        "vercel_checkpoint",
        "vercel",
        PageClass.CHALLENGE,
        Zone.TITLE,
        "^Vercel Security Checkpoint$",
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "vercel_checkpoint_text",
        "vercel",
        PageClass.CHALLENGE,
        Zone.BODY,
        "We.re verifying your browser",
        max_block_chars=4000,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "anubis_pow",
        "anubis",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Making sure you.re not a bot",
        max_block_chars=2500,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "perimeterx_press_hold",
        "perimeterx",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Press (&|&amp;) Hold|It.s Time for a Human Check|Please verify you are a human",
        max_block_chars=2500,
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "perimeterx_url",
        "perimeterx",
        PageClass.CHALLENGE,
        Zone.URL,
        _origin("perimeterx\\.net|px-cdn\\.net") + "|^https?://[^/?#]+/px/captcha",
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "amazon_robot_check_text",
        "amazon",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Sorry, we just need to make sure you.re not a robot|Enter the characters you see below|Type the characters you see in this image|To discuss automated access to Amazon data",
        max_block_chars=4000,
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "amazon_validatecaptcha_url",
        "amazon",
        PageClass.CHALLENGE,
        Zone.URL,
        "^https?://[^/?#]*amazon\\.[a-z.]+/(errors/validateCaptcha|ap/cvf|ap/captcha)",
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "hcaptcha_challenge",
        "hcaptcha",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("newassets\\.hcaptcha\\.com"),
        max_block_chars=2500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "hcaptcha_challenge_text",
        "hcaptcha",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Please complete the security check|Select all images",
        max_block_chars=2500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "recaptcha_image_grid",
        "recaptcha",
        PageClass.CHALLENGE,
        Zone.BODY,
        "recaptcha challenge expires|Select all (images|squares) with",
        max_block_chars=1500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "recaptcha_challenge",
        "recaptcha",
        PageClass.CHALLENGE,
        Zone.BODY,
        "I.m not a robot|I am not a robot|Je ne suis pas un robot",
        max_block_chars=1500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
        kind=ChallengeKind.CHECKBOX,
    ),
    _content(
        "recaptcha_challenge_frame",
        "recaptcha",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("google\\.[a-z.]+", "/recaptcha/(api2|enterprise)/(bframe|anchor)"),
        max_block_chars=2500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
        kind=ChallengeKind.CHECKBOX,
    ),
    _content(
        "geetest_captcha",
        "geetest",
        PageClass.CHALLENGE,
        Zone.FRAME,
        _origin("geetest\\.com"),
        max_block_chars=3000,
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "brave_search_pow",
        "brave",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Verifying you.re not a bot|Switch to traditional CAPTCHA",
        max_block_chars=1200,
        kind=ChallengeKind.AUTOMATIC,
    ),
    _content(
        "bot_check_title",
        "unidentified",
        PageClass.CHALLENGE,
        Zone.TITLE,
        "^(Bot check|Human Verification|Verifying Connection|Security check( \\|.*)?|Are you a robot\\??|Robot Check|Captcha|CAPTCHA|Please verify you are a human|Verification Required|Access to this page has been denied|Verify your identity|One more step|DDoS protection by .*)$",
    ),
    _content(
        "duckduckgo_anomaly_challenge",
        "duckduckgo",
        PageClass.CHALLENGE,
        Zone.BODY,
        "bots use DuckDuckGo too|Select all squares containing a duck",
        max_block_chars=3000,
        kind=ChallengeKind.PUZZLE,
    ),
    _content(
        "bing_solve_challenge_text",
        "microsoft_bing",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Veuillez r.soudre le d.fi ci-dessous|Please solve the challenge below to continue",
        max_block_chars=3000,
        kind=ChallengeKind.CHECKBOX,
    ),
    _content(
        "bot_check_text",
        "unidentified",
        PageClass.CHALLENGE,
        Zone.BODY,
        "Let.s confirm you are human|Complete the security check before|confirm you are (a )?human|verify (that )?you are (a )?human|Verifying your connection|Verification successful\\. You will now be taken|automated (queries|requests)|suspicious activity from your|not a robot|are you a robot|verify you.re (a )?human",
        max_block_chars=1500,
        exclude='textbox "|combobox "|Message|E-?mail|Password|Mot de passe|Envoyer|Submit',
    ),
    _content(
        "http_403_title",
        "origin_or_waf",
        PageClass.BLOCKED,
        Zone.TITLE,
        "(^|\\| |- |: )(403( Error)?|403 Forbidden|Forbidden|HTTP 403|Error 403|Access Forbidden)( Error)?( \\|.*)?$",
    ),
    _content(
        "http_429_title",
        "origin_or_waf",
        PageClass.BLOCKED,
        Zone.TITLE,
        "(^|\\| |- )(429( Too Many Requests| Error)?|Too Many Requests|Error 429)( \\|.*)?$",
    ),
    _content(
        "http_403_text",
        "origin_or_waf",
        PageClass.BLOCKED,
        Zone.BODY,
        "Access Denied \\(Error 403\\)|^403 Forbidden$|^HTTP ERROR 403|You don.t have permission to access this resource|Access to this page is forbidden|Your access to this (site|page) has been (limited|blocked|denied)|Request blocked|^You have been blocked|Vous avez .t. bloqu|\\(HTTP 403\\)",
        flags="im",
        max_block_chars=2500,
    ),
    _content(
        "http_429_text",
        "origin_or_waf",
        PageClass.BLOCKED,
        Zone.BODY,
        "429 Too Many Requests|Too many requests|You have exceeded the rate limit|rate limit exceeded|HTTP ERROR 429",
        max_block_chars=2500,
    ),
    _content(
        "ip_blocked_text",
        "origin_or_waf",
        PageClass.BLOCKED,
        Zone.BODY,
        "Your IP (address )?(has been|is) (blocked|banned|temporarily)|IP address has been blocked|Your request has been blocked",
        max_block_chars=3000,
    ),
    _content(
        "account_verification_text",
        "account",
        PageClass.VERIFICATION,
        Zone.BODY,
        "Verify your identity|Verify your account|Confirm your identity|unusual (sign-in|login) activity|Your account (is|has been) (locked|suspended|temporarily disabled)|Enter the code (we|that we) sent|security code we sent|Check your email for a (code|link)|V.rifiez votre identit.|Confirmez votre identit.",
        max_block_chars=2500,
        exclude="Log in or sign up for",
    ),
    _content(
        "account_verification_url",
        "account",
        PageClass.VERIFICATION,
        Zone.URL,
        "/(checkpoint|challenge/(totp|ipp|pwd)|two-factor|verify-identity|identity/verify|account-locked)(/|\\?|$)",
    ),
    _content(
        "consent_wall_url",
        "consent",
        PageClass.CONSENT,
        Zone.URL,
        "^https?://consent\\.|^https?://[^/]*/(consent|cookie-consent|cookies/consent)(/|\\?|$)",
    ),
    _content(
        "consent_wall_title",
        "consent",
        PageClass.CONSENT,
        Zone.TITLE,
        "^(Before you continue.*|Avant de continuer.*|Cookie (consent|preferences|settings)|Consent|Consentement|Your privacy choices)$",
    ),
    _content(
        "cookie_banner_buttons",
        "consent",
        None,
        Zone.BODY,
        "(Accept all|Tout accepter|Accepter)[^\\n]{0,80}\\n?[^\\n]{0,80}(Reject all|Tout refuser|Refuser)",
    ),
    _content(
        "captcha_badge_or_form",
        "recaptcha",
        None,
        Zone.BODY,
        "protected by (re)?captcha|reCAPTCHA|hCaptcha",
    ),
    _content(
        "login_wall",
        "account",
        None,
        Zone.URL,
        "/(login|signin|sign-in|authwall|connexion)(/|\\?|$)",
    ),
)

STATUS_RULES: Final[tuple[Rule, ...]] = (
    _status(
        "akamai_abck_rejected",
        "akamai",
        PageClass.BLOCKED,
        (403,),
        abck=AbckState.INVALID,
    ),
    _status(
        "cloudflare_cookie_forbidden",
        "cloudflare",
        PageClass.BLOCKED,
        (403, 429),
        cookies=("cf_clearance", "__cf_bm", "__cflb"),
    ),
    _status(
        "datadome_cookie_forbidden",
        "datadome",
        PageClass.BLOCKED,
        (403, 429),
        cookies=("datadome",),
    ),
    _status(
        "perimeterx_cookie_forbidden",
        "perimeterx",
        PageClass.BLOCKED,
        (403, 429),
        cookies=("_px*",),
    ),
    _status(
        "imperva_cookie_forbidden",
        "imperva",
        PageClass.BLOCKED,
        (403, 429),
        cookies=("incap_ses_*", "visid_incap_*", "reese84"),
    ),
    _status(
        "aws_waf_cookie_forbidden",
        "aws_waf",
        PageClass.BLOCKED,
        (403, 405),
        cookies=("aws-waf-token",),
    ),
    _status("http_429_status", "origin_or_waf", PageClass.BLOCKED, (429,)),
    _status("http_403_status", "origin_or_waf", PageClass.BLOCKED, (403,)),
    _status("http_5xx_status", "origin", PageClass.ERROR, range(500, 600)),
)

CONSENT_WALL_RULES: Final[frozenset[str]] = frozenset(
    rule.name
    for rule in CONTENT_RULES
    if rule.page_class is PageClass.CONSENT and rule.zone is Zone.URL
)
RULE_NAMES: Final[frozenset[str]] = frozenset(
    rule.name for rule in (*CONTENT_RULES, *STATUS_RULES)
)
NOTE_NAMES: Final[frozenset[str]] = frozenset(
    rule.name for rule in CONTENT_RULES if rule.page_class is None
)
SUSPECT_NAMES: Final[frozenset[str]] = frozenset(
    rule.name
    for rule in CONTENT_RULES
    if rule.evidence is Evidence.WORDING and rule.page_class in SUSPECT_CLASSES
)
FLAG_NAMES: Final[frozenset[str]] = NOTE_NAMES | SUSPECT_NAMES
PROTECTION_COOKIE_PATTERNS: Final[tuple[str, ...]] = tuple(
    dict.fromkeys(
        pattern
        for rule in STATUS_RULES
        for pattern in (*rule.cookies, *(("_abck",) if rule.abck else ()))
    )
)


def abck_state(value: str | None) -> AbckState:
    if value is None:
        return AbckState.ABSENT
    if "~-1~" in value:
        return AbckState.INVALID
    if "~0~" in value:
        return AbckState.VALID
    return AbckState.UNKNOWN


def protection_cookie_names(names: tuple[str, ...]) -> tuple[str, ...]:
    return tuple(
        sorted(
            {
                name
                for name in names
                if any(
                    fnmatchcase(name, pattern) for pattern in PROTECTION_COOKIE_PATTERNS
                )
            }
        )
    )


def _zone_text(zone: Zone, signals: PageSignals) -> tuple[str, int]:
    if zone is Zone.TITLE:
        return signals.title, len(signals.title)
    if zone is Zone.URL:
        return signals.url, len(signals.url)
    if zone is Zone.BODY:
        return signals.body_prefix, signals.body_length
    text = "\n".join(
        (signals.title, signals.url, *signals.frame_urls, signals.body_prefix)
    )
    length = (
        len(signals.title)
        + len(signals.url)
        + sum(len(frame) for frame in signals.frame_urls)
        + signals.body_length
    )
    return text, length


def _child_frame_urls(signals: PageSignals) -> tuple[str, ...]:
    return tuple(url for url in signals.frame_urls if url != signals.url)


def _matches(rule: Rule, signals: PageSignals) -> bool:
    if rule.statuses and signals.status not in rule.statuses:
        return False
    if rule.cookies and not any(
        fnmatchcase(name, pattern)
        for name in signals.cookie_names
        for pattern in rule.cookies
    ):
        return False
    if rule.abck is not None and signals.abck_state is not rule.abck:
        return False
    if rule.zone is None or rule.pattern is None:
        return True
    text, length = _zone_text(rule.zone, signals)
    if (
        rule.max_block_chars is not None
        and rule.zone in {Zone.BODY, Zone.FRAME}
        and length > rule.max_block_chars
    ):
        return False
    sources = _child_frame_urls(signals) if rule.zone is Zone.FRAME else (text,)
    if not any(rule.pattern.search(source) for source in sources):
        return False
    return rule.exclude is None or rule.exclude.search(text) is None


def interstitial_shaped(signals: PageSignals) -> bool:
    return (
        signals.link_count <= INTERSTITIAL_MAX_LINKS
        and signals.control_count <= INTERSTITIAL_MAX_CONTROLS
        and signals.body_length <= INTERSTITIAL_MAX_CHARS
        and signals.content_type in HTML_CONTENT_TYPES
    )


def confirmed(rule: Rule, signals: PageSignals) -> bool:
    if rule.evidence is Evidence.VENDOR or rule.page_class not in SUSPECT_CLASSES:
        return True
    return signals.status in CONFIRMING_STATUSES or interstitial_shaped(signals)


def challenge_kind(first: Rule, matched: list[Rule]) -> ChallengeKind:
    kinds = {
        rule.challenge_kind or ChallengeKind.PUZZLE
        for rule in matched
        if rule.page_class is PageClass.CHALLENGE and rule.vendor == first.vendor
    }
    return max(kinds, key=CHALLENGE_KIND_SEVERITY.index)


def classify(signals: PageSignals) -> Classification:
    matched = [rule for rule in CONTENT_RULES if _matches(rule, signals)]
    decisive = [
        rule
        for rule in matched
        if rule.page_class is not None and confirmed(rule, signals)
    ]
    decisive_names = {rule.name for rule in decisive}
    flags = tuple(rule.name for rule in matched if rule.name not in decisive_names)
    for page_class in CLASS_PRECEDENCE:
        for rule in decisive:
            if rule.page_class is page_class:
                return Classification(
                    page_class,
                    rule.vendor,
                    rule.name,
                    flags,
                    challenge_kind(rule, decisive)
                    if page_class is PageClass.CHALLENGE
                    else None,
                )
    for rule in STATUS_RULES:
        if _matches(rule, signals):
            assert rule.page_class is not None
            return Classification(rule.page_class, rule.vendor, rule.name, flags)
    return Classification(PageClass.OK, flags=flags)


def challenge_frame_vendor(frame_url: str) -> str | None:
    return next(
        (
            rule.vendor
            for rule in CONTENT_RULES
            if rule.page_class is PageClass.CHALLENGE
            and rule.zone is Zone.FRAME
            and rule.pattern is not None
            and rule.pattern.search(frame_url) is not None
        ),
        None,
    )


async def classify_within_budget(
    read_signals: Callable[[], Awaitable[PageSignals]], budget_seconds: float
) -> Classification:
    if budget_seconds <= 0:
        return UNCLASSIFIED
    try:
        signals = await asyncio.wait_for(read_signals(), budget_seconds)
        return classify(signals)
    except Exception:  # noqa: BLE001
        return UNCLASSIFIED


def registrable_site(url: str) -> str | None:
    try:
        parts = urlsplit(url)
        host = parts.hostname
    except ValueError:
        return None
    if parts.scheme.lower() not in _HTTP_SCHEMES or not host:
        return None
    host = host.rstrip(".").lower()
    try:
        address = ipaddress.ip_address(host)
    except ValueError:
        return _registrable_name(host)
    if address.is_loopback:
        return LOOPBACK_SITE
    if address.is_private or address.is_link_local or address.is_unspecified:
        return PRIVATE_SITE
    return address.compressed


def _registrable_name(host: str) -> str | None:
    try:
        host = host.encode("idna").decode("ascii")
    except UnicodeError:
        return None
    if not host:
        return None
    if host == "localhost" or host.endswith(".localhost"):
        return LOOPBACK_SITE
    if "." not in host or any(
        host == suffix or host.endswith(f".{suffix}") for suffix in _PRIVATE_SUFFIXES
    ):
        return PRIVATE_SITE
    site = _SUFFIX_LIST.privatesuffix(host) or host
    return site if len(site) <= MAX_SITE_LENGTH else None
