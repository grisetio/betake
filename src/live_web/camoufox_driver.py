"""Pinned Camoufox core of the private semantic browser driver.

One broker process owns one headed persistent Camoufox context in-process
through the official ``camoufox`` package and its Playwright transport. This
module implements the driver's core scope only: the headed persistent-context
lifecycle, the persisted identity, navigation and history, tab creation,
closure, and disposition, popup and openerless page events, and shutdown or
recovery. Rendered reads, snapshots, semantic lookup, waits, inspection, and
input actions are outside this core implementation.

The pinned tested set is ``camoufox==0.5.6``, ``playwright==1.62.0``, and the
browser build ``152.0.4-beta.30``. The Python package pins live in the
``camoufox`` project extra; the browser-build pin lives in this module. The
transport verifies the distributions, and the driver verifies the build from
``browser_dir/version.json`` before every launch. Engine objects, selectors,
Juggler IDs, and raw engine errors never enter protocol or broker types:
failures surface as stable ``ProtocolError`` codes with plain details.

Focus rules: the driver never calls ``bring_to_front``. The one permitted
focus change is the headed window activation intrinsic to browser startup.
"""

from __future__ import annotations

import asyncio
import dataclasses
import importlib.metadata
import json
import os
import random
import sys
import tempfile
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any, Protocol, cast, get_args, get_type_hints

from .driver import (
    DriverElementInspection,
    DriverElementMatch,
    DriverPageOpened,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverTab,
    ElementInspectionKind,
    ElementWaitState,
    HistoryDirection,
    LoadState,
    PageOpenedHandler,
    ScrollDirection,
    VisibleInputMarker,
)
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    NOT_FOUND,
    UNSUPPORTED_OPERATION,
)

PINNED_CAMOUFOX_VERSION = "0.5.6"
PINNED_PLAYWRIGHT_VERSION = "1.62.0"
PINNED_BROWSER_BUILD = "152.0.4-beta.30"

IDENTITY_VERSION = 1

EXECUTABLE_RELATIVE_PATHS: Mapping[str, Path] = {
    "darwin": Path("Camoufox.app") / "Contents" / "MacOS" / "camoufox",
    "win32": Path("camoufox.exe"),
    "linux": Path("camoufox-bin"),
}

_DISTRIBUTION_PINS: tuple[tuple[str, str], ...] = (
    ("camoufox", PINNED_CAMOUFOX_VERSION),
    ("playwright", PINNED_PLAYWRIGHT_VERSION),
)


@dataclass(frozen=True)
class CamoufoxDriverConfig:
    """Explicit browser, profile, and identity locations for one broker."""

    profile_dir: Path
    browser_dir: Path
    identity_path: Path | None = None
    browser_build: str = PINNED_BROWSER_BUILD

    def resolved_identity_path(self) -> Path:
        if self.identity_path is not None:
            return self.identity_path
        return self.profile_dir / "identity.json"


@dataclass(frozen=True)
class CamoufoxLaunch:
    """Pure launch facts for one persistent context; no engine objects."""

    executable_path: str
    user_data_dir: Path
    identity: Mapping[str, object]


class CamoufoxPage(Protocol):
    """The Playwright page surface this driver's core scope may use."""

    @property
    def url(self) -> str: ...

    def is_closed(self) -> bool: ...

    def on(self, event: str, handler: Callable[[CamoufoxPage], object]) -> None: ...

    async def opener(self) -> CamoufoxPage | None: ...

    async def title(self) -> str: ...

    async def goto(self, url: str, *, wait_until: str) -> object: ...

    async def go_back(self, *, wait_until: str) -> object: ...

    async def go_forward(self, *, wait_until: str) -> object: ...

    async def reload(self, *, wait_until: str) -> object: ...

    async def close(self) -> None: ...


