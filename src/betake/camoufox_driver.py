from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import functools
import hashlib
import importlib.metadata
import itertools
import json
import math
import random
import re
import sys
from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Iterator,
    Mapping,
    Sequence,
)
from contextlib import AbstractContextManager, asynccontextmanager
from dataclasses import dataclass
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Any, Final, NoReturn, Protocol, cast
from urllib.parse import urljoin

from .browser_processes import (
    BrowserProcesses,
    ProcessTable,
    ProcessTableError,
    PsProcessTable,
    ShutdownPolicy,
    launched_profile,
)
from .challenge_input import (
    PRESS_DELAY_SECONDS,
    SETTLE_DELAY_SECONDS,
    Point,
    approach_start,
    click_checkbox_with_pointer,
    glide,
)
from .date_keys import SegmentFacts, segment_keys
from .deadlines import DeadlineExpired, engine_timeout_ms
from .device_identity import (
    DEVICE_OS,
    DEVICE_PREFERENCES,
    IDENTITY_VERSION,
    SCREEN_HEIGHT,
    SCREEN_WIDTH,
    new_identity,
)
from .downloads import DownloadedFile
from .driver import (
    COVERED_REF_DETAIL,
    FIXED_OUT_OF_VIEW_DETAIL,
    FIXED_WINDOW_DETAIL,
    PAGE_ORIGIN,
    UNREADY_DETAILS,
    UNROUTED_SCROLL_DETAIL,
    UNSET,
    BrowserMode,
    Crop,
    DiagnosticStage,
    DocumentChangedHandler,
    DownloadStartedHandler,
    DownloadWait,
    DriverBox,
    DriverChildFrame,
    DriverClickable,
    DriverControlMark,
    DriverDialog,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementInspection,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverEmbeddedScript,
    DriverFailureError,
    DriverFrame,
    DriverGeometry,
    DriverInertness,
    DriverMedia,
    DriverMediaBody,
    DriverModalCover,
    DriverPageData,
    DriverPageLoad,
    DriverPageOpened,
    DriverPlacement,
    DriverPoint,
    DriverRenderedText,
    DriverScroll,
    DriverTab,
    DriverTextChunk,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    EmbeddedDataKind,
    EncodedCodec,
    EncodedHandler,
    EncodedProfile,
    FocusedField,
    ForwardedInput,
    FrameHandler,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LaunchConfiguration,
    LoadState,
    MediaKind,
    NavigationFailureReason,
    NavigationHandler,
    PageClosedHandler,
    PageOpenedHandler,
    PanGesture,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    SanitizedCause,
    ScrollDirection,
    ScrollStop,
    TextEntry,
    Unset,
    UnsupportedCodecError,
    VisibleInputMarker,
    WheelTurn,
    WindowRoom,
    WindowSize,
    drop_outside_after_scroll,
    focused_field_of,
    invalid_target,
    navigation_failure,
    parse_observation_lookup_kind,
    unready_target,
)
from .held_dialogs import HeldDialogs
from .observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationFrame,
    ObservationLookupKind,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
    collect_find_matches,
    is_interactive_role,
    target_required,
)
from .output_bounds import normalize_rendered_text, render_page_text
from .page_activity import PageActivityTracker
from .page_classifier import PageSignals
from .page_data import (
    DATA_BODY_MAX_BYTES,
    DATA_EMBEDDED_MAX_SCRIPTS,
    DATA_TAB_MAX_BYTES,
)
from .page_downloads import PageDownloads
from .page_loads import (
    PageLoadTracker,
    landing_load,
    on_the_web,
    read_current_signals,
    read_page_signals,
)
from .page_media import (
    NOT_MODIFIED,
    MediaResponses,
    canvas_gone,
    data_url_body,
    largest_source,
    media_body,
    memory_cached_media,
    no_image_source,
    no_media,
    revalidated_media,
    unloaded_media,
)
from .page_scripts import CLICKABLE_SCRIPT
from .profile_lock import ProfileLock
from .protected_fs import (
    ProtectedPathError,
    replace_keeping_backup,
    verify_private_directory,
    verify_private_file,
    write_once,
)
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_STATE_CHANGED,
    IDENTITY_INCOMPATIBLE,
    NOT_FOUND,
    OBSERVATION_FAILED,
    PROFILE_IN_USE,
    STALE_REF,
    UNSUPPORTED_OPERATION,
    WAIT_TIMEOUT,
)
from .registry import LOOK_CLICKABLE_LIMIT, TARGET_READY_GRACE_MS
from .response_bodies import ResponseBodies
from .uploads import UploadFile

PINNED_CAMOUFOX_VERSION = "0.5.8"
PINNED_PLAYWRIGHT_VERSION = "1.62.0"
PINNED_BROWSER_BUILD = "158.0.1-beta.41"


def pinned_browser_build() -> str:

    return PINNED_BROWSER_BUILD


EXECUTABLE_RELATIVE_PATHS: Mapping[str, Path] = {
    "darwin": Path("Camoufox.app") / "Contents" / "MacOS" / "camoufox",
    "win32": Path("camoufox.exe"),
    "linux": Path("camoufox-bin"),
}

_DISTRIBUTION_PINS: tuple[tuple[str, str], ...] = (
    ("camoufox", PINNED_CAMOUFOX_VERSION),
    ("playwright", PINNED_PLAYWRIGHT_VERSION),
)


BROWSER_MODE = BrowserMode.HEADLESS
STREAM_FRAME_QUALITY: Final = 70


MEDIA_PLUGIN_UPDATES_PREF: Final = "media.gmp-manager.updateEnabled"
LAUNCH_ENVIRONMENT: Final[Mapping[str, str]] = {"MOZ_DISABLE_SAFE_MODE_KEY": "1"}


@dataclass(frozen=True)
class CamoufoxProxy:
    server: str
    bypass: tuple[str, ...] = ()

    def playwright_options(self) -> dict[str, str]:
        return {"server": self.server, "bypass": ",".join(self.bypass)}


@dataclass(frozen=True)
class CamoufoxDriverConfig:
    profile_dir: Path
    browser_dir: Path
    identity_path: Path
    profile_authority_path: Path
    addon_paths: tuple[Path, ...] = ()
    browser_build: str = PINNED_BROWSER_BUILD
    ignore_https_errors: bool = False
    disable_addons: bool = False
    proxy: CamoufoxProxy | None = None
    update_media_plugins: bool = True
    shutdown_policy: ShutdownPolicy = dataclasses.field(default_factory=ShutdownPolicy)


@dataclass(frozen=True)
class CamoufoxLaunch:
    executable_path: str
    user_data_dir: Path | None
    identity: Mapping[str, object]
    firefox_version: int | None = None
    addon_paths: tuple[Path, ...] = ()
    ignore_https_errors: bool = False
    disable_addons: bool = False
    proxy: CamoufoxProxy | None = None
    update_media_plugins: bool = True


class CamoufoxElement(Protocol):
    async def content_frame(self) -> CamoufoxFrame | None: ...

    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> CamoufoxHandle: ...

    async def query_selector_all(self, selector: str) -> list[CamoufoxElement]: ...

    async def query_selector(self, selector: str) -> CamoufoxElement | None: ...

    async def screenshot(
        self, *, type: str, scale: str, timeout: float | None = None
    ) -> bytes: ...

    async def click(
        self,
        *,
        timeout: float | None = None,
        position: Mapping[str, float] | None = None,
    ) -> None: ...

    async def hover(self, *, timeout: float | None = None) -> None: ...

    async def check(self, *, timeout: float | None = None) -> None: ...

    async def uncheck(self, *, timeout: float | None = None) -> None: ...

    async def is_checked(self) -> bool: ...

    async def wait_for_element_state(
        self, state: str, *, timeout: float | None = None
    ) -> None: ...

    async def fill(self, value: str, *, timeout: float | None = None) -> None: ...

    async def type(self, text: str, *, timeout: float | None = None) -> None: ...

    async def press(self, key: str, *, timeout: float | None = None) -> None: ...

    async def focus(self) -> None: ...

    async def select_option(
        self, value: str, *, timeout: float | None = None
    ) -> Sequence[str]: ...

    async def set_input_files(
        self, files: Mapping[str, object], *, timeout: float | None = None
    ) -> None: ...

    async def bounding_box(self) -> Mapping[str, float] | None: ...

    async def scroll_into_view_if_needed(
        self, *, timeout: float | None = None
    ) -> None: ...


class CamoufoxHandle(Protocol):
    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    async def get_properties(self) -> Mapping[str, CamoufoxHandle]: ...

    def as_element(self) -> CamoufoxElement | None: ...

    async def dispose(self) -> None: ...


class CamoufoxLocator(Protocol):
    async def all(self) -> Sequence[CamoufoxLocator]: ...

    async def element_handle(
        self, *, timeout: float | None = None
    ) -> CamoufoxElement: ...

    async def element_handles(self) -> list[CamoufoxElement]: ...

    async def aria_snapshot(
        self, *, timeout: float | None = None, depth: int | None = None
    ) -> str: ...

    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> CamoufoxLocator: ...


class CamoufoxSemanticLocators(Protocol):
    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> CamoufoxLocator: ...

    def get_by_label(self, label: str) -> CamoufoxLocator: ...

    def get_by_text(self, text: str | re.Pattern[str]) -> CamoufoxLocator: ...


class CamoufoxFrame(CamoufoxSemanticLocators, Protocol):
    @property
    def url(self) -> str: ...

    @property
    def parent_frame(self) -> CamoufoxFrame | None: ...

    def locator(self, selector: str) -> CamoufoxLocator: ...

    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> CamoufoxHandle: ...


class CamoufoxMouse(Protocol):
    async def move(self, x: float, y: float) -> None: ...

    async def down(self) -> None: ...

    async def up(self) -> None: ...

    async def wheel(self, delta_x: float, delta_y: float) -> None: ...


class CamoufoxKeyboard(Protocol):
    async def press(self, key: str) -> None: ...


class CamoufoxPage(Protocol):
    @property
    def url(self) -> str: ...

    @property
    def mouse(self) -> CamoufoxMouse: ...

    @property
    def keyboard(self) -> CamoufoxKeyboard: ...

    def is_closed(self) -> bool: ...

    def on(self, event: str, handler: Callable[[Any], object]) -> None: ...

    async def opener(self) -> CamoufoxPage | None: ...

    async def title(self) -> str: ...

    async def goto(
        self, url: str, *, wait_until: str, timeout: float | None = None
    ) -> object: ...

    async def go_back(
        self, *, wait_until: str, timeout: float | None = None
    ) -> object: ...

    async def go_forward(
        self, *, wait_until: str, timeout: float | None = None
    ) -> object: ...

    async def reload(
        self, *, wait_until: str, timeout: float | None = None
    ) -> object: ...

    async def close(self) -> None: ...

    async def aria_snapshot(
        self, *, mode: str, timeout: float | None = None
    ) -> str: ...

    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    async def evaluate_handle(
        self, expression: str, arg: object | None = None
    ) -> CamoufoxHandle: ...

    async def screenshot(
        self,
        *,
        type: str,
        clip: Mapping[str, float],
        scale: str,
        caret: str,
        timeout: float | None = None,
    ) -> bytes: ...

    def get_by_role(
        self, role: str, *, name: str | None = None, exact: bool | None = None
    ) -> CamoufoxLocator: ...

    def get_by_label(self, label: str) -> CamoufoxLocator: ...

    def get_by_text(self, text: str | re.Pattern[str]) -> CamoufoxLocator: ...

    def locator(self, selector: str) -> CamoufoxLocator: ...


class CamoufoxScreencastFrame(Protocol):
    def __getitem__(self, key: str, /) -> Any: ...


class CamoufoxScreencast(Protocol):
    async def start(
        self,
        *,
        on_frame: Callable[[Any], object],
        quality: int,
        size: Mapping[str, int],
    ) -> object: ...

    async def stop(self) -> None: ...


class CamoufoxForwardingMouse(Protocol):
    async def move(self, x: float, y: float) -> None: ...

    async def down(self, *, button: str, click_count: int) -> None: ...

    async def up(self, *, button: str, click_count: int) -> None: ...

    async def wheel(self, delta_x: float, delta_y: float) -> None: ...


class CamoufoxForwardingKeyboard(Protocol):
    async def down(self, key: str) -> None: ...

    async def up(self, key: str) -> None: ...

    async def press(self, key: str) -> None: ...

    async def insert_text(self, text: str) -> None: ...


class CamoufoxStreamedPage(Protocol):
    @property
    def screencast(self) -> CamoufoxScreencast: ...

    @property
    def mouse(self) -> CamoufoxForwardingMouse: ...

    @property
    def keyboard(self) -> CamoufoxForwardingKeyboard: ...

    def is_closed(self) -> bool: ...


class CamoufoxContext(Protocol):
    pages: Sequence[CamoufoxPage]

    def on(self, event: str, handler: Callable[[Any], object]) -> None: ...

    async def cookies(self, urls: str) -> object: ...

    async def new_page(self) -> CamoufoxPage: ...

    async def close(self) -> None: ...


class CamoufoxBrowser(Protocol):
    def on(self, event: str, handler: Callable[[Any], object]) -> None: ...

    async def new_context(
        self, *, ignore_https_errors: bool | None = None
    ) -> CamoufoxContext: ...


class CamoufoxTransport(Protocol):
    async def launch(self, launch: CamoufoxLaunch) -> CamoufoxContext: ...

    async def shutdown(self, context: CamoufoxContext) -> None: ...


class PrivateCamoufoxTransport(Protocol):
    async def launch_browser(self, launch: CamoufoxLaunch) -> CamoufoxBrowser: ...

    def driver_pid(self) -> int | None: ...

    async def shutdown_browser(self) -> None: ...


class AsyncCamoufoxTransport:
    def __init__(self) -> None:
        self._context_manager: Any | None = None

    async def launch(self, launch: CamoufoxLaunch) -> CamoufoxContext:
        if launch.user_data_dir is None:
            raise ValueError("a persistent launch needs a profile directory")
        options = await self._options(
            launch,
            user_data_dir=str(launch.user_data_dir),
            ignore_https_errors=launch.ignore_https_errors,
        )
        return cast("CamoufoxContext", await self._enter(options, persistent=True))

    async def launch_browser(self, launch: CamoufoxLaunch) -> CamoufoxBrowser:
        if launch.user_data_dir is not None:
            raise ValueError("a private launch never opens a profile directory")
        options = await self._options(launch)
        return cast("CamoufoxBrowser", await self._enter(options, persistent=False))

    def driver_pid(self) -> int | None:
        from camoufox.utils import driver_pid

        manager = self._context_manager
        return None if manager is None else driver_pid(manager)

    async def _options(
        self, launch: CamoufoxLaunch, **context_options: object
    ) -> dict[str, object]:
        verify_pinned_distributions()
        from camoufox.utils import launch_options

        configured_executable = Path(launch.executable_path)
        option_path = configured_executable
        if sys.platform == "darwin" and configured_executable.parent.name == "MacOS":
            option_path = (
                configured_executable.parent.parent
                / "Resources"
                / configured_executable.name
            )
        launch_options_fn = cast("Callable[..., dict[str, object]]", launch_options)
        addon_options: dict[str, object] = {}
        if launch.disable_addons or launch.addon_paths:
            from camoufox import DefaultAddons

            addon_options = {
                "addons": (
                    []
                    if launch.disable_addons
                    else [str(addon_path) for addon_path in launch.addon_paths]
                ),
                "exclude_addons": [DefaultAddons.UBO],
            }
        options = await asyncio.to_thread(
            launch_options_fn,
            executable_path=option_path,
            ff_version=launch.firefox_version,
            **addon_options,
            allow_addon_new_tab=False,
            headless=BROWSER_MODE is BrowserMode.HEADLESS,
            main_world_eval=False,
            i_know_what_im_doing=True,
            firefox_user_prefs={
                "signon.rememberSignons": False,
                "signon.autofillForms": False,
                "browser.formfill.enable": False,
                "extensions.formautofill.addresses.enabled": False,
                "extensions.formautofill.creditCards.enabled": False,
                "browser.sessionstore.resume_from_crash": False,
                "widget.macos.native-context-menus": False,
                **DEVICE_PREFERENCES,
                **(
                    {}
                    if launch.update_media_plugins
                    else {MEDIA_PLUGIN_UPDATES_PREF: False}
                ),
            },
            **context_options,
            **_identity_launch_kwargs(launch.identity),
        )
        options["executable_path"] = launch.executable_path
        options["env"] = {
            **cast("Mapping[str, object]", options["env"]),
            **LAUNCH_ENVIRONMENT,
        }
        if launch.proxy is not None:
            options["proxy"] = launch.proxy.playwright_options()
        return options

    async def _enter(self, options: dict[str, object], *, persistent: bool) -> object:
        from camoufox.async_api import AsyncCamoufox

        manager = AsyncCamoufox(persistent_context=persistent, from_options=options)
        self._context_manager = manager
        return await manager.__aenter__()

    async def shutdown(self, context: CamoufoxContext) -> None:
        await self.shutdown_browser()

    async def shutdown_browser(self) -> None:
        manager, self._context_manager = self._context_manager, None
        if manager is not None:
            await manager.__aexit__(None, None, None)


def verify_pinned_distributions() -> None:

    for distribution, pinned in _DISTRIBUTION_PINS:
        try:
            installed = importlib.metadata.version(distribution)
        except importlib.metadata.PackageNotFoundError as error:
            raise ProtocolError(
                BROWSER_CRASHED,
                f"{distribution} is not installed; install the pinned tested "
                f"set with the camoufox extra ({distribution}=={pinned})",
            ) from error
        if installed != pinned:
            raise ProtocolError(
                BROWSER_CRASHED,
                f"{distribution} {installed} is installed; the tested set pins "
                f"{distribution}=={pinned}",
            )


def resolve_browser_dir(browser_dir: Path) -> Path:

    if (browser_dir / "version.json").is_file():
        return browser_dir
    config_path = browser_dir / "config.json"
    try:
        config = json.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"no active Camoufox browser is configured under {browser_dir}",
        ) from error
    active_version = (
        config.get("active_version") if isinstance(config, Mapping) else None
    )
    if not isinstance(active_version, str) or not active_version:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"no active Camoufox browser is configured under {browser_dir}",
        )
    root = browser_dir.resolve()
    active = (browser_dir / active_version).resolve()
    if not active.is_relative_to(root):
        raise ProtocolError(
            BROWSER_CRASHED,
            f"the active Camoufox browser path under {browser_dir} is invalid",
        )
    return active


def read_browser_build(browser_dir: Path) -> str:

    manifest = resolve_browser_dir(browser_dir) / "version.json"
    try:
        data = json.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"no readable browser build manifest at {manifest}; install the "
            f"pinned Camoufox build {PINNED_BROWSER_BUILD} there",
        ) from error
    if not isinstance(data, Mapping):
        raise ProtocolError(
            BROWSER_CRASHED, f"the browser build manifest at {manifest} is invalid"
        )
    build = data.get("build") or data.get("release") or data.get("tag")
    if not isinstance(build, str) or not build:
        raise ProtocolError(
            BROWSER_CRASHED, f"the browser build manifest at {manifest} names no build"
        )
    browser_version = data.get("version")
    if isinstance(browser_version, str) and browser_version:
        return f"{browser_version}-{build}"
    return build


def executable_path(browser_dir: Path) -> str:

    relative = EXECUTABLE_RELATIVE_PATHS.get(sys.platform)
    if relative is None:
        raise ProtocolError(
            BROWSER_CRASHED,
            f"platform {sys.platform!r} has no pinned Camoufox browser layout",
        )
    candidate = resolve_browser_dir(browser_dir) / relative
    if not candidate.is_file():
        raise ProtocolError(
            BROWSER_CRASHED,
            f"the Camoufox executable is missing at {candidate}; install the "
            f"pinned browser build {PINNED_BROWSER_BUILD}",
        )
    return str(candidate)


def _host_os() -> str:
    if sys.platform.startswith("win"):
        return "windows"
    if sys.platform == "darwin":
        return "macos"
    return "linux"


def _generate_identity() -> dict[str, object]:
    # Adapted from Bin-Huang/camoufox-cli identity.py (MIT); see UPSTREAM.md.

    return new_identity(native_fonts=_host_os() == DEVICE_OS)


def _identity_launch_kwargs(identity: Mapping[str, object]) -> dict[str, object]:

    return {
        "fingerprint": dict(cast("Mapping[str, object]", identity["fingerprint"])),
        "os": identity["os"],
        "config": dict(cast("Mapping[str, object]", identity["config"])),
    }


def _incompatible_identity(path: Path) -> ProtocolError:
    return ProtocolError(
        IDENTITY_INCOMPATIBLE,
        f"browser identity data at {path} is corrupt or incompatible; "
        "repair the installation before starting the browser",
    )


def _read_identity_record(path: Path) -> Mapping[str, object]:
    try:
        verify_private_directory(path.parent)
        verify_private_file(path)
        record = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError, ProtectedPathError) as error:
        raise _incompatible_identity(path) from error
    if not isinstance(record, Mapping):
        raise _incompatible_identity(path)
    return cast("Mapping[str, object]", record)


def _validated_identity(
    path: Path, identity: Mapping[str, object]
) -> Mapping[str, object]:
    created_at = identity.get("created_at")
    os_name = identity.get("os")
    fingerprint = identity.get("fingerprint")
    config = identity.get("config")
    if (
        not isinstance(created_at, str)
        or not created_at
        or os_name not in {"linux", "macos", "windows"}
        or not isinstance(fingerprint, Mapping)
        or not fingerprint
        or not isinstance(config, Mapping)
        or not config
    ):
        raise _incompatible_identity(path)
    return identity


def _read_identity(path: Path) -> Mapping[str, object]:
    identity = _read_identity_record(path)
    if identity.get("version") != IDENTITY_VERSION:
        raise _incompatible_identity(path)
    return _validated_identity(path, identity)


def _store_identity_safely(
    path: Path, store: Callable[[], Mapping[str, object]]
) -> Mapping[str, object]:
    try:
        return store()
    except ProtocolError:
        raise
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            f"browser identity data could not be stored safely at {path}",
        ) from error


def _generate_identity_or_fail() -> dict[str, object]:
    try:
        return _generate_identity()
    except ImportError as error:
        raise ProtocolError(
            BROWSER_CRASHED,
            "browser identity support is unavailable; install the pinned tested "
            "set with the camoufox extra",
        ) from error


def _persist_new_identity(
    path: Path, identity: Mapping[str, object]
) -> Mapping[str, object]:
    payload = (json.dumps(identity, indent=2, sort_keys=True) + "\n").encode()
    return identity if write_once(path, payload) else _read_identity(path)


def _upgrade_identity(
    path: Path, previous: Mapping[str, object]
) -> Mapping[str, object]:
    version = previous.get("version")
    if (
        not isinstance(version, int)
        or isinstance(version, bool)
        or not 1 <= version < IDENTITY_VERSION
    ):
        raise _incompatible_identity(path)
    identity = _generate_identity_or_fail()
    payload = (json.dumps(identity, indent=2, sort_keys=True) + "\n").encode()
    replace_keeping_backup(path, payload, f"v{version}.bak")
    return identity


def _load_identity(path: Path) -> Mapping[str, object]:
    record = _read_identity_record(path)
    if record.get("version") == IDENTITY_VERSION:
        return _validated_identity(path, record)
    return _store_identity_safely(path, lambda: _upgrade_identity(path, record))


def create_or_load_identity(path: Path) -> Mapping[str, object]:

    if path.is_file():
        return _load_identity(path)
    identity = _generate_identity_or_fail()
    return _store_identity_safely(path, lambda: _persist_new_identity(path, identity))


_MEDIA_HELPERS = r"""
  const backgroundOf = (node) => {
    const match = /url\(\s*(["']?)(.*?)\1\s*\)/.exec(getComputedStyle(node).backgroundImage);
    return match ? match[2] : null;
  };
  const drawsMedia = (node) => ['img', 'svg', 'canvas'].includes(node.localName)
    || (node.localName === 'video' && node.hasAttribute('poster'))
    || backgroundOf(node) !== null;
  const saveableMedia = (media, controls, root) => media.map((element) =>
    element.isConnected && element !== root
    && !controls.some((control) => control.contains(element))
    && !media.some((other) => other !== element && element.contains(other))
    && (drawsMedia(element) || Array.from(element.querySelectorAll('*')).some(drawsMedia)));
"""


