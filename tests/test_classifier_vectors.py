from __future__ import annotations

import functools
import json
import os
import random
import re
import stringprep
import sys
import unicodedata
import unittest
from collections.abc import Callable, Iterable, Iterator
from contextlib import ExitStack
from pathlib import Path
from typing import Final
from unicodedata import ucd_3_2_0
from unittest import mock
from urllib.parse import urldefrag, urlsplit

import publicsuffixlist

from betake import page_classifier
from betake.page_classifier import (
    ABCK_COOKIE,
    ABCK_MARKERS,
    BODY_PREFIX_LIMIT,
    CHALLENGE_KIND_SEVERITY,
    CLASS_PRECEDENCE,
    CLEARED_OUTCOMES,
    CONFIRMING_STATUSES,
    CONSENT_WALL_RULES,
    CONTENT_RULES,
    FLAG_NAMES,
    HTML_CONTENT_TYPES,
    INTERSTITIAL_MAX_CHARS,
    INTERSTITIAL_MAX_CONTROLS,
    INTERSTITIAL_MAX_LINKS,
    LOOPBACK_SITE,
    MAX_SITE_LENGTH,
    NOTE_NAMES,
    PRIVATE_SITE,
    PROTECTION_COOKIE_PATTERNS,
    RULE_NAMES,
    STATUS_RULES,
    SUSPECT_CLASSES,
    SUSPECT_NAMES,
    AbckState,
    ChallengeKind,
    ChallengeOutcome,
    Classification,
    PageClass,
    PageSignals,
    challenge_frame_vendor,
    interstitial_shaped,
    protection_cookie_names,
)
from betake.web_addresses import UnsafeUrl, canonical_url
from tests.test_web_addresses_whatwg import fuzzed_addresses