class CamoufoxContext(Protocol):
    """The Playwright persistent-context surface this driver may use."""

    pages: Sequence[CamoufoxPage]

    def on(self, event: str, handler: Callable[[CamoufoxPage], object]) -> None: ...

    async def new_page(self) -> CamoufoxPage: ...

    async def close(self) -> None: ...


class CamoufoxTransport(Protocol):
    """Launch seam for the pinned browser; replaced by fakes in tests."""

    async def launch(self, launch: CamoufoxLaunch) -> CamoufoxContext: ...

    async def shutdown(self, context: CamoufoxContext) -> None: ...


class AsyncCamoufoxTransport:
    """Official AsyncCamoufox persistent-context transport.

    Imports the optional ``camoufox``, Playwright, and BrowserForge packages
    lazily so the default test and client environments never need them. The
    pinned Python distributions are verified before the browser launches.
    """

    def __init__(self) -> None:
        self._context_manager: Any | None = None

    async def launch(self, launch: CamoufoxLaunch) -> CamoufoxContext:
        verify_pinned_distributions()
        from camoufox.async_api import AsyncCamoufox  # lazy: optional dependency
        from camoufox.utils import launch_options  # lazy: optional dependency

        # Camoufox 0.5.6 resolves macOS bundle resources relative to the path
        # passed to launch_options, while the executable lives in the sibling
        # MacOS directory. Build supported options against Resources, then put
        # the verified executable back before handing them to AsyncCamoufox.
        configured_executable = Path(launch.executable_path)
        option_path = configured_executable
        if sys.platform == "darwin" and configured_executable.parent.name == "MacOS":
            option_path = (
                configured_executable.parent.parent
                / "Resources"
                / configured_executable.name
            )
        launch_options_fn = cast("Callable[..., dict[str, object]]", launch_options)
        options = await asyncio.to_thread(
            launch_options_fn,
            executable_path=option_path,
            headless=False,
            main_world_eval=False,
            i_know_what_im_doing=True,
            firefox_user_prefs={
                "signon.rememberSignons": False,
                "browser.formfill.enable": False,
                "extensions.formautofill.addresses.enabled": False,
                "extensions.formautofill.creditCards.enabled": False,
                "browser.sessionstore.resume_from_crash": False,
            },
            user_data_dir=str(launch.user_data_dir),
            **_identity_launch_kwargs(launch.identity),
        )
        options["executable_path"] = launch.executable_path
        self._context_manager = AsyncCamoufox(
            persistent_context=True, from_options=options
        )
        manager = self._context_manager
        return cast("CamoufoxContext", await manager.__aenter__())

    async def shutdown(self, context: CamoufoxContext) -> None:
        manager, self._context_manager = self._context_manager, None
        if manager is not None:
            await manager.__aexit__(None, None, None)


def verify_pinned_distributions() -> None:
    """Fail closed unless the exact pinned Python distributions are installed."""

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
    """Resolve a version directory or Camoufox's managed cache root."""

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
    """Return the installed browser build from a version dir or cache root.

    Accepts the manifest keys upstream writes today (``build``) and the
    legacy ``release`` and ``tag`` spellings.
    """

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
    """Return the Camoufox executable for this platform inside ``browser_dir``."""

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


# --------------------------------------------------------------------------
# Persisted identity
# --------------------------------------------------------------------------


def _host_os() -> str:
    if sys.platform.startswith("win"):
        return "windows"
    if sys.platform == "darwin":
        return "macos"
    return "linux"


