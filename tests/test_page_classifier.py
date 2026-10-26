from __future__ import annotations

import socket
import unittest
from unittest import mock

from live_web.page_classifier import LOOPBACK_SITE, PRIVATE_SITE, registrable_site


class RegistrableSiteTests(unittest.TestCase):
    def test_subdomains_collapse_to_the_registrable_domain(self) -> None:
        for url, expected in (
            ("https://www.example.com/path?q=1#frag", "example.com"),
            ("http://a.b.c.example.org:8080/", "example.org"),
            ("https://user:secret@Mail.Example.COM./", "example.com"),
        ):
            with self.subTest(url=url):
                self.assertEqual(expected, registrable_site(url))

    def test_multi_part_public_suffixes_keep_one_more_label(self) -> None:
        for url, expected in (
            ("https://www.bbc.co.uk/news", "bbc.co.uk"),
            ("https://shop.example.com.au/", "example.com.au"),
            ("https://bbc.co.uk/", "bbc.co.uk"),
            ("https://tenant.github.io/", "tenant.github.io"),
        ):
            with self.subTest(url=url):
                self.assertEqual(expected, registrable_site(url))

    def test_a_bare_public_suffix_is_recorded_as_itself(self) -> None:
        self.assertEqual("co.uk", registrable_site("https://co.uk/"))

    def test_internationalized_names_use_their_ascii_form(self) -> None:
        self.assertEqual(
            "xn--mnchen-3ya.de", registrable_site("https://www.münchen.de/")
        )
        self.assertEqual(
            "xn--mnchen-3ya.de", registrable_site("https://www.xn--mnchen-3ya.de/")
        )

    def test_loopback_hosts_record_the_loopback_placeholder(self) -> None:
        for url in (
            "http://127.0.0.1:8000/x",
            "http://127.1.2.3/",
            "http://[::1]:9/",
            "http://localhost/",
            "http://app.localhost/",
        ):
            with self.subTest(url=url):
                self.assertEqual(LOOPBACK_SITE, registrable_site(url))

    def test_private_addresses_and_names_record_the_private_placeholder(self) -> None:
        for url in (
            "http://10.1.2.3/",
            "http://192.168.0.5/",
            "http://172.16.9.9/",
            "http://169.254.1.1/",
            "http://[fd00::1]/",
            "http://intranet/",
            "http://printer.local/",
            "http://nas.home.arpa/",
        ):
            with self.subTest(url=url):
                self.assertEqual(PRIVATE_SITE, registrable_site(url))

    def test_public_ip_literals_are_recorded_as_the_address(self) -> None:
        self.assertEqual("93.184.216.34", registrable_site("http://93.184.216.34/"))
        self.assertEqual(
            "2606:4700::1111", registrable_site("http://[2606:4700::1111]/")
        )

    def test_non_http_schemes_and_malformed_urls_are_not_recorded(self) -> None:
        for url in (
            "about:blank",
            "file:///etc/hosts",
            "data:text/html,hello",
            "chrome://settings",
            "blob:https://example.com/uuid",
            "https://",
            "http://[::1/",
            "",
        ):
            with self.subTest(url=url):
                self.assertIsNone(registrable_site(url))

    def test_the_bundled_public_suffix_snapshot_needs_no_network(self) -> None:
        with (
            mock.patch.object(
                socket, "create_connection", side_effect=AssertionError("network")
            ),
            mock.patch.object(socket.socket, "connect", side_effect=AssertionError),
        ):
            self.assertEqual(
                "example.co.uk", registrable_site("https://a.example.co.uk")
            )


if __name__ == "__main__":
    unittest.main()
