from __future__ import annotations

import argparse
import asyncio
import itertools
import json
import os
import pwd
import re
import signal
import sys
from collections.abc import Callable, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Final, cast

from ..firefox_addons import enabled_addons
from ..firefox_driver import (
    PATCH_MANIFEST_FORMAT,
    PATCH_MANIFEST_IN_APP,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    find_app,
    read_release,
)
from ..firefox_page import FirefoxTarget
from ..firefox_private import PrivateFirefoxDriver
from ..launch_failures import LaunchCheckError, LaunchFailureCause
from ..machine_identity import MachineIdentity
from ..machine_setup import MachineSetup, MachineSetupError, SetupReport
from ..private_browsing import PrivateBrowsing
from ..protected_fs import (
    ProtectedPathError,
    ensure_private_directory,
    verify_private_directory,
)
from ..protocol import ProtocolError
from ..protocol.errors import BROWSER_CRASHED, IDENTITY_INCOMPATIBLE
from ..registry import PRIVATE_BROWSER_IDLE_STOP_SECONDS
from .bindings import TokenBinding
from .process import CONFIG_OPTION
from .server import AdapterServer, EngineDescription, LaunchPreparation

RELEASE_LINE_ENV: Final = "BETAKE_FIREFOX_RELEASE_LINE"
BROKER_ENGINE_ENV: Final = "BETAKE_BROKER_ENGINE"
ISOLATED_TEST_ROOT_ENV: Final = "BETAKE_ISOLATED_TEST_ROOT"
SYSTEM_TEMPORARY_DIR: Final = "/tmp"
FIREFOX_PROFILE_NAME: Final = "firefox-profile"
FIREFOX_PROFILE_AUTHORITY_NAME: Final = "firefox-profile-authority.json"
_VERSION: Final = re.compile(r"(?P<numbers>\d+(?:\.\d+)*)(?P<esr>esr)?")
RELEASE_TAG: Final = re.compile(
    r"FIREFOX_(?P<numbers>\d+(?:_\d+)*)(?P<esr>esr)?_RELEASE"
)
_ISOLATED_PATHS: Final = ("BETAKE_DATA_DIR", "BETAKE_RUNTIME_DIR", "BETAKE_SOCKET_PATH")


class ReleaseLine(StrEnum):
    RAPID = "rapid"
    ESR = "esr"


DEFAULT_RELEASE_LINE: Final = ReleaseLine.RAPID


def release_line_from_environment(environ: Mapping[str, str]) -> ReleaseLine:
    value = environ.get(RELEASE_LINE_ENV)
    if not value:
        return DEFAULT_RELEASE_LINE
    try:
        return ReleaseLine(value)
    except ValueError:
        choices = ", ".join(line.value for line in ReleaseLine)
        raise ValueError(f"{RELEASE_LINE_ENV} must be one of {choices}") from None


@dataclass(frozen=True)
class FirefoxVersion:
    numbers: tuple[int, ...]

    def __post_init__(self) -> None:
        if not self.numbers or any(number < 0 for number in self.numbers):
            raise ValueError("a Firefox version has non-negative numbers")
        if len(self.numbers) > 1 and self.numbers[-1] == 0:
            raise ValueError("a Firefox version keeps no trailing zeros")

    @classmethod
    def parse(cls, text: str) -> FirefoxVersion:
        match = _VERSION.fullmatch(text.strip())
        if match is None:
            raise ValueError(f"{text!r} is not a Firefox release version")
        numbers = [int(part) for part in match["numbers"].split(".")]
        while len(numbers) > 1 and numbers[-1] == 0:
            numbers.pop()
        return cls(tuple(numbers))


class BrokerEngine(StrEnum):
    FIREFOX_PATCHED = "firefox-patched"
    FIREFOX_SIGNED = "firefox-signed"


DEFAULT_BROKER_ENGINE: Final = BrokerEngine.FIREFOX_PATCHED
PRODUCTION_ENGINES: Final = (BrokerEngine.FIREFOX_PATCHED,)
FIREFOX_BUILDS: Final[Mapping[BrokerEngine, FirefoxBuild]] = {
    BrokerEngine.FIREFOX_PATCHED: FirefoxBuild.PATCHED,
    BrokerEngine.FIREFOX_SIGNED: FirefoxBuild.SIGNED,
}
BROWSER_DIR_ENVS: Final[Mapping[BrokerEngine, str]] = {
    BrokerEngine.FIREFOX_PATCHED: "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
    BrokerEngine.FIREFOX_SIGNED: "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
}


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


@dataclass(frozen=True)
class InstallationPaths:
    data_dir: Path
    runtime_dir: Path
    browser_dir: Path | None
    addon_paths: tuple[Path, ...] = ()
    disable_addons: bool = False
    phishing_list: Path | None = None
    engine: BrokerEngine = DEFAULT_BROKER_ENGINE
    release_line: ReleaseLine = DEFAULT_RELEASE_LINE
    firefox_prefs: Mapping[str, object] = field(default_factory=dict)
    refuse_nonlocal_connections: bool = False
    machine_identity: MachineIdentity | None = None
    browser_output: Path | None = None
    private_idle_stop_seconds: float = PRIVATE_BROWSER_IDLE_STOP_SECONDS
    firefox_app_copy_dir: Path | None = None
    isolated_test_root: Path | None = None
    expected_release: FirefoxRelease | None = None

    @property
    def firefox_profile_dir(self) -> Path:
        return self.data_dir / FIREFOX_PROFILE_NAME

    @property
    def firefox_profile_authority_path(self) -> Path:
        return self.runtime_dir / FIREFOX_PROFILE_AUTHORITY_NAME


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


