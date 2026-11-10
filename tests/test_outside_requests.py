from __future__ import annotations

import socket
import tempfile
import unittest
from pathlib import Path

from live_web.camoufox_driver import CamoufoxProxy
from live_web.firefox_driver import (
    APPLICATION_INI_IN_APP,
    EXECUTABLE_IN_APP,
    FirefoxBuild,
)
from tests.firefox_build_support import LOOPBACK_ONLY_PREFS
from tests.live_engines import (
    PROXY_PORT_PREFS,
    BrowsingSettings,
    assert_no_outside_requests,
    camoufox_config,
    firefox_config,
)
from tests.outside_requests import (
    LOOPBACK,
    OutsideRequest,
    OutsideRequestRecorder,
    outside_requests,
    parse_request_line,
    splice,
    tunnel_allowed,
)
from tests.test_camoufox_driver import make_browser_dir

SERVICE_PREFS_OFF = {
    "services.settings.server": "http://127.0.0.1:9/",
    "media.gmp-manager.url": "http://127.0.0.1:9/",
    "media.gmp-manager.updateEnabled": False,
    "extensions.systemAddon.update.enabled": False,
    "app.update.disabledForTesting": True,
    "app.normandy.enabled": False,
}


def exchange(port: int, payload: bytes) -> bytes:
    with socket.create_connection((LOOPBACK, port), timeout=5) as connection:
        connection.sendall(payload)
        received = b""
        while chunk := connection.recv(4096):
            received += chunk
        return received


class RequestLineTests(unittest.TestCase):
    def test_a_tunnel_names_its_host_and_port(self) -> None:
        self.assertEqual(
            ("CONNECT", "aus5.mozilla.org:443"),
            parse_request_line(b"CONNECT aus5.mozilla.org:443 HTTP/1.1\r\nHost: x\r\n"),
        )

    def test_a_proxied_request_names_the_host_of_its_absolute_target(self) -> None:
        self.assertEqual(
            ("GET", "ciscobinary.openh264.org"),
            parse_request_line(
                b"GET http://ciscobinary.openh264.org/a.zip HTTP/1.1\r\n"
            ),
        )

    def test_a_socks_greeting_is_recorded_without_a_host(self) -> None:
        self.assertEqual(("SOCKS", "socks"), parse_request_line(b"\x05\x01\x00"))

    def test_what_no_browser_sends_a_proxy_is_not_a_request(self) -> None:
        for head in (
            b"GET / HTTP/1.1\r\nHost: localhost:9\r\n",
            b"\x16\x03\x01\x06<\x01",
            b"",
        ):
            with self.subTest(head=head):
                self.assertIsNone(parse_request_line(head))


