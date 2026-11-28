from __future__ import annotations

import fnmatch
import hashlib
import importlib
import os
import sys
import time
import unittest
from collections import Counter
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path, PurePath
from types import ModuleType
from typing import TYPE_CHECKING, Any, ClassVar, Final, Protocol, cast

from benchmark.efficiency.usage import ProcessRecord, process_records
from benchmark.engine.builds import EXECUTABLE_IN_APP, find_app
from benchmark.engine.firefox_launch import (
    PROXY_PORT_PREFS,
    QUIET_SERVICE_PREFS,
    kill_launched_under,
    release_tree_acls,
)
from benchmark.engine.firefox_launch import (
    loopback_only_prefs as loopback_only_prefs_through,
)
from tests.live_adapter import LiveAdapter
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.outside_requests import outside_requests

__all__ = ["PROXY_PORT_PREFS", "QUIET_SERVICE_PREFS", "release_tree_acls"]

TESTS_DIR = Path(__file__).resolve().parent
LIVE_PATTERN = "test_live_*.py"
LIVE_SUITE_ENV = "BETAKE_LIVE_SUITE"
ENGINE_ENV = "BETAKE_ENGINE"
BROWSER_OUTPUT_ENV = "BETAKE_TEST_BROWSER_OUTPUT_DIR"
APP_COPY_HOME_ENV = "BETAKE_TEST_APP_COPY_HOME"
BROKER_BIN_ENV = "BETAKE_BROKER_BIN"
ADAPTER_COMMAND_ENV = "BETAKE_ADAPTER_COMMAND"
RELEASE_LINE_ENV: Final = "BETAKE_FIREFOX_RELEASE_LINE"
DEFAULT_RELEASE_LINE: Final = "rapid"
LAUNCH_INSTALL_DIRECTORY: Final = "install"
ADAPTER_DATA_NAME: Final = "adapter-data"
ADAPTER_RUNTIME_NAME: Final = "adapter-runtime"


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


def loopback_only_prefs() -> dict[str, object]:
    return loopback_only_prefs_through(outside_requests().port)


def launch_prefs(settings: BrowsingSettings) -> dict[str, object]:
    return {
        **QUIET_SERVICE_PREFS,
        **({} if settings.outside_network else loopback_only_prefs()),
        **settings.firefox_prefs,
    }


def release_line(environ: Mapping[str, str] = os.environ) -> str:
    return environ.get(RELEASE_LINE_ENV) or DEFAULT_RELEASE_LINE


def adapter_config(
    engine: Engine,
    browser_dir: Path,
    settings: BrowsingSettings,
    environ: Mapping[str, str] = os.environ,
) -> dict[str, object]:
    scratch = settings.profile_dir.parent
    app_copy = app_copy_home_for(find_app(browser_dir), environ=environ)
    return {
        "data_dir": str(scratch / ADAPTER_DATA_NAME),
        "runtime_dir": str(scratch / ADAPTER_RUNTIME_NAME),
        "isolated_test_root": str(scratch),
        "browser_dir": str(browser_dir),
        "addon_paths": [str(path) for path in settings.addon_paths],
        "disable_addons": settings.disable_addons,
        "phishing_list": _optional_path(settings.phishing_list),
        "engine": engine.value,
        "release_line": release_line(environ),
        "expected_release": None,
        "firefox_prefs": launch_prefs(settings),
        "refuse_nonlocal_connections": not settings.outside_network,
        "machine_identity": (
            dict(SYNTHETIC_IDENTITY) if engine is Engine.FIREFOX_PATCHED else None
        ),
        "browser_output": _optional_path(settings.browser_output),
        "private_idle_stop_seconds": settings.idle_stop_seconds,
        "firefox_app_copy_dir": _optional_path(app_copy),
        "profile_dir": str(settings.profile_dir),
        "profile_authority_path": str(settings.profile_authority_path),
    }


def _optional_path(path: Path | None) -> str | None:
    return None if path is None else str(path)


def adapter_config_path(settings: BrowsingSettings) -> Path:
    profile = settings.profile_dir
    return profile.with_name(f"{profile.name}-adapter.json")


@dataclass(frozen=True)
class LiveEngine:
    name: Engine
    browser_dir: Path

    def launched(self, command: str) -> bool:
        program = PurePath(command.split(maxsplit=1)[0]).parts
        installed = (LAUNCH_INSTALL_DIRECTORY, *EXECUTABLE_IN_APP.parts)
        return program[-len(installed) :] == installed

    def adapter_config(self, settings: BrowsingSettings) -> dict[str, object]:
        return adapter_config(self.name, self.browser_dir, settings)

    def browsing(self, settings: BrowsingSettings) -> LiveAdapter:
        return LiveAdapter(self.adapter_config(settings), adapter_config_path(settings))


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


def live_engine(environ: Mapping[str, str] = os.environ) -> LiveEngine:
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
    return LiveEngine(engine, browser_dir)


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


def kill_browsers_launched_under(root: Path) -> tuple[ProcessRecord, ...]:
    return kill_launched_under(root, process_records())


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
