from __future__ import annotations

import asyncio
import functools
import json
import os
import re
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from .broker import Broker
from .camoufox_driver import (
    PINNED_BROWSER_BUILD,
    CamoufoxDriverConfig,
    CamoufoxTransport,
    PrivateCamoufoxTransport,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from .firefox_addons import enabled_addons
from .firefox_driver import (
    PATCH_MANIFEST_FORMAT,
    PATCH_MANIFEST_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from .firefox_releases import (
    DEFAULT_RELEASE_LINE,
    FirefoxVersion,
    ReleaseLine,
    release_line_from_environment,
)
from .handoff_notice import desktop_handoff_notifier
from .journal import JournalError, SQLiteJournal
from .launch_failures import LaunchCheckError, LaunchFailureCause
from .machine_identity import identity_path
from .machine_measure import measure_machine
from .machine_setup import MachineSetup, MachineSetupError
from .page_classifier import registrable_site
from .private_browsing import camoufox_browsing, firefox_browsing
from .protected_fs import ProtectedPathError, ensure_private_directory
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE
from .security_hold import SecurityHold, patched_build_hold
from .tailnet_node import TAILNET_HELPER_ENV, TailnetSettings
from .tailnet_view import BitrateCaps, TailnetView, tailnet_spawner
from .view_passkeys import LocalGate, PasskeyStore


class BrokerEngine(StrEnum):
    CAMOUFOX = "camoufox"
    FIREFOX_PATCHED = "firefox-patched"


BROKER_ENGINE_ENV: Final = "BETAKE_BROKER_ENGINE"
DEFAULT_BROKER_ENGINE: Final = BrokerEngine.CAMOUFOX
BROWSER_DIR_ENVS: Final[Mapping[BrokerEngine, str]] = {
    BrokerEngine.CAMOUFOX: "BETAKE_CAMOUFOX_BROWSER_DIR",
    BrokerEngine.FIREFOX_PATCHED: "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
}
_REQUIRED_ENVIRONMENT = (
    "BETAKE_DATA_DIR",
    "BETAKE_RUNTIME_DIR",
)
FIREFOX_PROFILE_NAME: Final = "firefox-profile"
FIREFOX_PROFILE_AUTHORITY_NAME: Final = "firefox-profile-authority.json"
RELEASE_TAG: Final = re.compile(
    r"FIREFOX_(?P<numbers>\d+(?:_\d+)*)(?P<esr>esr)?_RELEASE"
)
ADDON_PATHS_ENV: Final = "BETAKE_ADDON_PATHS"
DISABLE_ADDONS_ENV: Final = "BETAKE_DISABLE_ADDONS"
CAMOUFOX_ADDON_PATH_ENV: Final = "BETAKE_CAMOUFOX_ADDON_PATH"
CAMOUFOX_DISABLE_ADDONS_ENV: Final = "BETAKE_CAMOUFOX_DISABLE_ADDONS"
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


def _parse_disable_addons(name: str, value: str) -> bool:
    if value not in ("0", "1"):
        raise RuntimeError(f"{name} must be unset, '0', or '1'")
    return value == "1"


def _agreed[Value](
    environ: Mapping[str, str],
    names: tuple[str, str],
    parse: Callable[[str, str], Value],
    unset: Value,
) -> Value:
    parsed = {name: parse(name, environ[name]) for name in names if name in environ}
    if len(set(parsed.values())) > 1:
        raise RuntimeError(f"{names[0]} and {names[1]} disagree; set only {names[0]}")
    return next(iter(parsed.values()), unset)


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
    browser_dir: Path
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    phishing_list: Path | None = None
    account_sites: tuple[str, ...] = ()
    engine: BrokerEngine = DEFAULT_BROKER_ENGINE
    release_line: ReleaseLine = DEFAULT_RELEASE_LINE
    tailnet_helper: Path | None = None

    @classmethod
    def from_environment(
        cls, environ: Mapping[str, str] = os.environ
    ) -> InstallationPaths:
        engine = _parse_engine(environ.get(BROKER_ENGINE_ENV))
        browser_dir_env = BROWSER_DIR_ENVS[engine]
        missing = [
            name
            for name in (*_REQUIRED_ENVIRONMENT, browser_dir_env)
            if not environ.get(name)
        ]
        if missing:
            raise RuntimeError(
                "installation paths are not configured: " + ", ".join(missing)
            )
        return cls(
            data_dir=Path(environ["BETAKE_DATA_DIR"]),
            runtime_dir=Path(environ["BETAKE_RUNTIME_DIR"]),
            browser_dir=Path(environ[browser_dir_env]),
            engine=engine,
            release_line=(
                _parse_release_line(environ)
                if engine is BrokerEngine.FIREFOX_PATCHED
                else DEFAULT_RELEASE_LINE
            ),
            addon_paths=_agreed(
                environ,
                (ADDON_PATHS_ENV, CAMOUFOX_ADDON_PATH_ENV),
                _parse_addon_paths,
                (),
            ),
            disable_addons=_agreed(
                environ,
                (DISABLE_ADDONS_ENV, CAMOUFOX_DISABLE_ADDONS_ENV),
                _parse_disable_addons,
                False,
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
        )

    @property
    def profile_dir(self) -> Path:
        return self.data_dir / "profile"

    @property
    def identity_path(self) -> Path:
        return self.profile_dir / "identity.json"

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
    def view_dir(self) -> Path:
        return self.data_dir / "view"

    @property
    def profile_authority_path(self) -> Path:
        return self.runtime_dir / "profile-authority.json"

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


def _run_artifact_command(command: list[str]) -> None:
    subprocess.run(command, check=True)


def prepare_browser_artifacts(browser_dir: Path) -> None:

    try:
        if read_browser_build(browser_dir) == PINNED_BROWSER_BUILD:
            executable_path(browser_dir)
            return
    except ProtocolError:
        pass
    try:
        _run_artifact_command(
            [
                sys.executable,
                "-m",
                "camoufox",
                "fetch",
                f"official/{PINNED_BROWSER_BUILD}",
            ]
        )
    except (OSError, subprocess.CalledProcessError) as error:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"could not prepare pinned Camoufox build {PINNED_BROWSER_BUILD}",
        ) from error
    found = read_browser_build(browser_dir)
    executable_path(browser_dir)
    if found != PINNED_BROWSER_BUILD:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"prepared browser build {found} does not match {PINNED_BROWSER_BUILD}",
        )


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


def setup_installation(paths: InstallationPaths) -> None:
    _check_addon_directories(paths)
    _ensure_private_directories(paths.data_dir, paths.runtime_dir, paths.profile_dir)
    create_or_load_identity(paths.identity_path)
    prepare_browser_artifacts(paths.browser_dir)


def firefox_driver_config(paths: InstallationPaths) -> FirefoxDriverConfig:
    return FirefoxDriverConfig(
        profile_dir=paths.firefox_profile_dir,
        browser_dir=paths.browser_dir,
        build=FirefoxBuild.PATCHED,
        release=read_release(find_app(paths.browser_dir)),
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


def setup_firefox_installation(
    paths: InstallationPaths, config: FirefoxDriverConfig, machine: MachineSetup
) -> None:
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


def _open_journal(paths: InstallationPaths) -> SQLiteJournal:
    try:
        ensure_private_directory(paths.data_dir)
    except (OSError, ProtectedPathError) as error:
        raise JournalError("data directory could not be created safely") from error
    return SQLiteJournal.open(paths.journal_dir)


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


def serve_installation_from_environment() -> int:
    socket_value = os.environ.get("BETAKE_SOCKET_PATH")
    if not socket_value:
        raise RuntimeError("BETAKE_SOCKET_PATH is not configured")
    paths = InstallationPaths.from_environment()
    remove_leftover_credentials(paths.data_dir)
    broker = create_production_broker(Path(socket_value), paths)
    try:
        return asyncio.run(_serve_broker(broker))
    except KeyboardInterrupt:
        return 0


def create_production_broker(
    socket_path: Path,
    paths: InstallationPaths,
    *,
    transport: CamoufoxTransport | None = None,
    private_transport: PrivateCamoufoxTransport | None = None,
    machine_setup: MachineSetup | None = None,
) -> Broker:
    prepare_launch: Callable[[], None]
    security_hold: SecurityHold | None = None
    machine: MachineSetup | None = None
    if paths.engine is BrokerEngine.FIREFOX_PATCHED:
        machine = (
            MachineSetup(paths.data_dir, measure=measure_machine)
            if machine_setup is None
            else machine_setup
        )
        config = firefox_driver_config(paths)
        driver = firefox_browsing(config, machine=machine)
        security_hold = patched_build_hold(config, paths.data_dir, paths.release_line)
        prepare_launch = functools.partial(
            setup_firefox_installation, paths, config, machine
        )
    else:
        driver = camoufox_browsing(
            CamoufoxDriverConfig(
                profile_dir=paths.profile_dir,
                browser_dir=paths.browser_dir,
                identity_path=paths.identity_path,
                profile_authority_path=paths.profile_authority_path,
                addon_paths=paths.addon_paths,
                disable_addons=paths.disable_addons,
            ),
            transport=transport,
            private_transport=private_transport,
        )
        prepare_launch = functools.partial(setup_installation, paths)
    tailnet = paths.tailnet
    tailnet_view = (
        TailnetView(driver, tailnet_spawner(tailnet), TAILNET_CAPS)
        if tailnet is not None and tailnet.configured
        else None
    )
    return Broker(
        socket_path,
        driver=driver,
        prepare_launch=prepare_launch,
        journal_factory=lambda: _open_journal(paths),
        capture_dir=paths.capture_dir,
        look_dir=paths.look_dir,
        download_dir=paths.download_dir,
        account_sites=paths.account_sites,
        protected_paths=(paths.data_dir, paths.runtime_dir),
        handoff_notifier=desktop_handoff_notifier(),
        security_hold=security_hold,
        machine_setup=machine,
        handoff_view=tailnet_view,
        view_passkeys=(
            None
            if tailnet_view is not None
            else LocalGate(PasskeyStore(paths.view_dir), time.monotonic)
        ),
    )
