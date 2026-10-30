from __future__ import annotations

from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from urllib.parse import quote_plus

from live_web.page_classifier import AbckState, PageSignals

MENTION_WORDING: dict[str, tuple[str, ...]] = {
    "amazon_unauthorized_agent_text": (
        (
            "Continued access by an unauthorized AI agent violates Amazon's "
            "Conditions of Use"
        ),
    ),
    "agent_refusal_text": (
        "AI agents are not permitted on this site",
        "We do not allow AI agents",
    ),
    "google_unusual_traffic_text": (
        "Our systems have detected unusual traffic from your computer network",
    ),
    "google_verify_its_you_text": ("Verify it's you",),
    "google_consent_text": ("Before you continue to Google",),
    "cloudflare_challenge_title": (
        "Just a moment...",
        "Attention Required! | Cloudflare",
    ),
    "cloudflare_security_verification_text": (
        "Performing security verification",
        "Verify you are human by completing the action below",
        "Checking if the site connection is secure",
    ),
    "cloudflare_blocked_text": (
        "Sorry, you have been blocked",
        "You are being rate limited",
        "Error 1020 Ray ID: 8d2f4b6a1c3e5f70",
    ),
    "datadome_device_check_frame": (
        "Verifying the device...",
        "The requested content will be available after verification",
    ),
    "datadome_access_restricted_frame": (
        "Access is temporarily restricted",
        "We detected unusual activity from your device or network",
    ),
    "datadome_blocked_text": ("Please enable JS and disable any ad blocker",),
    "akamai_reference_text": (
        "Reference #18.2d351ab8.1557333295.a4e16ab",
        'You don\'t have permission to access "http://www.example.com/" on this server',
    ),
    "akamai_access_denied_title": ("Access Denied",),
    "imperva_incapsula_text": (
        "Pardon Our Interruption",
        "Incapsula incident ID: 123000-456",
    ),
    "sucuri_text": ("Access Denied - Sucuri Website Firewall",),
    "awswaf_captcha": ("Solve the puzzle to continue",),
    "vercel_checkpoint": ("Vercel Security Checkpoint",),
    "vercel_checkpoint_text": ("We're verifying your browser",),
    "anubis_pow": ("Making sure you're not a bot",),
    "perimeterx_press_hold": (
        "Press & Hold",
        "Please verify you are a human",
        "It's Time for a Human Check",
    ),
    "amazon_robot_check_text": (
        "Sorry, we just need to make sure you're not a robot",
        "Enter the characters you see below",
    ),
    "hcaptcha_challenge_text": (
        "Please complete the security check",
        "Select all images",
    ),
    "recaptcha_image_grid": ("Select all squares with traffic lights",),
    "recaptcha_challenge": ("I'm not a robot",),
    "brave_search_pow": (
        "Verifying you're not a bot",
        "Switch to traditional CAPTCHA",
    ),
    "bot_check_title": (
        "Robot Check",
        "Human Verification",
        "One more step",
        "CAPTCHA",
    ),
    "duckduckgo_anomaly_challenge": (
        "bots use DuckDuckGo too",
        "Select all squares containing a duck",
    ),
    "bing_solve_challenge_text": ("Please solve the challenge below to continue",),
    "bot_check_text": (
        "Let's confirm you are human",
        "Verifying your connection",
        "automated queries",
        "suspicious activity from your network",
        "Are you a robot?",
    ),
    "http_403_title": ("403 Forbidden", "Forbidden"),
    "http_429_title": ("429 Too Many Requests", "Too Many Requests"),
    "http_403_text": (
        "403 Forbidden",
        "You don't have permission to access this resource",
        "Your access to this site has been limited",
        "Request blocked",
    ),
    "http_429_text": ("Too many requests", "rate limit exceeded"),
    "ip_blocked_text": (
        "Your IP address has been blocked",
        "Your request has been blocked",
    ),
    "account_verification_text": ("Verify your identity", "Enter the code we sent"),
}
SIZES: tuple[int, ...] = (1, 2, 4, 6, 9, 12)
FOOTER: tuple[str, ...] = ("About", "Help", "Terms", "Privacy", "Cookies", "Contact")
ENGINES: tuple[tuple[str, str], ...] = (
    ("duckduckgo.com", "DuckDuckGo"),
    ("www.bing.com", "Bing"),
    ("search.brave.com", "Brave Search"),
)


