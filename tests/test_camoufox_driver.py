from __future__ import annotations

import asyncio
import dataclasses
import importlib.metadata
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import types
import unittest
from collections.abc import Awaitable, Callable, Sequence
from enum import Enum
from pathlib import Path
from types import SimpleNamespace
from typing import Any, ClassVar, cast
from unittest import mock

from betake import camoufox_driver
from betake.camoufox_driver import (
    MEDIA_PLUGIN_UPDATES_PREF,
    PINNED_BROWSER_BUILD,
    PINNED_CAMOUFOX_VERSION,
    PINNED_PLAYWRIGHT_VERSION,
    CamoufoxDriver,
    CamoufoxDriverConfig,
    CamoufoxLaunch,
    CamoufoxPage,
    CamoufoxProxy,
)
from betake.driver import (
    BrowserMode,
    DriverMediaBody,
    DriverPageLoad,
    DriverPageOpened,
    HistoryDirection,
    LoadState,
    WindowSize,
)
from betake.protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    NOT_FOUND,
    PROFILE_IN_USE,
    UNSUPPORTED_OPERATION,
    ProtocolError,
)
from betake.tab_state import TabState
from tests.camoufox_fakes import ContextStub, FrameStub, PageStub
from tests.test_page_media import FakeResponse

AVATAR_URL = "https://storage.test/avatar.png"
POP_UP_URL = "http://127.0.0.1:1/pop-up"


class FakeFrame(FrameStub):
    def __init__(
        self, parent_frame: FakeFrame | None = None, url: str = "about:blank"
    ) -> None:
        self.parent_frame = parent_frame
        self.url = url


class FakePage(PageStub):
    def __init__(self, url: str = "about:blank", title: str = "") -> None:
        self.url = url
        self.title_value = title
        self.calls: list[tuple[object, ...]] = []
        self.close_handlers: list[Callable[[Any], object]] = []
        self.event_handlers: dict[str, list[Callable[[Any], object]]] = {}
        self.opener_page: FakePage | None = None
        self.closed = False
        self.close_failure: Exception | None = None
        self.goto_failure: Exception | None = None
        self.navigation_failure: Exception | None = None
        self.title_failure: Exception | None = None
        self.timeouts: dict[str, float | None] = {}
        self.image_drawn = False
        self.image_responses: list[object] = []

    def is_closed(self) -> bool:
        return self.closed

    async def opener(self) -> FakePage | None:
        self.calls.append(("opener",))
        return self.opener_page

    async def title(self) -> str:
        self.calls.append(("title",))
        if self.title_failure is not None:
            raise self.title_failure
        return self.title_value

    async def goto(
        self, url: str, *, wait_until: str, timeout: float | None = None
    ) -> None:
        self.calls.append(("goto", url, wait_until))
        self.timeouts["goto"] = timeout
        if self.goto_failure is not None:
            raise self.goto_failure
        if self.navigation_failure is not None:
            raise self.navigation_failure
        self.url = url

    async def go_back(self, *, wait_until: str, timeout: float | None = None) -> None:
        self.calls.append(("go_back", wait_until))
        self.timeouts["go_back"] = timeout
        if self.navigation_failure is not None:
            raise self.navigation_failure

    async def go_forward(
        self, *, wait_until: str, timeout: float | None = None
    ) -> None:
        self.calls.append(("go_forward", wait_until))
        self.timeouts["go_forward"] = timeout
        if self.navigation_failure is not None:
            raise self.navigation_failure

    async def reload(self, *, wait_until: str, timeout: float | None = None) -> None:
        self.calls.append(("reload", wait_until))
        self.timeouts["reload"] = timeout
        if self.navigation_failure is not None:
            raise self.navigation_failure

    async def bring_to_front(self) -> None:
        self.calls.append(("bring_to_front",))

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        self.calls.append(("on", event))
        if event == "close":
            self.close_handlers.append(handler)
        else:
            self.event_handlers.setdefault(event, []).append(handler)

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        self.calls.append(("evaluate", arg))
        for response in self.image_responses:
            self.emit("response", response)
        return self.image_drawn

    def emit(self, event: str, value: object) -> None:
        for handler in self.event_handlers.get(event, ()):
            handler(value)

    async def close(self) -> None:
        self.calls.append(("close",))
        if self.close_failure is not None:
            raise self.close_failure
        self.closed = True
        for handler in tuple(self.close_handlers):
            handler(self)

    def all_calls(self) -> list[tuple[object, ...]]:
        return list(self.calls)


class GatedTitlePage(FakePage):
    def __init__(self, url: str, title: str) -> None:
        super().__init__(url, title)
        self.title_started = asyncio.Event()
        self.title_release = asyncio.Event()

    async def title(self) -> str:
        self.title_started.set()
        await self.title_release.wait()
        return await super().title()


class PendingClosePage(GatedTitlePage):
    def __init__(self, url: str, title: str) -> None:
        super().__init__(url, title)
        self.close_started = asyncio.Event()
        self.close_cancelled = asyncio.Event()
        self.first_close_finished = asyncio.Event()
        self.close_release = asyncio.Event()
        self.first_close = True

    async def close(self) -> None:
        self.calls.append(("close",))
        if self.first_close:
            self.first_close = False
            self.close_started.set()
            try:
                await self.close_release.wait()
            except asyncio.CancelledError:
                self.close_cancelled.set()
                await self.close_release.wait()
            self.first_close_finished.set()
        self.closed = True
        for handler in tuple(self.close_handlers):
            handler(self)


class LandedPage(FakePage):
    def __init__(self, url: str, status: int) -> None:
        super().__init__(url)
        self.status = status
        self.probed = asyncio.Event()
        self.release = asyncio.Event()
        self.release.set()

    async def evaluate(self, expression: str, arg: object | None = None) -> object:
        self.probed.set()
        await self.release.wait()
        return [self.url, self.status]


def navigation_response(url: str, status: int) -> object:
    request = SimpleNamespace(
        is_navigation_request=lambda: True, frame=FakeFrame(url=url)
    )
    return SimpleNamespace(url=url, status=status, request=request)


class FakeContext(ContextStub):
    def __init__(self, *initial_pages: FakePage) -> None:
        self.page_list = list(initial_pages)
        self.pages: Sequence[CamoufoxPage] = self.page_list
        self.page_handler: Callable[[Any], object] | None = None
        self.calls: list[tuple[object, ...]] = []
        self.close_handlers: list[Callable[[Any], object]] = []
        self.event_handlers: dict[str, list[Callable[[Any], object]]] = {}
        self.cookies_failure: Exception | None = None
        self.cookies_calls: list[str] = []

    def on(self, event: str, handler: Callable[[Any], object]) -> None:
        self.calls.append(("on", event))
        self.event_handlers.setdefault(event, []).append(handler)
        if event == "page":
            self.page_handler = handler
        if event == "close":
            self.close_handlers.append(handler)

    def emit_close(self) -> None:
        for handler in tuple(self.close_handlers):
            handler(self)

    async def cookies(self, urls: str) -> list[object]:
        self.cookies_calls.append(urls)
        if self.cookies_failure is not None:
            raise self.cookies_failure
        return []

    async def new_page(self) -> FakePage:
        self.calls.append(("new_page",))
        page = FakePage()
        self.page_list.append(page)
        if self.page_handler is not None:
            emitted = self.page_handler(page)
            if emitted is not None:
                await cast("Awaitable[object]", emitted)
        return page

    async def emit_page(self, page: FakePage) -> None:
        assert self.page_handler is not None
        emitted = self.page_handler(page)
        if emitted is not None:
            await cast("Awaitable[object]", emitted)

    async def close(self) -> None:
        self.calls.append(("close",))


class FakeTransport:
    def __init__(self, *initial_pages: FakePage) -> None:
        self.initial_pages = initial_pages
        self.launches: list[CamoufoxLaunch] = []
        self.shutdowns: list[object] = []
        self.context: FakeContext | None = None
        self.launch_failure: Exception | None = None
        self.shutdown_failure: Exception | None = None

    @property
    def launched(self) -> FakeContext:
        assert self.context is not None
        return self.context

    async def launch(self, launch: CamoufoxLaunch) -> FakeContext:
        if self.launch_failure is not None:
            raise self.launch_failure
        self.launches.append(launch)
        self.context = FakeContext(*self.initial_pages)
        return self.context

    async def shutdown(self, context: object) -> None:
        if self.shutdown_failure is not None:
            raise self.shutdown_failure
        self.shutdowns.append(context)


class StubIdentityModules:
    calls: ClassVar[list[tuple[object, ...]]] = []

    @staticmethod
    def font_subset(
        target_os: str, seed: int | None = None, native: bool = False
    ) -> list[str]:
        StubIdentityModules.calls.append(("fonts", target_os, seed, native))
        return [f"font-{seed}"]

    @staticmethod
    def voice_subset(
        target_os: str, locale: str | None = None, seed: int | None = None
    ) -> list[dict[str, object]]:
        StubIdentityModules.calls.append(("voices", target_os, locale, seed))
        return [{"name": f"voice-{seed}", "lang": locale}]

    @staticmethod
    def handle_locales(locales: list[str], config: dict[str, object]) -> None:
        StubIdentityModules.calls.append(("locales", tuple(locales)))
        config["locale:all"] = ", ".join(locales)

    @staticmethod
    def sample_webgl(
        target_os: str,
        width: int,
        height: int,
        seed: int | None = None,
        cores: int | None = None,
    ) -> dict[str, object]:
        StubIdentityModules.calls.append(
            ("webgl", target_os, width, height, seed, cores)
        )
        return {"webGl:renderer": f"renderer-{seed}", "webGl2Enabled": True}