def _generate_identity() -> dict[str, object]:
    """Generate one stable fingerprint identity for the profile.

    Adapted from Bin-Huang/camoufox-cli ``identity.py`` (MIT); see
    ``UPSTREAM.md``. The fingerprint uses the host OS, and the noise seeds
    that upstream randomizes per launch are frozen so every restart reports
    the same device identity.
    """

    from browserforge.fingerprints import (
        FingerprintGenerator,
    )  # lazy: optional dependency

    os_name = _host_os()
    fingerprint = FingerprintGenerator(browser="firefox", os=os_name).generate()
    return {
        "version": IDENTITY_VERSION,
        "created_at": datetime.now(UTC).isoformat(),
        "os": os_name,
        "fingerprint": dataclasses.asdict(fingerprint),
        "config": {
            "canvas:aaOffset": random.randint(-50, 50),
            "canvas:aaCapOffset": bool(random.randint(0, 1)),
            "fonts:spacing_seed": random.randint(1, 2**32 - 1),
            "audio:seed": random.randint(1, 2**32 - 1),
            "canvas:seed": random.randint(1, 2**32 - 1),
        },
    }


def _rebuild_dataclass(cls: type[Any], value: object) -> object:
    """Reconstruct a nested dataclass tree from its plain-dict form."""

    resolved = _dataclass_hint(cls)
    if resolved is None or not isinstance(value, Mapping):
        return value
    hints = get_type_hints(resolved)
    return resolved(
        **{
            field.name: _rebuild_dataclass(
                cast("type[Any]", hints.get(field.name)), value.get(field.name)
            )
            for field in dataclasses.fields(resolved)
        }
    )


def _dataclass_hint(hint: type[Any]) -> type[Any] | None:
    if dataclasses.is_dataclass(hint):
        return hint
    for argument in get_args(hint):
        if argument is not type(None) and dataclasses.is_dataclass(argument):
            return cast("type[Any]", cast(object, argument))
    return None


def _identity_launch_kwargs(identity: Mapping[str, object]) -> dict[str, object]:
    """Translate a stored identity into AsyncCamoufox launch kwargs.

    Only the real transport calls this, so the BrowserForge import stays on
    the launch path and out of the driver's own logic.
    """

    from browserforge.fingerprints import Fingerprint  # lazy: optional dependency

    return {
        "fingerprint": _rebuild_dataclass(Fingerprint, identity["fingerprint"]),
        "os": identity["os"],
        "config": dict(cast("Mapping[str, object]", identity["config"])),
    }


def _read_identity(path: Path) -> Mapping[str, object]:
    incompatible = ProtocolError(
        IDENTITY_INCOMPATIBLE,
        f"browser identity data at {path} is corrupt or incompatible; "
        "repair the installation before starting the browser",
    )
    try:
        identity = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise incompatible from error
    if not isinstance(identity, Mapping):
        raise incompatible
    if identity.get("version") != IDENTITY_VERSION:
        raise incompatible
    os_name = identity.get("os")
    fingerprint = identity.get("fingerprint")
    config = identity.get("config")
    if (
        not isinstance(os_name, str)
        or not os_name
        or not isinstance(fingerprint, Mapping)
        or not isinstance(config, Mapping)
    ):
        raise incompatible
    return identity


def _persist_new_identity(
    path: Path, identity: Mapping[str, object]
) -> Mapping[str, object]:
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    descriptor = -1
    temporary_path: Path | None = None
    try:
        descriptor, temporary_name = tempfile.mkstemp(
            prefix=f".{path.name}.", suffix=".tmp", dir=path.parent
        )
        temporary_path = Path(temporary_name)
        os.fchmod(descriptor, 0o600)
        temporary_file = os.fdopen(descriptor, "w", encoding="utf-8")
        descriptor = -1
        with temporary_file:
            temporary_file.write(json.dumps(identity, indent=2, sort_keys=True) + "\n")
            temporary_file.flush()
            os.fsync(temporary_file.fileno())
        try:
            os.link(temporary_path, path)
        except FileExistsError:
            return _read_identity(path)
        return identity
    finally:
        if descriptor >= 0:
            os.close(descriptor)
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)


def _load_or_create_identity(path: Path) -> Mapping[str, object]:
    """Return the profile's identity, generating and persisting it once."""

    if path.is_file():
        return _read_identity(path)
    try:
        identity = _generate_identity()
    except ImportError as error:
        raise ProtocolError(
            BROWSER_CRASHED,
            "browser identity support is unavailable; install the pinned tested "
            "set with the camoufox extra",
        ) from error
    try:
        return _persist_new_identity(path, identity)
    except ProtocolError:
        raise
    except OSError as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            f"browser identity data could not be stored safely at {path}",
        ) from error


