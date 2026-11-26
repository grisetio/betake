from __future__ import annotations

import asyncio
import dataclasses
import functools
import json
import os
import re
import signal
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from .adapter.process import (
    ProcessLauncher,
    adapter_command_from_environment,
    default_adapter_command,
)
from .adapter.proxy import AdapterProxy
from .broker import Broker
from .controllable_clock import ControllableClock
from .firefox_addons import enabled_addons
from .firefox_driver import (
    PATCH_MANIFEST_FORMAT,
    PATCH_MANIFEST_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    FirefoxRelease,
    find_app,
    read_release,
)
from .firefox_releases import (
    DEFAULT_RELEASE_LINE,
    FirefoxVersion,
    ReleaseLine,
    release_line_from_environment,
)
from .journal import JournalError, SQLiteJournal
from .launch_failures import LaunchCheckError, LaunchFailureCause
from .machine_identity import identity_path
from .machine_measure import measure_machine
from .machine_setup import MachineSetup, MachineSetupError
from .page_classifier import registrable_site
from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
)
from .protocol import ProtocolError
from .protocol.clock import CONTROLLABLE_CLOCK_FLAG
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE
from .security_hold import SecurityHold, watch_state_path
from .tailnet_node import TAILNET_HELPER_ENV, TailnetSettings
from .tailnet_view import BitrateCaps, TailnetView, tailnet_spawner


class BrokerEngine(StrEnum):
    FIREFOX_PATCHED = "firefox-patched"


BROKER_PROGRAM: Final = "betake-broker"
BROKER_ENGINE_ENV: Final = "BETAKE_BROKER_ENGINE"
DEFAULT_BROKER_ENGINE: Final = BrokerEngine.FIREFOX_PATCHED
BROWSER_DIR_ENVS: Final[Mapping[BrokerEngine, str]] = {
    BrokerEngine.FIREFOX_PATCHED: "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
}
_REQUIRED_ENVIRONMENT = (
    "BETAKE_DATA_DIR",
    "BETAKE_RUNTIME_DIR",
)
FIREFOX_PROFILE_NAME: Final = "firefox-profile"
FIREFOX_PROFILE_AUTHORITY_NAME: Final = "firefox-profile-authority.json"
ADAPTER_CONFIG_NAME: Final = "adapter-firefox.json"
RELEASE_TAG: Final = re.compile(
    r"FIREFOX_(?P<numbers>\d+(?:_\d+)*)(?P<esr>esr)?_RELEASE"
)
ADDON_PATHS_ENV: Final = "BETAKE_ADDON_PATHS"
DISABLE_ADDONS_ENV: Final = "BETAKE_DISABLE_ADDONS"
SERVE_VIEW_ON_LOOPBACK_ENV: Final = "BETAKE_SERVE_VIEW_ON_LOOPBACK"
PHISHING_LIST_ENV: Final = "BETAKE_UBLOCK_PHISHING_LIST"
LEFTOVER_CREDENTIAL_FILES = ("admin.credential", "administrator-authority.json")
TAILNET_CAPS: Final = BitrateCaps(150_000, 2_500_000, 8_000_000)


def _parse_addon_paths(name: str, value: str) -> tuple[Path, ...]:
    if not value:
        return ()
    entries = value.split(os.pathsep)
    if not all(entries):
        raise RuntimeError(f"{name} must not contain empty entries")
    paths = tuple(Path(entry) for entry in entries)
    if len(set(paths)) != len(paths):
        raise RuntimeError(f"{name} must not repeat an add-on")
    return paths


def _parse_flag(name: str, value: str) -> bool:
    if value not in ("0", "1"):
        raise RuntimeError(f"{name} must be unset, '0', or '1'")
    return value == "1"


def _parse_engine(value: str | None) -> BrokerEngine:
    if not value:
        return DEFAULT_BROKER_ENGINE
    try:
        return BrokerEngine(value)
    except ValueError:
        choices = ", ".join(f"'{engine.value}'" for engine in BrokerEngine)
        raise RuntimeError(
            f"{BROKER_ENGINE_ENV} must be unset or one of {choices}"
        ) from None