_SAVEABLE_MEDIA_SCRIPT = (
    r"""
({ media, controls, root }) => {
"""
    + _MEDIA_HELPERS
    + r"""
  return saveableMedia(media, controls, root);
}
"""
)
_RENDERED_PARTS_SCRIPT = (
    r"""
(root, { controls, media, frames }) => {
  if (!root.isConnected) throw new Error('detached');
"""
    + _MEDIA_HELPERS
    + r"""
  const controlIndex = new Map(controls.map((control, index) => [control, index]));
  const mediaIndex = new Map();
  saveableMedia(media, controls, root).forEach((saveable, index) => {
    if (saveable) mediaIndex.set(media[index], controls.length + index);
  });
  const marked = [...controls, ...mediaIndex.keys()];
  const containing = new Set();
  for (const control of marked) {
    const ancestors = [];
    let node = control.parentNode;
    while (node && node !== root) {
      ancestors.push(node);
      node = node.parentNode;
    }
    if (node === root) for (const ancestor of ancestors) containing.add(ancestor);
  }
  const output = [];
  let text = '';
  let marks = [];
  let previousBlock = false;
  let joining = false;

  const isBlock = (element) => {
    const display = getComputedStyle(element).display;
    return display !== 'inline' && display !== 'contents';
  };
  const holdsBlock = (element) => Array.from(element.children).some((child) => {
    const display = getComputedStyle(child).display;
    return !display.startsWith('inline') && display !== 'contents' && display !== 'none';
  });
  const visible = (element) => {
    const style = getComputedStyle(element);
    return style.display !== 'none' && style.visibility !== 'hidden';
  };
  const isCell = (element) => getComputedStyle(element).display === 'table-cell';
  const columnValueChars = 32;
  const columnSourceChars = 8192;
  const markable = 'a[href], button, input, select, textarea, img, svg, canvas, video, iframe,'
    + ' frame, object, embed, [role], [tabindex], [aria-label], [contenteditable], [onclick]';
  const flowsInRow = (element) => {
    const style = getComputedStyle(element);
    if (style.visibility === 'hidden') return false;
    if (style.display.endsWith('flex')) return style.flexDirection.startsWith('row');
    if (style.display.endsWith('grid')) return true;
    if (style.display !== 'block') return false;
    return Array.from(element.children).every((child) => {
      const display = getComputedStyle(child).display;
      return display === 'none' || display.startsWith('inline-');
    });
  };
  const hasText = (element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.data.trim()) return true;
    }
    return false;
  };
  const renderedText = (element) => (('innerText' in element
    ? element.innerText
    : element.textContent) || '').trim();
  const columnText = (element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let total = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      total += node.data.length;
      if (total > columnSourceChars) return null;
      if (node.data.replace(/\s+/g, ' ').trim().length > columnValueChars) return null;
    }
    return renderedText(element);
  };
  const columnValues = (value) => value.split('\n').map((line) => line.trim()).filter(Boolean);
  const isColumnValue = (value) => value.length <= columnValueChars
    && /^\S+$/.test(value) && /\d/.test(value);
  const stacked = (element) => {
    const range = document.createRange();
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    let first = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      range.selectNodeContents(node);
      for (const rect of range.getClientRects()) {
        if (!rect.width || !rect.height) continue;
        if (first === null) first = rect;
        else if (rect.top >= first.top + first.height / 2) return true;
      }
    }
    return false;
  };
  const inert = (node) => {
    if (node.nodeType === Node.TEXT_NODE) return !node.data.trim();
    if (node.nodeType !== Node.ELEMENT_NODE || !visible(node)) return true;
    if (renderedText(node)) return false;
    return [node, ...node.querySelectorAll('*')].every((part) => !visible(part)
      || (!part.matches(markable) && backgroundOf(part) === null));
  };
  const nothingBetween = (children) => {
    const members = new Set(children);
    const last = children[children.length - 1];
    for (let node = children[0]; node !== last; node = node.nextSibling) {
      if (!members.has(node) && !inert(node)) return false;
    }
    return true;
  };
  const holdsRow = new Set();
  const columnLines = (element) => {
    const forward = getComputedStyle(element).direction === 'rtl'
      ? (rect, last) => rect.right <= last.left + 1
      : (rect, last) => rect.left >= last.right - 1;
    const bands = [];
    let band = null;
    let last = null;
    for (const child of element.children) {
      const rect = child.getBoundingClientRect();
      if (!rect.width || !rect.height || !hasText(child)) continue;
      if (band !== null && rect.top < band.bottom - 1 && rect.bottom > band.top + 1) {
        if (!forward(rect, last)) return [];
        band.top = Math.min(band.top, rect.top);
        band.bottom = Math.max(band.bottom, rect.bottom);
      } else if (band === null || rect.top >= band.bottom - 1) {
        band = { top: rect.top, bottom: rect.bottom, members: [] };
        bands.push(band);
      } else {
        return [];
      }
      band.members.push(child);
      last = rect;
    }
    const lines = [];
    for (const { members } of bands) {
      if (members.length < 2) continue;
      const children = [];
      const values = [];
      let fits = true;
      for (const child of members) {
        if (!visible(child)) continue;
        const value = holdsRow.has(child) ? null : columnText(child);
        if (value === '') continue;
        fits = value !== null && columnValues(value).every(isColumnValue);
        if (!fits) break;
        children.push(child);
        values.push(value);
      }
      if (!fits || children.length < 2) continue;
      if (children.filter((child, index) => columnValues(values[index]).length > 1
        && stacked(child)).length < 2) continue;
      if (!nothingBetween(children)) continue;
      lines.push({ row: element, children, values });
    }
    return lines;
  };
  const candidates = [];
  const elements = [root, ...root.getElementsByTagName('*')];
  for (let index = elements.length - 1; index >= 0; index -= 1) {
    const element = elements[index];
    if (element.childElementCount < 2 || !flowsInRow(element)) continue;
    const lines = columnLines(element);
    if (!lines.length) continue;
    candidates.push(...lines);
    for (let node = element; node && !holdsRow.has(node); node = node.parentNode) {
      holdsRow.add(node);
    }
  }
  const atLineEdge = (value, at, step) => {
    let index = step < 0 ? at - 1 : at;
    while (value[index] === ' ' || value[index] === '\t') index += step;
    return index < 0 || index >= value.length || value[index] === '\n';
  };
  const findLine = (value, from, pieces) => {
    const [first, ...rest] = pieces;
    for (let start = value.indexOf(first, from); start >= 0;
      start = value.indexOf(first, start + 1)) {
      if (!atLineEdge(value, start, -1)) continue;
      let end = start + first.length;
      for (const piece of rest) {
        let next = end;
        while (next < value.length && /\s/.test(value[next])) next += 1;
        end = next > end && value.startsWith(piece, next) ? next + piece.length : -1;
        if (end < 0) break;
      }
      if (end >= 0 && atLineEdge(value, end, 1)) return { start, end };
    }
    return null;
  };
  const joined = [];
  let rootText = null;
  if (candidates.length) {
    rootText = root.innerText || '';
    const keyOf = (line) => line.values.join('\0');
    const wanted = new Map();
    for (const line of candidates) wanted.set(keyOf(line), (wanted.get(keyOf(line)) || 0) + 1);
    const found = new Map();
    for (const line of candidates) {
      const key = keyOf(line);
      if (!found.has(key)) {
        let count = 0;
        for (let at = findLine(rootText, 0, line.values); at !== null;
          at = findLine(rootText, at.end, line.values)) count += 1;
        found.set(key, count);
      }
      if (found.get(key) === wanted.get(key)) joined.push(line);
    }
    joined.sort((one, other) => (one.children[0].compareDocumentPosition(other.children[0])
      & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1));
  }
  const rows = new Map();
  const rowAncestors = new Set();
  for (const line of joined) {
    if (!rows.has(line.row)) rows.set(line.row, []);
    rows.get(line.row).push(line);
    for (let node = line.row; node && node !== root.parentNode && !rowAncestors.has(node);
      node = node.parentNode) rowAncestors.add(node);
  }
  const joinedText = (line) => line.values
    .map((value) => columnValues(value).join(' '))
    .join(' | ');
  const shownText = (element) => {
    if (!rowAncestors.has(element)) return element.innerText || '';
    const value = element === root ? rootText : element.innerText || '';
    let result = '';
    let cursor = 0;
    for (const line of joined) {
      if (!element.contains(line.row)) continue;
      const placed = findLine(value, cursor, line.values);
      if (placed === null) continue;
      result += value.slice(cursor, placed.start) + joinedText(line);
      cursor = placed.end;
    }
    return result + value.slice(cursor);
  };
  const cellFollows = (element) => {
    for (let next = element.nextElementSibling; next; next = next.nextElementSibling) {
      if (isCell(next)) return true;
    }
    return false;
  };
  const markEndsText = () => marks.length > 0 && marks[marks.length - 1].at === text.length;
  const breakLine = () => {
    if (joining) {
      if (text && !/[ \n]$/.test(text)) text += ' ';
      return;
    }
    if ((!text || text.endsWith('\n')) && !markEndsText()) return;
    if (marked.length) {
      text = text.replace(/ +$/, '');
      for (const mark of marks) mark.at = Math.min(mark.at, text.length);
    }
    text += '\n';
  };
  const append = (value, block) => {
    if (!value) return;
    if (joining) value = value.replace(/\s*\n\s*/g, ' ');
    if (previousBlock || block) breakLine();
    if (joining && /[ \n]$/.test(text)) value = value.replace(/^ +/, '');
    text += value;
    previousBlock = block;
  };
  const flush = () => {
    const leading = text.length - text.trimStart().length;
    const lead = marks.length ? Math.min(leading, marks[0].at) : leading;
    const last = marks[marks.length - 1];
    const ending = last !== undefined && last.media && last.at === text.length;
    const value = ending ? text.slice(lead) : text.slice(lead).trimEnd();
    let cursor = 0;
    for (const mark of marks) {
      const at = Math.min(Math.max(mark.at - lead, 0), value.length);
      if (at > cursor) output.push({ text: value.slice(cursor, at) });
      output.push({
        control: mark.index, value: mark.value, placeholder: mark.placeholder,
        shown: mark.shown,
      });
      cursor = at;
    }
    if (cursor < value.length) output.push({ text: value.slice(cursor) });
    text = '';
    marks = [];
    previousBlock = false;
  };
  const textOf = (node) => {
    const value = node.textContent || '';
    if (!marked.length) return value;
    const parent = node.parentElement;
    if (parent && getComputedStyle(parent).whiteSpace.startsWith('pre')) return value;
    const collapsed = value.replace(/[ \t\n\r\f]+/g, ' ');
    return !text || /\s$/.test(text) ? collapsed.replace(/^ /, '') : collapsed;
  };
  const labelOf = (element) => {
    const tag = element.tagName.toLowerCase();
    const own = tag === 'input' || tag === 'select' || tag === 'textarea'
      ? ''
      : element.innerText || '';
    const image = element.querySelector('img[alt]');
    const buttonValue = tag === 'input' && ['button', 'reset', 'submit'].includes(element.type)
      ? element.value
      : null;
    const candidates = [
      own,
      element.getAttribute('aria-label'),
      image && image.getAttribute('alt'),
      buttonValue,
      element.getAttribute('title'),
    ];
    for (const candidate of candidates) {
      const label = (candidate || '').replace(/\s+/g, ' ').trim();
      if (label) return label;
    }
    return '';
  };
  const unvalued = new Set([
    'button', 'checkbox', 'file', 'hidden', 'image', 'radio', 'reset', 'submit',
  ]);
  const fieldOf = (element) => {
    const tag = element.tagName;
    if (tag === 'SELECT') {
      if (element.multiple) return {};
      const option = element.selectedOptions[0];
      return { value: option ? option.label : '' };
    }
    if (tag === 'TEXTAREA' || (tag === 'INPUT' && !unvalued.has(element.type))) {
      const field = { placeholder: element.getAttribute('placeholder') || undefined };
      if (element.type !== 'password') field.value = element.value;
      return field;
    }
    const host = element.isContentEditable
      && !(element.parentElement && element.parentElement.isContentEditable);
    if (host && !(element.innerText || '').trim()) return { value: '' };
    return {};
  };
  const visit = (node) => {
    if (node.nodeType === Node.TEXT_NODE) {
      append(textOf(node), false);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const element = node;
    if (!visible(element)) return;
    if (element.tagName === 'BR') {
      breakLine();
      return;
    }
    if (element.matches('iframe, frame')) {
      flush();
      output.push({ frame: frames.indexOf(element) });
      return;
    }
    const hasFrame = element.querySelector('iframe, frame') !== null;
    const index = controlIndex.get(element);
    const cell = isCell(element);
    if (index !== undefined && !hasFrame) {
      const block = !cell && !getComputedStyle(element).display.startsWith('inline');
      const label = labelOf(element);
      if (label) {
        append(label, block);
      } else if (previousBlock || block) {
        breakLine();
        previousBlock = block;
      }
      marks.push({ at: text.length, index, ...fieldOf(element) });
    } else if (mediaIndex.has(element) && !hasFrame) {
      const block = !cell && isBlock(element);
      const start = text.length;
      const holding = containing.has(element);
      if (holding) {
        if (block) breakLine();
        for (const child of element.childNodes) visit(child);
      } else {
        append(shownText(element), !cell && (block || holdsBlock(element)));
      }
      const shown = text.slice(start);
      if (!shown && (previousBlock || block)) {
        breakLine();
      } else if (!shown && /\n +$/.test(text)) {
        text = text.replace(/ +$/, '');
        for (const mark of marks) mark.at = Math.min(mark.at, text.length);
      }
      const closed = shown.endsWith('\n');
      marks.push({
        at: closed ? text.length - 1 : text.length, index: mediaIndex.get(element),
        media: true, shown,
      });
      if (holding && block) breakLine();
      previousBlock = block;
    } else if (!hasFrame && !containing.has(element)) {
      append(shownText(element), !cell && (isBlock(element) || holdsBlock(element)));
    } else if (!hasFrame && rows.has(element)) {
      const block = !cell && isBlock(element);
      if (block) breakLine();
      const lineOf = new Map();
      for (const line of rows.get(element)) {
        for (const child of line.children) lineOf.set(child, line);
      }
      let open = null;
      let seen = 0;
      for (const child of element.childNodes) {
        const line = lineOf.get(child);
        if (line !== undefined && open === null) {
          breakLine();
          joining = true;
          open = line;
        } else if (line !== undefined) {
          text = text.replace(/ +$/, '');
          for (const mark of marks) mark.at = Math.min(mark.at, text.length);
          text += ' | ';
          previousBlock = false;
        }
        visit(child);
        if (line !== undefined && (seen += 1) === open.children.length) {
          joining = false;
          open = null;
          seen = 0;
          previousBlock = true;
        }
      }
      if (block) breakLine();
      previousBlock = block;
    } else {
      const block = !cell && isBlock(element);
      if (block) breakLine();
      for (const child of element.childNodes) visit(child);
      if (block) breakLine();
      previousBlock = block;
    }
    if (cell && cellFollows(element)) {
      text += '\t';
      previousBlock = false;
    }
  };

  for (const child of root.childNodes) visit(child);
  flush();
  return output;
}
"""
)


_VISIBILITY_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const style = getComputedStyle(element);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return element.getClientRects().length > 0;
}
"""

_EMBEDDED_DATA_SCRIPT = r"""
({ maxChars, maxTotal, maxScripts }) => {
  const state = /^\s*(?:(?:window|self|globalThis)\s*\.\s*)?__[A-Za-z0-9_]+__\s*=/;
  const found = [];
  let total = 0;
  for (const script of document.querySelectorAll('script:not([src])')) {
    if (found.length >= maxScripts) break;
    const type = (script.getAttribute('type') || '').trim().toLowerCase();
    let kind = null;
    if (type === 'application/ld+json') kind = 'json-ld';
    else if (type === 'application/json' || type.endsWith('+json')) kind = 'json';
    else if (['', 'text/javascript', 'application/javascript', 'module'].includes(type)) {
      kind = 'state';
    }
    if (kind === null) continue;
    const text = script.textContent || '';
    if (kind === 'state' && !state.test(text.slice(0, 256))) continue;
    if (text.length > maxChars || total + text.length > maxTotal) continue;
    total += text.length;
    found.push([kind, script.id || '', text]);
  }
  return found;
}
"""
_MEDIA_SCRIPT = (
    r"""
(element) => {
  const base = document.baseURI;
"""
    + _MEDIA_HELPERS
    + r"""
  const describe = (node, self) => {
    const tag = node.localName;
    if (tag === 'img') {
      const picture = node.parentElement?.localName === 'picture' ? node.parentElement : null;
      const sources = picture
        ? [...picture.children].filter((child) => child.localName === 'source')
        : [];
      return {
        kind: 'image',
        base,
        src: node.getAttribute('src') || '',
        currentSrc: node.currentSrc || '',
        srcsets: [...sources.map((source) => source.getAttribute('srcset') || ''),
          node.getAttribute('srcset') || ''],
        layoutWidth: node.getBoundingClientRect().width,
      };
    }
    if (tag === 'svg') {
      return { kind: 'svg', markup: new XMLSerializer().serializeToString(node) };
    }
    if (tag === 'video') {
      const poster = node.getAttribute('poster');
      return poster ? { kind: 'poster', base, src: poster } : null;
    }
    if (tag === 'canvas') return { kind: 'canvas', self };
    const background = backgroundOf(node);
    return background ? { kind: 'background', base, src: background } : null;
  };
  const own = describe(element, true);
  if (own) return own;
  for (const node of element.querySelectorAll('img, svg, video, canvas')) {
    const found = describe(node, false);
    if (found) return found;
  }
  for (const node of element.querySelectorAll('*')) {
    const background = backgroundOf(node);
    if (background) return { kind: 'background', base, src: background };
  }
  return null;
}
"""
)
_LOAD_MEDIA_SCRIPT = r"""
(url) => new Promise((resolve) => {
  const image = new Image();
  image.onload = () => resolve(true);
  image.onerror = () => resolve(false);
  image.src = url;
})
"""
_VIEWPORT_SCRIPT = "() => [window.innerWidth, window.innerHeight]"
_FOCUSED_FIELD_SCRIPT = r"""
() => {
  const typed = new Set(["", "text", "search", "email", "url", "tel", "password", "number"]);
  let doc = document;
  let left = 0;
  let top = 0;
  let element = doc.activeElement;
  for (;;) {
    while (element && element.shadowRoot && element.shadowRoot.activeElement) {
      element = element.shadowRoot.activeElement;
    }
    if (!element || element.localName !== "iframe" && element.localName !== "frame") {
      break;
    }
    let inner = null;
    try {
      inner = element.contentDocument;
    } catch (error) {}
    if (!inner) {
      return null;
    }
    const box = element.getBoundingClientRect();
    left += box.left + element.clientLeft;
    top += box.top + element.clientTop;
    doc = inner;
    element = doc.activeElement;
  }
  if (!element) {
    return null;
  }
  const name = element.localName;
  const kind = name === "input" ? (element.getAttribute("type") || "").toLowerCase() : "";
  const editable =
    (name === "input" && typed.has(kind) && !element.readOnly && !element.disabled) ||
    (name === "textarea" && !element.readOnly && !element.disabled) ||
    element.isContentEditable;
  if (!editable) {
    return null;
  }
  const rect = (box) => [box.left + left, box.top + top, box.width, box.height];
  let caret = null;
  if (element.isContentEditable) {
    const selection = doc.getSelection();
    if (selection && selection.rangeCount) {
      const box = selection.getRangeAt(0).getBoundingClientRect();
      if (box.width || box.height || box.left || box.top) {
        caret = rect(box);
      }
    }
  } else {
    const style = getComputedStyle(element);
    const value = element.value || "";
    let at = value.length;
    try {
      if (typeof element.selectionEnd === "number") {
        at = Math.min(element.selectionEnd, value.length);
      }
    } catch (error) {}
    const before = kind === "password" ? "\u2022".repeat(at) : value.slice(0, at);
    const lines = name === "textarea" ? before.split("\n") : [before];
    const measure = new OffscreenCanvas(1, 1).getContext("2d");
    measure.font = style.font || `${style.fontSize} ${style.fontFamily}`;
    const line = parseFloat(style.lineHeight) || (parseFloat(style.fontSize) || 16) * 1.2;
    const box = element.getBoundingClientRect();
    const x =
      box.left + element.clientLeft + (parseFloat(style.paddingLeft) || 0) +
      measure.measureText(lines[lines.length - 1]).width - element.scrollLeft;
    const y =
      name === "textarea"
        ? box.top + element.clientTop + (parseFloat(style.paddingTop) || 0) +
          (lines.length - 1) * line - element.scrollTop
        : box.top + (box.height - line) / 2;
    caret = rect({
      left: Math.min(Math.max(x, box.left), box.right),
      top: Math.min(Math.max(y, box.top), box.bottom - Math.min(line, box.height)),
      width: 0,
      height: line,
    });
  }
  return {
    password: kind === "password",
    rect: rect(element.getBoundingClientRect()),
    caret,
  };
}
"""
_SCROLL_SCRIPT = "() => [window.scrollX, window.scrollY]"
_SAME_ELEMENTS_SCRIPT = r"""
({ known, found }) => {
  const positions = new Map();
  known.forEach((element, index) => {
    if (!positions.has(element)) positions.set(element, index);
  });
  return found.map((element) => positions.has(element) ? positions.get(element) : -1);
}
"""

_GEOMETRY_SCRIPT = r"""
({ elements, framed, shown }) => {
  const scroll = [window.scrollX, window.scrollY];
  const root = document.scrollingElement;
  const parentOf = (node) => {
    if (node.assignedSlot) return node.assignedSlot;
    if (node.parentElement) return node.parentElement;
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : null;
  };
  const transparency = new Map();
  const transparent = (node) => {
    if (node === null) return false;
    if (!transparency.has(node)) {
      transparency.set(node, Number(getComputedStyle(node).opacity) === 0
        || transparent(parentOf(node)));
    }
    return transparency.get(node);
  };
  const placements = elements.map((element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return null;
    const rect = element.getBoundingClientRect();
    const within = framed ? [scroll[0], scroll[1]] : [0, 0];
    for (let node = parentOf(element); node; node = parentOf(node)) {
      if (node === root) continue;
      within[0] += node.scrollLeft;
      within[1] += node.scrollTop;
    }
    const page = framed ? [0, 0] : scroll;
    const placement = [
      rect.left + page[0] + within[0], rect.top + page[1] + within[1],
      rect.width, rect.height, rect.left, rect.top, within[0], within[1],
    ];
    if (shown) {
      placement.push(rect.width >= 1 && rect.height >= 1
        && getComputedStyle(element).visibility === 'visible'
        && !transparent(element) ? 1 : 0);
    }
    return placement;
  });
  return [scroll, placements, [window.innerWidth, window.innerHeight]];
}
"""
_SCROLL_TOLERANCE: Final = 1.0
_NEAR_ANIMATIONS_SCRIPT = r"""
({ around, margin, maxMs }) => new Promise((resolve) => {
  const box = around.getBoundingClientRect();
  const near = (animation) => {
    const effect = animation.effect;
    const timing = effect && effect.getComputedTiming();
    if (animation.playState !== 'running' || !timing
      || !Number.isFinite(timing.endTime) || !effect.target) return false;
    const rect = effect.target.getBoundingClientRect();
    return rect.right >= box.left - margin && rect.left <= box.right + margin
      && rect.bottom >= box.top - margin && rect.top <= box.bottom + margin;
  };
  const running = around.isConnected
    ? document.getAnimations().filter(near) : [];
  if (running.length === 0) {
    resolve(true);
    return;
  }
  const limit = setTimeout(() => resolve(false), maxMs);
  Promise.all(running.map((animation) => animation.finished.catch(() => null)))
    .then(() => {
      clearTimeout(limit);
      resolve(true);
    });
})
"""

_UNCOVERED_SCRIPT = r"""
(element) => {
  const rect = element.getBoundingClientRect();
  const left = Math.max(rect.left, 0);
  const top = Math.max(rect.top, 0);
  const right = Math.min(rect.right, window.innerWidth);
  const bottom = Math.min(rect.bottom, window.innerHeight);
  if (right <= left || bottom <= top) return false;
  const root = element.getRootNode();
  const probe = typeof root.elementFromPoint === 'function' ? root : document;
  const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
  return hit !== null && (element.contains(hit) || hit.contains(element));
}
"""

_CLICKABLE_SCAN_BUDGET: Final = 20000
_LOOK_FRAME_LIMIT: Final = 16
_MIN_MARK_SIDE: Final = 4.0
_DRAG_HOLD_SECONDS: Final = (0.55, 0.75)
_DRAG_DROP_PAUSE_SECONDS: Final = (0.2, 0.35)
_NOTHING_HELD_DETAIL: Final = "no drag holds the button; drag --hold starts one"
_LOOK_SETTLE_MS: Final = 1500
_LOOK_QUIET_MS: Final = 120
_LOOK_SETTLE_SCRIPT = r"""
({ quietMs, maxMs }) => new Promise((resolve) => {
  const finite = (animation) => {
    const timing = animation.effect && animation.effect.getComputedTiming();
    return animation.playState === 'running' && timing
      && Number.isFinite(timing.endTime);
  };
  let quietTimer = null;
  const observer = new MutationObserver(() => arm());
  const limitTimer = setTimeout(() => finish(), maxMs);
  const finish = () => {
    observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(() => {
      const running = document.getAnimations().filter(finite);
      if (running.length === 0) {
        finish();
        return;
      }
      Promise.all(running.map((animation) => animation.finished.catch(() => null)))
        .then(() => arm());
    }, quietMs);
  };
  observer.observe(document, {
    subtree: true, childList: true, attributes: true, characterData: true,
  });
  arm();
})
"""
_COMPOSED_TREE_HELPERS = r"""
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const composedContains = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
"""

_ROW_TEXT_SCAN_CHARS: Final = 120
_ROW_TEXT_SCRIPT = (
    r"""
({ elements, limit }) => {
"""
    + _COMPOSED_TREE_HELPERS
    + r"""
  const controls = 'a[href], button, input, select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=combobox], '
    + '[role=textbox]';
  const holding = new Map();
  for (const element of elements) {
    for (let node = parentOf(element); node !== null; node = parentOf(node)) {
      holding.set(node, (holding.get(node) || 0) + 1);
    }
  }
  const flat = (text) => text.replace(/\s+/g, ' ').trim();
  const shown = (element) => element.checkVisibility({
    visibilityProperty: true, opacityProperty: true });
  return elements.map((element) => {
    let row = null;
    for (let node = parentOf(element); node !== null && holding.get(node) === 1;
      node = parentOf(node)) row = node;
    if (row === null) return null;
    const plain = [];
    const labels = [];
    const walker = row.ownerDocument.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    for (let text = walker.nextNode(); text !== null; text = walker.nextNode()) {
      const holder = text.parentElement;
      if (holder === null || composedContains(element, text) || !shown(holder)) continue;
      const words = flat(text.data);
      if (!words) continue;
      const control = holder.closest(controls);
      (control !== null && composedContains(row, control) ? labels : plain).push(words);
      if (plain.join(' ').length > limit) break;
    }
    return flat((plain.length > 0 ? plain : labels).join(' ')).slice(0, limit) || null;
  });
}
"""
)

_CLICKABLES_SCRIPT = (
    r"""
({ marks, limit, budget, root }) => {
"""
    + _COMPOSED_TREE_HELPERS
    + CLICKABLE_SCRIPT
    + r"""
  const pointerCursors = new Set(['pointer', 'grab', 'move']);
  const native = betakeClickable.controls;
  const pointer = (element) =>
    element !== null && pointerCursors.has(getComputedStyle(element).cursor);
  const blocking = new Set(marks.filter((mark) => !mark.disabled
    && mark.getAttribute('aria-disabled') !== 'true'));
  const holdsBlocking = new Set();
  for (const mark of blocking) {
    for (let current = mark; current !== null && !holdsBlocking.has(current);
      current = parentOf(current)) holdsBlocking.add(current);
  }
  const unrendered = (control) => {
    const box = control.getBoundingClientRect();
    const look = getComputedStyle(control);
    return box.width < 4 || box.height < 4 || look.visibility === 'hidden'
      || Number(look.opacity) === 0;
  };
  const labelsHiddenChoice = (element) => element.localName === 'label'
    && element.control !== null && element.control.matches(
      'input[type=radio], input[type=checkbox]')
    && !element.control.disabled && unrendered(element.control);
  const width = window.innerWidth;
  const height = window.innerHeight;
  const found = [];
  const foundSet = new Set();
  const insideClaimed = (element) => {
    for (let current = element; current !== null; current = parentOf(current)) {
      if (blocking.has(current) || foundSet.has(current)) return true;
    }
    return false;
  };
  const pending = [root || document.body || document.documentElement];
  let visited = 0;
  while (pending.length > 0 && found.length < limit && visited < budget) {
    const element = pending.pop();
    visited += 1;
    const light = element.children;
    for (let index = light.length - 1; index >= 0; index -= 1) pending.push(light[index]);
    if (element.shadowRoot !== null) {
      const shadow = element.shadowRoot.children;
      for (let index = shadow.length - 1; index >= 0; index -= 1) {
        pending.push(shadow[index]);
      }
    }
    if (element === root || element === document.body
      || element === document.documentElement) continue;
    const style = getComputedStyle(element);
    const clickable = (pointer(element) && !pointer(parentOf(element)))
      || betakeClickable.handles(element)
      || labelsHiddenChoice(element);
    if (!clickable) continue;
    if (element.matches(native) && !element.disabled) continue;
    if (style.visibility === 'hidden' || Number(style.opacity) === 0) continue;
    const rect = element.getBoundingClientRect();
    const left = Math.max(rect.left, 0);
    const top = Math.max(rect.top, 0);
    const right = Math.min(rect.right, width);
    const bottom = Math.min(rect.bottom, height);
    if (right - left < 8 || bottom - top < 8) continue;
    if (holdsBlocking.has(element) || insideClaimed(element)) continue;
    const scope = element.getRootNode();
    const probe = typeof scope.elementFromPoint === 'function' ? scope : document;
    const hit = probe.elementFromPoint((left + right) / 2, (top + bottom) / 2);
    if (hit === null || !(composedContains(element, hit)
      || composedContains(hit, element))) continue;
    found.push(element);
    foundSet.add(element);
  }
  return found;
}
"""
)

_INERT_SCAN_LIMIT: Final = 5000
_INERTNESS_SCRIPT = r"""
({ dialogs, explicit, limit }) => {
  const body = document.body;
  const root = document.documentElement;
  if (body === null) return { dialogs: dialogs.map(() => null), inert: 0 };
  const candidates = explicit ? dialogs : Array.from(
    document.querySelectorAll('[role=dialog], [role=alertdialog], dialog[open]'));
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none';
  const hidesSiblings = Array.from(body.children)
    .some((child) => child.getAttribute('aria-hidden') === 'true');
  const marked = nativeModal !== null || pointerless || hidesSiblings
    || document.querySelector('[inert]') !== null;
  if (!marked && candidates.length === 0) return { dialogs: [], inert: 0 };
  const shown = (element) => {
    if (!element.isConnected || element.getClientRects().length === 0) return false;
    return getComputedStyle(element).visibility !== 'hidden';
  };
  const topLevel = (element) => {
    let current = element;
    while (current.parentElement !== null && current.parentElement !== body
      && current.parentElement !== root) current = current.parentElement;
    return current;
  };
  const inert = (element) => element.closest('[inert]') !== null
    || (nativeModal !== null && !nativeModal.contains(element))
    || (hidesSiblings && topLevel(element).getAttribute('aria-hidden') === 'true')
    || (pointerless && getComputedStyle(element).pointerEvents === 'none');
  const controls = Array.from(document.querySelectorAll(
    'a[href], button, input:not([type=hidden]), select, textarea, summary, '
    + '[role=button], [role=link], [role=checkbox], [role=radio], [role=tab], '
    + '[role=menuitem], [role=option], [role=switch], [role=textbox], '
    + '[role=combobox]')).slice(0, limit).filter(shown);
  const cover = (dialog) => {
    if (!(dialog instanceof Element) || !shown(dialog) || inert(dialog)) return null;
    const escapable = dialog === nativeModal;
    const declared = escapable || dialog.getAttribute('aria-modal') === 'true';
    const behind = controls.filter((control) => !dialog.contains(control)
      && (declared || inert(control))).length;
    return behind > 0 || declared ? { inert: behind, escapable } : null;
  };
  return {
    dialogs: candidates.map(cover),
    inert: controls.filter(inert).length,
  };
}
"""


def _last_point(event: ForwardedInput) -> DriverPoint | None:
    if isinstance(event, PointerPath):
        return event.points[-1].point if event.points else None
    if isinstance(
        event, PointerMove | PointerPress | PointerTap | WheelTurn | PanGesture
    ):
        return event.point
    return None


def _inertness(value: object, dialogs: int | None) -> DriverInertness:
    if not isinstance(value, Mapping):
        raise ProtocolError(OBSERVATION_FAILED, "the browser returned invalid dialogs")
    covers = value.get("dialogs")
    inert = value.get("inert")
    if (
        not isinstance(covers, list)
        or type(inert) is not int
        or (dialogs is not None and len(covers) != dialogs)
    ):
        raise ProtocolError(OBSERVATION_FAILED, "the browser returned invalid dialogs")
    parsed: list[DriverModalCover | None] = []
    for cover in covers:
        if cover is None:
            parsed.append(None)
            continue
        if (
            not isinstance(cover, Mapping)
            or type(cover.get("inert")) is not int
            or type(cover.get("escapable")) is not bool
        ):
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned invalid dialogs"
            )
        parsed.append(DriverModalCover(cover["inert"], cover["escapable"]))
    return DriverInertness(tuple(parsed), inert)


_BEHIND_DIALOG_SCRIPT = r"""
({ dialog, targets }) => {
  const body = document.body;
  const root = document.documentElement;
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const within = (outer, node) => {
    for (let current = node; current !== null; current = parentOf(current)) {
      if (current === outer) return true;
    }
    return false;
  };
  const layer = (element) => {
    let current = element;
    while (parentOf(current) !== null && parentOf(current) !== body
      && parentOf(current) !== root) current = parentOf(current);
    return current;
  };
  const isModal = (element) => {
    try {
      return element.matches(':modal');
    } catch (error) {
      return false;
    }
  };
  const nativeModal = Array.from(document.querySelectorAll('dialog[open]'))
    .find(isModal) || null;
  const pointerless = body !== null && (getComputedStyle(body).pointerEvents === 'none'
    || getComputedStyle(root).pointerEvents === 'none');
  const behind = (target) => {
    if (!(target instanceof Element) || !target.isConnected) return false;
    if (within(dialog, target)) return false;
    if (target.closest('[inert]') !== null) return true;
    if (nativeModal !== null && !within(nativeModal, target)) return true;
    if (pointerless && getComputedStyle(target).pointerEvents === 'none') return true;
    const rect = target.getBoundingClientRect();
    const x = (rect.left + rect.right) / 2;
    const y = (rect.top + rect.bottom) / 2;
    if (rect.width === 0 || rect.height === 0 || x < 0 || y < 0
      || x >= window.innerWidth || y >= window.innerHeight) return false;
    const hit = document.elementFromPoint(x, y);
    if (hit === null || within(target, hit) || within(hit, target)) return false;
    return within(dialog, hit) || !within(layer(hit), target);
  };
  if (!(dialog instanceof Element) || !dialog.isConnected) {
    return targets.map(() => false);
  }
  return targets.map(behind);
}
"""


_SAME_ELEMENT_SCRIPT = (
    "({ target, marks }) => marks.flatMap((mark, index) =>"
    " mark === target ? [index] : [])"
)

_CLICKABLE_DETAILS_SCRIPT = (
    r"""
