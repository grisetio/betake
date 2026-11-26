from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import io
import json
import os
import stat
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import cast
from unittest import mock

from betake.adapter.firefox import firefox_adapter
from betake.adapter.process import ADAPTER_COMMAND_ENV, ProcessLauncher
from betake.adapter.proxy import AdapterProxy
from betake.broker import Broker
from betake.firefox_driver import (
    APPLICATION_INI_IN_APP,
    EXECUTABLE_IN_APP,
    PATCH_MANIFEST_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    FirefoxRelease,
)
from betake.firefox_releases import RELEASE_LINE_ENV, ReleaseLine
from betake.handoff import HandoffServer
from betake.installation import (
    ADDON_PATHS_ENV,
    BROKER_ENGINE_ENV,
    BROWSER_DIR_ENVS,
    DISABLE_ADDONS_ENV,
    LEFTOVER_CREDENTIAL_FILES,
    PHISHING_LIST_ENV,
    SERVE_VIEW_ON_LOOPBACK_ENV,
    BrokerEngine,
    InstallationPaths,
    _serve_broker,
    adapter_config,
    create_production_broker,
    firefox_driver_config,
    paths_from_adapter_config,
    pin_release,
    serve_installation_from_environment,
    setup_firefox_installation,
)
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_identity import IdentityField, load_machine_identity
from betake.machine_setup import MachineSetup
from betake.protocol import ProtocolError
from betake.protocol.clock import (
    CLOCK_ROLE_REFUSED_DETAIL,
    CONTROLLABLE_CLOCK_FLAG,
    ClockReading,
    ReadClock,
)
from betake.protocol.errors import IDENTITY_INCOMPATIBLE, SENSITIVE_INPUT
from betake.registry import ACCOUNT_SITE_PACING, DEFAULT_SITE_PACING
from betake.security_hold import watch_state_path
from betake.tailnet_node import (
    TAILNET_HELPER_ENV,
    TAILNET_STATE_FILE,
    TailnetSettings,
)
from betake.tailnet_view import TailnetNotSetUp, TailnetView
from tests import live_engines
from tests.adapter_loopback import Loopback
from tests.broker_test_support import (
    ClockRefused,
    FakeDriver,
    RunningBroker,
    run_cli,
    tell_clock,
)
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY, measured_as

PATCHED_VERSION = "159.0"
PATCHED_TAG = "FIREFOX_159_0_RELEASE"
PATCHED_BUILD_ID = "20261101031749"


def make_patched_build(
    root: Path,
    version: str = PATCHED_VERSION,
    tag: str = PATCHED_TAG,
    build_id: str = PATCHED_BUILD_ID,
) -> Path:
    browser_dir = root / "firefox-patched"
    app = browser_dir / "Nightly.app"
    for relative in (EXECUTABLE_IN_APP, APPLICATION_INI_IN_APP):
        (app / relative).parent.mkdir(parents=True, exist_ok=True)
    (app / EXECUTABLE_IN_APP).write_bytes(b"")
    (app / APPLICATION_INI_IN_APP).write_text(
        f"[App]\nVersion={version}\nBuildID={build_id}\n", encoding="utf-8"
    )
    write_patch_manifest(browser_dir, {"format": 1, "tag": tag, "patches": []})
    return browser_dir


def write_patch_manifest(browser_dir: Path, manifest: object) -> None:
    (browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP).write_text(
        json.dumps(manifest), encoding="utf-8"
    )


def make_addon(root: Path, name: str, gecko_id: str | None) -> Path:
    addon = root / name
    addon.mkdir()
    settings = {} if gecko_id is None else {"gecko": {"id": gecko_id}}
    (addon / "manifest.json").write_text(
        json.dumps({"browser_specific_settings": settings}), encoding="utf-8"
    )
    return addon


