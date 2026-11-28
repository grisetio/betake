from __future__ import annotations

import asyncio
import contextlib
import contextvars
import json
import os
import tempfile
import threading
import unittest
from collections.abc import Coroutine, Mapping
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, ClassVar, Final, Self, cast

from benchmark.engine.builds import read_release
from tests.addon_support import (
    CONSENT_O_MATIC_PATH_ENV,
    UBLOCK_PATH_ENV,
    RecordingServer,
    instrumented_consent_addon,
    instrumented_ublock,
)
from tests.firefox_build_support import MOZILLA_APP_ENV, app_from_environment
from tests.live_adapter import AdapterError, LiveAdapter
from tests.live_engines import (
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    LiveEngineSetupError,
    Platform,
    adapter_config_path,
    kill_browsers_launched_under,
    platform_specific,
    release_tree_acls,
)

FIREFOX_ENGINES = (Engine.FIREFOX_PATCHED, Engine.FIREFOX_SIGNED)
REPORT_TIMEOUT_SECONDS = 30.0
INDEX = b"<!doctype html><title>Firefox driver</title><p>ready</p>"
PROBE_PAGE = """<!doctype html><title>probe</title><script>
Promise.resolve((%s)()).then(
  (value) => value,
  (error) => ({ error: String(error) })
).then((value) => fetch("/report", { method: "POST", body: JSON.stringify(value) }));
</script>"""


class FixtureServer:
    def __init__(
        self,
        probe_script: str = "async () => ({})",
        *,
        pages: Mapping[str, str] | None = None,
    ) -> None:
        self.reports: list[object] = []
        self.reported = threading.Event()
        bodies = {
            "/probe": (PROBE_PAGE % probe_script).encode("utf-8"),
            **{path: page.encode("utf-8") for path, page in (pages or {}).items()},
        }
        server = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                body = bodies.get(self.path, INDEX)
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                server.reports.append(json.loads(self.rfile.read(length)))
                server.reported.set()
                self.send_response(204)
                self.end_headers()

            def log_message(self, format: str, *args: object) -> None:
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/"

    @property
    def probe_url(self) -> str:
        return f"{self.url}probe"

    async def report(self) -> object:
        reported = await asyncio.to_thread(self.reported.wait, REPORT_TIMEOUT_SECONDS)
        if not reported:
            raise AssertionError("the page sent no report")
        return self.reports[-1]

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)


MOZILLA_BUILD: Final = "Mozilla's signed build of the patched release"
needs_mozilla_build: Final = platform_specific(Platform.DARWIN, needs=MOZILLA_BUILD)


def mozilla_app(patched: Path) -> Path:
    mozilla = app_from_environment(MOZILLA_APP_ENV)
    if mozilla is None:
        raise LiveEngineSetupError(f"set {MOZILLA_APP_ENV} to {MOZILLA_BUILD}")
    if read_release(mozilla).version != read_release(patched).version:
        raise LiveEngineSetupError(
            f"{MOZILLA_APP_ENV} is not Mozilla's build of the patched release"
        )
    return mozilla


SHARED_DRIVER_RESET_TIMEOUT_SECONDS: Final = 10.0


class _SharedRunner:
    def __init__(self) -> None:
        self._loop = asyncio.new_event_loop()
        self._loop.set_debug(True)
        asyncio.set_event_loop(self._loop)

    def get_loop(self) -> asyncio.AbstractEventLoop:
        return self._loop

    def run[T](
        self,
        coro: Coroutine[Any, Any, T],
        *,
        context: contextvars.Context | None = None,
    ) -> T:
        task = (
            self._loop.create_task(coro)
            if context is None
            else self._loop.create_task(coro, context=context)
        )
        return self._loop.run_until_complete(task)

    def close(self, *, drain_timeout: float = 0.05) -> None:
        if self._loop.is_closed():
            return
        try:
            pending = [t for t in asyncio.all_tasks(self._loop) if not t.done()]
            for task in pending:
                task.cancel()
            if pending:

                async def _drain() -> None:
                    await asyncio.wait(pending, timeout=drain_timeout)

                with contextlib.suppress(Exception):
                    self._loop.run_until_complete(_drain())
                for task in pending:
                    if not task.done():
                        task.add_done_callback(
                            lambda t: None if t.cancelled() else t.exception()
                        )

            async def _shutdown_asyncgens() -> None:
                task = asyncio.create_task(self._loop.shutdown_asyncgens())
                _, still = await asyncio.wait({task}, timeout=drain_timeout)
                if still:
                    task.cancel()
                    task.add_done_callback(
                        lambda t: None if t.cancelled() else t.exception()
                    )

            with contextlib.suppress(Exception):
                self._loop.run_until_complete(_shutdown_asyncgens())
        finally:
            asyncio.set_event_loop(None)
            self._loop.close()


type AdapterConfig = dict[str, object]
OPTIONAL_CONFIG_FIELDS: Final = frozenset(
    {
        "channel_parent",
        "patch_gates",
        "launch_timeout_ms",
        "handshake_timeout_ms",
        "shutdown_policy",
    }
)