(elements, marks) => {
"""
    + _COMPOSED_TREE_HELPERS
    + r"""
  return {
    details: elements.map((element) => {
      const rect = element.getBoundingClientRect();
      const image = element.querySelector('img[alt]');
      const label = element.getAttribute('aria-label') || element.getAttribute('title')
        || (image && image.getAttribute('alt')) || element.innerText || '';
      const name = label.replace(/\s+/g, ' ').trim().slice(0, 80);
      return [rect.left, rect.top, rect.width, rect.height, name];
    }),
    absorbed: marks.flatMap((mark, index) =>
      elements.some((element) => composedContains(element, mark)) ? [index] : []),
  };
}
"""
)

_LABEL_CONTROL_ROLES = frozenset(
    {
        "button",
        "checkbox",
        "combobox",
        "listbox",
        "meter",
        "progressbar",
        "radio",
        "searchbox",
        "slider",
        "spinbutton",
        "status",
        "switch",
        "textbox",
    }
)
_VALUE_CARRYING_ROLES = frozenset(
    {
        "combobox",
        "listbox",
        "searchbox",
        "slider",
        "spinbutton",
        "textbox",
    }
)
_ARIA_ROLES = frozenset(
    {
        "alert",
        "alertdialog",
        "application",
        "article",
        "banner",
        "blockquote",
        "button",
        "caption",
        "cell",
        "checkbox",
        "code",
        "columnheader",
        "combobox",
        "complementary",
        "contentinfo",
        "definition",
        "deletion",
        "dialog",
        "directory",
        "document",
        "emphasis",
        "feed",
        "figure",
        "form",
        "generic",
        "grid",
        "gridcell",
        "group",
        "heading",
        "img",
        "insertion",
        "link",
        "list",
        "listbox",
        "listitem",
        "log",
        "main",
        "mark",
        "marquee",
        "math",
        "meter",
        "menu",
        "menubar",
        "menuitem",
        "menuitemcheckbox",
        "menuitemradio",
        "navigation",
        "none",
        "note",
        "option",
        "paragraph",
        "presentation",
        "progressbar",
        "radio",
        "radiogroup",
        "region",
        "row",
        "rowgroup",
        "rowheader",
        "scrollbar",
        "search",
        "searchbox",
        "separator",
        "slider",
        "spinbutton",
        "status",
        "strong",
        "subscript",
        "superscript",
        "switch",
        "tab",
        "table",
        "tablist",
        "tabpanel",
        "term",
        "textbox",
        "time",
        "timer",
        "toolbar",
        "tooltip",
        "tree",
        "treegrid",
        "treeitem",
    }
)
_AI_LINE_RE = re.compile(r"^( *)- (.*)$")
_AI_NAME_RE = re.compile(r'"((?:[^"\\]|\\.)*)"')
_AI_REF_VALUE_RE = re.compile(r"[A-Za-z][A-Za-z0-9_-]*")
_AI_NUMBER_RE = r"-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?"
_AI_BOX_RE = re.compile(rf"{_AI_NUMBER_RE}(?:,{_AI_NUMBER_RE}){{3}}")
_AI_YAML_ESCAPES = {
    '"': '"',
    "\\": "\\",
    "b": "\b",
    "f": "\f",
    "n": "\n",
    "r": "\r",
    "t": "\t",
}


def _invalid_snapshot(
    cause: SanitizedCause = SanitizedCause.INVALID_LINE_SHAPE,
) -> DriverFailureError:
    return DriverFailureError(
        DiagnosticStage.PARSING,
        cause,
        "the browser returned an invalid accessibility snapshot",
    )


@dataclasses.dataclass
class _AriaEntry:
    role: str
    name: str | None = None
    states: tuple[str, ...] = ()
    ref: str | None = None
    value: str | None = None
    children: list[_AriaEntry] = dataclasses.field(default_factory=list)


def _decode_snapshot_string(value: str) -> str:

    if not value.startswith('"'):
        return value
    if len(value) < 2 or value[-1] != '"':
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
    body = value[1:-1]
    out: list[str] = []
    index = 0
    while index < len(body):
        char = body[index]
        if char != "\\":
            if char == '"':
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            out.append(char)
            index += 1
            continue
        escape = body[index + 1 : index + 2]
        if escape in _AI_YAML_ESCAPES:
            out.append(_AI_YAML_ESCAPES[escape])
            index += 2
            continue
        width = 2 if escape == "x" else 4 if escape == "u" else 0
        digits = body[index + 2 : index + 2 + width]
        if (
            width == 0
            or len(digits) != width
            or re.fullmatch(r"[0-9a-fA-F]+", digits) is None
        ):
            raise _invalid_snapshot(SanitizedCause.INVALID_STRING_ESCAPE)
        out.append(chr(int(digits, 16)))
        index += width + 2
    return "".join(out)


def _split_marker_line(body: str) -> tuple[str, str | None, bool]:

    escaped = False
    in_quotes = False
    for index, char in enumerate(body):
        if escaped:
            escaped = False
            continue
        if char == "\\":
            escaped = True
            continue
        if char == '"':
            in_quotes = not in_quotes
        elif char == ":" and not in_quotes:
            if index + 1 == len(body):
                return body[:index], None, True
            if body[index + 1] == " ":
                value = body[index + 2 :]
                return body[:index], value or None, True
    return body, None, False


def _validate_ai_marker(marker: str, seen: set[str]) -> tuple[str, str | None]:
    name, separator, marker_value = marker.partition("=")
    if name in seen:
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
    seen.add(name)
    if marker in {
        "checked",
        "disabled",
        "expanded",
        "active",
        "invalid",
        "pressed",
        "selected",
        "aria-hidden",
    }:
        return marker, None
    if marker in {"checked=mixed", "pressed=mixed"}:
        return marker, None
    if name == "invalid" and marker_value in {"grammar", "spelling"}:
        return marker, None
    if name == "level" and re.fullmatch(r"[1-9]\d*", marker_value):
        return marker, None
    if name == "ref" and _AI_REF_VALUE_RE.fullmatch(marker_value):
        return marker, marker_value
    if marker == "cursor=pointer" and "ref" in seen:
        return marker, None
    if name == "box" and _AI_BOX_RE.fullmatch(marker_value):
        return marker, None
    if not separator:
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
    raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)


def _entry_from_key(key: str, value: str | None) -> _AriaEntry:
    if key.startswith("'") or key.endswith("'"):
        if len(key) < 2 or not (key.startswith("'") and key.endswith("'")):
            raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
        key = key[1:-1].replace("''", "'")
    role, separator, rest = key.partition(" ")
    if role not in _ARIA_ROLES and role != "iframe":
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
    if separator and not rest:
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
    name: str | None = None
    if rest.startswith('"'):
        name_match = _AI_NAME_RE.match(rest)
        if name_match is None:
            raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
        name = _decode_snapshot_string(name_match.group(0))
        rest = rest[name_match.end() :]
        if rest:
            if not rest.startswith(" "):
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            rest = rest[1:]
    elif '"' in rest:
        raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)

    markers: list[str] = []
    seen_markers: set[str] = set()
    ref: str | None = None
    while rest:
        if not rest.startswith("["):
            raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
        closing = rest.find("]")
        if closing == -1:
            raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
        marker, marker_ref = _validate_ai_marker(rest[1:closing], seen_markers)
        markers.append(marker)
        if marker_ref is not None:
            ref = marker_ref
        rest = rest[closing + 1 :]
        if rest:
            if not rest.startswith(" "):
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            rest = rest[1:]
    return _AriaEntry(
        role=role,
        name=name,
        states=tuple(
            marker
            for marker in markers
            if marker != "active" and not marker.startswith(("ref=", "cursor=", "box="))
        ),
        ref=ref,
        value=(
            None
            if role in _VALUE_CARRYING_ROLES or value is None
            else _decode_snapshot_string(value)
        ),
    )


def _parse_ai_snapshot(text: str) -> list[_AriaEntry]:

    roots: list[_AriaEntry] = []
    stack: list[tuple[int, _AriaEntry, bool]] = []
    seen_properties: dict[int, set[str]] = {}
    for line in text.split("\n"):
        if not line.strip():
            continue
        match = _AI_LINE_RE.match(line)
        if match is None:
            raise _invalid_snapshot()
        indentation = match.group(1)
        if len(indentation) % 2:
            raise _invalid_snapshot(SanitizedCause.ORPHAN_INDENTATION)
        depth = len(indentation) // 2
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if (stack and depth != stack[-1][0] + 1) or (not stack and depth != 0):
            raise _invalid_snapshot(SanitizedCause.ORPHAN_INDENTATION)
        if stack and not stack[-1][2]:
            raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
        key, value, has_separator = _split_marker_line(match.group(2))
        if key.startswith("/"):
            expected_role = {"/url": "link", "/placeholder": "textbox"}.get(key)
            if (
                expected_role is None
                or value is None
                or not stack
                or stack[-1][1].role != expected_role
            ):
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            properties = seen_properties.setdefault(id(stack[-1][1]), set())
            if key in properties:
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            properties.add(key)
            _decode_snapshot_string(value)
            continue
        if key == "text":
            if not has_separator or value is None:
                raise _invalid_snapshot(SanitizedCause.INVALID_LINE_SHAPE)
            entry = _AriaEntry(role="text", value=_decode_snapshot_string(value))
        else:
            entry = _entry_from_key(key, value)
        if stack:
            stack[-1][1].children.append(entry)
        else:
            roots.append(entry)
        stack.append((depth, entry, has_separator and value is None))
    return roots


def _unwrap_anonymous_generic(
    entries: list[_AriaEntry],
) -> list[_AriaEntry]:

    if len(entries) == 1 and entries[0].role == "generic" and entries[0].name is None:
        return entries[0].children
    return entries


_AriaRefScope = CamoufoxPage | CamoufoxFrame


@dataclass(frozen=True)
class _CamoufoxTarget:
    element: CamoufoxElement
    ref: str
    scope: _AriaRefScope | None = None


def _is_bool_matrix(value: object, rows: int, columns: int) -> bool:

    if not isinstance(value, list) or len(value) != rows:
        return False
    for row in value:
        if not isinstance(row, list) or len(row) != columns:
            return False
        if not all(isinstance(cell, bool) for cell in row):
            return False
    return True


def _contains_ref(entries: list[_AriaEntry], ref: str) -> bool:
    stack = list(reversed(entries))
    while stack:
        entry = stack.pop()
        if entry.ref == ref:
            return True
        stack.extend(reversed(entry.children))
    return False


def _embedded_scripts(found: object) -> tuple[DriverEmbeddedScript, ...]:
    kinds = {kind.value: kind for kind in EmbeddedDataKind}
    scripts: list[DriverEmbeddedScript] = []
    for item in found if isinstance(found, list) else ():
        if (
            isinstance(item, list)
            and len(item) == 3
            and item[0] in kinds
            and isinstance(item[1], str)
            and isinstance(item[2], str)
        ):
            scripts.append(DriverEmbeddedScript(kinds[item[0]], item[1], item[2]))
    return tuple(scripts)


async def _target_is_detached(page: CamoufoxPage, target: _CamoufoxTarget) -> bool:

    try:
        connected = await target.element.evaluate("element => element.isConnected")
    except Exception:  # noqa: BLE001
        try:
            text = await page.aria_snapshot(mode="ai", timeout=engine_timeout_ms())
            return not _contains_ref(_parse_ai_snapshot(text), target.ref)
        except Exception:  # noqa: BLE001
            return False
    return connected is False


async def _document_was_replaced(root: CamoufoxElement | None) -> bool:
    if root is None:
        return False
    try:
        connected = await root.evaluate("element => element.isConnected")
    except Exception as error:  # noqa: BLE001
        return _is_page_level_error(error)
    return connected is not True


async def _raise_observation_error(
    error: Exception,
    *,
    page: CamoufoxPage,
    failure_detail: str,
    target: _CamoufoxTarget | None = None,
) -> NoReturn:

    if isinstance(error, ProtocolError):
        raise error
    _raise_if_timeout(error)
    if target is not None and await _target_is_detached(page, target):
        raise ProtocolError(STALE_REF, "element is detached") from error
    if _is_page_level_error(error):
        raise DriverFailureError(
            DiagnosticStage.TRANSPORT,
            SanitizedCause.ENGINE_PAGE_FAILURE,
            failure_detail,
            OBSERVATION_FAILED,
        ) from error
    raise DriverFailureError(
        DiagnosticStage.TRANSPORT,
        SanitizedCause.ENGINE_TRANSPORT_FAILURE,
        failure_detail,
    ) from error


async def _raise_input_error(
    error: Exception,
    *,
    target: _CamoufoxTarget,
    after_boundary: bool,
    invalid_detail: str,
) -> NoReturn:
    if isinstance(error, ProtocolError):
        raise error
    _raise_if_timeout(error)
    if _is_target_closed(error):
        raise error
    try:
        connected = await target.element.evaluate("element => element.isConnected")
    except Exception:  # noqa: BLE001
        raise error from None
    if connected is False:
        raise ProtocolError(STALE_REF, "element is detached") from error
    if not after_boundary and _is_page_level_error(error):
        raise invalid_target(invalid_detail) from None
    raise error


_INVALID_INPUT_TARGET_DETAIL = "the element cannot receive this input"
_INVALID_CHECK_TARGET_DETAIL = "check and uncheck require a checkbox or radio button"
_INVALID_SELECT_TARGET_DETAIL = "select requires a native <select> element"
_NO_FILE_CHOOSER_DETAIL = "the element is no file input and opened no file chooser"
_FILE_CHOOSER_WAIT_MS: Final = 3_000

_FILE_INPUT_SCRIPT = r"""
(element) => {
  const control = element.localName === 'label' ? element.control : element;
  return !!control && control.localName === 'input'
    && control.namespaceURI === 'http://www.w3.org/1999/xhtml'
    && control.type === 'file';
}
"""

_NATIVE_SELECT_SCRIPT = r"""
(element) => element.localName === 'select'
  && element.namespaceURI === 'http://www.w3.org/1999/xhtml'
"""

_EDITABLE_INPUT_STATES = ("visible", "enabled", "editable")
_ENABLED_INPUT_STATES = ("visible", "enabled")
_POINTER_INPUT_STATES = ("visible", "enabled", "stable")
_HOVER_INPUT_STATES = ("visible", "stable")
_ELEMENT_SCROLL_STATES = ("visible", "stable")
_UNCHANGED_CHOICE_DETAIL = "pressing Space did not change the control's state"

_HIDDEN_CHOICE_SCRIPT = r"""
(element) => {
  if (element.localName !== 'input'
    || element.namespaceURI !== 'http://www.w3.org/1999/xhtml'
    || (element.type !== 'checkbox' && element.type !== 'radio')) return null;
  const style = getComputedStyle(element);
  const box = element.getBoundingClientRect();
  const hidden = style.opacity === '0' || style.pointerEvents === 'none'
    || box.width < 2 || box.height < 2;
  return hidden ? element.type : null;
}
"""


async def _hidden_choice(element: CamoufoxElement) -> str | None:
    kind = await element.evaluate(_HIDDEN_CHOICE_SCRIPT)
    return (
        kind if isinstance(kind, str) and kind in _UNREFERENCED_CHOICE_ROLES else None
    )


async def _press_choice(element: CamoufoxElement, checked: bool | None) -> None:
    if checked is not None and await element.evaluate("e => e.checked") is checked:
        return
    await element.press("Space", timeout=engine_timeout_ms())
    if checked is not None and await element.evaluate("e => e.checked") is not checked:
        raise invalid_target(_UNCHANGED_CHOICE_DETAIL)


async def _wait_for_element_states(element: CamoufoxElement, *states: str) -> None:
    loop = asyncio.get_running_loop()
    give_up_at = loop.time() + engine_timeout_ms(TARGET_READY_GRACE_MS) / 1000
    for state in states:
        try:
            await element.wait_for_element_state(
                state, timeout=max(1, math.ceil((give_up_at - loop.time()) * 1000))
            )
        except Exception as error:
            if state not in UNREADY_DETAILS or not _is_engine_timeout(error):
                raise
            raise unready_target(UNREADY_DETAILS[state]) from None


async def _clickable_point(element: CamoufoxElement) -> Point | None:
    box = _driver_box(await element.bounding_box())
    if box is None:
        return None
    return Point(math.floor(box.x + box.width / 2), math.floor(box.y + box.height / 2))


async def _wait_until_pointer_ready(element: CamoufoxElement, *states: str) -> None:
    await _wait_for_element_states(element, *states)
    await element.scroll_into_view_if_needed(timeout=engine_timeout_ms())
    loop = asyncio.get_running_loop()
    deadline = loop.time() + engine_timeout_ms(TARGET_READY_GRACE_MS) / 1000
    while await element.evaluate(_UNCOVERED_SCRIPT) is not True:
        if loop.time() >= deadline:
            raise unready_target(COVERED_REF_DETAIL)
        await asyncio.sleep(_WAIT_POLL_SECONDS)


async def _prepare_select(element: CamoufoxElement) -> None:
    if await element.evaluate(_NATIVE_SELECT_SCRIPT) is not True:
        raise invalid_target(_INVALID_SELECT_TARGET_DETAIL)
    await _wait_for_element_states(element, *_ENABLED_INPUT_STATES)


_SEGMENTS_SCRIPT = r"""
(element) => {
  if (element.localName !== 'input'
    || !['date', 'time', 'datetime-local'].includes(element.type)) return null;
  const order = options => new Intl.DateTimeFormat(undefined, options)
    .formatToParts(Date.now()).map(part => part.type);
  const options = {};
  if (element.type !== 'date') {
    options.hour = options.minute = 'numeric';
    options.hour12 = new Intl.DateTimeFormat(undefined, { hour: 'numeric' })
      .resolvedOptions().hour12;
  }
  if (element.type !== 'time') options.year = options.month = options.day = 'numeric';
  return {
    type: element.type,
    value: element.value,
    min: element.getAttribute('min'),
    defaultValue: element.getAttribute('value'),
    step: element.getAttribute('step'),
    minutes: order(options),
    seconds: order(element.type === 'date' ? options : { ...options, second: 'numeric' }),
  };
}
"""


async def _segment_keys(element: CamoufoxElement, text: str) -> str | None:
    facts = SegmentFacts.of(await element.evaluate(_SEGMENTS_SCRIPT))
    if facts is None:
        return None
    return segment_keys(facts.kind, text, facts.segments())


_FOCUS_MOVED_DETAIL = (
    "focusing the field moved focus to another element, so no keys were sent; "
    "run look again"
)

_FIELD_CENTRE_SCRIPT = r"""
(element) => {
  const box = element.getBoundingClientRect();
  return [box.left + box.width / 2, box.top + box.height / 2];
}
"""

_TYPING_FOCUS_SCRIPT = r"""
(element, [x, y]) => {
  const parentOf = (node) => node.assignedSlot || node.parentElement
    || (node.parentNode && node.parentNode.host) || null;
  const holds = (outer, inner) => {
    for (let node = inner; node; node = parentOf(node)) if (node === outer) return true;
    return false;
  };
  const textTypes = ['text', 'search', 'url', 'tel', 'email', 'password', 'number'];
  const segmentedTypes = ['date', 'time', 'datetime-local'];
  const kindOf = (found) => {
    if (found.isContentEditable || found.localName === 'textarea') return 'text';
    if (found.localName !== 'input') return null;
    if (textTypes.includes(found.type)) return 'text';
    return segmentedTypes.includes(found.type) ? 'segments' : null;
  };
  const editable = (found) => found.isContentEditable
    || (!found.readOnly && kindOf(found) !== null);
  const document = element.ownerDocument;
  let active = document.activeElement;
  while (active && active.shadowRoot && active.shadowRoot.activeElement) {
    active = active.shadowRoot.activeElement;
  }
  if (element.isConnected && document.hasFocus() && holds(element, active)) {
    return 'target';
  }
  const missed = element.isConnected ? 'missed' : 'detached';
  if (!document.hasFocus() || !active || !editable(active)
    || kindOf(active) !== kindOf(element)) return missed;
  let hit = document.elementFromPoint(x, y);
  while (hit && hit.shadowRoot) {
    const inner = hit.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === hit) break;
    hit = inner;
  }
  let combobox = null;
  for (let node = element.isConnected ? element : null; node; node = parentOf(node)) {
    if (node.getAttribute && node.getAttribute('role') === 'combobox') {
      combobox = node;
      break;
    }
  }
  const popups = combobox
    ? ['aria-controls', 'aria-owns']
      .flatMap((name) => (combobox.getAttribute(name) || '').split(/\s+/).filter(Boolean))
      .map((id) => combobox.getRootNode().getElementById(id))
    : [];
  const held = [combobox, ...popups].some((part) => part && holds(part, active));
  return (hit && holds(active, hit)) || held ? 'replacement' : missed;
}
"""

_FOCUSED_ELEMENT_SCRIPT = r"""
(element) => {
  let active = element.ownerDocument.activeElement;
  while (active && active.shadowRoot && active.shadowRoot.activeElement) {
    active = active.shadowRoot.activeElement;
  }
  return active;
}
"""


async def _typing_element(
    element: CamoufoxElement,
) -> tuple[CamoufoxElement, bool]:
    centre = await element.evaluate(_FIELD_CENTRE_SCRIPT)
    await element.focus()
    verdict = await element.evaluate(_TYPING_FOCUS_SCRIPT, centre)
    if verdict == "target":
        return element, False
    if verdict == "detached":
        raise ProtocolError(STALE_REF, "element is detached")
    if verdict == "replacement":
        replacement = (
            await element.evaluate_handle(_FOCUSED_ELEMENT_SCRIPT)
        ).as_element()
        if replacement is not None:
            return replacement, True
    raise invalid_target(_FOCUS_MOVED_DETAIL)


async def _append_text(element: CamoufoxElement, text: str) -> None:

    end_key = "Meta+ArrowDown" if sys.platform == "darwin" else "Control+End"
    await element.press(end_key, timeout=engine_timeout_ms())
    await element.type(text, timeout=engine_timeout_ms())


_WHEEL_POINT_HELPERS = r"""
  const wheelSearchStep = 24;
  const wheelAimMargin = 0.15;
  const [wheelDepthLow, wheelDepthHigh] = [6, 40];
  const wheelSweepStep = 8;
  const wheelSweep = (horizontal, sign, distance) =>
    horizontal ? [sign * distance, 0] : [0, sign * distance];
  const wheelPoint = (area, routes, pointer, aim, [sweepX, sweepY]) => {
    if (area.right < area.left || area.bottom < area.top) return null;
    const inArea = ([x, y]) => x >= area.left && x <= area.right
      && y >= area.top && y <= area.bottom;
    const routesAt = ([x, y]) => {
      const target = deepestElementFromPoint(x, y);
      return Boolean(target && routes(target));
    };
    const sweepLength = Math.hypot(sweepX, sweepY);
    const keepsRouting = (point) => {
      if (!routesAt(point)) return false;
      for (let along = wheelSweepStep; along <= sweepLength; along += wheelSweepStep) {
        const passing = [point[0] + sweepX / sweepLength * along,
                         point[1] + sweepY / sweepLength * along];
        if (!inArea(passing)) return true;
        if (!routesAt(passing)) return false;
      }
      return true;
    };
    const rests = pointer && inArea(pointer);
    if (rests && keepsRouting(pointer)) {
      return { point: pointer, still: true };
    }
    const depth = (share) => wheelDepthLow + (wheelDepthHigh - wheelDepthLow) * share;
    const aimed = (from, to, share) => from
      + (to - from) * (wheelAimMargin + (1 - 2 * wheelAimMargin) * share);
    const into = (value, from, to, share) => {
      if (value >= from && value <= to) return value;
      const inset = Math.min((to - from) / 2, depth(share));
      return value < from ? from + inset : to - inset;
    };
    const [x, y] = pointer
      ? [into(pointer[0], area.left, area.right, aim[0]),
         into(pointer[1], area.top, area.bottom, aim[1])]
      : [aimed(area.left, area.right, aim[0]), aimed(area.top, area.bottom, aim[1])];
    const candidates = [];
    for (let row = Math.ceil((area.top - y) / wheelSearchStep);
         y + row * wheelSearchStep <= area.bottom; row++) {
      for (let column = Math.ceil((area.left - x) / wheelSearchStep);
           x + column * wheelSearchStep <= area.right; column++) {
        candidates.push([x + column * wheelSearchStep, y + row * wheelSearchStep]);
      }
    }
    const distance = ([cx, cy]) => Math.hypot(cx - x, cy - y);
    candidates.sort((first, second) => distance(first) - distance(second));
    const whole = ([cx, cy]) => [Math.floor(cx), Math.floor(cy)];
    const inside = candidates.map(whole).filter(inArea);
    const clear = inside.find(keepsRouting);
    if (!clear && rests && routesAt(pointer)) {
      return { point: pointer, still: true };
    }
    const routed = clear || inside.find(routesAt);
    if (!routed) return null;
    const fits = clear ? keepsRouting : routesAt;
    const reach = distance(routed);
    const beyond = reach > 0 && [depth(aim[2]), depth(aim[2]) / 2]
      .map((extra) => whole([routed[0] + (routed[0] - x) / reach * extra,
                             routed[1] + (routed[1] - y) / reach * extra]))
      .find((point) => inArea(point) && fits(point));
    return { point: beyond || routed, still: false };
  };
