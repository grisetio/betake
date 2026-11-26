from __future__ import annotations

import asyncio
import contextlib
import errno
import functools
import json
import os
import pwd
import re
import signal
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import asdict, dataclass, field, replace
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
from .machine_identity import (
    MachineIdentity,
    MachineIdentityError,
    identity_path,
    load_machine_identity,
)
from .machine_measure import measure_machine
from .machine_setup import MachineSetup, MachineSetupError
from .page_classifier import registrable_site
from .protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    replace_private_file,
    verify_private_directory,
)
from .protocol import ProtocolError
from .protocol.clock import CONTROLLABLE_CLOCK_FLAG
from .protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE
from .registry import PRIVATE_BROWSER_IDLE_STOP_SECONDS, SEARCH_ENGINES, SearchEngine
from .security_hold import SecurityHold, watch_state_path
from .tailnet_node import TAILNET_HELPER_ENV, TailnetSettings
from .tailnet_view import BitrateCaps, TailnetView, tailnet_spawner


class BrokerEngine(StrEnum):
    FIREFOX_PATCHED = "firefox-patched"
    FIREFOX_SIGNED = "firefox-signed"


BROKER_PROGRAM: Final = "betake-broker"
BROKER_ENGINE_ENV: Final = "BETAKE_BROKER_ENGINE"
DEFAULT_BROKER_ENGINE: Final = BrokerEngine.FIREFOX_PATCHED
PRODUCTION_ENGINES: Final = (BrokerEngine.FIREFOX_PATCHED,)
ISOLATED_TEST_ROOT_ENV: Final = "BETAKE_ISOLATED_TEST_ROOT"
SYSTEM_TEMPORARY_DIR: Final = "/tmp"
SOCKET_PATH_ENV: Final = "BETAKE_SOCKET_PATH"
BROWSER_DIR_ENVS: Final[Mapping[BrokerEngine, str]] = {
    BrokerEngine.FIREFOX_PATCHED: "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
    BrokerEngine.FIREFOX_SIGNED: "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
}
FIREFOX_BUILDS: Final[Mapping[BrokerEngine, FirefoxBuild]] = {
    BrokerEngine.FIREFOX_PATCHED: FirefoxBuild.PATCHED,
    BrokerEngine.FIREFOX_SIGNED: FirefoxBuild.SIGNED,
}
_REQUIRED_ENVIRONMENT = (
    "BETAKE_DATA_DIR",
    "BETAKE_RUNTIME_DIR",
)
_ISOLATED_PATHS = (*_REQUIRED_ENVIRONMENT, SOCKET_PATH_ENV)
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
FIREFOX_PREFS_ENV: Final = "BETAKE_FIREFOX_PREFS"
REFUSE_NONLOCAL_CONNECTIONS_ENV: Final = "BETAKE_REFUSE_NONLOCAL_CONNECTIONS"
MACHINE_IDENTITY_ENV: Final = "BETAKE_MACHINE_IDENTITY"
BROWSER_OUTPUT_ENV: Final = "BETAKE_BROWSER_OUTPUT"
PRIVATE_IDLE_STOP_ENV: Final = "BETAKE_PRIVATE_IDLE_STOP_SECONDS"
START_BROWSER_ENV: Final = "BETAKE_START_BROWSER"
SEARCH_ENGINES_ENV: Final = "BETAKE_SEARCH_ENGINES"
FIREFOX_APP_COPY_DIR_ENV: Final = "BETAKE_FIREFOX_APP_COPY_DIR"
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


def _optional_flag(environ: Mapping[str, str], name: str) -> bool:
    return _parse_flag(name, environ[name]) if name in environ else False


def _optional_path(environ: Mapping[str, str], name: str) -> Path | None:
    value = environ.get(name)
    return Path(value) if value else None


def _parse_prefs(name: str, value: str | None) -> Mapping[str, object]:
    if not value:
        return {}
    try:
        prefs: object = json.loads(Path(value).read_text(encoding="utf-8"))
    except (OSError, UnicodeError, ValueError) as error:
        raise RuntimeError(f"{name} must name a readable JSON file") from error
    if not isinstance(prefs, dict) or not all(
        isinstance(pref, bool | int | str)
        for pref in cast("dict[str, object]", prefs).values()
    ):
        raise RuntimeError(
            f"{name} must hold a JSON object of boolean, integer or string prefs"
        )
    return cast("dict[str, object]", prefs)


