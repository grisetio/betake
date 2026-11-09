from __future__ import annotations

import unittest
from typing import Final
from urllib.parse import urlsplit

from live_web.page_classifier import LOOPBACK_SITE, registrable_site
from live_web.web_addresses import (
    BACKSLASH,
    EMPTY_LABEL,
    HOST_CHARACTERS,
    INCOMPLETE,
    IPV6_FORM,
    LONG_HOST,
    NON_ASCII_HOST,
    NOT_WEB,
    NUMERIC_HOST,
    PORT_FORM,
    UNPRINTABLE,
    USERINFO,
    UnsafeUrl,
    canonical_url,
)

REFUSED: Final[dict[str, str]] = {
    "https://blocked.example\\@other.example/": BACKSLASH,
    "https://blocked.example\\other.example/": BACKSLASH,
    "https:\\\\blocked.example/": BACKSLASH,
    "https://example.com/a\\b": BACKSLASH,
    "https://glaßdoor.com/": NON_ASCII_HOST,
    "https://\uff45xample.com/": NON_ASCII_HOST,
    "https://example\u3002com/": NON_ASCII_HOST,
    "https://exa\u00admple.com/": UNPRINTABLE,
    "https://example.com\u200b/": UNPRINTABLE,
    "https://\u202eexample.com/": UNPRINTABLE,
    " https://example.com/": UNPRINTABLE,
    "https://example.com/ ": UNPRINTABLE,
    "https://exa\tmple.com/": UNPRINTABLE,
    "https://exa\nmple.com/": UNPRINTABLE,
    "https://exa\rmple.com/": UNPRINTABLE,
    "https://exa mple.com/": UNPRINTABLE,
    "https://example.com/\x00": UNPRINTABLE,
    "https://example.com/\x1f": UNPRINTABLE,
    "https://example.com/\x7f": UNPRINTABLE,
    "https://example.com/\x85": UNPRINTABLE,
    "https://example.com/\u00a0": UNPRINTABLE,
    "https://example.com/\u3000": UNPRINTABLE,
    "https://user@example.com/": USERINFO,
    "https://user:pass@example.com/": USERINFO,
    "https://@example.com/": USERINFO,
    "https://other.example@blocked.example/": USERINFO,
    "https://blocked.example:443@other.example/": USERINFO,
    "javascript:alert(1)": NOT_WEB,
    "JavaScript://example.com/%0aalert(1)": NOT_WEB,
    "data:text/html,hello": NOT_WEB,
    "file:///etc/passwd": NOT_WEB,
    "about:blank": NOT_WEB,
    "ftp://example.com/": NOT_WEB,
    "ws://example.com/": NOT_WEB,
    "blob:https://example.com/id": NOT_WEB,
    "https://%65xample.com/": HOST_CHARACTERS,
    "https://example.com%2f.other.example/": HOST_CHARACTERS,
    "https://ex!ample.com/": HOST_CHARACTERS,
    "https://exa*mple.com/": HOST_CHARACTERS,
    "http://2130706433/": NUMERIC_HOST,
    "http://017700000001/": NUMERIC_HOST,
    "http://0x7f000001/": NUMERIC_HOST,
    "http://0x7f.1/": NUMERIC_HOST,
    "http://0X7F.0.0.1/": NUMERIC_HOST,
    "http://127.1/": NUMERIC_HOST,
    "http://127.0.1/": NUMERIC_HOST,
    "http://0177.0.0.1/": NUMERIC_HOST,
    "http://127.0.0.01/": NUMERIC_HOST,
    "http://127.0.0.0x1/": NUMERIC_HOST,
    "http://127.0.0.1./": NUMERIC_HOST,
    "http://256.0.0.1/": NUMERIC_HOST,
    "http://1.2.3.4.5/": NUMERIC_HOST,
    "http://example.123/": NUMERIC_HOST,
    "http://example.0x1/": NUMERIC_HOST,
    "http://example.0x/": NUMERIC_HOST,
    "http://[::FFFF:127.0.0.1]/": IPV6_FORM,
    "http://[::ffff:127.0.0.1]/": IPV6_FORM,
    "http://[0:0:0:0:0:0:0:1]/": IPV6_FORM,
    "http://[0::1]/": IPV6_FORM,
    "http://[fe80::1%25en0]/": IPV6_FORM,
    "http://[::1/": IPV6_FORM,
    "http://[::1]x/": IPV6_FORM,
    "http://[example.com]/": IPV6_FORM,
    "https://example.com:/": PORT_FORM,
    "https://example.com:0/": PORT_FORM,
    "https://example.com:080/": PORT_FORM,
    "https://example.com:65536/": PORT_FORM,
    "https://example.com:+80/": PORT_FORM,
    "https://example.com:80:80/": PORT_FORM,
    "https://example.com:8o/": PORT_FORM,
    "https://.example.com/": EMPTY_LABEL,
    "https://example..com/": EMPTY_LABEL,
    "https://example.com../": EMPTY_LABEL,
    "https://./": EMPTY_LABEL,
    f"https://{'a' * 64}.example.com/": LONG_HOST,
    f"https://{'.'.join(['a' * 63] * 4)}.com/": LONG_HOST,
    "https:example.com": INCOMPLETE,
    "https:/example.com": INCOMPLETE,
    "https:///example.com": INCOMPLETE,
    "https://": INCOMPLETE,
    "https://:443/": INCOMPLETE,
    "https://?q": INCOMPLETE,
    "example.com": INCOMPLETE,
    "//example.com/": INCOMPLETE,
    "": INCOMPLETE,
}

