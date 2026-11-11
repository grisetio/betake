from __future__ import annotations

import contextlib
import fnmatch
import importlib
import itertools
import os
import signal
import subprocess
import sys
import unittest
from collections import Counter, defaultdict
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path, PurePath
from types import ModuleType
from typing import TYPE_CHECKING, ClassVar, Protocol

from live_web.browser_processes import ProcessRecord, PsProcessTable
from live_web.camoufox_driver import (
    CamoufoxDriverConfig,
    CamoufoxProxy,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from live_web.firefox_driver import (
    EXECUTABLE_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from live_web.firefox_driver import executable_path as firefox_executable_path
from live_web.firefox_install import LAUNCH_INSTALL_DIRECTORY
from live_web.private_browsing import camoufox_browsing, firefox_browsing
from tests.firefox_build_support import LOOPBACK_ONLY_PREFS
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.outside_requests import LOOPBACK, outside_requests

if TYPE_CHECKING:
    from live_web.driver import SemanticDriver

TESTS_DIR = Path(__file__).resolve().parent
LIVE_PATTERN = "test_camoufox_*.py"
SMOKE_ENV = "LIVE_WEB_CAMOUFOX_SMOKE"
ENGINE_ENV = "LIVE_WEB_ENGINE"
BROWSER_OUTPUT_ENV = "LIVE_WEB_TEST_BROWSER_OUTPUT_DIR"


class Engine(StrEnum):
    CAMOUFOX = "camoufox"
    FIREFOX_PATCHED = "firefox-patched"
    FIREFOX_SIGNED = "firefox-signed"


DEFAULT_ENGINE = Engine.CAMOUFOX
BROWSER_DIR_ENVS: Mapping[Engine, str] = {
    Engine.CAMOUFOX: "LIVE_WEB_CAMOUFOX_BROWSER_DIR",
    Engine.FIREFOX_PATCHED: "LIVE_WEB_FIREFOX_PATCHED_BROWSER_DIR",
    Engine.FIREFOX_SIGNED: "LIVE_WEB_FIREFOX_SIGNED_BROWSER_DIR",
}


class LiveEngineSetupError(RuntimeError):
    pass


@dataclass(frozen=True)
class BrowsingSettings:
    profile_dir: Path
    profile_authority_path: Path
    ignore_https_errors: bool
    disable_addons: bool
    idle_stop_seconds: float
    firefox_prefs: Mapping[str, object] = field(default_factory=dict)
    outside_network: bool = False
    browser_output: Path | None = None
    addon_paths: tuple[Path, ...] = ()
    phishing_list: Path | None = None


@dataclass(frozen=True)
class EngineDriver:
    executable: Callable[[Path], str]
    prepare_profile: Callable[[Path], None]
    browsing: Callable[[Path, BrowsingSettings], SemanticDriver]
    runs_from_launch_install: bool = False


def _prepare_camoufox_profile(profile_dir: Path) -> None:
    create_or_load_identity(profile_dir / "identity.json")


UNRESOLVABLE_DOMAIN = ".invalid"
CAMOUFOX_DIRECT_HOSTS = (LOOPBACK, "::1", "localhost", UNRESOLVABLE_DOMAIN)


def camoufox_config(
    browser_dir: Path, settings: BrowsingSettings
) -> CamoufoxDriverConfig:
    if settings.firefox_prefs:
        raise LiveEngineSetupError(
            "Camoufox takes no Firefox prefs from the live suite"
        )
    return CamoufoxDriverConfig(
        profile_dir=settings.profile_dir,
        browser_dir=browser_dir,
        identity_path=settings.profile_dir / "identity.json",
        browser_build=read_browser_build(browser_dir),
        profile_authority_path=settings.profile_authority_path,
        ignore_https_errors=settings.ignore_https_errors,
        disable_addons=settings.disable_addons,
        proxy=(
            None
            if settings.outside_network
            else CamoufoxProxy(
                f"http://{LOOPBACK}:{outside_requests().port}", CAMOUFOX_DIRECT_HOSTS
            )
        ),
        update_media_plugins=settings.outside_network,
    )


def _camoufox_browsing(browser_dir: Path, settings: BrowsingSettings) -> SemanticDriver:
    return camoufox_browsing(
        camoufox_config(browser_dir, settings),
        idle_stop_seconds=settings.idle_stop_seconds,
    )


def _prepare_firefox_profile(profile_dir: Path) -> None:
    pass


QUIET_SERVICE_PREFS: Mapping[str, object] = {
    **{
        name: value
        for name, value in LOOPBACK_ONLY_PREFS.items()
        if not name.startswith("network.proxy.")
    },
    "network.http.speculative-parallel-limit": 0,
    "browser.urlbar.speculativeConnect.enabled": False,
    "browser.newtabpage.activity-stream.feeds.section.topstories": False,
    "browser.newtabpage.activity-stream.feeds.topsites": False,
    "browser.newtabpage.activity-stream.feeds.weatherfeed": False,
    "browser.newtabpage.activity-stream.newtabWallpapers.enabled": False,
    "browser.newtabpage.activity-stream.showSponsoredTopSites": False,
    "browser.topsites.contile.enabled": False,
    "browser.safebrowsing.provider.mozilla.updateURL": "",
    "browser.safebrowsing.provider.google4.updateURL": "",
    "browser.safebrowsing.provider.google5.updateURL": "",
    "browser.search.update": False,
    "security.OCSP.enabled": 0,
    "security.remote_settings.crlite_filters.enabled": False,
    "security.remote_settings.intermediates.enabled": False,
    "privacy.trackingprotection.enabled": False,
}


PROXY_PORT_PREFS = (
    "network.proxy.http_port",
    "network.proxy.ssl_port",
    "network.proxy.socks_port",
)


def loopback_only_prefs() -> dict[str, object]:
    port = outside_requests().port
    return {
        **LOOPBACK_ONLY_PREFS,
        **dict.fromkeys(PROXY_PORT_PREFS, port),
        "network.proxy.no_proxies_on": UNRESOLVABLE_DOMAIN,
    }


def firefox_config(
    build: FirefoxBuild, browser_dir: Path, settings: BrowsingSettings
) -> FirefoxDriverConfig:
    loopback_only = not settings.outside_network
    return FirefoxDriverConfig(
        profile_dir=settings.profile_dir,
        browser_dir=browser_dir,
        build=build,
        release=read_release(find_app(browser_dir)),
        profile_authority_path=settings.profile_authority_path,
        extra_prefs={
            **QUIET_SERVICE_PREFS,
            **(loopback_only_prefs() if loopback_only else {}),
            **settings.firefox_prefs,
        },
        refuse_nonlocal_connections=loopback_only,
        addon_paths=settings.addon_paths,
        disable_addons=settings.disable_addons,
        phishing_list=settings.phishing_list,
        browser_output=settings.browser_output,
        machine_identity=(
            SYNTHETIC_IDENTITY if build is FirefoxBuild.PATCHED else None
        ),
    )


FIREFOX_BUILDS: Mapping[Engine, FirefoxBuild] = {
    Engine.FIREFOX_PATCHED: FirefoxBuild.PATCHED,
    Engine.FIREFOX_SIGNED: FirefoxBuild.SIGNED,
}


def _firefox_driver(engine: Engine) -> EngineDriver:
    def browsing(browser_dir: Path, settings: BrowsingSettings) -> SemanticDriver:
        return firefox_browsing(
            firefox_config(FIREFOX_BUILDS[engine], browser_dir, settings),
            idle_stop_seconds=settings.idle_stop_seconds,
        )

    return EngineDriver(
        firefox_executable_path,
        _prepare_firefox_profile,
        browsing,
        runs_from_launch_install=True,
    )


ENGINE_DRIVERS: Mapping[Engine, EngineDriver] = {
    Engine.CAMOUFOX: EngineDriver(
        executable_path, _prepare_camoufox_profile, _camoufox_browsing
    ),
    Engine.FIREFOX_PATCHED: _firefox_driver(Engine.FIREFOX_PATCHED),
    Engine.FIREFOX_SIGNED: _firefox_driver(Engine.FIREFOX_SIGNED),
}


@dataclass(frozen=True)
class LiveEngine:
    name: Engine
    browser_dir: Path
    driver: EngineDriver

    @property
    def executables(self) -> frozenset[str]:
        executable = self.driver.executable(self.browser_dir)
        return frozenset({executable, os.path.realpath(executable)})

    def launched(self, command: str) -> bool:
        if self.driver.runs_from_launch_install:
            program = PurePath(command.split(maxsplit=1)[0]).parts
            installed = (LAUNCH_INSTALL_DIRECTORY, *EXECUTABLE_IN_APP.parts)
            return program[-len(installed) :] == installed
        return any(
            command == path or command.startswith(f"{path} ")
            for path in self.executables
        )

    def prepare_profile(self, profile_dir: Path) -> None:
        self.driver.prepare_profile(profile_dir)

    def browsing(self, settings: BrowsingSettings) -> SemanticDriver:
        return self.driver.browsing(self.browser_dir, settings)


def live_suite_enabled(environ: Mapping[str, str]) -> bool:
    return environ.get(SMOKE_ENV) == "1" or ENGINE_ENV in environ


def selected_engine_name(environ: Mapping[str, str]) -> str:
    return environ.get(ENGINE_ENV, DEFAULT_ENGINE.value)


def known_engine(name: str) -> Engine | None:
    try:
        return Engine(name)
    except ValueError:
        return None


def browser_output_dir(environ: Mapping[str, str] = os.environ) -> Path | None:
    value = environ.get(BROWSER_OUTPUT_ENV)
    if not value:
        return None
    directory = Path(value)
    if not directory.is_dir():
        raise LiveEngineSetupError(f"{BROWSER_OUTPUT_ENV}={value} is not a directory")
    return directory


def live_engine(
    environ: Mapping[str, str] = os.environ,
    drivers: Mapping[Engine, EngineDriver] = ENGINE_DRIVERS,
) -> LiveEngine:
    name = selected_engine_name(environ)
    engine = known_engine(name)
    if engine is None:
        choices = ", ".join(engine.value for engine in Engine)
        raise LiveEngineSetupError(
            f"{ENGINE_ENV}={name!r} names no engine; choose one of {choices}"
        )
    variable = BROWSER_DIR_ENVS[engine]
    value = environ.get(variable)
    if not value:
        raise LiveEngineSetupError(f"set {variable} to the {engine} browser directory")
    browser_dir = Path(value)
    if not browser_dir.is_dir():
        raise LiveEngineSetupError(f"{variable}={value} is not a directory")
    driver = drivers.get(engine)
    if driver is None:
        raise LiveEngineSetupError(f"the live suite has no {engine} driver")
    return LiveEngine(engine, browser_dir, driver)


@dataclass(frozen=True)
class EngineNeutral:
    pass


@dataclass(frozen=True)
class EngineSpecific:
    engines: frozenset[Engine]
    covered_by: str


@dataclass(frozen=True)
class PublicTarget:
    opt_in_env: str


LiveDeclaration = EngineNeutral | EngineSpecific | PublicTarget
LIVE_DECLARATIONS: dict[type, LiveDeclaration] = {}


class CaseDecorator(Protocol):
    def __call__[Case: type](self, case: Case, /) -> Case: ...


def release_tree_acls(root: Path) -> None:
    if sys.platform == "darwin":
        subprocess.run(
            ["/bin/chmod", "-RN", str(root)], check=False, capture_output=True
        )


def kill_browsers_launched_under(root: Path) -> tuple[ProcessRecord, ...]:
    prefixes = tuple({f"{root}/", f"{os.path.realpath(root)}/"})
    records = [record for record in PsProcessTable().snapshot() if not record.defunct]
    children: dict[int, list[ProcessRecord]] = defaultdict(list)
    for record in records:
        children[record.parent_pid].append(record)
    pending = [
        record
        for record in records
        if any(
            token == "-profile" and following.startswith(prefixes)
            for token, following in itertools.pairwise(record.command.split())
        )
    ]
    found: dict[int, ProcessRecord] = {}
    while pending:
        record = pending.pop()
        if record.pid not in found:
            found[record.pid] = record
            pending.extend(children[record.pid])
    for record in found.values():
        with contextlib.suppress(ProcessLookupError):
            os.kill(record.pid, signal.SIGKILL)
    return tuple(found.values())


def live_modules(pattern: str = LIVE_PATTERN) -> Iterator[ModuleType]:
    for path in sorted(TESTS_DIR.glob(LIVE_PATTERN)):
        if fnmatch.fnmatch(path.name, pattern):
            yield importlib.import_module(f"tests.{path.stem}")


def declaration_of(case: type) -> LiveDeclaration | None:
    for ancestor in case.__mro__:
        declaration = LIVE_DECLARATIONS.get(ancestor)
        if declaration is not None:
            return declaration
    return None


def skip_reason(declaration: LiveDeclaration, environ: Mapping[str, str]) -> str | None:
    if not live_suite_enabled(environ):
        return f"set {SMOKE_ENV}=1 or {ENGINE_ENV} to run the live suite"
    if isinstance(declaration, PublicTarget):
        if environ.get(declaration.opt_in_env) != "1":
            return f"set {declaration.opt_in_env}=1 to load public targets"
        return None
    if isinstance(declaration, EngineSpecific):
        engine = known_engine(selected_engine_name(environ))
        if engine is not None and engine not in declaration.engines:
            engines = ", ".join(sorted(declaration.engines))
            return (
                f"{engine} is outside this test's engines ({engines}); "
                f"{declaration.covered_by} covers the behaviour"
            )
    return None


def _declared(declaration: LiveDeclaration) -> CaseDecorator:
    def declare[Case: type](case: Case) -> Case:
        LIVE_DECLARATIONS[case] = declaration
        reason = skip_reason(declaration, os.environ)
        return case if reason is None else unittest.skip(reason)(case)

    return declare


def engine_neutral[Case: type](case: Case) -> Case:
    return _declared(EngineNeutral())(case)


def engine_specific(*engines: Engine, covered_by: str) -> CaseDecorator:
    return _declared(EngineSpecific(frozenset(engines), covered_by))


def public_target(opt_in_env: str) -> CaseDecorator:
    return _declared(PublicTarget(opt_in_env))


if TYPE_CHECKING:
    _CaseBase = unittest.TestCase
else:
    _CaseBase = object


def assert_no_outside_requests(case: type) -> None:
    counted = Counter(
        f"{request.method} {request.host}" for request in outside_requests().take()
    )
    if counted:
        sent = ", ".join(
            f"{target} x{count}" for target, count in sorted(counted.items())
        )
        raise AssertionError(f"{case.__name__} sent requests off loopback: {sent}")


class LiveEngineCase(_CaseBase):
    engine: ClassVar[LiveEngine]

    def assert_no_browser_left(self, root: Path) -> None:
        left = [record.command for record in kill_browsers_launched_under(root)]
        self.assertEqual([], left, "the test left browsers from its own launch running")

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.engine = live_engine()
        outside_requests().take()
        cls.addClassCleanup(assert_no_outside_requests, cls)
