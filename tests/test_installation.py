from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import io
import json
import os
import pwd
import stat
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import MappingProxyType
from typing import cast
from unittest import mock

from betake.adapter.firefox import FirefoxAdapter, configured_adapter, firefox_adapter
from betake.adapter.process import (
    ADAPTER_COMMAND_ENV,
    ProcessLauncher,
    adapter_command_from_environment,
)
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
    BROWSER_OUTPUT_ENV,
    DISABLE_ADDONS_ENV,
    FIREFOX_APP_COPY_DIR_ENV,
    FIREFOX_PREFS_ENV,
    FIREFOX_PROFILE_NAME,
    ISOLATED_TEST_ROOT_ENV,
    LEFTOVER_CREDENTIAL_FILES,
    MACHINE_IDENTITY_ENV,
    PHISHING_LIST_ENV,
    PRIVATE_IDLE_STOP_ENV,
    REFUSE_NONLOCAL_CONNECTIONS_ENV,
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
from betake.journal import JournalError
from betake.launch_failures import LaunchCheckError, LaunchFailureCause
from betake.machine_identity import (
    IdentityField,
    encoded_identity,
    load_machine_identity,
)
from betake.machine_setup import MachineSetup
from betake.protocol import ProtocolError
from betake.protocol.clock import (
    CLOCK_ROLE_REFUSED_DETAIL,
    CONTROLLABLE_CLOCK_FLAG,
    ClockReading,
    ReadClock,
)
from betake.protocol.errors import IDENTITY_INCOMPATIBLE, SENSITIVE_INPUT
from betake.protocol.harness import HARNESS_ROLE_REFUSED_DETAIL, HarnessOperation
from betake.registry import ACCOUNT_SITE_PACING, DEFAULT_SITE_PACING
from betake.security_hold import watch_state_path
from betake.tailnet_node import (
    TAILNET_HELPER_ENV,
    TAILNET_STATE_FILE,
    TailnetSettings,
)
from betake.tailnet_view import TailnetNotSetUp, TailnetView
from tests import live_engines, live_support
from tests.adapter_loopback import Loopback
from tests.broker_client import HarnessRefused, tell_harness
from tests.broker_test_support import (
    ClockRefused,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    run_cli,
    tell_clock,
)
from tests.live_engines import LiveEngine
from tests.live_support import LiveHarness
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


def make_signed_build(root: Path) -> Path:
    browser_dir = make_patched_build(root)
    (browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP).unlink()
    return browser_dir


def write_patch_manifest(browser_dir: Path, manifest: object) -> None:
    (browser_dir / "Nightly.app" / PATCH_MANIFEST_IN_APP).write_text(
        json.dumps(manifest), encoding="utf-8"
    )


