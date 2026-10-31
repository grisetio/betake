from __future__ import annotations

import json
import plistlib
import shlex
import tempfile
import types
import unittest
import urllib.parse
from dataclasses import dataclass
from pathlib import Path
from typing import Any, ClassVar, cast

from benchmark.real_chrome import (
    efficiency_wrap,
    extensions,
    firefox_blocking,
    handoff_wrap,
    identity,
    launch,
)
from benchmark.real_chrome.pipe import encode, split_messages, target_params
from benchmark.real_chrome.site import (
    FIXTURE_HOSTS,
    FIXTURES,
    PAGE_HOST,
    PIXEL,
    client_hints,
    third_party_body,
)
from benchmark.real_chrome.tuning import (
    ACTIONS,
    LOCAL_STATE,
    SETUPS,
    delay,
    delta,
    detaches,
    enables_page,
    navigates_from_blank,
    process_kind,
    steps,
)


def fake_app(root: Path, name: str, version: str) -> Path:
    app = root / f"{name}.app"
    (app / "Contents" / "MacOS").mkdir(parents=True)
    with (app / "Contents" / "Info.plist").open("wb") as handle:
        plistlib.dump({"CFBundleShortVersionString": version}, handle)
    binary = app / "Contents" / "MacOS" / name
    binary.touch()
    return binary


