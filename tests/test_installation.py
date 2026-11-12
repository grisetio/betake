from __future__ import annotations

import asyncio
import dataclasses
import json
import os
import stat
import tempfile
import unittest
from pathlib import Path
from typing import cast
from unittest import mock

from betake.broker import Broker
from betake.camoufox_driver import (
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxTransport,
)
from betake.firefox_driver import (
    APPLICATION_INI_IN_APP,
    EXECUTABLE_IN_APP,
    PATCH_MANIFEST_IN_APP,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
)
from betake.firefox_releases import RELEASE_LINE_ENV, ReleaseLine
from betake.installation import (
    ADDON_PATHS_ENV,
    BROKER_ENGINE_ENV,
    BROWSER_DIR_ENVS,
    CAMOUFOX_ADDON_PATH_ENV,
    CAMOUFOX_DISABLE_ADDONS_ENV,
    DISABLE_ADDONS_ENV,
    LEFTOVER_CREDENTIAL_FILES,
    PHISHING_LIST_ENV,
    BrokerEngine,
    InstallationPaths,
    _serve_broker,
    create_production_broker,
    firefox_driver_config,
    serve_installation_from_environment,
    setup_firefox_installation,
    setup_installation,
)
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_identity import IdentityField, load_machine_identity
from betake.machine_setup import MachineSetup
from betake.private_browsing import PrivateBrowsing
from betake.protocol import ProtocolError
from betake.protocol.errors import IDENTITY_INCOMPATIBLE
from betake.registry import ACCOUNT_SITE_PACING, DEFAULT_SITE_PACING
from betake.security_hold import watch_state_path
from betake.tailnet_node import (
    TAILNET_HELPER_ENV,
    TAILNET_STATE_FILE,
    TailnetSettings,
)
from betake.tailnet_view import TailnetView
from tests import live_engines
from tests.broker_test_support import FakeDriver, RunningBroker, run_cli
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY, measured_as
from tests.test_camoufox_driver import VALID_IDENTITY, FakeTransport, make_browser_dir

PATCHED_VERSION = "159.0"
PATCHED_TAG = "FIREFOX_159_0_RELEASE"
PATCHED_BUILD_ID = "20261101031749"