def _parse_search_engines(name: str, value: str | None) -> tuple[SearchEngine, ...]:
    if not value:
        return SEARCH_ENGINES
    try:
        chosen: object = json.loads(Path(value).read_text(encoding="utf-8"))
    except (OSError, UnicodeError, ValueError) as error:
        raise RuntimeError(f"{name} must name a readable JSON file") from error
    known = {engine.name: engine for engine in SEARCH_ENGINES}
    if not isinstance(chosen, dict) or not chosen:
        raise RuntimeError(f"{name} must hold a JSON object of search engines")
    engines: list[SearchEngine] = []
    for engine_name, place in cast("dict[str, object]", chosen).items():
        engine = known.get(engine_name)
        if engine is None:
            raise RuntimeError(
                f"{name} names {engine_name!r}; known engines are " + ", ".join(known)
            )
        if not (
            isinstance(place, dict)
            and set(place) == {"host", "url_template"}
            and all(isinstance(part, str) and part for part in place.values())
            and "{query}" in place["url_template"]
        ):
            raise RuntimeError(
                f"{name} must give {engine_name!r} a host and a url_template "
                "holding {query}"
            )
        engines.append(
            replace(engine, host=place["host"], url_template=place["url_template"])
        )
    return tuple(engines)


def _parse_identity(name: str, value: str | None) -> MachineIdentity | None:
    if not value:
        return None
    try:
        return load_machine_identity(Path(value))
    except MachineIdentityError as error:
        raise RuntimeError(f"{name} names no usable identity: {error}") from error


def _parse_seconds(name: str, value: str | None, default: float) -> float:
    if not value:
        return default
    try:
        seconds = float(value)
    except ValueError:
        seconds = 0.0
    if not 0 < seconds < float("inf"):
        raise RuntimeError(f"{name} must be a positive number of seconds")
    return seconds


def _parse_engine(value: str | None, *, isolated: bool) -> BrokerEngine:
    if not value:
        return DEFAULT_BROKER_ENGINE
    allowed = tuple(BrokerEngine) if isolated else PRODUCTION_ENGINES
    if value not in allowed:
        choices = ", ".join(f"'{engine.value}'" for engine in allowed)
        raise RuntimeError(f"{BROKER_ENGINE_ENV} must be unset or one of {choices}")
    return BrokerEngine(value)


def _account_homes(environ: Mapping[str, str]) -> tuple[Path, ...]:
    homes = [environ.get("HOME") or ""]
    try:
        homes.append(pwd.getpwuid(os.getuid()).pw_dir)
    except KeyError:
        pass
    return tuple(
        form
        for home in homes
        if home
        for form in (Path(home).absolute(), Path(home).resolve())
    )


def _held_inside(root: Path, resolved_root: Path, value: str) -> Path | None:
    path = Path(value)
    if (
        not path.is_absolute()
        or ".." in path.parts
        or path == root
        or not path.is_relative_to(root)
    ):
        return None
    below = path.parts[len(root.parts) :]
    if any(
        root.joinpath(*below[:depth]).is_symlink() for depth in range(1, len(below) + 1)
    ):
        return None
    return resolved_root.joinpath(*below)