"""

_PAGE_SCROLL_POINT_SCRIPT = (
    r"""
({ horizontal, sign, distance, pointer, aim }) => {
  const documentScroller = document.scrollingElement;
  const root = document.documentElement;
  const width = Math.floor(root.clientWidth);
  const height = Math.floor(root.clientHeight);
  const inset = 2;
  if (!documentScroller || width <= inset * 2 || height <= inset * 2) {
    throw new Error('page has no usable scroll viewport');
  }

  const scrollableOverflow = new Set(['auto', 'scroll', 'overlay']);
  const deepestElementFromPoint = (x, y) => {
    let target = document.elementFromPoint(x, y);
    while (target && target.shadowRoot) {
      const innerTarget = target.shadowRoot.elementFromPoint(x, y);
      if (!innerTarget || innerTarget === target) break;
      target = innerTarget;
    }
    return target;
  };
  const parentOrShadowHost = (element) => {
    if (element.parentElement) return element.parentElement;
    const rootNode = element.getRootNode();
    return rootNode instanceof ShadowRoot ? rootNode.host : null;
  };
  const routesToInnerScroller = (target) => {
    for (let element = target; element; element = parentOrShadowHost(element)) {
      if (element === documentScroller) return false;
      if (['iframe', 'frame', 'object', 'embed'].includes(element.localName)) {
        return true;
      }
      const style = getComputedStyle(element);
      if (horizontal && scrollableOverflow.has(style.overflowX)
          && element.scrollWidth > element.clientWidth) {
        return true;
      }
      if (!horizontal && scrollableOverflow.has(style.overflowY)
          && element.scrollHeight > element.clientHeight) {
        return true;
      }
    }
    return true;
  };
"""
    + _WHEEL_POINT_HELPERS
    + r"""
  const area = {
    left: inset, top: inset, right: width - inset - 1, bottom: height - inset - 1,
  };
  const found = wheelPoint(
    area, (target) => !routesToInnerScroller(target), pointer, aim,
    wheelSweep(horizontal, sign, distance));
  if (!found) {
    throw new Error('page has no visible point routed to the document scroller');
  }
  return found;
}
"""
)


@dataclass(frozen=True)
class _WheelSpot:
    point: Point
    still: bool


def _wheel_spot(value: object) -> _WheelSpot:
    point = value.get("point") if isinstance(value, Mapping) else None
    still = value.get("still") if isinstance(value, Mapping) else None
    if (
        not isinstance(point, Sequence)
        or isinstance(point, (str, bytes))
        or len(point) != 2
        or not all(type(item) in (int, float) for item in point)
        or not isinstance(still, bool)
    ):
        raise RuntimeError("the browser returned an invalid wheel point")
    return _WheelSpot(Point(float(point[0]), float(point[1])), still)


def _wheel_aim(pointer: Point | None, rng: random.Random) -> dict[str, object]:
    return {
        "pointer": (
            None if pointer is None else [math.floor(pointer.x), math.floor(pointer.y)]
        ),
        "aim": [rng.random(), rng.random(), rng.random()],
    }


async def _page_scroll_point(
    page: CamoufoxPage,
    horizontal: bool,
    sign: int,
    distance: int,
    aiming: Mapping[str, object],
) -> _WheelSpot:
    found = await page.evaluate(
        _PAGE_SCROLL_POINT_SCRIPT,
        {"horizontal": horizontal, "sign": sign, "distance": distance, **aiming},
    )
    return _wheel_spot(found)


_SCROLL_BUDGET_SECONDS: Final = 4.0
_SCROLL_EVENTS_PER_BURST: Final = 24
_SCROLL_STEP_PX: Final = 100.0
_SCROLL_STEP_VIEW_SHARE: Final = 0.8
_SCROLL_STEP_JITTER: Final = (0.75, 1.25)
_SCROLL_EVENT_GAP_SECONDS: Final = (0.016, 0.045)
_SCROLL_FLICK_EVENTS: Final = (5, 9)
_SCROLL_FLICK_PAUSE_SECONDS: Final = (0.12, 0.26)
_SCROLL_POLL_SECONDS: Final = 0.025
_SCROLL_QUIET_SECONDS: Final = 0.12
_SCROLL_PATIENCE_SECONDS: Final = 1.0
_SCROLL_SETTLE_MAX_SECONDS: Final = 2.0
_SCROLL_ROOM_TOLERANCE_PX: Final = 1.0
_WHEEL_TRANSACTION_SECONDS: Final = 1.5
_PAGE_WHEEL: Final = "page"
_SCROLLER_SCAN_LIMIT: Final = 5000
_PAGE_WHEEL_MISROUTED: Final = "page wheel did not reach the document scroller"


def _scroll_sign(direction: ScrollDirection) -> int:
    return -1 if direction in (ScrollDirection.UP, ScrollDirection.LEFT) else 1


def _scroll_horizontal(direction: ScrollDirection) -> bool:
    return direction in (ScrollDirection.LEFT, ScrollDirection.RIGHT)


_SCROLLER_HELPERS = r"""
  const root = document.scrollingElement || document.documentElement;
  const scrollableOverflow = new Set(['auto', 'scroll', 'overlay']);
  const lockedOverflow = new Set(['hidden', 'clip']);
  const overflowOf = (node) => {
    const style = getComputedStyle(node);
    return horizontal ? style.overflowX : style.overflowY;
  };
  const room = (node) => horizontal
    ? node.scrollWidth - node.clientWidth : node.scrollHeight - node.clientHeight;
  const position = (node) => horizontal ? node.scrollLeft : node.scrollTop;
  const htmlOverflow = overflowOf(document.documentElement);
  const bodyPropagates = htmlOverflow === 'visible';
  const viewportOverflow = bodyPropagates && document.body
    ? overflowOf(document.body) : htmlOverflow;
  const rootScrolls = room(root) >= 1 && !lockedOverflow.has(viewportOverflow);
  const scrolls = (node) => {
    if (node === root) return rootScrolls;
    if (node === document.documentElement) return false;
    if (node === document.body && bodyPropagates) return false;
    return scrollableOverflow.has(overflowOf(node)) && room(node) >= 1;
  };
  const parentOf = (node) => {
    if (node.assignedSlot) return node.assignedSlot;
    if (node.parentElement) return node.parentElement;
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : null;
  };
"""

_SCROLLER_SCRIPT = (
    r"""
(element, [horizontal, limit]) => {
  if (!element.isConnected) throw new Error('detached');
"""
    + _SCROLLER_HELPERS
    + r"""
  const visibleArea = (node) => {
    const rect = node.getBoundingClientRect();
    const width = Math.min(rect.right, innerWidth) - Math.max(rect.left, 0);
    const height = Math.min(rect.bottom, innerHeight) - Math.max(rect.top, 0);
    return width > 0 && height > 0 ? width * height : 0;
  };
  if (element === root || element === document.documentElement
      || element === document.body) {
    return rootScrolls ? root : null;
  }
  for (let node = element; node; node = parentOf(node)) {
    if (node === root || node === document.documentElement) break;
    if (scrolls(node)) return node;
  }
  const half = visibleArea(element) / 2;
  let best = null;
  let bestArea = 0;
  const walker = document.createTreeWalker(element, NodeFilter.SHOW_ELEMENT);
  for (let node = walker.nextNode(), seen = 0; node && seen < limit;
       node = walker.nextNode(), seen += 1) {
    if (!scrolls(node)) continue;
    const area = visibleArea(node);
    if (area > bestArea && area >= half) {
      best = node;
      bestArea = area;
    }
  }
  if (best) return best;
  return rootScrolls ? root : null;
}
"""
)

_SCROLL_ROUTE_SCRIPT = (
    r"""
(scroller, { ref, horizontal, sign, distance, box, pointer, aim }) => {
"""
    + _SCROLLER_HELPERS
    + r"""
  const holds = (outer, inner) => {
    for (let node = inner; node; node = parentOf(node)) {
      if (node === outer) return true;
    }
    return false;
  };
  const canMove = (node) => sign < 0 ? position(node) > 0
    : position(node) < room(node) - 0.5;
  const deepestElementFromPoint = (x, y) => {
    let target = document.elementFromPoint(x, y);
    while (target && target.shadowRoot) {
      const innerTarget = target.shadowRoot.elementFromPoint(x, y);
      if (!innerTarget || innerTarget === target) break;
      target = innerTarget;
    }
    return target;
  };
  const routes = (target) => {
    for (let node = target; node; node = parentOf(node)) {
      if (node === scroller) return true;
      if (node === root || node === document.documentElement) return false;
      if (['iframe', 'frame', 'object', 'embed'].includes(node.localName)) {
        return false;
      }
      if (scrolls(node) && canMove(node)) return false;
    }
    return scroller === root;
  };
  const clip = (area, rect) => ({
    left: Math.max(area.left, rect.left),
    top: Math.max(area.top, rect.top),
    right: Math.min(area.right, rect.right),
    bottom: Math.min(area.bottom, rect.bottom),
  });
"""
    + _WHEEL_POINT_HELPERS
    + r"""
  const inset = 2;
  let area = {
    left: inset,
    top: inset,
    right: document.documentElement.clientWidth - inset - 1,
    bottom: document.documentElement.clientHeight - inset - 1,
  };
  if (scroller !== root) area = clip(area, scroller.getBoundingClientRect());
  const refRect = ref.getBoundingClientRect();
  if (holds(scroller, ref)) area = clip(area, refRect);
  const [dx, dy] = [box.x - refRect.left, box.y - refRect.top];
  const local = pointer && [pointer[0] - dx, pointer[1] - dy];
  const found = wheelPoint(
    area, routes, local, aim, wheelSweep(horizontal, sign, distance));
  if (!found) return null;
  return {
    point: found.still ? pointer : [found.point[0] + dx, found.point[1] + dy],
    still: found.still,
  };
}
"""
)

_STRANDED_SCRIPT = r"""
(element) => {
  const containment = /\b(layout|paint|strict|content)\b/;
  const willChange = /\b(transform|perspective|filter|translate|rotate|scale)\b/;
  const holdsFixed = (style) => style.transform !== 'none'
    || style.translate !== 'none' || style.rotate !== 'none' || style.scale !== 'none'
    || style.perspective !== 'none' || style.filter !== 'none'
    || style.backdropFilter !== 'none' || style.containerType !== 'normal'
    || containment.test(style.contain) || willChange.test(style.willChange);
  const parentOf = (node) => {
    if (node.assignedSlot) return node.assignedSlot;
    if (node.parentElement) return node.parentElement;
    const parent = node.parentNode;
    return parent instanceof ShadowRoot ? parent.host : null;
  };
  let fixed = null;
  for (let up = element; up && up !== document.documentElement; up = parentOf(up)) {
    const style = getComputedStyle(up);
    if (fixed && holdsFixed(style)) fixed = null;
    if (!fixed && style.position === 'fixed') fixed = up;
  }
  if (!fixed) return false;
  const rect = fixed.getBoundingClientRect();
  const width = Math.min(rect.right, innerWidth) - Math.max(rect.left, 0);
  const height = Math.min(rect.bottom, innerHeight) - Math.max(rect.top, 0);
  return width <= 0 || height <= 0;
}
"""

_SCROLL_STATE_BODY = r"""
  if (!scroller || !scroller.isConnected) throw new Error('the scroller is gone');
  return horizontal
    ? [scroller.scrollLeft, scroller.scrollWidth - scroller.clientWidth,
       scroller.clientWidth]
    : [scroller.scrollTop, scroller.scrollHeight - scroller.clientHeight,
       scroller.clientHeight];
"""
_SCROLL_STATE_SCRIPT = "(scroller, horizontal) => {" + _SCROLL_STATE_BODY + "}"
_PAGE_SCROLL_STATE_SCRIPT = (
    "(horizontal) => { const scroller = document.scrollingElement;"
    + _SCROLL_STATE_BODY
    + "}"
)


@dataclass(frozen=True)
class _ScrollState:
    position: float
    limit: float
    size: float


@dataclass(frozen=True)
class _ScrollRoute:
    handle: CamoufoxHandle
    scroller: CamoufoxElement
    spot: _WheelSpot | None


def _scroll_state(value: object) -> _ScrollState:
    if (
        not isinstance(value, list)
        or len(value) != 3
        or not all(type(item) in (int, float) and math.isfinite(item) for item in value)
    ):
        raise RuntimeError("the browser returned an invalid scroll state")
    return _ScrollState(float(value[0]), max(0.0, float(value[1])), float(value[2]))


async def _scroll_route(
    element: CamoufoxElement,
    horizontal: bool,
    sign: int,
    distance: int,
    aiming: Mapping[str, object],
) -> _ScrollRoute | None:
    box = _driver_box(await element.bounding_box())
    if box is None:
        raise invalid_target("the element has no visible box")
    handle = await element.evaluate_handle(
        _SCROLLER_SCRIPT, [horizontal, _SCROLLER_SCAN_LIMIT]
    )
    scroller = handle.as_element()
    if scroller is None:
        await handle.dispose()
        return None
    try:
        found = await scroller.evaluate(
            _SCROLL_ROUTE_SCRIPT,
            {
                "ref": element,
                "horizontal": horizontal,
                "sign": sign,
                "distance": distance,
                "box": {"x": box.x, "y": box.y},
                **aiming,
            },
        )
        spot = None if found is None else _wheel_spot(found)
    except BaseException:
        await handle.dispose()
        raise
    return _ScrollRoute(handle, scroller, spot)


async def _visible_scroll_route(
    element: CamoufoxElement,
    horizontal: bool,
    sign: int,
    distance: int,
    aiming: Callable[[], Mapping[str, object]],
) -> _ScrollRoute | None:
    route = await _scroll_route(element, horizontal, sign, distance, aiming())
    if route is None or route.spot is not None:
        return route
    await route.handle.dispose()
    if await element.evaluate(_STRANDED_SCRIPT) is True:
        raise invalid_target(FIXED_OUT_OF_VIEW_DETAIL)
    await element.scroll_into_view_if_needed(timeout=engine_timeout_ms())
    route = await _scroll_route(element, horizontal, sign, distance, aiming())
    if route is None or route.spot is not None:
        return route
    await route.handle.dispose()
    raise invalid_target(UNROUTED_SCROLL_DETAIL)


async def _settled_scroll(
    read: Callable[[], Awaitable[object]], origin: float, *, patient: bool
) -> _ScrollState:
    loop = asyncio.get_running_loop()
    begun = loop.time()
    changed = begun
    state = _scroll_state(await read())
    while True:
        now = loop.time()
        moved = abs(state.position - origin) >= _SCROLL_ROOM_TOLERANCE_PX
        quiet = now - changed >= _SCROLL_QUIET_SECONDS
        if now - begun >= _SCROLL_SETTLE_MAX_SECONDS or (
            quiet and (moved or not patient or now - begun >= _SCROLL_PATIENCE_SECONDS)
        ):
            return state
        await asyncio.sleep(_SCROLL_POLL_SECONDS)
        current = _scroll_state(await read())
        if current != state:
            changed = loop.time()
        state = current


_INPUT_TYPE_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  if (element.tagName !== 'INPUT') return null;
  const type = element.getAttribute('type');
  return (type && type.trim()) ? type.trim().toLowerCase() : 'text';
}
"""

_VALUE_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  let type = null;
  if (tag === 'input') {
    const raw = element.getAttribute('type');
    type = (raw && raw.trim()) ? raw.trim().toLowerCase() : 'text';
  }
  if (tag === 'select') {
    const selected = element.selectedOptions && element.selectedOptions[0];
    return { type, value: selected ? String(selected.value) : '' };
  }
  if (tag === 'input' || tag === 'textarea') {
    return { type, value: element.value == null ? '' : String(element.value) };
  }
  return { type, value: null };
}
"""

_ATTRIBUTE_SCRIPT = r"""
(element, name) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  let type = null;
  if (tag === 'input') {
    const raw = element.getAttribute('type');
    type = (raw && raw.trim()) ? raw.trim().toLowerCase() : 'text';
  }
  const value = element.getAttribute(name);
  return { type, value: value === null ? null : String(value) };
}
"""

_LINK_URL_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const tag = element.tagName.toLowerCase();
  if (tag !== 'a' && tag !== 'area') return null;
  if (!element.hasAttribute('href')) return null;
  return element.href;
}
"""

_SETTLE_SCRIPT = r"""
({ quietMs, maxMs }) => new Promise((resolve) => {
  let quietTimer = null;
  let observer = null;
  const finish = () => {
    if (observer !== null) observer.disconnect();
    clearTimeout(quietTimer);
    clearTimeout(limitTimer);
    resolve(null);
  };
  const limitTimer = setTimeout(finish, maxMs);
  const arm = () => {
    clearTimeout(quietTimer);
    quietTimer = setTimeout(finish, quietMs);
  };
  const begin = () => {
    observer = new MutationObserver(arm);
    observer.observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      characterData: true,
    });
    arm();
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', begin, { once: true });
  } else {
    begin();
  }
})
"""

_FRAME_NAVIGATION_KEY = "betakeFrameNavigation"
_FRAME_NAVIGATION_WATCH_SCRIPT = r"""
(key) => {
  if (globalThis[key]) {
    globalThis[key].navigations = 0;
    return;
  }
  const watch = { navigations: 0 };
  globalThis[key] = watch;
  if (typeof navigation === 'undefined') return;
  navigation.addEventListener('navigate', (event) => {
    if (!event.destination.sameDocument && event.downloadRequest === null) {
      watch.navigations += 1;
    }
  });
  const ended = () => {
    watch.navigations = 0;
  };
  navigation.addEventListener('navigateerror', ended);
  navigation.addEventListener('currententrychange', ended);
}
"""
_FRAME_NAVIGATIONS_SCRIPT = r"""
(key) => new Promise((resolve) => requestAnimationFrame(() => {
  const watch = globalThis[key];
  resolve(watch ? watch.navigations : 0);
}))
"""
_ABANDONED_NAVIGATION_FAILURE = "NS_BINDING_ABORTED"
_WAIT_POLL_SECONDS = 0.1
_PAGE_TEXT_FAILURE_DETAIL = "rendered page text could not be read"
_DOWNLOAD_START_GRACE_MS = 2_000
_PAGE_DATA_WAIT_SECONDS = 1.0
_MEDIA_RESPONSE_WAIT_SECONDS = 2.0
_CANCELLED_PAGE_CLOSE_TIMEOUT_SECONDS = 1.0
_FRAME_READY_TIMEOUT_MS = 1_000
_REF_RESOLVE_TIMEOUT_MS = 1_000
_NAME_SNAPSHOT_DEPTH: Final = 1
_UNREFERENCED_CHOICE_ROLES: Final = frozenset({"checkbox", "radio"})

_UNREFERENCED_CHOICES_SCRIPT = r"""
({ found, known }) => found.map((element) => element.isConnected
  && !known.includes(element)
  && element.ownerDocument.querySelector('[aria-owns]') === null)
"""

_ELEMENT_PATHS_SCRIPT = r"""
(elements) => elements.map((element) => {
  const document = element.ownerDocument;
  if (!element.isConnected || element.getRootNode() !== document) return null;
  const steps = [];
  for (let node = element; node !== document.documentElement;) {
    const parent = node.parentElement;
    if (parent === null) return null;
    steps.push(`*[${Array.prototype.indexOf.call(parent.children, node) + 1}]`);
    node = parent;
  }
  return ['/*', ...steps.reverse()].join('/');
})
"""

_ELEMENTS_AT_PATHS_SCRIPT = r"""
({ elements, paths }) => elements.map((element, index) => {
  const path = paths[index];
  if (typeof path !== 'string' || !element.isConnected) return false;
  const document = element.ownerDocument;
  return document.evaluate(
    path, document, null, XPathResult.FIRST_ORDERED_NODE_TYPE, null,
  ).singleNodeValue === element;
})
"""


class _FrameNavigationWatch:
    def __init__(self, frame: CamoufoxFrame) -> None:
        self.frame = frame
        self.abandoned = 0
        self._requested_urls: set[str] = set()

    def request_started(self, frame: object, request: Any) -> None:
        if self._navigates_frame(frame, request):
            self._requested_urls.add(request.url)

    def request_failed(self, frame: object, request: Any) -> None:
        if (
            self._navigates_frame(frame, request)
            and request.failure == _ABANDONED_NAVIGATION_FAILURE
        ):
            self.abandoned += 1

    def download_started(self, url: str) -> None:
        if url in self._requested_urls:
            self.abandoned += 1

    def _navigates_frame(self, frame: object, request: Any) -> bool:
        return frame == self.frame and bool(request.is_navigation_request())


class _ObservationFailure(Exception):
    failure: ObservationAdapterFailure

    def __init__(self, failure: ObservationAdapterFailure) -> None:
        self.failure = ObservationAdapterFailure(failure)
        super().__init__()


@dataclasses.dataclass
class _ScopeEntries:
    scope: _AriaRefScope
    roots: list[_AriaEntry]
    whole: bool
    entries: list[tuple[_AriaEntry, _AriaEntry | None]] = dataclasses.field(
        default_factory=list
    )


@dataclasses.dataclass
class _Resolution:
    groups: list[_ScopeEntries]
    ordered: list[tuple[_AriaRefScope, _AriaEntry]] = dataclasses.field(
        default_factory=list
    )
    targets: dict[int, _CamoufoxTarget] = dataclasses.field(default_factory=dict)
    frames: dict[int, tuple[_CamoufoxTarget, CamoufoxFrame] | None] = dataclasses.field(
        default_factory=dict
    )


async def _resolve_entries(
    roots: list[_AriaEntry],
    scope: _AriaRefScope,
    wanted: Callable[[_AriaEntry], bool],
    *,
    whole: bool = True,
    resolved: Callable[[_AriaEntry], bool] | None = None,
) -> _Resolution:
    top = _ScopeEntries(scope, roots, whole)
    resolution = _Resolution([top])
    work: list[tuple[_AriaEntry, _AriaRefScope, _AriaEntry | None, _ScopeEntries]] = [
        (entry, scope, None, top) for entry in reversed(roots)
    ]
    while work:
        entry, entry_scope, anchor, group = work.pop()
        if entry.role == "iframe":
            resolution.frames[id(entry)] = None
            if entry.ref is None:
                continue
            target, frame = await _resolve_observation_frame(entry_scope, entry.ref)
            if frame is None or target is None:
                continue
            resolution.frames[id(entry)] = (target, frame)
            children = _unwrap_anonymous_generic(entry.children)
            framed = _ScopeEntries(frame, children, True)
            resolution.groups.append(framed)
            work.extend((child, frame, None, framed) for child in reversed(children))
            continue
        if entry.role != "text" and wanted(entry):
            group.entries.append((entry, anchor))
            resolution.ordered.append((entry_scope, entry))
            if entry.ref is not None and (resolved is None or resolved(entry)):
                element = await _resolve_observation_ref(entry_scope, entry.ref)
                if element is not None:
                    resolution.targets[id(entry)] = _CamoufoxTarget(
                        element, entry.ref, entry_scope
                    )
        inner = entry if entry.ref is not None else anchor
        work.extend(
            (child, entry_scope, inner, group) for child in reversed(entry.children)
        )
    return resolution


def _count_named(entries: list[_AriaEntry], role: str, name: str) -> int:
    count = 0
    stack = list(entries)
    while stack:
        entry = stack.pop()
        if entry.role == "iframe":
            continue
        if entry.role == role and entry.name == name:
            count += 1
        stack.extend(entry.children)
    return count


async def _locate_choices(resolution: _Resolution) -> None:
    for group in resolution.groups:
        located: list[tuple[_AriaEntry, CamoufoxElement]] = []
        for entry, anchor in group.entries:
            if (
                entry.ref is not None
                or entry.name is None
                or entry.role not in _UNREFERENCED_CHOICE_ROLES
                or (anchor is None and not group.whole)
            ):
                continue
            within = group.roots if anchor is None else anchor.children
            if _count_named(within, entry.role, entry.name) != 1:
                continue
            base: CamoufoxSemanticLocators | CamoufoxLocator = (
                group.scope
                if anchor is None
                else group.scope.locator(f"aria-ref={anchor.ref}")
            )
            try:
                found = await base.get_by_role(
                    entry.role, name=entry.name, exact=True
                ).element_handles()
            except Exception as error:  # noqa: BLE001
                if _is_playwright_timeout(error):
                    continue
                raise _observation_failure(error) from None
            if len(found) == 1:
                located.append((entry, found[0]))
        if not located:
            continue
        known = [
            target.element
            for entry, _ in group.entries
            if entry.role in _UNREFERENCED_CHOICE_ROLES
            and (target := resolution.targets.get(id(entry))) is not None
        ]
        try:
            verdicts = await group.scope.evaluate(
                _UNREFERENCED_CHOICES_SCRIPT,
                {"found": [element for _, element in located], "known": known},
            )
        except Exception as error:  # noqa: BLE001
            raise _observation_failure(error) from None
        if not isinstance(verdicts, list) or len(verdicts) != len(located):
            raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
        for (entry, element), verdict in zip(located, verdicts, strict=True):
            if verdict is True:
                resolution.targets[id(entry)] = _CamoufoxTarget(
                    element, "", group.scope
                )


def _has_referenced_descendant(entry: _AriaEntry) -> bool:
    stack = list(entry.children)
    while stack:
        child = stack.pop()
        if child.ref is not None:
            return True
        stack.extend(child.children)
    return False


def _content_named(entry: _AriaEntry) -> bool:
    return (
        entry.name is None
        and entry.ref is not None
        and is_interactive_role(entry.role)
        and _has_referenced_descendant(entry)
    )


async def _element_snapshot(scope: _AriaRefScope, path: object) -> str | None:
    if not isinstance(path, str):
        return None
    timeout = engine_timeout_ms(_REF_RESOLVE_TIMEOUT_MS)
    try:
        text = await scope.locator(f"xpath={path}").aria_snapshot(
            timeout=timeout, depth=_NAME_SNAPSHOT_DEPTH
        )
    except Exception as error:  # noqa: BLE001
        if (
            isinstance(error, TimeoutError)
            or _is_playwright_timeout(error)
            or _is_page_level_error(error)
        ):
            return None
        raise _observation_failure(error) from None
    return text if isinstance(text, str) else None


def _snapshot_name(text: str | None, role: str) -> str | None:
    if text is None:
        return None
    try:
        roots = _parse_ai_snapshot(text)
    except Exception:  # noqa: BLE001
        return None
    if len(roots) != 1 or roots[0].role != role:
        return None
    return roots[0].name


async def _name_entries(
    scope: _AriaRefScope, unnamed: Sequence[tuple[_AriaEntry, CamoufoxElement]]
) -> None:
    if not unnamed:
        return
    elements = [element for _, element in unnamed]
    try:
        paths = await scope.evaluate(_ELEMENT_PATHS_SCRIPT, elements)
    except Exception as error:  # noqa: BLE001
        raise _observation_failure(error) from None
    if not isinstance(paths, list) or len(paths) != len(unnamed):
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    texts = await asyncio.gather(*(_element_snapshot(scope, path) for path in paths))
    try:
        unchanged = await scope.evaluate(
            _ELEMENTS_AT_PATHS_SCRIPT, {"elements": elements, "paths": paths}
        )
    except Exception as error:  # noqa: BLE001
        raise _observation_failure(error) from None
    if not isinstance(unchanged, list) or len(unchanged) != len(unnamed):
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    for (entry, _), text, same in zip(unnamed, texts, unchanged, strict=True):
        if same is True:
            entry.name = _snapshot_name(text, entry.role)


async def _name_resolved(
    resolution: _Resolution, include: Callable[[_AriaEntry], bool]
) -> None:
    for group in resolution.groups:
        await _name_entries(
            group.scope,
            [
                (entry, target.element)
                for entry, _ in group.entries
                if include(entry)
                and _content_named(entry)
                and (target := resolution.targets.get(id(entry))) is not None
            ],
        )


@dataclasses.dataclass(frozen=True)
class _ConvertEntry:
    entry: _AriaEntry
    scope: _AriaRefScope


@dataclasses.dataclass(frozen=True)
class _FinishNode:
    entry: _AriaEntry
    start: int


@dataclasses.dataclass(frozen=True)
class _FinishFrame:
    target: _CamoufoxTarget
    start: int
    url: str


type _ConversionWork = _ConvertEntry | _FinishNode | _FinishFrame