REPOSITORY: Final = Path(__file__).resolve().parents[1]
VECTORS: Final = REPOSITORY / "fixtures" / "classifier"
CRATE_DATA: Final = REPOSITORY / "crates" / "betake-classifier" / "data"
SUFFIX_LIST_SOURCE: Final = (
    Path(publicsuffixlist.__file__).resolve().parent / "public_suffix_list.dat"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_CLASSIFIER_VECTORS"
RECORDED_MODULES: Final = (
    "tests.test_classifier_rules",
    "tests.test_challenges",
    "tests.test_wording_evidence",
    "tests.test_page_classifier",
    "tests.test_web_addresses",
)
CODE_POINTS: Final = range(sys.maxunicode + 1)
SURROGATES: Final = range(0xD800, 0xE000)
HANGUL_SYLLABLES: Final = range(0xAC00, 0xD7A4)
RANDOM_SEED: Final = 20261120
RANDOM_HOSTS: Final = 4000
RANDOM_NORMALIZATIONS: Final = 3000


def characters() -> Iterator[str]:
    return (chr(code) for code in CODE_POINTS if code not in SURROGATES)


def page(
    *,
    url: str = "https://example.com/",
    title: str = "Example",
    status: int | None = 200,
    frames: tuple[str, ...] = (),
    cookies: tuple[str, ...] = (),
    abck: AbckState = AbckState.ABSENT,
    body: str = "Welcome",
    body_length: int | None = None,
    links: int = 0,
    controls: int = 0,
    content_type: str = "text/html",
) -> PageSignals:
    return PageSignals(
        url,
        title,
        status,
        frames,
        cookies,
        abck,
        body,
        len(body) if body_length is None else body_length,
        links,
        controls,
        content_type,
    )


RAY: Final = "Ray ID: 7d0f6a1c9b2e3f4a"
TURNSTILE: Final = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/x"
EDGE_PAGES: Final[tuple[PageSignals, ...]] = (
    page(url="", title="", status=None, body=""),
    page(url="", title="", status=None, body="", body_length=0, content_type=""),
    page(title="Just a moment...\n"),
    page(title="Just a moment...\n\n"),
    page(title="Just a moment...\r\n"),
    page(title="\nJust a moment..."),
    page(title="Access Denied\n"),
    page(title="JUST A MOMENT..."),
    page(title="just a moment..."),
    page(title="Vercel Security Checkpo\u0131nt"),
    page(title="Vercel Security Checkpo\u0130nt"),
    page(title="Vercel Security Chec\u212apoint"),
    page(title="Vercel \u017fecurity Checkpoint"),
    page(title="Vercel Security Checkpoint\u0307"),
    page(title="Ver\u00e7el Security Checkpoint"),
    page(body="Plea\u017fe enable JS and disable any ad blocker"),
    page(body="Incapsula incident ID: \u0663"),
    page(body="Incapsula incident ID: \U0001e950"),
    page(body="Incapsula incident ID: \U00010d40"),
    page(body="Incapsula incident ID: \u00b2"),
    page(body="Reference #\u0661\u0662.2d351ab8.\u0661.a4e16ab"),
    page(body=f"Error 1020 {RAY}"),
    page(body=f"Error 1020\u0301 {RAY}"),
    page(body=f"Error 1020\u00b2{RAY}"),
    page(body=f"Error 1020_{RAY}"),
    page(body=f"Error 1020\u203f{RAY}"),
    page(body=f"Error 1020\u00a0{RAY}"),
    page(body=f"Error 1020\n{RAY}"),
    page(body=f"Error 1020{RAY}"),
    page(body=f"Error 10201 {RAY}"),
    page(body=f"error CODE 1015: {RAY.upper()}"),
    page(body=f"Error 1020\u00e9{RAY}"),
    page(body=f"Error 1020\U00010d40{RAY}"),
    page(body="x\n403 Forbidden\ny"),
    page(body="403 Forbidden\n"),
    page(body="403 Forbidden\n\n"),
    page(body="x403 Forbidden"),
    page(body="403 Forbidden x"),
    page(body="403 forbidden\r\nnext"),
    page(body="\nYou have been blocked"),
    page(body="Accept all" + "x" * 80 + "\n" + "y" * 80 + "Reject all"),
    page(body="Accept all" + "x" * 81 + "Reject all"),
    page(body="Accept all" + "x" * 80 + "\n\n" + "Reject all"),
    page(body="ACCEPT ALL\nREJECT ALL"),
    page(title="Security check | Example"),
    page(title="Security check\n"),
    page(title="Are you a robot?"),
    page(title="Are you a robot??"),
    page(title="DDoS protection by Example\n"),
    page(title="Example | 403 Forbidden | Example"),
    page(title="Example: Forbidden Error"),
    page(title="www.example.fr | Anti-DDoS Flood Protection and Firewall\n"),
    page(url="https://challenges.cloudflare.com"),
    page(url="https://challenges.cloudflare.com\n"),
    page(url="https://challenges.cloudflare.com\n\n"),
    page(url="HTTPS://CHALLENGES.CLOUDFLARE.COM/x"),
    page(url="https://challenges.cloudflare.com.evil.example/"),
    page(url="https://xchallenges.cloudflare.com/"),
    page(url="https://example.com/login"),
    page(url="https://example.com/login\n"),
    page(url="https://example.com/LOGIN?x"),
    page(url="https://example.com/\u0130ogin"),
    page(url="https://accounts.google.com/v3/signin/challenge/pwd"),
    page(url="https://www.google.co.uk/sorry/index"),
    page(url="https://www.\u212aoogle.com/sorry/"),
    page(frames=("",)),
    page(frames=("https://example.com/",)),
    page(frames=("https://example.com/x?KPSDK",)),
    page(frames=("https://example.com/x?KPSDK\n",)),
    page(frames=("https://example.com/x?kpsdk#",)),
    page(frames=("https://example.com/x?x-kpsdk-\u0131=1",)),
    page(frames=("https://geo.captcha-delivery.com/interstitial/",)),
    page(frames=("https://geo.captcha-delivery.com:443/captcha/",)),
    page(frames=(TURNSTILE, "https://newassets.hcaptcha.com/x")),
    page(title="Just a moment...", frames=(TURNSTILE,)),
    page(title="\u00e9" * 2900, frames=(TURNSTILE,), body="", links=40),
    page(title="\u00e9" * 2946, frames=(TURNSTILE,), body="", links=40),
    page(title="\u00e9" * 2945, frames=(TURNSTILE,), body="", links=40),
    page(title="\U0001f600" * 2945, frames=(TURNSTILE,), body="", links=40),
    page(body="Press & Hold", body_length=2500),
    page(body="Press & Hold", body_length=2501),
    page(body="Press & Hold", body_length=0),
    page(body="I'm not a robot\nE-mail"),
    page(body="I'm not a robot\nemail"),
    page(body="I'm not a robot\nE\u2011mail"),
    page(body="Sorry, you have been blocked", links=8),
    page(body="Sorry, you have been blocked", links=9),
    page(body="Sorry, you have been blocked", controls=20),
    page(body="Sorry, you have been blocked", controls=21),
    page(body="Sorry, you have been blocked", content_type="TEXT/HTML"),
    page(body="Sorry, you have been blocked", content_type="application/xhtml+xml"),
    page(body="Sorry, you have been blocked", content_type="text/html; charset=utf-8"),
    page(body="Sorry, you have been blocked", links=9, status=503),
    page(body="Sorry, you have been blocked", links=9, status=None),
    page(status=0),
    page(status=418),
    page(status=499),
    page(status=500),
    page(status=599),
    page(status=600),
    page(status=405),
    page(status=405, cookies=("aws-waf-token",)),
    page(status=429, cookies=("aws-waf-token",)),
    page(status=403, cookies=("_px",)),
    page(status=403, cookies=("_PX3",)),
    page(status=403, cookies=("px3",)),
    page(status=403, cookies=("incap_ses_",)),
    page(status=429, cookies=("visid_incap_1",)),
    page(status=429, cookies=("reese84",)),
    page(status=429, cookies=("__cflb",)),
    page(status=429, cookies=("datadome", "cf_clearance")),
    page(status=403, cookies=("\u00e9", "_px\n")),
    page(status=403, cookies=("_abck",), abck=AbckState.INVALID),
    page(status=429, cookies=("_abck",), abck=AbckState.INVALID),
    page(status=403, cookies=("_abck",), abck=AbckState.UNKNOWN),
    page(status=403, abck=AbckState.INVALID),
    page(title="Your privacy choices", body="Verify your account", status=503),
    page(title="Just a moment...", body="Please verify you are human"),
    page(title="Just a moment...", body="Select all images\nI'm not a robot"),
    page(body="Log in or sign up for Example\nVerify your identity"),
    page(body="\U0001f512 Verify your identity"),
    page(body="V\u00e9rifiez votre identit\u00e9"),
    page(body="V\u0065\u0301rifiez votre identit\u00e9"),
)

EDGE_COOKIES: Final[tuple[tuple[str, ...], ...]] = (
    (),
    ("_px", "_px", "_PX", "px"),
    ("incap_ses_", "visid_incap_", "reese84x", "_abck", "_abck2"),
    ("\u00e9", "z", "_pxé", "aws-waf-token", "cf_clearance", "__cf_bm"),
)

EDGE_URLS: Final[tuple[str, ...]] = (
    "",
    "http://",
    "https://.",
    "http://..",
    "HTTP://EXAMPLE.COM/",
    " http://example.com/",
    "\x00\x1f http://a.example.com/",
    "\thttp://ex\tample.com/",
    "http://exa\nmple.com/",
    "http://exa\rmple.com/",
    "http://example.com\x00/",
    "http://exa mple.com/",
    "hTTpS://a.example.com",
    "http+x://a.example.com/",
    "1http://a.example.com/",
    "ftp://example.com/",
    "ws://example.com/",
    "http:example.com",
    "http:/example.com",
    "http:///example.com",
    "//example.com/",
    "http://user@example.com/",
    "http://a@b@example.com/",
    "http://[::1]@example.com/",
    "http://user:pa[ss@example.com/",
    "http://user:pa]ss@example.com/",
    "http://example.com:80/",
    "http://example.com:abc/",
    "http://example.com?x",
    "http://example.com#x",
    "http://[::1]",
    "http://[::1]:x/",
    "http://[::1]x/",
    "http://x[::1]/",
    "http://[::]/",
    "http://[::ffff:127.0.0.1]/",
    "http://[::ffff:8.8.8.8]/",
    "http://[::FFFF:8.8.8.8]/",
    "http://[::ffff:10.0.0.1]/",
    "http://[::ffff:169.254.1.1]/",
    "http://[::ffff:0.0.0.0]/",
    "http://[fe80::1%25en0]/",
    "http://[fe80::1%en0]/",
    "http://[fe80::1%]/",
    "http://[fe80::1%a%b]/",
    "http://[2606:4700::1111%25En0]/",
    "http://[2606:4700::1111%a\u03a3]/",
    "http://[2606:4700::1111%\u03a3a]/",
    "http://[2606:4700::1111%a\u03a3.]/",
    "http://[2606:4700::1111%\u212a]/",
    "http://[2606:4700::1111%\u0130]/",
    "http://[2001:db8::1]/",
    "http://[2001:4860:4860::8888]/",
    "http://[2001:4860:4860:0:0:0:0:8888]/",
    "http://[2001:4860:4860:0000:0000:0000:0000:8888]/",
    "http://[2001:4860:4860:00000:0:0:0:8888]/",
    "http://[1:0:0:2:0:0:0:3]/",
    "http://[1:0:0:2:0:0:3:4]/",
    "http://[1:0:2:3:4:5:6:7]/",
    "http://[::1:2:3:4:5:6:7]/",
    "http://[1:2:3:4:5:6:7::]/",
    "http://[1:2:3:4:5:6:7:8]/",
    "http://[1:2:3:4:5:6:7:8:9]/",
    "http://[1::2::3]/",
    "http://[1:::2]/",
    "http://[:1::2]/",
    "http://[1::2:]/",
    "http://[1:2:3:4:5:6:7:8::]/",
    "http://[::1:2:3:4:5:6:7:8]/",
    "http://[12345::]/",
    "http://[::g]/",
    "http://[::\u0661]/",
    "http://[v1.x]/",
    "http://[v1.]/",
    "http://[V1.x]/",
    "http://[vz.x]/",
    "http://[1.2.3.4]/",
    "http://[::1.2.3.4]/",
    "http://[::1.2.3.04]/",
    "http://[::1.2.3]/",
    "http://[1:2:3:4:5:6:1.2.3.4]/",
    "http://[1:2:3:4:5:6:7:1.2.3.4]/",
    "http://[64:ff9b::1.2.3.4]/",
    "http://[64:ff9b:1::1]/",
    "http://[2001:20::1]/",
    "http://[2001:1::1]/",
    "http://[2001:1::3]/",
    "http://[2001:3::1]/",
    "http://[2001:4:112::1]/",
    "http://[2002::1]/",
    "http://[3fff::1]/",
    "http://[100::1]/",
    "http://[100::1:0:0:0:1]/",
    "http://[fc00::1]/",
    "http://[fe80::1]/",
    "http://[febf::1]/",
    "http://[fec0::1]/",
    "http://[ff02::1]/",
    "http://[::%25x]/",
    "http://[0:0:0:0:0:0:0:0:0]/",
    f"http://[{'0' * 40}::1]/",
    "http://127.0.0.1/",
    "http://127.255.255.255/",
    "http://0.0.0.0/",
    "http://0.1.2.3/",
    "http://192.0.0.9/",
    "http://192.0.0.10/",
    "http://192.0.0.11/",
    "http://192.0.0.170/",
    "http://100.64.0.1/",
    "http://255.255.255.255/",
    "http://224.0.0.1/",
    "http://240.0.0.1/",
    "http://198.18.0.1/",
    "http://8.8.8.8/",
    "http://01.2.3.4/",
    "http://1.2.3.256/",
    "http://1.2.3/",
    "http://1.2.3.4.5/",
    "http://1.2.3.\u0664/",
    "http://\uff11.\uff12.\uff13.\uff14/",
    "http://127.0.0.1./",
    "http://127.0.0.1../",
    "http://localhost/",
    "http://LOCALHOST./",
    "http://foo.localhost/",
    "http://localhost.example/",
    "http://localhost\u3002/",
    "http://intranet/",
    "http://printer.local/",
    "http://printer.local\u3002/",
    "http://a.lan/",
    "http://a.internal/",
    "http://a.localdomain/",
    "http://home.arpa/",
    "http://x.home.arpa/",
    "http://xlocal/",
    "http://a.xlocal/",
    "http://a\u3002/",
    "https://a.b.example.co.uk/",
    "https://co.uk/",
    "https://uk/",
    "https://www.city.kawasaki.jp/",
    "https://city.kawasaki.jp/",
    "https://a.b.kawasaki.jp/",
    "https://b.kawasaki.jp/",
    "https://kawasaki.jp/",
    "https://a.github.io/",
    "https://github.io/",
    "https://example.unknowntld/",
    "https://a.b.example.unknowntld/",
    "https://a.b.ck/",
    "https://b.ck/",
    "https://www.ck/",
    "https://a.www.ck/",
    "https://xn--55qx5d.cn/",
    "https://\u516c\u53f8.cn/",
    "https://a.\u516c\u53f8.cn/",
    "https://a.xn--55qx5d.cn/",
    "https://a.b.c.d.e.f.g.example.com/",
    "https://a_b.example.com/",
    "https://*.example.com/",
    "https://-a-.example.com/",
    "https://www.m\u00fcnchen.de/",
    "https://www.M\u00dcNCHEN.de/",
    "https://www.xn--mnchen-3ya.de/",
    "https://gla\u00dfdoor.com/",
    "https://gla\u1e9edoor.com/",
    "https://\ufb00.com/",
    "https://\u01c5.com/",
    "https://a\u00adb.com/",
    "https://a\u200db.com/",
    "https://a\u200cb.com/",
    "https://\u0130stanbul.com/",
    "https://\u03a3.gr/",
    "https://\u03a3\u0391\u03a3.gr/",
    "https://\u03b1\u03b2\u03b3.gr/",
    "https://\u0645\u062b\u0627\u0644.\u0625\u062e\u062a\u0628\u0627\u0631/",
    "https://a\u0645\u062b\u0627\u0644.com/",
    "https://\u0645\u062b\u0627\u0644a.com/",
    "https://\u0645\u062b\u0627\u06441.com/",
    "https://\u05d3\u05d5\u05d2\u05de\u05d4.com/",
    "https://\u4f8b\u3048.\u30c6\u30b9\u30c8/",
    "https://\u4f8b\u3048\u3002\u30c6\u30b9\u30c8/",
    "https://a\uff0eb\uff0ecom/",
    "https://a\uff61b.com/",
    "https://\u2100.com/",
    "https://a\uff1ab.com/",
    "https://a\ufe6bb.com/",
    "https://a\u2474b.com/",
    "https://\u2150.com/",
    "https://\U0001f100.com/",
    "https://\U0001f600.com/",
    "https://\ue000.com/",
    "https://a\U000e0001.com/",
    "https://a\u0340b.com/",
    "https://a\u2ff0b.com/",
    "https://a\ufffdb.com/",
    "https://a\u0080b.com/",
    "https://a\u3000b.com/",
    "https://a\u00a0b.com/",
    "https://a\u2028b.com/",
    "https://a\ufdd0b.com/",
    "https://e\u0301xample.com/",
    "https://a\u0323\u1dc0.com/",
    "https://a\u1dc0\u0323.com/",
    "https://\ud55c\uad6d.kr/",
    "https://\u1112\u1161\u11ab.kr/",
    "https://\u2c00.com/",
    "https://\u10a0.com/",
    "https://\U0002f868.com/",
    "https://xn--\u00fc.com/",
    "https://XN--\u00fc.com/",
    "https://xn--a.com/",
    f"https://{'a' * 63}.com/",
    f"https://{'a' * 64}.com/",
    f"https://{'\u00e9' * 59}.com/",
    f"https://{'\u00e9' * 60}.com/",
    f"https://{'a.' * 126}com/",
    f"https://{'a' * 63}.{'b' * 63}.{'c' * 63}.{'d' * 61}.com/",
    "https://example.com.\u3002/",
    "http://example.com:8080:9090/",
)

FRAGMENT: Final = "part"
FRAGMENT_EDGE_URLS: Final[tuple[str, ...]] = (
    "#",
    "#part",
    "a#b#c",
    "http://example.com#",
    "http://example.com/#top",
    "http://example.com?#top",
    "http://example.com/p;x?q=1#top",
    "http://example.com/a;x/b;y?q#top",
    "http://example.com/a/b;#top",
    "https://example.com;x#top",
    "HTTP://Example.com/;p#top",
    "tel:+1;ext=2#top",
    "mailto:a@example.com#top",
    "news:comp.lang#top",
    "foo:bar;x#top",
    "foo://h/p;x#top",
    "file:///tmp/x#top",
    "file:/tmp/x#top",
    "svn+ssh://h/p;x#top",
    "git:p#top",
    "http:#top",
    "http:/p#top",
    "http:///p#top",
    "http:////p#top",
    "//example.com/p#top",
    "////p#top",
    "/p;x#top",
    "p;x/q#top",
    "  http://example.com/#top",
    "\x00http://example.com/#top",
    "\thttp://exa\nmple.com/#top",
    "http://exa\rmple.com/#t\top",
    "http://[::1]/#top",
    "http://[::1/#top",
    "http://::1]/#top",
    "http://[::1]x/#top",
    "http://ex\u2100.com/#top",
    "http://ex\uff03.com/#top",
    "http://user@ex\u2100.com/#top",
    "1http://example.com/#top",
    ":http://example.com/#top",
    "http+x://example.com/p;x#top",
    "rtsp://h/p;x#top",
    "sip:u@h;x#top",
    "ws://h/p;x#top",
)

IDNA_ALPHABET: Final = (
    "a",
    "Z",
    "0",
    "-",
    ".",
    "\u3002",
    "\uff0e",
    "\u00e9",
    "e\u0301",
    "\u0301",
    "\u0308",
    "\u0323",
    "\u1dc0",
    "\u0340",
    "\u0345",
    "\u1100",
    "\u1161",
    "\u11a8",
    "\ud55c",
    "\ufb01",
    "\u210c",
    "\u2460",
    "\u338f",
    "\u03a3",
    "\u03c3",
    "\u03c2",
    "\u0627",
    "\u05d0",
    "\u0661",
    "\u200d",
    "\u00ad",
    "\uff21",
    "\ue000",
    "\U0001f600",
    "\u2150",
    "\u0130",
    "\u00df",
    "\u1e9e",
    "\u2c00",
    "\U0002f868",
    "\u00a0",
    "\u3000",
    "\u2044",
    "\u0f73",
    "\u0f71",
    "\u0f72",
)

NORMALIZATION_ALPHABET: Final = (
    *IDNA_ALPHABET,
    "\u0300",
    "\u0316",
    "\u031b",
    "\u0327",
    "\u0328",
    "\u05b0",
    "\u0654",
    "\u0e48",
    "\U0001d165",
    "\U0001d16e",
    "\u0b47",
    "\u0b3e",
    "\u0b57",
    "\u1025",
    "\u102e",
    "\u3099",
    "\u304b",
    "\u0041",
    "\u212b",
    "\u1fbe",
    "\u0385",
    "\U00011099",
    "\U000110ba",
    "\U00011131",
    "\U00011127",
    "\U0001133e",
    "\U00011347",
)


@functools.cache
def recorded_calls() -> tuple[dict[PageSignals, Classification], dict[str, None]]:
    pages: dict[PageSignals, Classification] = {}
    urls: dict[str, None] = {}
    classify = page_classifier.classify
    registrable_site = page_classifier.registrable_site

    def recording_classify(signals: PageSignals) -> Classification:
        pages[signals] = classify(signals)
        return pages[signals]

    def recording_site(url: str) -> str | None:
        urls[url] = None
        return registrable_site(url)

    suite = unittest.defaultTestLoader.loadTestsFromNames(RECORDED_MODULES)
    replaced: tuple[tuple[str, Callable[..., object], Callable[..., object]], ...] = (
        ("classify", classify, recording_classify),
        ("registrable_site", registrable_site, recording_site),
    )
    with ExitStack() as stack:
        for module in list(sys.modules.values()):
            for name, original, recording in replaced:
                if getattr(module, name, None) is original:
                    stack.enter_context(mock.patch.object(module, name, recording))
        result = unittest.TestResult()
        suite.run(result)
    problems = [*result.errors, *result.failures]
    if problems:
        raise AssertionError(f"recorded modules failed: {problems[0][1]}")
    return pages, urls


PAGE_FIELDS: Final = (
    "url",
    "title",
    "status",
    "frame_urls",
    "cookie_names",
    "abck_state",
    "body_lines",
    "body_length",
    "link_count",
    "control_count",
    "content_type",
    "page_class",
    "vendor",
    "rule",
    "flags",
    "challenge_kind",
    "interstitial_shaped",
)


def page_record(
    signals: PageSignals, result: Classification, texts: dict[str, int]
) -> list[object]:
    def text(value: str) -> int:
        return texts.setdefault(value, len(texts))

    return [
        text(signals.url),
        text(signals.title),
        signals.status,
        [text(url) for url in signals.frame_urls],
        list(signals.cookie_names),
        signals.abck_state.value,
        [text(line) for line in signals.body_prefix.split("\n")],
        signals.body_length,
        signals.link_count,
        signals.control_count,
        signals.content_type,
        result.page_class.value,
        result.vendor,
        result.rule,
        list(result.flags),
        None if result.challenge_kind is None else result.challenge_kind.value,
        interstitial_shaped(signals),
    ]


def registry() -> dict[str, object]:
    return {
        "page_classes": [value.value for value in PageClass],
        "challenge_kinds": [value.value for value in ChallengeKind],
        "challenge_kind_severity": [value.value for value in CHALLENGE_KIND_SEVERITY],
        "challenge_outcomes": [value.value for value in ChallengeOutcome],
        "cleared_outcomes": sorted(value.value for value in CLEARED_OUTCOMES),
        "abck_states": [value.value for value in AbckState],
        "abck_cookie": ABCK_COOKIE,
        "abck_markers": [[marker, state.value] for marker, state in ABCK_MARKERS],
        "class_precedence": [value.value for value in CLASS_PRECEDENCE],
        "suspect_classes": sorted(value.value for value in SUSPECT_CLASSES),
        "confirming_statuses": sorted(CONFIRMING_STATUSES),
        "html_content_types": sorted(HTML_CONTENT_TYPES),
        "interstitial_max_links": INTERSTITIAL_MAX_LINKS,
        "interstitial_max_controls": INTERSTITIAL_MAX_CONTROLS,
        "interstitial_max_chars": INTERSTITIAL_MAX_CHARS,
        "body_prefix_limit": BODY_PREFIX_LIMIT,
        "max_site_length": MAX_SITE_LENGTH,
        "loopback_site": LOOPBACK_SITE,
        "private_site": PRIVATE_SITE,
        "content_rules": [
            {
                "name": rule.name,
                "vendor": rule.vendor,
                "page_class": None
                if rule.page_class is None
                else rule.page_class.value,
                "zone": None if rule.zone is None else rule.zone.value,
                "pattern": None if rule.pattern is None else rule.pattern.pattern,
                "exclude": None if rule.exclude is None else rule.exclude.pattern,
                "ignore_case": rule.pattern is not None
                and bool(rule.pattern.flags & re.IGNORECASE),
                "multiline": rule.pattern is not None
                and bool(rule.pattern.flags & re.MULTILINE),
                "max_block_chars": rule.max_block_chars,
                "challenge_kind": None
                if rule.challenge_kind is None
                else rule.challenge_kind.value,
                "evidence": rule.evidence.value,
            }
            for rule in CONTENT_RULES
        ],
        "status_rules": [
            {
                "name": rule.name,
                "vendor": rule.vendor,
                "page_class": None
                if rule.page_class is None
                else rule.page_class.value,
                "statuses": sorted(rule.statuses),
                "cookies": list(rule.cookies),
                "abck": None if rule.abck is None else rule.abck.value,
                "evidence": rule.evidence.value,
            }
            for rule in STATUS_RULES
        ],
        "rule_names": sorted(RULE_NAMES),
        "note_names": sorted(NOTE_NAMES),
        "suspect_names": sorted(SUSPECT_NAMES),
        "flag_names": sorted(FLAG_NAMES),
        "consent_wall_rules": sorted(CONSENT_WALL_RULES),
        "protection_cookie_patterns": list(PROTECTION_COOKIE_PATTERNS),
    }


def pages_vectors(recorded: dict[PageSignals, Classification]) -> dict[str, object]:
    cases = dict(recorded)
    for signals in EDGE_PAGES:
        cases.setdefault(signals, page_classifier.classify(signals))
    texts: dict[str, int] = {}
    records = [page_record(signals, result, texts) for signals, result in cases.items()]
    frame_urls = dict.fromkeys(
        url for signals in cases for url in (signals.url, *signals.frame_urls)
    )
    cookie_sets = dict.fromkeys(
        (*(signals.cookie_names for signals in cases), *EDGE_COOKIES)
    )
    return {
        "page_fields": list(PAGE_FIELDS),
        "texts": list(texts),
        "pages": records,
        "frame_vendors": [
            {"url": url, "vendor": challenge_frame_vendor(url)} for url in frame_urls
        ],
        "protection_cookies": [
            {"names": list(names), "kept": list(protection_cookie_names(names))}
            for names in cookie_sets
        ],
    }


def canonical_forms(values: Iterable[str]) -> Iterator[str]:
    for value in values:
        try:
            yield canonical_url(value)
        except UnsafeUrl:
            continue


def site_urls(recorded: dict[str, None]) -> dict[str, None]:
    fuzzed = fuzzed_addresses()
    return dict.fromkeys((*recorded, *fuzzed, *canonical_forms(fuzzed), *EDGE_URLS))


def sites_vectors(recorded: dict[str, None]) -> list[dict[str, str | None]]:
    return [
        {"url": url, "site": page_classifier.registrable_site(url)}
        for url in site_urls(recorded)
    ]


def document_key(url: str) -> str | None:
    try:
        return urldefrag(url).url
    except ValueError:
        return None


def keys_vectors(recorded: dict[str, None]) -> list[dict[str, str | None]]:
    urls = site_urls(recorded)
    with_fragments = dict.fromkeys(
        (*urls, *(f"{url}#{FRAGMENT}" for url in urls), *FRAGMENT_EDGE_URLS)
    )
    return [{"url": url, "key": document_key(url)} for url in with_fragments]


def idna(text: str) -> dict[str, object]:
    try:
        return {"text": text, "ascii": text.encode("idna").decode("ascii")}
    except UnicodeError:
        return {"text": text, "error": True}


def random_texts(alphabet: tuple[str, ...], count: int, seed: int) -> list[str]:
    chooser = random.Random(seed)
    return [
        "".join(chooser.choices(alphabet, k=chooser.randint(1, 8)))
        for _ in range(count)
    ]


def suffix_entries() -> list[str]:
    entries: list[str] = []
    for line in SUFFIX_LIST_SOURCE.read_text(encoding="utf-8").split("\n"):
        entry = line.lower().split(" ")[0].rstrip()
        if entry and not entry.startswith("//"):
            entries.append(entry)
    return entries


def netloc_refused() -> list[int]:
    refused: list[int] = []
    for character in characters():
        text = f"a{character}b"
        if unicodedata.normalize("NFKC", text) == text:
            continue
        try:
            urlsplit(f"http://{text}/")
        except ValueError:
            refused.append(ord(character))
    return refused


def unicode_vectors() -> dict[str, object]:
    hosts = dict.fromkeys(
        (
            *(
                host.rstrip(".").lower()
                for url in EDGE_URLS
                if (host := _hostname(url)) is not None
            ),
            *(entry.lstrip("!") for entry in suffix_entries() if not entry.isascii()),
            *random_texts(IDNA_ALPHABET, RANDOM_HOSTS, RANDOM_SEED),
        )
    )
    normalized = random_texts(
        NORMALIZATION_ALPHABET, RANDOM_NORMALIZATIONS, RANDOM_SEED + 1
    )
    suffixes = publicsuffixlist.PublicSuffixList()
    return {
        "unicode_version": unicodedata.unidata_version,
        "idna": [idna(host) for host in hosts],
        "nfkc": [
            [ord(character), composed]
            for character in characters()
            if (composed := unicodedata.normalize("NFKC", character)) != character
        ],
        "nfkc_strings": [
            {
                "text": text,
                "nfkc": unicodedata.normalize("NFKC", text),
                "nfkc_3_2": ucd_3_2_0.normalize("NFKC", text),
            }
            for text in normalized
        ],
        "netloc_refused": netloc_refused(),
        "public_suffixes": {
            "count": len(suffixes._publicsuffix),
            "max_labels": suffixes._maxlabel,
            "encoded": sorted(
                entry for entry in suffixes._publicsuffix if "xn--" in entry
            ),
        },
    }


def _hostname(url: str) -> str | None:
    try:
        return urlsplit(url).hostname
    except ValueError:
        return None


def code_points(text: str) -> str:
    return " ".join(f"{ord(character):04X}" for character in text)


def ranges(member: Callable[[str], bool]) -> Iterator[tuple[int, int]]:
    start: int | None = None
    for code in range(sys.maxunicode + 2):
        inside = code <= sys.maxunicode and member(chr(code))
        if inside and start is None:
            start = code
        elif not inside and start is not None:
            yield start, code - 1
            start = None


def range_lines(name: str, member: Callable[[str], bool]) -> Iterator[str]:
    return (f"{name} {first:04X} {last:04X}" for first, last in ranges(member))


def combining_class_lines() -> Iterator[str]:
    run: tuple[int, int, int] | None = None
    for code in range(sys.maxunicode + 2):
        combining = unicodedata.combining(chr(code)) if code <= sys.maxunicode else 0
        if run is not None and (combining != run[2] or code != run[1] + 1):
            yield f"ccc {run[0]:04X} {run[1]:04X} {run[2]}"
            run = None
        if combining:
            run = (code, code, combining) if run is None else (run[0], code, combining)


def sigma_cased(character: str) -> bool:
    return (character + "\u03a3").lower()[-1] == "\u03c2"


def sigma_ignorable(character: str) -> bool:
    return (
        not sigma_cased(character)
        and ("a" + character + "\u03a3").lower()[-1] == "\u03c2"
    )


def nameprep_prohibited(character: str) -> bool:
    return any(
        check(character)
        for check in (
            stringprep.in_table_c12,
            stringprep.in_table_c22,
            stringprep.in_table_c3,
            stringprep.in_table_c4,
            stringprep.in_table_c5,
            stringprep.in_table_c6,
            stringprep.in_table_c7,
            stringprep.in_table_c8,
            stringprep.in_table_c9,
        )
    )


def nameprep_mapping(character: str) -> str:
    if stringprep.in_table_b1(character):
        return ""
    return stringprep.map_table_b2(character)


def primary_composites() -> Iterator[tuple[str, str, str]]:
    for character in characters():
        if ord(character) in HANGUL_SYLLABLES:
            continue
        decomposition = unicodedata.decomposition(character)
        if not decomposition or decomposition.startswith("<"):
            continue
        parts = decomposition.split()
        if len(parts) == 2 and unicodedata.normalize("NFC", character) == character:
            first, second = (chr(int(part, 16)) for part in parts)
            yield first, second, character


def ignorecase_lines() -> Iterator[str]:
    letters = re.compile("[a-z]", re.IGNORECASE)
    candidates = [c for c in characters() if letters.fullmatch(c)]
    for letter in "abcdefghijklmnopqrstuvwxyz":
        pattern = re.compile(letter, re.IGNORECASE)
        variants = (c for c in candidates if pattern.fullmatch(c))
        yield f"ignorecase {letter} {' '.join(f'{ord(c):04X}' for c in variants)}"


def unicode_data_lines() -> Iterator[str]:
    yield f"unicode {unicodedata.unidata_version}"
    for character in characters():
        if (lowered := character.lower()) != character:
            yield f"lower {code_points(character)} {code_points(lowered)}"
    yield from range_lines("sigma_cased", sigma_cased)
    yield from range_lines("sigma_ignorable", sigma_ignorable)
    for character in characters():
        if ord(character) in HANGUL_SYLLABLES:
            continue
        if (decomposed := unicodedata.normalize("NFKD", character)) != character:
            yield f"nfkd {code_points(character)} {code_points(decomposed)}"
    yield from combining_class_lines()
    for first, second, composite in primary_composites():
        yield f"compose {code_points(first)} {code_points(second)} {code_points(composite)}"
    yield from range_lines("assigned_3_2", lambda c: ucd_3_2_0.category(c) != "Cn")
    for character in characters():
        if ucd_3_2_0.category(character) == "Cn" or ord(character) in SURROGATES:
            continue
        old = ucd_3_2_0.normalize("NFKD", character)
        if old != unicodedata.normalize("NFKD", character):
            yield f"nfkd_3_2 {code_points(character)} {code_points(old)}"
    for character in characters():
        if (mapped := nameprep_mapping(character)) != character:
            yield f"nameprep_map {code_points(character)} {code_points(mapped)}".rstrip()
    yield from range_lines("nameprep_prohibited", nameprep_prohibited)
    yield from range_lines("randal_3_2", stringprep.in_table_d1)
    yield from range_lines("l_3_2", stringprep.in_table_d2)
    yield from range_lines("decimal", str.isdecimal)
    yield from range_lines("word", lambda c: c.isalnum() or c == "_")
    yield from range_lines("space", str.isspace)
    yield from ignorecase_lines()


def compact(value: object) -> str:
    return json.dumps(value, separators=(",", ":"))


def rendered_json(sections: dict[str, object]) -> str:
    rendered = []
    for key, value in sections.items():
        if isinstance(value, list):
            entries = ",\n".join(compact(entry) for entry in value)
            rendered.append(f"{json.dumps(key)}: [\n{entries}\n]")
        else:
            rendered.append(f"{json.dumps(key)}: {compact(value)}")
    return "{\n" + ",\n".join(rendered) + "\n}\n"


def rendered_files() -> dict[Path, bytes]:
    pages, urls = recorded_calls()
    return {
        VECTORS / "registry.json": rendered_json(registry()).encode(),
        VECTORS / "pages.json": rendered_json(pages_vectors(pages)).encode(),
        VECTORS / "sites.json": rendered_json({"sites": sites_vectors(urls)}).encode(),
        VECTORS / "keys.json": rendered_json({"keys": keys_vectors(urls)}).encode(),
        VECTORS / "unicode.json": rendered_json(unicode_vectors()).encode(),
        CRATE_DATA / "python-unicode.txt": (
            "\n".join(unicode_data_lines()) + "\n"
        ).encode(),
        CRATE_DATA / "public_suffix_list.dat": SUFFIX_LIST_SOURCE.read_bytes(),
    }


class ClassifierVectorTests(unittest.TestCase):
    def test_the_recorded_files_are_what_python_produces(self) -> None:
        for path, content in rendered_files().items():
            if os.environ.get(WRITE_VARIABLE) == "1":
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(content)
            with self.subTest(path=path.relative_to(REPOSITORY)):
                self.assertTrue(
                    path.exists() and content == path.read_bytes(),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_classifier_vectors",
                )

    def test_every_rule_and_class_is_decided_by_some_vector(self) -> None:
        pages, _ = recorded_calls()
        decided = {
            result.rule
            for result in (
                *pages.values(),
                *map(page_classifier.classify, EDGE_PAGES),
            )
        }
        flagged = {flag for result in pages.values() for flag in result.flags}
        self.assertLessEqual(RULE_NAMES - NOTE_NAMES, decided)
        self.assertLessEqual(NOTE_NAMES, flagged)


if __name__ == "__main__":
    unittest.main()