def _check_isolated_test_root(environ: Mapping[str, str]) -> dict[str, Path]:
    root = Path(environ[ISOLATED_TEST_ROOT_ENV])
    temporaries = tuple(
        dict.fromkeys(
            Path(parent).resolve()
            for parent in (environ.get("TMPDIR"), SYSTEM_TEMPORARY_DIR)
            if parent
        )
    )
    try:
        verify_private_directory(root)
    except (OSError, ProtectedPathError):
        private = False
    else:
        private = root.is_absolute() and ".." not in root.parts
    resolved = root.resolve()
    held = {
        name: _held_inside(root, resolved, environ[name])
        for name in _ISOLATED_PATHS
        if environ.get(name)
    }
    if not (
        private
        and any(
            resolved != temporary and resolved.is_relative_to(temporary)
            for temporary in temporaries
        )
        and not any(
            form.is_relative_to(home) or home.is_relative_to(form)
            for home in _account_homes(environ)
            for form in (root, resolved)
        )
        and all(path is not None for path in held.values())
    ):
        raise RuntimeError(
            f"{ISOLATED_TEST_ROOT_ENV} must name an owner-only directory inside "
            + " or ".join(str(temporary) for temporary in temporaries)
            + ", apart from HOME, that holds "
            + ", ".join(_ISOLATED_PATHS[:-1])
            + f" and {_ISOLATED_PATHS[-1]} without .. or links"
        )
    return {
        ISOLATED_TEST_ROOT_ENV: resolved,
        **{name: path for name, path in held.items() if path is not None},
    }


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
    socket_path: Path | None = None
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    phishing_list: Path | None = None
    account_sites: tuple[str, ...] = ()
    engine: BrokerEngine = DEFAULT_BROKER_ENGINE
    release_line: ReleaseLine = DEFAULT_RELEASE_LINE
    tailnet_helper: Path | None = None
    serve_view_on_loopback: bool = False
    firefox_prefs: Mapping[str, object] = field(default_factory=dict)
    refuse_nonlocal_connections: bool = False
    machine_identity: MachineIdentity | None = None
    browser_output: Path | None = None
    private_idle_stop_seconds: float = PRIVATE_BROWSER_IDLE_STOP_SECONDS
    start_browser: bool = False
    search_engines: tuple[SearchEngine, ...] = SEARCH_ENGINES
    firefox_app_copy_dir: Path | None = None
    isolated_test_root: Path | None = None
    expected_release: FirefoxRelease | None = None

    @classmethod
    def from_environment(
        cls, environ: Mapping[str, str] = os.environ
    ) -> InstallationPaths:
        isolated = bool(environ.get(ISOLATED_TEST_ROOT_ENV))
        engine = _parse_engine(environ.get(BROKER_ENGINE_ENV), isolated=isolated)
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
        held = _check_isolated_test_root(environ) if isolated else {}
        if (
            environ.get(MACHINE_IDENTITY_ENV)
            and FIREFOX_BUILDS[engine] is not FirefoxBuild.PATCHED
        ):
            raise RuntimeError(
                f"{MACHINE_IDENTITY_ENV} applies only to "
                f"{BrokerEngine.FIREFOX_PATCHED}, not {engine}"
            )
        return cls(
            data_dir=held.get("BETAKE_DATA_DIR", Path(environ["BETAKE_DATA_DIR"])),
            runtime_dir=held.get(
                "BETAKE_RUNTIME_DIR", Path(environ["BETAKE_RUNTIME_DIR"])
            ),
            browser_dir=_optional_path(environ, browser_dir_env),
            socket_path=held.get(
                SOCKET_PATH_ENV, _optional_path(environ, SOCKET_PATH_ENV)
            ),
            engine=engine,
            release_line=_parse_release_line(environ),
            addon_paths=_parse_addon_paths(
                ADDON_PATHS_ENV, environ.get(ADDON_PATHS_ENV, "")
            ),
            disable_addons=_optional_flag(environ, DISABLE_ADDONS_ENV),
            phishing_list=_optional_path(environ, PHISHING_LIST_ENV),
            account_sites=_parse_account_sites(
                environ.get("BETAKE_ACCOUNT_TIER_SITES")
            ),
            tailnet_helper=_optional_path(environ, TAILNET_HELPER_ENV),
            serve_view_on_loopback=_optional_flag(environ, SERVE_VIEW_ON_LOOPBACK_ENV),
            firefox_prefs=_parse_prefs(
                FIREFOX_PREFS_ENV, environ.get(FIREFOX_PREFS_ENV)
            ),
            refuse_nonlocal_connections=_optional_flag(
                environ, REFUSE_NONLOCAL_CONNECTIONS_ENV
            ),
            machine_identity=_parse_identity(
                MACHINE_IDENTITY_ENV, environ.get(MACHINE_IDENTITY_ENV)
            ),
            browser_output=_optional_path(environ, BROWSER_OUTPUT_ENV),
            private_idle_stop_seconds=_parse_seconds(
                PRIVATE_IDLE_STOP_ENV,
                environ.get(PRIVATE_IDLE_STOP_ENV),
                PRIVATE_BROWSER_IDLE_STOP_SECONDS,
            ),
            start_browser=_optional_flag(environ, START_BROWSER_ENV),
            search_engines=_parse_search_engines(
                SEARCH_ENGINES_ENV, environ.get(SEARCH_ENGINES_ENV)
            ),
            firefox_app_copy_dir=_optional_path(environ, FIREFOX_APP_COPY_DIR_ENV),
            isolated_test_root=held.get(ISOLATED_TEST_ROOT_ENV),
        )

    @property
    def isolated(self) -> bool:
        return self.isolated_test_root is not None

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
        build=FIREFOX_BUILDS[paths.engine],
        release=read_release(find_app(browser_dir)),
        profile_authority_path=paths.firefox_profile_authority_path,
        addon_paths=paths.addon_paths,
        disable_addons=paths.disable_addons,
        phishing_list=paths.phishing_list,
        extra_prefs=paths.firefox_prefs,
        refuse_nonlocal_connections=paths.refuse_nonlocal_connections,
        browser_output=paths.browser_output,
        app_copy_home=paths.firefox_app_copy_dir,
        machine_identity=paths.machine_identity,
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
            f"the Firefox build at {config.browser_dir} is missing",
        ) from error
    if found != expected:
        raise LaunchCheckError(
            LaunchFailureCause.BROWSER_VERSION_MISMATCH,
            f"the browser on disk is Firefox {found.version} build {found.build_id},"
            f" not the {expected.version} build {expected.build_id} the broker"
            " started with; restart the broker",
        )