class RecorderTests(unittest.TestCase):
    def test_every_request_is_recorded_once_and_refused(self) -> None:
        with OutsideRequestRecorder() as recorder:
            reply = exchange(
                recorder.port, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n"
            )
            exchange(recorder.port, b"GET http://outside.invalid/ HTTP/1.1\r\n\r\n")
            exchange(recorder.port, b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")

            taken = recorder.take()
            self.assertEqual((), recorder.take())

        self.assertTrue(reply.startswith(b"HTTP/1.1 502 "), reply)
        self.assertEqual(
            [("CONNECT", "outside.invalid:443"), ("GET", "outside.invalid")],
            [(request.method, request.host) for request in taken],
        )

    def test_the_guard_names_what_went_off_loopback_and_clears_it(self) -> None:
        exchange(
            outside_requests().port, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n"
        )

        exchange(
            outside_requests().port, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n"
        )

        with self.assertRaisesRegex(AssertionError, "CONNECT outside.invalid:443 x2"):
            assert_no_outside_requests(RecorderTests)
        assert_no_outside_requests(RecorderTests)


class TunnelTests(unittest.TestCase):
    def test_only_a_tls_tunnel_to_a_listed_host_or_domain_is_allowed(self) -> None:
        hosts = ("aus5.mozilla.org", ".gvt1.com")
        cases = {
            ("CONNECT", "aus5.mozilla.org:443"): True,
            ("CONNECT", "edgedl.me.gvt1.com:443"): True,
            ("CONNECT", "aus5.mozilla.org:80"): False,
            ("CONNECT", "gvt1.com:443"): False,
            ("CONNECT", "evilgvt1.com:443"): False,
            ("CONNECT", "aus5.mozilla.org.evil.example:443"): False,
            ("GET", "aus5.mozilla.org"): False,
            ("SOCKS", "socks"): False,
        }
        for (method, target), allowed in cases.items():
            with self.subTest(method=method, target=target):
                self.assertIs(allowed, tunnel_allowed(method, target, hosts))

    def test_a_spliced_tunnel_carries_early_bytes_and_both_directions(self) -> None:
        browser, client = socket.socketpair()
        upstream, server = socket.socketpair()
        with browser, client, upstream, server:
            browser.sendall(b"hello")
            browser.shutdown(socket.SHUT_WR)
            server.sendall(b"answer")
            server.shutdown(socket.SHUT_WR)

            splice(client, upstream, b"early ")

            self.assertEqual(b"early hello", server.recv(64))
            self.assertEqual(b"answer", browser.recv(64))

    def test_a_tunnel_to_an_unlisted_host_is_refused_and_recorded(self) -> None:
        with OutsideRequestRecorder(("listed.invalid",)) as recorder:
            reply = exchange(
                recorder.port, b"CONNECT outside.invalid:443 HTTP/1.1\r\n\r\n"
            )

            taken = recorder.take()

        self.assertTrue(reply.startswith(b"HTTP/1.1 502 "), reply)
        self.assertEqual((OutsideRequest("outside.invalid:443", "CONNECT"),), taken)

    def test_a_listed_host_that_cannot_be_reached_is_refused(self) -> None:
        with OutsideRequestRecorder(("listed.invalid",)) as recorder:
            reply = exchange(
                recorder.port, b"CONNECT listed.invalid:443 HTTP/1.1\r\n\r\n"
            )

            taken = recorder.take()

        self.assertTrue(reply.startswith(b"HTTP/1.1 502 "), reply)
        self.assertEqual(
            (OutsideRequest("listed.invalid:443", "CONNECT", tunnelled=True),), taken
        )


class LiveProfileTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        app = self.root / "browser" / "Firefox.app"
        (app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
        (app / EXECUTABLE_IN_APP).touch()
        (app / APPLICATION_INI_IN_APP).parent.mkdir(parents=True, exist_ok=True)
        (app / APPLICATION_INI_IN_APP).write_text(
            "[App]\nVersion=159.0\nBuildID=20261101031749\n"
        )

    def settings(self, *, outside_network: bool = False) -> BrowsingSettings:
        return BrowsingSettings(
            profile_dir=self.root / "profile",
            profile_authority_path=self.root / "authority.json",
            ignore_https_errors=False,
            disable_addons=True,
            idle_stop_seconds=0,
            outside_network=outside_network,
        )

    def test_a_live_profile_proxies_everything_off_loopback_to_the_recorder(
        self,
    ) -> None:
        for build in FirefoxBuild:
            with self.subTest(build=build):
                config = firefox_config(build, self.root / "browser", self.settings())
                prefs = config.extra_prefs

                self.assertTrue(config.refuse_nonlocal_connections)
                self.assertEqual(1, prefs["network.proxy.type"])
                for name in ("http", "ssl", "socks"):
                    self.assertEqual(LOOPBACK, prefs[f"network.proxy.{name}"])
                for name in PROXY_PORT_PREFS:
                    self.assertEqual(outside_requests().port, prefs[name])
                self.assertEqual(".invalid", prefs["network.proxy.no_proxies_on"])
                self.assertIs(False, prefs["network.proxy.allow_hijacking_localhost"])
                self.assertIs(False, prefs["network.proxy.failover_direct"])
                self.assertLessEqual(SERVICE_PREFS_OFF.items(), prefs.items())

    def test_a_public_target_keeps_the_network_but_not_the_services(self) -> None:
        config = firefox_config(
            FirefoxBuild.SIGNED,
            self.root / "browser",
            self.settings(outside_network=True),
        )

        self.assertFalse(config.refuse_nonlocal_connections)
        self.assertEqual(
            [],
            [name for name in config.extra_prefs if name.startswith("network.proxy.")],
        )
        self.assertLessEqual(SERVICE_PREFS_OFF.items(), config.extra_prefs.items())

    def test_a_live_camoufox_proxies_everything_off_loopback_to_the_recorder(
        self,
    ) -> None:
        config = camoufox_config(make_browser_dir(self.root), self.settings())

        self.assertEqual(
            CamoufoxProxy(
                f"http://{LOOPBACK}:{outside_requests().port}",
                (LOOPBACK, "::1", "localhost", ".invalid"),
            ),
            config.proxy,
        )
        self.assertFalse(config.update_media_plugins)

    def test_a_public_target_launches_camoufox_as_production_does(self) -> None:
        config = camoufox_config(
            make_browser_dir(self.root), self.settings(outside_network=True)
        )

        self.assertIsNone(config.proxy)
        self.assertTrue(config.update_media_plugins)

    def test_the_patched_build_probes_keep_the_same_services_off(self) -> None:
        self.assertLessEqual(SERVICE_PREFS_OFF.items(), LOOPBACK_ONLY_PREFS.items())


if __name__ == "__main__":
    unittest.main()