def install_identity_stub() -> mock._patch_dict:
    package = types.ModuleType("camoufox")
    fingerprints = types.ModuleType("camoufox.fingerprints")
    locales = types.ModuleType("camoufox.locales")
    webgl = types.ModuleType("camoufox.webgl")
    vars(fingerprints).update(
        _generate_random_font_subset=StubIdentityModules.font_subset,
        _generate_random_voice_subset=StubIdentityModules.voice_subset,
    )
    vars(locales).update(handle_locales=StubIdentityModules.handle_locales)
    vars(webgl).update(sample_webgl_for_screen=StubIdentityModules.sample_webgl)
    StubIdentityModules.calls.clear()
    return mock.patch.dict(
        sys.modules,
        {
            "camoufox": sys.modules.get("camoufox", package),
            "camoufox.fingerprints": fingerprints,
            "camoufox.locales": locales,
            "camoufox.webgl": webgl,
        },
    )


def make_browser_dir(root: Path) -> Path:
    browser_dir = root / "browser"
    for relative in camoufox_driver.EXECUTABLE_RELATIVE_PATHS.values():
        executable = browser_dir / relative
        executable.parent.mkdir(parents=True, exist_ok=True)
        executable.write_bytes(b"stub")
    (browser_dir / "version.json").write_text(
        json.dumps({"version": "158.0.1", "build": "beta.41"}), encoding="utf-8"
    )
    return browser_dir


VALID_IDENTITY: dict[str, object] = {
    "version": 3,
    "created_at": "2026-01-01T00:00:00+00:00",
    "os": "macos",
    "fingerprint": {"navigator": {"userAgent": "seeded-agent"}},
    "config": {"audio:seed": 11},
}


def seed_identity(root: Path) -> Path:

    identity_path = root / "state" / "identity.json"
    identity_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    identity_path.parent.chmod(0o700)
    identity_path.write_text(json.dumps(VALID_IDENTITY), encoding="utf-8")
    identity_path.chmod(0o600)
    return identity_path