def setup_firefox_installation(
    paths: InstallationPaths,
    config: FirefoxDriverConfig,
    machine: MachineSetup | None,
) -> None:
    check_expected_release(paths, config)
    _check_addon_directories(paths)
    enabled_addons(config.addon_paths, disabled=config.disable_addons)
    _ensure_private_directories(
        paths.data_dir, paths.runtime_dir, paths.firefox_profile_dir
    )
    if config.build is FirefoxBuild.PATCHED:
        check_patched_build(config, paths.release_line)
    if machine is None:
        return
    try:
        machine.apply()
    except MachineSetupError as error:
        raise ProtocolError(IDENTITY_INCOMPATIBLE, str(error)) from error


def remove_leftover_credentials(data_dir: Path) -> None:
    try:
        descriptor = os.open(
            data_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
        )
    except FileNotFoundError:
        return
    try:
        if os.fstat(descriptor).st_uid != os.geteuid():
            raise PermissionError(errno.EPERM, os.strerror(errno.EPERM), str(data_dir))
        for name in LEFTOVER_CREDENTIAL_FILES:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(name, dir_fd=descriptor)
    finally:
        os.close(descriptor)


def _open_journal(
    paths: InstallationPaths, clock: Callable[[], datetime] | None = None
) -> SQLiteJournal:
    try:
        ensure_private_directory(paths.data_dir)
    except (OSError, ProtectedPathError) as error:
        raise JournalError("data directory could not be created safely") from error
    return SQLiteJournal.open(paths.journal_dir, clock=clock)


def _path_text(path: Path | None) -> str | None:
    return None if path is None else str(path)


def _text_path(text: object) -> Path | None:
    return None if text is None else Path(cast("str", text))


def adapter_config(paths: InstallationPaths) -> bytes:
    identity = paths.machine_identity
    return (
        json.dumps(
            {
                "data_dir": str(paths.data_dir),
                "runtime_dir": str(paths.runtime_dir),
                "browser_dir": _path_text(paths.browser_dir),
                "addon_paths": [str(path) for path in paths.addon_paths],
                "disable_addons": paths.disable_addons,
                "phishing_list": _path_text(paths.phishing_list),
                "engine": paths.engine.value,
                "release_line": paths.release_line.value,
                "expected_release": None
                if paths.expected_release is None
                else asdict(paths.expected_release),
                "firefox_prefs": dict(paths.firefox_prefs),
                "refuse_nonlocal_connections": paths.refuse_nonlocal_connections,
                "machine_identity": None if identity is None else identity.record(),
                "browser_output": _path_text(paths.browser_output),
                "private_idle_stop_seconds": paths.private_idle_stop_seconds,
                "firefox_app_copy_dir": _path_text(paths.firefox_app_copy_dir),
                "isolated_test_root": _path_text(paths.isolated_test_root),
            },
            indent=2,
        )
        + "\n"
    ).encode()