def written_paths(broker: Broker) -> InstallationPaths:
    launcher = cast("AdapterProxy", broker._driver)._launcher
    written = cast("ProcessLauncher", launcher)._write_config()
    return paths_from_adapter_config(written.read_text(encoding="utf-8"))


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

    async def test_stopping_cancels_a_browser_start_that_never_finishes(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            driver = FakeDriver("https://example.test/")
            driver.start_gate = _DriverGate()
            broker = Broker(Path(directory) / "broker.sock", driver=driver)
            stop = asyncio.Event()
            serving = asyncio.create_task(
                _serve_broker(broker, stop=stop, start_browser=True)
            )
            for _attempt in range(100):
                if driver.start_gate.entered.is_set():
                    break
                await asyncio.sleep(0)

            self.assertTrue(driver.start_gate.entered.is_set())
            stop.set()
            self.assertEqual(0, await asyncio.wait_for(serving, 5))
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

    def test_the_firefox_app_copy_dir_places_the_app_copy(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            environment = {
                **self.environment(root),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
            }
            unset = firefox_driver_config(
                InstallationPaths.from_environment(environment)
            )
            environment[FIREFOX_APP_COPY_DIR_ENV] = str(root / "copies" / "firefox")
            shared = firefox_driver_config(
                InstallationPaths.from_environment(environment)
            )

        self.assertIsNone(unset.app_copy_home)
        self.assertEqual(root / "copies" / "firefox", shared.app_copy_home)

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
    def setUp(self) -> None:
        self.enterContext(
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user"))
        )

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

    def isolated_environment(self, **variables: str) -> dict[str, str]:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        tmp = Path(temporary.name).resolve()
        root = tmp / "case"
        root.mkdir(mode=0o700)
        return {
            "TMPDIR": str(tmp),
            "HOME": "/home/user",
            ISOLATED_TEST_ROOT_ENV: str(root),
            "BETAKE_DATA_DIR": str(root / "data"),
            "BETAKE_RUNTIME_DIR": str(root / "runtime"),
            BROKER_ENGINE_ENV: "firefox-signed",
            "BETAKE_FIREFOX_SIGNED_BROWSER_DIR": "/store/firefox-signed",
            **variables,
        }

    def test_an_isolated_test_root_admits_the_signed_build(self) -> None:
        environment = self.isolated_environment(
            BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox"
        )

        paths = InstallationPaths.from_environment(environment)

        self.assertIs(BrokerEngine.FIREFOX_SIGNED, paths.engine)
        self.assertEqual(Path("/store/firefox-signed"), paths.browser_dir)

    def test_an_isolated_test_root_names_every_engine_it_admits(self) -> None:
        environment = self.isolated_environment(**{BROKER_ENGINE_ENV: "chromium"})

        with self.assertRaisesRegex(
            RuntimeError,
            f"{BROKER_ENGINE_ENV} must be unset or one of "
            "'firefox-patched', 'firefox-signed'$",
        ):
            InstallationPaths.from_environment(environment)

    def test_the_test_root_must_isolate_the_brokers_state(self) -> None:
        refused = f"^{ISOLATED_TEST_ROOT_ENV} must name an owner-only directory inside "

        def account_data(environment: dict[str, str]) -> None:
            environment["BETAKE_DATA_DIR"] = "/home/user/.local/share/betake"

        def runtime_outside(environment: dict[str, str]) -> None:
            environment["BETAKE_RUNTIME_DIR"] = "/run/betake"

        def data_is_the_root(environment: dict[str, str]) -> None:
            environment["BETAKE_DATA_DIR"] = environment[ISOLATED_TEST_ROOT_ENV]

        def shared_root(environment: dict[str, str]) -> None:
            Path(environment[ISOLATED_TEST_ROOT_ENV]).chmod(0o755)

        def missing_root(environment: dict[str, str]) -> None:
            Path(environment[ISOLATED_TEST_ROOT_ENV]).rmdir()

        def relative_root(environment: dict[str, str]) -> None:
            environment[ISOLATED_TEST_ROOT_ENV] = "case"

        def linked_root(environment: dict[str, str]) -> None:
            root = Path(environment[ISOLATED_TEST_ROOT_ENV])
            link = root.parent / "link"
            link.symlink_to(root)
            environment[ISOLATED_TEST_ROOT_ENV] = str(link)
            for name in ("BETAKE_DATA_DIR", "BETAKE_RUNTIME_DIR"):
                environment[name] = str(link / Path(environment[name]).name)

        def outside_temporary(environment: dict[str, str]) -> None:
            elsewhere = Path(environment["TMPDIR"]) / "elsewhere"
            elsewhere.mkdir()
            environment["TMPDIR"] = str(elsewhere)

        def temporary_is_the_root(environment: dict[str, str]) -> None:
            environment["TMPDIR"] = environment[ISOLATED_TEST_ROOT_ENV]

        def home_inside(environment: dict[str, str]) -> None:
            environment["HOME"] = str(
                Path(environment[ISOLATED_TEST_ROOT_ENV]) / "home"
            )

        def data_through_parent(environment: dict[str, str]) -> None:
            root = Path(environment[ISOLATED_TEST_ROOT_ENV])
            environment["BETAKE_DATA_DIR"] = f"{root}/missing/../data"

        def runtime_through_link(environment: dict[str, str]) -> None:
            root = Path(environment[ISOLATED_TEST_ROOT_ENV])
            (root / "link").symlink_to(root.parent)
            environment["BETAKE_RUNTIME_DIR"] = str(root / "link" / "runtime")

        def linked_data(environment: dict[str, str]) -> None:
            root = Path(environment[ISOLATED_TEST_ROOT_ENV])
            (root / "elsewhere").mkdir()
            (root / "data").symlink_to(root / "elsewhere")

        for change in (
            account_data,
            runtime_outside,
            data_is_the_root,
            shared_root,
            missing_root,
            relative_root,
            linked_root,
            outside_temporary,
            temporary_is_the_root,
            home_inside,
            data_through_parent,
            runtime_through_link,
            linked_data,
        ):
            for engine in BrokerEngine:
                with self.subTest(change=change.__name__, engine=engine):
                    environment = self.isolated_environment(
                        BETAKE_FIREFOX_PATCHED_BROWSER_DIR="/store/firefox",
                        **{BROKER_ENGINE_ENV: engine.value},
                    )
                    change(environment)
                    with (
                        mock.patch(
                            "betake.installation.SYSTEM_TEMPORARY_DIR",
                            self.unrelated_directory(),
                        ),
                        self.assertRaisesRegex(RuntimeError, refused),
                    ):
                        InstallationPaths.from_environment(environment)

    def unrelated_directory(self) -> str:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        return temporary.name

    def test_a_test_root_inside_the_system_temporary_directory_is_admitted(
        self,
    ) -> None:
        environment = self.isolated_environment()
        tmp = Path(environment[ISOLATED_TEST_ROOT_ENV]).parent
        environment["TMPDIR"] = self.unrelated_directory()

        with mock.patch("betake.installation.SYSTEM_TEMPORARY_DIR", str(tmp)):
            paths = InstallationPaths.from_environment(environment)

        self.assertEqual(Path(environment["BETAKE_DATA_DIR"]), paths.data_dir)

    def test_a_test_root_inside_the_account_home_is_refused(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        home = Path(temporary.name).resolve() / "home"
        root = home / ".local" / "share"
        data_dir = root / "betake"
        (data_dir / FIREFOX_PROFILE_NAME).mkdir(parents=True)
        root.chmod(0o700)
        account = pwd.getpwuid(os.getuid())
        for name, home_value, account_home in (
            ("home", str(home), account.pw_dir),
            ("unset home", None, str(home)),
            ("faked home", "/home/elsewhere", str(home)),
            ("temporary is home", str(home), str(home)),
        ):
            with self.subTest(name):
                environment = self.isolated_environment(
                    TMPDIR=str(
                        home if name == "temporary is home" else home / ".local"
                    ),
                    **{
                        ISOLATED_TEST_ROOT_ENV: str(root),
                        "BETAKE_DATA_DIR": str(data_dir),
                        "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                    },
                )
                if home_value is None:
                    del environment["HOME"]
                else:
                    environment["HOME"] = home_value
                with (
                    mock.patch(
                        "betake.installation.pwd.getpwuid",
                        return_value=mock.Mock(pw_dir=account_home),
                    ),
                    self.assertRaisesRegex(RuntimeError, "apart from HOME"),
                ):
                    InstallationPaths.from_environment(environment)

    def test_the_signed_broker_keeps_its_socket_inside_the_test_root(self) -> None:
        environment = self.isolated_environment()
        root = Path(environment[ISOLATED_TEST_ROOT_ENV])
        link = root / "link"
        link.symlink_to(root.parent)
        for socket_path in (root.parent / "broker.sock", link / "broker.sock"):
            with (
                self.subTest(socket=str(socket_path)),
                mock.patch.dict(
                    os.environ,
                    {**environment, "BETAKE_SOCKET_PATH": str(socket_path)},
                    clear=True,
                ),
                mock.patch("betake.installation.create_production_broker") as create,
                contextlib.redirect_stderr(io.StringIO()) as stderr,
            ):
                self.assertEqual(1, serve_installation_from_environment([]))
                self.assertRegex(
                    stderr.getvalue(),
                    "^betake-broker: .* holds .* and BETAKE_SOCKET_PATH "
                    "without .. or links\n$",
                )
                create.assert_not_called()

    def test_a_socket_path_must_not_leave_the_test_root_on_its_way(self) -> None:
        environment = self.isolated_environment()
        root = Path(environment[ISOLATED_TEST_ROOT_ENV])
        outside = Path(self.unrelated_directory()).resolve()
        missing = outside / "missing"
        climbing = f"{missing}/{'/'.join(['..'] * len(outside.parts))}{root}"
        link = outside / "broker.sock"
        link.symlink_to(root / "broker.sock")
        for socket_value in (f"{climbing}/broker.sock", str(link)):
            with (
                self.subTest(socket=socket_value),
                mock.patch.dict(
                    os.environ,
                    {**environment, "BETAKE_SOCKET_PATH": socket_value},
                    clear=True,
                ),
                mock.patch("betake.installation.create_production_broker") as create,
                contextlib.redirect_stderr(io.StringIO()) as stderr,
            ):
                self.assertEqual(1, serve_installation_from_environment([]))
            self.assertRegex(
                stderr.getvalue(), "^betake-broker: .* without .. or links\n$"
            )
            create.assert_not_called()
        self.assertFalse(missing.exists())
        self.assertTrue(link.is_symlink())

    def test_the_broker_runs_on_the_resolved_paths_it_was_checked_on(self) -> None:
        environment = self.isolated_environment()
        root = Path(environment[ISOLATED_TEST_ROOT_ENV])
        alias = Path(self.unrelated_directory()) / "alias"
        alias.symlink_to(root.parent)
        through_alias = {
            name: str(alias / Path(environment[name]).relative_to(root.parent))
            for name in (
                ISOLATED_TEST_ROOT_ENV,
                "BETAKE_DATA_DIR",
                "BETAKE_RUNTIME_DIR",
            )
        }
        with (
            mock.patch.dict(
                os.environ,
                {
                    **environment,
                    **through_alias,
                    "BETAKE_SOCKET_PATH": str(alias / "case" / "broker.sock"),
                },
                clear=True,
            ),
            mock.patch("betake.installation.create_production_broker") as create,
            mock.patch("betake.installation.firefox_driver_config"),
            mock.patch(
                "betake.installation._serve_broker", mock.AsyncMock(return_value=0)
            ),
        ):
            self.assertEqual(0, serve_installation_from_environment([]))

        socket_path, paths = create.call_args.args
        self.assertEqual(root / "broker.sock", socket_path)
        self.assertEqual(root / "broker.sock", paths.socket_path)
        self.assertEqual(root / "data", paths.data_dir)
        self.assertEqual(root / "runtime", paths.runtime_dir)

    def test_only_the_patched_build_presents_a_machine_identity(self) -> None:
        environment = self.isolated_environment(
            BETAKE_MACHINE_IDENTITY="/store/identity.json"
        )

        with self.assertRaisesRegex(
            RuntimeError,
            "BETAKE_MACHINE_IDENTITY applies only to firefox-patched, "
            "not firefox-signed$",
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


class LiveHarnessLaunchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.enterContext(
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user"))
        )

    def test_the_harness_names_the_brokers_isolated_test_root(self) -> None:
        self.assertEqual(ISOLATED_TEST_ROOT_ENV, live_support.ISOLATED_TEST_ROOT_ENV)

    def test_the_harness_names_the_brokers_harness_operations(self) -> None:
        self.assertEqual(
            (HarnessOperation.END_SESSION, HarnessOperation.CHECK_BROWSER),
            (live_support.END_SESSION_OPERATION, live_support.CHECK_BROWSER_OPERATION),
        )

    def test_the_harness_leaves_a_build_sandbox_home_for_the_system_tmp(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            tempfile.TemporaryDirectory() as system_directory,
        ):
            sandbox = Path(directory).resolve()
            system_tmp = Path(system_directory).resolve()
            browser_dir = make_signed_build(sandbox)

            class SignedHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_SIGNED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_SIGNED],
                )

            with (
                mock.patch.dict(
                    os.environ, {"TMPDIR": str(sandbox), "HOME": "/homeless-shelter"}
                ),
                mock.patch.object(tempfile, "tempdir", None),
                mock.patch.object(live_support, "SYSTEM_TEMPORARY_DIR", system_tmp),
                mock.patch("betake.installation.SYSTEM_TEMPORARY_DIR", str(system_tmp)),
                mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir=str(sandbox))),
            ):
                harness = SignedHarness()
                harness.setUp()
                self.addCleanup(harness.doCleanups)
                paths = InstallationPaths.from_environment(harness.launch_environment())

            self.assertEqual(system_tmp, harness.root.parent)
            self.assertFalse(harness.root.is_relative_to(sandbox))
            self.assertEqual(harness.data_dir, paths.data_dir)
            self.assertEqual(harness.socket_path, paths.socket_path)

    def test_the_harness_launches_an_esr_build_s_broker_on_esr(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            browser_dir = make_patched_build(
                Path(directory), "140.5.0", "FIREFOX_140_5_0esr_RELEASE"
            )

            class EsrHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_PATCHED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_PATCHED],
                )

            with mock.patch.dict(os.environ, {RELEASE_LINE_ENV: ReleaseLine.ESR.value}):
                harness = EsrHarness()
                harness.setUp()
                self.addCleanup(harness.doCleanups)
                environment = harness.launch_environment()

        self.assertIs(
            ReleaseLine.ESR,
            InstallationPaths.from_environment(environment).release_line,
        )

    def test_the_harness_ignores_temp_and_tmp_without_tmpdir(self) -> None:
        with (
            tempfile.TemporaryDirectory() as directory,
            tempfile.TemporaryDirectory() as system_directory,
        ):
            other = Path(directory).resolve()
            system_tmp = Path(system_directory).resolve()
            browser_dir = make_signed_build(other)

            class SignedHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_SIGNED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_SIGNED],
                )

            with (
                mock.patch.dict(
                    os.environ,
                    {
                        "HOME": str(other / "home"),
                        "TEMP": str(other),
                        "TMP": str(other),
                    },
                ),
                mock.patch.object(tempfile, "tempdir", None),
                mock.patch.object(live_support, "SYSTEM_TEMPORARY_DIR", system_tmp),
                mock.patch("betake.installation.SYSTEM_TEMPORARY_DIR", str(system_tmp)),
                mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user")),
            ):
                os.environ.pop("TMPDIR", None)
                harness = SignedHarness()
                harness.setUp()
                self.addCleanup(harness.doCleanups)
                paths = InstallationPaths.from_environment(harness.launch_environment())

            self.assertEqual(system_tmp, harness.root.parent)
            self.assertTrue(
                harness.root.name.startswith(live_support.HARNESS_TEMPORARY_PREFIX)
            )
            self.assertEqual(harness.data_dir, paths.data_dir)
            self.assertEqual(harness.socket_path, paths.socket_path)

    def test_the_harness_takes_another_root_when_one_lands_on_home(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            tmp = Path(directory).resolve()
            first = tempfile.TemporaryDirectory(dir=tmp)
            second = tempfile.TemporaryDirectory(dir=tmp)
            self.addCleanup(second.cleanup)
            environ = {"TMPDIR": str(tmp), "HOME": str(Path(first.name) / "home")}
            with (
                mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user")),
                mock.patch.object(
                    tempfile, "TemporaryDirectory", side_effect=[first, second]
                ),
            ):
                chosen = live_support.harness_temporary_directory(environ)

            self.assertIs(second, chosen)
            self.assertFalse(Path(first.name).exists())

    def test_the_harness_refuses_when_no_temporary_directory_is_outside_home(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            environ = {"TMPDIR": str(home / "tmp"), "HOME": str(home)}
            with (
                mock.patch.object(
                    live_support, "SYSTEM_TEMPORARY_DIR", home / "system-tmp"
                ),
                mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir=str(home))),
                self.assertRaisesRegex(RuntimeError, "outside HOME"),
            ):
                live_support.harness_temporary_directory(environ)

    def test_the_harness_keeps_tmpdir_when_home_is_only_inside_it(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            tmp = Path(directory).resolve()
            home = tmp / "home"
            home.mkdir()
            browser_dir = make_signed_build(tmp)

            class SignedHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_SIGNED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_SIGNED],
                )

            with (
                mock.patch.dict(os.environ, {"TMPDIR": str(tmp), "HOME": str(home)}),
                mock.patch.object(tempfile, "tempdir", None),
                mock.patch.object(
                    live_support, "SYSTEM_TEMPORARY_DIR", Path("/nonexistent-tmp")
                ),
                mock.patch(
                    "betake.installation.SYSTEM_TEMPORARY_DIR", "/nonexistent-tmp"
                ),
            ):
                harness = SignedHarness()
                harness.setUp()
                self.addCleanup(harness.doCleanups)
                paths = InstallationPaths.from_environment(harness.launch_environment())

            self.assertEqual(tmp, harness.root.parent)
            self.assertFalse(harness.root.is_relative_to(home))
            self.assertEqual(harness.data_dir, paths.data_dir)
            self.assertEqual(harness.socket_path, paths.socket_path)

    def test_the_spawned_broker_keeps_the_live_gates_shared_app_copy(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            browser_dir = make_patched_build(root)
            (root / "copies").mkdir()

            class SharedCopyHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_PATCHED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_PATCHED],
                )

            harness = SharedCopyHarness()
            harness.setUp()
            self.addCleanup(harness.doCleanups)
            with mock.patch.dict(
                os.environ, {live_engines.APP_COPY_HOME_ENV: str(root / "copies")}
            ):
                paths = InstallationPaths.from_environment(harness.launch_environment())
                expected = live_engines.app_copy_home_for(
                    live_engines.find_app(browser_dir)
                )
            config = firefox_driver_config(paths)
            broker = create_production_broker(harness.socket_path, paths)
            private = configured_adapter(written_paths(broker)).private
            asyncio.run(private._claim_profile())
            self.addCleanup(private._release_profile_lock)

        self.assertIsNotNone(expected)
        self.assertEqual(expected, config.app_copy_home)
        self.assertEqual(expected, private._config.app_copy_home)

    def test_the_spawned_brokers_adapter_runs_firefox_as_the_in_process_engine_does(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            browser_dir = make_patched_build(root)
            (root / "copies").mkdir()

            class SettingsHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_PATCHED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_PATCHED],
                )
                disable_addons = True
                private_idle_seconds = 7.5
                firefox_prefs = MappingProxyType(
                    {"example.count": 3, "example.name": "live"}
                )

            harness = SettingsHarness()
            harness.setUp()
            self.addCleanup(harness.doCleanups)
            with mock.patch.dict(
                os.environ, {live_engines.APP_COPY_HOME_ENV: str(root / "copies")}
            ):
                environment = harness.launch_environment()
                expected = live_engines.firefox_config(
                    FirefoxBuild.PATCHED, browser_dir, harness.browsing_settings()
                )
            paths = InstallationPaths.from_environment(environment)
            adapter = configured_adapter(
                written_paths(
                    create_production_broker(
                        harness.socket_path,
                        paths,
                        adapter_command=adapter_command_from_environment(environment),
                    )
                )
            )

        def launched(config: FirefoxDriverConfig) -> tuple[object, ...]:
            return (
                config.build,
                config.release,
                config.extra_prefs,
                config.refuse_nonlocal_connections,
                config.disable_addons,
                config.browser_output,
                config.app_copy_home,
                config.machine_identity,
            )

        self.assertIsNotNone(expected.app_copy_home)
        self.assertEqual(launched(expected), launched(adapter.main._config))
        self.assertEqual(7.5, adapter.browsing._idle_stop_seconds)
        self.assertIsNone(adapter.main._machine)

    def test_the_broker_accepts_the_signed_builds_launch_settings(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            browser_dir = make_signed_build(Path(directory))

            class SignedHarness(LiveHarness, unittest.TestCase):
                engine = LiveEngine(
                    live_engines.Engine.FIREFOX_SIGNED,
                    browser_dir,
                    live_engines.ENGINE_DRIVERS[live_engines.Engine.FIREFOX_SIGNED],
                )

            harness = SignedHarness()
            harness.setUp()
            self.addCleanup(harness.doCleanups)

            environment = harness.launch_environment()
            paths = InstallationPaths.from_environment(environment)
            broker = create_production_broker(harness.socket_path, paths)
            without_root = dict(environment)
            del without_root[ISOLATED_TEST_ROOT_ENV]
            with self.assertRaisesRegex(
                RuntimeError,
                f"{BROKER_ENGINE_ENV} must be unset or one of 'firefox-patched'$",
            ):
                InstallationPaths.from_environment(without_root)
            adapter = configured_adapter(written_paths(broker))
            launch = adapter.launch
            assert launch is not None
            launch.prepare()

        main = adapter.main
        self.assertEqual(str(harness.root), environment[ISOLATED_TEST_ROOT_ENV])
        self.assertIs(BrokerEngine.FIREFOX_SIGNED, paths.engine)
        self.assertEqual(browser_dir, paths.browser_dir)
        self.assertIs(FirefoxBuild.SIGNED, main._config.build)
        self.assertIsNone(main._config.machine_identity)
        self.assertIsNone(main._machine)
        self.assertIsNone(broker._machine_setup)
        self.assertIsNone(broker._security_hold)


class AdapterConfigTests(unittest.TestCase):
    def setUp(self) -> None:
        self.enterContext(
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user"))
        )
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        tmp = Path(temporary.name).resolve()
        root = tmp / "case"
        launch = root / "launch"
        launch.mkdir(mode=0o700, parents=True)
        root.chmod(0o700)
        prefs = launch / "firefox-prefs.json"
        prefs.write_text(
            json.dumps(
                {"example.count": 3, "example.name": "live", "example.on": True}
            ),
            encoding="utf-8",
        )
        identity = launch / "machine-identity.json"
        identity.write_bytes(encoded_identity(SYNTHETIC_IDENTITY))
        identity.chmod(0o600)
        self.signed_dir = tmp / "signed"
        self.environment = {
            "TMPDIR": str(tmp),
            "HOME": "/home/user",
            ISOLATED_TEST_ROOT_ENV: str(root),
            "BETAKE_DATA_DIR": str(root / "data"),
            "BETAKE_RUNTIME_DIR": str(root / "runtime"),
            "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(tmp)),
            "BETAKE_FIREFOX_SIGNED_BROWSER_DIR": str(
                make_signed_build(self.signed_dir)
            ),
            FIREFOX_PREFS_ENV: str(prefs),
            REFUSE_NONLOCAL_CONNECTIONS_ENV: "1",
            MACHINE_IDENTITY_ENV: str(identity),
            BROWSER_OUTPUT_ENV: str(tmp / "browser-output.log"),
            PRIVATE_IDLE_STOP_ENV: "7.5",
            FIREFOX_APP_COPY_DIR_ENV: str(tmp / "copies"),
        }

    def signed_environment(self, **variables: str) -> dict[str, str]:
        environment = {
            **self.environment,
            BROKER_ENGINE_ENV: BrokerEngine.FIREFOX_SIGNED.value,
            **variables,
        }
        del environment[MACHINE_IDENTITY_ENV]
        return environment

    def broker(self, environment: dict[str, str]) -> tuple[InstallationPaths, Broker]:
        paths = InstallationPaths.from_environment(environment)
        assert paths.socket_path is not None
        return paths, create_production_broker(
            paths.socket_path,
            paths,
            adapter_command=adapter_command_from_environment(environment),
        )

    def adapter(self, broker: Broker) -> FirefoxAdapter:
        return configured_adapter(written_paths(broker))

    def test_the_adapter_runs_firefox_with_every_setting_the_broker_read(
        self,
    ) -> None:
        paths, broker = self.broker(self.environment)
        adapter = self.adapter(broker)
        config = adapter.main._config

        self.assertEqual(firefox_driver_config(paths), config)
        self.assertEqual(
            (
                {"example.count": 3, "example.name": "live", "example.on": True},
                True,
                SYNTHETIC_IDENTITY,
                paths.browser_output,
                paths.firefox_app_copy_dir,
            ),
            (
                config.extra_prefs,
                config.refuse_nonlocal_connections,
                config.machine_identity,
                config.browser_output,
                config.app_copy_home,
            ),
        )
        self.assertEqual(config, adapter.private._persistent_config)
        self.assertEqual(7.5, adapter.browsing._idle_stop_seconds)
        self.assertIsNone(adapter.main._machine)
        self.assertIsNone(broker._machine_setup)
        self.assertIsNotNone(broker._security_hold)

    def test_the_adapter_keeps_the_resolved_paths_the_broker_checked(self) -> None:
        root = Path(self.environment[ISOLATED_TEST_ROOT_ENV])
        elsewhere = tempfile.TemporaryDirectory()
        self.addCleanup(elsewhere.cleanup)
        alias = Path(elsewhere.name) / "alias"
        alias.symlink_to(root.parent)
        through_alias = {
            name: str(alias / Path(self.environment[name]).relative_to(root.parent))
            for name in (
                ISOLATED_TEST_ROOT_ENV,
                "BETAKE_DATA_DIR",
                "BETAKE_RUNTIME_DIR",
                "BETAKE_SOCKET_PATH",
            )
        }
        _paths, broker = self.broker({**self.environment, **through_alias})

        written = written_paths(broker)

        self.assertEqual(
            (root / "data", root / "runtime", True),
            (written.data_dir, written.runtime_dir, written.isolated),
        )

    def test_the_adapter_runs_signed_firefox_on_the_release_the_broker_pinned(
        self,
    ) -> None:
        _paths, broker = self.broker(self.signed_environment())
        written = written_paths(broker)
        adapter = self.adapter(broker)
        launch = adapter.launch
        assert launch is not None

        launch.prepare()
        make_patched_build(self.signed_dir, build_id="20261201000000")
        with self.assertRaises(LaunchCheckError) as refused:
            launch.prepare()

        self.assertIs(BrokerEngine.FIREFOX_SIGNED, written.engine)
        self.assertEqual(
            FirefoxRelease(PATCHED_VERSION, PATCHED_BUILD_ID), written.expected_release
        )
        self.assertIs(FirefoxBuild.SIGNED, adapter.main._config.build)
        self.assertIsNone(adapter.main._machine)
        self.assertEqual((), launch.take_reports())
        self.assertIsNone(broker._security_hold)
        self.assertIs(
            LaunchFailureCause.BROWSER_VERSION_MISMATCH, refused.exception.cause
        )

    def test_the_adapter_refuses_a_signed_build_outside_an_isolated_test_root(
        self,
    ) -> None:
        _paths, broker = self.broker(self.signed_environment())
        launcher = cast("AdapterProxy", broker._driver)._launcher
        written = cast("ProcessLauncher", launcher)._write_config()
        fields = json.loads(written.read_text(encoding="utf-8"))

        root = Path(fields["isolated_test_root"])
        outside = root.parent / "outside"
        outside.mkdir()
        (root / "link").symlink_to(outside)
        unrooted = dict(fields)
        del unrooted["isolated_test_root"]
        account = "/home/user/.local/share/betake"
        for name, forged, refused in (
            ("no root", unrooted, "must be unset or one of 'firefox-patched'$"),
            (
                "null root",
                {**fields, "isolated_test_root": None},
                "must be unset or one of 'firefox-patched'$",
            ),
            (
                "empty root",
                {**fields, "isolated_test_root": ""},
                ISOLATED_TEST_ROOT_ENV,
            ),
            ("empty data", {**fields, "data_dir": ""}, "BETAKE_DATA_DIR"),
            ("empty runtime", {**fields, "runtime_dir": ""}, "BETAKE_RUNTIME_DIR"),
            (
                "account data",
                {**fields, "data_dir": account},
                ISOLATED_TEST_ROOT_ENV,
            ),
            (
                "account runtime",
                {**fields, "runtime_dir": "/home/user/.cache/betake"},
                ISOLATED_TEST_ROOT_ENV,
            ),
            (
                "account root",
                {
                    **fields,
                    "isolated_test_root": "/home/user/.local/share",
                    "data_dir": account,
                },
                ISOLATED_TEST_ROOT_ENV,
            ),
            (
                "runtime outside the root",
                {**fields, "runtime_dir": str(outside)},
                ISOLATED_TEST_ROOT_ENV,
            ),
            (
                "data through a link",
                {**fields, "data_dir": str(root / "link" / "data")},
                ISOLATED_TEST_ROOT_ENV,
            ),
        ):
            with (
                self.subTest(name),
                self.assertRaisesRegex(RuntimeError, refused),
            ):
                paths_from_adapter_config(json.dumps(forged), self.environment)

    def test_an_adapter_override_runs_the_signed_engine_without_a_pinned_release(
        self,
    ) -> None:
        environment = self.signed_environment(
            **{ADAPTER_COMMAND_ENV: json.dumps(["betake-other-adapter"])}
        )
        del environment["BETAKE_FIREFOX_SIGNED_BROWSER_DIR"]
        _paths, broker = self.broker(environment)

        written = written_paths(broker)

        self.assertIs(BrokerEngine.FIREFOX_SIGNED, written.engine)
        self.assertIsNone(written.browser_dir)
        self.assertIsNone(written.expected_release)
        self.assertIsNone(broker._security_hold)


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

            async def serve(_broker: Broker, **_options: object) -> int:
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

            async def serve(_broker: Broker, **_options: object) -> int:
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

    def test_a_data_directory_another_user_owns_is_refused_before_it_is_touched(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data_dir = root / "data"
            data_dir.mkdir(mode=0o700)
            for name in LEFTOVER_CREDENTIAL_FILES:
                (data_dir / name).write_text("leftover\n", encoding="utf-8")
            environment = {
                "BETAKE_DATA_DIR": str(data_dir),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }
            stderr = io.StringIO()
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker") as serve,
                mock.patch(
                    "betake.installation.os.geteuid", return_value=os.geteuid() + 1
                ),
                contextlib.redirect_stderr(stderr),
            ):
                status = serve_installation_from_environment(())

            self.assertEqual(1, status)
            self.assertEqual(
                "betake-broker: BETAKE_DATA_DIR must hold a directory the broker "
                f"can write: {data_dir}\n",
                stderr.getvalue(),
            )
            serve.assert_not_called()
            self.assertEqual(
                sorted(LEFTOVER_CREDENTIAL_FILES),
                sorted(path.name for path in data_dir.iterdir()),
            )

    def test_a_linked_data_directory_is_refused_before_its_target_is_touched(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "elsewhere"
            target.mkdir(mode=0o700)
            for name in LEFTOVER_CREDENTIAL_FILES:
                (target / name).write_text("leftover\n", encoding="utf-8")
            data_link = root / "data"
            data_link.symlink_to(target)
            environment = {
                "BETAKE_DATA_DIR": str(data_link),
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
                f"can write: {data_link}\n",
                stderr.getvalue(),
            )
            serve.assert_not_called()
            self.assertEqual(
                sorted(LEFTOVER_CREDENTIAL_FILES),
                sorted(path.name for path in target.iterdir()),
            )


class JournalStartupTests(unittest.TestCase):
    def test_a_journal_that_cannot_open_escapes_startup_as_a_traceback_835(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            data_dir = root / "data"
            data_dir.mkdir(mode=0o700)
            (data_dir / "journal").write_text("", encoding="utf-8")
            environment = {
                "BETAKE_DATA_DIR": str(data_dir),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(root / "broker.sock"),
            }
            stderr = io.StringIO()
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                contextlib.redirect_stderr(stderr),
                self.assertRaisesRegex(
                    JournalError,
                    "^journal directory has unsafe type, ownership, or permissions$",
                ),
            ):
                serve_installation_from_environment(())

            self.assertEqual("", stderr.getvalue())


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

            async def serve(broker: Broker, **_options: object) -> int:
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


class HarnessRoleLaunchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.enterContext(
            mock.patch("pwd.getpwuid", return_value=mock.Mock(pw_dir="/home/user"))
        )

    def answer(self, isolated: bool) -> dict[str, object] | HarnessRefused:
        with live_support.harness_temporary_directory(os.environ) as directory:
            root = Path(directory).resolve()
            socket_path = root / "broker.sock"
            answers: list[dict[str, object] | HarnessRefused] = []

            def check() -> dict[str, object] | HarnessRefused:
                try:
                    return tell_harness(socket_path, HarnessOperation.CHECK_BROWSER)
                except HarnessRefused as refused:
                    return refused

            async def serve(broker: Broker, **_options: object) -> int:
                await broker.start()
                try:
                    with ThreadPoolExecutor(max_workers=1) as client:
                        answers.append(
                            await asyncio.get_running_loop().run_in_executor(
                                client, check
                            )
                        )
                finally:
                    await broker.close()
                return 0

            environment = {
                "TMPDIR": str(root.parent),
                "BETAKE_DATA_DIR": str(root / "data"),
                "BETAKE_RUNTIME_DIR": str(root / "runtime"),
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR": str(make_patched_build(root)),
                "BETAKE_SOCKET_PATH": str(socket_path),
                **({ISOLATED_TEST_ROOT_ENV: str(root)} if isolated else {}),
            }
            with (
                mock.patch.dict(os.environ, environment, clear=True),
                mock.patch("betake.installation._serve_broker", side_effect=serve),
            ):
                self.assertEqual(0, serve_installation_from_environment(()))
            return answers[0]

    def test_the_installed_launch_refuses_the_harness_role(self) -> None:
        answer = self.answer(isolated=False)

        self.assertIsInstance(answer, HarnessRefused)
        assert isinstance(answer, HarnessRefused)
        self.assertEqual(
            {
                "type": "error",
                "error": {
                    "code": "protocol_violation",
                    "detail": f"invalid_handshake: {HARNESS_ROLE_REFUSED_DETAIL}",
                },
            },
            answer.message,
        )

    def test_a_launch_in_an_isolated_test_root_answers_the_harness_role(
        self,
    ) -> None:
        self.assertEqual({"healthy": False}, self.answer(isolated=True))


if __name__ == "__main__":
    unittest.main()