class CamoufoxLifecycleTests(unittest.IsolatedAsyncioTestCase):
    def config(self, root: Path) -> CamoufoxDriverConfig:
        seed_identity(root)
        return CamoufoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=make_browser_dir(root),
            identity_path=root / "state" / "identity.json",
            profile_authority_path=root / "runtime" / "profile-authority.json",
        )

    def driver(self, root: Path, transport: FakeTransport) -> CamoufoxDriver:
        return CamoufoxDriver(self.config(root), transport=transport)

    def unseeded_driver(self, root: Path, transport: FakeTransport) -> CamoufoxDriver:

        return CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=make_browser_dir(root),
                identity_path=root / "state" / "identity.json",
                profile_authority_path=root / "runtime" / "profile-authority.json",
            ),
            transport=transport,
        )

    def test_launch_configuration_lists_enabled_addons_in_order_and_headless_mode(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            addon_paths = []
            for name, manifest in (
                (
                    "ubo",
                    {
                        "version": "1.75.0",
                        "browser_specific_settings": {"gecko": {"id": "ubo@test"}},
                    },
                ),
                (
                    "com",
                    {"version": "1.1.5", "applications": {"gecko": {"id": "com@test"}}},
                ),
            ):
                addon = root / name
                addon.mkdir()
                (addon / "manifest.json").write_text(json.dumps(manifest), "utf-8")
                addon_paths.append(addon)
            seed_identity(root)
            config = dataclasses.replace(
                self.config(root), addon_paths=tuple(addon_paths)
            )

            enabled = CamoufoxDriver(config).launch_configuration()
            disabled = CamoufoxDriver(
                dataclasses.replace(config, disable_addons=True)
            ).launch_configuration()

        assert enabled is not None and disabled is not None
        self.assertEqual(("ubo@test@1.75.0", "com@test@1.1.5"), enabled.addons)
        self.assertIs(BrowserMode.HEADLESS, enabled.browser_mode)
        self.assertEqual((), disabled.addons)

    async def test_official_transport_uses_the_persistent_headless_safety_options(
        self,
    ) -> None:
        captured: dict[str, object] = {}
        option_call: dict[str, object] = {}
        context = FakeContext()

        class StubAsyncCamoufox:
            def __init__(self, **kwargs: object) -> None:
                captured.update(kwargs)

            async def __aenter__(self) -> FakeContext:
                return context

            async def __aexit__(self, *args: object) -> None:
                captured["closed"] = True

        def stub_launch_options(**kwargs: object) -> dict[str, object]:
            option_call.update(kwargs)
            return {**kwargs, "env": {}}

        class StubDefaultAddons(Enum):
            UBO = "ubo"

        package = types.ModuleType("camoufox")
        async_api = types.ModuleType("camoufox.async_api")
        utils = types.ModuleType("camoufox.utils")
        vars(async_api).update(AsyncCamoufox=StubAsyncCamoufox)
        vars(utils).update(launch_options=stub_launch_options)
        vars(package).update(
            DefaultAddons=StubDefaultAddons, async_api=async_api, utils=utils
        )
        launch = CamoufoxLaunch(
            executable_path="/runtime/camoufox",
            user_data_dir=Path("/runtime/profile"),
            identity=VALID_IDENTITY,
            firefox_version=158,
            addon_paths=(Path("/nix/store/ubo"), Path("/nix/store/consent")),
        )
        with (
            mock.patch.dict(
                sys.modules,
                {
                    "camoufox": package,
                    "camoufox.async_api": async_api,
                    "camoufox.utils": utils,
                },
            ),
            install_identity_stub(),
            mock.patch.object(camoufox_driver, "verify_pinned_distributions"),
        ):
            transport = camoufox_driver.AsyncCamoufoxTransport()
            launched = await transport.launch(launch)
            await transport.shutdown(launched)

        self.assertIs(context, launched)
        self.assertIs(True, captured["persistent_context"])
        from_options = captured["from_options"]
        assert isinstance(from_options, dict)
        expected_options = dict(option_call)
        expected_options["executable_path"] = "/runtime/camoufox"
        expected_options["env"] = {"MOZ_DISABLE_SAFE_MODE_KEY": "1"}
        self.assertEqual(expected_options, from_options)
        self.assertIs(True, option_call["headless"])
        self.assertIs(False, option_call["main_world_eval"])
        self.assertIs(True, option_call["i_know_what_im_doing"])
        self.assertIs(False, option_call["ignore_https_errors"])
        self.assertEqual("/runtime/profile", option_call["user_data_dir"])
        self.assertEqual(Path("/runtime/camoufox"), option_call["executable_path"])
        self.assertEqual(158, option_call["ff_version"])
        self.assertEqual(
            ["/nix/store/ubo", "/nix/store/consent"], option_call["addons"]
        )
        self.assertIs(False, option_call["allow_addon_new_tab"])
        self.assertEqual([StubDefaultAddons.UBO], option_call["exclude_addons"])
        preferences = option_call["firefox_user_prefs"]
        assert isinstance(preferences, dict)
        self.assertIs(False, preferences["signon.rememberSignons"])
        self.assertIs(False, preferences["signon.autofillForms"])
        self.assertIs(False, preferences["browser.formfill.enable"])
        self.assertIs(False, preferences["extensions.formautofill.addresses.enabled"])
        self.assertIs(False, preferences["extensions.formautofill.creditCards.enabled"])
        self.assertIs(False, preferences["dom.webgpu.enabled"])
        self.assertIs(False, preferences["widget.macos.native-context-menus"])
        self.assertNotIn(
            "privacy.baselineFingerprintingProtection.overrides", preferences
        )
        self.assertNotIn("layout.css.devPixelsPerPx", preferences)
        self.assertNotIn(MEDIA_PLUGIN_UPDATES_PREF, preferences)
        self.assertIs(True, captured["closed"])

    async def test_official_transport_never_lets_a_held_key_start_safe_mode(
        self,
    ) -> None:
        camoufox_environment = {"CAMOU_CONFIG_1": "{}", "PATH": "/runtime/bin"}
        manager_calls: list[dict[str, object]] = []

        class StubAsyncCamoufox:
            def __init__(self, **kwargs: object) -> None:
                manager_calls.append(kwargs)

            async def __aenter__(self) -> FakeContext:
                return FakeContext()

            async def __aexit__(self, *args: object) -> None:
                pass

        def stub_launch_options(**kwargs: object) -> dict[str, object]:
            return {**kwargs, "env": dict(camoufox_environment)}

        package = types.ModuleType("camoufox")
        async_api = types.ModuleType("camoufox.async_api")
        utils = types.ModuleType("camoufox.utils")
        vars(async_api).update(AsyncCamoufox=StubAsyncCamoufox)
        vars(utils).update(launch_options=stub_launch_options)
        vars(package).update(async_api=async_api, utils=utils)
        persistent = CamoufoxLaunch(
            executable_path="/runtime/camoufox",
            user_data_dir=Path("/runtime/profile"),
            identity=VALID_IDENTITY,
        )
        with (
            mock.patch.dict(
                sys.modules,
                {
                    "camoufox": package,
                    "camoufox.async_api": async_api,
                    "camoufox.utils": utils,
                },
            ),
            install_identity_stub(),
            mock.patch.object(camoufox_driver, "verify_pinned_distributions"),
        ):
            await camoufox_driver.AsyncCamoufoxTransport().launch(persistent)
            await camoufox_driver.AsyncCamoufoxTransport().launch_browser(
                dataclasses.replace(persistent, user_data_dir=None)
            )

        self.assertEqual(2, len(manager_calls))
        for manager_call in manager_calls:
            from_options = manager_call["from_options"]
            assert isinstance(from_options, dict)
            self.assertEqual(
                {**camoufox_environment, "MOZ_DISABLE_SAFE_MODE_KEY": "1"},
                from_options["env"],
            )

    async def test_official_transport_excludes_all_addons_when_disabled(self) -> None:
        option_call: dict[str, object] = {}
        context = FakeContext()

        class StubAsyncCamoufox:
            def __init__(self, **kwargs: object) -> None:
                self.options = kwargs

            async def __aenter__(self) -> FakeContext:
                return context

            async def __aexit__(self, *args: object) -> None:
                pass

        def stub_launch_options(**kwargs: object) -> dict[str, object]:
            option_call.update(kwargs)
            return {**kwargs, "env": {}}

        class StubDefaultAddons(Enum):
            UBO = "ubo"

        package = types.ModuleType("camoufox")
        async_api = types.ModuleType("camoufox.async_api")
        utils = types.ModuleType("camoufox.utils")
        vars(async_api).update(AsyncCamoufox=StubAsyncCamoufox)
        vars(utils).update(launch_options=stub_launch_options)
        vars(package).update(
            DefaultAddons=StubDefaultAddons, async_api=async_api, utils=utils
        )
        launch = CamoufoxLaunch(
            executable_path="/runtime/camoufox",
            user_data_dir=Path("/runtime/profile"),
            identity=VALID_IDENTITY,
            addon_paths=(Path("/nix/store/ubo"), Path("/nix/store/consent")),
            disable_addons=True,
        )
        with (
            mock.patch.dict(
                sys.modules,
                {
                    "camoufox": package,
                    "camoufox.async_api": async_api,
                    "camoufox.utils": utils,
                },
            ),
            install_identity_stub(),
            mock.patch.object(camoufox_driver, "verify_pinned_distributions"),
        ):
            transport = camoufox_driver.AsyncCamoufoxTransport()
            launched = await transport.launch(launch)
            await transport.shutdown(launched)

        self.assertEqual([], option_call["addons"])
        self.assertEqual([StubDefaultAddons.UBO], option_call["exclude_addons"])

    async def test_official_transport_remaps_macos_executable_for_launch_options(
        self,
    ) -> None:
        option_call: dict[str, object] = {}
        manager_call: dict[str, object] = {}
        context = FakeContext()

        class StubAsyncCamoufox:
            def __init__(self, **kwargs: object) -> None:
                manager_call.update(kwargs)

            async def __aenter__(self) -> FakeContext:
                return context

            async def __aexit__(self, *args: object) -> None:
                pass

        def stub_launch_options(**kwargs: object) -> dict[str, object]:
            option_call.update(kwargs)
            return {**kwargs, "env": {}}

        package = types.ModuleType("camoufox")
        async_api = types.ModuleType("camoufox.async_api")
        utils = types.ModuleType("camoufox.utils")
        vars(async_api).update(AsyncCamoufox=StubAsyncCamoufox)
        vars(utils).update(launch_options=stub_launch_options)
        vars(package).update(async_api=async_api, utils=utils)
        executable = Path("/runtime/Camoufox.app/Contents/MacOS/camoufox")
        launch = CamoufoxLaunch(
            executable_path=str(executable),
            user_data_dir=Path("/runtime/profile"),
            identity=VALID_IDENTITY,
        )
        with (
            mock.patch.dict(
                sys.modules,
                {
                    "camoufox": package,
                    "camoufox.async_api": async_api,
                    "camoufox.utils": utils,
                },
            ),
            install_identity_stub(),
            mock.patch.object(camoufox_driver, "verify_pinned_distributions"),
            mock.patch.object(sys, "platform", "darwin"),
        ):
            await camoufox_driver.AsyncCamoufoxTransport().launch(launch)

        self.assertEqual(
            Path("/runtime/Camoufox.app/Contents/Resources/camoufox"),
            option_call["executable_path"],
        )
        from_options = manager_call["from_options"]
        assert isinstance(from_options, dict)
        self.assertEqual(str(executable), from_options["executable_path"])

    async def test_official_transport_quiets_media_plugins_and_proxies_when_asked(
        self,
    ) -> None:
        option_call: dict[str, object] = {}
        manager_call: dict[str, object] = {}

        class StubAsyncCamoufox:
            def __init__(self, **kwargs: object) -> None:
                manager_call.update(kwargs)

            async def __aenter__(self) -> FakeContext:
                return FakeContext()

            async def __aexit__(self, *args: object) -> None:
                pass

        def stub_launch_options(**kwargs: object) -> dict[str, object]:
            option_call.update(kwargs)
            return {**kwargs, "env": {}}

        package = types.ModuleType("camoufox")
        async_api = types.ModuleType("camoufox.async_api")
        utils = types.ModuleType("camoufox.utils")
        vars(async_api).update(AsyncCamoufox=StubAsyncCamoufox)
        vars(utils).update(launch_options=stub_launch_options)
        vars(package).update(async_api=async_api, utils=utils)
        launch = CamoufoxLaunch(
            executable_path="/runtime/camoufox",
            user_data_dir=Path("/runtime/profile"),
            identity=VALID_IDENTITY,
            proxy=CamoufoxProxy("http://127.0.0.1:4100", ("127.0.0.1", ".invalid")),
            update_media_plugins=False,
        )
        with (
            mock.patch.dict(
                sys.modules,
                {
                    "camoufox": package,
                    "camoufox.async_api": async_api,
                    "camoufox.utils": utils,
                },
            ),
            install_identity_stub(),
            mock.patch.object(camoufox_driver, "verify_pinned_distributions"),
        ):
            await camoufox_driver.AsyncCamoufoxTransport().launch(launch)

        from_options = manager_call["from_options"]
        assert isinstance(from_options, dict)
        self.assertEqual(
            {"server": "http://127.0.0.1:4100", "bypass": "127.0.0.1,.invalid"},
            from_options["proxy"],
        )
        self.assertNotIn("proxy", option_call)
        preferences = option_call["firefox_user_prefs"]
        assert isinstance(preferences, dict)
        self.assertIs(False, preferences[MEDIA_PLUGIN_UPDATES_PREF])

    async def test_start_launches_one_headless_persistent_context(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            initial = FakePage()
            transport.initial_pages = (initial,)

            await driver.start()

            self.assertEqual(1, len(transport.launches))
            launch = transport.launches[0]
            self.assertTrue(Path(launch.executable_path).is_file())
            self.assertEqual(root / "profile", launch.user_data_dir)
            self.assertEqual(
                {
                    "version",
                    "created_at",
                    "os",
                    "fingerprint",
                    "config",
                },
                set(launch.identity),
            )
            self.assertIsNotNone(transport.context)
            self.assertNotIn(("close",), initial.calls)

            tab = await driver.create_tab()

            self.assertEqual("tab-1", tab.tab_id)
            self.assertNotIn(("new_page",), transport.launched.calls)
            self.assertNotIn(("close",), initial.calls)

    async def test_start_uses_packaged_browser_version_and_addon(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            addon_paths = (root / "ubo", root / "consent")
            for addon_path in addon_paths:
                addon_path.mkdir()
            transport = FakeTransport()
            config = dataclasses.replace(self.config(root), addon_paths=addon_paths)
            driver = CamoufoxDriver(config, transport=transport)

            await driver.start()

            self.assertEqual(1, len(transport.launches))
            self.assertEqual(158, transport.launches[0].firefox_version)
            self.assertEqual(addon_paths, transport.launches[0].addon_paths)

    async def test_start_carries_addon_disable_setting_to_launch(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            addon_paths = (root / "ubo", root / "consent")
            transport = FakeTransport()
            config = dataclasses.replace(
                self.config(root),
                addon_paths=addon_paths,
                disable_addons=True,
            )
            driver = CamoufoxDriver(config, transport=transport)

            await driver.start()

            self.assertEqual(1, len(transport.launches))
            self.assertEqual(addon_paths, transport.launches[0].addon_paths)
            self.assertIs(True, transport.launches[0].disable_addons)

    async def test_start_carries_the_test_network_settings_to_launch(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            proxy = CamoufoxProxy("http://127.0.0.1:4100")
            driver = CamoufoxDriver(
                dataclasses.replace(
                    self.config(root), proxy=proxy, update_media_plugins=False
                ),
                transport=transport,
            )

            await driver.start()

            self.assertEqual(proxy, transport.launches[0].proxy)
            self.assertIs(False, transport.launches[0].update_media_plugins)

    async def test_start_rejects_a_browser_build_outside_the_pin(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            browser_dir = make_browser_dir(root)
            (browser_dir / "version.json").write_text(
                json.dumps({"version": "156.0.1", "build": "beta.35"}),
                encoding="utf-8",
            )
            driver = CamoufoxDriver(
                CamoufoxDriverConfig(
                    profile_dir=root / "profile",
                    browser_dir=browser_dir,
                    identity_path=seed_identity(root),
                    profile_authority_path=root / "runtime" / "profile-authority.json",
                ),
                transport=transport,
            )

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertIn("156.0.1-beta.35", caught.exception.detail)
            self.assertIn(PINNED_BROWSER_BUILD, caught.exception.detail)
            self.assertEqual([], transport.launches)

    async def test_start_rejects_a_missing_browser_build_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            browser_dir = make_browser_dir(root)
            (browser_dir / "version.json").unlink()
            driver = CamoufoxDriver(
                CamoufoxDriverConfig(
                    profile_dir=root / "profile",
                    browser_dir=browser_dir,
                    identity_path=seed_identity(root),
                    profile_authority_path=root / "runtime" / "profile-authority.json",
                ),
                transport=transport,
            )

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertEqual([], transport.launches)

    def test_camoufox_cache_root_resolves_its_active_browser_directory(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cache = root / "camoufox"
            active = cache / "browsers" / "official" / "pinned"
            for relative in camoufox_driver.EXECUTABLE_RELATIVE_PATHS.values():
                executable = active / relative
                executable.parent.mkdir(parents=True, exist_ok=True)
                executable.write_bytes(b"stub")
            (active / "version.json").write_text(
                json.dumps({"version": "158.0.1", "build": "beta.41"}),
                encoding="utf-8",
            )
            cache.mkdir(parents=True, exist_ok=True)
            (cache / "config.json").write_text(
                json.dumps({"active_version": "browsers/official/pinned"}),
                encoding="utf-8",
            )

            self.assertEqual(
                PINNED_BROWSER_BUILD, camoufox_driver.read_browser_build(cache)
            )
            self.assertTrue(Path(camoufox_driver.executable_path(cache)).is_file())

    def test_legacy_build_manifests_are_accepted_as_upstream_writes_them(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            browser_dir = root / "browser"
            browser_dir.mkdir()
            (browser_dir / "version.json").write_text(
                json.dumps({"version": "158.0.1", "release": "beta.41"}),
                encoding="utf-8",
            )
            self.assertEqual(
                PINNED_BROWSER_BUILD, camoufox_driver.read_browser_build(browser_dir)
            )

    def test_pinned_distributions_fail_closed_on_mismatch_or_absence(self) -> None:
        def mismatched(name: str) -> str:
            return {"camoufox": "0.5.5", "playwright": "1.62.0"}[name]

        with (
            mock.patch.object(importlib.metadata, "version", side_effect=mismatched),
            self.assertRaises(camoufox_driver.ProtocolError) as caught,
        ):
            camoufox_driver.verify_pinned_distributions()
        self.assertEqual(BROWSER_CRASHED, caught.exception.code)
        self.assertIn(f"camoufox=={PINNED_CAMOUFOX_VERSION}", caught.exception.detail)

        def absent(name: str) -> str:
            raise importlib.metadata.PackageNotFoundError(name)

        with (
            mock.patch.object(importlib.metadata, "version", side_effect=absent),
            self.assertRaises(camoufox_driver.ProtocolError) as caught,
        ):
            camoufox_driver.verify_pinned_distributions()
        self.assertIn("camoufox", caught.exception.detail)

    def test_pinned_distributions_accept_the_tested_set(self) -> None:
        with mock.patch.object(
            importlib.metadata,
            "version",
            side_effect=lambda name: {
                "camoufox": PINNED_CAMOUFOX_VERSION,
                "playwright": PINNED_PLAYWRIGHT_VERSION,
            }[name],
        ):
            camoufox_driver.verify_pinned_distributions()

    def test_project_extra_matches_the_driver_pins(self) -> None:
        repository = Path(__file__).parents[1]
        project = tomllib.loads((repository / "pyproject.toml").read_text())
        self.assertEqual(
            {
                f"camoufox=={PINNED_CAMOUFOX_VERSION}",
                f"playwright=={PINNED_PLAYWRIGHT_VERSION}",
            },
            set(project["project"]["optional-dependencies"]["camoufox"]),
        )

    async def test_missing_identity_fails_closed_without_launching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.unseeded_driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertEqual([], transport.launches)

    def test_missing_identity_dependency_returns_a_stable_setup_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            identity_path = Path(directory) / "state" / "identity.json"
            with (
                mock.patch.dict(
                    sys.modules,
                    {"camoufox.fingerprints": None},
                ),
                self.assertRaises(camoufox_driver.ProtocolError) as caught,
            ):
                camoufox_driver.create_or_load_identity(identity_path)

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertIn("camoufox extra", caught.exception.detail)

    async def test_profile_authority_rejects_a_second_driver_until_clean_stop(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = dataclasses.replace(
                self.config(root),
                profile_authority_path=root / "runtime" / "profile-authority.json",
            )
            first_transport = FakeTransport()
            second_transport = FakeTransport()
            first = CamoufoxDriver(config, transport=first_transport)
            second = CamoufoxDriver(config, transport=second_transport)

            await first.start()
            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await second.start()

            self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            self.assertEqual([], second_transport.launches)

            await first.stop()
            await second.start()

            self.assertEqual(1, len(second_transport.launches))
            await second.stop()

    def test_native_profile_lock_is_never_adopted_and_stale_file_restarts(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            profile_dir = root / "profile"
            profile_dir.mkdir(mode=0o700)
            parent_lock = profile_dir / ".parentlock"
            holder = subprocess.Popen(
                [
                    sys.executable,
                    "-c",
                    (
                        "import fcntl, os, sys; "
                        "fd=os.open(sys.argv[1], os.O_RDWR|os.O_CREAT, 0o600); "
                        "fcntl.lockf(fd, fcntl.LOCK_EX); "
                        "print('ready', flush=True); sys.stdin.read()"
                    ),
                    str(parent_lock),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            assert holder.stdout is not None
            self.assertEqual("ready\n", holder.stdout.readline())
            transport = FakeTransport()
            driver = self.driver(root, transport)
            try:
                with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                    asyncio.run(driver.start())
                self.assertEqual(PROFILE_IN_USE, caught.exception.code)
                self.assertEqual([], transport.launches)
                self.assertIsNone(holder.poll())
            finally:
                assert holder.stdin is not None
                holder.stdin.close()
                holder.wait(5)
                holder.stdout.close()

            asyncio.run(driver.start())
            self.assertEqual(1, len(transport.launches))
            self.assertTrue(parent_lock.is_file())
            asyncio.run(driver.stop())

    async def test_launch_race_with_a_foreign_native_lock_returns_profile_in_use(
        self,
    ) -> None:
        def hold_lock(path: Path) -> subprocess.Popen[str]:
            holder = subprocess.Popen(
                [
                    sys.executable,
                    "-c",
                    (
                        "import fcntl, os, sys; "
                        "fd=os.open(sys.argv[1], os.O_RDWR|os.O_CREAT, 0o600); "
                        "fcntl.lockf(fd, fcntl.LOCK_EX); "
                        "print('ready', flush=True); sys.stdin.read()"
                    ),
                    str(path),
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            assert holder.stdout is not None
            if holder.stdout.readline() != "ready\n":
                raise RuntimeError("lock holder did not start")
            return holder

        class RacingTransport(FakeTransport):
            holder: subprocess.Popen[str] | None = None

            async def launch(self, launch: CamoufoxLaunch) -> FakeContext:
                assert launch.user_data_dir is not None
                self.holder = await asyncio.to_thread(
                    hold_lock, launch.user_data_dir / ".parentlock"
                )
                raise RuntimeError("browser lost the profile lock race")

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = RacingTransport()
            driver = self.driver(root, transport)
            try:
                with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                    await driver.start()
                self.assertEqual(PROFILE_IN_USE, caught.exception.code)
            finally:
                holder = transport.holder
                if holder is not None:
                    assert holder.stdin is not None
                    assert holder.stdout is not None
                    holder.stdin.close()
                    holder.wait(5)
                    holder.stdout.close()

    async def test_identity_is_generated_once_and_reused_across_restarts(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            transport = FakeTransport()
            driver = self.unseeded_driver(root, transport)
            identity_path = root / "state" / "identity.json"

            camoufox_driver.create_or_load_identity(identity_path)
            await driver.start()
            first_launch = transport.launches[0]
            self.assertTrue(identity_path.is_file())
            self.assertEqual(0o600 & 0o777, identity_path.stat().st_mode & 0o777)
            stored = json.loads(identity_path.read_text(encoding="utf-8"))
            self.assertEqual(3, stored["version"])
            self.assertEqual("macos", stored["os"])
            self.assertEqual(
                1,
                sum(call[0] == "fonts" for call in StubIdentityModules.calls),
            )
            self.assertEqual(stored, dict(first_launch.identity))
            first_identity = identity_path.read_bytes()

            await driver.stop()
            await driver.start()

            self.assertEqual(2, len(transport.launches))
            self.assertEqual(first_launch, transport.launches[1])
            self.assertEqual(
                first_identity,
                identity_path.read_bytes(),
                "identity must not regenerate",
            )

    def test_new_identity_is_atomically_installed_from_a_mode_0600_file(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            identity_path = root / "state" / "identity.json"
            real_link = os.link
            staged_files: list[Path] = []

            def observe_install(
                source: os.PathLike[str], target: os.PathLike[str]
            ) -> None:
                staged = Path(source)
                staged_files.append(staged)
                self.assertEqual(identity_path, Path(target))
                self.assertEqual(0o600, staged.stat().st_mode & 0o777)
                self.assertEqual(
                    3, json.loads(staged.read_text(encoding="utf-8"))["version"]
                )
                real_link(source, target)

            with mock.patch.object(os, "link", side_effect=observe_install):
                camoufox_driver.create_or_load_identity(identity_path)

            self.assertEqual(1, len(staged_files))
            self.assertFalse(staged_files[0].exists())
            self.assertEqual(0o600, identity_path.stat().st_mode & 0o777)

    def test_identity_install_failure_leaves_no_torn_record(self) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            identity_path = root / "state" / "identity.json"

            with (
                mock.patch.object(
                    os, "link", side_effect=OSError("filesystem unavailable")
                ),
                self.assertRaises(camoufox_driver.ProtocolError) as caught,
            ):
                camoufox_driver.create_or_load_identity(identity_path)

            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertNotIn("filesystem", caught.exception.detail)
            self.assertFalse(identity_path.exists())
            self.assertEqual(
                [], list(identity_path.parent.glob(".identity.json.*.tmp"))
            )

    def test_identity_creation_does_not_replace_a_concurrent_valid_identity(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            identity_path = root / "state" / "identity.json"
            concurrent_identity = dict(VALID_IDENTITY)
            concurrent_identity["created_at"] = "2026-02-01T00:00:00+00:00"

            def install_concurrently(
                source: os.PathLike[str], target: os.PathLike[str]
            ) -> None:
                del source
                Path(target).write_text(
                    json.dumps(concurrent_identity), encoding="utf-8"
                )
                Path(target).chmod(0o600)
                raise FileExistsError(target)

            with mock.patch.object(os, "link", side_effect=install_concurrently):
                installed = camoufox_driver.create_or_load_identity(identity_path)

            self.assertEqual(concurrent_identity, installed)
            self.assertEqual(
                concurrent_identity,
                json.loads(identity_path.read_text(encoding="utf-8")),
            )

    async def test_stored_identity_converts_to_pinned_launch_kwargs(self) -> None:
        identity = {
            "version": 3,
            "created_at": "2026-01-01T00:00:00+00:00",
            "os": "macos",
            "fingerprint": {"navigator": {"userAgent": "stub-agent"}},
            "config": {"audio:seed": 7},
        }
        kwargs = camoufox_driver._identity_launch_kwargs(identity)

        self.assertEqual(
            {"navigator": {"userAgent": "stub-agent"}}, kwargs["fingerprint"]
        )
        self.assertEqual("macos", kwargs["os"])
        self.assertEqual({"audio:seed": 7}, kwargs["config"])

    async def test_corrupt_identity_fails_closed_without_launching(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            identity_path = root / "state" / "identity.json"
            identity_path.parent.mkdir(parents=True)
            identity_path.write_text("{not json", encoding="utf-8")
            driver = self.unseeded_driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertIn("identity", caught.exception.detail)
            self.assertEqual([], transport.launches)

    async def test_structurally_invalid_identity_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            identity_path = root / "state" / "identity.json"
            identity_path.parent.mkdir(parents=True)
            identity_path.write_text(
                json.dumps({"version": 99, "os": "macos"}), encoding="utf-8"
            )
            driver = self.unseeded_driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()
            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertEqual([], transport.launches)

    def previous_identity(self, version: int) -> dict[str, object]:
        return {
            "version": version,
            "created_at": "2025-01-01T00:00:00+00:00",
            "os": "macos",
            "fingerprint": {"navigator": {"userAgent": f"previous-v{version}"}},
            "config": {"audio:seed": 5, "canvas:seed": 6},
        }

    def write_previous_identity(self, root: Path, version: int) -> Path:
        identity_path = root / "state" / "identity.json"
        identity_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        identity_path.parent.chmod(0o700)
        identity_path.write_text(
            json.dumps(self.previous_identity(version)), encoding="utf-8"
        )
        identity_path.chmod(0o600)
        return identity_path

    async def test_start_upgrades_a_previous_identity_version_in_place(self) -> None:
        for version in (1, 2):
            with (
                self.subTest(version=version),
                tempfile.TemporaryDirectory() as directory,
                install_identity_stub(),
            ):
                root = Path(directory)
                transport = FakeTransport()
                identity_path = self.write_previous_identity(root, version)
                previous_bytes = identity_path.read_bytes()
                driver = self.unseeded_driver(root, transport)

                await driver.start()

                upgraded = json.loads(identity_path.read_text(encoding="utf-8"))
                self.assertEqual(camoufox_driver.IDENTITY_VERSION, upgraded["version"])
                self.assertEqual(upgraded, dict(transport.launches[0].identity))
                self.assertEqual(0o600, identity_path.stat().st_mode & 0o777)
                backup = identity_path.with_name(f"identity.json.v{version}.bak")
                self.assertEqual(previous_bytes, backup.read_bytes())
                self.assertEqual(0o600, backup.stat().st_mode & 0o777)
                self.assertEqual(
                    [], list(identity_path.parent.glob(".identity.json.*.tmp"))
                )

                upgraded_bytes = identity_path.read_bytes()
                await driver.stop()
                await driver.start()

                self.assertEqual(upgraded_bytes, identity_path.read_bytes())
                self.assertEqual(
                    1,
                    sum(call[0] == "fonts" for call in StubIdentityModules.calls),
                )

    def test_setup_upgrades_a_previous_identity_version_in_place(self) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            identity_path = self.write_previous_identity(root, 1)

            installed = camoufox_driver.create_or_load_identity(identity_path)

            self.assertEqual(camoufox_driver.IDENTITY_VERSION, installed["version"])
            self.assertEqual(
                installed, json.loads(identity_path.read_text(encoding="utf-8"))
            )
            self.assertTrue(identity_path.with_name("identity.json.v1.bak").is_file())

    async def test_failed_upgrade_keeps_the_previous_identity_and_fails_closed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory, install_identity_stub():
            root = Path(directory)
            transport = FakeTransport()
            identity_path = self.write_previous_identity(root, 2)
            previous_bytes = identity_path.read_bytes()
            driver = self.unseeded_driver(root, transport)

            with (
                mock.patch.object(os, "replace", side_effect=OSError("disk full")),
                self.assertRaises(camoufox_driver.ProtocolError) as caught,
            ):
                await driver.start()

            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertNotIn("disk full", caught.exception.detail)
            self.assertEqual(previous_bytes, identity_path.read_bytes())
            self.assertEqual([], transport.launches)
            self.assertEqual(
                [], list(identity_path.parent.glob(".identity.json.*.tmp"))
            )

    async def test_identity_from_a_newer_version_fails_closed_untouched(self) -> None:
        for version in (0, camoufox_driver.IDENTITY_VERSION + 1, True, "3"):
            with (
                self.subTest(version=version),
                tempfile.TemporaryDirectory() as directory,
                install_identity_stub(),
            ):
                root = Path(directory)
                transport = FakeTransport()
                identity_path = self.write_previous_identity(root, 1)
                identity_path.write_text(
                    json.dumps({**VALID_IDENTITY, "version": version}),
                    encoding="utf-8",
                )
                before = identity_path.read_bytes()
                driver = self.unseeded_driver(root, transport)

                with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                    await driver.start()

                self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
                self.assertEqual(before, identity_path.read_bytes())
                self.assertEqual([], list(identity_path.parent.glob("*.bak")))
                self.assertEqual([], transport.launches)

    async def test_identity_rejects_a_non_mapping_fingerprint(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            identity_path = root / "state" / "identity.json"
            identity_path.parent.mkdir(parents=True)
            invalid = dict(VALID_IDENTITY)
            invalid["fingerprint"] = "not-a-fingerprint"
            identity_path.write_text(json.dumps(invalid), encoding="utf-8")
            driver = self.unseeded_driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(IDENTITY_INCOMPATIBLE, caught.exception.code)
            self.assertEqual([], transport.launches)

    async def test_stop_shuts_the_transport_down_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            await driver.start()
            await driver.stop()
            await driver.stop()

            self.assertEqual([transport.context], transport.shutdowns)

    async def test_stop_failure_maps_to_a_stable_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            transport.shutdown_failure = RuntimeError("pipe closed unexpectedly 42")
            driver = self.driver(root, transport)
            await driver.start()

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.stop()

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertNotIn("42", caught.exception.detail)
            self.assertNotIn("pipe", caught.exception.detail)

    async def test_launch_failure_maps_to_a_stable_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            transport.launch_failure = RuntimeError("camoufox exited during startup")
            driver = self.driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.start()

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertNotIn("exited", caught.exception.detail)

    async def test_failed_start_leaves_no_live_context(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            kept_initial = FakePage()
            broken_extra = FakePage()
            broken_extra.close_failure = RuntimeError("close failed")
            transport.initial_pages = (kept_initial, broken_extra)
            driver = self.driver(root, transport)

            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.start()

            self.assertEqual([transport.context], transport.shutdowns)

    async def test_recover_ignores_failed_context_shutdown_and_relaunches(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            await driver.start()
            transport.shutdown_failure = RuntimeError("failed context transport")

            await driver.recover()

            self.assertEqual(2, len(transport.launches))
            replacement = await driver.create_tab()
            self.assertEqual("tab-1", replacement.tab_id)

    async def test_recover_replaces_the_context_on_the_same_profile(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            await driver.start()
            first_context = transport.context
            identity_before = (root / "state" / "identity.json").read_bytes()

            await driver.recover()

            self.assertIn(first_context, transport.shutdowns)
            self.assertEqual(2, len(transport.launches))
            self.assertEqual(
                transport.launches[0].user_data_dir,
                transport.launches[1].user_data_dir,
            )
            self.assertEqual(transport.launches[0], transport.launches[1])
            self.assertEqual(
                identity_before,
                (root / "state" / "identity.json").read_bytes(),
            )


class CamoufoxNavigationAndTabTests(unittest.IsolatedAsyncioTestCase):
    def driver(self, root: Path, transport: FakeTransport) -> CamoufoxDriver:
        seed_identity(root)
        return CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=make_browser_dir(root),
                identity_path=root / "state" / "identity.json",
                profile_authority_path=root / "runtime" / "profile-authority.json",
            ),
            transport=transport,
        )

    async def started_driver(
        self, root: Path, transport: FakeTransport
    ) -> CamoufoxDriver:
        driver = self.driver(root, transport)
        await driver.start()
        return driver

    async def test_create_tab_creates_a_blank_page_and_reports_it(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)

            tab = await driver.create_tab()

            assert transport.context is not None
            self.assertIn(("new_page",), transport.context.calls)
            self.assertEqual("tab-1", tab.tab_id)
            self.assertEqual("about:blank", tab.url)
            self.assertEqual("", tab.title)
            self.assertEqual(1, len(transport.context.pages))
            self.assertEqual("about:blank", await driver.get_url("tab-1"))

    async def test_create_tab_with_a_url_navigates_before_reporting(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)

            tab = await driver.create_tab("https://example.test/start")

            page = transport.launched.page_list[-1]
            self.assertEqual(
                [("goto", "https://example.test/start", "domcontentloaded")],
                [call for call in page.calls if call[0] == "goto"],
            )
            self.assertEqual("https://example.test/start", tab.url)

    async def test_create_tab_failure_maps_to_a_stable_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)
            assert transport.context is not None

            async def failing_new_page() -> FakePage:
                raise RuntimeError("target closed")

            transport.context.new_page = failing_new_page

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.create_tab()

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertNotIn("target closed", caught.exception.detail)

    async def test_navigate_history_and_reload_pass_the_load_state_through(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)
            tab = await driver.create_tab()

            navigated = await driver.navigate(
                tab.tab_id,
                "https://example.test/next",
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
            back = await driver.traverse_history(
                tab.tab_id,
                HistoryDirection.BACK,
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
            forward = await driver.traverse_history(
                tab.tab_id,
                HistoryDirection.FORWARD,
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
            reloaded = await driver.reload(
                tab.tab_id, wait_until=LoadState.DOM_CONTENT_LOADED
            )

            page = transport.launched.page_list[-1]
            self.assertEqual(
                [
                    ("goto", "https://example.test/next", "domcontentloaded"),
                    ("go_back", "domcontentloaded"),
                    ("go_forward", "domcontentloaded"),
                    ("reload", "domcontentloaded"),
                ],
                [
                    call
                    for call in page.calls
                    if call[0] in {"goto", "go_back", "go_forward", "reload"}
                ],
            )
            for result in (navigated, back, forward, reloaded):
                self.assertEqual("tab-1", result.tab_id)

    async def test_navigation_failure_maps_to_a_stable_error(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)
            tab = await driver.create_tab()
            page = transport.launched.page_list[-1]
            page.goto_failure = RuntimeError(
                "Navigation failed: juggler pipe closed unexpectedly"
            )

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.navigate(
                    tab.tab_id,
                    "https://example.test/broken",
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )

            self.assertEqual(BROWSER_CRASHED, caught.exception.code)
            self.assertNotIn("juggler", caught.exception.detail)
            self.assertNotIn("Navigation failed", caught.exception.detail)

    async def test_unknown_tab_ids_raise_not_found(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)

            for call in (
                driver.get_url("tab-9"),
                driver.get_title("tab-9"),
                driver.navigate(
                    "tab-9",
                    "https://example.test/",
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                ),
                driver.close_tab("tab-9"),
            ):
                with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                    await call
                self.assertEqual("not_found", caught.exception.code)

    async def test_close_tab_closes_and_forgets_the_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)
            tab = await driver.create_tab()
            page = transport.launched.page_list[-1]

            await driver.close_tab(tab.tab_id)

            self.assertIn(("close",), page.calls)
            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.get_url(tab.tab_id)
            self.assertEqual("not_found", caught.exception.code)

    async def test_get_url_and_title_read_the_live_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport)
            tab = await driver.create_tab()
            page = transport.launched.page_list[-1]
            page.url = "https://example.test/live"
            page.title_value = "Live title"

            self.assertEqual(
                "https://example.test/live", await driver.get_url(tab.tab_id)
            )
            self.assertEqual("Live title", await driver.get_title(tab.tab_id))


class CamoufoxPageEventTests(unittest.IsolatedAsyncioTestCase):
    def driver(self, root: Path, transport: FakeTransport) -> CamoufoxDriver:
        seed_identity(root)
        return CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=make_browser_dir(root),
                identity_path=root / "state" / "identity.json",
                profile_authority_path=root / "runtime" / "profile-authority.json",
            ),
            transport=transport,
        )

    async def started_driver(
        self,
        root: Path,
        transport: FakeTransport,
        events: list[DriverPageOpened],
    ) -> CamoufoxDriver:
        driver = self.driver(root, transport)

        async def record(event: DriverPageOpened) -> None:
            events.append(event)

        driver.set_page_opened_handler(record)
        await driver.start()
        return driver

    async def wait_for_driver_events(self, driver: CamoufoxDriver) -> None:
        tasks = tuple(driver._event_tasks)
        if tasks:
            await asyncio.gather(*tasks)

    async def test_start_registers_the_context_page_listener(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)

            await driver.start()

            assert transport.context is not None
            self.assertIn(("on", "page"), transport.context.calls)

    async def test_top_level_document_changes_emit_only_for_the_page_tab(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[str] = []
            driver = self.driver(root, transport)
            driver.set_document_changed_handler(events.append)
            await driver.start()
            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)

            page.emit("framenavigated", FakeFrame())
            page.emit("framenavigated", FakeFrame(FakeFrame()))

            self.assertEqual([tab.tab_id], events)

    async def test_main_frame_navigations_report_the_tab_and_url(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[tuple[str, str]] = []
            driver = self.driver(root, transport)
            driver.set_navigation_handler(
                lambda tab_id, url: events.append((tab_id, url))
            )
            await driver.start()
            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)

            page.emit("framenavigated", FakeFrame())
            page.emit("framenavigated", FakeFrame(FakeFrame()))

            self.assertEqual([(tab.tab_id, FakeFrame().url)], events)

    async def test_every_tab_intercepts_file_choosers_and_keeps_one_unanswered(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            await driver.start()
            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)

            self.assertIn(("on", "filechooser"), page.calls)
            self.assertIs(False, driver.take_unanswered_file_chooser(tab.tab_id))
            page.emit("filechooser", object())
            page.emit("filechooser", object())

            self.assertIs(True, driver.take_unanswered_file_chooser(tab.tab_id))
            self.assertIs(False, driver.take_unanswered_file_chooser(tab.tab_id))

    async def test_create_tab_registers_the_requested_id(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.driver(root, FakeTransport())
            await driver.start()

            tab = await driver.create_tab(tab_id="tab-7")
            following = await driver.create_tab()

            self.assertEqual("tab-7", tab.tab_id)
            self.assertEqual("about:blank", await driver.get_url("tab-7"))
            self.assertEqual("tab-1", following.tab_id)

    async def test_create_tab_refuses_an_id_that_is_in_use(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.driver(root, FakeTransport())
            await driver.start()
            tab = await driver.create_tab()

            with self.assertRaises(camoufox_driver.ProtocolError) as raised:
                await driver.create_tab(tab_id=tab.tab_id)

            self.assertEqual("browser_state_changed", raised.exception.code)

    async def test_tab_numbers_are_not_reused_after_recovery(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = self.driver(root, FakeTransport())
            await driver.start()
            first = await driver.create_tab()
            await driver.recover()

            second = await driver.create_tab()

            self.assertEqual(["tab-1", "tab-2"], [first.tab_id, second.tab_id])

    async def test_page_close_notifies_external_closure_only_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[str] = []
            driver = self.driver(root, transport)
            driver.set_page_closed_handler(events.append)
            await driver.start()
            requested = await driver.create_tab()
            await driver.close_tab(requested.tab_id)
            self.assertEqual([], events)

            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)
            await page.close()
            self.assertEqual([tab.tab_id], events)

    async def test_explicit_tab_creation_does_not_emit_an_openerless_event(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)

            tab = await driver.create_tab()

            self.assertEqual("tab-1", tab.tab_id)
            self.assertEqual([], events)
            self.assertEqual("about:blank", await driver.get_url("tab-1"))
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url("tab-2")

    async def test_cancelled_explicit_creation_closes_the_created_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            assert transport.context is not None
            context = transport.context
            started = asyncio.Event()
            release = asyncio.Event()
            created: list[FakePage] = []

            async def delayed_new_page() -> FakePage:
                page = FakePage("about:blank", "")
                created.append(page)
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                started.set()
                await release.wait()
                return page

            context.new_page = delayed_new_page
            creation = asyncio.create_task(driver.create_tab())
            await started.wait()
            creation.cancel()
            release.set()

            with self.assertRaises(asyncio.CancelledError):
                await creation
            await self.wait_for_driver_events(driver)
            self.assertTrue(created[0].closed)
            self.assertEqual([], events)
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url("tab-1")

    async def test_cancelled_page_creation_cancels_and_drains_new_page_task(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            assert transport.context is not None
            context = transport.context
            started = asyncio.Event()
            release = asyncio.Event()
            cancelled = asyncio.Event()
            new_page_task: asyncio.Task[FakePage] | None = None
            late_pages: list[FakePage] = []

            async def never_new_page() -> FakePage:
                nonlocal new_page_task
                task = asyncio.current_task()
                assert task is not None
                new_page_task = task
                started.set()
                try:
                    await release.wait()
                except asyncio.CancelledError:
                    page = FakePage("about:blank", "")
                    late_pages.append(page)
                    context.page_list.append(page)
                    assert context.page_handler is not None
                    asyncio.get_running_loop().call_soon(
                        context.page_handler,
                        page,
                    )
                    cancelled.set()
                    raise
                return FakePage("about:blank", "")

            context.new_page = never_new_page
            creation = asyncio.create_task(driver.create_tab())
            await asyncio.wait_for(started.wait(), timeout=0.1)
            creation.cancel()
            finished, _ = await asyncio.wait((creation,), timeout=0.1)
            if creation not in finished:
                release.set()
            with self.assertRaises(asyncio.CancelledError):
                await creation

            self.assertIn(creation, finished)
            self.assertTrue(cancelled.is_set())
            assert new_page_task is not None
            self.assertTrue(new_page_task.done())
            self.assertTrue(new_page_task.cancelled())
            await asyncio.sleep(0)
            self.assertEqual([], events)
            self.assertEqual({}, driver._pages)
            self.assertEqual([], driver._pending_created_pages)
            self.assertEqual(1, len(late_pages))
            self.assertTrue(late_pages[0].closed)

    async def test_cancelled_creation_does_not_register_a_page_closed_before_cleanup(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            assert transport.context is not None
            context = transport.context
            started = asyncio.Event()
            page = FakePage("https://closed.test/", "Closed")

            async def cancellation_resistant_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                started.set()
                try:
                    await asyncio.Event().wait()
                except asyncio.CancelledError:
                    page.closed = True
                    return page
                raise AssertionError("new_page returned without cancellation")

            context.new_page = cancellation_resistant_new_page
            creation = asyncio.create_task(driver.create_tab())
            await started.wait()
            creation.cancel()

            with self.assertRaises(asyncio.CancelledError):
                await creation
            await self.wait_for_driver_events(driver)

            self.assertEqual({}, driver._pages)
            self.assertEqual({}, driver._tab_ids)
            self.assertEqual([], events)

    async def test_cancelled_creation_after_stop_does_not_register_stale_page(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            closed: list[str] = []
            driver = await self.started_driver(root, transport, events)
            driver.set_page_closed_handler(closed.append)
            assert transport.context is not None
            context = transport.context
            started = asyncio.Event()
            release = asyncio.Event()
            page = FakePage("https://stale.test/", "Stale")

            async def cancellation_resistant_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                started.set()
                try:
                    await asyncio.Event().wait()
                except asyncio.CancelledError:
                    await release.wait()
                    return page
                raise AssertionError("new_page returned without cancellation")

            context.new_page = cancellation_resistant_new_page
            creation = asyncio.create_task(driver.create_tab())
            await started.wait()
            creation.cancel()
            self.assertFalse(creation.done())
            await driver.stop()
            await driver.start()
            assert transport.context is not None
            self.assertIsNot(context, transport.context)
            self.assertFalse(creation.done())
            self.assertFalse(page.closed)
            release.set()

            with self.assertRaises(asyncio.CancelledError):
                await creation
            self.assertEqual({}, driver._pages)
            self.assertEqual({}, driver._tab_ids)
            await self.wait_for_driver_events(driver)

            self.assertTrue(page.closed)
            self.assertEqual(
                [("close",)], [call for call in page.calls if call[0] == "close"]
            )
            self.assertEqual([], events)
            self.assertEqual([], closed)

            replacement = await driver.create_tab()
            self.assertEqual("tab-1", replacement.tab_id)
            await driver.stop()

    async def test_cancelled_explicit_description_closes_the_created_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            assert transport.context is not None
            context = transport.context
            page = GatedTitlePage("about:blank", "")

            async def gated_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                return page

            context.new_page = gated_new_page
            creation = asyncio.create_task(driver.create_tab())
            await page.title_started.wait()
            creation.cancel()

            with self.assertRaises(asyncio.CancelledError):
                await creation
            await self.wait_for_driver_events(driver)
            self.assertTrue(page.closed)
            self.assertEqual([], events)
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url("tab-1")

    async def test_cancelled_explicit_creation_reports_when_cleanup_close_fails(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            closed: list[str] = []
            driver = await self.started_driver(root, transport, events)
            driver.set_page_closed_handler(closed.append)
            assert transport.context is not None
            context = transport.context
            page = GatedTitlePage("https://cancelled.test/", "Cancelled")
            page.close_failure = RuntimeError("close failed")

            async def gated_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                return page

            context.new_page = gated_new_page
            creation = asyncio.create_task(driver.create_tab())
            await page.title_started.wait()
            creation.cancel()
            page.title_release.set()

            with self.assertRaises(asyncio.CancelledError):
                await creation
            await self.wait_for_driver_events(driver)

            self.assertEqual(1, len(events))
            event = events[0]
            self.assertEqual("tab-1", event.tab.tab_id)
            self.assertEqual(5, len([call for call in page.calls if call[0] == "on"]))
            self.assertEqual([], driver._pending_created_pages)
            self.assertEqual(page.url, await driver.get_url(event.tab.tab_id))

            page.close_failure = None
            await page.close()
            self.assertEqual([event.tab.tab_id], closed)
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url(event.tab.tab_id)

    async def test_cancelled_explicit_creation_reports_after_close_timeout(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            closed: list[str] = []
            driver = await self.started_driver(root, transport, events)
            driver.set_page_closed_handler(closed.append)
            assert transport.context is not None
            context = transport.context
            page = PendingClosePage("https://cancelled.test/", "Cancelled")

            async def gated_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                return page

            context.new_page = gated_new_page
            creation = asyncio.create_task(driver.create_tab())
            await page.title_started.wait()
            creation.cancel()
            page.title_release.set()

            with mock.patch.object(
                camoufox_driver, "_CANCELLED_PAGE_CLOSE_TIMEOUT_SECONDS", 0.01
            ):
                with self.assertRaises(asyncio.CancelledError):
                    await asyncio.wait_for(creation, timeout=0.1)
                await asyncio.wait_for(page.close_started.wait(), timeout=0.1)
                await self.wait_for_driver_events(driver)

            await asyncio.wait_for(page.close_cancelled.wait(), timeout=0.1)
            self.assertFalse(page.closed)
            self.assertEqual(1, len(events))
            event = events[0]
            self.assertEqual("tab-1", event.tab.tab_id)
            self.assertEqual(5, len([call for call in page.calls if call[0] == "on"]))
            self.assertEqual([], driver._pending_created_pages)
            self.assertEqual(page.url, await driver.get_url(event.tab.tab_id))

            await page.close()
            self.assertEqual([event.tab.tab_id], closed)
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url(event.tab.tab_id)

            page.close_release.set()
            await asyncio.wait_for(page.first_close_finished.wait(), timeout=0.1)

    async def test_cancelled_cleanup_close_stays_owned_across_teardown(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            closed: list[str] = []
            driver = await self.started_driver(root, transport, events)
            driver.set_page_closed_handler(closed.append)
            assert transport.context is not None
            context = transport.context
            page = PendingClosePage("https://cancelled.test/", "Cancelled")

            async def gated_new_page() -> FakePage:
                context.page_list.append(page)
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(page))
                return page

            context.new_page = gated_new_page
            creation = asyncio.create_task(driver.create_tab())
            await page.title_started.wait()
            creation.cancel()
            page.title_release.set()

            with mock.patch.object(
                camoufox_driver, "_CANCELLED_PAGE_CLOSE_TIMEOUT_SECONDS", 0.01
            ):
                with self.assertRaises(asyncio.CancelledError):
                    await asyncio.wait_for(creation, timeout=0.1)
                await asyncio.wait_for(page.close_started.wait(), timeout=0.1)
                await self.wait_for_driver_events(driver)

            self.assertEqual(1, len(driver._cleanup_tasks))
            await driver.stop()
            self.assertEqual(1, len(driver._cleanup_tasks))

            await driver.start()
            replacement = await driver.create_tab()
            self.assertEqual("tab-2", replacement.tab_id)

            page.close_release.set()
            await asyncio.wait_for(page.first_close_finished.wait(), timeout=0.1)
            await asyncio.sleep(0)
            await asyncio.sleep(0)
            self.assertEqual([], closed)
            self.assertEqual(["tab-1"], [event.tab.tab_id for event in events])
            self.assertEqual(set(), driver._cleanup_tasks)
            self.assertEqual(
                replacement.url,
                await driver.get_url(replacement.tab_id),
            )
            await driver.stop()

    async def test_explicit_creation_registers_each_concurrent_page_once(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            assert transport.context is not None
            context = transport.context
            requested = FakePage("about:blank", "Requested")
            popup = FakePage("https://popup.test/", "Popup")

            async def concurrent_new_page() -> FakePage:
                context.page_list.extend((requested, popup))
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(requested))
                self.assertIsNone(context.page_handler(popup))
                self.assertIsNone(context.page_handler(popup))
                return requested

            context.new_page = concurrent_new_page
            created = await driver.create_tab()
            await asyncio.sleep(0)

            self.assertEqual("tab-1", created.tab_id)
            self.assertEqual(
                [("tab-2", "https://popup.test/")],
                [(event.tab.tab_id, event.tab.url) for event in events],
            )
            self.assertEqual("about:blank", await driver.get_url("tab-1"))
            self.assertEqual("https://popup.test/", await driver.get_url("tab-2"))

    async def test_failed_explicit_creation_reports_concurrent_pages_in_order(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            opener_tab = await driver.create_tab()
            assert transport.context is not None
            context = transport.context
            original_new_page = context.new_page
            opener = self._page_for(driver, opener_tab.tab_id)
            popup = FakePage("https://popup.test/", "Popup")
            popup.opener_page = opener
            openerless = FakePage("https://openerless.test/", "Openerless")

            async def failing_new_page() -> FakePage:
                context.page_list.extend((popup, openerless))
                assert context.page_handler is not None
                self.assertIsNone(context.page_handler(popup))
                self.assertIsNone(context.page_handler(openerless))
                raise RuntimeError("target closed")

            context.new_page = failing_new_page
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.create_tab()
            await asyncio.sleep(0)

            self.assertEqual(
                [
                    ("tab-2", "https://popup.test/", opener_tab.tab_id),
                    ("tab-3", "https://openerless.test/", None),
                ],
                [
                    (event.tab.tab_id, event.tab.url, event.opener_tab_id)
                    for event in events
                ],
            )

            context.new_page = original_new_page
            created = await driver.create_tab()
            self.assertEqual("tab-4", created.tab_id)
            self.assertEqual(2, len(events))

    async def test_a_pop_up_already_on_its_page_records_its_landing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(Path(directory), transport, events)

            await transport.launched.emit_page(LandedPage(POP_UP_URL, 203))
            await self.wait_for_driver_events(driver)

            [opened] = events
            self.assertEqual(
                (DriverPageLoad(POP_UP_URL, 203),),
                driver.take_page_loads(opened.tab.tab_id),
            )

    async def test_a_pop_up_adopted_before_its_page_commits_records_one_load(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(Path(directory), transport, events)
            popup = LandedPage("about:blank", 200)

            await transport.launched.emit_page(popup)
            await self.wait_for_driver_events(driver)
            [opened] = events
            tab_id = opened.tab.tab_id
            self.assertEqual((), driver.take_page_loads(tab_id))
            self.assertFalse(popup.probed.is_set())
            popup.emit("response", navigation_response(POP_UP_URL, 200))
            popup.url = POP_UP_URL
            popup.emit("framenavigated", FakeFrame(url=POP_UP_URL))

            self.assertEqual(
                (DriverPageLoad(POP_UP_URL, 200),), driver.take_page_loads(tab_id)
            )

    async def test_a_pop_up_closed_while_its_landing_is_read_records_nothing(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(Path(directory), transport, events)
            popup = LandedPage(POP_UP_URL, 200)
            popup.release.clear()

            assert transport.launched.page_handler is not None
            task = transport.launched.page_handler(popup)
            assert isinstance(task, asyncio.Task)
            await popup.probed.wait()
            await popup.close()
            popup.release.set()
            await task

            self.assertEqual((), driver.page_load_tab_ids())

    async def test_popup_closed_while_title_is_read_is_not_recorded(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)
            tabs = TabState(
                driver,
                workspace_limit=2,
                on_tab_invalidated=lambda _owner, _tab: None,
            )

            async def opened(event: DriverPageOpened) -> None:
                await tabs.page_opened(event)

            driver.set_page_opened_handler(opened)

            def page_closed(tab_id: str) -> None:
                tabs.begin_external_page_closed(tab_id)

            driver.set_page_closed_handler(page_closed)
            await driver.start()
            await tabs.open()
            opener = await tabs.create("workspace-1")
            popup = GatedTitlePage("https://popup.test/", "Popup")
            popup.opener_page = self._page_for(driver, opener.tab_id)

            assert transport.context is not None
            assert transport.context.page_handler is not None
            task = transport.context.page_handler(popup)
            assert isinstance(task, asyncio.Task)
            await popup.title_started.wait()
            await popup.close()
            popup.title_release.set()
            await task

            snapshots = await tabs.snapshots()
            self.assertEqual(
                (opener.tab_id,), tuple(item.tab.tab_id for item in snapshots)
            )

    async def test_popup_event_reports_the_tracked_opener(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            opener_tab = await driver.create_tab()
            popup = FakePage("https://popup.test/landing", "Popup")
            popup.opener_page = self._page_for(driver, opener_tab.tab_id)

            assert transport.context is not None
            await transport.context.emit_page(popup)

            self.assertEqual(1, len(events))
            self.assertEqual("tab-2", events[0].tab.tab_id)
            self.assertEqual("https://popup.test/landing", events[0].tab.url)
            self.assertEqual("Popup", events[0].tab.title)
            self.assertEqual(opener_tab.tab_id, events[0].opener_tab_id)
            self.assertEqual(
                "https://popup.test/landing", await driver.get_url("tab-2")
            )

    async def test_openerless_page_event_has_no_opener(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            await self.started_driver(root, transport, events)
            stray = FakePage("https://stray.test/", "Stray")
            stray.opener_page = None

            assert transport.context is not None
            await transport.context.emit_page(stray)

            self.assertEqual(1, len(events))
            self.assertIsNone(events[0].opener_tab_id)

    async def test_untracked_opener_reports_no_opener(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            await self.started_driver(root, transport, events)
            popup = FakePage("https://popup.test/", "Popup")
            popup.opener_page = FakePage("https://unknown.test/", "Unknown")

            assert transport.context is not None
            await transport.context.emit_page(popup)

            self.assertEqual(1, len(events))
            self.assertIsNone(events[0].opener_tab_id)

    async def test_page_handler_failure_closes_and_forgets_the_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = self.driver(root, transport)

            async def fail(_event: DriverPageOpened) -> None:
                raise RuntimeError("broker rejected page event")

            driver.set_page_opened_handler(fail)
            await driver.start()
            stray = FakePage("https://stray.test/", "Stray")
            assert transport.context is not None

            assert transport.context.page_handler is not None

            task = transport.context.page_handler(stray)
            assert isinstance(task, asyncio.Task)
            await task

            self.assertTrue(stray.closed)
            with self.assertRaises(camoufox_driver.ProtocolError):
                await driver.get_url("tab-1")

    async def test_page_attribution_retries_without_opener_when_compensating_close_fails(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            attempts: list[DriverPageOpened] = []
            driver = self.driver(root, transport)
            tabs = TabState(
                driver,
                workspace_limit=1,
                on_tab_invalidated=lambda _owner, _tab: None,
            )

            async def opened(event: DriverPageOpened) -> None:
                attempts.append(event)
                await tabs.page_opened(event)

            driver.set_page_opened_handler(opened)

            def page_closed(tab_id: str) -> None:
                tabs.begin_external_page_closed(tab_id)

            driver.set_page_closed_handler(page_closed)
            await driver.start()
            await tabs.open()
            opener = await tabs.create("workspace-1")
            popup = FakePage("https://popup.test/", "Popup")
            popup.opener_page = self._page_for(driver, opener.tab_id)
            popup.close_failure = RuntimeError("close failed")
            assert transport.context is not None

            assert transport.context.page_handler is not None

            task = transport.context.page_handler(popup)
            assert isinstance(task, asyncio.Task)
            await task

            self.assertEqual(2, len(attempts))
            self.assertEqual(opener.tab_id, attempts[0].opener_tab_id)
            self.assertIsNone(attempts[1].opener_tab_id)
            self.assertEqual(attempts[0].tab.tab_id, attempts[1].tab.tab_id)
            tab_id = attempts[0].tab.tab_id
            snapshots = await tabs.snapshots()
            self.assertEqual(
                [(opener.tab_id, "workspace-1")],
                [(snapshot.tab.tab_id, snapshot.owner) for snapshot in snapshots],
            )
            self.assertEqual(2, len(driver._pages))
            self.assertEqual(2, len(driver._tab_ids))
            self.assertEqual(5, len([call for call in popup.calls if call[0] == "on"]))
            self.assertEqual(popup.url, await driver.get_url(tab_id))

    async def test_externally_closed_page_is_forgotten(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            driver = await self.started_driver(root, transport, [])
            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)

            await page.close()

            with self.assertRaises(camoufox_driver.ProtocolError) as caught:
                await driver.get_url(tab.tab_id)
            self.assertEqual("not_found", caught.exception.code)

    async def test_ordinary_commands_never_activate_a_page(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            transport = FakeTransport()
            events: list[DriverPageOpened] = []
            driver = await self.started_driver(root, transport, events)
            tab = await driver.create_tab()
            await driver.navigate(
                tab.tab_id,
                "https://example.test/",
                wait_until=LoadState.DOM_CONTENT_LOADED,
            )
            assert transport.context is not None
            popup = FakePage("https://popup.test/", "Popup")
            popup.opener_page = self._page_for(driver, tab.tab_id)
            await transport.context.emit_page(popup)
            await driver.close_tab("tab-2")
            await driver.stop()

            touched = [page for page in transport.context.page_list]
            for page in touched:
                self.assertEqual(
                    [],
                    [call for call in page.calls if call[0] == "bring_to_front"],
                )

    def test_driver_source_never_calls_bring_to_front(self) -> None:
        source = Path(camoufox_driver.__file__).read_text(encoding="utf-8")
        self.assertNotIn(".bring_to_front(", source)

    async def requested_media(
        self, drawn: bool, responses: list[object], seen: tuple[object, ...] = ()
    ) -> tuple[FakePage, DriverMediaBody | ProtocolError]:
        with (
            tempfile.TemporaryDirectory() as directory,
            mock.patch.object(camoufox_driver, "_MEDIA_RESPONSE_WAIT_SECONDS", 0.05),
        ):
            driver = self.driver(Path(directory), FakeTransport())
            await driver.start()
            tab = await driver.create_tab()
            page = self._page_for(driver, tab.tab_id)
            for response in seen:
                page.emit("response", response)
            page.image_drawn = drawn
            page.image_responses = responses
            try:
                return page, await driver.request_media(tab.tab_id, AVATAR_URL)
            except ProtocolError as error:
                return page, error
            finally:
                await driver.stop()

    async def test_media_is_loaded_in_the_page_at_the_address_the_page_wrote(
        self,
    ) -> None:
        page, body = await self.requested_media(True, [FakeResponse(AVATAR_URL)])

        self.assertEqual(DriverMediaBody(b"\x89PNG", "image/png"), body)
        self.assertEqual(
            [("evaluate", AVATAR_URL)],
            [call for call in page.calls if call[0] == "evaluate"],
        )

    async def test_media_drawn_without_a_response_is_refused_as_drawn_from_memory(
        self,
    ) -> None:
        _, refused = await self.requested_media(True, [])

        assert isinstance(refused, ProtocolError)
        self.assertEqual(NOT_FOUND, refused.code)
        self.assertIn("from its memory cache", refused.detail)

    async def test_media_the_site_only_confirmed_unchanged_is_refused_with_the_reason(
        self,
    ) -> None:
        _, refused = await self.requested_media(
            True, [FakeResponse(AVATAR_URL, b"", status=304)]
        )

        assert isinstance(refused, ProtocolError)
        self.assertEqual(NOT_FOUND, refused.code)
        self.assertIn("confirmed it unchanged", refused.detail)

    async def test_media_drawn_without_a_response_after_the_tab_saw_it_revalidated_is_refused_with_the_reason(
        self,
    ) -> None:
        _, refused = await self.requested_media(
            True, [], seen=(FakeResponse(AVATAR_URL, b"", status=304),)
        )

        assert isinstance(refused, ProtocolError)
        self.assertEqual(NOT_FOUND, refused.code)
        self.assertIn("confirmed it unchanged", refused.detail)

    async def test_media_the_page_could_not_draw_is_refused_as_not_loaded(
        self,
    ) -> None:
        _, refused = await self.requested_media(False, [])

        assert isinstance(refused, ProtocolError)
        self.assertEqual(
            (NOT_FOUND, "the browser could not load the media"),
            (refused.code, refused.detail),
        )

    @staticmethod
    def _page_for(driver: CamoufoxDriver, tab_id: str) -> FakePage:
        page = driver._pages.get(tab_id)
        assert isinstance(page, FakePage)
        return page


class CamoufoxWindowTests(unittest.IsolatedAsyncioTestCase):
    async def test_camoufox_keeps_the_window_its_fingerprint_pins(self) -> None:
        root = Path(tempfile.gettempdir()) / "betake-camoufox-window-tests"
        driver = CamoufoxDriver(
            CamoufoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                identity_path=root / "identity.json",
                profile_authority_path=root / "profile-authority.json",
            )
        )

        self.assertIsNone(await driver.window_room("tab-1"))
        await driver.size_window("tab-1", None)
        with self.assertRaises(ProtocolError) as refused:
            await driver.size_window("tab-1", WindowSize(600, 880))
        self.assertEqual(UNSUPPORTED_OPERATION, refused.exception.code)


if __name__ == "__main__":
    unittest.main()
