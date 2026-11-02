from __future__ import annotations

import asyncio
import os
import signal
import subprocess
import sys
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Final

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
from .handoff_notice import MacAlert
from .journal import JournalError, SQLiteJournal
from .page_classifier import registrable_site
from .private_browsing import camoufox_browsing
from .protected_fs import ProtectedPathError, ensure_private_directory
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE

_REQUIRED_ENVIRONMENT = (
    "LIVE_WEB_DATA_DIR",
    "LIVE_WEB_RUNTIME_DIR",
    "LIVE_WEB_CAMOUFOX_BROWSER_DIR",
)
ADDON_PATHS_ENV: Final = "LIVE_WEB_ADDON_PATHS"
DISABLE_ADDONS_ENV: Final = "LIVE_WEB_DISABLE_ADDONS"
CAMOUFOX_ADDON_PATH_ENV: Final = "LIVE_WEB_CAMOUFOX_ADDON_PATH"
CAMOUFOX_DISABLE_ADDONS_ENV: Final = "LIVE_WEB_CAMOUFOX_DISABLE_ADDONS"
LEFTOVER_CREDENTIAL_FILES = ("admin.credential", "administrator-authority.json")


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


def _parse_account_sites(value: str | None) -> tuple[str, ...]:
    if not value:
        return ()
    sites = tuple(entry.strip().lower() for entry in value.split(","))
    for site in sites:
        if registrable_site(f"https://{site}/") != site:
            raise RuntimeError(
                "LIVE_WEB_ACCOUNT_TIER_SITES must list registrable domains "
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
    account_sites: tuple[str, ...] = ()

    @classmethod
    def from_environment(
        cls, environ: Mapping[str, str] = os.environ
    ) -> InstallationPaths:
        missing = [name for name in _REQUIRED_ENVIRONMENT if not environ.get(name)]
        if missing:
            raise RuntimeError(
                "installation paths are not configured: " + ", ".join(missing)
            )
        return cls(
            data_dir=Path(environ["LIVE_WEB_DATA_DIR"]),
            runtime_dir=Path(environ["LIVE_WEB_RUNTIME_DIR"]),
            browser_dir=Path(environ["LIVE_WEB_CAMOUFOX_BROWSER_DIR"]),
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
            account_sites=_parse_account_sites(
                environ.get("LIVE_WEB_ACCOUNT_TIER_SITES")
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
    def profile_authority_path(self) -> Path:
        return self.runtime_dir / "profile-authority.json"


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


def setup_installation(paths: InstallationPaths) -> None:
    if not paths.disable_addons:
        for addon_path in paths.addon_paths:
            if not (addon_path.is_dir() and (addon_path / "manifest.json").is_file()):
                raise ProtocolError(
                    BROWSER_CRASHED,
                    f"the Camoufox addon at {addon_path} is missing or invalid",
                )
    try:
        ensure_private_directory(paths.data_dir)
        ensure_private_directory(paths.runtime_dir)
        ensure_private_directory(paths.profile_dir)
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "installation directory is missing, unsafe, or incompatible",
        ) from error

    create_or_load_identity(paths.identity_path)
    prepare_browser_artifacts(paths.browser_dir)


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
    socket_value = os.environ.get("LIVE_WEB_SOCKET_PATH")
    if not socket_value:
        raise RuntimeError("LIVE_WEB_SOCKET_PATH is not configured")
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
) -> Broker:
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
    return Broker(
        socket_path,
        driver=driver,
        prepare_launch=lambda: setup_installation(paths),
        journal_factory=lambda: _open_journal(paths),
        capture_dir=paths.capture_dir,
        look_dir=paths.look_dir,
        download_dir=paths.download_dir,
        account_sites=paths.account_sites,
        protected_paths=(paths.data_dir, paths.runtime_dir),
        handoff_notifier=MacAlert(),
    )