class _ObservationConverter:
    def __init__(self, page: CamoufoxPage) -> None:
        self._page = page

    async def document_parts(
        self,
        roots: list[_AriaEntry],
        scope: _AriaRefScope,
        *,
        whole: bool = True,
    ) -> tuple[ObservationNode | ObservationFrame, ...]:
        resolution = await _resolve_entries(
            roots, scope, self._needs_target, whole=whole
        )
        await _locate_choices(resolution)
        await _name_resolved(resolution, self._needs_target)
        parts: list[ObservationNode | ObservationFrame] = []
        work: list[_ConversionWork] = [
            _ConvertEntry(entry, scope) for entry in reversed(roots)
        ]
        while work:
            operation = work.pop()
            if isinstance(operation, _ConvertEntry):
                entry = operation.entry
                if entry.role == "iframe":
                    resolved = resolution.frames.get(id(entry))
                    if resolved is None:
                        parts.append(ObservationFrame(None))
                        continue
                    frame_target, frame = resolved
                    work.append(_FinishFrame(frame_target, len(parts), frame.url))
                    children = _unwrap_anonymous_generic(entry.children)
                    work.extend(
                        _ConvertEntry(child, frame) for child in reversed(children)
                    )
                    continue
                work.append(_FinishNode(entry, len(parts)))
                work.extend(
                    _ConvertEntry(child, operation.scope)
                    for child in reversed(entry.children)
                )
                continue
            children = tuple(parts[operation.start :])
            del parts[operation.start :]
            if isinstance(operation, _FinishFrame):
                parts.append(
                    ObservationFrame(
                        ObservationDocument(children),
                        target=operation.target,
                        url=operation.url,
                    )
                )
                continue
            entry = operation.entry
            if entry.role == "text":
                parts.append(
                    ObservationNode(role="text", name=entry.value, children=children)
                )
                continue
            node_children = list(children)
            if entry.value is not None:
                node_children.append(ObservationNode(role="text", name=entry.value))
            parts.append(
                ObservationNode(
                    role=entry.role,
                    name=entry.name,
                    states=entry.states,
                    target=resolution.targets.get(id(entry)),
                    interactive=is_interactive_role(entry.role),
                    children=tuple(node_children),
                )
            )
        return tuple(parts)

    async def scoped_parts(
        self, target: _CamoufoxTarget
    ) -> tuple[ObservationNode | ObservationFrame, ...]:
        roots = await _observation_roots(self._page)
        found = await self._find_exact(roots, self._page, target)
        if found is None:
            await _observation_target_connected(self._page, target)
            return ()
        entry, scope = found
        return await self.document_parts([entry], scope, whole=False)

    async def _find_exact(
        self,
        roots: list[_AriaEntry],
        scope: _AriaRefScope,
        target: _CamoufoxTarget,
    ) -> tuple[_AriaEntry, _AriaRefScope] | None:
        work: list[tuple[_AriaEntry, _AriaRefScope]] = [
            (entry, scope) for entry in reversed(roots)
        ]
        while work:
            entry, entry_scope = work.pop()
            if entry.role == "iframe":
                if entry.ref is None:
                    continue
                frame_target, frame = await _resolve_observation_frame(
                    entry_scope, entry.ref
                )
                if frame_target is not None and await _same_observation_element(
                    target.element,
                    frame_target.element,
                    retained_scope=target.scope,
                    candidate_scope=frame_target.scope,
                ):
                    return entry, entry_scope
                if frame is not None:
                    work.extend(
                        (child, frame)
                        for child in reversed(_unwrap_anonymous_generic(entry.children))
                    )
                continue
            if entry.ref is not None:
                candidate = await _resolve_observation_ref(entry_scope, entry.ref)
                if candidate is not None and await _same_observation_element(
                    target.element,
                    candidate,
                    retained_scope=target.scope,
                    candidate_scope=entry_scope,
                ):
                    return entry, entry_scope
            work.extend((child, entry_scope) for child in reversed(entry.children))
        return None

    @staticmethod
    def _needs_target(entry: _AriaEntry) -> bool:
        return target_required(entry.role, entry.name, is_interactive_role(entry.role))


def _observation_failure(error: BaseException) -> _ObservationFailure:
    _raise_if_timeout(error)
    if _is_page_level_error(error):
        return _ObservationFailure(ObservationAdapterFailure.ACCESSIBILITY_CAPTURE)
    return _ObservationFailure(ObservationAdapterFailure.TRANSPORT)


async def _observation_roots(page: CamoufoxPage) -> list[_AriaEntry]:
    try:
        text = await page.aria_snapshot(mode="ai", timeout=engine_timeout_ms())
    except Exception as error:  # noqa: BLE001
        _raise_if_timeout(error)
        failure = (
            ObservationAdapterFailure.TRANSPORT
            if _is_target_closed(error)
            else ObservationAdapterFailure.ACCESSIBILITY_CAPTURE
        )
        raise _ObservationFailure(failure) from None
    if not isinstance(text, str):
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    try:
        return _unwrap_anonymous_generic(_parse_ai_snapshot(text))
    except Exception:  # noqa: BLE001
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE) from None


def _observation_url(page: CamoufoxPage) -> str:
    try:
        url = page.url
    except Exception as error:  # noqa: BLE001
        raise _observation_failure(error) from None
    if not isinstance(url, str):
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    return url


def _playwright_error_names(error: BaseException) -> frozenset[str]:
    return frozenset(
        cls.__name__
        for cls in type(error).__mro__
        if cls.__module__.startswith("playwright")
    )


def _is_engine_timeout(error: BaseException) -> bool:
    return isinstance(error, TimeoutError) or "TimeoutError" in (
        _playwright_error_names(error)
    )


def _is_target_closed(error: BaseException) -> bool:
    return "TargetClosedError" in _playwright_error_names(error)


def _is_page_level_error(error: BaseException) -> bool:
    return "Error" in _playwright_error_names(error) and not (
        _is_engine_timeout(error) or _is_target_closed(error)
    )


def _is_playwright_timeout(error: BaseException) -> bool:
    return "TimeoutError" in _playwright_error_names(error)


_NAVIGATION_REASON_PATTERNS: tuple[
    tuple[re.Pattern[str], NavigationFailureReason], ...
] = (
    (
        re.compile(r"NS_ERROR_UNKNOWN_(?:PROXY_)?HOST|ERR_NAME_NOT_RESOLVED"),
        NavigationFailureReason.NAME_NOT_RESOLVED,
    ),
    (
        re.compile(r"NS_ERROR_CONNECTION_REFUSED|ERR_CONNECTION_REFUSED"),
        NavigationFailureReason.CONNECTION_REFUSED,
    ),
    (
        re.compile(
            r"NS_ERROR_NET_(?:RESET|INTERRUPT|PARTIAL_TRANSFER)"
            r"|ERR_CONNECTION_(?:RESET|CLOSED)|ERR_EMPTY_RESPONSE"
        ),
        NavigationFailureReason.CONNECTION_RESET,
    ),
    (
        re.compile(
            r"NS_ERROR_NET_TIMEOUT(?:_EXTERNAL)?|ERR_TIMED_OUT"
            r"|ERR_CONNECTION_TIMED_OUT"
        ),
        NavigationFailureReason.CONNECTION_TIMED_OUT,
    ),
    (
        re.compile(
            r"SSL_ERROR_|MOZILLA_PKIX_ERROR_|SEC_ERROR_|SEC_E_|NS_ERROR_SSL"
            r"|ERR_CERT_|ERR_SSL_"
        ),
        NavigationFailureReason.TLS_FAILED,
    ),
    (
        re.compile(r"NS_ERROR_REDIRECT_LOOP|ERR_TOO_MANY_REDIRECTS"),
        NavigationFailureReason.REDIRECT_LOOP,
    ),
    (
        re.compile(
            r"NS_ERROR_(?:BLOCKED|CSP|MALWARE|PHISHING|UNWANTED|HARMFUL|TRACKING)"
            r"|ERR_BLOCKED_BY_"
        ),
        NavigationFailureReason.BLOCKED,
    ),
    (
        re.compile(r"NS_BINDING_ABORTED|ERR_ABORTED|interrupted by another navigation"),
        NavigationFailureReason.ABORTED,
    ),
    (
        re.compile(r"Download is starting"),
        NavigationFailureReason.DOWNLOAD_STARTED,
    ),
    (
        re.compile(r"NS_ERROR_(?:NET|PROXY|OFFLINE|NETWORK)|net::ERR_"),
        NavigationFailureReason.CONNECTION_FAILED,
    ),
)


def classify_navigation_failure(error: BaseException) -> NavigationFailureReason:
    message = str(error)
    for pattern, reason in _NAVIGATION_REASON_PATTERNS:
        if pattern.search(message):
            return reason
    return NavigationFailureReason.FAILED


def _raise_if_timeout(error: BaseException) -> None:
    if isinstance(error, DeadlineExpired):
        raise error
    if _is_engine_timeout(error):
        raise DeadlineExpired from error


async def _evaluates(element: CamoufoxElement) -> bool:
    try:
        await element.evaluate("element => element.isConnected")
    except Exception as error:  # noqa: BLE001
        _raise_if_timeout(error)
        return False
    return True


async def _evaluate_live(
    scope: _AriaRefScope,
    script: str,
    lists: Mapping[str, Sequence[CamoufoxElement]],
    options: Mapping[str, object],
) -> tuple[object, dict[str, list[int]]]:
    try:
        value = await scope.evaluate(script, {**lists, **options})
    except Exception as error:
        _raise_if_timeout(error)
        kept = {
            name: [
                index
                for index, live in enumerate(
                    await asyncio.gather(*(_evaluates(item) for item in elements))
                )
                if live
            ]
            for name, elements in lists.items()
        }
        if all(len(kept[name]) == len(lists[name]) for name in lists):
            raise
        value = await scope.evaluate(
            script,
            {
                **{
                    name: [lists[name][index] for index in indices]
                    for name, indices in kept.items()
                },
                **options,
            },
        )
        return value, kept
    return value, {name: list(range(len(elements))) for name, elements in lists.items()}


def _viewport_box(value: object) -> DriverBox:
    if (
        not isinstance(value, list)
        or len(value) != 2
        or not all(type(item) in (int, float) and item > 0 for item in value)
    ):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid viewport"
        )
    return DriverBox(0.0, 0.0, float(value[0]), float(value[1]))


def _scroll_point(value: object) -> DriverPoint:
    if (
        not isinstance(value, list)
        or len(value) != 2
        or not all(type(item) in (int, float) and math.isfinite(item) for item in value)
    ):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid scroll position"
        )
    return DriverPoint(float(value[0]), float(value[1]))


def _placement(value: object) -> DriverPlacement | None:
    if (
        not isinstance(value, list)
        or len(value) not in (8, 9)
        or not all(type(item) in (int, float) and math.isfinite(item) for item in value)
    ):
        return None
    x, y, width, height, view_x, view_y, within_x, within_y = (
        float(item) for item in value[:8]
    )
    return DriverPlacement(
        DriverBox(x, y, width, height),
        DriverPoint(view_x, view_y),
        DriverPoint(within_x, within_y),
        shown=len(value) == 8 or value[8] == 1,
    )


async def _frame_offset(
    measured: Sequence[tuple[CamoufoxElement, DriverPoint]],
) -> DriverPoint | None:
    for element, view in measured:
        try:
            box = await element.bounding_box()
        except Exception as error:  # noqa: BLE001
            _raise_if_timeout(error)
            continue
        if box is None:
            continue
        return DriverPoint(box["x"] - view.x, box["y"] - view.y)
    return None


def _driver_box(value: Mapping[str, float] | None) -> DriverBox | None:
    if value is None:
        return None
    return DriverBox(
        float(value["x"]),
        float(value["y"]),
        float(value["width"]),
        float(value["height"]),
    )


_VIEWPORT_ORIGIN_BOX: Final = DriverBox(0.0, 0.0, 0.0, 0.0)


def _pixel_aligned(within: DriverBox, region: DriverBox) -> DriverBox:
    left = math.floor(within.x + region.x)
    top = math.floor(within.y + region.y)
    right = math.ceil(within.x + region.x + region.width)
    bottom = math.ceil(within.y + region.y + region.height)
    return DriverBox(left, top, right - left, bottom - top)


def _intersect(box: DriverBox | None, area: DriverBox) -> DriverBox | None:
    if box is None:
        return None
    left = max(box.x, area.x)
    top = max(box.y, area.y)
    right = min(box.x + box.width, area.x + area.width)
    bottom = min(box.y + box.height, area.y + area.height)
    if right - left < 1 or bottom - top < 1:
        return None
    return DriverBox(left, top, right - left, bottom - top)


async def _point_in(
    page: CamoufoxPage, element: CamoufoxElement, point: DriverPoint | None
) -> Point:
    box = _driver_box(await element.bounding_box())
    if box is None:
        raise invalid_target("the element has no visible box")
    if point is None:
        return Point(box.x + box.width / 2, box.y + box.height / 2)
    if not (0 <= point.x <= box.width and 0 <= point.y <= box.height):
        raise invalid_target("the point is outside the ref")
    return Point(box.x + point.x, box.y + point.y)


def _in_viewport(viewport: DriverBox, point: Point) -> bool:
    return 0 <= point.x <= viewport.width - 1 and 0 <= point.y <= viewport.height - 1


async def _require_click_in_viewport(page: CamoufoxPage, point: Point) -> None:
    viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
    if not _in_viewport(viewport, point):
        raise invalid_target(
            "the click point is outside the viewport even with the ref scrolled "
            "into view; choose a point in the part of the ref that fits on screen"
        )


async def _require_page_look_view(
    page: CamoufoxPage, scroll: DriverPoint, points: Sequence[DriverPoint]
) -> None:
    current = _scroll_point(await page.evaluate(_SCROLL_SCRIPT))
    if (
        abs(current.x - scroll.x) > _SCROLL_TOLERANCE
        or abs(current.y - scroll.y) > _SCROLL_TOLERANCE
    ):
        raise invalid_target("the page scrolled since look; run look again")
    viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
    if not all(
        0 <= point.x <= viewport.width - 1 and 0 <= point.y <= viewport.height - 1
        for point in points
    ):
        raise invalid_target("the point is outside the look image")


async def _unreferenced_clickables(
    scope: _AriaRefScope,
    area: DriverBox,
    marks: Sequence[CamoufoxElement],
    root: CamoufoxElement | None,
    limit: int = LOOK_CLICKABLE_LIMIT,
    *,
    framed: bool = False,
) -> tuple[tuple[DriverClickable, ...], frozenset[int]]:
    found = await scope.evaluate_handle(
        _CLICKABLES_SCRIPT,
        {
            "marks": list(marks),
            "limit": limit,
            "budget": _CLICKABLE_SCAN_BUDGET,
            "root": root,
        },
    )
    try:
        described = await found.evaluate(_CLICKABLE_DETAILS_SCRIPT, list(marks))
        properties = await found.get_properties()
        elements = [
            properties[str(index)].as_element()
            for index in range(len(properties))
            if str(index) in properties
        ]
    finally:
        await found.dispose()
    details = described.get("details") if isinstance(described, dict) else None
    absorbed = described.get("absorbed") if isinstance(described, dict) else None
    if (
        not isinstance(details, list)
        or len(details) != len(elements)
        or not isinstance(absorbed, list)
        or not all(type(index) is int for index in absorbed)
    ):
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned invalid clickable elements"
        )
    listed: list[tuple[CamoufoxElement, DriverBox, object]] = []
    for element, detail in zip(elements, details, strict=True):
        if element is None or not isinstance(detail, list) or len(detail) != 5:
            continue
        x, y, width, height, name = detail
        if not all(type(value) in (int, float) for value in (x, y, width, height)):
            continue
        listed.append(
            (element, DriverBox(float(x), float(y), float(width), float(height)), name)
        )
    offset = PAGE_ORIGIN
    if listed and framed:
        measured = await _frame_offset(
            [(element, DriverPoint(box.x, box.y)) for element, box, _ in listed]
        )
        if measured is None:
            return (), frozenset()
        offset = measured
    clickables: list[DriverClickable] = []
    for element, local, name in listed:
        box = _intersect(
            DriverBox(
                local.x + offset.x, local.y + offset.y, local.width, local.height
            ),
            area,
        )
        if box is None:
            continue
        clickables.append(
            DriverClickable(
                target=_CamoufoxTarget(element, "", scope),
                box=DriverBox(box.x - area.x, box.y - area.y, box.width, box.height),
                name=name if isinstance(name, str) and name else None,
            )
        )
    return tuple(clickables), frozenset(absorbed)


async def _frames_within(page: CamoufoxPage, area: DriverBox) -> list[CamoufoxFrame]:
    frames: list[CamoufoxFrame] = []
    pending: list[CamoufoxLocator] = [page.locator("iframe, frame")]
    while pending and len(frames) < _LOOK_FRAME_LIMIT:
        for holder in await pending.pop(0).element_handles():
            try:
                shown = _intersect(_driver_box(await holder.bounding_box()), area)
                frame = None if shown is None else await holder.content_frame()
            except Exception as error:  # noqa: BLE001
                _raise_if_timeout(error)
                continue
            if frame is None:
                continue
            frames.append(frame)
            pending.append(frame.locator("iframe, frame"))
    return frames[:_LOOK_FRAME_LIMIT]


async def _no_box() -> None:
    return None


def _in_scope(page: CamoufoxPage, target: _CamoufoxTarget, scope: object) -> bool:
    return (page if target.scope is None else target.scope) is scope


async def _saveable_media(
    page: CamoufoxPage,
    media: Sequence[_CamoufoxTarget],
    controls: Sequence[_CamoufoxTarget],
    root: _CamoufoxTarget | None,
) -> tuple[bool, ...]:
    saveable = [False] * len(media)
    scopes: dict[int, tuple[_AriaRefScope, list[int]]] = {}
    for index, item in enumerate(media):
        scope = page if item.scope is None else item.scope
        scopes.setdefault(id(scope), (scope, []))[1].append(index)
    for scope, indices in scopes.values():
        try:
            found = await scope.evaluate(
                _SAVEABLE_MEDIA_SCRIPT,
                {
                    "media": [media[index].element for index in indices],
                    "controls": [
                        control.element
                        for control in controls
                        if _in_scope(page, control, scope)
                    ],
                    "root": (
                        root.element
                        if root is not None and _in_scope(page, root, scope)
                        else None
                    ),
                },
            )
        except Exception as error:  # noqa: BLE001
            _raise_if_timeout(error)
            continue
        if not isinstance(found, list) or len(found) != len(indices):
            continue
        for index, shown in zip(indices, found, strict=True):
            saveable[index] = shown is True
    return tuple(saveable)


async def _uncovered_box(element: CamoufoxElement, area: DriverBox) -> DriverBox | None:
    try:
        if await element.evaluate(_UNCOVERED_SCRIPT) is not True:
            return None
        box = _intersect(_driver_box(await element.bounding_box()), area)
    except Exception as error:  # noqa: BLE001
        _raise_if_timeout(error)
        return None
    if box is None or min(box.width, box.height) < _MIN_MARK_SIDE:
        return None
    return DriverBox(box.x - area.x, box.y - area.y, box.width, box.height)


async def _resolve_observation_ref(
    scope: _AriaRefScope, ref: str
) -> CamoufoxElement | None:
    try:
        locator = scope.locator(f"aria-ref={ref}")
        if not hasattr(locator, "element_handle"):
            raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
        return await locator.element_handle(
            timeout=engine_timeout_ms(_REF_RESOLVE_TIMEOUT_MS)
        )
    except _ObservationFailure:
        raise
    except TimeoutError:
        return None
    except Exception as error:  # noqa: BLE001
        if _is_playwright_timeout(error):
            return None
        raise _observation_failure(error) from None


async def _resolve_observation_frame(
    scope: _AriaRefScope, ref: str
) -> tuple[_CamoufoxTarget | None, CamoufoxFrame | None]:
    element = await _resolve_observation_ref(scope, ref)
    if element is None:
        return None, None
    try:
        frame = await element.content_frame()
    except Exception as error:  # noqa: BLE001
        raise _observation_failure(error) from None
    return _CamoufoxTarget(element, ref, scope), frame


async def _observation_target_connected(
    page: CamoufoxPage, target: _CamoufoxTarget
) -> None:
    try:
        connected = await target.element.evaluate("element => element.isConnected")
    except Exception as error:  # noqa: BLE001
        if await _target_is_detached(page, target):
            raise _ObservationFailure(
                ObservationAdapterFailure.TARGET_DETACHED
            ) from None
        raise _observation_failure(error) from None
    if type(connected) is not bool:
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    if not connected:
        raise _ObservationFailure(ObservationAdapterFailure.TARGET_DETACHED)


async def _same_observation_element(
    retained: CamoufoxElement,
    candidate: CamoufoxElement,
    *,
    retained_scope: _AriaRefScope | None = None,
    candidate_scope: _AriaRefScope | None = None,
) -> bool:
    if (
        retained_scope is not None
        and candidate_scope is not None
        and retained_scope is not candidate_scope
    ):
        return False
    try:
        matrix = await retained.evaluate(
            "(probe, both) => both.entries.map("
            "(entry) => both.candidates.map((candidate) => candidate === entry))",
            {"entries": [retained], "candidates": [candidate]},
        )
    except Exception as error:  # noqa: BLE001
        raise _observation_failure(error) from None
    if not _is_bool_matrix(matrix, 1, 1):
        raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
    return cast("list[list[bool]]", matrix)[0][0]


async def _observation_locator_candidates(
    locators: Sequence[CamoufoxLocator],
) -> list[CamoufoxElement]:
    candidates: list[CamoufoxElement] = []
    for locator in locators:
        try:
            located = await locator.all()
        except Exception as error:  # noqa: BLE001
            raise _observation_failure(error) from None
        if not isinstance(located, Sequence) or isinstance(located, (str, bytes)):
            raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
        for item in located:
            if not hasattr(item, "element_handle"):
                raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
            try:
                candidate = await item.element_handle(
                    timeout=engine_timeout_ms(_REF_RESOLVE_TIMEOUT_MS)
                )
            except TimeoutError:
                continue
            except Exception as error:  # noqa: BLE001
                if _is_playwright_timeout(error):
                    continue
                raise _observation_failure(error) from None
            if candidate is not None:
                candidates.append(candidate)
    return candidates


def _observation_entry_contains_text(entry: _AriaEntry, query: str) -> bool:
    if (entry.name is not None and query in entry.name) or (
        entry.value is not None and query in entry.value
    ):
        return True
    return any(
        child.role == "text" and child.value is not None and query in child.value
        for child in entry.children
    )


def _observation_entry_text(entry: _AriaEntry) -> str | None:
    parts: list[str] = []

    def visit(item: _AriaEntry) -> None:
        if item.value is not None:
            parts.append(item.value)
        for child in item.children:
            if child.role != "text" and child.name is not None:
                parts.append(child.name)
            else:
                visit(child)

    visit(entry)
    if parts:
        return " ".join(parts)
    return entry.name


def _addon_identifier(addon_path: Path) -> str:
    manifest = json.loads((addon_path / "manifest.json").read_text("utf-8"))
    settings = manifest.get("browser_specific_settings") or manifest.get(
        "applications", {}
    )
    return f"{settings['gecko']['id']}@{manifest['version']}"


def _enabled_addons(config: CamoufoxDriverConfig) -> tuple[str, ...]:
    if config.disable_addons:
        return ()
    return tuple(_addon_identifier(addon_path) for addon_path in config.addon_paths)