def _parse_release_line(environ: Mapping[str, str]) -> ReleaseLine:
    try:
        return release_line_from_environment(environ)
    except ValueError as error:
        raise RuntimeError(str(error)) from None


def _parse_account_sites(value: str | None) -> tuple[str, ...]:
    if not value:
        return ()
    sites = tuple(entry.strip().lower() for entry in value.split(","))
    for site in sites:
        if registrable_site(f"https://{site}/") != site:
            raise RuntimeError(
                "BETAKE_ACCOUNT_TIER_SITES must list registrable domains "
                "separated by commas"
            )
    return sites


@dataclass(frozen=True)
class InstallationPaths:
    data_dir: Path
    runtime_dir: Path
    browser_dir: Path | None
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    phishing_list: Path | None = None
    account_sites: tuple[str, ...] = ()
    engine: BrokerEngine = DEFAULT_BROKER_ENGINE
    release_line: ReleaseLine = DEFAULT_RELEASE_LINE
    tailnet_helper: Path | None = None
    serve_view_on_loopback: bool = False
    expected_release: FirefoxRelease | None = None

    @classmethod
    def from_environment(
        cls, environ: Mapping[str, str] = os.environ
    ) -> InstallationPaths:
        engine = _parse_engine(environ.get(BROKER_ENGINE_ENV))
        browser_dir_env = BROWSER_DIR_ENVS[engine]
        browser_required = (
            adapter_command_from_environment(environ) == default_adapter_command()
        )
        missing = [
            name
            for name in (
                *_REQUIRED_ENVIRONMENT,
                *((browser_dir_env,) if browser_required else ()),
            )
            if not environ.get(name)
        ]
        if missing:
            raise RuntimeError(
                "installation paths are not configured: " + ", ".join(missing)
            )
        return cls(
            data_dir=Path(environ["BETAKE_DATA_DIR"]),
            runtime_dir=Path(environ["BETAKE_RUNTIME_DIR"]),
            browser_dir=(
                Path(environ[browser_dir_env]) if environ.get(browser_dir_env) else None
            ),
            engine=engine,
            release_line=_parse_release_line(environ),
            addon_paths=_parse_addon_paths(
                ADDON_PATHS_ENV, environ.get(ADDON_PATHS_ENV, "")
            ),
            disable_addons=(
                _parse_flag(DISABLE_ADDONS_ENV, environ[DISABLE_ADDONS_ENV])
                if DISABLE_ADDONS_ENV in environ
                else False
            ),
            phishing_list=(
                Path(environ[PHISHING_LIST_ENV])
                if environ.get(PHISHING_LIST_ENV)
                else None
            ),
            account_sites=_parse_account_sites(
                environ.get("BETAKE_ACCOUNT_TIER_SITES")
            ),
            tailnet_helper=(
                Path(environ[TAILNET_HELPER_ENV])
                if environ.get(TAILNET_HELPER_ENV)
                else None
            ),
            serve_view_on_loopback=(
                _parse_flag(
                    SERVE_VIEW_ON_LOOPBACK_ENV, environ[SERVE_VIEW_ON_LOOPBACK_ENV]
                )
                if SERVE_VIEW_ON_LOOPBACK_ENV in environ
                else False
            ),
        )

    @property
    def journal_dir(self) -> Path:
        return self.data_dir / "journal"

    @property
    def capture_dir(self) -> Path:
        return self.data_dir / "capture"

    @property
    def look_dir(self) -> Path:
        return self.data_dir / "looks"

    @property
    def download_dir(self) -> Path:
        return self.data_dir / "downloads"

    @property
    def firefox_profile_dir(self) -> Path:
        return self.data_dir / FIREFOX_PROFILE_NAME

    @property
    def firefox_profile_authority_path(self) -> Path:
        return self.runtime_dir / FIREFOX_PROFILE_AUTHORITY_NAME

    @property
    def machine_identity_path(self) -> Path:
        return identity_path(self.data_dir)

    @property
    def tailnet(self) -> TailnetSettings | None:
        if self.tailnet_helper is None:
            return None
        return TailnetSettings.under(self.data_dir, self.tailnet_helper)