@dataclass(slots=True)
class _Document:
    url: str
    title: str
    lines: list[str] = field(default_factory=list)
    links: int = 0
    controls: int = 0
    content_type: str = "text/html"

    def text(self, *lines: str) -> None:
        self.lines.extend(lines)

    def link(self, *labels: str) -> None:
        self.lines.extend(labels)
        self.links += len(labels)

    def control(self, *labels: str) -> None:
        self.lines.extend(labels)
        self.controls += len(labels)

    def signals(self) -> PageSignals:
        body = "\n".join(self.lines)
        return PageSignals(
            url=self.url,
            title=self.title,
            status=200,
            frame_urls=(self.url,),
            cookie_names=(),
            abck_state=AbckState.ABSENT,
            body_prefix=body,
            body_length=len(body),
            link_count=self.links,
            control_count=self.controls,
            content_type=self.content_type,
        )


@dataclass(frozen=True, slots=True)
class MentionPage:
    rule: str
    phrase: str
    genre: str
    size: int
    signals: PageSignals


def _slug(phrase: str) -> str:
    return "-".join(
        "".join(c for c in word if c.isalnum()).lower() for word in phrase.split()
    ).strip("-")


def _said(phrase: str) -> str:
    return phrase.rstrip(".!?")


def results_page(phrase: str, size: int) -> PageSignals:
    host, engine = ENGINES[size % len(ENGINES)]
    said = _said(phrase)
    page = _Document(
        f"https://{host}/search?q={quote_plus(phrase)}", f"{phrase} at {engine}"
    )
    page.link(engine)
    page.control(phrase, "Search")
    page.link("All", "Images", "Videos", "News", "Maps", "Settings")
    page.text(f"Results for {phrase}")
    for index in range(size):
        title, snippet = (
            (phrase, f"{said}. Why have I been blocked? This website is using ...")
            if index % 3 == 0
            else (
                f"How to fix “{said}” - Example Help",
                f"Oct 23, 2026 — Users see “{said}” when they visit the site ...",
            )
            if index % 3 == 1
            else (
                f"{said} — what it means and what to do",
                f"If you keep getting {said.lower()}, clear your cookies and ...",
            )
        )
        page.link(title, f"help{index}.example.com › articles › {_slug(said)}")
        page.text(snippet)
    page.link(f"{said} fix", *FOOTER)
    return page.signals()


def forum_post(phrase: str, size: int) -> PageSignals:
    said = _said(phrase)
    heading = phrase if size % 2 == 0 else f"Getting “{said}” on every site"
    page = _Document(
        f"https://community.example.org/t/{_slug(heading)}/{4100 + size}",
        f"{heading} - Example Community",
    )
    page.link("Example Community", "Categories", "Latest", "Top")
    page.control("Log in", "Sign up", "Search")
    page.text(heading)
    page.link("alex_k")
    page.text(
        "2 hours ago",
        f"{said} is all I see when I open my bank's site. Is it my VPN?",
    )
    for index in range(size - 1):
        page.link(f"member{index}")
        page.text(
            "1 hour ago",
            f"Same here, “{said}” since this morning."
            if index % 2 == 0
            else "Try turning the VPN off and clearing cookies.",
        )
        page.control("Reply")
    page.link("Related topics", *FOOTER)
    return page.signals()


def help_article(phrase: str, size: int) -> PageSignals:
    said = _said(phrase)
    title = f"Why do I see “{said}”?" if size % 2 == 0 else "Troubleshooting access"
    page = _Document(
        f"https://help.example.com/articles/{_slug(title)}", f"{title} – Help Center"
    )
    page.link("Help Center", "Contact us")
    page.control("Search help")
    page.link("Home", "Account", "Access")
    page.text(title, "Updated 3 days ago", phrase)
    paragraphs = (
        f"You may see “{said}” after many requests in a short time.",
        "This usually clears on its own after a few minutes.",
        "Clearing cookies or switching networks can help.",
        f"If {said.lower()} keeps appearing, contact your administrator.",
    )
    page.text(*(paragraphs[index % len(paragraphs)] for index in range(size)))
    page.text("Was this article helpful?")
    page.control("Yes", "No")
    page.link("Related articles", "Signing in", *FOOTER)
    return page.signals()