ACCEPTED: Final[dict[str, str]] = {
    "https://example.com": "https://example.com/",
    "https://example.com/": "https://example.com/",
    "HTTPS://Example.COM/Path?Q=1#F": "https://example.com/Path?Q=1#F",
    "hTTp://EXAMPLE.com": "http://example.com/",
    "https://example.com./": "https://example.com./",
    "HTTP://LOCALHOST./": "http://localhost./",
    "https://xn--gladoor-2va.com/": "https://xn--gladoor-2va.com/",
    "https://XN--GLADOOR-2VA.COM/": "https://xn--gladoor-2va.com/",
    "http://127.0.0.1:8080/x": "http://127.0.0.1:8080/x",
    "http://0.0.0.0/": "http://0.0.0.0/",
    "http://255.255.255.255/": "http://255.255.255.255/",
    "http://localhost:3000": "http://localhost:3000/",
    "http://app.localhost/": "http://app.localhost/",
    "http://[::1]:9/": "http://[::1]:9/",
    "http://[::1]": "http://[::1]/",
    "http://[2001:db8::1]/": "http://[2001:db8::1]/",
    "http://[2001:DB8::1]/": "http://[2001:db8::1]/",
    "http://[::ffff:7f00:1]/": "http://[::ffff:7f00:1]/",
    "https://example.com:443/a": "https://example.com/a",
    "http://example.com:80/": "http://example.com/",
    "http://example.com:443/": "http://example.com:443/",
    "https://example.com:8443/": "https://example.com:8443/",
    "https://example.com:65535/": "https://example.com:65535/",
    "https://example.com?q": "https://example.com/?q",
    "https://example.com#f": "https://example.com/#f",
    "https://example.com/a?": "https://example.com/a?",
    "https://example.com/a#": "https://example.com/a#",
    "https://example.com/a@b/c": "https://example.com/a@b/c",
    "https://example.com//other.example/": "https://example.com//other.example/",
    "https://example.com/?next=https://other.example/": (
        "https://example.com/?next=https://other.example/"
    ),
    "https://example.com/#@other.example": "https://example.com/#@other.example",
    "https://example.com/a%20b?c=%5C": "https://example.com/a%20b?c=%5C",
    "https://example.com/ü": "https://example.com/ü",
    "https://a_b.example.com/": "https://a_b.example.com/",
    "https://www.example.co.uk/": "https://www.example.co.uk/",
    "https://1example.com/": "https://1example.com/",
    "https://example.0xz/": "https://example.0xz/",
    "https://example.com1/": "https://example.com1/",
    f"https://{'a' * 63}.example.com/": f"https://{'a' * 63}.example.com/",
}


class CanonicalUrlTests(unittest.TestCase):
    def test_every_address_whose_host_two_parsers_could_read_apart_is_refused(
        self,
    ) -> None:
        for value, reason in REFUSED.items():
            with self.subTest(value=value):
                with self.assertRaises(UnsafeUrl) as refused:
                    canonical_url(value)
                self.assertEqual(reason, str(refused.exception))

    def test_accepted_addresses_take_their_canonical_form(self) -> None:
        for value, expected in ACCEPTED.items():
            with self.subTest(value=value):
                self.assertEqual(expected, canonical_url(value))

    def test_a_canonical_address_is_its_own_canonical_form(self) -> None:
        for expected in ACCEPTED.values():
            with self.subTest(value=expected):
                self.assertEqual(expected, canonical_url(expected))

    def test_every_accepted_address_names_a_site_python_reads_from_the_same_host(
        self,
    ) -> None:
        for value, expected in ACCEPTED.items():
            with self.subTest(value=value):
                authority = expected.split("://", 1)[1].split("/", 1)[0]
                host = (
                    authority
                    if authority.endswith("]")
                    else authority.rsplit(":", 1)[0]
                )
                parsed = urlsplit(expected)
                self.assertIsNone(parsed.username)
                self.assertEqual(host.strip("[]"), parsed.hostname)
                self.assertIsNotNone(registrable_site(expected))

    def test_the_issue_examples_are_refused_rather_than_paced_as_another_site(
        self,
    ) -> None:
        self.assertEqual("other.example", registrable_site(_ISSUE_BACKSLASH))
        self.assertEqual("glassdoor.com", registrable_site(_ISSUE_IDN))
        for value in (_ISSUE_BACKSLASH, _ISSUE_IDN):
            with self.subTest(value=value), self.assertRaises(UnsafeUrl):
                canonical_url(value)

    def test_loopback_forms_stay_loopback(self) -> None:
        for value in (
            "http://127.0.0.1:8000/",
            "http://localhost:8000/",
            "HTTP://LocalHost.:8000/",
            "http://[::1]:8000/",
            "http://app.localhost:8000/",
        ):
            with self.subTest(value=value):
                self.assertEqual(LOOPBACK_SITE, registrable_site(canonical_url(value)))

    def test_refusals_say_what_to_write_instead(self) -> None:
        for reason in set(REFUSED.values()):
            with self.subTest(reason=reason):
                self.assertRegex(reason, r"\Awrite ")


_ISSUE_BACKSLASH: Final = "https://blocked.example\\@other.example/"
_ISSUE_IDN: Final = "https://glaßdoor.com/"


if __name__ == "__main__":
    unittest.main()