def _check_addon_directories(paths: InstallationPaths) -> None:
    if paths.disable_addons:
        return
    for addon_path in paths.addon_paths:
        if not (addon_path.is_dir() and (addon_path / "manifest.json").is_file()):
            raise ProtocolError(
                BROWSER_CRASHED,
                f"the add-on at {addon_path} is missing or invalid",
            )


def _ensure_private_directories(*directories: Path) -> None:
    try:
        for directory in directories:
            ensure_private_directory(directory)
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "installation directory is missing, unsafe, or incompatible",
        ) from error


def firefox_driver_config(paths: InstallationPaths) -> FirefoxDriverConfig:
    browser_dir = paths.browser_dir
    if browser_dir is None:
        raise RuntimeError(
            "installation paths are not configured: " + BROWSER_DIR_ENVS[paths.engine]
        )
    return FirefoxDriverConfig(
        profile_dir=paths.firefox_profile_dir,
        browser_dir=browser_dir,
        build=FirefoxBuild.PATCHED,
        release=read_release(find_app(browser_dir)),
        profile_authority_path=paths.firefox_profile_authority_path,
        addon_paths=paths.addon_paths,
        disable_addons=paths.disable_addons,
        phishing_list=paths.phishing_list,
    )


def _tag_release(tag: object) -> tuple[FirefoxVersion, ReleaseLine] | None:
    match = RELEASE_TAG.fullmatch(tag) if isinstance(tag, str) else None
    if match is None:
        return None
    version = FirefoxVersion.parse(match["numbers"].replace("_", "."))
    return version, ReleaseLine.ESR if match["esr"] else ReleaseLine.RAPID


def check_patched_build(config: FirefoxDriverConfig, line: ReleaseLine) -> None:
    try:
        app = find_app(config.browser_dir, config.platform)
    except ProtocolError as error:
        raise LaunchCheckError(
            LaunchFailureCause.FILE_MISSING,
            f"the patched build at {config.browser_dir} is missing",
        ) from error
    try:
        manifest = json.loads((app / PATCH_MANIFEST_IN_APP).read_text("utf-8"))
    except (OSError, UnicodeError, ValueError) as error:
        raise LaunchCheckError(
            LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
            f"the patched build at {app} carries no readable patch manifest",
        ) from error
    fields = cast("dict[str, object]", manifest) if isinstance(manifest, dict) else {}
    expected = (FirefoxVersion.parse(config.release.version), line)
    if not (
        fields.get("format") == PATCH_MANIFEST_FORMAT
        and isinstance(fields.get("patches"), list)
        and _tag_release(fields.get("tag")) == expected
    ):
        raise LaunchCheckError(
            LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
            f"the patch manifest at {app} does not describe Firefox "
            f"{config.release.version} on the {line} line",
        )


def check_expected_release(
    paths: InstallationPaths, config: FirefoxDriverConfig
) -> None:
    expected = paths.expected_release
    if expected is None:
        return
    try:
        found = read_release(config.app, config.platform)
    except ProtocolError as error:
        raise LaunchCheckError(
            LaunchFailureCause.FILE_MISSING,
            f"the patched build at {config.browser_dir} is missing",
        ) from error
    if found != expected:
        raise LaunchCheckError(
            LaunchFailureCause.BROWSER_VERSION_MISMATCH,
            f"the browser on disk is Firefox {found.version} build {found.build_id},"
            f" not the {expected.version} build {expected.build_id} the broker"
            " started with; restart the broker",
        )


def setup_firefox_installation(
    paths: InstallationPaths, config: FirefoxDriverConfig, machine: MachineSetup
) -> None:
    check_expected_release(paths, config)
    _check_addon_directories(paths)
    enabled_addons(config.addon_paths, disabled=config.disable_addons)
    _ensure_private_directories(
        paths.data_dir, paths.runtime_dir, paths.firefox_profile_dir
    )
    check_patched_build(config, paths.release_line)
    try:
        machine.apply()
    except MachineSetupError as error:
        raise ProtocolError(IDENTITY_INCOMPATIBLE, str(error)) from error


def remove_leftover_credentials(data_dir: Path) -> None:
    for name in LEFTOVER_CREDENTIAL_FILES:
        (data_dir / name).unlink(missing_ok=True)