def make_patched_build(
    root: Path, version: str = PATCHED_VERSION, tag: str = PATCHED_TAG
) -> Path:
    browser_dir = root / "firefox-patched"
    app = browser_dir / "Nightly.app"
    for relative in (EXECUTABLE_IN_APP, APPLICATION_INI_IN_APP):
        (app / relative).parent.mkdir(parents=True, exist_ok=True)
    (app / EXECUTABLE_IN_APP).write_bytes(b"")
    (app / APPLICATION_INI_IN_APP).write_text(
        f"[App]\nVersion={version}\nBuildID={PATCHED_BUILD_ID}\n", encoding="utf-8"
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
    def paths(self, root: Path) -> InstallationPaths:
        return InstallationPaths(
            data_dir=root / "data",
            runtime_dir=root / "runtime",
            browser_dir=root / "browser",
        )

    def environment(self, root: Path) -> dict[str, str]:
        return {
            "BETAKE_DATA_DIR": str(root / "data"),
            "BETAKE_RUNTIME_DIR": str(root / "runtime"),
            "BETAKE_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
        }

    def test_from_environment_parses_addon_disable_setting(self) -> None:
        for name in (DISABLE_ADDONS_ENV, CAMOUFOX_DISABLE_ADDONS_ENV):
            for value, expected in ((None, False), ("0", False), ("1", True)):
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/betake-installation"))
                    if value is not None:
                        environment[name] = value
                    self.assertIs(
                        expected,
                        InstallationPaths.from_environment(environment).disable_addons,
                    )

            for value in ("", "true", "2"):
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/betake-installation"))
                    environment[name] = value
                    with self.assertRaisesRegex(
                        RuntimeError, f"{name} must be unset, '0', or '1'"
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
        for name in (ADDON_PATHS_ENV, CAMOUFOX_ADDON_PATH_ENV):
            for value, expected in cases:
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/betake-installation"))
                    if value is not None:
                        environment[name] = value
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
        for name in (ADDON_PATHS_ENV, CAMOUFOX_ADDON_PATH_ENV):
            for value, message in cases:
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/betake-installation"))
                    environment[name] = value
                    with self.assertRaisesRegex(RuntimeError, f"{name} .*{message}"):
                        InstallationPaths.from_environment(environment)

    def test_the_camoufox_addon_names_may_repeat_the_engine_neutral_ones(
        self,
    ) -> None:
        listed = os.pathsep.join(("/addons/ubo", "/addons/consent"))
        environment = {
            **self.environment(Path("/tmp/betake-installation")),
            ADDON_PATHS_ENV: listed,
            CAMOUFOX_ADDON_PATH_ENV: listed,
            DISABLE_ADDONS_ENV: "1",
            CAMOUFOX_DISABLE_ADDONS_ENV: "1",
        }

        paths = InstallationPaths.from_environment(environment)

        self.assertEqual(
            (Path("/addons/ubo"), Path("/addons/consent")), paths.addon_paths
        )
        self.assertIs(True, paths.disable_addons)

    def test_the_camoufox_addon_names_must_agree_with_the_engine_neutral_ones(
        self,
    ) -> None:
        cases = (
            (ADDON_PATHS_ENV, "/addons/ubo", CAMOUFOX_ADDON_PATH_ENV, ""),
            (
                ADDON_PATHS_ENV,
                os.pathsep.join(("/addons/ubo", "/addons/consent")),
                CAMOUFOX_ADDON_PATH_ENV,
                os.pathsep.join(("/addons/consent", "/addons/ubo")),
            ),
            (DISABLE_ADDONS_ENV, "0", CAMOUFOX_DISABLE_ADDONS_ENV, "1"),
        )
        for name, value, legacy, legacy_value in cases:
            with self.subTest(name=name, value=value, legacy_value=legacy_value):
                environment = {
                    **self.environment(Path("/tmp/betake-installation")),
                    name: value,
                    legacy: legacy_value,
                }
                with self.assertRaisesRegex(
                    RuntimeError, f"{name} and {legacy} disagree; set only {name}"
                ):
                    InstallationPaths.from_environment(environment)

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
                browser_dir=make_browser_dir(root),
                account_sites=("bank.example",),
            )

            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", FakeTransport()),
            )

            self.assertEqual(
                ACCOUNT_SITE_PACING, broker._pacing.pacing_for("bank.example")
            )
            self.assertEqual(
                DEFAULT_SITE_PACING, broker._pacing.pacing_for("example.org")
            )

    def test_from_environment_reads_an_optional_tailnet_helper(self) -> None:
        root = Path("/tmp/live-web-installation")
        for value, expected in (
            (None, None),
            ("", None),
            (
                "/store/live-web-tailnet",
                TailnetSettings(
                    Path("/store/live-web-tailnet"), root / "data" / "tailnet"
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
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
                tailnet_helper=root / "live-web-tailnet",
            )
            state = root / "data" / "tailnet"
            for configured in (False, True):
                with self.subTest(configured=configured):
                    if configured:
                        state.mkdir(parents=True, mode=0o700)
                        (state / TAILNET_STATE_FILE).write_bytes(b"{}")
                    broker = create_production_broker(
                        root / "broker.sock",
                        paths,
                        transport=cast("CamoufoxTransport", FakeTransport()),
                    )
                    self.assertEqual(
                        configured,
                        isinstance(broker._handoff_server, TailnetView),
                    )
                    self.assertEqual(configured, broker._local_view is None)
                    self.assertEqual(configured, broker._view_passkeys is None)
            self.assertFalse((root / "live-web-tailnet").exists())

    def test_setup_rejects_any_missing_or_invalid_addon_path(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            valid = root / "ubo"
            valid.mkdir()
            (valid / "manifest.json").write_text("{}", encoding="utf-8")
            without_manifest = root / "without-manifest"
            without_manifest.mkdir()
            for invalid in (
                root / "missing",
                without_manifest,
                valid / "manifest.json",
            ):
                with self.subTest(invalid=invalid.name):
                    paths = InstallationPaths(
                        data_dir=root / "data",
                        runtime_dir=root / "runtime",
                        browser_dir=root / "browser",
                        addon_paths=(valid, invalid),
                    )
                    with self.assertRaisesRegex(
                        ProtocolError, f"add-on at {invalid} is missing or invalid"
                    ):
                        setup_installation(paths)

    def test_setup_does_not_require_addon_when_addons_are_disabled(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=root / "browser",
                addon_paths=(root / "missing-ubo", root / "missing-consent"),
                disable_addons=True,
            )

            with (
                mock.patch("betake.installation.prepare_browser_artifacts"),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                setup_installation(paths)

            self.assertFalse(any(path.exists() for path in paths.addon_paths))
            self.assertTrue(paths.identity_path.is_file())

    def test_setup_uses_packaged_browser_and_addon_without_fetching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            addon_paths = (root / "ubo", root / "consent")
            for addon_path in addon_paths:
                addon_path.mkdir()
                (addon_path / "manifest.json").write_text("{}", encoding="utf-8")
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
                addon_paths=addon_paths,
            )

            with (
                mock.patch(
                    "betake.installation._run_artifact_command",
                    side_effect=AssertionError(
                        "packaged setup fetched browser artifacts"
                    ),
                ),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                setup_installation(paths)

            self.assertTrue(paths.identity_path.is_file())

    def test_setup_prepares_the_exact_pinned_browser_artifact(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            calls: list[list[str]] = []

            def fetch(command: list[str]) -> None:
                calls.append(command)
                make_browser_dir(root)

            with (
                mock.patch(
                    "betake.installation._run_artifact_command", side_effect=fetch
                ),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                setup_installation(self.paths(root))

            self.assertEqual(1, len(calls))
            self.assertEqual("-m", calls[0][1])
            self.assertEqual("camoufox", calls[0][2])
            self.assertEqual("fetch", calls[0][3])
            self.assertEqual("official/158.0.1-beta.41", calls[0][4])

    def test_first_agent_command_sets_up_the_installation_and_launches(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
            )
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )

            with (
                mock.patch(
                    "betake.installation._run_artifact_command",
                    side_effect=AssertionError("packaged browser was fetched"),
                ),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
                RunningBroker(broker, start_browser=False),
            ):
                listed = run_cli(root, ("tab", "list", "--json"))

            self.assertEqual(0, listed.returncode, listed.stdout + listed.stderr)
            self.assertEqual(1, len(transport.launches))
            self.assertTrue(paths.identity_path.is_file())
            for path, mode in (
                (paths.data_dir, 0o700),
                (paths.runtime_dir, 0o700),
                (paths.profile_dir, 0o700),
                (paths.identity_path, 0o600),
            ):
                self.assertEqual(mode, stat.S_IMODE(path.stat().st_mode), path)

    def test_launch_setup_resumes_after_artifact_preparation_is_interrupted(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = self.paths(root)
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )

            with (
                mock.patch(
                    "betake.installation.prepare_browser_artifacts",
                    side_effect=RuntimeError("download interrupted"),
                ),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
                RunningBroker(broker, start_browser=False) as running,
                self.assertRaisesRegex(RuntimeError, "download interrupted"),
            ):
                running.launch_browser()

            self.assertEqual([], transport.launches)
            self.assertTrue(paths.identity_path.is_file())
            identity_before = paths.identity_path.read_bytes()

            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )
            with (
                mock.patch(
                    "betake.installation.prepare_browser_artifacts",
                    side_effect=lambda _path: make_browser_dir(root),
                ),
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    side_effect=AssertionError("identity regenerated"),
                ),
                RunningBroker(broker),
            ):
                pass

            self.assertEqual(1, len(transport.launches))
            self.assertEqual(identity_before, paths.identity_path.read_bytes())

    def test_unsafe_installation_path_fails_the_launch_as_identity_incompatible(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "data").mkdir(mode=0o700)
            (root / "data" / "profile").write_text("not a directory", encoding="utf-8")
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                InstallationPaths(
                    data_dir=root / "data",
                    runtime_dir=root / "runtime",
                    browser_dir=make_browser_dir(root),
                ),
                transport=cast("CamoufoxTransport", transport),
            )

            with RunningBroker(broker, start_browser=False):
                attempted = run_cli(root, ("tab", "list", "--json"))
                failure = broker._launch_failure

            self.assertEqual(1, attempted.returncode)
            self.assertEqual(
                "browser_unavailable", json.loads(attempted.stdout)["error"]["code"]
            )
            self.assertIsNotNone(failure)
            assert failure is not None
            self.assertEqual(LaunchFailureCause.IDENTITY_INCOMPATIBLE, failure.cause)
            self.assertEqual([], transport.launches)

    def test_production_broker_carries_addon_opt_out_to_launch(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
                addon_paths=(root / "missing-ubo", root / "missing-consent"),
                disable_addons=True,
            )
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )

            with (
                mock.patch(
                    "betake.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
                RunningBroker(broker) as running,
            ):
                running.stop_browser()

            self.assertEqual(1, len(transport.launches))
            self.assertEqual(paths.addon_paths, transport.launches[0].addon_paths)
            self.assertIs(True, transport.launches[0].disable_addons)

    def test_launch_reports_profile_in_use_without_adopting_owner(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
            )
            with mock.patch(
                "betake.camoufox_driver._generate_identity",
                return_value=VALID_IDENTITY,
            ):
                setup_installation(paths)

            config = CamoufoxDriverConfig(
                profile_dir=paths.profile_dir,
                browser_dir=paths.browser_dir,
                identity_path=paths.identity_path,
                profile_authority_path=paths.profile_authority_path,
            )
            owner_transport = FakeTransport()
            owner = CamoufoxDriver(
                config, transport=cast("CamoufoxTransport", owner_transport)
            )
            asyncio.run(owner.start())
            contender_transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", contender_transport),
            )
            try:
                with RunningBroker(broker, start_browser=False):
                    attempted = run_cli(root, ("tab", "list", "--json"))
                    failure = broker._launch_failure
                self.assertEqual(1, attempted.returncode)
                self.assertEqual(
                    "browser_unavailable",
                    json.loads(attempted.stdout)["error"]["code"],
                )
                self.assertIsNotNone(failure)
                assert failure is not None
                self.assertEqual(LaunchFailureCause.PROFILE_IN_USE, failure.cause)
                self.assertEqual([], contender_transport.launches)
                self.assertEqual(1, len(owner_transport.launches))
            finally:
                asyncio.run(owner.stop())

    def test_launch_reports_corrupt_identity_without_launching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
            )
            paths.profile_dir.mkdir(parents=True, mode=0o700)
            paths.data_dir.chmod(0o700)
            paths.identity_path.write_text("{not json", encoding="utf-8")
            paths.identity_path.chmod(0o600)
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )

            with RunningBroker(broker, start_browser=False):
                attempted = run_cli(root, ("tab", "list", "--json"))
                failure = broker._launch_failure

            self.assertEqual(1, attempted.returncode)
            self.assertIsNotNone(failure)
            assert failure is not None
            self.assertEqual(LaunchFailureCause.IDENTITY_INCOMPATIBLE, failure.cause)
            self.assertEqual([], transport.launches)

    def test_launches_present_the_same_identity_after_broker_restarts(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
            )
            launches = []
            for restart in range(2):
                transport = FakeTransport()
                broker = create_production_broker(
                    root / "broker.sock",
                    paths,
                    transport=cast("CamoufoxTransport", transport),
                )
                with (
                    mock.patch(
                        "betake.camoufox_driver._generate_identity",
                        return_value=VALID_IDENTITY,
                        side_effect=(
                            None
                            if restart == 0
                            else AssertionError("identity regenerated")
                        ),
                    ),
                    RunningBroker(broker) as running,
                ):
                    running.stop_browser()
                launches.append(transport.launches[0])

            self.assertEqual(launches[0], launches[1])