def news_article(phrase: str, size: int) -> PageSignals:
    said = _said(phrase)
    title = "Sites tighten bot checks as AI agents spread"
    page = _Document(f"https://news.example/2026/10/21/{_slug(title)}", title)
    page.link("Example News", "World", "Tech", "Business", "Opinion", "Sport")
    page.control("Subscribe", "Sign in")
    page.text(title)
    page.link("A staff reporter")
    page.text(
        "October 21, 2026",
        f'Readers who sent agents to shop saw a notice: "{said}."',
        phrase if size % 2 == 0 else f"“{said}”",
    )
    page.text(*("Analysts expect more retailers to follow, and some have.",) * size)
    page.control("Share", "Copy link")
    page.link("Most read", *FOOTER)
    return page.signals()


def docs_page(phrase: str, size: int) -> PageSignals:
    title = "Testing your bot-protection pages"
    page = _Document(f"https://docs.example.dev/guides/{_slug(title)}", title)
    page.link("Example Docs", "Guides", "API reference", "Changelog")
    page.control("Search docs")
    page.text(
        title,
        "Serve this fixture to check that clients stop on a block page:",
        f"<title>{phrase}</title>" if size % 2 == 0 else f"<h1>{phrase}</h1>",
        phrase,
        f"$ curl -s https://staging.example/blocked | grep '{phrase}'",
    )
    page.control("Copy")
    page.text(*("The fixture returns status 200 so caches keep it.",) * size)
    page.link("Previous", "Next", "Edit this page", *FOOTER)
    return page.signals()


def social_post(phrase: str, size: int) -> PageSignals:
    said = _said(phrase)
    page = _Document(
        f"https://social.example/dana/status/{9000 + size}", "Dana on Example Social"
    )
    page.link("Example Social", "Home", "Explore", "Notifications", "Messages")
    page.link("Dana @dana")
    page.text("2h", f"{said} again. Third site today." if size % 2 == 0 else phrase)
    page.control(f"{12 * size} replies", f"{4 * size} reposts", f"{30 * size} likes")
    for index in range(size - 1):
        page.link(f"@reply{index}")
        page.text("1h", "Same, it is everywhere now.")
        page.control("Reply", "Repost", "Like")
    page.link(*FOOTER)
    return page.signals()


def titled_page(phrase: str, size: int) -> PageSignals:
    page = _Document(f"https://wiki.example.org/wiki/{_slug(phrase)}", phrase)
    page.link("Example Wiki", "Main page", "Random article", "Contents")
    page.control("Search")
    page.text(
        phrase,
        f"{phrase} is the title of a 2019 novel, a film, and several songs.",
    )
    page.text(*("The novel follows two siblings who leave their village.",) * size)
    page.link("Categories", "Novels", *FOOTER)
    return page.signals()


def code_listing(phrase: str, size: int) -> PageSignals:
    page = _Document(
        f"https://git.example.dev/acme/shop/blob/main/tests/fixtures/blocked{size}.html",
        f"blocked{size}.html at main · acme/shop",
    )
    page.link("acme", "shop", "Code", "Issues", "Pull requests")
    page.control("Raw", "Copy", "Blame")
    page.text(
        "<!DOCTYPE html>",
        f"<title>{phrase}</title>",
        f"<h1>{phrase}</h1>",
        f'<p class="notice">“{_said(phrase)}”</p>',
    )
    page.text(*(f"<!-- line {index} -->" for index in range(size)))
    page.link("Docs", *FOOTER)
    return page.signals()


def raw_file(phrase: str, size: int) -> PageSignals:
    page = _Document(
        f"https://raw.example.dev/acme/shop/main/tests/fixtures/blocked{size}.txt",
        f"blocked{size}.txt",
        content_type="text/plain",
    )
    page.text(phrase, *(f"line {index}" for index in range(size)))
    return page.signals()


GENRES: dict[str, Callable[[str, int], PageSignals]] = {
    "results": results_page,
    "forum_post": forum_post,
    "help_article": help_article,
    "news_article": news_article,
    "docs_page": docs_page,
    "social_post": social_post,
    "titled_page": titled_page,
    "code_listing": code_listing,
    "raw_file": raw_file,
}


def mention_pages() -> Iterator[MentionPage]:
    for rule, phrases in MENTION_WORDING.items():
        for phrase in phrases:
            for genre, build in GENRES.items():
                for size in SIZES:
                    yield MentionPage(rule, phrase, genre, size, build(phrase, size))