def _open_journal(
    paths: InstallationPaths, clock: Callable[[], datetime] | None = None
) -> SQLiteJournal:
    try:
        ensure_private_directory(paths.data_dir)
    except (OSError, ProtectedPathError) as error:
        raise JournalError("data directory could not be created safely") from error
    return SQLiteJournal.open(paths.journal_dir, clock=clock)


def adapter_config(paths: InstallationPaths) -> bytes:
    return (
        json.dumps(
            {
                "data_dir": str(paths.data_dir),
                "runtime_dir": str(paths.runtime_dir),
                "browser_dir": None
                if paths.browser_dir is None
                else str(paths.browser_dir),
                "addon_paths": [str(path) for path in paths.addon_paths],
                "disable_addons": paths.disable_addons,
                "phishing_list": None
                if paths.phishing_list is None
                else str(paths.phishing_list),
                "engine": paths.engine.value,
                "release_line": paths.release_line.value,
                "expected_release": None
                if paths.expected_release is None
                else dataclasses.asdict(paths.expected_release),
            },
            indent=2,
        )
        + "\n"
    ).encode()


def paths_from_adapter_config(text: str) -> InstallationPaths:
    fields = json.loads(text)
    phishing_list = fields["phishing_list"]
    browser_dir = fields["browser_dir"]
    expected_release = fields["expected_release"]
    return InstallationPaths(
        data_dir=Path(fields["data_dir"]),
        runtime_dir=Path(fields["runtime_dir"]),
        browser_dir=None if browser_dir is None else Path(browser_dir),
        addon_paths=tuple(Path(path) for path in fields["addon_paths"]),
        disable_addons=bool(fields["disable_addons"]),
        phishing_list=None if phishing_list is None else Path(phishing_list),
        engine=BrokerEngine(fields["engine"]),
        release_line=ReleaseLine(fields["release_line"]),
        expected_release=None
        if expected_release is None
        else FirefoxRelease(**expected_release),
    )


def write_adapter_config(paths: InstallationPaths) -> Path:
    path = paths.runtime_dir / ADAPTER_CONFIG_NAME
    try:
        ensure_private_directory(paths.runtime_dir)
        replace_private_file(path, adapter_config(paths))
    except ProtectedPathError as error:
        raise PermissionError(str(error)) from error
    return path


def pin_release(paths: InstallationPaths, command: Sequence[str]) -> InstallationPaths:
    if paths.expected_release is not None or (
        paths.browser_dir is None and tuple(command) != default_adapter_command()
    ):
        return paths
    return dataclasses.replace(
        paths, expected_release=firefox_driver_config(paths).release
    )


def firefox_adapter_proxy(
    paths: InstallationPaths, machine: MachineSetup, command: Sequence[str]
) -> AdapterProxy:
    return AdapterProxy(
        ProcessLauncher(command, functools.partial(write_adapter_config, paths)),
        on_machine_report=machine.adopt,
    )


async def _serve_broker(broker: Broker, *, stop: asyncio.Event | None = None) -> int:
    stop_event = asyncio.Event() if stop is None else stop
    loop = asyncio.get_running_loop()
    if stop is None:
        for process_signal in (signal.SIGINT, signal.SIGTERM):
            try:
                loop.add_signal_handler(process_signal, stop_event.set)
            except NotImplementedError:
                pass
    await broker.start()
    try:
        await stop_event.wait()
    finally:
        await broker.close()
    return 0


async def _serve_with_adapter(broker: Broker, adapter: AdapterProxy) -> int:
    try:
        return await _serve_broker(broker)
    finally:
        await adapter.aclose()