async def _stop_driver_bounded(driver: LiveAdapter, timeout: float) -> bool:
    task = asyncio.create_task(driver.stop())
    done, pending = await asyncio.wait({task}, timeout=timeout)
    if pending:
        task.cancel()
        task.add_done_callback(lambda t: None if t.cancelled() else t.exception())
        return False
    finished = next(iter(done))
    return not finished.cancelled() and finished.exception() is None


class FirefoxCase(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    shared_driver: ClassVar[bool] = False
    _shared_runner: ClassVar[_SharedRunner | None] = None
    _shared_driver: ClassVar[LiveAdapter | None] = None
    _shared_temporary: ClassVar[tempfile.TemporaryDirectory[str] | None] = None
    _shared_root: ClassVar[Path | None] = None
    _shared_runs: ClassVar[int] = 0
    _shared_in_class_setup: ClassVar[bool] = False

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        if cls.shared_driver:
            cls._shared_runner = None
            cls._shared_driver = None
            cls._shared_temporary = None
            cls._shared_root = None
            cls._shared_runs = 0
            cls._shared_in_class_setup = True
            cls.addClassCleanup(cls._teardown_shared_driver)

    @classmethod
    def _ensure_shared_runner(cls) -> _SharedRunner:
        runner = cls.__dict__.get("_shared_runner")
        if runner is None:
            runner = _SharedRunner()
            cls._shared_runner = runner
        return runner

    @classmethod
    def _ensure_shared_root(cls) -> Path:
        root = cls.__dict__.get("_shared_root")
        if root is None:
            temporary = tempfile.TemporaryDirectory()
            cls._shared_temporary = temporary
            root = Path(temporary.name)
            cls._shared_root = root
        return root

    @classmethod
    def _teardown_shared_driver(cls) -> None:
        driver = cls.__dict__.get("_shared_driver")
        runner = cls.__dict__.get("_shared_runner")
        temporary = cls.__dict__.get("_shared_temporary")
        root = cls.__dict__.get("_shared_root")
        cls._shared_driver = None
        cls._shared_runner = None
        cls._shared_temporary = None
        cls._shared_root = None
        cls._shared_in_class_setup = False
        stopped_cleanly = True
        try:
            if driver is not None and runner is not None:
                try:
                    stopped_cleanly = runner.run(
                        _stop_driver_bounded(
                            driver, SHARED_DRIVER_RESET_TIMEOUT_SECONDS
                        )
                    )
                except Exception:  # noqa: BLE001
                    stopped_cleanly = False
        finally:
            left: list[str] = []
            if root is not None:
                left = [record.command for record in kill_browsers_launched_under(root)]
            if runner is not None:
                runner.close(
                    drain_timeout=(
                        SHARED_DRIVER_RESET_TIMEOUT_SECONDS
                        if stopped_cleanly
                        else min(SHARED_DRIVER_RESET_TIMEOUT_SECONDS, 0.02)
                    )
                )
            if root is not None:
                release_tree_acls(root)
                if temporary is not None:
                    temporary.cleanup()
                if left:
                    raise AssertionError(
                        f"{cls.__name__} left shared browsers running: {left}"
                    )

    def _setupAsyncioRunner(self) -> None:
        if type(self).shared_driver:
            self._asyncioRunner = cast("Any", type(self)._ensure_shared_runner())
            return
        cast("Any", super())._setupAsyncioRunner()

    def _tearDownAsyncioRunner(self) -> None:
        if type(self).shared_driver:
            self._asyncioRunner = None
            return
        cast("Any", super())._tearDownAsyncioRunner()

    def debug(self) -> None:
        cls = type(self)
        if not cls.shared_driver:
            super().debug()
            return
        try:
            super().debug()
        except BaseException:
            try:
                if self._asyncioRunner is None:
                    self._setupAsyncioRunner()
                self.doCleanups()
            finally:
                self._tearDownAsyncioRunner()
                cls._teardown_shared_driver()
            raise
        if not cls.__dict__.get("_shared_in_class_setup"):
            cls._teardown_shared_driver()

    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(release_tree_acls, self.root)
        self.addCleanup(self.assert_no_browser_left, self.root)
        self.runs = 0

    def _config_under(self, base: Path, run: int, **changes: object) -> AdapterConfig:
        root = base / f"run-{run}"
        config = self.engine.adapter_config(
            BrowsingSettings(
                profile_dir=root / "profile",
                profile_authority_path=root / "profile-authority.json",
                ignore_https_errors=False,
                disable_addons=True,
                idle_stop_seconds=0,
            )
        )
        unknown = sorted(set(changes) - set(config) - OPTIONAL_CONFIG_FIELDS)
        if unknown:
            raise TypeError(f"the adapter config has no field {unknown[0]}")
        if "firefox_prefs" in changes:
            changes = {
                **changes,
                "firefox_prefs": {
                    **cast("Mapping[str, object]", config["firefox_prefs"]),
                    **cast("Mapping[str, object]", changes["firefox_prefs"]),
                },
            }
        return {**config, **changes}

    def config(self, **changes: object) -> AdapterConfig:
        self.runs += 1
        return self._config_under(self.root, self.runs, **changes)

    def adapter(self, config: AdapterConfig | None = None) -> LiveAdapter:
        config = self.config() if config is None else config
        profile = Path(cast("str", config["profile_dir"]))
        return LiveAdapter(
            config,
            adapter_config_path(
                BrowsingSettings(
                    profile_dir=profile,
                    profile_authority_path=profile.parent / "profile-authority.json",
                    ignore_https_errors=False,
                    disable_addons=True,
                    idle_stop_seconds=0,
                )
            ),
        )

    async def discard_shared_driver(self) -> None:
        cls = type(self)
        driver = cls.__dict__.get("_shared_driver")
        root = cls.__dict__.get("_shared_root")
        cls._shared_driver = None
        if driver is not None:
            stopped = await _stop_driver_bounded(
                driver, SHARED_DRIVER_RESET_TIMEOUT_SECONDS
            )
            if not stopped and root is not None:
                await asyncio.to_thread(kill_browsers_launched_under, root)

    async def _reset_shared_driver(self) -> None:
        cls = type(self)
        driver = cls.__dict__.get("_shared_driver")
        if driver is None:
            return
        try:
            async with asyncio.timeout(SHARED_DRIVER_RESET_TIMEOUT_SECONDS):
                for tab_id in list(driver.tab_ids):
                    await driver.close_tab(tab_id)
                await driver.check_health()
        except Exception:  # noqa: BLE001
            await self.discard_shared_driver()

    async def started(self, driver: LiveAdapter | None = None) -> LiveAdapter:
        cls = type(self)
        if driver is None and cls.shared_driver:
            shared = cls.__dict__.get("_shared_driver")
            if shared is None:
                cls._shared_runs += 1
                config = self._config_under(cls._ensure_shared_root(), cls._shared_runs)
                shared = self.adapter(config)
                await shared.start()
                cls._shared_driver = shared
            self.addAsyncCleanup(self._reset_shared_driver)
            return shared
        driver = self.adapter() if driver is None else driver
        self.addAsyncCleanup(driver.stop)
        await driver.start()
        return driver

    async def refused_cause(self, driver: LiveAdapter) -> str:
        self.addAsyncCleanup(driver.stop)
        with self.assertRaises(AdapterError) as caught:
            await driver.start()
        self.assertEqual("launch_failed", caught.exception.kind, caught.exception)
        self.assertIsNone(driver.browser_pid)
        return cast("str", caught.exception.cause)


ADDON_STARTUP_TIMEOUT_SECONDS = 120.0


def addon_source(name: str) -> Path:
    value = os.environ.get(name)
    if not value:
        raise RuntimeError(f"set {name}")
    return Path(value)


class FirefoxAddonCase(FirefoxCase):
    def setUp(self) -> None:
        super().setUp()
        ublock = addon_source(UBLOCK_PATH_ENV)
        consent = addon_source(CONSENT_O_MATIC_PATH_ENV)
        self.server = RecordingServer()
        self.addCleanup(self.server.close)
        self.addon_paths = (
            instrumented_ublock(ublock, self.root / "ublock", self.server.origin),
            instrumented_consent_addon(
                consent, self.root / "consent", self.server.origin
            ),
        )

    def addon_config(self, *, disable_addons: bool = False) -> AdapterConfig:
        return self.config(
            addon_paths=[str(path) for path in self.addon_paths],
            disable_addons=disable_addons,
        )

    async def wait_for(self, prefix: str, count: int, timeout: float) -> bool:
        return await asyncio.to_thread(
            self.server.wait_for_count, prefix, count, timeout
        )

    async def assert_addons_started(self, before: Mapping[str, int]) -> None:
        self.assertTrue(
            await self.wait_for(
                "/addon/ready",
                before["/addon/ready"] + 1,
                ADDON_STARTUP_TIMEOUT_SECONDS,
            ),
            "uBlock Origin did not finish starting",
        )
        self.assertTrue(
            await self.wait_for(
                "/addon/consent-start",
                before["/addon/consent-start"] + 1,
                ADDON_STARTUP_TIMEOUT_SECONDS,
            ),
            "Consent-O-Matic did not start",
        )
        self.assertEqual(before["/addon/start"] + 1, self.server.count("/addon/start"))
        self.assertEqual(
            before["/addon/ready"] + 1,
            self.server.count("/addon/ready?filtering=true"),
            "inactive",
        )

    def addon_starts(self) -> dict[str, int]:
        return {
            prefix: self.server.count(prefix)
            for prefix in ("/addon/start", "/addon/ready", "/addon/consent-start")
        }

    async def launched(self, config: AdapterConfig) -> LiveAdapter:
        before = self.addon_starts()
        driver = await self.started(self.adapter(config))
        await self.assert_addons_started(before)
        return driver