class BrokerEngineEnvironmentTests(unittest.TestCase):
    def environment(self, **variables: str) -> dict[str, str]:
        return {
            "BETAKE_DATA_DIR": "/tmp/betake-installation/data",
            "BETAKE_RUNTIME_DIR": "/tmp/betake-installation/runtime",
            **variables,
        }

    def test_camoufox_stays_the_default_engine(self) -> None:
        for value in (None, "", "camoufox"):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox"
                )
                if value is not None:
                    environment[BROKER_ENGINE_ENV] = value

                paths = InstallationPaths.from_environment(environment)

                self.assertIs(BrokerEngine.CAMOUFOX, paths.engine)
                self.assertEqual(Path("/store/camoufox"), paths.browser_dir)

    def test_camoufox_reads_no_firefox_variable(self) -> None:
        environment = self.environment(
            BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox",
            BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
            **{RELEASE_LINE_ENV: "nightly"},
        )

        paths = InstallationPaths.from_environment(environment)

        self.assertIs(BrokerEngine.CAMOUFOX, paths.engine)
        self.assertEqual(Path("/store/camoufox"), paths.browser_dir)

    def test_each_engine_needs_its_own_browser_directory(self) -> None:
        for engine, missing in (
            (BrokerEngine.CAMOUFOX, "BETAKE_CAMOUFOX_BROWSER_DIR"),
            (BrokerEngine.FIREFOX_PATCHED, "BETAKE_FIREFOX_PATCHED_BROWSER_DIR"),
        ):
            with self.subTest(engine=engine):
                other = next(
                    name for name in BROWSER_DIR_ENVS.values() if name != missing
                )
                environment = self.environment(
                    **{BROKER_ENGINE_ENV: engine.value, other: "/store/other"}
                )
                with self.assertRaisesRegex(
                    RuntimeError, f"not configured: {missing}$"
                ):
                    InstallationPaths.from_environment(environment)

    def test_the_patched_build_is_launched_from_its_own_directory(self) -> None:
        environment = self.environment(
            BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox",
            BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
            **{BROKER_ENGINE_ENV: "firefox-patched"},
        )

        paths = InstallationPaths.from_environment(environment)

        self.assertIs(BrokerEngine.FIREFOX_PATCHED, paths.engine)
        self.assertEqual(Path("/store/firefox"), paths.browser_dir)

    def test_no_build_but_the_patched_one_can_be_selected(self) -> None:
        for value in ("firefox-signed", "firefox", "Camoufox", "chromium"):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_CAMOUFOX_BROWSER_DIR="/store/camoufox",
                    BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
                    **{BROKER_ENGINE_ENV: value},
                )
                with self.assertRaisesRegex(
                    RuntimeError,
                    f"{BROKER_ENGINE_ENV} must be unset or one of "
                    "'camoufox', 'firefox-patched'",
                ):
                    InstallationPaths.from_environment(environment)

    def test_the_patched_build_follows_the_watchers_release_line(self) -> None:
        for value, expected in ((None, ReleaseLine.RAPID), ("esr", ReleaseLine.ESR)):
            with self.subTest(value=value):
                environment = self.environment(
                    BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
                    **{BROKER_ENGINE_ENV: "firefox-patched"},
                )
                if value is not None:
                    environment[RELEASE_LINE_ENV] = value

                paths = InstallationPaths.from_environment(environment)

                self.assertIs(expected, paths.release_line)

        environment = self.environment(
            BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
            **{BROKER_ENGINE_ENV: "firefox-patched", RELEASE_LINE_ENV: "nightly"},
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
        self.paths = InstallationPaths(
            data_dir=self.root / "data",
            runtime_dir=self.root / "runtime",
            browser_dir=make_patched_build(self.root),
            addon_paths=(make_addon(self.root, "ubo", "ubo@example.invalid"),),
            phishing_list=self.root / "phishing-filter.txt",
            engine=BrokerEngine.FIREFOX_PATCHED,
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

        driving = broker._driver
        assert isinstance(driving, PrivateBrowsing)
        main = driving._main
        assert isinstance(main, FirefoxDriver)
        config: FirefoxDriverConfig = main._config
        self.assertIs(FirefoxBuild.PATCHED, config.build)
        self.assertEqual(PATCHED_VERSION, config.release.version)
        self.assertEqual(self.paths.data_dir / "firefox-profile", config.profile_dir)
        self.assertNotEqual(self.paths.profile_dir, config.profile_dir)
        self.assertNotEqual(
            self.paths.profile_authority_path, config.profile_authority_path
        )
        self.assertEqual(self.paths.addon_paths, config.addon_paths)
        self.assertEqual(self.paths.phishing_list, config.phishing_list)
        self.assertIs(self.machine, main._machine)
        self.assertIs(self.machine, broker._machine_setup)
        hold = broker._security_hold
        assert hold is not None
        self.assertEqual(watch_state_path(self.paths.data_dir), hold.state_path)
        self.assertIs(ReleaseLine.RAPID, hold.line)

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

    def test_setup_accepts_a_complete_build_and_leaves_camoufox_state_alone(
        self,
    ) -> None:
        self.setup()

        self.assertEqual(
            0o700, stat.S_IMODE(self.paths.firefox_profile_dir.stat().st_mode)
        )
        self.assertFalse(self.paths.identity_path.exists())

    def test_setup_refuses_a_missing_build_before_measuring_the_machine(
        self,
    ) -> None:
        config = firefox_driver_config(self.paths)
        (self.paths.browser_dir / "Nightly.app" / EXECUTABLE_IN_APP).unlink()

        with self.assertRaises(LaunchCheckError) as refused:
            setup_firefox_installation(self.paths, config, self.machine)

        self.assertIs(LaunchFailureCause.FILE_MISSING, refused.exception.cause)

        self.assertFalse(self.paths.machine_identity_path.exists())

    def test_setup_refuses_a_patch_manifest_that_is_missing_or_another_builds(
        self,
    ) -> None:
        manifest_path = self.paths.browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP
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
                write_patch_manifest(self.paths.browser_dir, manifest)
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
        broker = self.broker()
        (self.paths.browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP).unlink()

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
                "BETAKE_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment())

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
                "BETAKE_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }

            async def serve(_broker: Broker) -> int:
                return 0

            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment())


if __name__ == "__main__":
    unittest.main()
