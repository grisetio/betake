from __future__ import annotations

import asyncio
import os
import secrets
import signal
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from .authority import ensure_administrator_authority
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
from .journal import SQLiteJournal
from .page_classifier import registrable_site
from .private_browsing import camoufox_browsing
from .profile_lock import ProfileLock
from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    verify_private_file,
    write_once,
)
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE

_REQUIRED_ENVIRONMENT = (
    "LIVE_WEB_DATA_DIR",
    "LIVE_WEB_RUNTIME_DIR",
    "LIVE_WEB_CAMOUFOX_BROWSER_DIR",
    "LIVE_WEB_CREDENTIAL_PATH",
)


def _parse_addon_paths(value: str | None) -> tuple[Path, ...]:
    if not value:
        return ()
    entries = value.split(os.pathsep)
    if not all(entries):
        raise RuntimeError(
            "LIVE_WEB_CAMOUFOX_ADDON_PATH must not contain empty entries"
        )
    paths = tuple(Path(entry) for entry in entries)
    if len(set(paths)) != len(paths):
        raise RuntimeError("LIVE_WEB_CAMOUFOX_ADDON_PATH must not repeat an add-on")
    return paths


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
    credential_path: Path
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    account_sites: tuple[str, ...] = ()

    @classmethod
    def from_environment(cls) -> InstallationPaths:
        missing = [name for name in _REQUIRED_ENVIRONMENT if not os.environ.get(name)]
        if missing:
            raise RuntimeError(
                "installation paths are not configured: " + ", ".join(missing)
            )
        disable_addons_value = os.environ.get("LIVE_WEB_CAMOUFOX_DISABLE_ADDONS")
        if disable_addons_value not in (None, "0", "1"):
            raise RuntimeError(
                "LIVE_WEB_CAMOUFOX_DISABLE_ADDONS must be unset, '0', or '1'"
            )
        return cls(
            data_dir=Path(os.environ["LIVE_WEB_DATA_DIR"]),
            runtime_dir=Path(os.environ["LIVE_WEB_RUNTIME_DIR"]),
            browser_dir=Path(os.environ["LIVE_WEB_CAMOUFOX_BROWSER_DIR"]),
            credential_path=Path(os.environ["LIVE_WEB_CREDENTIAL_PATH"]),
            addon_paths=_parse_addon_paths(
                os.environ.get("LIVE_WEB_CAMOUFOX_ADDON_PATH")
            ),
            disable_addons=disable_addons_value == "1",
            account_sites=_parse_account_sites(
                os.environ.get("LIVE_WEB_ACCOUNT_TIER_SITES")
            ),
        )

    @property
    def profile_dir(self) -> Path:
        return self.data_dir / "profile"

    @property
    def identity_path(self) -> Path:
        return self.profile_dir / "identity.json"

    @property
    def administrator_authority_path(self) -> Path:
        return self.data_dir / "administrator-authority.json"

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


def _read_credential(path: Path) -> str:
    try:
        verify_private_file(path)
        value = path.read_text(encoding="utf-8").strip()
        if not value:
            raise ValueError
        return value
    except (OSError, UnicodeError, ValueError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "administrator credential data is missing, corrupt, or incompatible",
        ) from error


def _create_or_load_credential(path: Path) -> str:
    if path.exists():
        return _read_credential(path)
    credential = secrets.token_urlsafe(32)
    try:
        installed = write_once(path, (credential + "\n").encode())
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "administrator credential data could not be stored safely",
        ) from error
    return credential if installed else _read_credential(path)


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


def setup_installation(paths: InstallationPaths) -> dict[str, object]:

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
        ensure_private_directory(paths.credential_path.parent)
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "installation directory is missing, unsafe, or incompatible",
        ) from error

    create_or_load_identity(paths.identity_path)
    credential = _create_or_load_credential(paths.credential_path)
    try:
        ensure_administrator_authority(
            paths.administrator_authority_path,
            credential,
        )
    except RuntimeError as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "administrator authority data is corrupt or incompatible",
        ) from error

    profile_lock = ProfileLock(paths.profile_dir, paths.profile_authority_path)
    profile_lock.acquire()
    profile_lock.release()
    prepare_browser_artifacts(paths.browser_dir)

    return {
        "data_dir": str(paths.data_dir),
        "runtime_dir": str(paths.runtime_dir),
        "browser_dir": str(paths.browser_dir),
        "addon_paths": [str(addon_path) for addon_path in paths.addon_paths],
        "profile_dir": str(paths.profile_dir),
        "credential_path": str(paths.credential_path),
    }


def setup_installation_from_environment() -> dict[str, object]:
    return setup_installation(InstallationPaths.from_environment())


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

    async def wait_for_stop() -> None:
        await stop_event.wait()

    waits = (
        asyncio.create_task(wait_for_stop()),
        asyncio.create_task(broker.wait_for_shutdown()),
    )
    try:
        _, pending = await asyncio.wait(waits, return_when=asyncio.FIRST_COMPLETED)
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)
    finally:
        await broker.close()
    return 0


def serve_installation_from_environment() -> int:

    socket_value = os.environ.get("LIVE_WEB_SOCKET_PATH")
    if not socket_value:
        raise RuntimeError("LIVE_WEB_SOCKET_PATH is not configured")
    paths = InstallationPaths.from_environment()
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
        administrator_authority_path=paths.administrator_authority_path,
        driver=driver,
        journal_factory=lambda: SQLiteJournal.open(paths.journal_dir),
        capture_dir=paths.capture_dir,
        look_dir=paths.look_dir,
        download_dir=paths.download_dir,
        account_sites=paths.account_sites,
        protected_paths=(paths.data_dir, paths.runtime_dir, paths.credential_path),
        handoff_notifier=MacAlert(),
    )