class CamoufoxDriver:
    def __init__(
        self,
        config: CamoufoxDriverConfig,
        *,
        transport: CamoufoxTransport | None = None,
        processes: BrowserProcesses | None = None,
        tab_numbers: Iterator[int] | None = None,
    ) -> None:
        self._config = config
        self._processes = (
            processes
            if processes is not None
            else BrowserProcesses(config.profile_dir, policy=config.shutdown_policy)
        )
        self._transport: CamoufoxTransport = (
            transport if transport is not None else AsyncCamoufoxTransport()
        )
        self._profile_lock: ProfileLock | None = None
        self._init_pages(tab_numbers)

    def _init_pages(self, tab_numbers: Iterator[int] | None) -> None:
        self._handler: PageOpenedHandler | None = None
        self._document_changed_handler: DocumentChangedHandler | None = None
        self._navigation_handler: NavigationHandler | None = None
        self._page_closed_handler: PageClosedHandler | None = None
        self._context: CamoufoxContext | None = None
        self._context_lost = False
        self._pages: dict[str, CamoufoxPage] = {}
        self._pointers: dict[str, Point] = {}
        self._held: set[str] = set()
        self._wheeled: dict[str, tuple[float, str | None]] = {}
        self._pointer_rng = random.Random()
        self._tab_ids: dict[CamoufoxPage, str] = {}
        self._startup_pages: list[CamoufoxPage] = []
        self._explicit_page_creation = False
        self._pending_created_pages: list[CamoufoxPage] = []
        self._event_pages: set[CamoufoxPage] = set()
        self._navigation_watches: dict[str, _FrameNavigationWatch] = {}
        self._event_tasks: set[asyncio.Task[None]] = set()
        self._cleanup_tasks: set[asyncio.Task[None]] = set()
        self._expected_page_closes: set[CamoufoxPage] = set()
        self._tab_numbers = itertools.count(1) if tab_numbers is None else tab_numbers
        self._page_loads = PageLoadTracker()
        self._activity = PageActivityTracker()
        self._dialogs = HeldDialogs()
        self._downloads = PageDownloads()
        self._download_started_handler: DownloadStartedHandler | None = None
        self._bodies = ResponseBodies()
        self._media = MediaResponses()

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:

        self._handler = handler

    def set_document_changed_handler(self, handler: DocumentChangedHandler) -> None:

        self._document_changed_handler = handler

    def set_navigation_handler(self, handler: NavigationHandler) -> None:
        self._navigation_handler = handler

    def set_page_closed_handler(self, handler: PageClosedHandler) -> None:

        self._page_closed_handler = handler

    def set_download_started_handler(self, handler: DownloadStartedHandler) -> None:
        self._download_started_handler = handler

    async def start(self) -> None:

        if self._context is not None:
            raise RuntimeError("camoufox driver is already started")
        if self._profile_lock is not None or self._processes.tracking:
            await self._teardown_context(
                shutdown_failure_detail=None, require_exit=True
            )
        identity = _load_identity(self._config.identity_path)
        firefox_version = self._verify_browser_build()
        browser_executable = executable_path(self._config.browser_dir)
        profile_lock = ProfileLock(
            self._config.profile_dir,
            self._config.profile_authority_path,
        )
        profile_lock.claim()
        try:
            await self._clear_leftover_browsers(browser_executable, profile_lock)
            profile_lock.assert_native_lock_safe()
        except BaseException:
            profile_lock.release()
            raise
        self._profile_lock = profile_lock
        launch = CamoufoxLaunch(
            executable_path=browser_executable,
            user_data_dir=self._config.profile_dir,
            identity=identity,
            firefox_version=firefox_version,
            addon_paths=self._config.addon_paths,
            ignore_https_errors=self._config.ignore_https_errors,
            disable_addons=self._config.disable_addons,
            proxy=self._config.proxy,
            update_media_plugins=self._config.update_media_plugins,
        )
        try:
            context = await self._transport.launch(launch)
        except ProtocolError:
            await self._release_after_failed_launch()
            raise
        except Exception as error:
            if not await self._release_after_failed_launch(release_lock=False):
                raise ProtocolError(
                    BROWSER_CRASHED,
                    "the pinned browser failed to start and its process did not exit",
                ) from error
            try:
                profile_lock.assert_native_lock_safe()
            except ProtocolError as lock_error:
                self._release_profile_lock()
                raise lock_error from error
            self._release_profile_lock()
            raise ProtocolError(
                BROWSER_CRASHED, "the pinned browser failed to start"
            ) from error
        self._context = context
        self._context_lost = False
        await self._processes.adopt()
        context.on("close", lambda _closed: self._mark_context_lost(context))
        try:
            startup_pages = [page for page in context.pages if not page.is_closed()]
            self._startup_pages = startup_pages[:1]
            for page in startup_pages[1:]:
                await self._close_page(page)
        except BaseException:
            await self._abandon_context()
            raise
        self._watch_context(context)

    def _watch_context(self, context: CamoufoxContext) -> None:
        context.on("page", lambda page: self._on_context_page(context, page))
        context.on("request", lambda request: self._track_request(request, True))
        for event in ("requestfinished", "requestfailed"):
            context.on(event, lambda request: self._track_request(request, False))
        context.on("requestfailed", self._note_failed_navigation)
        context.on("dialog", self._answer_dialog)

    def _context_is_current(self, context: CamoufoxContext) -> bool:
        return context is self._context

    def _cookie_context(self, tab_id: str) -> CamoufoxContext:
        return self._require_context()

    def launch_configuration(self) -> LaunchConfiguration | None:
        try:
            identity = _read_identity(self._config.identity_path)
            digest = hashlib.sha256(
                json.dumps(identity, sort_keys=True).encode("utf-8")
            ).hexdigest()[:16]
            return LaunchConfiguration(
                browser_mode=BROWSER_MODE,
                browser_build=self._config.browser_build,
                addons=_enabled_addons(self._config),
                identity_digest=digest,
            )
        except Exception:  # noqa: BLE001
            return None

    def page_load_tab_ids(self) -> tuple[str, ...]:
        return self._page_loads.tab_ids()

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return self._page_loads.take(tab_id)

    async def read_page_signals(self, tab_id: str, load: DriverPageLoad) -> PageSignals:
        context = self._cookie_context(tab_id)
        return await read_page_signals(self._page(tab_id), context.cookies, load)

    async def read_current_page_signals(self, tab_id: str) -> PageSignals:
        context = self._cookie_context(tab_id)
        return await read_current_signals(self._page(tab_id), context.cookies, None)

    async def click_challenge_checkbox(self, tab_id: str) -> bool:
        self._pointers.pop(tab_id, None)
        return await click_checkbox_with_pointer(self._page(tab_id))

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        return self._activity.take_dialogs(tab_id)

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        return self._activity.take_unanswered_file_chooser(tab_id)

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        return self._activity.take_external_app_requests(tab_id)

    def take_print_request(self, tab_id: str) -> bool:
        return self._activity.take_print_request(tab_id)

    def holding_dialogs(self, tab_id: str) -> AbstractContextManager[None]:
        return self._dialogs.holding(tab_id)

    def open_dialog(self, tab_id: str) -> DriverDialog | None:
        return self._dialogs.open(tab_id)

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None:
        self._page(tab_id)
        dialog = self._dialogs.open(tab_id)
        if dialog is None:
            raise ProtocolError(NOT_FOUND, "no dialog is open")
        if text is not None and dialog.kind != "prompt":
            raise invalid_target("only a prompt dialog takes text")
        held = self._dialogs.release(tab_id)
        assert held is not None
        handle = cast("Any", held.handle)
        if not accept:
            await handle.dismiss()
        elif dialog.kind == "prompt":
            await handle.accept(dialog.default_value if text is None else text)
        else:
            await handle.accept()

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        return await self._downloads.take(tab_id, timeout_ms / 1000)

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait:
        return DownloadWait(await self._downloads.wait_started(tab_id, 0.0))

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None:
        page = self._page(tab_id)
        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout_ms / 1000

        def busy() -> bool:
            return bool(self._activity.pending_requests(page) or self._event_pages)

        await self._await_frame_navigation(tab_id, deadline)
        while True:
            remaining_ms = int((deadline - loop.time()) * 1000)
            if remaining_ms <= 0 or page.is_closed():
                return
            if busy():
                await asyncio.sleep(_WAIT_POLL_SECONDS)
                continue
            if self._dialogs.open(tab_id) is not None:
                return
            try:
                await self._dialogs.until_dialog(
                    tab_id,
                    asyncio.wait_for(
                        page.evaluate(
                            _SETTLE_SCRIPT,
                            {
                                "quietMs": min(quiet_ms, remaining_ms),
                                "maxMs": remaining_ms,
                            },
                        ),
                        remaining_ms / 1000 + 0.5,
                    ),
                )
            except Exception:  # noqa: BLE001
                await asyncio.sleep(_WAIT_POLL_SECONDS)
                continue
            if not busy():
                return

    async def _watch_frame_navigation(
        self, tab_id: str, page: CamoufoxPage, target: _CamoufoxTarget
    ) -> None:
        self._navigation_watches.pop(tab_id, None)
        scope = target.scope
        if scope is None or scope is page:
            return
        frame = cast("CamoufoxFrame", scope)
        if frame.parent_frame is None:
            return
        watch = _FrameNavigationWatch(frame)
        self._navigation_watches[tab_id] = watch
        try:
            await frame.evaluate(_FRAME_NAVIGATION_WATCH_SCRIPT, _FRAME_NAVIGATION_KEY)
        except Exception:  # noqa: BLE001
            self._navigation_watches.pop(tab_id, None)

    async def _await_frame_navigation(self, tab_id: str, deadline: float) -> None:
        watch = self._navigation_watches.get(tab_id)
        if watch is None:
            return
        try:
            await self._until_frame_navigations_end(tab_id, watch, deadline)
        finally:
            if self._navigation_watches.get(tab_id) is watch:
                del self._navigation_watches[tab_id]

    async def _until_frame_navigations_end(
        self, tab_id: str, watch: _FrameNavigationWatch, deadline: float
    ) -> None:
        loop = asyncio.get_running_loop()
        while (remaining := deadline - loop.time()) > 0:
            try:
                navigations = await self._dialogs.until_dialog(
                    tab_id,
                    asyncio.wait_for(
                        watch.frame.evaluate(
                            _FRAME_NAVIGATIONS_SCRIPT, _FRAME_NAVIGATION_KEY
                        ),
                        remaining,
                    ),
                )
            except Exception:  # noqa: BLE001
                return
            if not isinstance(navigations, int) or navigations <= watch.abandoned:
                return
            await asyncio.sleep(min(_WAIT_POLL_SECONDS, max(0.0, remaining)))

    async def _clear_leftover_browsers(
        self, browser_executable: str, profile_lock: ProfileLock
    ) -> None:
        cleared = await self._processes.reap_leftovers(
            browser_executable, profile_lock_held=profile_lock.held
        )
        if not cleared:
            raise ProtocolError(
                PROFILE_IN_USE,
                "a browser outside this broker's control is using the profile",
            )

    def _mark_context_lost(self, context: CamoufoxContext) -> None:
        if self._context is context:
            self._context_lost = True

    async def check_health(self) -> None:
        context = self._context
        if context is None or self._context_lost:
            raise ProtocolError(BROWSER_CRASHED, "the browser context is not running")
        try:
            await context.cookies("about:blank")
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser failed its liveness probe"
            ) from error

    async def stop(self) -> None:

        await self._teardown_context(
            shutdown_failure_detail="the browser context failed to close",
            require_exit=True,
        )

    async def recover(self) -> None:

        await self._teardown_context(shutdown_failure_detail=None, require_exit=True)
        await self.start()

    def _verify_browser_build(self) -> int:
        found = read_browser_build(self._config.browser_dir)
        if found != self._config.browser_build:
            raise ProtocolError(
                BROWSER_CRASHED,
                f"browser build {found} at {self._config.browser_dir} does not "
                f"match the tested pin {self._config.browser_build}",
            )
        return int(found.partition(".")[0])

    async def _abandon_context(self) -> None:
        await self._teardown_context(shutdown_failure_detail=None, require_exit=False)

    async def _teardown_context(
        self, *, shutdown_failure_detail: str | None, require_exit: bool
    ) -> None:
        context, self._context = self._context, None
        await self._cancel_page_events()
        self._reset_pages()
        if (
            context is None
            and self._profile_lock is None
            and not self._processes.tracking
        ):
            return
        shutdown = (
            None
            if context is None
            else functools.partial(self._transport.shutdown, context)
        )
        outcome = await self._processes.close(shutdown)
        if outcome.exited:
            self._release_profile_lock()
        elif require_exit:
            raise ProtocolError(
                BROWSER_CRASHED,
                "the browser process did not exit; its profile is still in use",
            )
        if shutdown_failure_detail is not None and outcome.shutdown_error is not None:
            raise ProtocolError(
                BROWSER_CRASHED, shutdown_failure_detail
            ) from outcome.shutdown_error

    async def _release_after_failed_launch(self, *, release_lock: bool = True) -> bool:
        outcome = await self._processes.close(None)
        if outcome.exited and release_lock:
            self._release_profile_lock()
        return outcome.exited

    def _release_profile_lock(self) -> None:
        profile_lock, self._profile_lock = self._profile_lock, None
        if profile_lock is not None:
            profile_lock.release()

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if jar is not None:
            raise invalid_target("this browser keeps no private jars")
        context = self._require_context()
        if tab_id is not None and tab_id in self._pages:
            raise ProtocolError(BROWSER_STATE_CHANGED, "the tab ID is already in use")
        return await self._create_tab_in(
            context, url, tab_id, self._take_startup_page()
        )

    async def _create_tab_in(
        self,
        context: CamoufoxContext,
        url: str | None,
        tab_id: str | None,
        page: CamoufoxPage | None,
    ) -> DriverTab:
        if page is None:
            self._explicit_page_creation = True
            creation = asyncio.create_task(context.new_page())
            cancelled = False
            created_id: str | None = None
            try:
                try:
                    page = await asyncio.shield(creation)
                except asyncio.CancelledError:
                    cancelled = True
                    creation.cancel()
                    await asyncio.gather(creation, return_exceptions=True)
                    await asyncio.sleep(0)
                    if not creation.cancelled() and creation.exception() is None:
                        page = creation.result()
                    raise
                except Exception as error:
                    raise ProtocolError(
                        BROWSER_CRASHED, "the browser tab could not be created"
                    ) from error
                assert page is not None
                if page.is_closed():
                    raise ProtocolError(
                        BROWSER_CRASHED, "the browser tab could not be created"
                    )
                created_id = self._register(page, tab_id)
                if url is not None:
                    await self._goto(page, url)
                return await self._describe(created_id, page)
            except asyncio.CancelledError:
                cancelled = True
                raise
            except BaseException:
                if created_id is not None:
                    assert page is not None
                    await self._forget_tab(created_id, page)
                raise
            finally:
                self._explicit_page_creation = False
                if cancelled:
                    self._retain_cancelled_pages(page, context)
                else:
                    self._release_pending_created_pages(page, context)
        assert page is not None
        if page.is_closed():
            raise ProtocolError(BROWSER_CRASHED, "the browser tab could not be created")
        registered_id = self._register(page, tab_id)
        try:
            if url is not None:
                await self._goto(page, url)
            return await self._describe(registered_id, page)
        except asyncio.CancelledError:
            self._retain_cancelled_pages(page, context)
            raise
        except BaseException:
            await self._forget_tab(registered_id, page)
            raise

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:

        page = self._page(tab_id)
        await self._goto(page, url, wait_until)
        return await self._describe(tab_id, page)

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab:

        page = self._page(tab_id)
        try:
            if direction is HistoryDirection.BACK:
                await page.go_back(
                    wait_until=wait_until.value, timeout=engine_timeout_ms()
                )
            else:
                await page.go_forward(
                    wait_until=wait_until.value, timeout=engine_timeout_ms()
                )
        except Exception as error:  # noqa: BLE001
            self._raise_navigation_error(error, page)
        return await self._describe(tab_id, page)

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:

        page = self._page(tab_id)
        try:
            await page.reload(wait_until=wait_until.value, timeout=engine_timeout_ms())
        except Exception as error:  # noqa: BLE001
            self._raise_navigation_error(error, page)
        return await self._describe(tab_id, page)

    async def get_url(self, tab_id: str) -> str:

        return self._page(tab_id).url

    async def get_title(self, tab_id: str) -> str:

        return await self._read_title(self._page(tab_id))

    async def close_tab(self, tab_id: str) -> None:
        page = self._page(tab_id)
        await self._forget_tab(tab_id, page)

    @asynccontextmanager
    async def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AsyncIterator[None]:
        page = cast("CamoufoxStreamedPage", self._page(tab_id))

        def deliver(frame: CamoufoxScreencastFrame) -> None:
            on_frame(
                DriverFrame(
                    bytes(frame["data"]),
                    int(frame["viewportWidth"]),
                    int(frame["viewportHeight"]),
                )
            )

        await page.screencast.start(
            on_frame=deliver,
            quality=STREAM_FRAME_QUALITY,
            size={"width": SCREEN_WIDTH, "height": SCREEN_HEIGHT},
        )
        try:
            yield
        finally:
            if not page.is_closed():
                with contextlib.suppress(Exception):
                    await page.screencast.stop()

    @asynccontextmanager
    async def stream_encoded(
        self,
        tab_id: str,
        on_message: EncodedHandler,
        *,
        codec: EncodedCodec,
        stills: bool = True,
        profile: EncodedProfile = EncodedProfile.CONSTRAINED_BASELINE,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
    ) -> AsyncIterator[None]:
        raise UnsupportedCodecError
        yield

    async def stream_control(
        self,
        tab_id: str,
        *,
        bitrate: int | None = None,
        max_fps: int | None = None,
        width: int | None = None,
        height: int | None = None,
        crop: Crop | Unset | None = UNSET,
        keyframe: bool = False,
    ) -> Mapping[str, object]:
        raise UnsupportedCodecError

    async def focused_field(self, tab_id: str) -> FocusedField:
        page = self._page(tab_id)
        found = await asyncio.wait_for(
            page.evaluate(_FOCUSED_FIELD_SCRIPT), engine_timeout_ms() / 1000
        )
        return focused_field_of(found)

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        return None

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        if size is not None:
            raise ProtocolError(UNSUPPORTED_OPERATION, FIXED_WINDOW_DETAIL)

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None:
        page = cast("CamoufoxStreamedPage", self._page(tab_id))
        if isinstance(event, PointerTap):
            if event.clicks == 1:
                await self._glide_to(tab_id, page, Point(event.point.x, event.point.y))
            else:
                await page.mouse.move(event.point.x, event.point.y)
            await page.mouse.down(button=event.button.value, click_count=event.clicks)
            await asyncio.sleep(self._pointer_rng.uniform(*PRESS_DELAY_SECONDS))
            await page.mouse.up(button=event.button.value, click_count=event.clicks)
        elif isinstance(event, PanGesture):
            await page.mouse.move(event.point.x, event.point.y)
            if event.delta != PAGE_ORIGIN:
                await page.mouse.wheel(event.delta.x, event.delta.y)
        elif isinstance(event, KeyStroke):
            for _ in range(event.count):
                await page.keyboard.press(event.key)
        elif isinstance(event, PointerMove):
            await page.mouse.move(event.point.x, event.point.y)
        elif isinstance(event, PointerPath):
            for sample in event.points:
                await page.mouse.move(sample.point.x, sample.point.y)
        elif isinstance(event, PointerPress):
            await page.mouse.move(event.point.x, event.point.y)
            press = page.mouse.down if event.pressed else page.mouse.up
            await press(button=event.button.value, click_count=event.clicks)
        elif isinstance(event, WheelTurn):
            await page.mouse.move(event.point.x, event.point.y)
            await page.mouse.wheel(event.delta.x, event.delta.y)
        elif isinstance(event, KeyPress):
            if event.pressed:
                await page.keyboard.down(event.key)
            else:
                await page.keyboard.up(event.key)
        elif isinstance(event, TextEntry):
            await page.keyboard.insert_text(event.text)
        last = _last_point(event)
        if last is not None:
            self._pointers[tab_id] = Point(last.x, last.y)

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        page = self._page(tab_id)
        scoped_target = self._scoped_target(target)
        element = scoped_target.element

        async def visible() -> bool:
            try:
                result = await element.evaluate(_VISIBILITY_SCRIPT)
            except Exception as error:  # noqa: BLE001
                await _raise_observation_error(
                    error,
                    page=page,
                    target=scoped_target,
                    failure_detail="element state could not be read",
                )
            if result is True:
                return state is ElementWaitState.VISIBLE
            if result is False:
                return state is ElementWaitState.HIDDEN
            raise ProtocolError(
                OBSERVATION_FAILED,
                "the browser returned an invalid element state",
            )

        await self._wait_until(timeout_ms, "element", visible)

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        page = self._page(tab_id)

        def url_matches() -> bool:
            return fnmatchcase(page.url, url_glob)

        await self._wait_until(timeout_ms, "URL", url_matches)

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        page = self._page(tab_id)

        async def text_present() -> bool:
            root: CamoufoxElement | None = None
            try:
                root = await page.locator("body").element_handle(
                    timeout=engine_timeout_ms()
                )
                rendered = await self._read_rendered_root(root, page)
            except Exception as error:  # noqa: BLE001
                if _is_page_level_error(error) and await _document_was_replaced(root):
                    return False
                await _raise_observation_error(
                    error, page=page, failure_detail=_PAGE_TEXT_FAILURE_DETAIL
                )
            page_text = normalize_rendered_text(render_page_text(rendered))
            return text in page_text

        await self._wait_until(timeout_ms, "text", text_present)

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText:
        page = self._page(tab_id)
        control_targets = tuple(self._scoped_target(control) for control in controls)
        media_targets = tuple(self._scoped_target(item) for item in media)
        if target is not None:
            if not isinstance(target, _CamoufoxTarget):
                raise ProtocolError(STALE_REF, "element is detached")
            try:
                return await self._read_rendered_root(
                    target.element, target.scope, control_targets, media_targets
                )
            except Exception as error:  # noqa: BLE001
                await _raise_observation_error(
                    error,
                    page=page,
                    target=target,
                    failure_detail="rendered element text could not be read",
                )
        try:
            root = await page.locator("body").element_handle(
                timeout=engine_timeout_ms()
            )
            return await self._read_rendered_root(
                root, page, control_targets, media_targets
            )
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error, page=page, failure_detail=_PAGE_TEXT_FAILURE_DETAIL
            )

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object:
        page = self._page(tab_id)
        try:
            return await asyncio.wait_for(
                page.evaluate(script, argument), engine_timeout_ms() / 1000
            )
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error,
                page=page,
                failure_detail="the page script could not run",
            )

    async def page_data(self, tab_id: str) -> DriverPageData:
        page = self._page(tab_id)
        responses = await self._bodies.captured(page, _PAGE_DATA_WAIT_SECONDS)
        loading = self._bodies.loading(page)
        try:
            found = await asyncio.wait_for(
                page.evaluate(
                    _EMBEDDED_DATA_SCRIPT,
                    {
                        "maxChars": DATA_BODY_MAX_BYTES,
                        "maxTotal": DATA_TAB_MAX_BYTES,
                        "maxScripts": DATA_EMBEDDED_MAX_SCRIPTS,
                    },
                ),
                engine_timeout_ms() / 1000,
            )
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error,
                page=page,
                failure_detail="the page's embedded data could not be read",
            )
        return DriverPageData(responses, _embedded_scripts(found), loading)

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia:
        page = self._page(tab_id)
        scoped_target = self._scoped_target(target)
        element = scoped_target.element
        try:
            found = await element.evaluate(_MEDIA_SCRIPT)
            if not isinstance(found, dict):
                raise no_media()
            kind = MediaKind(found["kind"])
            if kind is MediaKind.CANVAS:
                canvas = (
                    element
                    if found["self"] is True
                    else await element.query_selector("canvas")
                )
                if canvas is None:
                    raise canvas_gone()
                png = await canvas.screenshot(
                    type="png", scale="device", timeout=engine_timeout_ms()
                )
                return DriverMedia(kind, None, DriverMediaBody(png, "image/png"))
            if kind is MediaKind.SVG:
                markup = str(found["markup"]).encode("utf-8")
                return DriverMedia(kind, None, DriverMediaBody(markup, "image/svg+xml"))
            base = str(found["base"])
            url = (
                largest_source(
                    base=base,
                    src=str(found["src"]),
                    current_src=str(found["currentSrc"]),
                    srcsets=[str(srcset) for srcset in found["srcsets"]],
                    layout_width=float(found["layoutWidth"]),
                )
                if kind is MediaKind.IMAGE
                else urljoin(base, str(found["src"]))
            )
        except ProtocolError:
            raise
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error,
                page=page,
                target=scoped_target,
                failure_detail="the ref's media could not be read",
            )
        if url is None:
            raise no_image_source()
        return DriverMedia(kind, url, data_url_body(url))

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None:
        return await self._media.received(
            self._page(tab_id), url, timeout_s=_MEDIA_RESPONSE_WAIT_SECONDS
        )

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody:
        page = self._page(tab_id)
        arrived = self._media.expect(page, url)
        drawn = False
        try:
            drawn = (
                await asyncio.wait_for(
                    page.evaluate(_LOAD_MEDIA_SCRIPT, url), engine_timeout_ms() / 1000
                )
                is True
            )
            response = await asyncio.wait_for(arrived, _MEDIA_RESPONSE_WAIT_SECONDS)
        except TimeoutError:
            response = None
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error, page=page, failure_detail="the media could not be loaded"
            )
        finally:
            self._media.unexpect(page, url)
        if (response is not None and response.status == NOT_MODIFIED) or (
            response is None and drawn and self._media.revalidated(page, url)
        ):
            raise revalidated_media()
        if response is None and drawn:
            raise memory_cached_media()
        body = None if response is None else await media_body(response)
        if body is None:
            raise unloaded_media()
        return body

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView:
        page = self._page(tab_id)
        scoped_target = None if target is None else self._scoped_target(target)
        mark_targets = tuple(self._scoped_target(mark) for mark in marks)
        media_targets = tuple(self._scoped_target(item) for item in media)
        try:
            await page.evaluate(
                _LOOK_SETTLE_SCRIPT,
                {"quietMs": _LOOK_QUIET_MS, "maxMs": _LOOK_SETTLE_MS},
            )
            viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
            area = viewport
            target_box = viewport
            scroll = PAGE_ORIGIN
            if scoped_target is None:
                scroll = _scroll_point(await page.evaluate(_SCROLL_SCRIPT))
            if scoped_target is not None:
                await scoped_target.element.scroll_into_view_if_needed(
                    timeout=engine_timeout_ms()
                )
                target_box = _driver_box(await scoped_target.element.bounding_box())
                area = _intersect(target_box, viewport)
                if area is None or target_box is None:
                    raise ProtocolError(NOT_FOUND, "the ref has no visible area")
            if region is not None:
                area = _intersect(_pixel_aligned(target_box, region), area)
                if area is None:
                    raise ProtocolError(NOT_FOUND, "the region has no visible area")
            boxes = await asyncio.gather(
                *(_uncovered_box(mark.element, area) for mark in mark_targets)
            )
            candidates = [
                index
                for index, (mark, box) in enumerate(
                    zip(mark_targets, boxes, strict=True)
                )
                if box is not None and mark.scope in (None, page)
            ]
            root = (
                scoped_target.element
                if scoped_target is not None and scoped_target.scope in (None, page)
                else None
            )
            same: object = []
            if root is not None:
                same = await page.evaluate(
                    _SAME_ELEMENT_SCRIPT,
                    {
                        "target": root,
                        "marks": [mark_targets[index].element for index in candidates],
                    },
                )
            itself = [
                index
                for index in (same if isinstance(same, list) else ())
                if type(index) is int
            ]
            clickables, absorbed = await _unreferenced_clickables(
                page, area, [mark_targets[index].element for index in candidates], root
            )
            hidden = {
                candidates[index]
                for index in (*absorbed, *itself)
                if index < len(candidates)
            }
            if scoped_target is None:
                for frame in await _frames_within(page, area):
                    if len(clickables) >= LOOK_CLICKABLE_LIMIT:
                        break
                    framed = [
                        index
                        for index, (mark, box) in enumerate(
                            zip(mark_targets, boxes, strict=True)
                        )
                        if box is not None and mark.scope is frame
                    ]
                    try:
                        found, swallowed = await _unreferenced_clickables(
                            frame,
                            area,
                            [mark_targets[index].element for index in framed],
                            None,
                            LOOK_CLICKABLE_LIMIT - len(clickables),
                            framed=True,
                        )
                    except Exception as error:  # noqa: BLE001
                        _raise_if_timeout(error)
                        continue
                    clickables = (*clickables, *found)
                    hidden.update(
                        framed[index] for index in swallowed if index < len(framed)
                    )
            boxes = [
                None if index in hidden else box for index, box in enumerate(boxes)
            ]
            saveable = await _saveable_media(
                page, media_targets, mark_targets, scoped_target
            )
            media_boxes = await asyncio.gather(
                *(
                    _uncovered_box(item.element, area) if shown else _no_box()
                    for item, shown in zip(media_targets, saveable, strict=True)
                )
            )
            png = await page.screenshot(
                type="png",
                clip={
                    "x": area.x,
                    "y": area.y,
                    "width": area.width,
                    "height": area.height,
                },
                scale="css",
                caret="initial",
                timeout=engine_timeout_ms(),
            )
        except ProtocolError:
            raise
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error,
                page=page,
                target=scoped_target,
                failure_detail="the page image could not be captured",
            )
        return DriverView(
            png=png,
            width=max(1, round(area.width)),
            height=max(1, round(area.height)),
            marks=tuple(boxes),
            clickables=clickables,
            origin=DriverPoint(area.x - target_box.x, area.y - target_box.y),
            scroll=scroll,
            media=tuple(media_boxes),
        )

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        page = self._page(tab_id)
        scoped_target = self._scoped_target(target)
        element = scoped_target.element
        if kind is ElementInspectionKind.ATTRIBUTE and attribute_name is None:
            raise RuntimeError("attribute inspection requires a name")
        try:
            if kind is ElementInspectionKind.TEXT:
                input_type = self._input_type(
                    await element.evaluate(_INPUT_TYPE_SCRIPT)
                )
                return DriverElementTextInspection(
                    input_type=input_type,
                    rendered_text=await self._read_rendered_root(element),
                )
            if kind is ElementInspectionKind.VALUE:
                input_type, value = self._inspection_payload(
                    await element.evaluate(_VALUE_SCRIPT)
                )
                if not isinstance(value, str):
                    raise ProtocolError(
                        NOT_FOUND, "the observed element has no current value"
                    )
                return DriverElementValueInspection(input_type=input_type, value=value)
            assert attribute_name is not None
            input_type, value = self._inspection_payload(
                await element.evaluate(_ATTRIBUTE_SCRIPT, attribute_name)
            )
            if not isinstance(value, str):
                return DriverElementAttributeMissing(input_type=input_type)
            return DriverElementAttributeInspection(input_type=input_type, value=value)
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error,
                page=page,
                target=scoped_target,
                failure_detail="element inspection failed",
            )

    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> ObservationPage:
        try:
            page = self._page(tab_id)
            converter = _ObservationConverter(page)
            if target is None:
                roots = await _observation_roots(page)
                parts = await converter.document_parts(roots, page)
                if (
                    len(parts) == 1
                    and isinstance(parts[0], ObservationNode)
                    and parts[0].role == "document"
                ):
                    document = ObservationDocument(parts)
                else:
                    document = ObservationDocument(
                        (ObservationNode(role="document", children=parts),)
                    )
            else:
                if not isinstance(target, _CamoufoxTarget):
                    raise _ObservationFailure(ObservationAdapterFailure.TARGET_DETACHED)
                parts = await converter.scoped_parts(target)
                document = ObservationDocument(parts)
            return ObservationPage(_observation_url(page), document)
        except _ObservationFailure as error:
            raise ObservationAdapterError(error.failure) from None
        except (ObservationAdapterError, DeadlineExpired):
            raise
        except Exception as error:  # noqa: BLE001
            raise ObservationAdapterError(_observation_failure(error).failure) from None

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[ObservationMatch, ...]:
        selected_kind = parse_observation_lookup_kind(kind)
        if selected_kind is None or (
            limit is not None and (type(limit) is not int or limit <= 0)
        ):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        kind = selected_kind
        if not isinstance(query, str) or (
            name is not None and not isinstance(name, str)
        ):
            raise ObservationAdapterError(ObservationAdapterFailure.MALFORMED_CAPTURE)
        wanted_role = " ".join(query.split()).lower()
        wanted_name = None if name is None else " ".join(name.split()).lower()
        if kind is ObservationLookupKind.ROLE and wanted_role not in _ARIA_ROLES:
            return ()

        candidate: Callable[[_AriaEntry], bool]
        resolved: Callable[[_AriaEntry], bool] | None = None
        entry_matches: Callable[[_AriaEntry], bool]
        locators: Callable[[_AriaRefScope], tuple[CamoufoxLocator, ...]]
        mismatched: list[_AriaEntry] = []
        if kind is ObservationLookupKind.ROLE:

            def role_candidate(entry: _AriaEntry) -> bool:
                return entry.role == wanted_role

            def role_resolved(entry: _AriaEntry) -> bool:
                return (
                    wanted_name is None
                    or entry.name is None
                    or entry.name.lower() == wanted_name
                )

            def role_matches(entry: _AriaEntry) -> bool:
                if wanted_name is None or (
                    entry.name is not None and entry.name.lower() == wanted_name
                ):
                    return True
                mismatched.append(entry)
                return False

            def role_locators(
                scope: _AriaRefScope,
            ) -> tuple[CamoufoxLocator, ...]:
                if wanted_name is None:
                    return (scope.get_by_role(wanted_role),)
                return (scope.get_by_role(wanted_role, name=wanted_name),)

            candidate = role_candidate
            resolved = role_resolved
            entry_matches = role_matches
            locators = role_locators
        elif kind is ObservationLookupKind.LABEL:

            def label_candidate(entry: _AriaEntry) -> bool:
                return entry.role in _LABEL_CONTROL_ROLES

            def label_locators(
                scope: _AriaRefScope,
            ) -> tuple[CamoufoxLocator, ...]:
                return (scope.get_by_label(query),)

            candidate = label_candidate
            entry_matches = label_candidate
            locators = label_locators
        else:
            pattern = re.compile(re.escape(query))

            def text_matches(_entry: _AriaEntry) -> bool:
                return True

            def text_locators(
                scope: _AriaRefScope,
            ) -> tuple[CamoufoxLocator, ...]:
                return (scope.get_by_text(pattern),)

            candidate = text_matches
            entry_matches = text_matches
            locators = text_locators

        try:
            page = self._page(tab_id)
            roots = await _observation_roots(page)
            resolution = await _resolve_entries(
                roots, page, candidate, resolved=resolved
            )
            if kind is not ObservationLookupKind.TEXT:
                await _locate_choices(resolution)
            if kind is ObservationLookupKind.ROLE:
                await _name_resolved(resolution, candidate)
            matched = {
                id(entry) for _, entry in resolution.ordered if entry_matches(entry)
            }
            targets: dict[int, _CamoufoxTarget] = {}
            for group in resolution.groups:
                entry_pairs = [
                    (entry, target)
                    for entry, _ in group.entries
                    if id(entry) in matched
                    and (target := resolution.targets.get(id(entry))) is not None
                ]
                candidates = await _observation_locator_candidates(
                    locators(group.scope)
                )
                if not entry_pairs or not candidates:
                    continue
                handles = [target.element for _, target in entry_pairs]
                matrix = await handles[0].evaluate(
                    "(probe, both) => both.entries.map("
                    "(entry) => both.candidates.map((candidate) => candidate === entry))",
                    {"entries": handles, "candidates": candidates},
                )
                if not _is_bool_matrix(matrix, len(handles), len(candidates)):
                    raise _ObservationFailure(
                        ObservationAdapterFailure.MALFORMED_CAPTURE
                    )
                rows = cast("list[list[bool]]", matrix)
                for (entry, target), row in zip(entry_pairs, rows):
                    for equal, element in zip(row, candidates):
                        if equal:
                            targets[id(entry)] = _CamoufoxTarget(
                                element, target.ref, group.scope
                            )
                            break
            if kind is not ObservationLookupKind.ROLE:
                for group in resolution.groups:
                    await _name_entries(
                        group.scope,
                        [
                            (entry, target.element)
                            for entry, _ in group.entries
                            if _content_named(entry)
                            and (target := targets.get(id(entry))) is not None
                        ],
                    )

            found: list[ObservationMatch] = []
            for _, entry in resolution.ordered:
                if id(entry) not in matched:
                    continue
                target_value = targets.get(id(entry))
                if target_value is not None:
                    found.append(
                        ObservationMatch(
                            entry.role,
                            entry.name,
                            target_value,
                            _observation_entry_text(entry)
                            if kind is ObservationLookupKind.TEXT
                            else None,
                        )
                    )
                elif (
                    kind is ObservationLookupKind.ROLE
                    or (kind is ObservationLookupKind.LABEL and entry.name == query)
                    or (
                        kind is ObservationLookupKind.TEXT
                        and _observation_entry_contains_text(entry, query)
                    )
                ):
                    found.append(ObservationMatch(entry.role, entry.name, None))
            if not any(match.addressable for match in found):
                found.extend(
                    ObservationMatch(entry.role, entry.name, name_mismatch=True)
                    for entry in mismatched
                )
            return collect_find_matches(found, limit)
        except _ObservationFailure as error:
            raise ObservationAdapterError(error.failure) from None
        except (ObservationAdapterError, DeadlineExpired):
            raise
        except Exception as error:  # noqa: BLE001
            raise ObservationAdapterError(_observation_failure(error).failure) from None

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None:
        try:
            page = self._page(tab_id)
            if not isinstance(target, _CamoufoxTarget):
                raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
            await _observation_target_connected(page, target)
            try:
                result = await target.element.evaluate(_LINK_URL_SCRIPT)
            except Exception as error:  # noqa: BLE001
                if await _target_is_detached(page, target):
                    raise _ObservationFailure(
                        ObservationAdapterFailure.TARGET_DETACHED
                    ) from None
                raise _observation_failure(error) from None
            if result is not None and not isinstance(result, str):
                raise _ObservationFailure(ObservationAdapterFailure.MALFORMED_CAPTURE)
            return result
        except _ObservationFailure as error:
            raise ObservationAdapterError(error.failure) from None
        except (ObservationAdapterError, DeadlineExpired):
            raise
        except Exception as error:  # noqa: BLE001
            raise ObservationAdapterError(_observation_failure(error).failure) from None

    async def _run_element_input(
        self,
        tab_id: str,
        target: object,
        mark_visible_input: VisibleInputMarker,
        prepare: Callable[[CamoufoxElement], Awaitable[object]],
        send: Callable[[CamoufoxElement], Awaitable[object]],
        *,
        invalid_detail: str = _INVALID_INPUT_TARGET_DETAIL,
    ) -> None:
        page = self._page(tab_id)
        scoped_target = self._scoped_target(target)
        try:
            await prepare(scoped_target.element)
        except Exception as error:  # noqa: BLE001
            await _raise_input_error(
                error,
                target=scoped_target,
                after_boundary=False,
                invalid_detail=invalid_detail,
            )
        await self._watch_frame_navigation(tab_id, page, scoped_target)
        mark_visible_input()
        try:
            await self._dialogs.until_dialog(tab_id, send(scoped_target.element))
        except Exception as error:  # noqa: BLE001
            await _raise_input_error(
                error,
                target=scoped_target,
                after_boundary=True,
                invalid_detail=invalid_detail,
            )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None:
        if point is None:
            await self._choose(tab_id, target, mark_visible_input, None)
            return
        page = self._page(tab_id)

        async def check_point(element: CamoufoxElement) -> None:
            await _point_in(page, element, point)
            await _wait_for_element_states(element, "visible")
            await element.scroll_into_view_if_needed(timeout=engine_timeout_ms())
            await _require_click_in_viewport(
                page, await _point_in(page, element, point)
            )

        async def press_at(element: CamoufoxElement) -> None:
            spot = await _point_in(page, element, point)
            await self._glide_to(tab_id, page, spot)
            await page.mouse.down()
            await asyncio.sleep(self._pointer_rng.uniform(*PRESS_DELAY_SECONDS))
            await page.mouse.up()

        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            check_point,
            press_at,
        )

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness:
        page = self._page(tab_id)
        targets = tuple(self._scoped_target(dialog) for dialog in dialogs)
        try:
            result = await page.evaluate(
                _INERTNESS_SCRIPT,
                {
                    "dialogs": [
                        target.element if target.scope in (None, page) else None
                        for target in targets
                    ],
                    "explicit": bool(targets),
                    "limit": _INERT_SCAN_LIMIT,
                },
            )
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error, page=page, failure_detail="the page's dialogs could not be read"
            )
        return _inertness(result, len(targets) if targets else None)

    async def consent_handler_busy(self, tab_id: str) -> bool:
        return False

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]:
        page = self._page(tab_id)
        dialog_target = self._scoped_target(dialog)
        scoped = tuple(self._scoped_target(target) for target in targets)
        if dialog_target.scope not in (None, page):
            return (False,) * len(scoped)
        try:
            result = await page.evaluate(
                _BEHIND_DIALOG_SCRIPT,
                {
                    "dialog": dialog_target.element,
                    "targets": [
                        target.element if target.scope in (None, page) else None
                        for target in scoped
                    ],
                },
            )
        except Exception as error:  # noqa: BLE001
            await _raise_observation_error(
                error, page=page, failure_detail="the page's dialogs could not be read"
            )
        if (
            not isinstance(result, list)
            or len(result) != len(scoped)
            or not all(type(item) is bool for item in result)
        ):
            raise ProtocolError(
                OBSERVATION_FAILED, "the browser returned invalid dialogs"
            )
        return tuple(result)

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]:
        page = self._page(tab_id)
        matches: list[int | None] = [None] * len(found)
        scopes: dict[int, tuple[_AriaRefScope, list[int], list[int]]] = {}
        for side, targets in ((0, known), (1, found)):
            for index, target in enumerate(targets):
                if not isinstance(target, _CamoufoxTarget):
                    continue
                scope = page if target.scope is None else target.scope
                _, known_indices, found_indices = scopes.setdefault(
                    id(scope), (scope, [], [])
                )
                (found_indices if side else known_indices).append(index)
        for scope, known_indices, found_indices in scopes.values():
            if not known_indices or not found_indices:
                continue
            try:
                positions, kept = await _evaluate_live(
                    scope,
                    _SAME_ELEMENTS_SCRIPT,
                    {
                        "known": [
                            cast("_CamoufoxTarget", known[index]).element
                            for index in known_indices
                        ],
                        "found": [
                            cast("_CamoufoxTarget", found[index]).element
                            for index in found_indices
                        ],
                    },
                    {},
                )
            except Exception as error:  # noqa: BLE001
                _raise_if_timeout(error)
                continue
            live_known = [known_indices[index] for index in kept["known"]]
            live_found = [found_indices[index] for index in kept["found"]]
            if not isinstance(positions, list) or len(positions) != len(live_found):
                continue
            for index, position in zip(live_found, positions, strict=True):
                if type(position) is int and 0 <= position < len(live_known):
                    matches[index] = live_known[position]
        return tuple(matches)

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool:
        page = self._page(tab_id)
        if not isinstance(around, _CamoufoxTarget):
            return False
        scope = page if around.scope is None else around.scope
        try:
            finished = await scope.evaluate(
                _NEAR_ANIMATIONS_SCRIPT,
                {"around": around.element, "margin": margin_px, "maxMs": timeout_ms},
            )
        except Exception as error:  # noqa: BLE001
            _raise_if_timeout(error)
            return False
        return finished is True

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]:
        page = self._page(tab_id)
        texts: list[str | None] = [None] * len(targets)
        scopes: dict[int, tuple[_AriaRefScope, list[int]]] = {}
        for index, target in enumerate(targets):
            if not isinstance(target, _CamoufoxTarget):
                continue
            scope = page if target.scope is None else target.scope
            scopes.setdefault(id(scope), (scope, []))[1].append(index)
        for scope, indices in scopes.values():
            try:
                found, kept = await _evaluate_live(
                    scope,
                    _ROW_TEXT_SCRIPT,
                    {
                        "elements": [
                            cast("_CamoufoxTarget", targets[index]).element
                            for index in indices
                        ]
                    },
                    {"limit": _ROW_TEXT_SCAN_CHARS},
                )
            except Exception as error:  # noqa: BLE001
                _raise_if_timeout(error)
                continue
            live = [indices[index] for index in kept["elements"]]
            if not isinstance(found, list) or len(found) != len(live):
                continue
            for index, text in zip(live, found, strict=True):
                if isinstance(text, str):
                    texts[index] = text
        return tuple(texts)

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry:
        page = self._page(tab_id)
        placements: list[DriverPlacement | None] = [None] * len(targets)
        scopes: dict[int, tuple[_AriaRefScope, list[int]]] = {id(page): (page, [])}
        for index, target in enumerate(targets):
            if not isinstance(target, _CamoufoxTarget):
                continue
            scope = page if target.scope is None else target.scope
            scopes.setdefault(id(scope), (scope, []))[1].append(index)
        scroll: DriverPoint | None = None
        viewport: DriverPoint | None = None
        for scope, indices in scopes.values():
            framed = scope is not page
            try:
                value, kept = await _evaluate_live(
                    scope,
                    _GEOMETRY_SCRIPT,
                    {
                        "elements": [
                            cast("_CamoufoxTarget", targets[index]).element
                            for index in indices
                        ]
                    },
                    {"framed": framed, "shown": shown},
                )
            except Exception as error:  # noqa: BLE001
                _raise_if_timeout(error)
                if framed:
                    continue
                raise ProtocolError(
                    OBSERVATION_FAILED, "the page's geometry could not be read"
                ) from None
            indices = [indices[index] for index in kept["elements"]]
            valid = (
                isinstance(value, list)
                and len(value) == 3
                and isinstance(value[1], list)
                and len(value[1]) == len(indices)
            )
            if framed and not valid:
                continue
            if not valid:
                raise ProtocolError(
                    OBSERVATION_FAILED, "the browser returned invalid geometry"
                )
            geometry = cast("list[object]", value)
            if not framed:
                scroll = _scroll_point(geometry[0])
                viewport = _scroll_point(geometry[2])
            measured = [
                _placement(placement) for placement in cast("list[object]", geometry[1])
            ]
            if framed:
                offset = await _frame_offset(
                    [
                        (
                            cast("_CamoufoxTarget", targets[index]).element,
                            placement.view,
                        )
                        for index, placement in zip(indices, measured, strict=True)
                        if placement is not None
                    ]
                )
                measured = [
                    None
                    if placement is None or offset is None
                    else dataclasses.replace(
                        placement,
                        view=DriverPoint(
                            placement.view.x + offset.x, placement.view.y + offset.y
                        ),
                    )
                    for placement in measured
                ]
            for index, placement in zip(indices, measured, strict=True):
                placements[index] = placement
        assert scroll is not None
        return DriverGeometry(scroll, tuple(placements), viewport)

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        page = self._page(tab_id)
        await _require_page_look_view(page, scroll, (point,))
        mark_visible_input()
        await self._glide_to(tab_id, page, Point(point.x, point.y))
        before = None if watch is None else await self._pixels(page, watch)
        await page.mouse.down()
        await asyncio.sleep(self._pointer_rng.uniform(*PRESS_DELAY_SECONDS))
        await self._dialogs.until_dialog(tab_id, page.mouse.up())
        return before

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None:
        return await self._pixels(self._page(tab_id), box)

    @staticmethod
    async def _pixels(page: CamoufoxPage, box: DriverBox) -> bytes | None:
        try:
            viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
            area = _intersect(_pixel_aligned(_VIEWPORT_ORIGIN_BOX, box), viewport)
            if area is None:
                return None
            return await page.screenshot(
                type="png",
                clip={
                    "x": area.x,
                    "y": area.y,
                    "width": area.width,
                    "height": area.height,
                },
                scale="css",
                caret="initial",
                timeout=engine_timeout_ms(),
            )
        except Exception as error:  # noqa: BLE001
            _raise_if_timeout(error)
            return None

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        page = self._page(tab_id)
        await _require_page_look_view(page, scroll, (start, end))
        mark_visible_input()
        await self._dialogs.until_dialog(
            tab_id,
            self._drag_between(
                tab_id, page, Point(start.x, start.y), Point(end.x, end.y), hold=hold
            ),
        )

    def held_pointer(self, tab_id: str) -> DriverPoint | None:
        point = self._pointers.get(tab_id)
        if tab_id not in self._held or point is None:
            return None
        return DriverPoint(point.x, point.y)

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None:
        page = self._page(tab_id)
        start = self.held_pointer(tab_id)
        if start is None:
            raise invalid_target(_NOTHING_HELD_DETAIL)
        if scroll is None:
            viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
            if not _in_viewport(viewport, Point(end.x, end.y)):
                raise invalid_target("the drag would leave the viewport")
        else:
            await _require_page_look_view(page, scroll, (end,))
        mark_visible_input()
        await self._dialogs.until_dialog(
            tab_id,
            self._drag_along(
                tab_id,
                page,
                Point(start.x, start.y),
                Point(end.x, end.y),
                hold=hold,
            ),
        )

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None:
        page = self._page(tab_id)
        if self.held_pointer(tab_id) is None:
            raise invalid_target(_NOTHING_HELD_DETAIL)
        mark_visible_input()
        before = None if watch is None else await self._pixels(page, watch)
        self._held.discard(tab_id)
        await self._dialogs.until_dialog(tab_id, page.mouse.up())
        return before

    async def drag(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        source_point: DriverPoint | None = None,
        destination: object | None = None,
        destination_point: DriverPoint | None = None,
        offset: DriverPoint | None = None,
        hold: bool = False,
    ) -> None:
        page = self._page(tab_id)
        drop_target = None if destination is None else self._scoped_target(destination)
        if (drop_target is None) == (offset is None):
            raise invalid_target("a drag needs a destination ref or an offset")
        planned: list[tuple[Point, Point]] = []

        async def ends(element: CamoufoxElement) -> tuple[Point, Point]:
            start = await _point_in(page, element, source_point)
            if drop_target is None:
                assert offset is not None
                return start, Point(start.x + offset.x, start.y + offset.y)
            return start, await _point_in(page, drop_target.element, destination_point)

        async def plan(element: CamoufoxElement) -> None:
            await _wait_for_element_states(element, *_ENABLED_INPUT_STATES)
            viewport = _viewport_box(await page.evaluate(_VIEWPORT_SCRIPT))
            start, end = await ends(element)
            if not (_in_viewport(viewport, start) and _in_viewport(viewport, end)):
                before = _scroll_point(await page.evaluate(_SCROLL_SCRIPT))
                await element.scroll_into_view_if_needed(timeout=engine_timeout_ms())
                start, end = await ends(element)
                if not _in_viewport(viewport, end):
                    after = _scroll_point(await page.evaluate(_SCROLL_SCRIPT))
                    raise invalid_target(drop_outside_after_scroll(before, after))
            planned.append((start, end))

        async def drag_along(_element: CamoufoxElement) -> None:
            await self._drag_between(tab_id, page, *planned[-1], hold=hold)

        await self._run_element_input(
            tab_id, target, mark_visible_input, plan, drag_along
        )

    async def _drag_between(
        self,
        tab_id: str,
        page: CamoufoxPage,
        start: Point,
        end: Point,
        *,
        hold: bool = False,
    ) -> None:
        await self._glide_to(tab_id, page, start)
        await page.mouse.down()
        self._held.add(tab_id)
        await asyncio.sleep(self._pointer_rng.uniform(*_DRAG_HOLD_SECONDS))
        await self._drag_along(tab_id, page, start, end, hold=hold)

    async def _drag_along(
        self, tab_id: str, page: CamoufoxPage, start: Point, end: Point, *, hold: bool
    ) -> None:
        await glide(page.mouse, start, end, self._pointer_rng, asyncio.sleep)
        await page.mouse.move(end.x + 1, end.y)
        await page.mouse.move(end.x, end.y)
        self._pointers[tab_id] = end
        if hold:
            return
        await asyncio.sleep(self._pointer_rng.uniform(*_DRAG_DROP_PAUSE_SECONDS))
        self._held.discard(tab_id)
        await page.mouse.up()

    async def _glide_to(
        self, tab_id: str, page: CamoufoxPage | CamoufoxStreamedPage, end: Point
    ) -> None:
        start = self._pointers.get(tab_id)
        if start is None:
            start = approach_start(end, self._pointer_rng)
            await page.mouse.move(start.x, start.y)
        await glide(page.mouse, start, end, self._pointer_rng, asyncio.sleep)
        self._pointers[tab_id] = end
        await asyncio.sleep(self._pointer_rng.uniform(*SETTLE_DELAY_SECONDS))

    async def _pointed(
        self,
        tab_id: str,
        element: CamoufoxElement,
        action: Callable[[], Awaitable[object]],
    ) -> None:
        point = await _clickable_point(element)
        self._pointers.pop(tab_id, None)
        await action()
        if point is not None:
            self._pointers[tab_id] = point

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_until_pointer_ready(element, *_HOVER_INPUT_STATES),
            lambda element: self._pointed(
                tab_id, element, lambda: element.hover(timeout=engine_timeout_ms())
            ),
        )

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._choose(tab_id, target, mark_visible_input, True)

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._choose(tab_id, target, mark_visible_input, False)

    async def _choose(
        self,
        tab_id: str,
        target: object,
        mark_visible_input: VisibleInputMarker,
        checked: bool | None,
    ) -> None:
        hidden: str | None = None
        settled = False

        async def prepare(element: CamoufoxElement) -> None:
            nonlocal hidden, settled
            hidden = await _hidden_choice(element)
            if hidden is None:
                if checked is not None and await element.is_checked() is checked:
                    settled = True
                    return
                await _wait_until_pointer_ready(element, *_POINTER_INPUT_STATES)
                return
            if hidden == "radio" and checked is False:
                raise invalid_target(_INVALID_CHECK_TARGET_DETAIL)
            await _wait_for_element_states(element, "enabled")

        async def send(element: CamoufoxElement) -> None:
            if hidden is not None:
                await _press_choice(element, checked)
                return
            press = (
                element.click
                if checked is None
                else element.check
                if checked
                else element.uncheck
            )
            if settled:
                await press(timeout=engine_timeout_ms())
                return
            await self._pointed(
                tab_id, element, lambda: press(timeout=engine_timeout_ms())
            )

        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            prepare,
            send,
            invalid_detail=(
                _INVALID_INPUT_TARGET_DETAIL
                if checked is None
                else _INVALID_CHECK_TARGET_DETAIL
            ),
        )

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        replacement: _CamoufoxTarget | None = None

        async def send(element: CamoufoxElement) -> None:
            nonlocal replacement
            typing, replaced = await _typing_element(element)
            if replaced:
                replacement = self._stand_in(target, typing)
            await typing.fill(text, timeout=engine_timeout_ms())

        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_EDITABLE_INPUT_STATES),
            send,
        )
        return replacement

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None:
        keys: str | None = None
        replacement: _CamoufoxTarget | None = None

        async def prepare(element: CamoufoxElement) -> None:
            nonlocal keys
            keys = await _segment_keys(element, text)
            await _wait_for_element_states(element, *_EDITABLE_INPUT_STATES)

        async def send(element: CamoufoxElement) -> None:
            nonlocal replacement
            typing, replaced = await _typing_element(element)
            if replaced:
                replacement = self._stand_in(target, typing)
            if keys is None:
                await _append_text(typing, text)
            else:
                await typing.type(keys, timeout=engine_timeout_ms())

        await self._run_element_input(tab_id, target, mark_visible_input, prepare, send)
        return replacement

    def _stand_in(self, target: object, element: CamoufoxElement) -> _CamoufoxTarget:
        return _CamoufoxTarget(element, "", self._scoped_target(target).scope)

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        if target is None:
            page = self._page(tab_id)
            mark_visible_input()
            await self._dialogs.until_dialog(tab_id, page.keyboard.press(key))
            return
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_ENABLED_INPUT_STATES),
            lambda element: element.press(key, timeout=engine_timeout_ms()),
        )

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            _prepare_select,
            lambda element: element.select_option(value, timeout=engine_timeout_ms()),
            invalid_detail=_INVALID_SELECT_TARGET_DETAIL,
        )

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        page = cast("Any", self._page(tab_id))
        payload = {"name": file.name, "mimeType": "", "buffer": file.content}
        file_input = False

        async def prepare(element: CamoufoxElement) -> None:
            nonlocal file_input
            file_input = await element.evaluate(_FILE_INPUT_SCRIPT) is True
            if not file_input:
                await _wait_until_pointer_ready(element, *_POINTER_INPUT_STATES)

        async def choose(element: CamoufoxElement) -> None:
            if file_input:
                await element.set_input_files(payload, timeout=engine_timeout_ms())
                return
            clicked = False
            try:
                async with page.expect_file_chooser(
                    timeout=engine_timeout_ms(_FILE_CHOOSER_WAIT_MS)
                ) as opened:
                    await self._pointed(
                        tab_id,
                        element,
                        lambda: element.click(timeout=engine_timeout_ms()),
                    )
                    clicked = True
                chooser = await opened.value
            except Exception as error:
                if clicked and _is_playwright_timeout(error):
                    raise invalid_target(_NO_FILE_CHOOSER_DETAIL) from None
                raise
            await chooser.set_files(payload, timeout=engine_timeout_ms())
            self._activity.take_unanswered_file_chooser(tab_id)

        await self._run_element_input(
            tab_id, target, mark_visible_input, prepare, choose
        )

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None:
        page = self._page(tab_id)
        horizontal, sign = _scroll_horizontal(direction), _scroll_sign(direction)
        interrupted: list[bool] = []
        if target is None:
            spot = await _page_scroll_point(
                page, horizontal, sign, pixels, self._wheel_aim(tab_id)
            )
            mark_visible_input()
            await self._reach_wheel_spot(tab_id, page, spot, _PAGE_WHEEL)
            scrolled = await self._dialogs.until_dialog(
                tab_id,
                self._wheel_scroll(
                    page,
                    lambda: page.evaluate(_PAGE_SCROLL_STATE_SCRIPT, horizontal),
                    horizontal,
                    sign,
                    pixels,
                    stopped=lambda: bool(interrupted),
                    misrouted=_PAGE_WHEEL_MISROUTED,
                ),
            )
            self._wheeled[tab_id] = (asyncio.get_running_loop().time(), _PAGE_WHEEL)
            if scrolled is None:
                interrupted.append(True)
            return scrolled
        routes: list[_ScrollRoute | None] = []
        results: list[DriverScroll] = []

        async def plan(element: CamoufoxElement) -> None:
            await _wait_for_element_states(element, *_ELEMENT_SCROLL_STATES)
            routes.append(
                await _visible_scroll_route(
                    element,
                    horizontal,
                    sign,
                    pixels,
                    functools.partial(self._wheel_aim, tab_id),
                )
            )

        async def wheel(_element: CamoufoxElement) -> None:
            route = routes[-1]
            if route is None:
                results.append(DriverScroll(0, ScrollStop.UNSCROLLABLE))
                return
            assert route.spot is not None
            await self._reach_wheel_spot(tab_id, page, route.spot, None)
            results.append(
                await self._wheel_scroll(
                    page,
                    lambda: route.scroller.evaluate(_SCROLL_STATE_SCRIPT, horizontal),
                    horizontal,
                    sign,
                    pixels,
                    stopped=lambda: bool(interrupted),
                )
            )
            self._wheeled[tab_id] = (asyncio.get_running_loop().time(), None)

        try:
            await self._run_element_input(
                tab_id, target, mark_visible_input, plan, wheel
            )
        finally:
            if not results:
                interrupted.append(True)
            for route in routes:
                if route is not None:
                    with contextlib.suppress(Exception):
                        await route.handle.dispose()
        return results[-1] if results else None

    def _wheel_aim(self, tab_id: str) -> dict[str, object]:
        return _wheel_aim(self._pointers.get(tab_id), self._pointer_rng)

    async def _reach_wheel_spot(
        self, tab_id: str, page: CamoufoxPage, spot: _WheelSpot, scroller: str | None
    ) -> None:
        if not spot.still:
            await self._glide_to(tab_id, page, spot.point)
            return
        wheeled = self._wheeled.get(tab_id)
        if wheeled is None or (scroller is not None and wheeled[1] == scroller):
            return
        ends = wheeled[0] + _WHEEL_TRANSACTION_SECONDS
        await asyncio.sleep(max(0.0, ends - asyncio.get_running_loop().time()))

    async def _wheel_scroll(
        self,
        page: CamoufoxPage,
        read: Callable[[], Awaitable[object]],
        horizontal: bool,
        sign: int,
        pixels: int,
        *,
        stopped: Callable[[], bool],
        misrouted: str | None = None,
    ) -> DriverScroll:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + min(_SCROLL_BUDGET_SECONDS, engine_timeout_ms() / 2000)
        state = _scroll_state(await read())
        start = state.position
        sent = 0
        rechecked = False
        while not stopped() and loop.time() < deadline:
            remaining = pixels - sign * (state.position - start)
            if remaining < _SCROLL_ROOM_TOLERANCE_PX:
                break
            room = state.limit - state.position if sign > 0 else state.position
            distance = math.floor(min(pixels - sent, room))
            if distance < 1:
                if sent >= pixels and not rechecked:
                    rechecked = True
                    state = await _settled_scroll(read, state.position, patient=True)
                    continue
                if sent or misrouted is None:
                    break
                distance = min(math.floor(remaining), round(_SCROLL_STEP_PX))
            await self._wheel_burst(
                page, horizontal, sign, distance, state.size, deadline, stopped
            )
            first = sent == 0
            sent += distance
            before = state.position
            state = await _settled_scroll(read, before, patient=room >= 1)
            if abs(state.position - before) < _SCROLL_ROOM_TOLERANCE_PX:
                if first and room >= 1 and misrouted is not None:
                    raise RuntimeError(misrouted)
                break
        moved = max(0, round(sign * (state.position - start)))
        if moved >= pixels - _SCROLL_ROOM_TOLERANCE_PX:
            return DriverScroll(moved)
        at_edge = (
            state.limit - state.position < _SCROLL_ROOM_TOLERANCE_PX
            if sign > 0
            else state.position < _SCROLL_ROOM_TOLERANCE_PX
        )
        return DriverScroll(moved, ScrollStop.EDGE if at_edge else ScrollStop.STALLED)

    async def _wheel_burst(
        self,
        page: CamoufoxPage,
        horizontal: bool,
        sign: int,
        distance: int,
        view_size: float,
        deadline: float,
        stopped: Callable[[], bool],
    ) -> None:
        rng = self._pointer_rng
        loop = asyncio.get_running_loop()
        cap = max(1.0, view_size * _SCROLL_STEP_VIEW_SHARE)
        mean = min(cap, max(_SCROLL_STEP_PX, distance / _SCROLL_EVENTS_PER_BURST))
        flick = rng.randint(*_SCROLL_FLICK_EVENTS)
        sent = 0
        while sent < distance:
            step = max(
                1,
                round(
                    min(cap, distance - sent, mean * rng.uniform(*_SCROLL_STEP_JITTER))
                ),
            )
            delta = sign * step
            await page.mouse.wheel(
                delta if horizontal else 0, 0 if horizontal else delta
            )
            sent += step
            if sent >= distance or stopped() or loop.time() >= deadline:
                return
            flick -= 1
            if flick == 0:
                flick = rng.randint(*_SCROLL_FLICK_EVENTS)
                await asyncio.sleep(rng.uniform(*_SCROLL_FLICK_PAUSE_SECONDS))
            else:
                await asyncio.sleep(rng.uniform(*_SCROLL_EVENT_GAP_SECONDS))

    @staticmethod
    def _input_type(result: object) -> str | None:
        if result is None:
            return None
        if isinstance(result, str):
            return result
        raise ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid element inspection"
        )

    @staticmethod
    def _inspection_payload(result: object) -> tuple[str | None, object | None]:
        invalid = ProtocolError(
            OBSERVATION_FAILED, "the browser returned an invalid element inspection"
        )
        if not isinstance(result, Mapping):
            raise invalid
        input_type = result.get("type")
        if input_type is not None and not isinstance(input_type, str):
            raise invalid
        return input_type, result.get("value")

    def _scoped_target(self, target: object) -> _CamoufoxTarget:

        if not isinstance(target, _CamoufoxTarget):
            raise ProtocolError(STALE_REF, "element is detached")
        return target

    async def _wait_until(
        self, timeout_ms: int, description: str, condition: Callable[[], object]
    ) -> None:

        loop = asyncio.get_running_loop()
        deadline = loop.time() + timeout_ms / 1000
        while True:
            result = condition()
            if asyncio.iscoroutine(result):
                result = await result
            if result is True:
                return
            if loop.time() >= deadline:
                raise ProtocolError(WAIT_TIMEOUT, f"{description} wait timed out")
            await asyncio.sleep(_WAIT_POLL_SECONDS)

    async def _read_rendered_root(
        self,
        root: CamoufoxElement,
        scope: object | None = None,
        controls: Sequence[_CamoufoxTarget] = (),
        media: Sequence[_CamoufoxTarget] = (),
    ) -> DriverRenderedText:
        scoped_controls = [control for control in controls if control.scope is scope]
        scoped_media = [target for target in media if target.scope is scope]
        marked = [*scoped_controls, *scoped_media]
        frame_elements = await root.query_selector_all("iframe, frame")
        raw_parts = await root.evaluate(
            _RENDERED_PARTS_SCRIPT,
            {
                "controls": [control.element for control in scoped_controls],
                "media": [item.element for item in scoped_media],
                "frames": frame_elements,
            },
        )
        if not isinstance(raw_parts, list):
            raise TypeError("browser returned invalid rendered text")
        parts: list[DriverTextChunk | DriverControlMark | DriverChildFrame] = []
        for raw in raw_parts:
            if not isinstance(raw, Mapping):
                raise TypeError("browser returned invalid rendered text part")
            text = raw.get("text")
            if isinstance(text, str):
                parts.append(DriverTextChunk(text))
                continue
            control_index = raw.get("control")
            if control_index is not None:
                if (
                    isinstance(control_index, bool)
                    or not isinstance(control_index, int)
                    or not 0 <= control_index < len(marked)
                ):
                    raise TypeError("browser returned invalid control position")
                value = raw.get("value")
                placeholder = raw.get("placeholder")
                shown = raw.get("shown")
                if not all(
                    isinstance(field, (str, type(None)))
                    for field in (value, placeholder, shown)
                ):
                    raise TypeError("browser returned an invalid field value")
                parts.append(
                    DriverControlMark(marked[control_index], value, placeholder, shown)
                )
                continue
            frame_index = raw.get("frame")
            if isinstance(frame_index, bool) or not isinstance(frame_index, int):
                raise TypeError("browser returned invalid frame position")
            document: DriverRenderedText | None = None
            if 0 <= frame_index < len(frame_elements):
                try:
                    frame = await frame_elements[frame_index].content_frame()
                    if frame is not None:
                        frame_root = await frame.locator("body").element_handle(
                            timeout=engine_timeout_ms(_FRAME_READY_TIMEOUT_MS)
                        )
                        document = await self._read_rendered_root(
                            frame_root, frame, controls, media
                        )
                except Exception:  # noqa: BLE001
                    document = None
            parts.append(DriverChildFrame(document))
        return DriverRenderedText(tuple(parts))

    def _require_context(self) -> CamoufoxContext:
        if self._context is None:
            raise ProtocolError(BROWSER_CRASHED, "the browser context is not running")
        return self._context

    def _page(self, tab_id: str) -> CamoufoxPage:
        page = self._pages.get(tab_id)
        if page is None or page.is_closed():
            raise ProtocolError(NOT_FOUND, "tab was not found")
        return page

    def _register(self, page: CamoufoxPage, requested_id: str | None = None) -> str:
        if page.is_closed():
            raise ProtocolError(BROWSER_CRASHED, "the browser tab could not be created")
        context = self._context
        if requested_id is None:
            tab_id = f"tab-{next(self._tab_numbers)}"
        else:
            tab_id = requested_id
        self._pages[tab_id] = page
        self._tab_ids[page] = tab_id
        page.on(
            "close",
            lambda closed_page: self._on_page_closed(
                cast("CamoufoxPage", closed_page), context
            ),
        )
        page.on("response", lambda response: self._on_page_response(page, response))
        page.on("download", lambda download: self._on_download(page, download))
        page.on("filechooser", lambda _chooser: self._on_file_chooser(page))
        page.on(
            "framenavigated",
            lambda frame: self._on_page_frame_navigated(
                page, cast("CamoufoxFrame", frame)
            ),
        )
        return tab_id

    def _track_request(self, request: Any, started: bool) -> None:
        try:
            frame = request.frame
            page = frame.page
        except Exception:  # noqa: BLE001
            return
        if started:
            self._activity.request_started(page, request)
            self._bodies.requested(page, request)
            self._media.requested(page, request)
            watch = self._frame_navigation_watch(page)
            if watch is not None:
                watch.request_started(frame, request)
        else:
            self._activity.request_ended(page, request)
            self._bodies.request_ended(page, request)
            self._media.request_ended(page, request)

    def _note_failed_navigation(self, request: Any) -> None:
        try:
            frame = request.frame
            page = frame.page
        except Exception:  # noqa: BLE001
            return
        watch = self._frame_navigation_watch(page)
        if watch is not None:
            watch.request_failed(frame, request)

    def _frame_navigation_watch(self, page: object) -> _FrameNavigationWatch | None:
        tab_id = self._tab_ids.get(cast("CamoufoxPage", page))
        return None if tab_id is None else self._navigation_watches.get(tab_id)

    def _on_page_response(self, page: CamoufoxPage, response: Any) -> None:
        self._bodies.response(page, response)
        self._media.response(page, response)
        self._downloads.response(page, response)
        self._page_loads.response(page, response)

    def _on_download(self, page: CamoufoxPage, download: Any) -> None:
        tab_id = self._tab_ids.get(page)
        if tab_id is None:
            self._downloads.discard(download)
            return
        watch = self._navigation_watches.get(tab_id)
        if watch is not None:
            watch.download_started(download.url)
        self._downloads.started(tab_id, page, download)
        if self._download_started_handler is not None:
            self._download_started_handler(tab_id)

    def _on_file_chooser(self, page: CamoufoxPage) -> None:
        tab_id = self._tab_ids.get(page)
        if tab_id is not None:
            self._activity.file_chooser_opened(tab_id)

    async def _answer_dialog(self, dialog: Any) -> None:
        tab_id = self._tab_ids.get(dialog.page)
        if tab_id is not None:
            described = DriverDialog(
                str(dialog.type), str(dialog.message), str(dialog.default_value)
            )
            if self._dialogs.hold(tab_id, dialog, described):
                return
            self._activity.dialog_opened(tab_id, described.kind, described.message)
        try:
            await dialog.dismiss()
        except Exception:  # noqa: BLE001, S110
            pass

    def _on_page_frame_navigated(
        self, page: CamoufoxPage, frame: CamoufoxFrame
    ) -> None:
        if frame.parent_frame is not None:
            return
        self._bodies.navigated(page)
        tab_id = self._tab_ids.get(page)
        if tab_id is not None:
            self._page_loads.navigated(page, tab_id, frame.url)
        if tab_id is None:
            return
        if self._navigation_handler is not None:
            self._navigation_handler(tab_id, frame.url)
        if self._document_changed_handler is not None:
            self._document_changed_handler(tab_id)

    def _on_page_closed(
        self, page: CamoufoxPage, context: CamoufoxContext | None = None
    ) -> None:
        if context is not None and not self._context_is_current(context):
            return
        tab_id = self._tab_ids.pop(page, None)
        self._page_loads.forget(page, tab_id)
        self._activity.forget(page, tab_id)
        self._downloads.forget(page, tab_id)
        self._bodies.forget(page)
        self._media.forget(page)
        if tab_id is None:
            return
        self._dialogs.forget(tab_id)
        self._navigation_watches.pop(tab_id, None)
        self._pages.pop(tab_id, None)
        self._pointers.pop(tab_id, None)
        self._held.discard(tab_id)
        self._wheeled.pop(tab_id, None)
        if (
            page not in self._expected_page_closes
            and self._page_closed_handler is not None
        ):
            self._page_closed_handler(tab_id)

    def _on_context_page(
        self, context: CamoufoxContext, page: CamoufoxPage
    ) -> asyncio.Task[None] | None:
        if not self._context_is_current(context) or page.is_closed():
            return None
        if page in self._tab_ids or page in self._startup_pages:
            return None
        if self._explicit_page_creation:
            if page not in self._pending_created_pages:
                self._pending_created_pages.append(page)
            return None
        return self._schedule_page_opened(page, context)

    def _release_pending_created_pages(
        self, requested_page: CamoufoxPage | None, context: CamoufoxContext
    ) -> None:
        pending, self._pending_created_pages = self._pending_created_pages, []
        for page in pending:
            if page is not requested_page:
                self._schedule_page_opened(page, context)

    def _retain_cancelled_pages(
        self, requested_page: CamoufoxPage | None, context: CamoufoxContext
    ) -> None:
        pending, self._pending_created_pages = self._pending_created_pages, []
        pages: list[CamoufoxPage] = []
        for page in (*pending, requested_page):
            if page is not None and page not in pages:
                pages.append(page)
        for page in pages:
            if page.is_closed():
                self._on_page_closed(page, context)
                continue
            if self._context_is_current(context) and page not in self._tab_ids:
                self._register(page)
        for page in pages:
            if not page.is_closed():
                self._schedule_cancelled_page_cleanup(page, context)

    def _schedule_page_opened(
        self, page: CamoufoxPage, context: CamoufoxContext
    ) -> asyncio.Task[None] | None:
        if (
            not self._context_is_current(context)
            or page.is_closed()
            or page in self._event_pages
            or page in self._tab_ids
        ):
            return None
        self._event_pages.add(page)
        task = asyncio.create_task(self._report_page_opened(page, context))
        self._event_tasks.add(task)
        task.add_done_callback(self._event_tasks.discard)
        return task

    def _schedule_cancelled_page_cleanup(
        self, page: CamoufoxPage, context: CamoufoxContext
    ) -> None:
        task = asyncio.create_task(self._cleanup_cancelled_page(page, context))
        self._event_tasks.add(task)
        task.add_done_callback(self._event_tasks.discard)

    @staticmethod
    def _consume_task_result(task: asyncio.Task[object]) -> None:
        try:
            task.result()
        except BaseException:  # noqa: BLE001,S110
            pass

    def _track_cleanup_task(self, page: CamoufoxPage) -> asyncio.Task[None]:
        task = asyncio.create_task(self._close_page_without_event(page))
        self._cleanup_tasks.add(task)
        task.add_done_callback(self._cleanup_task_done)
        return task

    def _cleanup_task_done(self, task: asyncio.Task[None]) -> None:
        self._cleanup_tasks.discard(task)
        self._consume_task_result(task)

    def _handoff_cleanup_task(
        self, page: CamoufoxPage, task: asyncio.Task[None]
    ) -> None:
        if not task.done():
            task.cancel()
        self._expected_page_closes.discard(page)

    async def _try_close_page(self, page: CamoufoxPage) -> bool:
        task = self._track_cleanup_task(page)
        try:
            done, _ = await asyncio.wait(
                (task,), timeout=_CANCELLED_PAGE_CLOSE_TIMEOUT_SECONDS
            )
        except asyncio.CancelledError:
            self._handoff_cleanup_task(page, task)
            raise
        if task not in done:
            self._handoff_cleanup_task(page, task)
            return False
        try:
            task.result()
        except BaseException:  # noqa: BLE001
            return False
        return page.is_closed()

    async def _cleanup_cancelled_page(
        self, page: CamoufoxPage, context: CamoufoxContext
    ) -> None:
        closed = await self._try_close_page(page)
        if not closed and self._context_is_current(context) and not page.is_closed():
            await self._report_page_opened(page, context)

    def _page_is_current(self, page: CamoufoxPage, context: CamoufoxContext) -> bool:
        if not self._context_is_current(context):
            return False
        if page.is_closed():
            self._on_page_closed(page, context)
            return False
        return True

    async def _report_page_opened(
        self,
        page: CamoufoxPage,
        context: CamoufoxContext,
        retried: bool = False,
    ) -> None:
        if not self._page_is_current(page, context):
            self._event_pages.discard(page)
            return
        try:
            tab_id = self._tab_ids.get(page)
            if tab_id is None:
                landing = page.url
                tab_id = self._register(page)
                if on_the_web(landing):
                    await self._record_landing(page, tab_id, landing)
            opener_tab_id = None if retried else await self._resolve_opener(page)
            if not self._page_is_current(page, context):
                return
            title = ""
            try:
                title = await page.title()
            except Exception:  # noqa: BLE001,S110
                pass
            if not self._page_is_current(page, context):
                return
            tab = DriverTab(tab_id, page.url, title)
            if self._handler is None:
                return
            try:
                await self._handler(
                    DriverPageOpened(tab=tab, opener_tab_id=opener_tab_id)
                )
            except Exception:  # noqa: BLE001
                if retried:
                    return
                closed = await self._try_close_page(page)
                if page.is_closed():
                    self._forget(tab_id, page)
                elif (
                    not closed
                    and self._context_is_current(context)
                    and not page.is_closed()
                ):
                    await self._report_page_opened(page, context, True)
        finally:
            self._event_pages.discard(page)

    async def _record_landing(self, page: CamoufoxPage, tab_id: str, url: str) -> None:
        load = await landing_load(page, url)
        if self._tab_ids.get(page) == tab_id:
            self._page_loads.landed(tab_id, load)

    def _take_startup_page(self) -> CamoufoxPage | None:
        while self._startup_pages:
            page = self._startup_pages.pop(0)
            if not page.is_closed():
                return page
        return None

    async def _resolve_opener(self, page: CamoufoxPage) -> str | None:
        try:
            opener = await page.opener()
        except Exception:  # noqa: BLE001
            return None
        if opener is None:
            return None
        return self._tab_ids.get(opener)

    def _forget(self, tab_id: str, page: CamoufoxPage) -> None:
        if self._tab_ids.get(page) != tab_id or not page.is_closed():
            return
        self._pages.pop(tab_id, None)
        self._pointers.pop(tab_id, None)
        self._held.discard(tab_id)
        self._wheeled.pop(tab_id, None)
        self._tab_ids.pop(page, None)
        self._bodies.forget(page)
        self._media.forget(page)

    async def _forget_tab(self, tab_id: str, page: CamoufoxPage) -> None:
        try:
            await self._close_page(page)
        finally:
            self._forget(tab_id, page)

    async def _goto(
        self, page: CamoufoxPage, url: str, wait_until: LoadState | None = None
    ) -> None:
        state = (wait_until or LoadState.DOM_CONTENT_LOADED).value
        try:
            await page.goto(url, wait_until=state, timeout=engine_timeout_ms())
        except Exception as error:  # noqa: BLE001
            tab_id = self._tab_ids.get(page)
            if (
                tab_id is not None
                and _is_page_level_error(error)
                and classify_navigation_failure(error)
                is NavigationFailureReason.DOWNLOAD_STARTED
                and await self._downloads.wait_started(
                    tab_id, engine_timeout_ms(_DOWNLOAD_START_GRACE_MS) / 1000
                )
            ):
                return
            self._raise_navigation_error(error, page)

    def _raise_navigation_error(self, error: Exception, page: CamoufoxPage) -> NoReturn:
        if isinstance(error, ProtocolError):
            raise error
        _raise_if_timeout(error)
        if _is_page_level_error(error):
            raise navigation_failure(classify_navigation_failure(error)) from None
        raise self._page_unavailable(
            page, "the browser page failed to navigate"
        ) from error

    def _page_unavailable(self, page: CamoufoxPage, detail: str) -> ProtocolError:
        if page.is_closed() and not self._context_lost:
            return ProtocolError(NOT_FOUND, "tab was not found")
        return ProtocolError(BROWSER_CRASHED, detail)

    async def _read_title(self, page: CamoufoxPage) -> str:
        try:
            return await asyncio.wait_for(
                page.title(), timeout=engine_timeout_ms() / 1000
            )
        except Exception as error:
            if isinstance(error, ProtocolError):
                raise
            _raise_if_timeout(error)
            raise self._page_unavailable(
                page, "the browser page title could not be read"
            ) from error

    async def _describe(self, tab_id: str, page: CamoufoxPage) -> DriverTab:
        if page.is_closed():
            raise self._page_unavailable(
                page, "the browser page could not be described"
            )
        title = await self._read_title(page)
        if page.is_closed():
            raise self._page_unavailable(
                page, "the browser page could not be described"
            )
        return DriverTab(tab_id, page.url, title)

    async def _close_page(self, page: CamoufoxPage) -> None:
        try:
            await self._close_page_without_event(page)
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "a browser page failed to close"
            ) from error

    async def _close_page_without_event(self, page: CamoufoxPage) -> None:
        self._expected_page_closes.add(page)
        try:
            await page.close()
        finally:
            self._expected_page_closes.discard(page)

    async def _cancel_page_events(self) -> None:
        tasks = tuple(self._event_tasks)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._event_tasks.clear()

    def _reset_pages(self) -> None:
        self._page_loads.reset()
        self._activity.reset()
        self._downloads.reset()
        self._bodies.reset()
        self._media.reset()
        self._dialogs.reset()
        self._pages.clear()
        self._tab_ids.clear()
        self._startup_pages.clear()
        self._pending_created_pages.clear()
        self._event_pages.clear()
        self._navigation_watches.clear()
        self._expected_page_closes.clear()
        self._explicit_page_creation = False