class LaunchConfigTests(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        root = Path(self.directory.name)
        self.scratch = root / "scratch"
        self.chrome = launch.Engine(
            "chrome", fake_app(root, "Google Chrome", "156.0.8078.74"), branded=True
        )
        self.patched = launch.patched_engine(fake_app(root, "Chromium", "156.0.7980.0"))
        self.configs = launch.configs(
            [self.chrome, self.patched], self.scratch, home=True
        )

    def tearDown(self) -> None:
        self.directory.cleanup()

    def test_every_configuration_runs_headless_behind_a_dead_proxy(self) -> None:
        for config in self.configs.values():
            self.assertEqual(config.switches[0], "--headless")
            self.assertIn("--proxy-server=127.0.0.1:9", config.switches)

    def test_only_branded_chrome_skips_the_updater_scheduler_and_redirects_home(
        self,
    ) -> None:
        for label, config in self.configs.items():
            branded = label.startswith("chrome-")
            self.assertEqual("--disable-updater-scheduler" in config.switches, branded)
            self.assertEqual("CFFIXED_USER_HOME" in config.environment, branded)
            self.assertEqual(
                config.environment["BREAKPAD_DUMP_LOCATION"],
                str(self.scratch / "crashpad"),
            )

    def test_labels_cover_stock_identity_and_cdp_user_agent_variants(self) -> None:
        self.assertEqual(
            sorted(self.configs),
            [
                "chrome-cdpua-dpr1",
                "chrome-cdpua-dpr2",
                "chrome-identity-dpr1",
                "chrome-identity-dpr2",
                "chrome-stock",
                "patched-identity-dpr1",
                "patched-identity-dpr2",
                "patched-stock",
            ],
        )

    def test_user_agent_switch_names_the_installed_major_without_headless(self) -> None:
        switches = self.configs["chrome-identity-dpr2"].switches
        agent = next(s for s in switches if s.startswith("--user-agent="))
        self.assertIn("Chrome/156.0.0.0", agent)
        self.assertNotIn("Headless", agent)
        self.assertFalse(
            any(
                s.startswith("--user-agent=")
                for s in self.configs["chrome-cdpua-dpr2"].switches
            )
        )

    def test_patched_build_gets_refresh_rate_and_features_instead_of_a_user_agent(
        self,
    ) -> None:
        switches = self.configs["patched-identity-dpr1"].switches
        self.assertIn(
            "--screen-info={0,0 1512x982 devicePixelRatio=1 colorDepth=30 isInternal=1"
            " workAreaTop=32 refreshRate=120 hdrMaxLuminanceRelative=16}",
            switches,
        )
        self.assertIn(
            "--enable-features=" + ",".join(launch.PATCHED_FEATURES), switches
        )
        self.assertFalse(any(s.startswith("--user-agent=") for s in switches))

    def test_screen_keeps_css_size_across_device_pixel_ratios(self) -> None:
        self.assertIn("1512x982 devicePixelRatio=1", launch.screen_info(1, False))
        self.assertIn("3024x1964 devicePixelRatio=2", launch.screen_info(2, False))

    def test_command_uses_the_pipe_fake_media_and_own_profile(self) -> None:
        line = launch.command(Path("/b"), Path("/p"), ["--headless"])
        self.assertEqual(
            line[:3], ["/b", "--user-data-dir=/p", "--remote-debugging-pipe"]
        )
        self.assertIn("--use-fake-ui-for-media-stream", line)
        self.assertNotIn(
            "--remote-debugging-pipe",
            launch.command(Path("/b"), Path("/p"), [], pipe=False),
        )

    def test_app_of_finds_the_enclosing_bundle(self) -> None:
        self.assertEqual(launch.app_of(self.chrome.binary).name, "Google Chrome.app")
        with self.assertRaises(ValueError):
            launch.app_of(Path("/usr/bin/true"))

    def test_external_harnesses_get_fake_media_before_the_config_switches(
        self,
    ) -> None:
        config = self.configs["patched-stock"]
        external = launch.external_switches(config)
        self.assertEqual(external[:2], list(launch.FAKE_MEDIA_SWITCHES))
        self.assertEqual(external[2:], list(config.switches))

    def test_cli_prints_shell_quoted_switches(self) -> None:
        config = self.configs["chrome-identity-dpr2"]
        self.assertEqual(
            shlex.split(shlex.join(config.switches)), list(config.switches)
        )


class PipeFramingTests(unittest.TestCase):
    def test_split_keeps_a_partial_message_for_the_next_read(self) -> None:
        buffer = bytearray(encode({"id": 1}) + encode({"id": 2}) + b'{"id":')
        self.assertEqual(split_messages(buffer), [{"id": 1}, {"id": 2}])
        self.assertEqual(bytes(buffer), b'{"id":')
        buffer.extend(b"3}\0\0")
        self.assertEqual(split_messages(buffer), [{"id": 3}])
        self.assertEqual(buffer, bytearray())

    def test_only_new_windows_carry_a_size(self) -> None:
        self.assertEqual(
            target_params("u", 10, 20, new_window=False),
            {"url": "u", "newWindow": False},
        )
        self.assertEqual(target_params("u", 10, 20, new_window=True)["height"], 20)


class FixtureSiteTests(unittest.TestCase):
    def test_client_hints_keep_only_sec_ch_headers(self) -> None:
        hints = client_hints([("Sec-CH-UA", '"Chromium";v="156"'), ("User-Agent", "x")])
        self.assertEqual(hints, {"sec-ch-ua": '"Chromium";v="156"'})

    def test_third_party_stubs_record_scripts_and_serve_pixels(self) -> None:
        body, kind = third_party_body("/tag/js/gpt.js?x=1")
        self.assertIn(b'"/tag/js/gpt.js"', body)
        self.assertTrue(kind.startswith("text/javascript"))
        self.assertEqual(third_party_body("/px.gif"), (PIXEL, "image/gif"))

    def test_page_host_is_served_as_a_fixture(self) -> None:
        self.assertIn(PAGE_HOST, FIXTURE_HOSTS)
        self.assertTrue((FIXTURES / "blocking.html").is_file())
        self.assertTrue((FIXTURES / "identity.html").is_file())


class IdentityAnalysisTests(unittest.TestCase):
    NATIVE: ClassVar[dict[str, Any]] = {
        "userAgent": "Mozilla/5.0 HeadlessChrome/156.0.0.0 Safari/537.36",
        "platform": "MacIntel",
        "brands": [{"brand": "Google Chrome", "version": "156"}],
        "fullVersionList": [{"brand": "Google Chrome", "version": "156.0.8078.74"}],
        "uaFullVersion": "156.0.8078.74",
        "uaPlatform": "macOS",
        "platformVersion": "26.5.0",
        "architecture": "arm",
        "model": "",
        "mobile": False,
        "bitness": "64",
        "wow64": False,
        "formFactors": ["Desktop"],
    }

    def test_native_override_only_removes_the_headless_token(self) -> None:
        params = identity.native_override(self.NATIVE)
        self.assertEqual(
            params["userAgent"], "Mozilla/5.0 Chrome/156.0.0.0 Safari/537.36"
        )
        metadata = params["userAgentMetadata"]
        self.assertEqual(metadata["fullVersionList"], self.NATIVE["fullVersionList"])
        self.assertEqual(metadata["platform"], "macOS")
        self.assertEqual(metadata["formFactors"], ["Desktop"])

    def test_headless_traces_cover_page_workers_and_headers(self) -> None:
        report = {
            "headlessStrings": ["userAgent"],
            "workers": {
                "worker": {"userAgent": "Chrome"},
                "shared_worker": {"userAgent": "HeadlessChrome"},
            },
            "requestHints": {
                "sec-ch-ua": '"HeadlessChrome";v="156"',
                "sec-ch-ua-mobile": "?0",
            },
        }
        self.assertEqual(
            identity.headless_traces(report),
            ["page:userAgent", "worker:shared_worker", "header:sec-ch-ua"],
        )

    def test_worker_mismatches_name_the_differing_fields(self) -> None:
        report = {
            "userAgent": "A",
            "platform": "MacIntel",
            "brands": [],
            "webdriver": False,
            "workers": {
                "worker": {
                    "userAgent": "A",
                    "platform": "MacIntel",
                    "brands": [],
                    "webdriver": False,
                },
                "service_worker": {
                    "userAgent": "B",
                    "platform": "MacIntel",
                    "brands": [],
                    "webdriver": False,
                },
                "shared_worker": "timeout",
            },
        }
        self.assertEqual(
            identity.worker_mismatches(report),
            {"service_worker": ["userAgent"], "shared_worker": ["timeout"]},
        )


class BlockingScoreTests(unittest.TestCase):
    def test_listed_hosts_avoid_the_hsts_preload_hosts_that_break_http_fixtures(
        self,
    ) -> None:
        hosts = extensions.fixture_hosts()
        for preloaded in (
            "www.google-analytics.com",
            "connect.facebook.net",
            "bat.bing.com",
        ):
            self.assertNotIn(preloaded, hosts)
        self.assertIn(PAGE_HOST, hosts)

    def test_score_counts_blocked_listed_loaded_controls_and_hidden_targets(
        self,
    ) -> None:
        resources = {url: "error" for url in extensions.LISTED}
        resources[extensions.LISTED[0]] = "loaded"
        resources.update({url: "loaded" for url in extensions.CONTROLS})
        hidden = {
            "#top-ad": True,
            ".ad-unit": False,
            "#control-box": False,
            "#cookie-banner": True,
        }
        result = extensions.score({"resources": resources, "hidden": hidden})
        self.assertEqual(result["listedBlocked"], len(extensions.LISTED) - 1)
        self.assertEqual(result["listedLoaded"], [extensions.LISTED[0]])
        self.assertEqual(result["controlsLoaded"], len(extensions.CONTROLS))
        self.assertEqual(result["hidden"], ["#top-ad"])
        self.assertEqual(result["hiddenTotal"], 2)
        self.assertEqual(result["controlsHidden"], ["#cookie-banner"])
        self.assertEqual(extensions.score(None), {"error": "no report"})

    def test_routing_maps_every_fixture_host_and_bypasses_the_proxy_only_when_kept(
        self,
    ) -> None:
        kept = extensions.routing_switches(keep_proxy=True)
        self.assertTrue(kept[0].startswith("--host-resolver-rules=MAP "))
        for host in extensions.fixture_hosts():
            self.assertIn(f"MAP {host} 127.0.0.1", kept[0])
        self.assertTrue(kept[1].startswith("--proxy-bypass-list="))
        self.assertEqual(len(extensions.routing_switches(keep_proxy=False)), 1)

    def test_blocking_url_moves_the_page_off_loopback_and_carries_resources(
        self,
    ) -> None:
        class Site:
            def url(self, page: str, run: str) -> str:
                return f"http://127.0.0.1:8000/{page}?run={run}"

        url = extensions.blocking_url(cast(Any, Site()), "r1")
        parts = urllib.parse.urlsplit(url)
        self.assertEqual(parts.hostname, PAGE_HOST)
        resources = json.loads(urllib.parse.parse_qs(parts.query)["resources"][0])
        self.assertEqual(resources, [*extensions.LISTED, *extensions.CONTROLS])

    def test_force_list_and_external_extension_point_at_the_web_store(self) -> None:
        listed = plistlib.loads(extensions.force_list_plist([extensions.UBOL_ID]))
        self.assertEqual(
            listed["ExtensionInstallForcelist"],
            [f"{extensions.UBOL_ID};{extensions.WEB_STORE_UPDATE}"],
        )
        name, body = extensions.external_extension(extensions.UBOL_ID)
        self.assertEqual(name, f"{extensions.UBOL_ID}.json")
        self.assertEqual(
            json.loads(body), {"external_update_url": extensions.WEB_STORE_UPDATE}
        )

    def test_server_hits_strip_ports_and_queries(self) -> None:
        hits = extensions.server_hits(
            [
                {"host": "ib.adnxs.com:9000", "path": "/px.gif?a=1"},
                {"host": "ib.adnxs.com:9000", "path": "/px.gif"},
            ]
        )
        self.assertEqual(hits, ["ib.adnxs.com/px.gif"])

    def test_button_probe_scrolls_and_quotes_its_label(self) -> None:
        probe = extensions.button_centre('Add "to" Chrome')
        self.assertIn(json.dumps('Add "to" Chrome'), probe)
        self.assertIn("scrollIntoView", probe)

    def test_firefox_routing_resolves_and_bypasses_the_same_hosts(self) -> None:
        prefs = firefox_blocking.routing_prefs(["a.example", "b.example"])
        self.assertEqual(prefs["network.dns.localDomains"], "a.example,b.example")
        self.assertEqual(prefs["network.proxy.no_proxies_on"], "a.example,b.example")


class TuningTests(unittest.TestCase):
    def test_actions_are_paired_with_a_no_op_baseline(self) -> None:
        self.assertEqual(
            set(ACTIONS), {"none", "freeze", "pressure", "purge", "gc", "discard"}
        )
        self.assertIsNone(ACTIONS["none"](cast(Any, None), []))

    def test_process_kind_names_chromium_process_types(self) -> None:
        self.assertEqual(process_kind("/x/Google Chrome --user-data-dir=/p"), "browser")
        self.assertEqual(process_kind("/x/Helper --type=renderer --a"), "renderer")
        self.assertEqual(
            process_kind(
                "/x/Helper --type=utility --utility-sub-type=network.mojom.NetworkService"
            ),
            "utility:NetworkService",
        )
        self.assertEqual(
            process_kind("/x/chrome_crashpad_handler --database=/d"), "crashpad"
        )

    def test_setups_separate_each_e11_trait(self) -> None:
        self.assertEqual(
            {
                s: (
                    enables_page(s),
                    detaches(s),
                    navigates_from_blank(s),
                    steps(s),
                    delay(s),
                )
                for s in SETUPS
            },
            {
                "attached": (False, False, False, (), 0.0),
                "page-enable": (True, False, False, (), 0.0),
                "detach": (False, True, False, (), 0.0),
                "page-enable-detach": (True, True, False, (), 0.0),
                "blank-navigate": (False, False, True, (), 0.0),
                "stepped": (False, False, False, (5, 10), 0.0),
                "e11": (True, True, True, (5, 10), 0.0),
                "late": (False, False, False, (), 60.0),
            },
        )

    def test_only_discarding_enables_the_debug_web_uis(self) -> None:
        self.assertEqual(set(LOCAL_STATE), {"discard"})
        self.assertIs(LOCAL_STATE["discard"]["internal_only_uis_enabled"], True)

    def test_delta_is_after_minus_before(self) -> None:
        self.assertEqual(
            delta({"phys_footprint_mib": 100.0}, {"phys_footprint_mib": 87.55}), -12.5
        )


class WrapperTests(unittest.TestCase):
    def test_loading_start_loads_each_extension_after_the_original_start(self) -> None:
        calls: list[tuple[str, dict[str, str]]] = []

        class Browser:
            def call(self, method: str, params: dict[str, str]) -> dict[str, str]:
                calls.append((method, params))
                return {"id": params["path"][-1]}

        def original(
            binary: Path, profile: Path, switches: list[str]
        ) -> tuple[Browser, str]:
            return Browser(), "page"

        loaded: list[dict[str, str]] = []
        start = efficiency_wrap.loading_start(
            original, [Path("/x/a"), Path("/x/b")], loaded
        )
        self.assertEqual(start(Path("/b"), Path("/p"), [])[1], "page")
        self.assertEqual([c[1]["path"] for c in calls], ["/x/a", "/x/b"])
        self.assertEqual(loaded, [{"id": "a"}, {"id": "b"}])

    def test_settle_overrides_only_the_settle_time(self) -> None:
        @dataclass(frozen=True)
        class Settings:
            settle_seconds: float = 10.0
            idle_seconds: float = 20.0

        module: Any = types.ModuleType("harness")
        module.HarnessSettings = Settings
        efficiency_wrap.with_settle(module, None)
        self.assertIs(module.HarnessSettings, Settings)
        efficiency_wrap.with_settle(module, 45.0)
        self.assertEqual(module.HarnessSettings(), Settings(45.0, 20.0))

    def test_stream_params_add_every_nth_frame_only_when_skipping(self) -> None:
        self.assertEqual(
            handoff_wrap.stream_params(50, (1280, 800), 1),
            {"format": "jpeg", "quality": 50, "maxWidth": 1280, "maxHeight": 800},
        )
        self.assertEqual(
            handoff_wrap.stream_params(70, (1920, 1080), 2)["everyNthFrame"], 2
        )

    def test_configure_streams_and_measures_latency_at_the_chosen_viewer(
        self,
    ) -> None:
        calls: list[tuple[str, dict[str, Any]]] = []
        seen: list[dict[str, tuple[int, int]]] = []

        class StreamingBrowser:
            def call(self, method: str, params: dict[str, Any]) -> None:
                calls.append((method, params))

        module: Any = types.ModuleType("measure_handoff")
        module.StreamingBrowser = StreamingBrowser
        module.VIEWERS = {"viewer-1920x1080": (1920, 1080)}

        def latency() -> None:
            seen.append(dict(module.VIEWERS))

        module.latency = latency
        handoff_wrap.configure(module, 90, (1280, 800), 2)
        self.assertEqual(module.QUALITY, 90)
        self.assertEqual(module.VIEWERS, {"viewer-1280x800": (1280, 800)})
        module.latency()
        self.assertEqual(seen, [{"viewer-1920x1080": (1280, 800)}])
        self.assertEqual(module.VIEWERS, {"viewer-1280x800": (1280, 800)})
        cast(Any, StreamingBrowser()).start((1280, 800))
        self.assertEqual(calls[0][1]["everyNthFrame"], 2)


if __name__ == "__main__":
    unittest.main()
