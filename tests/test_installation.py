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
from live_web.cli import main
from live_web.installation import (
    InstallationPaths,
    _serve_broker,
    create_production_broker,
    setup_installation,
)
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
                credentials=(),
                administrator_credentials=(),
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


class InstallationCliTests(unittest.TestCase):
    def paths(self, root: Path) -> InstallationPaths:
        return InstallationPaths(
            data_dir=root / "data",
            runtime_dir=root / "runtime",
            browser_dir=root / "browser",
            credential_path=root / "secrets" / "admin.credential",
        )

    def environment(self, root: Path) -> dict[str, str]:
        return {
            "LIVE_WEB_DATA_DIR": str(root / "data"),
            "LIVE_WEB_RUNTIME_DIR": str(root / "runtime"),
            "LIVE_WEB_CAMOUFOX_BROWSER_DIR": str(root / "browser"),
            "LIVE_WEB_CREDENTIAL_PATH": str(root / "secrets" / "admin.credential"),
        }

    def test_from_environment_parses_addon_disable_setting(self) -> None:
        for value, expected in ((None, False), ("0", False), ("1", True)):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/live-web-installation"))
                if value is not None:
                    environment["LIVE_WEB_CAMOUFOX_DISABLE_ADDONS"] = value
                with mock.patch.dict(os.environ, environment, clear=True):
                    self.assertIs(
                        expected,
                        InstallationPaths.from_environment().disable_addons,
                    )

        for value in ("", "true", "2"):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/live-web-installation"))
                environment["LIVE_WEB_CAMOUFOX_DISABLE_ADDONS"] = value
                with (
                    mock.patch.dict(os.environ, environment, clear=True),
                    self.assertRaisesRegex(
                        RuntimeError,
                        "LIVE_WEB_CAMOUFOX_DISABLE_ADDONS must be unset, '0', or '1'",
                    ),
                ):
                    InstallationPaths.from_environment()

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
                environment = self.environment(Path("/tmp/live-web-installation"))
                if value is not None:
                    environment["LIVE_WEB_CAMOUFOX_ADDON_PATH"] = value
                with mock.patch.dict(os.environ, environment, clear=True):
                    self.assertEqual(
                        expected, InstallationPaths.from_environment().addon_paths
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
                environment = self.environment(Path("/tmp/live-web-installation"))
                environment["LIVE_WEB_CAMOUFOX_ADDON_PATH"] = value
                with (
                    mock.patch.dict(os.environ, environment, clear=True),
                    self.assertRaisesRegex(RuntimeError, message),
                ):
                    InstallationPaths.from_environment()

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
                with mock.patch.dict(os.environ, environment, clear=True):
                    self.assertEqual(
                        expected, InstallationPaths.from_environment().account_sites
                    )

        for value in ("www.bank.example,", ",", "https://bank.example", "com", "a b"):
            with self.subTest(value=value):
                environment = self.environment(Path("/tmp/live-web-installation"))
                environment["LIVE_WEB_ACCOUNT_TIER_SITES"] = value
                with (
                    mock.patch.dict(os.environ, environment, clear=True),
                    self.assertRaisesRegex(RuntimeError, "LIVE_WEB_ACCOUNT_TIER_SITES"),
                ):
                    InstallationPaths.from_environment()

    def test_production_broker_paces_configured_account_sites_strictly(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
                credential_path=root / "secrets" / "admin.credential",
                account_sites=("bank.example",),
            )
            with mock.patch(
                "live_web.camoufox_driver._generate_identity",
                return_value=VALID_IDENTITY,
            ):
                setup_installation(paths)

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
                        credential_path=root / "secrets" / "admin.credential",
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
                credential_path=root / "secrets" / "admin.credential",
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
                result = setup_installation(paths)

            self.assertFalse(any(path.exists() for path in paths.addon_paths))
            self.assertEqual(
                [str(path) for path in paths.addon_paths], result["addon_paths"]
            )

    def test_production_broker_carries_addon_opt_out_to_launch(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = InstallationPaths(
                data_dir=root / "data",
                runtime_dir=root / "runtime",
                browser_dir=make_browser_dir(root),
                credential_path=root / "secrets" / "admin.credential",
                addon_paths=(root / "missing-ubo", root / "missing-consent"),
                disable_addons=True,
            )
            with mock.patch(
                "live_web.camoufox_driver._generate_identity",
                return_value=VALID_IDENTITY,
            ):
                setup_installation(paths)

            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                paths,
                transport=cast("CamoufoxTransport", transport),
            )
            with RunningBroker(broker, start_browser=False):
                started = run_cli(
                    root,
                    ("admin", "browser", "start", "--json"),
                    credential_path=paths.credential_path,
                )
                stopped = run_cli(
                    root,
                    ("admin", "browser", "stop", "--json"),
                    credential_path=paths.credential_path,
                )

            self.assertEqual(0, started.returncode, started.stdout + started.stderr)
            self.assertEqual(0, stopped.returncode, stopped.stdout + stopped.stderr)
            self.assertEqual(1, len(transport.launches))
            self.assertEqual(paths.addon_paths, transport.launches[0].addon_paths)
            self.assertIs(True, transport.launches[0].disable_addons)

    def test_setup_resumes_after_artifact_preparation_is_interrupted(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)
            stdout = __import__("io").StringIO()
            stderr = __import__("io").StringIO()

            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch(
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=RuntimeError("download interrupted"),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                interrupted = main(
                    ["admin", "setup", "--json"],
                    stdout=stdout,
                    stderr=stderr,
                )

            identity_path = root / "data" / "profile" / "identity.json"
            credential_path = root / "secrets" / "admin.credential"
            authority_path = root / "data" / "administrator-authority.json"
            self.assertEqual(1, interrupted)
            self.assertTrue(identity_path.is_file())
            self.assertTrue(credential_path.is_file())
            self.assertTrue(authority_path.is_file())
            identity_before = identity_path.read_bytes()
            credential_before = credential_path.read_bytes()

            stdout = __import__("io").StringIO()
            stderr = __import__("io").StringIO()
            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch("live_web.installation.prepare_browser_artifacts"),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    side_effect=AssertionError("identity regenerated"),
                ),
            ):
                resumed = main(
                    ["admin", "setup", "--json"],
                    stdout=stdout,
                    stderr=stderr,
                )

            result = json.loads(stdout.getvalue())["result"]
            self.assertEqual(0, resumed)
            self.assertEqual("", stderr.getvalue())
            self.assertEqual(str(root / "data" / "profile"), result["profile_dir"])
            self.assertEqual(str(credential_path), result["credential_path"])
            self.assertEqual(identity_before, identity_path.read_bytes())
            self.assertEqual(credential_before, credential_path.read_bytes())
            self.assertNotIn(
                credential_path.read_text(encoding="utf-8").strip(),
                authority_path.read_text(encoding="utf-8"),
            )
            for path, mode in (
                (root / "data", 0o700),
                (root / "data" / "profile", 0o700),
                (root / "secrets", 0o700),
                (identity_path, 0o600),
                (credential_path, 0o600),
                (authority_path, 0o600),
            ):
                self.assertEqual(mode, stat.S_IMODE(path.stat().st_mode), path)

    def test_setup_reports_unsafe_installation_path_as_identity_incompatible(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)
            (root / "data").write_text("not a directory", encoding="utf-8")
            stdout = __import__("io").StringIO()
            stderr = __import__("io").StringIO()

            with mock.patch.dict(os.environ, environment, clear=False):
                status = main(
                    ["admin", "setup", "--json"],
                    stdout=stdout,
                    stderr=stderr,
                )

            self.assertEqual(1, status)
            self.assertEqual("", stderr.getvalue())
            self.assertEqual(
                "identity_incompatible",
                json.loads(stdout.getvalue())["error"]["code"],
            )

    def test_setup_uses_packaged_browser_and_addon_without_fetching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)
            browser_dir = make_browser_dir(root)
            addon_paths = (root / "ubo", root / "consent")
            for addon_path in addon_paths:
                addon_path.mkdir()
                (addon_path / "manifest.json").write_text("{}", encoding="utf-8")
            environment["LIVE_WEB_CAMOUFOX_BROWSER_DIR"] = str(browser_dir)
            environment["LIVE_WEB_CAMOUFOX_ADDON_PATH"] = os.pathsep.join(
                str(addon_path) for addon_path in addon_paths
            )
            stdout = __import__("io").StringIO()

            with (
                mock.patch.dict(os.environ, environment, clear=False),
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
                status = main(
                    ["admin", "setup", "--json"],
                    stdout=stdout,
                    stderr=__import__("io").StringIO(),
                )

            self.assertEqual(0, status)
            self.assertEqual(
                [str(addon_path) for addon_path in addon_paths],
                json.loads(stdout.getvalue())["result"]["addon_paths"],
            )

    def test_setup_prepares_the_exact_pinned_browser_artifact(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)
            calls: list[list[str]] = []

            def fetch(command: list[str]) -> None:
                calls.append(command)
                make_browser_dir(root)

            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch(
                    "live_web.installation._run_artifact_command", side_effect=fetch
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                status = main(
                    ["admin", "setup"],
                    stdout=__import__("io").StringIO(),
                    stderr=__import__("io").StringIO(),
                )

            self.assertEqual(0, status)
            self.assertEqual(1, len(calls))
            self.assertEqual("-m", calls[0][1])
            self.assertEqual("camoufox", calls[0][2])
            self.assertEqual("fetch", calls[0][3])
            self.assertEqual("official/156.0.1-beta.36", calls[0][4])

    def test_browser_start_reports_profile_in_use_without_adopting_owner(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)

            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch(
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=lambda _path: make_browser_dir(root),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                self.assertEqual(
                    0,
                    main(
                        ["admin", "setup"],
                        stdout=__import__("io").StringIO(),
                        stderr=__import__("io").StringIO(),
                    ),
                )

            config = CamoufoxDriverConfig(
                profile_dir=root / "data" / "profile",
                browser_dir=root / "browser",
                identity_path=root / "data" / "profile" / "identity.json",
                profile_authority_path=root / "runtime" / "profile-authority.json",
            )
            owner_transport = FakeTransport()
            owner = CamoufoxDriver(
                config, transport=cast("CamoufoxTransport", owner_transport)
            )
            __import__("asyncio").run(owner.start())
            contender_transport = FakeTransport()
            broker = Broker(
                root / "broker.sock",
                credentials=(),
                administrator_authority_path=(
                    root / "data" / "administrator-authority.json"
                ),
                workspace_authority_path=root / "data" / "workspace-authority.json",
                driver=CamoufoxDriver(
                    config,
                    transport=cast("CamoufoxTransport", contender_transport),
                ),
            )
            try:
                with RunningBroker(broker, start_browser=False):
                    attempted = run_cli(
                        root,
                        ("admin", "browser", "start", "--json"),
                        credential_path=root / "secrets" / "admin.credential",
                    )
                self.assertEqual(1, attempted.returncode)
                self.assertEqual(
                    "profile_in_use",
                    json.loads(attempted.stdout)["error"]["code"],
                )
                self.assertEqual([], contender_transport.launches)
                self.assertEqual(1, len(owner_transport.launches))
            finally:
                __import__("asyncio").run(owner.stop())

    def test_browser_start_reports_corrupt_identity_without_launching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)
            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch(
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=lambda _path: make_browser_dir(root),
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                self.assertEqual(
                    0,
                    main(
                        ["admin", "setup"],
                        stdout=__import__("io").StringIO(),
                        stderr=__import__("io").StringIO(),
                    ),
                )

            identity_path = root / "data" / "profile" / "identity.json"
            identity_path.write_text("{not json", encoding="utf-8")
            identity_path.chmod(0o600)
            transport = FakeTransport()
            broker = create_production_broker(
                root / "broker.sock",
                self.paths(root),
                transport=cast("CamoufoxTransport", transport),
            )
            with RunningBroker(broker, start_browser=False):
                attempted = run_cli(
                    root,
                    ("admin", "browser", "start", "--json"),
                    credential_path=root / "secrets" / "admin.credential",
                )

            self.assertEqual(1, attempted.returncode)
            self.assertEqual(
                "identity_incompatible",
                json.loads(attempted.stdout)["error"]["code"],
            )
            self.assertEqual([], transport.launches)

    def test_setup_credential_starts_the_same_identity_after_clean_broker_restart(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = self.environment(root)

            def prepare(_browser_dir: Path) -> None:
                make_browser_dir(root)

            with (
                mock.patch.dict(os.environ, environment, clear=False),
                mock.patch(
                    "live_web.installation.prepare_browser_artifacts",
                    side_effect=prepare,
                ),
                mock.patch(
                    "live_web.camoufox_driver._generate_identity",
                    return_value=VALID_IDENTITY,
                ),
            ):
                self.assertEqual(
                    0,
                    main(
                        ["admin", "setup"],
                        stdout=__import__("io").StringIO(),
                        stderr=__import__("io").StringIO(),
                    ),
                )

            credential_path = root / "secrets" / "admin.credential"
            identity_path = root / "data" / "profile" / "identity.json"
            identity_before = identity_path.read_bytes()
            launches = []
            for _restart in range(2):
                transport = FakeTransport()
                broker = create_production_broker(
                    root / "broker.sock",
                    self.paths(root),
                    transport=cast("CamoufoxTransport", transport),
                )
                with RunningBroker(broker, start_browser=False):
                    started = run_cli(
                        root,
                        ("admin", "browser", "start", "--json"),
                        credential_path=credential_path,
                    )
                    stopped = run_cli(
                        root,
                        ("admin", "browser", "stop", "--json"),
                        credential_path=credential_path,
                    )
                self.assertEqual(0, started.returncode, started.stderr)
                self.assertEqual(0, stopped.returncode, stopped.stderr)
                launches.append(transport.launches[0])

            self.assertEqual(launches[0], launches[1])
            self.assertEqual(identity_before, identity_path.read_bytes())


if __name__ == "__main__":
    unittest.main()
