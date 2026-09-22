"""Resumable local installation setup for the broker and browser profile."""

from __future__ import annotations

import os
import secrets
import stat
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

from .authority import ensure_administrator_authority
from .broker import Broker
from .camoufox_driver import (
    PINNED_BROWSER_BUILD,
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxTransport,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from .profile_lock import ProfileLock
from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE

_REQUIRED_ENVIRONMENT = (
    "LIVE_WEB_DATA_DIR",
    "LIVE_WEB_RUNTIME_DIR",
    "LIVE_WEB_CAMOUFOX_BROWSER_DIR",
    "LIVE_WEB_CREDENTIAL_PATH",
)


@dataclass(frozen=True)
class InstallationPaths:
    data_dir: Path
    runtime_dir: Path
    browser_dir: Path
    credential_path: Path

    @classmethod
    def from_environment(cls) -> InstallationPaths:
        missing = [name for name in _REQUIRED_ENVIRONMENT if not os.environ.get(name)]
        if missing:
            raise RuntimeError(
                "installation paths are not configured: " + ", ".join(missing)
            )
        return cls(
            data_dir=Path(os.environ["LIVE_WEB_DATA_DIR"]),
            runtime_dir=Path(os.environ["LIVE_WEB_RUNTIME_DIR"]),
            browser_dir=Path(os.environ["LIVE_WEB_CAMOUFOX_BROWSER_DIR"]),
            credential_path=Path(os.environ["LIVE_WEB_CREDENTIAL_PATH"]),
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
    def workspace_authority_path(self) -> Path:
        return self.data_dir / "workspace-authority.json"

    @property
    def profile_authority_path(self) -> Path:
        return self.runtime_dir / "profile-authority.json"


def _ensure_private_directory(path: Path) -> None:
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    metadata = path.lstat()
    if not stat.S_ISDIR(metadata.st_mode):
        raise RuntimeError(f"installation path is not a directory: {path}")
    path.chmod(0o700)
    if stat.S_IMODE(path.stat().st_mode) != 0o700:
        raise RuntimeError(f"installation directory must have mode 0700: {path}")


def _read_credential(path: Path) -> str:
    try:
        metadata = path.lstat()
        if not stat.S_ISREG(metadata.st_mode):
            raise ValueError
        if stat.S_IMODE(metadata.st_mode) != 0o600:
            raise ValueError
        value = path.read_text(encoding="utf-8").strip()
        if not value:
            raise ValueError
        return value
    except (OSError, UnicodeError, ValueError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "administrator credential data is missing, corrupt, or incompatible",
        ) from error


def _create_or_load_credential(path: Path) -> str:
    if path.exists():
        return _read_credential(path)
    _ensure_private_directory(path.parent)
    credential = secrets.token_urlsafe(32)
    temporary_path: Path | None = None
    try:
        descriptor, name = tempfile.mkstemp(
            prefix=f".{path.name}.", suffix=".tmp", dir=path.parent
        )
        temporary_path = Path(name)
        os.fchmod(descriptor, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as temporary:
            temporary.write(credential + "\n")
            temporary.flush()
            os.fsync(temporary.fileno())
        try:
            os.link(temporary_path, path)
        except FileExistsError:
            return _read_credential(path)
        return credential
    except OSError as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            "administrator credential data could not be stored safely",
        ) from error
    finally:
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)


def _run_artifact_command(command: list[str]) -> None:
    subprocess.run(command, check=True)


def prepare_browser_artifacts(browser_dir: Path) -> None:
    """Ensure the exact pinned Camoufox browser build is installed and active."""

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
    """Converge installation state without replacing an existing identity."""

    _ensure_private_directory(paths.data_dir)
    _ensure_private_directory(paths.runtime_dir)
    _ensure_private_directory(paths.profile_dir)
    _ensure_private_directory(paths.credential_path.parent)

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
        "profile_dir": str(paths.profile_dir),
        "credential_path": str(paths.credential_path),
    }


def setup_installation_from_environment() -> dict[str, object]:
    return setup_installation(InstallationPaths.from_environment())


def create_production_broker(
    socket_path: Path,
    *,
    data_dir: Path,
    runtime_dir: Path,
    browser_dir: Path,
    transport: CamoufoxTransport | None = None,
) -> Broker:
    """Assemble the persisted authority and production Camoufox driver."""

    profile_dir = data_dir / "profile"
    driver = CamoufoxDriver(
        CamoufoxDriverConfig(
            profile_dir=profile_dir,
            browser_dir=browser_dir,
            identity_path=profile_dir / "identity.json",
            profile_authority_path=runtime_dir / "profile-authority.json",
        ),
        transport=transport,
    )
    return Broker(
        socket_path,
        credentials=(),
        administrator_authority_path=data_dir / "administrator-authority.json",
        workspace_authority_path=data_dir / "workspace-authority.json",
        driver=driver,
    )
