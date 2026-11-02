from __future__ import annotations

import asyncio
import json
import os
import stat
import tempfile
import unittest
from pathlib import Path
from typing import cast
from unittest import mock

from live_web.broker import Broker
from live_web.camoufox_driver import (
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxTransport,
)
from live_web.installation import (
    ADDON_PATHS_ENV,
    CAMOUFOX_ADDON_PATH_ENV,
    CAMOUFOX_DISABLE_ADDONS_ENV,
    DISABLE_ADDONS_ENV,
    LEFTOVER_CREDENTIAL_FILES,
    InstallationPaths,
    _serve_broker,
    create_production_broker,
    serve_installation_from_environment,
    setup_installation,
)
from live_web.launch_failures import LaunchFailureCause
from live_web.protocol import ProtocolError
from live_web.registry import ACCOUNT_SITE_PACING, DEFAULT_SITE_PACING
from tests.broker_test_support import FakeDriver, RunningBroker, run_cli
from tests.test_camoufox_driver import VALID_IDENTITY, FakeTransport, make_browser_dir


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
            "LIVE_WEB_DATA_DIR": str(root / "data"),
            "LIVE_WEB_RUNTIME_DIR": str(root / "runtime"),
            "LIVE_WEB_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
        }

    def test_from_environment_parses_addon_disable_setting(self) -> None:
        for name in (DISABLE_ADDONS_ENV, CAMOUFOX_DISABLE_ADDONS_ENV):
            for value, expected in ((None, False), ("0", False), ("1", True)):
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/live-web-installation"))
                    if value is not None:
                        environment[name] = value
                    self.assertIs(
                        expected,
                        InstallationPaths.from_environment(environment).disable_addons,
                    )

            for value in ("", "true", "2"):
                with self.subTest(name=name, value=value):
                    environment = self.environment(Path("/tmp/live-web-installation"))
                    environment[name] = value
                    with self.assertRaisesRegex(
                        RuntimeError, f"{name} must be unset, '0', or '1'"
                    ):
                        InstallationPaths.from_environment(environment)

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
                    environment = self.environment(Path("/tmp/live-web-installation"))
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
                    environment = self.environment(Path("/tmp/live-web-installation"))
                    environment[name] = value
                    with self.assertRaisesRegex(RuntimeError, f"{name} .*{message}"):
                        InstallationPaths.from_environment(environment)

    def test_the_camoufox_addon_names_may_repeat_the_engine_neutral_ones(
        self,
    ) -> None:
        listed = os.pathsep.join(("/addons/ubo", "/addons/consent"))
        environment = {
            **self.environment(Path("/tmp/live-web-installation")),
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
                    **self.environment(Path("/tmp/live-web-installation")),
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
                environment = self.environment(Path("/tmp/live-web-installation"))
                if value is not None:
                    environment["LIVE_WEB_ACCOUNT_TIER_SITES"] = value
                self.assertEqual(
                    expected,
                    InstallationPaths.from_environment(environment).account_sites,
                )

        for value in ("www.bank.example,", ",", "https://bank.example", "com", "a b"):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/live-web-installation"))
                environment["LIVE_WEB_ACCOUNT_TIER_SITES"] = value
                with self.assertRaisesRegex(
                    RuntimeError, "LIVE_WEB_ACCOUNT_TIER_SITES"
                ):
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
                        ProtocolError, f"addon at {invalid} is missing or invalid"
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
                mock.patch("live_web.installation.prepare_browser_artifacts"),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.installation._run_artifact_command",
                    side_effect=AssertionError(
                        "packaged setup fetched browser artifacts"
                    ),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.installation._run_artifact_command", side_effect=fetch
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.installation._run_artifact_command",
                    side_effect=AssertionError("packaged browser was fetched"),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=RuntimeError("download interrupted"),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=lambda _path: make_browser_dir(root),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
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
                    "live_web.camoufox_driver._generate_identity",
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
                "live_web.camoufox_driver._generate_identity",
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
                        "live_web.camoufox_driver._generate_identity",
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
                "LIVE_WEB_DATA_DIR": str(data_dir),
                "LIVE_WEB_RUNTIME_DIR": str(root / "runtime"),
                "LIVE_WEB_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
                "LIVE_WEB_SOCKET_PATH": str(root / "broker.sock"),
            }
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("live_web.installation._serve_broker", side_effect=serve),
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
                "LIVE_WEB_DATA_DIR": str(root / "data"),
                "LIVE_WEB_RUNTIME_DIR": str(root / "runtime"),
                "LIVE_WEB_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
                "LIVE_WEB_SOCKET_PATH": str(root / "broker.sock"),
            }

            async def serve(_broker: Broker) -> int:
                return 0

            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("live_web.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment())


if __name__ == "__main__":
    unittest.main()