def _text_path(text: object) -> Path | None:
    return None if text is None else Path(cast("str", text))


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


def measures_machine(paths: InstallationPaths) -> bool:
    return (
        paths.machine_identity is None
        and FIREFOX_BUILDS[paths.engine] is FirefoxBuild.PATCHED
    )


READ_BYTES: Final = 1 << 16


def _target_token(target: object) -> str:
    if not isinstance(target, FirefoxTarget):
        raise TypeError("expected a FirefoxTarget")
    return json.dumps([target.frame, target.document, target.handle])


def _target(token: str) -> object:
    frame, document, handle = json.loads(token)
    if not (
        type(frame) is int and isinstance(document, str) and isinstance(handle, str)
    ):
        raise ValueError("the token names no Firefox element")
    return FirefoxTarget(frame, document, handle)


FIREFOX_TARGETS: Final = TokenBinding(_target_token, _target)


@dataclass(frozen=True)
class FirefoxLaunch:
    paths: InstallationPaths
    config: FirefoxDriverConfig
    machine: MachineSetup | None

    def prepare(self) -> None:
        setup_firefox_installation(self.paths, self.config, self.machine)

    def take_reports(self) -> tuple[SetupReport, ...]:
        return () if self.machine is None else self.machine.take_reports()


@dataclass(frozen=True)
class FirefoxAdapter:
    browsing: PrivateBrowsing
    main: FirefoxDriver
    private: PrivateFirefoxDriver
    launch: LaunchPreparation | None
    engine: EngineDescription

    def network_requests(self, tab_id: str) -> frozenset[str]:
        driver = self.private if self.browsing.is_private(tab_id) else self.main
        return driver.network_requests(tab_id)

    async def round_trip(self) -> None:
        await asyncio.gather(self.main.round_trip(), self.private.round_trip())

    def serve(self, write: Callable[[bytes], None]) -> AdapterServer:
        server = AdapterServer(
            self.browsing,
            write,
            self.engine,
            targets=FIREFOX_TARGETS,
            launch=self.launch,
            network_requests=self.network_requests,
            serial_input=True,
            barrier=self.round_trip,
        )
        self.main.set_report_handler(server.drain)
        self.private.set_report_handler(server.drain)
        return server


def firefox_adapter(
    paths: InstallationPaths, machine: MachineSetup | None
) -> FirefoxAdapter:
    config = firefox_driver_config(paths)
    tab_numbers = itertools.count(1)
    main = FirefoxDriver(config, tab_numbers=tab_numbers, machine=machine)
    private = PrivateFirefoxDriver(config, tab_numbers=tab_numbers, machine=machine)
    return FirefoxAdapter(
        PrivateBrowsing(
            main, private, idle_stop_seconds=paths.private_idle_stop_seconds
        ),
        main,
        private,
        FirefoxLaunch(paths, config, machine),
        EngineDescription(paths.engine.value, config.release.version),
    )


def configured_adapter(paths: InstallationPaths) -> FirefoxAdapter:
    return firefox_adapter(
        paths, MachineSetup(paths.data_dir) if measures_machine(paths) else None
    )


class _Input(asyncio.Protocol):
    def __init__(self, server: AdapterServer, ended: asyncio.Event) -> None:
        self._server = server
        self._ended = ended

    def data_received(self, data: bytes) -> None:
        self._server.feed(data)
        if self._server.closed:
            self._ended.set()

    def eof_received(self) -> bool:
        self._ended.set()
        return False

    def connection_lost(self, exc: Exception | None) -> None:
        self._ended.set()


async def serve(adapter: FirefoxAdapter, input_fd: int, output_fd: int) -> int:
    loop = asyncio.get_running_loop()
    output, _ = await loop.connect_write_pipe(
        asyncio.Protocol, os.fdopen(output_fd, "wb", buffering=0)
    )
    output = cast("asyncio.WriteTransport", output)
    server = adapter.serve(output.write)
    ended = asyncio.Event()
    await loop.connect_read_pipe(
        lambda: _Input(server, ended), os.fdopen(input_fd, "rb", buffering=0)
    )
    await ended.wait()
    await server.ended()
    output.close()
    return 0


def config_path(description: str, arguments: list[str] | None) -> Path:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(CONFIG_OPTION, type=Path, required=True)
    return cast("Path", parser.parse_args(arguments).config)


def serve_standard_streams(adapter: Callable[[], FirefoxAdapter]) -> int:
    input_fd, output_fd = os.dup(0), os.dup(1)
    os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
    os.dup2(2, 1)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    return asyncio.run(serve(adapter(), input_fd, output_fd))


def main(arguments: list[str] | None = None) -> int:
    config = config_path(
        "The betake adapter for the patched Firefox, over standard input and output.",
        arguments,
    )
    paths = paths_from_adapter_config(config.read_text(encoding="utf-8"))
    return serve_standard_streams(lambda: configured_adapter(paths))


if __name__ == "__main__":
    sys.exit(main())