# --------------------------------------------------------------------------
# Driver
# --------------------------------------------------------------------------


def _not_yet_supported() -> ProtocolError:
    return ProtocolError(
        UNSUPPORTED_OPERATION,
        "this operation is not implemented by the Camoufox driver yet",
    )


class CamoufoxDriver:
    """Concrete SemanticDriver core backed by the pinned Camoufox browser.

    The broker serializes lifecycle transitions and per-workspace commands
    before they reach the driver, so this class takes no locks of its own.
    """

    def __init__(
        self,
        config: CamoufoxDriverConfig,
        *,
        transport: CamoufoxTransport | None = None,
    ) -> None:
        self._config = config
        self._transport: CamoufoxTransport = (
            transport if transport is not None else AsyncCamoufoxTransport()
        )
        self._handler: PageOpenedHandler | None = None
        self._context: CamoufoxContext | None = None
        self._pages: dict[str, CamoufoxPage] = {}
        self._tab_ids: dict[CamoufoxPage, str] = {}
        self._startup_pages: list[CamoufoxPage] = []
        self._explicit_page_creation = False
        self._pending_created_pages: list[CamoufoxPage] = []
        self._event_pages: set[CamoufoxPage] = set()
        self._event_tasks: set[asyncio.Task[None]] = set()
        self._next_tab_number = 1

    # -- lifecycle ----------------------------------------------------

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None:
        """Register the broker callback for popups and unmatched pages."""

        self._handler = handler

    async def start(self) -> None:
        """Launch one headed persistent context without creating pages."""

        if self._context is not None:
            raise RuntimeError("camoufox driver is already started")
        self._verify_browser_build()
        launch = CamoufoxLaunch(
            executable_path=executable_path(self._config.browser_dir),
            user_data_dir=self._config.profile_dir,
            identity=_load_or_create_identity(self._config.resolved_identity_path()),
        )
        try:
            context = await self._transport.launch(launch)
        except ProtocolError:
            raise
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the pinned browser failed to start"
            ) from error
        self._context = context
        try:
            # A persistent context normally starts with one blank page. Keep
            # it for the first broker tab so seeding does not close the only
            # window and activate a replacement window.
            startup_pages = [page for page in context.pages if not page.is_closed()]
            self._startup_pages = startup_pages[:1]
            for page in startup_pages[1:]:
                await self._close_page(page)
        except BaseException:
            await self._abandon_context()
            raise
        context.on("page", self._on_context_page)

    async def stop(self) -> None:
        """Close the browser context and all of its pages."""

        await self._teardown_context(
            shutdown_failure_detail="the browser context failed to close"
        )

    async def recover(self) -> None:
        """Replace a failed context while preserving profile and identity."""

        await self._teardown_context(shutdown_failure_detail=None)
        await self.start()

    def _verify_browser_build(self) -> None:
        found = read_browser_build(self._config.browser_dir)
        if found != self._config.browser_build:
            raise ProtocolError(
                BROWSER_CRASHED,
                f"browser build {found} at {self._config.browser_dir} does not "
                f"match the tested pin {self._config.browser_build}",
            )

    async def _abandon_context(self) -> None:
        await self._teardown_context(shutdown_failure_detail=None)

    async def _teardown_context(self, *, shutdown_failure_detail: str | None) -> None:
        context, self._context = self._context, None
        await self._cancel_page_events()
        self._reset_pages()
        if context is None:
            return
        try:
            await self._transport.shutdown(context)
        except Exception as error:
            if shutdown_failure_detail is not None:
                raise ProtocolError(BROWSER_CRASHED, shutdown_failure_detail) from error

    # -- pages --------------------------------------------------------

    async def create_tab(self, url: str | None = None) -> DriverTab:
        """Create a browser tab, optionally navigating before returning."""

        context = self._require_context()
        page = self._take_startup_page()
        if page is None:
            self._explicit_page_creation = True
            try:
                page = await context.new_page()
            except Exception as error:
                raise ProtocolError(
                    BROWSER_CRASHED, "the browser tab could not be created"
                ) from error
            finally:
                self._explicit_page_creation = False
                self._release_pending_created_pages(page)
        assert page is not None
        tab_id = self._register(page)
        if url is not None:
            try:
                await self._goto(page, url)
            except BaseException:
                await self._forget_tab(tab_id, page)
                raise
        return await self._describe(tab_id, page)

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        """Navigate a tab and return after the requested load state."""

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
        """Move through navigation history and wait for the requested load state."""

        page = self._page(tab_id)
        try:
            if direction is HistoryDirection.BACK:
                await page.go_back(wait_until=wait_until.value)
            else:
                await page.go_forward(wait_until=wait_until.value)
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "browser history traversal failed"
            ) from error
        return await self._describe(tab_id, page)

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        """Reload a tab and wait for the requested load state."""

        page = self._page(tab_id)
        try:
            await page.reload(wait_until=wait_until.value)
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser page failed to reload"
            ) from error
        return await self._describe(tab_id, page)

    async def get_url(self, tab_id: str) -> str:
        """Return the current URL for a browser tab."""

        return self._page(tab_id).url

    async def get_title(self, tab_id: str) -> str:
        """Return the current title for a browser tab."""

        page = self._page(tab_id)
        try:
            return await page.title()
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser page title could not be read"
            ) from error

    async def close_tab(self, tab_id: str) -> None:
        """Close one browser tab."""

        page = self._page(tab_id)
        await self._forget_tab(tab_id, page)

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        """Close or release a workspace's browser tabs as one operation.

        ``release`` keeps the pages open; they just stop belonging to the
        workspace. ``close`` closes every listed page even if one close
        fails, then reports the failure as one stable error.
        """

        if disposition == "release":
            return
        if disposition != "close":
            raise RuntimeError(f"unknown workspace tab disposition: {disposition!r}")
        failure: Exception | None = None
        for tab_id in tab_ids:
            page = self._pages.get(tab_id)
            if page is None or page.is_closed():
                continue
            try:
                await page.close()
            except Exception as error:  # noqa: BLE001 - report once after all
                failure = error
                continue
            self._forget(tab_id, page)
        if failure is not None:
            raise ProtocolError(
                BROWSER_CRASHED, "closing the workspace's browser tabs failed"
            ) from failure

    # -- outside the core scope ---------------------------------------

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None:
        raise _not_yet_supported()

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None:
        raise _not_yet_supported()

    async def wait_for_text(self, tab_id: str, text: str, *, timeout_ms: int) -> None:
        raise _not_yet_supported()

    async def read_rendered_text(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverRenderedText:
        raise _not_yet_supported()

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        raise _not_yet_supported()

    async def snapshot(
        self,
        tab_id: str,
        *,
        interactive_only: bool,
        target: object | None = None,
    ) -> DriverPageSnapshot:
        raise _not_yet_supported()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        raise _not_yet_supported()

    async def find_by_role(
        self, tab_id: str, role: str, *, name: str | None = None
    ) -> tuple[DriverElementMatch, ...]:
        raise _not_yet_supported()

    async def find_by_label(
        self, tab_id: str, label: str
    ) -> tuple[DriverElementMatch, ...]:
        raise _not_yet_supported()

    async def find_by_text(
        self, tab_id: str, text: str
    ) -> tuple[DriverElementMatch, ...]:
        raise _not_yet_supported()

    # -- page plumbing ------------------------------------------------

    def _require_context(self) -> CamoufoxContext:
        if self._context is None:
            raise ProtocolError(BROWSER_CRASHED, "the browser context is not running")
        return self._context

    def _page(self, tab_id: str) -> CamoufoxPage:
        page = self._pages.get(tab_id)
        if page is None or page.is_closed():
            raise ProtocolError(NOT_FOUND, "tab was not found")
        return page

    def _register(self, page: CamoufoxPage) -> str:
        tab_id = f"tab-{self._next_tab_number}"
        self._next_tab_number += 1
        self._pages[tab_id] = page
        self._tab_ids[page] = tab_id
        page.on("close", self._on_page_closed)
        return tab_id

    def _on_page_closed(self, page: CamoufoxPage) -> None:
        """Drop a page that closed outside a broker command."""

        tab_id = self._tab_ids.pop(page, None)
        if tab_id is not None:
            self._pages.pop(tab_id, None)

    def _on_context_page(self, page: CamoufoxPage) -> asyncio.Task[None] | None:
        """Classify a Playwright page event before asynchronous dispatch.

        Playwright emits this event for ``new_page`` too. Synchronous
        classification prevents an explicit broker tab from also becoming an
        openerless page. A popup created at the same time stays pending until
        the page returned by ``new_page`` identifies the requested tab.
        """

        if page in self._tab_ids or page in self._startup_pages:
            return None
        if self._explicit_page_creation:
            if page not in self._pending_created_pages:
                self._pending_created_pages.append(page)
            return None
        return self._schedule_page_opened(page)

    def _release_pending_created_pages(
        self, requested_page: CamoufoxPage | None
    ) -> None:
        pending, self._pending_created_pages = self._pending_created_pages, []
        for page in pending:
            if page is not requested_page:
                self._schedule_page_opened(page)

    def _schedule_page_opened(self, page: CamoufoxPage) -> asyncio.Task[None] | None:
        if page in self._event_pages or page in self._tab_ids:
            return None
        self._event_pages.add(page)
        task = asyncio.create_task(self._report_page_opened(page))
        self._event_tasks.add(task)
        task.add_done_callback(self._event_tasks.discard)
        return task

    async def _report_page_opened(self, page: CamoufoxPage) -> None:
        """Attribute one unmatched page and report it to the broker."""

        try:
            tab_id = self._register(page)
            opener_tab_id = await self._resolve_opener(page)
            title = ""
            try:
                title = await page.title()
            except Exception:  # noqa: BLE001,S110
                pass  # a dying popup still needs to reach broker tracking
            tab = DriverTab(tab_id, page.url, title)
            if self._handler is not None:
                try:
                    await self._handler(
                        DriverPageOpened(tab=tab, opener_tab_id=opener_tab_id)
                    )
                except Exception:  # noqa: BLE001 - page cannot remain untracked
                    try:
                        await page.close()
                    except Exception:  # noqa: BLE001,S110
                        pass
                    self._forget(tab_id, page)
        finally:
            self._event_pages.discard(page)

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
        self._pages.pop(tab_id, None)
        self._tab_ids.pop(page, None)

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
            await page.goto(url, wait_until=state)
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser page failed to navigate"
            ) from error

    async def _describe(self, tab_id: str, page: CamoufoxPage) -> DriverTab:
        try:
            title = await page.title()
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the browser page title could not be read"
            ) from error
        return DriverTab(tab_id, page.url, title)

    async def _close_page(self, page: CamoufoxPage) -> None:
        try:
            await page.close()
        except Exception as error:
            raise ProtocolError(
                BROWSER_CRASHED, "a browser page failed to close"
            ) from error

    async def _cancel_page_events(self) -> None:
        tasks = tuple(self._event_tasks)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._event_tasks.clear()

    def _reset_pages(self) -> None:
        self._pages.clear()
        self._tab_ids.clear()
        self._startup_pages.clear()
        self._pending_created_pages.clear()
        self._event_pages.clear()
        self._explicit_page_creation = False
        self._next_tab_number = 1