def paths_from_adapter_config(
    text: str, environ: Mapping[str, str] = os.environ
) -> InstallationPaths:
    fields = json.loads(text)
    expected_release = fields["expected_release"]
    identity = fields["machine_identity"]
    data_text = fields["data_dir"]
    runtime_text = fields["runtime_dir"]
    if not isinstance(data_text, str) or not data_text:
        raise RuntimeError("adapter config must name BETAKE_DATA_DIR")
    if not isinstance(runtime_text, str) or not runtime_text:
        raise RuntimeError("adapter config must name BETAKE_RUNTIME_DIR")
    root = fields.get("isolated_test_root")
    if root is None:
        data_dir = Path(data_text)
        runtime_dir = Path(runtime_text)
        isolated_root: Path | None = None
    else:
        if not isinstance(root, str) or not root:
            raise RuntimeError(f"{ISOLATED_TEST_ROOT_ENV} must name a directory")
        held = _check_isolated_test_root(
            {
                **{
                    name: environ[name]
                    for name in ("TMPDIR", "HOME")
                    if name in environ
                },
                ISOLATED_TEST_ROOT_ENV: root,
                "BETAKE_DATA_DIR": data_text,
                "BETAKE_RUNTIME_DIR": runtime_text,
            }
        )
        data_dir = held["BETAKE_DATA_DIR"]
        runtime_dir = held["BETAKE_RUNTIME_DIR"]
        isolated_root = held[ISOLATED_TEST_ROOT_ENV]
    return InstallationPaths(
        data_dir=data_dir,
        runtime_dir=runtime_dir,
        browser_dir=_text_path(fields["browser_dir"]),
        addon_paths=tuple(Path(path) for path in fields["addon_paths"]),
        disable_addons=bool(fields["disable_addons"]),
        phishing_list=_text_path(fields["phishing_list"]),
        engine=_parse_engine(fields["engine"], isolated=isolated_root is not None),
        release_line=ReleaseLine(fields["release_line"]),
        expected_release=None
        if expected_release is None
        else FirefoxRelease(**expected_release),
        firefox_prefs=cast("dict[str, object]", fields["firefox_prefs"]),
        refuse_nonlocal_connections=bool(fields["refuse_nonlocal_connections"]),
        machine_identity=None
        if identity is None
        else MachineIdentity.from_record(cast("dict[str, object]", identity)),
        browser_output=_text_path(fields["browser_output"]),
        private_idle_stop_seconds=float(fields["private_idle_stop_seconds"]),
        firefox_app_copy_dir=_text_path(fields["firefox_app_copy_dir"]),
        isolated_test_root=isolated_root,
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
    return replace(paths, expected_release=firefox_driver_config(paths).release)


def measures_machine(paths: InstallationPaths) -> bool:
    return (
        paths.machine_identity is None
        and FIREFOX_BUILDS[paths.engine] is FirefoxBuild.PATCHED
    )


def firefox_adapter_proxy(
    paths: InstallationPaths, machine: MachineSetup | None, command: Sequence[str]
) -> AdapterProxy:
    return AdapterProxy(
        ProcessLauncher(command, functools.partial(write_adapter_config, paths)),
        on_machine_report=None if machine is None else machine.adopt,
    )


async def _serve_broker(
    broker: Broker, *, stop: asyncio.Event | None = None, start_browser: bool = False
) -> int:
    stop_event = asyncio.Event() if stop is None else stop
    loop = asyncio.get_running_loop()
    if stop is None:
        for process_signal in (signal.SIGINT, signal.SIGTERM):
            try:
                loop.add_signal_handler(process_signal, stop_event.set)
            except NotImplementedError:
                pass
    await broker.start()
    starting = (
        asyncio.create_task(broker.start_browser(), name="browser-launch-start")
        if start_browser
        else None
    )
    try:
        await stop_event.wait()
    finally:
        await broker.close()
        if starting is not None:
            await asyncio.gather(starting, return_exceptions=True)
    return 0


async def _serve_with_adapter(
    broker: Broker, adapter: AdapterProxy, *, start_browser: bool = False
) -> int:
    try:
        return await _serve_broker(broker, start_browser=start_browser)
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
        socket_value = environ.get(SOCKET_PATH_ENV)
        if not socket_value:
            raise RuntimeError(f"{SOCKET_PATH_ENV} is not configured")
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
            socket_path=paths.socket_path or Path(socket_value),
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
    machine = (
        MachineSetup(paths.data_dir, measure=measure_machine)
        if measures_machine(paths)
        else None
    )
    driver = firefox_adapter_proxy(paths, machine, launch.adapter_command)
    broker = create_production_broker(
        launch.socket_path,
        paths,
        machine_setup=machine,
        driver=driver,
        adapter_command=launch.adapter_command,
        clock_control=ControllableClock() if launch.controllable_clock else None,
        harness_control=paths.isolated,
    )
    try:
        return asyncio.run(
            _serve_with_adapter(broker, driver, start_browser=paths.start_browser)
        )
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
    harness_control: bool = False,
) -> Broker:
    machine = (
        None
        if not measures_machine(paths)
        else MachineSetup(paths.data_dir, measure=measure_machine)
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
        or FIREFOX_BUILDS[paths.engine] is not FirefoxBuild.PATCHED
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
        harness_control=harness_control,
        search_engines=paths.search_engines,
    )