@dataclass(frozen=True)
class BrokerLaunch:
    socket_path: Path
    paths: InstallationPaths
    adapter_command: tuple[str, ...]
    controllable_clock: bool

    @classmethod
    def from_arguments_and_environment(
        cls, arguments: Sequence[str], environ: Mapping[str, str]
    ) -> BrokerLaunch:
        if any(argument != CONTROLLABLE_CLOCK_FLAG for argument in arguments):
            raise RuntimeError(
                f"the only argument is {CONTROLLABLE_CLOCK_FLAG}; "
                "every setting is read from the environment"
            )
        socket_value = environ.get("BETAKE_SOCKET_PATH")
        if not socket_value:
            raise RuntimeError("BETAKE_SOCKET_PATH is not configured")
        command = adapter_command_from_environment(environ)
        paths = InstallationPaths.from_environment(environ)
        try:
            paths = pin_release(paths, command)
        except ProtocolError as error:
            raise RuntimeError(
                f"{BROWSER_DIR_ENVS[paths.engine]} must hold a patched Firefox build: "
                f"{error.detail}"
            ) from None
        return cls(
            socket_path=Path(socket_value),
            paths=paths,
            adapter_command=command,
            controllable_clock=CONTROLLABLE_CLOCK_FLAG in arguments,
        )


def _refuse_launch(reason: str) -> int:
    sys.stderr.write(f"{BROKER_PROGRAM}: {reason}\n")
    return 1


def serve_installation_from_environment(argv: Sequence[str] | None = None) -> int:
    try:
        launch = BrokerLaunch.from_arguments_and_environment(
            sys.argv[1:] if argv is None else argv, os.environ
        )
    except RuntimeError as refusal:
        return _refuse_launch(str(refusal))
    paths = launch.paths
    try:
        remove_leftover_credentials(paths.data_dir)
    except OSError:
        return _refuse_launch(
            f"BETAKE_DATA_DIR must hold a directory the broker can write: "
            f"{paths.data_dir}"
        )
    machine = MachineSetup(paths.data_dir, measure=measure_machine)
    driver = firefox_adapter_proxy(paths, machine, launch.adapter_command)
    broker = create_production_broker(
        launch.socket_path,
        paths,
        machine_setup=machine,
        driver=driver,
        adapter_command=launch.adapter_command,
        clock_control=ControllableClock() if launch.controllable_clock else None,
    )
    try:
        return asyncio.run(_serve_with_adapter(broker, driver))
    except KeyboardInterrupt:
        return 0
    except OSError as error:
        if error is not broker.socket_failure:
            raise
        return _refuse_launch(
            "BETAKE_SOCKET_PATH must hold a path where the broker can create "
            f"its socket: {launch.socket_path}"
        )


def create_production_broker(
    socket_path: Path,
    paths: InstallationPaths,
    *,
    machine_setup: MachineSetup | None = None,
    driver: AdapterProxy | None = None,
    adapter_command: Sequence[str] | None = None,
    clock_control: ControllableClock | None = None,
) -> Broker:
    machine = (
        MachineSetup(paths.data_dir, measure=measure_machine)
        if machine_setup is None
        else machine_setup
    )
    command = (
        adapter_command_from_environment()
        if adapter_command is None
        else tuple(adapter_command)
    )
    paths = pin_release(paths, command)
    if driver is None:
        driver = firefox_adapter_proxy(paths, machine, command)
    security_hold = (
        None
        if paths.expected_release is None
        else SecurityHold(
            watch_state_path(paths.data_dir),
            paths.expected_release.version,
            paths.release_line,
        )
    )
    if clock_control is not None:
        clock_control.watch_adapter(driver)
    tailnet = paths.tailnet
    tailnet_view = (
        TailnetView(
            driver,
            tailnet_spawner(tailnet),
            TAILNET_CAPS,
            clock=(
                (lambda: datetime.now(UTC))
                if clock_control is None
                else clock_control.now
            ),
        )
        if tailnet is not None and tailnet.configured
        else None
    )
    return Broker(
        socket_path,
        driver=driver,
        journal_factory=lambda: _open_journal(
            paths, None if clock_control is None else clock_control.now
        ),
        capture_dir=paths.capture_dir,
        look_dir=paths.look_dir,
        download_dir=paths.download_dir,
        account_sites=paths.account_sites,
        protected_paths=(paths.data_dir, paths.runtime_dir),
        security_hold=security_hold,
        machine_setup=machine,
        handoff_view=tailnet_view,
        serve_view_on_loopback=paths.serve_view_on_loopback,
        clock_control=clock_control,
    )
