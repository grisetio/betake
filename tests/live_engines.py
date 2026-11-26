from __future__ import annotations

import contextlib
import fnmatch
import hashlib
import importlib
import itertools
import json
import os
import signal
import subprocess
import sys
import time
import unittest
from collections import Counter, defaultdict
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path, PurePath
from types import ModuleType
from typing import TYPE_CHECKING, Any, ClassVar, Protocol, cast

from betake.adapter.process import ProcessLauncher
from betake.adapter.proxy import AdapterProxy
from betake.browser_processes import ProcessRecord, PsProcessTable
from betake.firefox_driver import (
    EXECUTABLE_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from betake.firefox_install import LAUNCH_INSTALL_DIRECTORY
from betake.private_browsing import firefox_browsing
from tests.firefox_build_support import LOOPBACK_ONLY_PREFS
from tests.live_firefox_adapter import live_adapter_command, live_adapter_config
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.outside_requests import outside_requests

if TYPE_CHECKING:
    from betake.driver import SemanticDriver

TESTS_DIR = Path(__file__).resolve().parent
LIVE_PATTERN = "test_live_*.py"
LIVE_SUITE_ENV = "BETAKE_LIVE_SUITE"
ENGINE_ENV = "BETAKE_ENGINE"
BROWSER_OUTPUT_ENV = "BETAKE_TEST_BROWSER_OUTPUT_DIR"
APP_COPY_HOME_ENV = "BETAKE_TEST_APP_COPY_HOME"
BROKER_BIN_ENV = "BETAKE_BROKER_BIN"


class Engine(StrEnum):
    FIREFOX_PATCHED = "firefox-patched"
    FIREFOX_SIGNED = "firefox-signed"


DEFAULT_ENGINE = Engine.FIREFOX_PATCHED
BROWSER_DIR_ENVS: Mapping[Engine, str] = {
    Engine.FIREFOX_PATCHED: "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
    Engine.FIREFOX_SIGNED: "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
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


type Browsing = Callable[[Path, BrowsingSettings], SemanticDriver]


@dataclass(frozen=True)
class EngineDriver:
    browsing: Browsing
    in_process: Browsing | None = None


UNRESOLVABLE_DOMAIN = ".invalid"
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


def launch_prefs(settings: BrowsingSettings) -> dict[str, object]:
    return {
        **QUIET_SERVICE_PREFS,
        **({} if settings.outside_network else loopback_only_prefs()),
        **settings.firefox_prefs,
    }


def firefox_config(
    build: FirefoxBuild, browser_dir: Path, settings: BrowsingSettings
) -> FirefoxDriverConfig:
    app = find_app(browser_dir)
    return FirefoxDriverConfig(
        profile_dir=settings.profile_dir,
        browser_dir=browser_dir,
        build=build,
        release=read_release(app),
        profile_authority_path=settings.profile_authority_path,
        extra_prefs=launch_prefs(settings),
        refuse_nonlocal_connections=not settings.outside_network,
        addon_paths=settings.addon_paths,
        disable_addons=settings.disable_addons,
        phishing_list=settings.phishing_list,
        browser_output=settings.browser_output,
        app_copy_home=app_copy_home_for(app),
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

    return EngineDriver(browsing)


def adapter_config_path(settings: BrowsingSettings) -> Path:
    profile = settings.profile_dir
    return profile.with_name(f"{profile.name}-adapter.json")


def _firefox_adapter_driver(engine: Engine) -> EngineDriver:
    def browsing(browser_dir: Path, settings: BrowsingSettings) -> SemanticDriver:
        config = firefox_config(FIREFOX_BUILDS[engine], browser_dir, settings)
        fields = live_adapter_config(config, settings.idle_stop_seconds)
        path = adapter_config_path(settings)

        def write_config() -> Path:
            path.write_text(json.dumps(fields), encoding="utf-8")
            return path

        return AdapterProxy(ProcessLauncher(live_adapter_command(), write_config))

    return EngineDriver(browsing, _firefox_driver(engine).browsing)


async def release_driver(driver: SemanticDriver) -> None:
    if isinstance(driver, AdapterProxy):
        await driver.aclose()


ENGINE_DRIVERS: Mapping[Engine, EngineDriver] = {
    Engine.FIREFOX_PATCHED: _firefox_adapter_driver(Engine.FIREFOX_PATCHED),
    Engine.FIREFOX_SIGNED: _firefox_driver(Engine.FIREFOX_SIGNED),
}


@dataclass(frozen=True)
class LiveEngine:
    name: Engine
    browser_dir: Path
    driver: EngineDriver

    def launched(self, command: str) -> bool:
        program = PurePath(command.split(maxsplit=1)[0]).parts
        installed = (LAUNCH_INSTALL_DIRECTORY, *EXECUTABLE_IN_APP.parts)
        return program[-len(installed) :] == installed

    def browsing(
        self, settings: BrowsingSettings, *, in_process: bool = False
    ) -> SemanticDriver:
        browsing = self.driver.browsing
        if in_process and self.driver.in_process is not None:
            browsing = self.driver.in_process
        return browsing(self.browser_dir, settings)


def live_suite_enabled(environ: Mapping[str, str]) -> bool:
    return environ.get(LIVE_SUITE_ENV) == "1" or ENGINE_ENV in environ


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


def app_copy_home_dir(environ: Mapping[str, str] = os.environ) -> Path | None:
    value = environ.get(APP_COPY_HOME_ENV)
    if not value:
        return None
    directory = Path(value)
    if not directory.is_dir():
        raise LiveEngineSetupError(f"{APP_COPY_HOME_ENV}={value} is not a directory")
    return directory


def app_copy_home_for(
    app: Path,
    base: Path | None = None,
    environ: Mapping[str, str] = os.environ,
) -> Path | None:
    root = app_copy_home_dir(environ) if base is None else base
    if root is None:
        return None
    digest = hashlib.sha256(str(app.resolve()).encode("utf-8")).hexdigest()[:12]
    directory = root / digest
    directory.mkdir(parents=True, exist_ok=True)
    directory.chmod(0o700)
    return directory


def shared_app_copy_for(browser_dir: Path) -> Path | None:
    if app_copy_home_dir() is None:
        return None
    return app_copy_home_for(find_app(browser_dir))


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


@dataclass(frozen=True)
class ParallelLane:
    pass


@dataclass(frozen=True)
class SerialLane:
    reason: str


LiveDeclaration = EngineNeutral | EngineSpecific | PublicTarget
ExecutionLane = ParallelLane | SerialLane
LIVE_DECLARATIONS: dict[type, LiveDeclaration] = {}
LIVE_LANES: dict[type, ExecutionLane] = {}


class CaseDecorator(Protocol):
    def __call__[Case: type](self, case: Case, /) -> Case: ...


class MethodDecorator(Protocol):
    def __call__[Method: Callable[..., object]](self, method: Method, /) -> Method: ...


class CaseOrMethodDecorator(Protocol):
    def __call__[Item: type | Callable[..., object]](self, item: Item, /) -> Item: ...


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
        return f"set {LIVE_SUITE_ENV}=1 or {ENGINE_ENV} to run the live suite"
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


def parallel_live[Case: type](case: Case) -> Case:
    LIVE_LANES[case] = ParallelLane()
    return case


def serial_live(reason: str) -> CaseDecorator:
    def declare[Case: type](case: Case) -> Case:
        LIVE_LANES[case] = SerialLane(reason)
        return case

    return declare


def lane_of(case: type) -> ExecutionLane | None:
    for ancestor in case.__mro__:
        lane = LIVE_LANES.get(ancestor)
        if lane is not None:
            return lane
    return None


class Platform(StrEnum):
    DARWIN = "darwin"
    LINUX = "linux"


@dataclass(frozen=True)
class Quarantine:
    issue: int
    platforms: frozenset[Platform]


@dataclass(frozen=True)
class PlatformSpecific:
    platforms: frozenset[Platform]
    needs: str


LIVE_QUARANTINES: dict[object, tuple[Quarantine, ...]] = {}
LIVE_ALTERNATIVES: dict[object, str] = {}
LIVE_DISPLAY_AWAKE: dict[object, str] = {}
LIVE_PLATFORMS: dict[object, PlatformSpecific] = {}


def platform_skip_reason(declaration: PlatformSpecific, platform: str) -> str | None:
    if platform in declaration.platforms:
        return None
    platforms = ", ".join(sorted(declaration.platforms))
    return (
        f"{platform} is outside this test's platforms ({platforms}); "
        f"it needs {declaration.needs}"
    )


def skip_in_place(item: object, reason: str) -> None:
    if isinstance(item, type):
        unittest.skip(reason)(item)
    else:
        vars(item).update(__unittest_skip__=True, __unittest_skip_why__=reason)


def platform_specific(*platforms: Platform, needs: str) -> CaseOrMethodDecorator:
    declaration = PlatformSpecific(frozenset(platforms), needs)

    def declare[Item: type | Callable[..., object]](item: Item) -> Item:
        LIVE_PLATFORMS[item] = declaration
        reason = platform_skip_reason(declaration, sys.platform)
        if reason is not None:
            skip_in_place(item, reason)
        return item

    return declare


def quarantined(issue: int, *platforms: Platform) -> MethodDecorator:
    def declare[Method: Callable[..., object]](method: Method) -> Method:
        quarantine = Quarantine(issue, frozenset(platforms))
        held = LIVE_QUARANTINES.get(method, ())
        if any(quarantine.platforms & each.platforms for each in held):
            raise ValueError(f"{method!r} is quarantined twice on one platform")
        LIVE_QUARANTINES[method] = (*held, quarantine)
        return method

    return declare


def alternative_to(test: str) -> MethodDecorator:
    def declare[Method: Callable[..., object]](method: Method) -> Method:
        LIVE_ALTERNATIVES[method] = test
        return method

    return declare


def display_awake_only(asleep_reason: str) -> MethodDecorator:
    def declare[Method: Callable[..., object]](method: Method) -> Method:
        LIVE_DISPLAY_AWAKE[method] = asleep_reason
        return method

    return declare


def method_of(test: unittest.TestCase) -> object:
    case = getattr(test, "test_case", test)
    return getattr(type(case), getattr(case, "_testMethodName", ""), None)


def platforms_of(test: unittest.TestCase) -> PlatformSpecific | None:
    case = getattr(test, "test_case", test)
    for item in (method_of(test), *type(case).__mro__):
        declaration = LIVE_PLATFORMS.get(item)
        if declaration is not None:
            return declaration
    return None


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
    _gate_setup_seconds: float = 0.0
    _gate_teardown_seconds: float = 0.0

    def _callSetUp(self) -> Any:
        started = time.monotonic()
        try:
            return cast("Any", super())._callSetUp()
        finally:
            self._gate_setup_seconds = (
                getattr(self, "_gate_setup_seconds", 0.0) + time.monotonic() - started
            )

    def _callTearDown(self) -> Any:
        started = time.monotonic()
        try:
            return cast("Any", super())._callTearDown()
        finally:
            self._gate_teardown_seconds = (
                getattr(self, "_gate_teardown_seconds", 0.0)
                + time.monotonic()
                - started
            )

    def _callCleanup(
        self, function: Callable[..., Any], /, *args: Any, **kwargs: Any
    ) -> Any:
        started = time.monotonic()
        try:
            return cast("Any", super())._callCleanup(function, *args, **kwargs)
        finally:
            self._gate_teardown_seconds = (
                getattr(self, "_gate_teardown_seconds", 0.0)
                + time.monotonic()
                - started
            )

    def assert_no_browser_left(self, root: Path) -> None:
        left = [record.command for record in kill_browsers_launched_under(root)]
        self.assertEqual([], left, "the test left browsers from its own launch running")

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.engine = live_engine()
        outside_requests().take()
        cls.addClassCleanup(assert_no_outside_requests, cls)