class BrokerServeTests(unittest.IsolatedAsyncioTestCase):
    async def test_serve_runs_until_stopped_and_removes_its_socket(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = Broker(
                root / "broker.sock",
                driver=FakeDriver("https://example.test/"),
            )
            stop = asyncio.Event()
            serving = asyncio.create_task(_serve_broker(broker, stop=stop))
            for _attempt in range(20):
                if broker.socket_path.exists():
                    break
                await asyncio.sleep(0)

            self.assertTrue(broker.socket_path.is_socket())
            stop.set()
            self.assertEqual(0, await serving)
            self.assertFalse(broker.socket_path.exists())


class InstallationTests(unittest.TestCase):
    def environment(self, root: Path) -> dict[str, str]:
        return {
            "BETAKE_DATA_DIR": str(root / "data"),
            "BETAKE_RUNTIME_DIR": str(root / "runtime"),
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(root / "browser"),
        }

    def broker(self, root: Path, paths: InstallationPaths) -> Broker:
        return create_production_broker(
            root / "broker.sock",
            paths,
            machine_setup=MachineSetup(
                paths.data_dir,
                measure=lambda: measured_as(SYNTHETIC_IDENTITY),
                repository=root / "repository",
            ),
        )

    def test_from_environment_parses_addon_disable_setting(self) -> None:
        for value, expected in ((None, False), ("0", False), ("1", True)):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                if value is not None:
                    environment[DISABLE_ADDONS_ENV] = value
                self.assertIs(
                    expected,
                    InstallationPaths.from_environment(environment).disable_addons,
                )

        for value in ("", "true", "2"):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                environment[DISABLE_ADDONS_ENV] = value
                with self.assertRaisesRegex(
                    RuntimeError, f"{DISABLE_ADDONS_ENV} must be unset, '0', or '1'"
                ):
                    InstallationPaths.from_environment(environment)

    def test_from_environment_reads_an_optional_phishing_list(self) -> None:
        for value, expected in (
            (None, None),
            ("", None),
            ("/lists/phishing-filter.txt", Path("/lists/phishing-filter.txt")),
        ):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                if value is not None:
                    environment[PHISHING_LIST_ENV] = value
                self.assertEqual(
                    expected,
                    InstallationPaths.from_environment(environment).phishing_list,
                )

    def test_from_environment_orders_addon_paths_and_accepts_a_single_path(
        self,
    ) -> None:
        cases = (
            (None, ()),
            ("", ()),
            ("/addons/ubo", (Path("/addons/ubo"),)),
            (
                os.pathsep.join(("/addons/ubo", "/addons/consent")),
                (Path("/addons/ubo"), Path("/addons/consent")),
            ),
            (
                os.pathsep.join(("/addons/consent", "/addons/ubo")),
                (Path("/addons/consent"), Path("/addons/ubo")),
            ),
        )
        for value, expected in cases:
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                if value is not None:
                    environment[ADDON_PATHS_ENV] = value
                self.assertEqual(
                    expected,
                    InstallationPaths.from_environment(environment).addon_paths,
                )

    def test_from_environment_rejects_invalid_addon_path_lists(self) -> None:
        cases = (
            (os.pathsep.join(("/addons/ubo", "")), "empty entries"),
            (os.pathsep.join(("", "/addons/ubo")), "empty entries"),
            (os.pathsep.join(("/addons/ubo", "", "/addons/consent")), "empty entries"),
            (os.pathsep, "empty entries"),
            (os.pathsep.join(("/addons/ubo", "/addons/ubo")), "repeat"),
        )
        for value, message in cases:
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                environment[ADDON_PATHS_ENV] = value
                with self.assertRaisesRegex(
                    RuntimeError, f"{ADDON_PATHS_ENV} .*{message}"
                ):
                    InstallationPaths.from_environment(environment)

    def test_the_retired_camoufox_variables_configure_nothing(self) -> None:
        environment = {
            **self.environment(Path("/tmp/betake-installation")),
            "BETAKE_CAMOUFOX_BROWSER_DIR": "/store/camoufox",
            "BETAKE_CAMOUFOX_ADDON_PATH": "/addons/ubo",
            "BETAKE_CAMOUFOX_DISABLE_ADDONS": "1",
        }

        paths = InstallationPaths.from_environment(environment)

        self.assertEqual(Path("/tmp/betake-installation/browser"), paths.browser_dir)
        self.assertEqual((), paths.addon_paths)
        self.assertIs(False, paths.disable_addons)

    def test_from_environment_extends_the_account_tier_with_registrable_domains(
        self,
    ) -> None:
        cases = (
            (None, ()),
            ("", ()),
            ("bank.example", ("bank.example",)),
            (" Bank.Example , example.org", ("bank.example", "example.org")),
        )
        for value, expected in cases:
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                if value is not None:
                    environment["BETAKE_ACCOUNT_TIER_SITES"] = value
                self.assertEqual(
                    expected,
                    InstallationPaths.from_environment(environment).account_sites,
                )

        for value in ("www.bank.example,", ",", "https://bank.example", "com", "a b"):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                environment["BETAKE_ACCOUNT_TIER_SITES"] = value
                with self.assertRaisesRegex(RuntimeError, "BETAKE_ACCOUNT_TIER_SITES"):
                    InstallationPaths.from_environment(environment)

    def test_production_broker_paces_configured_account_sites_strictly(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_patched_build(root),
                account_sites=("bank.example",),
            )

            broker = self.broker(root, paths)

            self.assertEqual(
                ACCOUNT_SITE_PACING, broker._pacing.pacing_for("bank.example")
            )
            self.assertEqual(
                DEFAULT_SITE_PACING, broker._pacing.pacing_for("example.org")
            )

    def test_production_broker_refuses_uploads_under_its_own_state(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_patched_build(root),
            )
            broker = self.broker(root, paths)
            upload = {"name": "x", "path": "", "content": "eA=="}
            outside = root / "elsewhere" / "x"

            for protected in (
                paths.firefox_profile_dir / "cookies.sqlite",
                paths.journal_dir / "x",
                paths.capture_dir / "x",
                paths.look_dir / "x",
                paths.download_dir / "x",
                paths.runtime_dir / "x",
            ):
                with self.subTest(path=protected.relative_to(root)):
                    with self.assertRaises(ProtocolError) as raised:
                        broker._upload_file({**upload, "path": str(protected)})
                    self.assertEqual(SENSITIVE_INPUT, raised.exception.code)

            self.assertEqual(
                b"x", broker._upload_file({**upload, "path": str(outside)}).content
            )

    def test_from_environment_reads_an_optional_tailnet_helper(self) -> None:
        root = Path("/tmp/betake-installation")
        for value, expected in (
            (None, None),
            ("", None),
            (
                "/store/betake-tailnet",
                TailnetSettings(
                    Path("/store/betake-tailnet"), root / "data" / "tailnet"
                ),
            ),
        ):
            with self.subTest(value=value):
                environment = self.environment(root)
                if value is not None:
                    environment[TAILNET_HELPER_ENV] = value
                self.assertEqual(
                    expected, InstallationPaths.from_environment(environment).tailnet
                )

    def test_the_production_broker_serves_the_view_on_the_tailnet_after_setup(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            browser_dir = make_patched_build(root)
            state = root / "data" / "tailnet"
            for helper, configured, loopback, view in (
                (None, False, False, TailnetNotSetUp),
                (root / "betake-tailnet", False, False, TailnetNotSetUp),
                (None, False, True, HandoffServer),
                (root / "betake-tailnet", False, True, HandoffServer),
                (root / "betake-tailnet", True, False, TailnetView),
                (root / "betake-tailnet", True, True, TailnetView),
            ):
                with self.subTest(
                    helper=helper, configured=configured, loopback=loopback
                ):
                    if configured and not state.exists():
                        state.mkdir(parents=True, mode=0o700)
                        (state / TAILNET_STATE_FILE).write_bytes(b"{}")
                    paths = InstallationPaths(
                        data_dir=root / "data",
                        runtime_dir=root / "runtime",
                        browser_dir=browser_dir,
                        tailnet_helper=helper,
                        serve_view_on_loopback=loopback,
                    )
                    broker = self.broker(root, paths)
                    self.assertIs(view, type(broker._handoff_server))
            self.assertFalse((root / "betake-tailnet").exists())

    def test_from_environment_serves_the_view_on_loopback_only_when_set(
        self,
    ) -> None:
        for value, expected in ((None, False), ("0", False), ("1", True)):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/betake-installation"))
                if value is not None:
                    environment[SERVE_VIEW_ON_LOOPBACK_ENV] = value
                self.assertEqual(
                    expected,
                    InstallationPaths.from_environment(
                        environment
                    ).serve_view_on_loopback,
                )
        environment = self.environment(Path("/tmp/betake-installation"))
        environment[SERVE_VIEW_ON_LOOPBACK_ENV] = "yes"
        with self.assertRaisesRegex(RuntimeError, SERVE_VIEW_ON_LOOPBACK_ENV):
            InstallationPaths.from_environment(environment)


class BrokerEngineEnvironmentTests(unittest.TestCase):
    def environment(self, **variables: str) -> dict[str, str]:
        return {
            "BETAKE_DATA_DIR": "/tmp/betake-installation/data",
            "BETAKE_RUNTIME_DIR": "/tmp/betake-installation/runtime",
            **variables,
        }

    def test_the_patched_build_is_the_default_engine(self) -> None:
        for value in (None, "", "firefox-patched"):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox"
                )
                if value is not None:
                    environment[BROKER_ENGINE_ENV] = value

                paths = InstallationPaths.from_environment(environment)

                self.assertIs(BrokerEngine.FIREFOX_PATCHED, paths.engine)
                self.assertEqual(Path("/store/firefox"), paths.browser_dir)

    def test_the_engine_needs_its_own_browser_directory(self) -> None:
        environment = self.environment(BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox")

        with self.assertRaisesRegex(
            RuntimeError, "not configured: BETAKE_FIREFOX_PATCHED_BROWSER_DIR$"
        ):
            InstallationPaths.from_environment(environment)

    def test_an_adapter_override_needs_no_browser_directory(self) -> None:
        environment = self.environment(
            **{ADAPTER_COMMAND_ENV: json.dumps(["betake-other-adapter"])}
        )

        paths = InstallationPaths.from_environment(environment)

        self.assertIsNone(paths.browser_dir)
        self.assertIsNone(
            paths_from_adapter_config(adapter_config(paths).decode()).browser_dir
        )

    def test_an_adapter_override_pins_its_browser_directory_when_given(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            browser_dir = make_patched_build(Path(directory))
            environment = self.environment(
                BETAKE_FIREFOX_PATCHED_BROWSER_DIR=str(browser_dir),
                **{ADAPTER_COMMAND_ENV: json.dumps(["betake-other-adapter"])},
            )
            paths = InstallationPaths.from_environment(environment)

            pinned = pin_release(paths, ("betake-other-adapter",))

            self.assertEqual(
                firefox_driver_config(paths).release, pinned.expected_release
            )

    def test_no_build_but_the_patched_one_can_be_selected(self) -> None:
        for value in ("camoufox", "firefox-signed", "firefox", "chromium"):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox",
                    BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
                    **{BROKER_ENGINE_ENV: value},
                )
                with self.assertRaisesRegex(
                    RuntimeError,
                    f"{BROKER_ENGINE_ENV} must be unset or one of 'firefox-patched'$",
                ):
                    InstallationPaths.from_environment(environment)

    def test_the_patched_build_follows_the_watchers_release_line(self) -> None:
        for value, expected in ((None, ReleaseLine.RAPID), ("esr", ReleaseLine.ESR)):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox"
                )
                if value is not None:
                    environment[RELEASE_LINE_ENV] = value

                paths = InstallationPaths.from_environment(environment)

                self.assertIs(expected, paths.release_line)

        environment = self.environment(
            BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
            **{RELEASE_LINE_ENV: "nightly"},
        )
        with self.assertRaisesRegex(RuntimeError, RELEASE_LINE_ENV):
            InstallationPaths.from_environment(environment)

    def test_production_engines_share_the_live_suites_names(self) -> None:
        for engine in BrokerEngine:
            with self.subTest(engine=engine):
                suite_engine = live_engines.Engine(engine.value)
                self.assertEqual(
                    live_engines.BROWSER_DIR_ENVS[suite_engine],
                    BROWSER_DIR_ENVS[engine],
                )

    def test_selecting_the_broker_engine_never_turns_on_the_live_suite(self) -> None:
        for engine in BrokerEngine:
            with self.subTest(engine=engine):
                self.assertFalse(
                    live_engines.live_suite_enabled({BROKER_ENGINE_ENV: engine.value})
                )


class FirefoxInstallationTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.browser_dir = make_patched_build(self.root)
        self.paths = InstallationPaths(
            data_dir=self.root / "data",
            runtime_dir=self.root / "runtime",
            browser_dir=self.browser_dir,
            addon_paths=(make_addon(self.root, "ubo", "ubo@example.invalid"),),
            phishing_list=self.root / "phishing-filter.txt",
        )
        self.measured = measured_as(SYNTHETIC_IDENTITY)
        self.machine = MachineSetup(
            self.paths.data_dir,
            measure=lambda: self.measured,
            repository=self.root / "repository",
        )

    def setup(self, paths: InstallationPaths | None = None) -> None:
        chosen = self.paths if paths is None else paths
        setup_firefox_installation(chosen, firefox_driver_config(chosen), self.machine)

    def broker(self) -> Broker:
        return create_production_broker(
            self.root / "broker.sock", self.paths, machine_setup=self.machine
        )

    def assert_refused(
        self, cause: LaunchFailureCause, paths: InstallationPaths
    ) -> None:
        config = firefox_driver_config(paths)
        with self.assertRaises(LaunchCheckError) as refused:
            setup_firefox_installation(paths, config, self.machine)
        self.assertIs(cause, refused.exception.cause)

    def test_the_broker_drives_the_patched_build_on_a_profile_of_its_own(
        self,
    ) -> None:
        broker = self.broker()
        adapter = firefox_adapter(
            paths_from_adapter_config(adapter_config(self.paths).decode()),
            self.machine,
        )

        self.assertIsInstance(broker._driver, AdapterProxy)
        main = adapter.main
        config: FirefoxDriverConfig = main._config
        self.assertIs(FirefoxBuild.PATCHED, config.build)
        self.assertEqual(PATCHED_VERSION, config.release.version)
        self.assertEqual(self.paths.data_dir / "firefox-profile", config.profile_dir)
        self.assertEqual(self.paths.addon_paths, config.addon_paths)
        self.assertEqual(self.paths.phishing_list, config.phishing_list)
        self.assertIs(self.machine, main._machine)
        self.assertIs(self.machine, broker._machine_setup)
        hold = broker._security_hold
        assert hold is not None
        self.assertEqual(watch_state_path(self.paths.data_dir), hold.state_path)
        self.assertIs(ReleaseLine.RAPID, hold.line)

    def test_the_adapter_refuses_a_build_other_than_the_one_the_broker_started_with(
        self,
    ) -> None:
        broker = self.broker()
        launcher = cast("AdapterProxy", broker._driver)._launcher
        make_patched_build(self.root, "160.0", "FIREFOX_160_0_RELEASE")

        written = cast("ProcessLauncher", launcher)._write_config()
        started = paths_from_adapter_config(written.read_text(encoding="utf-8"))

        self.assertEqual(
            FirefoxRelease(PATCHED_VERSION, PATCHED_BUILD_ID), started.expected_release
        )
        self.assert_refused(LaunchFailureCause.BROWSER_VERSION_MISMATCH, started)
        self.assertFalse(self.paths.machine_identity_path.exists())

    def test_a_new_adapter_refuses_a_rebuild_of_the_same_version(self) -> None:
        broker = self.broker()
        launcher = cast("AdapterProxy", broker._driver)._launcher
        make_patched_build(self.root, build_id="20261201000000")

        written = cast("ProcessLauncher", launcher)._write_config()
        started = paths_from_adapter_config(written.read_text(encoding="utf-8"))

        self.assert_refused(LaunchFailureCause.BROWSER_VERSION_MISMATCH, started)
        self.assertFalse(self.paths.machine_identity_path.exists())

    def test_a_running_adapter_reads_the_build_again_before_each_launch(
        self,
    ) -> None:
        broker = self.broker()
        launcher = cast("AdapterProxy", broker._driver)._launcher
        written = cast("ProcessLauncher", launcher)._write_config()
        adapter = firefox_adapter(
            paths_from_adapter_config(written.read_text(encoding="utf-8")),
            self.machine,
        )
        launch = adapter.launch
        assert launch is not None

        for version, build_id in (
            ("160.0", PATCHED_BUILD_ID),
            (PATCHED_VERSION, "20261201000000"),
        ):
            with self.subTest(version=version, build_id=build_id):
                make_patched_build(self.root, version, build_id=build_id)
                with self.assertRaises(LaunchCheckError) as refused:
                    launch.prepare()
                self.assertIs(
                    LaunchFailureCause.BROWSER_VERSION_MISMATCH,
                    refused.exception.cause,
                )
                self.assertFalse(self.paths.machine_identity_path.exists())

    def test_the_broker_starts_before_any_identity_exists(self) -> None:
        self.broker()

        self.assertFalse(self.paths.machine_identity_path.exists())

    def test_setup_measures_this_machine_into_an_owner_only_identity(self) -> None:
        self.setup()

        self.assertEqual(
            dataclasses.replace(SYNTHETIC_IDENTITY, graphics=None),
            load_machine_identity(self.paths.machine_identity_path),
        )
        self.assertEqual(
            0o600, stat.S_IMODE(self.paths.machine_identity_path.stat().st_mode)
        )
        (report,) = self.machine.take_reports()
        self.assertTrue(report.set_up)

    def test_setup_makes_the_installation_directories_owner_only(self) -> None:
        self.setup()

        for path in (
            self.paths.data_dir,
            self.paths.runtime_dir,
            self.paths.firefox_profile_dir,
        ):
            self.assertEqual(0o700, stat.S_IMODE(path.stat().st_mode), path)

    def test_setup_refuses_an_installation_path_that_is_not_a_directory(
        self,
    ) -> None:
        self.paths.data_dir.mkdir(mode=0o700)
        self.paths.firefox_profile_dir.write_text("not a directory", encoding="utf-8")

        with self.assertRaises(ProtocolError) as refused:
            self.setup()

        self.assertEqual(IDENTITY_INCOMPATIBLE, refused.exception.code)

    def test_setup_rejects_any_missing_or_invalid_addon_path(self) -> None:
        valid = self.paths.addon_paths[0]
        without_manifest = self.root / "without-manifest"
        without_manifest.mkdir()
        for invalid in (
            self.root / "missing",
            without_manifest,
            valid / "manifest.json",
        ):
            with self.subTest(invalid=invalid.name):
                paths = dataclasses.replace(self.paths, addon_paths=(valid, invalid))
                with self.assertRaisesRegex(
                    ProtocolError, f"add-on at {invalid} is missing or invalid"
                ):
                    self.setup(paths)

    def test_setup_does_not_require_add_ons_when_they_are_disabled(self) -> None:
        paths = dataclasses.replace(
            self.paths,
            addon_paths=(self.root / "missing-ubo", self.root / "missing-consent"),
            disable_addons=True,
        )

        self.setup(paths)

        self.assertFalse(any(path.exists() for path in paths.addon_paths))
        self.assertIs(True, firefox_driver_config(paths).disable_addons)

    def test_setup_refuses_a_missing_build_before_measuring_the_machine(
        self,
    ) -> None:
        config = firefox_driver_config(self.paths)
        (self.browser_dir / "Nightly.app" / EXECUTABLE_IN_APP).unlink()

        with self.assertRaises(LaunchCheckError) as refused:
            setup_firefox_installation(self.paths, config, self.machine)

        self.assertIs(LaunchFailureCause.FILE_MISSING, refused.exception.cause)

        self.assertFalse(self.paths.machine_identity_path.exists())

    def test_setup_refuses_a_patch_manifest_that_is_missing_or_another_builds(
        self,
    ) -> None:
        manifest_path = self.browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP
        cases: tuple[tuple[str, object], ...] = (
            ("another format", {"format": 2, "tag": PATCHED_TAG, "patches": []}),
            ("no patch list", {"format": 1, "tag": PATCHED_TAG}),
            ("no tag", {"format": 1, "patches": []}),
            (
                "another version",
                {"format": 1, "tag": "FIREFOX_159_0_1_RELEASE", "patches": []},
            ),
            (
                "another line",
                {"format": 1, "tag": "FIREFOX_159_0esr_RELEASE", "patches": []},
            ),
            ("not an object", []),
        )
        for name, manifest in cases:
            with self.subTest(name):
                write_patch_manifest(self.browser_dir, manifest)
                self.assert_refused(
                    LaunchFailureCause.PATCH_MANIFEST_MISMATCH, self.paths
                )

        manifest_path.write_text("{not json", encoding="utf-8")
        self.assert_refused(LaunchFailureCause.PATCH_MANIFEST_MISMATCH, self.paths)
        manifest_path.unlink()
        self.assert_refused(LaunchFailureCause.PATCH_MANIFEST_MISMATCH, self.paths)

    def test_an_esr_build_runs_only_on_the_esr_line(self) -> None:
        esr = dataclasses.replace(
            self.paths,
            browser_dir=make_patched_build(
                self.root / "esr", "140.5.0", "FIREFOX_140_5_0esr_RELEASE"
            ),
            release_line=ReleaseLine.ESR,
        )

        self.setup(esr)
        self.assert_refused(
            LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
            dataclasses.replace(esr, release_line=ReleaseLine.RAPID),
        )

    def test_setup_refuses_add_ons_the_browser_could_not_load(self) -> None:
        shared = make_addon(self.root, "shared", "ubo@example.invalid")
        cases = (
            ("missing", (self.root / "missing",), "is missing or invalid"),
            (
                "no Gecko ID",
                (make_addon(self.root, "anonymous", None),),
                "names no Gecko ID",
            ),
            ("shared Gecko ID", (*self.paths.addon_paths, shared), "share the Gecko"),
        )
        for name, addon_paths, message in cases:
            with self.subTest(name):
                paths = dataclasses.replace(self.paths, addon_paths=addon_paths)
                with self.assertRaisesRegex(ProtocolError, message):
                    self.setup(paths)

        self.setup(
            dataclasses.replace(
                self.paths, addon_paths=cases[0][1], disable_addons=True
            )
        )

    def test_setup_replaces_the_identity_of_a_machine_that_changed(self) -> None:
        self.setup()
        self.machine.take_reports()
        self.measured = dataclasses.replace(
            self.measured, logical_cores=SYNTHETIC_IDENTITY.logical_cores + 1
        )

        self.setup()

        self.assertEqual(
            SYNTHETIC_IDENTITY.logical_cores + 1,
            load_machine_identity(self.paths.machine_identity_path).logical_cores,
        )
        (report,) = self.machine.take_reports()
        self.assertEqual(
            [IdentityField.LOGICAL_CORES], [change.field for change in report.changes]
        )

    def test_an_unusable_identity_refuses_the_launch_with_its_next_step(
        self,
    ) -> None:
        self.setup()
        self.paths.machine_identity_path.write_text("{}", encoding="utf-8")

        with self.assertRaisesRegex(ProtocolError, "remove that file") as refused:
            self.setup()

        self.assertEqual(IDENTITY_INCOMPATIBLE, refused.exception.code)
        self.assertIn("betake machine identity", str(refused.exception))

    def test_a_launch_on_an_incomplete_build_fails_before_spawning(self) -> None:
        adapter = firefox_adapter(self.paths, self.machine)
        broker = create_production_broker(
            self.root / "broker.sock",
            self.paths,
            machine_setup=self.machine,
            driver=AdapterProxy(
                Loopback(adapter.serve), on_machine_report=self.machine.adopt
            ),
        )
        (self.browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP).unlink()

        with (
            mock.patch(
                "asyncio.create_subprocess_exec",
                side_effect=AssertionError("a browser was spawned"),
            ) as spawn,
            RunningBroker(broker, start_browser=False),
        ):
            attempted = run_cli(self.root, ("tab", "list", "--json"))
            failure = broker._launch_failure

        self.assertEqual(1, attempted.returncode)
        self.assertEqual(
            "browser_unavailable", json.loads(attempted.stdout)["error"]["code"]
        )
        assert failure is not None
        self.assertIs(LaunchFailureCause.PATCH_MANIFEST_MISMATCH, failure.cause)
        spawn.assert_not_called()


class LeftoverCredentialTests(unittest.TestCase):
    def test_broker_startup_removes_leftover_credential_files_before_serving(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data_dir = root / "data"
            data_dir.mkdir(mode=0o700)
            for name in LEFTOVER_CREDENTIAL_FILES:
                (data_dir / name).write_text("leftover\n", encoding="utf-8")
            kept = data_dir / "kept.json"
            kept.write_text("{}", encoding="utf-8")
            present_while_serving: list[str] = []

            async def serve(_broker: Broker) -> int:
                present_while_serving.extend(
                    name
                    for name in LEFTOVER_CREDENTIAL_FILES
                    if (data_dir / name).exists()
                )
                return 0

            environment = {
                "BETAKE_DATA_DIR": str(data_dir),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment(()))

            self.assertEqual(
                ("admin.credential", "administrator-authority.json"),
                LEFTOVER_CREDENTIAL_FILES,
            )
            self.assertEqual([], present_while_serving)
            self.assertTrue(kept.is_file())

    def test_broker_starts_when_no_leftover_files_exist(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = {
                "BETAKE_DATA_DIR": str(root / "data"),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }

            async def serve(_broker: Broker) -> int:
                return 0

            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment(()))

    def test_a_data_directory_that_is_a_file_is_refused_in_one_line(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data_file = root / "data"
            data_file.write_text("", encoding="utf-8")
            environment = {
                "BETAKE_DATA_DIR": str(data_file),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }
            stderr = io.StringIO()
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker") as serve,
                contextlib.redirect_stderr(stderr),
            ):
                status = serve_installation_from_environment(())

            self.assertEqual(1, status)
            self.assertEqual(
                "betake-broker: BETAKE_DATA_DIR must hold a directory the broker "
                f"can write: {data_file}\n",
                stderr.getvalue(),
            )
            serve.assert_not_called()


class ClockRoleLaunchTests(unittest.TestCase):
    def answer(self, arguments: tuple[str, ...]) -> ClockReading | ClockRefused:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            socket_path = root / "broker.sock"
            answers: list[ClockReading | ClockRefused] = []

            def read() -> ClockReading | ClockRefused:
                try:
                    return tell_clock(socket_path, ReadClock())
                except ClockRefused as refused:
                    return refused

            async def serve(broker: Broker) -> int:
                await broker.start()
                try:
                    with ThreadPoolExecutor(max_workers=1) as client:
                        answers.append(
                            await asyncio.get_running_loop().run_in_executor(
                                client, read
                            )
                        )
                finally:
                    await broker.close()
                return 0

            environment = {
                "BETAKE_DATA_DIR": str(root / "data"),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(socket_path),
            }
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch.object(sys, "argv", ["betake-broker", *arguments]),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment())
            return answers[0]

    def test_the_installed_launch_refuses_the_clock_role(self) -> None:
        answer = self.answer(())

        self.assertIsInstance(answer, ClockRefused)
        assert isinstance(answer, ClockRefused)
        self.assertEqual(
            {
                "type": "error",
                "error": {
                    "code": "protocol_violation",
                    "detail": f"invalid_handshake: {CLOCK_ROLE_REFUSED_DETAIL}",
                },
            },
            answer.message,
        )

    def test_only_the_flag_gives_the_broker_a_clock_role(self) -> None:
        answer = self.answer((CONTROLLABLE_CLOCK_FLAG,))

        self.assertIsInstance(answer, ClockReading)
        assert isinstance(answer, ClockReading)
        self.assertEqual(0, answer.monotonic_us)


if __name__ == "__main__":
    unittest.main()