@dataclass(eq=False)
class _Jar:
    context: CamoufoxContext
    pages: set[CamoufoxPage] = dataclasses.field(default_factory=set)
    opening: int = 0


class PrivateCamoufoxDriver(CamoufoxDriver):
    def __init__(
        self,
        config: CamoufoxDriverConfig,
        *,
        transport: PrivateCamoufoxTransport | None = None,
        process_table: ProcessTable | None = None,
        tab_numbers: Iterator[int] | None = None,
    ) -> None:
        self._config = config
        self._private_transport: PrivateCamoufoxTransport = (
            transport if transport is not None else AsyncCamoufoxTransport()
        )
        self._process_table = process_table
        self._private_processes: BrowserProcesses | None = None
        self._browser: CamoufoxBrowser | None = None
        self._jars: dict[str, _Jar] = {}
        self._page_jars: dict[CamoufoxPage, str] = {}
        self._closing_jars: dict[str, asyncio.Task[None]] = {}
        self._jar_lock = asyncio.Lock()
        self._init_pages(tab_numbers)

    @property
    def running(self) -> bool:
        return self._browser is not None and not self._context_lost

    async def start(self) -> None:
        if self.running:
            raise RuntimeError("the private browser is already started")
        if self._browser is not None or self._private_processes is not None:
            await self._teardown_browser(require_exit=True)
        identity = _read_identity(self._config.identity_path)
        firefox_version = self._verify_browser_build()
        browser_executable = executable_path(self._config.browser_dir)
        launch = CamoufoxLaunch(
            executable_path=browser_executable,
            user_data_dir=None,
            identity=identity,
            firefox_version=firefox_version,
            addon_paths=self._config.addon_paths,
            ignore_https_errors=self._config.ignore_https_errors,
            disable_addons=self._config.disable_addons,
            proxy=self._config.proxy,
            update_media_plugins=self._config.update_media_plugins,
        )
        try:
            browser = await self._private_transport.launch_browser(launch)
        except Exception as error:
            with contextlib.suppress(Exception):
                await self._private_transport.shutdown_browser()
            if isinstance(error, ProtocolError):
                raise
            raise ProtocolError(
                BROWSER_CRASHED, "the private browser failed to start"
            ) from error
        self._browser = browser
        self._context_lost = False
        browser.on("disconnected", lambda _browser: self._browser_lost(browser))
        try:
            self._private_processes = await self._launched_processes(browser_executable)
        except BaseException:
            await self._teardown_browser(require_exit=False)
            raise

    async def _launched_processes(self, browser_executable: str) -> BrowserProcesses:
        table = (
            self._process_table
            if self._process_table is not None
            else (PsProcessTable())
        )
        driver_pid = self._private_transport.driver_pid()
        try:
            profile = (
                None
                if driver_pid is None
                else await asyncio.to_thread(
                    launched_profile, table, driver_pid, browser_executable
                )
            )
        except ProcessTableError:
            profile = None
        if profile is None:
            raise ProtocolError(
                BROWSER_CRASHED, "the private browser's process could not be found"
            )
        persistent = self._config.profile_dir
        if profile.resolve().is_relative_to(persistent.resolve()):
            raise ProtocolError(
                PROFILE_IN_USE, "the private browser opened the persistent profile"
            )
        processes = BrowserProcesses(
            profile, table=table, policy=self._config.shutdown_policy
        )
        await processes.adopt()
        return processes

    def _browser_lost(self, browser: CamoufoxBrowser) -> None:
        if browser is not self._browser:
            return
        self._context_lost = True
        for page in tuple(self._tab_ids):
            self._on_page_closed(page)

    async def stop(self) -> None:
        await self._teardown_browser(
            require_exit=True,
            shutdown_failure_detail="the private browser failed to close",
        )

    async def recover(self) -> None:
        await self._teardown_browser(require_exit=True)
        await self.start()

    async def check_health(self) -> None:
        if self._browser is None or self._context_lost:
            raise ProtocolError(BROWSER_CRASHED, "the private browser is not running")
        jar = next(iter(self._jars.values()), None)
        if jar is None:
            return
        try:
            await jar.context.cookies("about:blank")
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the private browser failed its liveness probe"
            ) from error

    def launch_configuration(self) -> LaunchConfiguration | None:
        return None

    async def _teardown_browser(
        self, *, require_exit: bool, shutdown_failure_detail: str | None = None
    ) -> None:
        browser, self._browser = self._browser, None
        await self._cancel_page_events()
        self._reset_pages()
        self._jars.clear()
        self._page_jars.clear()
        closing = tuple(self._closing_jars.values())
        self._closing_jars.clear()
        for task in closing:
            task.cancel()
        await asyncio.gather(*closing, return_exceptions=True)
        processes = self._private_processes
        shutdown = None if browser is None else self._private_transport.shutdown_browser
        if processes is None:
            if shutdown is not None:
                with contextlib.suppress(Exception):
                    await shutdown()
            return
        outcome = await processes.close(shutdown)
        if outcome.exited:
            self._private_processes = None
        elif require_exit:
            raise ProtocolError(
                BROWSER_CRASHED, "the private browser process did not exit"
            )
        if shutdown_failure_detail is not None and outcome.shutdown_error is not None:
            raise ProtocolError(
                BROWSER_CRASHED, shutdown_failure_detail
            ) from outcome.shutdown_error

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if jar is None:
            raise invalid_target("a private tab needs its session's jar")
        if tab_id is not None and tab_id in self._pages:
            raise ProtocolError(BROWSER_STATE_CHANGED, "the tab ID is already in use")
        held = await self._open_jar(jar)
        try:
            tab = await self._create_tab_in(held.context, url, tab_id, None)
            page = self._pages.get(tab.tab_id)
            if page is not None and not page.is_closed():
                held.pages.add(page)
                self._page_jars[page] = jar
            return tab
        finally:
            held.opening -= 1
            self._release_jar(jar, held)

    async def _open_jar(self, name: str) -> _Jar:
        async with self._jar_lock:
            browser = self._browser
            if browser is None or self._context_lost:
                raise ProtocolError(
                    BROWSER_CRASHED, "the private browser is not running"
                )
            held = self._jars.get(name)
            if held is None:
                closing = self._closing_jars.get(name)
                if closing is not None:
                    await asyncio.gather(
                        asyncio.shield(closing), return_exceptions=True
                    )
                try:
                    context = await browser.new_context(
                        ignore_https_errors=self._config.ignore_https_errors
                    )
                except Exception as error:
                    raise ProtocolError(
                        BROWSER_CRASHED, "the private browser could not open a jar"
                    ) from error
                if self._browser is not browser:
                    with contextlib.suppress(Exception):
                        await context.close()
                    raise ProtocolError(
                        BROWSER_CRASHED, "the private browser is not running"
                    )
                held = _Jar(context)
                self._jars[name] = held
                self._watch_context(context)
            held.opening += 1
            return held

    def _release_jar(self, name: str, held: _Jar) -> None:
        if self._jars.get(name) is not held or held.pages or held.opening:
            return
        del self._jars[name]
        task = asyncio.create_task(self._close_jar(held.context))
        self._closing_jars[name] = task
        task.add_done_callback(lambda done: self._jar_closed(name, done))

    def _jar_closed(self, name: str, task: asyncio.Task[None]) -> None:
        if self._closing_jars.get(name) is task:
            del self._closing_jars[name]

    @staticmethod
    async def _close_jar(context: CamoufoxContext) -> None:
        with contextlib.suppress(Exception):
            await context.close()

    def private_jars(self) -> tuple[str, ...]:
        return tuple(self._jars)

    def _context_is_current(self, context: CamoufoxContext) -> bool:
        return any(held.context is context for held in self._jars.values())

    def _jar_of_context(self, context: CamoufoxContext) -> str | None:
        for name, held in self._jars.items():
            if held.context is context:
                return name
        return None

    def _cookie_context(self, tab_id: str) -> CamoufoxContext:
        page = self._page(tab_id)
        held = self._jars.get(self._page_jars.get(page, ""))
        if held is None:
            raise ProtocolError(BROWSER_CRASHED, "the private browser is not running")
        return held.context

    def _on_context_page(
        self, context: CamoufoxContext, page: CamoufoxPage
    ) -> asyncio.Task[None] | None:
        name = self._jar_of_context(context)
        if name is not None and not page.is_closed():
            self._jars[name].pages.add(page)
            self._page_jars[page] = name
        return super()._on_context_page(context, page)

    def _on_page_closed(
        self, page: CamoufoxPage, context: CamoufoxContext | None = None
    ) -> None:
        name = self._page_jars.pop(page, None)
        super()._on_page_closed(page, context)
        held = None if name is None else self._jars.get(name)
        if name is not None and held is not None:
            held.pages.discard(page)
            self._release_jar(name, held)
