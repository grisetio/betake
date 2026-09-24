"""Pinned Camoufox core of the private semantic browser driver.

One broker process owns one headed persistent Camoufox context in-process
through the official ``camoufox`` package and its Playwright transport. This
module implements the driver's lifecycle core (headed persistent-context
startup, the persisted identity, navigation and history, tab creation,
closure, and disposition, popup and openerless page events, shutdown and
recovery) plus its observation surface: rendered reads, accessibility
snapshots with exact private element targets, scoped observations with
detachment handling, semantic lookup, waits, inspections, and input actions.
Ref-targeted actionability checks and physical input stay behind exact element
handles. Page scrolling validates a document-scroll route through light DOM and
open shadow roots before moving the pointer, then verifies document delivery when
scrolling was possible.

The pinned tested set is ``camoufox==0.5.6``, ``playwright==1.62.0``, and the
browser build ``152.0.4-beta.30``. The Python package pins live in the
``camoufox`` project extra; the browser-build pin lives in this module. The
transport verifies the distributions, and the driver verifies the build from
``browser_dir/version.json`` before every launch. Engine objects, selectors,
Juggler IDs, and raw engine errors never enter protocol or broker types:
failures surface as stable ``ProtocolError`` codes with plain details.

Accessibility snapshots come from the pinned engine's own tree:
``Page.aria_snapshot(mode="ai")`` renders the main document and its
attached child frames as stable YAML-like lines and privately registers
each rendered element behind an engine ``aria-ref`` selector. The driver
parses that text into the public snapshot format and resolves engine refs
to exact private element handles, so nothing is written into page DOM
state. Semantic lookup runs the engine's ``get_by_role``,
``get_by_label``, and ``get_by_text`` locators on the main document and
every attached child frame, then orders all matches into document order
against the refs of one page AI accessibility snapshot. Role lookup keeps
the case-insensitive, whitespace-normalized full-string name match; label
lookup is a case-insensitive substring over the engine label association;
text lookup is a literal, case-sensitive substring owned by the innermost
element. Waits poll the observed condition until the deadline and
translate expiry to the stable wait timeout. Input actions use Playwright's
engine actionability checks before reporting the visible-input boundary. Page
and element scrolling send signed physical wheel deltas from positive CSS-pixel
counts. Page-route exhaustion fails before physical input; a wheel that does not
reach a movable document fails after physical input. Action failures probe only the
retained element handle for detachment; they never take an accessibility snapshot.

Focus rules: the driver never calls ``bring_to_front``. The one permitted
focus change is the headed window activation intrinsic to browser startup.
"""

from __future__ import annotations

import asyncio
import dataclasses
import importlib.metadata
import json
import random
import re
import sys
from collections.abc import Awaitable, Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from fnmatch import fnmatchcase
from pathlib import Path
from typing import Any, NoReturn, Protocol, cast, get_args, get_type_hints

from .driver import (
    NAMED_REF_ROLES,
    DiagnosticStage,
    DriverAccessibilityNode,
    DriverChildFrame,
    DriverChildFrameSnapshot,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementInspection,
    DriverElementMatch,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverFailureError,
    DriverPageOpened,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTab,
    DriverTextChunk,
    ElementInspectionKind,
    ElementWaitState,
    HistoryDirection,
    LoadState,
    PageOpenedHandler,
    SanitizedCause,
    ScrollDirection,
    VisibleInputMarker,
)
from .output_bounds import normalize_rendered_text, render_page_text
from .profile_lock import ProfileLock
from .protected_fs import (
    ProtectedPathError,
    verify_private_directory,
    verify_private_file,
    write_once,
)
from .protocol import ProtocolError
from .protocol.errors import (
    BROWSER_CRASHED,
    IDENTITY_INCOMPATIBLE,
    NOT_FOUND,
    STALE_REF,
    WAIT_TIMEOUT,
)

PINNED_CAMOUFOX_VERSION = "0.5.6"
PINNED_PLAYWRIGHT_VERSION = "1.62.0"
PINNED_BROWSER_BUILD = "152.0.4-beta.30"


def pinned_browser_build() -> str:
    """Return the browser build in the tested Camoufox set."""

    return PINNED_BROWSER_BUILD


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
    identity_path: Path
    profile_authority_path: Path
    browser_build: str = PINNED_BROWSER_BUILD
    ignore_https_errors: bool = False


@dataclass(frozen=True)
class CamoufoxLaunch:
    """Pure launch facts for one persistent context; no engine objects."""

    executable_path: str
    user_data_dir: Path
    identity: Mapping[str, object]
    ignore_https_errors: bool = False


@dataclass(frozen=True)
class _CamoufoxTarget:
    """Exact engine element and its engine ref, kept behind one broker ref."""

    element: CamoufoxElement
    ref: str


class CamoufoxElement(Protocol):
    """The exact Playwright element surface retained behind broker refs."""

    async def content_frame(self) -> CamoufoxFrame | None: ...

    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    async def query_selector_all(self, selector: str) -> list[CamoufoxElement]: ...

    async def click(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None: ...

    async def hover(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None: ...

    async def check(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None: ...

    async def uncheck(
        self, *, timeout: float | None = None, trial: bool | None = None
    ) -> None: ...

    async def wait_for_element_state(
        self, state: str, *, timeout: float | None = None
    ) -> None: ...

    async def fill(self, value: str, *, timeout: float | None = None) -> None: ...

    async def type(self, text: str, *, timeout: float | None = None) -> None: ...

    async def press(self, key: str, *, timeout: float | None = None) -> None: ...

    async def select_option(
        self, value: str, *, timeout: float | None = None
    ) -> Sequence[str]: ...


class CamoufoxLocator(Protocol):
    """The locator operations used to address engine elements."""

    async def all(self) -> Sequence[CamoufoxLocator]: ...

    async def element_handle(
        self, *, timeout: float | None = None
    ) -> CamoufoxElement: ...


class CamoufoxSemanticLocators(Protocol):
    """The engine semantic-locator constructors used for lookup."""

    def get_by_role(self, role: str, *, name: str | None = None) -> CamoufoxLocator: ...

    def get_by_label(self, label: str) -> CamoufoxLocator: ...

    def get_by_text(self, text: str | re.Pattern[str]) -> CamoufoxLocator: ...


class CamoufoxFrame(CamoufoxSemanticLocators, Protocol):
    """An attached Playwright frame used for recursive observations."""

    def locator(self, selector: str) -> CamoufoxLocator: ...


class CamoufoxMouse(Protocol):
    """The Playwright physical pointer surface used for scrolling."""

    async def move(self, x: float, y: float) -> None: ...

    async def wheel(self, delta_x: float, delta_y: float) -> None: ...


class CamoufoxPage(Protocol):
    """The Playwright page surface this driver may use."""

    @property
    def url(self) -> str: ...

    @property
    def mouse(self) -> CamoufoxMouse: ...

    def is_closed(self) -> bool: ...

    def on(self, event: str, handler: Callable[[CamoufoxPage], object]) -> None: ...

    async def opener(self) -> CamoufoxPage | None: ...

    async def title(self) -> str: ...

    async def goto(self, url: str, *, wait_until: str) -> object: ...

    async def go_back(self, *, wait_until: str) -> object: ...

    async def go_forward(self, *, wait_until: str) -> object: ...

    async def reload(self, *, wait_until: str) -> object: ...

    async def close(self) -> None: ...

    async def aria_snapshot(self, *, mode: str) -> str: ...

    async def evaluate(self, expression: str, arg: object | None = None) -> object: ...

    def get_by_role(self, role: str, *, name: str | None = None) -> CamoufoxLocator: ...

    def get_by_label(self, label: str) -> CamoufoxLocator: ...

    def get_by_text(self, text: str | re.Pattern[str]) -> CamoufoxLocator: ...

    def locator(self, selector: str) -> CamoufoxLocator: ...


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
            ignore_https_errors=launch.ignore_https_errors,
            firefox_user_prefs={
                "signon.rememberSignons": False,
                "signon.autofillForms": False,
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
        verify_private_directory(path.parent)
        verify_private_file(path)
        identity = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, json.JSONDecodeError, ProtectedPathError) as error:
        raise incompatible from error
    if not isinstance(identity, Mapping):
        raise incompatible
    if identity.get("version") != IDENTITY_VERSION:
        raise incompatible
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
        raise incompatible
    return identity


def _persist_new_identity(
    path: Path, identity: Mapping[str, object]
) -> Mapping[str, object]:
    payload = (json.dumps(identity, indent=2, sort_keys=True) + "\n").encode()
    return identity if write_once(path, payload) else _read_identity(path)


def create_or_load_identity(path: Path) -> Mapping[str, object]:
    """Create the installation identity once or validate the stored record."""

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
    except (OSError, ProtectedPathError) as error:
        raise ProtocolError(
            IDENTITY_INCOMPATIBLE,
            f"browser identity data could not be stored safely at {path}",
        ) from error


# --------------------------------------------------------------------------
# Driver
# --------------------------------------------------------------------------


_RENDERED_PARTS_SCRIPT = r"""
(root) => {
  if (!root.isConnected) throw new Error('detached');
  const frames = Array.from(root.querySelectorAll('iframe, frame'));
  const output = [];
  let text = '';
  let previousBlock = false;

  const isBlock = (element) => {
    const display = getComputedStyle(element).display;
    return display !== 'inline' && display !== 'contents';
  };
  const visible = (element) => {
    const style = getComputedStyle(element);
    return style.display !== 'none' && style.visibility !== 'hidden';
  };
  const append = (value, block) => {
    if (!value) return;
    if (text && (previousBlock || block) && !text.endsWith('\n')) text += '\n';
    text += value;
    previousBlock = block;
  };
  const flush = () => {
    const value = text.trim();
    if (value) output.push({ text: value });
    text = '';
    previousBlock = false;
  };
  const visit = (node) => {
    if (node.nodeType === Node.TEXT_NODE) {
      append(node.textContent || '', false);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const element = node;
    if (!visible(element)) return;
    if (element.matches('iframe, frame')) {
      flush();
      output.push({ frame: frames.indexOf(element) });
      return;
    }
    if (!element.querySelector('iframe, frame')) {
      append(element.innerText, isBlock(element));
      return;
    }
    const block = isBlock(element);
    if (block && text && !text.endsWith('\n')) text += '\n';
    for (const child of element.childNodes) visit(child);
    if (block && text && !text.endsWith('\n')) text += '\n';
    previousBlock = block;
  };

  for (const child of root.childNodes) visit(child);
  flush();
  return output;
}
"""


_VISIBILITY_SCRIPT = r"""
(element) => {
  if (!element.isConnected) throw new Error('detached');
  const style = getComputedStyle(element);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return element.getClientRects().length > 0;
}
"""

# ARIA widget classification used for public ref eligibility and interactive
# filtering. Named-role eligibility comes from the shared driver policy. The
# roles come from the engine's accessibility tree, never from DOM inspection.
_WIDGET_ROLES = frozenset(
    {
        "button",
        "checkbox",
        "combobox",
        "link",
        "listbox",
        "menuitem",
        "menuitemcheckbox",
        "menuitemradio",
        "option",
        "radio",
        "scrollbar",
        "searchbox",
        "slider",
        "spinbutton",
        "switch",
        "tab",
        "textbox",
        "treeitem",
    }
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
# Engine roles whose rendered inline text mirrors the control's current
# value. Values never enter the public snapshot, whether sensitive or not.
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
# The engine locator vocabulary; lookups outside it match nothing.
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
_AI_MARKER_RE = re.compile(r"\[([^\]]+)\]")
_AI_REF_RE = re.compile(r"\[ref=([^\]]+)\]")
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


def _invalid_lookup() -> ProtocolError:
    return ProtocolError(
        BROWSER_CRASHED, "the browser returned an invalid semantic lookup"
    )


@dataclasses.dataclass
class _AriaEntry:
    """One parsed node of the engine's AI accessibility snapshot."""

    role: str
    name: str | None = None
    states: tuple[str, ...] = ()
    ref: str | None = None
    value: str | None = None
    children: list[_AriaEntry] = dataclasses.field(default_factory=list)


def _decode_snapshot_string(value: str) -> str:
    """Decode one engine-rendered double-quoted snapshot string."""

    if len(value) < 2 or value[0] != '"' or value[-1] != '"':
        return value
    body = value[1:-1]
    out: list[str] = []
    index = 0
    while index < len(body):
        char = body[index]
        if char != "\\":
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


def _split_marker_line(body: str) -> tuple[str, str | None]:
    """Split one rendered line into its YAML key and inline text value."""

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
                return body[:index], None
            if body[index + 1] == " ":
                value = body[index + 2 :]
                return body[:index], value or None
    return body, None


def _states_from_markers(markers: list[str]) -> tuple[str, ...]:
    """Keep accessibility states in engine order and drop engine metadata."""

    return tuple(
        marker
        for marker in markers
        if marker != "active" and not marker.startswith(("ref=", "cursor=", "box="))
    )


def _entry_from_key(key: str, value: str | None) -> _AriaEntry:
    if key.startswith("'") and key.endswith("'") and len(key) >= 2:
        key = key[1:-1].replace("''", "'")
    role, _, rest = key.partition(" ")
    name: str | None = None
    name_match = _AI_NAME_RE.match(rest)
    if name_match is not None:
        name = _decode_snapshot_string(name_match.group(0))
        rest = rest[name_match.end() :]
    markers = _AI_MARKER_RE.findall(rest)
    ref_match = _AI_REF_RE.search(rest)
    return _AriaEntry(
        role=role,
        name=name,
        states=_states_from_markers(markers),
        ref=ref_match.group(1) if ref_match is not None else None,
        value=None if role in _VALUE_CARRYING_ROLES else value,
    )


def _parse_ai_snapshot(text: str) -> list[_AriaEntry]:
    """Parse the engine's YAML-like AI snapshot into an entry tree.

    Child frames arrive spliced into the text: an ``iframe`` entry owns the
    deeper-indented lines of its frame document, so one parse covers the
    whole page in document order.
    """

    roots: list[_AriaEntry] = []
    stack: list[tuple[int, _AriaEntry]] = []
    for line in text.splitlines():
        if not line.strip():
            continue
        match = _AI_LINE_RE.match(line)
        if match is None:
            raise _invalid_snapshot()
        depth = len(match.group(1)) // 2
        key, value = _split_marker_line(match.group(2))
        if key.startswith("/"):
            continue  # engine-only property line (/url, /placeholder)
        if key == "text":
            entry = _AriaEntry(role="text", value=_decode_snapshot_string(value or ""))
        else:
            entry = _entry_from_key(key, value)
        while stack and stack[-1][0] >= depth:
            stack.pop()
        if stack:
            stack[-1][1].children.append(entry)
        else:
            if depth != 0:
                raise _invalid_snapshot(SanitizedCause.ORPHAN_INDENTATION)
            roots.append(entry)
        stack.append((depth, entry))
    return roots


def _unwrap_anonymous_generic(
    entries: list[_AriaEntry],
) -> list[_AriaEntry]:
    """Consume one anonymous generic root, as the engine renders for body."""

    if len(entries) == 1 and entries[0].role == "generic" and entries[0].name is None:
        return entries[0].children
    return entries


_AriaRefScope = CamoufoxPage | CamoufoxFrame


async def _capture_accessibility_snapshot(scope: CamoufoxPage) -> str:
    try:
        return await scope.aria_snapshot(mode="ai")
    except Exception as error:
        raise DriverFailureError(
            DiagnosticStage.SNAPSHOT_CAPTURE,
            SanitizedCause.ENGINE_TRANSPORT_FAILURE,
            "accessibility snapshot could not be read",
        ) from error


async def _resolve_aria_ref(scope: _AriaRefScope, ref: str) -> CamoufoxElement | None:
    """Resolve one engine snapshot ref to the exact private element."""

    try:
        return await scope.locator(f"aria-ref={ref}").element_handle(
            timeout=_REF_RESOLVE_TIMEOUT_MS
        )
    except Exception:  # noqa: BLE001 - an unresolvable ref is a local miss
        return None


async def _attached_frame(ref: str, scope: _AriaRefScope) -> CamoufoxFrame | None:
    """Resolve one rendered iframe entry ref to its attached frame."""

    frame_element = await _resolve_aria_ref(scope, ref)
    if frame_element is None:
        return None
    try:
        return await frame_element.content_frame()
    except Exception:  # noqa: BLE001 - one detached frame is local
        return None


def _is_bool_matrix(value: object, rows: int, columns: int) -> bool:
    """Check one identity-evaluation result against expected dimensions."""

    if not isinstance(value, list) or len(value) != rows:
        return False
    for row in value:
        if not isinstance(row, list) or len(row) != columns:
            return False
        if not all(isinstance(cell, bool) for cell in row):
            return False
    return True


async def _candidate_handle(located: CamoufoxLocator) -> CamoufoxElement | None:
    """Pin one locator match to its exact element, tolerating races."""

    try:
        return await located.element_handle(timeout=_REF_RESOLVE_TIMEOUT_MS)
    except Exception:  # noqa: BLE001 - one lost candidate is local
        return None


def _contains_ref(entries: list[_AriaEntry], ref: str) -> bool:
    stack = list(reversed(entries))
    while stack:
        entry = stack.pop()
        if entry.ref == ref:
            return True
        stack.extend(reversed(entry.children))
    return False


async def _target_is_detached(page: CamoufoxPage, target: _CamoufoxTarget) -> bool:
    """Distinguish a detached target from a failed browser operation."""

    try:
        connected = await target.element.evaluate("element => element.isConnected")
    except Exception:  # noqa: BLE001 - use a page-level liveness probe below
        try:
            text = await page.aria_snapshot(mode="ai")
            return not _contains_ref(_parse_ai_snapshot(text), target.ref)
        except Exception:  # noqa: BLE001 - a failed page probe is a browser failure
            return False
    return connected is False


async def _raise_observation_error(
    error: Exception,
    *,
    page: CamoufoxPage,
    failure_detail: str,
    target: _CamoufoxTarget | None = None,
) -> NoReturn:
    """Translate engine observation failures without exposing diagnostics."""

    if isinstance(error, ProtocolError):
        raise error
    if target is not None and await _target_is_detached(page, target):
        raise ProtocolError(STALE_REF, "element is detached") from error
    raise DriverFailureError(
        DiagnosticStage.TRANSPORT,
        SanitizedCause.ENGINE_TRANSPORT_FAILURE,
        failure_detail,
    ) from error


async def _raise_input_error(error: Exception, *, target: _CamoufoxTarget) -> NoReturn:
    """Report detachment without snapshotting; leave outcome typing to the broker."""

    if isinstance(error, ProtocolError):
        raise error
    try:
        connected = await target.element.evaluate("element => element.isConnected")
    except Exception:  # noqa: BLE001 - preserve the original engine failure
        raise error
    if connected is False:
        raise ProtocolError(STALE_REF, "element is detached") from error
    raise error


_EDITABLE_INPUT_STATES = ("visible", "enabled", "editable")
_ENABLED_INPUT_STATES = ("visible", "enabled")
_ELEMENT_SCROLL_STATES = ("visible", "stable")


async def _wait_for_element_states(element: CamoufoxElement, *states: str) -> None:
    """Wait for each engine actionability state without sending input."""

    for state in states:
        await element.wait_for_element_state(state)


async def _append_text(element: CamoufoxElement, text: str) -> None:
    """Place the caret at the end before Playwright types the appended text."""

    end_key = "Meta+ArrowDown" if sys.platform == "darwin" else "Control+End"
    await element.press(end_key)
    await element.type(text)


def _scroll_delta(direction: ScrollDirection, pixels: int) -> tuple[int, int]:
    if direction is ScrollDirection.UP:
        return 0, -pixels
    if direction is ScrollDirection.DOWN:
        return 0, pixels
    if direction is ScrollDirection.LEFT:
        return -pixels, 0
    return pixels, 0


async def _wheel_over_element(
    page: CamoufoxPage,
    element: CamoufoxElement,
    delta_x: int,
    delta_y: int,
) -> None:
    """Put the pointer over an exact target before sending its wheel input."""

    await element.hover()
    await page.mouse.wheel(delta_x, delta_y)


_PAGE_SCROLL_POINT_SCRIPT = r"""
([deltaX, deltaY]) => {
  const documentScroller = document.scrollingElement;
  const root = document.documentElement;
  const width = Math.floor(root.clientWidth);
  const height = Math.floor(root.clientHeight);
  const inset = 2;
  if (!documentScroller || width <= inset * 2 || height <= inset * 2) {
    throw new Error('page has no usable scroll viewport');
  }

  const horizontal = deltaX !== 0;
  const vertical = deltaY !== 0;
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
      if (vertical && scrollableOverflow.has(style.overflowY)
          && element.scrollHeight > element.clientHeight) {
        return true;
      }
    }
    return true;
  };

  const maxX = width - inset - 1;
  const maxY = height - inset - 1;
  const candidates = [];
  const seen = new Set();
  const add = (x, y) => {
    const point = [Math.max(inset, Math.min(maxX, Math.floor(x))),
                   Math.max(inset, Math.min(maxY, Math.floor(y)))];
    const key = `${point[0]},${point[1]}`;
    if (!seen.has(key)) {
      seen.add(key);
      candidates.push(point);
    }
  };

  add(width / 2, height / 2);
  add(inset, inset);
  add(maxX, inset);
  add(inset, maxY);
  add(maxX, maxY);
  for (let y = inset; y <= maxY; y += 24) {
    for (let x = inset; x <= maxX; x += 24) add(x, y);
  }

  const position = horizontal
    ? documentScroller.scrollLeft : documentScroller.scrollTop;
  const limit = horizontal
    ? documentScroller.scrollWidth - documentScroller.clientWidth
    : documentScroller.scrollHeight - documentScroller.clientHeight;
  const delta = horizontal ? deltaX : deltaY;
  const canMove = delta < 0 ? position > 0 : position < limit;
  for (const [x, y] of candidates) {
    const target = deepestElementFromPoint(x, y);
    if (target && !routesToInnerScroller(target)) {
      return [x, y, position, canMove];
    }
  }
  throw new Error('page has no visible point routed to the document scroller');
}
"""

_PAGE_SCROLL_RESULT_SCRIPT = r"""
([horizontal, start, delta]) => {
  const documentScroller = document.scrollingElement;
  if (!documentScroller) throw new Error('page lost its document scroller');
  const position = () => horizontal
    ? documentScroller.scrollLeft : documentScroller.scrollTop;
  const moved = () => delta < 0 ? position() < start : position() > start;
  if (moved()) return Promise.resolve(true);
  return new Promise((resolve) => {
    let timer = null;
    const finish = (result) => {
      documentScroller.removeEventListener('scroll', onScroll);
      if (timer !== null) clearTimeout(timer);
      resolve(result);
    };
    const onScroll = () => {
      if (moved()) finish(true);
    };
    documentScroller.addEventListener('scroll', onScroll);
    timer = setTimeout(() => finish(moved()), 250);
  });
}
"""


@dataclass(frozen=True)
class _PageScrollPlan:
    x: float
    y: float
    start: float
    can_move: bool


async def _page_scroll_plan(
    page: CamoufoxPage, delta_x: int, delta_y: int
) -> _PageScrollPlan:
    """Find a document route and capture enough state to verify delivery."""

    plan = await page.evaluate(
        _PAGE_SCROLL_POINT_SCRIPT,
        [delta_x, delta_y],
    )
    if (
        not isinstance(plan, Sequence)
        or isinstance(plan, (str, bytes))
        or len(plan) != 4
        or not all(type(value) in (int, float) for value in plan[:3])
        or not isinstance(plan[3], bool)
    ):
        raise RuntimeError("page scroll point probe returned an invalid plan")
    return _PageScrollPlan(
        x=float(plan[0]),
        y=float(plan[1]),
        start=float(plan[2]),
        can_move=plan[3],
    )


async def _page_scroll_reached_document(
    page: CamoufoxPage,
    plan: _PageScrollPlan,
    delta_x: int,
    delta_y: int,
) -> bool:
    """Report whether a movable document changed after the physical wheel."""

    if not plan.can_move:
        return True
    delta = delta_x if delta_x != 0 else delta_y
    result = await page.evaluate(
        _PAGE_SCROLL_RESULT_SCRIPT,
        [delta_x != 0, plan.start, delta],
    )
    if not isinstance(result, bool):
        raise TypeError("page scroll result probe returned an invalid result")
    return result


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

_WAIT_POLL_SECONDS = 0.1
_FRAME_READY_TIMEOUT_MS = 1_000
_REF_RESOLVE_TIMEOUT_MS = 1_000


@dataclasses.dataclass
class _PendingAriaNode:
    """One parsed snapshot entry whose children are still being converted."""

    entry: _AriaEntry
    scope: _AriaRefScope
    children: list[object] = dataclasses.field(default_factory=list)
    result: DriverAccessibilityNode | None = None


class _AiSnapshotConverter:
    """Convert one parsed engine AI snapshot into driver dataclasses.

    The conversion is iterative so arbitrarily deep page trees cannot
    exhaust the Python stack. Interactive filtering promotes the surviving
    descendants of dropped non-interactive nodes into their place. Element
    targets resolve through engine ``aria-ref`` selectors scoped to the
    frame whose document rendered the entry.
    """

    def __init__(self, page: CamoufoxPage, *, interactive_only: bool) -> None:
        self._page = page
        self._interactive_only = interactive_only

    async def document_parts(
        self,
        roots: list[_AriaEntry],
        scope: _AriaRefScope,
    ) -> tuple[DriverAccessibilityNode | DriverChildFrameSnapshot, ...]:
        top: list[object] = []
        pending: list[_PendingAriaNode] = []
        stack: list[tuple[_AriaEntry, list[object], _AriaRefScope]] = [
            (entry, top, scope) for entry in reversed(roots)
        ]
        while stack:
            entry, sink, entry_scope = stack.pop()
            if entry.role == "text":
                sink.append(DriverAccessibilityNode(role="text", name=entry.value))
                continue
            if entry.role == "iframe":
                sink.append(await self._frame_part(entry, entry_scope))
                continue
            node = _PendingAriaNode(entry, entry_scope)
            sink.append(node)
            pending.append(node)
            for child in reversed(entry.children):
                stack.append((child, node.children, entry_scope))
        for node in reversed(pending):
            node.result = await self._assemble(node)
        return tuple(self._filtered(top))

    async def scoped_parts(
        self, target: _CamoufoxTarget
    ) -> tuple[DriverAccessibilityNode | DriverChildFrameSnapshot, ...]:
        """Re-render one stored engine ref's subtree from a fresh snapshot.

        The engine reuses an element's ref while its role and name stay
        stable, so a ref missing from the fresh snapshot means the element
        changed identity: the stored target is detached.
        """

        text = await _capture_accessibility_snapshot(self._page)
        found = await self._find_scoped_root(
            _parse_ai_snapshot(text), target.ref, self._page
        )
        if found is None:
            raise ProtocolError(STALE_REF, "element is detached")
        entry, scope = found
        return await self.document_parts([entry], scope)

    async def _find_scoped_root(
        self,
        roots: list[_AriaEntry],
        ref: str,
        scope: _AriaRefScope,
    ) -> tuple[_AriaEntry, _AriaRefScope] | None:
        stack: list[tuple[_AriaEntry, _AriaRefScope]] = [
            (entry, scope) for entry in reversed(roots)
        ]
        while stack:
            entry, entry_scope = stack.pop()
            if entry.ref == ref:
                return entry, entry_scope
            if entry.role == "iframe":
                if entry.ref is None or not entry.children:
                    continue
                frame = await _attached_frame(entry.ref, entry_scope)
                if frame is None:
                    continue
                stack.extend(
                    (child, frame)
                    for child in reversed(_unwrap_anonymous_generic(entry.children))
                )
                continue
            stack.extend((child, entry_scope) for child in reversed(entry.children))
        return None

    async def _frame_part(
        self, entry: _AriaEntry, scope: _AriaRefScope
    ) -> DriverChildFrameSnapshot:
        if entry.ref is None:
            raise DriverFailureError(
                DiagnosticStage.FRAME_RESOLUTION,
                SanitizedCause.MISSING_FRAME_REF,
                "the browser returned an invalid frame reference",
            )
        if entry.children:
            frame = await _attached_frame(entry.ref, scope)
            if frame is None:
                raise DriverFailureError(
                    DiagnosticStage.FRAME_RESOLUTION,
                    SanitizedCause.UNRESOLVED_FRAME,
                    "the browser frame could not be resolved",
                )
            document = DriverSnapshotDocument(
                await self.document_parts(
                    _unwrap_anonymous_generic(entry.children), frame
                )
            )
            return DriverChildFrameSnapshot(document)
        # No spliced content: distinguish an attached empty frame from an
        # unavailable one by whether the engine still knows the ref.
        if await _attached_frame(entry.ref, scope) is None:
            return DriverChildFrameSnapshot(None)
        return DriverChildFrameSnapshot(DriverSnapshotDocument(()))

    async def _assemble(self, node: _PendingAriaNode) -> DriverAccessibilityNode | None:
        entry = node.entry
        target: object | None = None
        if self._needs_target(entry):
            if entry.ref is not None:
                element = await _resolve_aria_ref(node.scope, entry.ref)
                if element is not None:
                    target = _CamoufoxTarget(element, entry.ref)
            if target is None:
                raise DriverFailureError(
                    DiagnosticStage.ELEMENT_REF_RESOLUTION,
                    SanitizedCause.UNRESOLVED_TARGET,
                    "the browser accessibility target could not be resolved",
                )
        children = list(self._filtered(node.children))
        if entry.value is not None and not self._interactive_only:
            # The engine renders one text run as an inline value; keep it as
            # the node's rendered text. Control values never reach this point.
            children.append(DriverAccessibilityNode(role="text", name=entry.value))
        return DriverAccessibilityNode(
            role=entry.role,
            name=entry.name,
            states=entry.states,
            target=target,
            interactive=entry.role in _WIDGET_ROLES,
            children=tuple(children),
        )

    @staticmethod
    def _needs_target(entry: _AriaEntry) -> bool:
        return entry.role in _WIDGET_ROLES or (
            entry.name is not None and entry.role in NAMED_REF_ROLES
        )

    def _filtered(
        self, children: list[object]
    ) -> list[DriverAccessibilityNode | DriverChildFrameSnapshot]:
        kept: list[DriverAccessibilityNode | DriverChildFrameSnapshot] = []
        for child in children:
            if isinstance(child, DriverChildFrameSnapshot):
                kept.append(child)
                continue
            if isinstance(child, DriverAccessibilityNode):
                # Text entries arrive already final and are never interactive.
                if not self._interactive_only:
                    kept.append(child)
                continue
            assert isinstance(child, _PendingAriaNode)
            result = child.result
            if result is None or (self._interactive_only and not result.interactive):
                kept.extend(self._filtered(child.children))
            else:
                kept.append(result)
        return kept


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
        self._profile_lock: ProfileLock | None = None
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
        identity = _read_identity(self._config.identity_path)
        self._verify_browser_build()
        profile_lock = ProfileLock(
            self._config.profile_dir,
            self._config.profile_authority_path,
        )
        profile_lock.acquire()
        self._profile_lock = profile_lock
        launch = CamoufoxLaunch(
            executable_path=executable_path(self._config.browser_dir),
            user_data_dir=self._config.profile_dir,
            identity=identity,
            ignore_https_errors=self._config.ignore_https_errors,
        )
        try:
            context = await self._transport.launch(launch)
        except ProtocolError:
            self._release_profile_lock()
            raise
        except Exception as error:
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
        try:
            if context is not None:
                await self._transport.shutdown(context)
        except Exception as error:
            if shutdown_failure_detail is not None:
                raise ProtocolError(BROWSER_CRASHED, shutdown_failure_detail) from error
        finally:
            self._release_profile_lock()

    def _release_profile_lock(self) -> None:
        profile_lock, self._profile_lock = self._profile_lock, None
        if profile_lock is not None:
            profile_lock.release()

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

    # -- observations --------------------------------------------------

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
            except Exception as error:  # noqa: BLE001 - translate engine failures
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
                BROWSER_CRASHED,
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
        async def text_present() -> bool:
            rendered = await self.read_rendered_text(tab_id)
            page_text = normalize_rendered_text(render_page_text(rendered))
            return text in page_text

        await self._wait_until(timeout_ms, "text", text_present)

    async def read_rendered_text(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverRenderedText:
        page = self._page(tab_id)
        if target is not None:
            if not isinstance(target, _CamoufoxTarget):
                raise ProtocolError(STALE_REF, "element is detached")
            try:
                return await self._read_rendered_root(target.element)
            except Exception as error:  # noqa: BLE001 - translate engine failures
                await _raise_observation_error(
                    error,
                    page=page,
                    target=target,
                    failure_detail="rendered element text could not be read",
                )
        try:
            root = await page.locator("body").element_handle()
            return await self._read_rendered_root(root)
        except Exception as error:  # noqa: BLE001 - translate engine failures
            await _raise_observation_error(
                error,
                page=page,
                failure_detail="rendered page text could not be read",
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
        except Exception as error:  # noqa: BLE001 - translate engine failures
            await _raise_observation_error(
                error,
                page=page,
                target=scoped_target,
                failure_detail="element inspection failed",
            )

    async def snapshot(
        self,
        tab_id: str,
        *,
        interactive_only: bool,
        target: object | None = None,
    ) -> DriverPageSnapshot:
        page = self._page(tab_id)
        if target is not None:
            if not isinstance(target, _CamoufoxTarget):
                raise ProtocolError(STALE_REF, "element is detached")
            converter = _AiSnapshotConverter(page, interactive_only=interactive_only)
            try:
                parts = await converter.scoped_parts(target)
                document = DriverSnapshotDocument(parts)
                return DriverPageSnapshot(url=page.url, document=document)
            except Exception as error:  # noqa: BLE001 - translate engine failures
                await _raise_observation_error(
                    error,
                    page=page,
                    target=target,
                    failure_detail="element accessibility snapshot could not be read",
                )
        converter = _AiSnapshotConverter(page, interactive_only=interactive_only)
        try:
            text = await _capture_accessibility_snapshot(page)
            roots = _unwrap_anonymous_generic(_parse_ai_snapshot(text))
            parts = await converter.document_parts(roots, page)
            document = DriverSnapshotDocument(
                (DriverAccessibilityNode(role="document", children=parts),)
            )
            return DriverPageSnapshot(url=page.url, document=document)
        except Exception as error:  # noqa: BLE001 - translate engine failures
            await _raise_observation_error(
                error,
                page=page,
                failure_detail="accessibility snapshot could not be read",
            )

    async def _run_element_input(
        self,
        tab_id: str,
        target: object,
        mark_visible_input: VisibleInputMarker,
        prepare: Callable[[CamoufoxElement], Awaitable[object]],
        send: Callable[[CamoufoxElement], Awaitable[object]],
    ) -> None:
        self._page(tab_id)
        scoped_target = self._scoped_target(target)
        try:
            await prepare(scoped_target.element)
        except Exception as error:  # noqa: BLE001 - broker types raw input failures
            await _raise_input_error(error, target=scoped_target)
        mark_visible_input()
        try:
            await send(scoped_target.element)
        except Exception as error:  # noqa: BLE001 - broker types raw input failures
            await _raise_input_error(error, target=scoped_target)

    async def click(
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
            lambda element: element.click(trial=True),
            lambda element: element.click(),
        )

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
            lambda element: element.hover(trial=True),
            lambda element: element.hover(),
        )

    async def check(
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
            lambda element: element.check(trial=True),
            lambda element: element.check(),
        )

    async def uncheck(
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
            lambda element: element.uncheck(trial=True),
            lambda element: element.uncheck(),
        )

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_EDITABLE_INPUT_STATES),
            lambda element: element.fill(text),
        )

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_EDITABLE_INPUT_STATES),
            lambda element: _append_text(element, text),
        )

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_ENABLED_INPUT_STATES),
            lambda element: element.press(key),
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
            lambda element: _wait_for_element_states(element, *_ENABLED_INPUT_STATES),
            lambda element: element.select_option(value),
        )

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        page = self._page(tab_id)
        delta_x, delta_y = _scroll_delta(direction, pixels)
        if target is None:
            plan = await _page_scroll_plan(page, delta_x, delta_y)
            mark_visible_input()
            await page.mouse.move(plan.x, plan.y)
            await page.mouse.wheel(delta_x, delta_y)
            if not await _page_scroll_reached_document(page, plan, delta_x, delta_y):
                raise RuntimeError("page wheel did not reach the document scroller")
            return
        await self._run_element_input(
            tab_id,
            target,
            mark_visible_input,
            lambda element: _wait_for_element_states(element, *_ELEMENT_SCROLL_STATES),
            lambda element: _wheel_over_element(page, element, delta_x, delta_y),
        )

    async def find_by_role(
        self, tab_id: str, role: str, *, name: str | None = None
    ) -> tuple[DriverElementMatch, ...]:
        wanted_role = " ".join(role.split()).lower()
        if wanted_role not in _ARIA_ROLES:
            return ()
        wanted_name = None if name is None else " ".join(name.split()).lower()

        def matches(entry: _AriaEntry) -> bool:
            if entry.role != wanted_role:
                return False
            if wanted_name is None:
                return True
            return entry.name is not None and entry.name.lower() == wanted_name

        def locators(scope: _AriaRefScope) -> tuple[CamoufoxLocator, ...]:
            if wanted_name is None:
                return (scope.get_by_role(wanted_role),)
            return (scope.get_by_role(wanted_role, name=wanted_name),)

        return await self._find(tab_id, matches, locators)

    async def find_by_label(
        self, tab_id: str, label: str
    ) -> tuple[DriverElementMatch, ...]:
        def matches(entry: _AriaEntry) -> bool:
            return entry.role in _LABEL_CONTROL_ROLES

        def locators(scope: _AriaRefScope) -> tuple[CamoufoxLocator, ...]:
            return (scope.get_by_label(label),)

        return await self._find(tab_id, matches, locators)

    async def find_by_text(
        self, tab_id: str, text: str
    ) -> tuple[DriverElementMatch, ...]:
        pattern = re.compile(re.escape(text))

        def matches(_entry: _AriaEntry) -> bool:
            # The engine text locator already chooses the innermost carrier.
            # Keep generic carriers so unroleed rendered text remains findable.
            return True

        def locators(scope: _AriaRefScope) -> tuple[CamoufoxLocator, ...]:
            return (scope.get_by_text(pattern),)

        return await self._find(tab_id, matches, locators)

    # -- observation plumbing ----------------------------------------

    async def _find(
        self,
        tab_id: str,
        matches: Callable[[_AriaEntry], bool],
        locators: Callable[[_AriaRefScope], Sequence[CamoufoxLocator]],
    ) -> tuple[DriverElementMatch, ...]:
        """Order engine locator matches into document order.

        One page AI accessibility snapshot supplies the document order and
        the per-element engine refs. Candidates come from the engine's own
        semantic locators run on the main document and every attached child
        frame; one identity evaluation per scope pins each candidate to its
        snapshot entry, and candidates without entries are invisible to
        accessibility and dropped.
        """

        page = self._page(tab_id)
        try:
            text = await _capture_accessibility_snapshot(page)
            roots = _unwrap_anonymous_generic(_parse_ai_snapshot(text))
            scoped_entries, scopes, ordered_entries = await self._collect_entries(
                roots, page, matches
            )
            found_by_ref: dict[str, DriverElementMatch] = {}
            for scope in scopes:
                entries = scoped_entries.get(scope, [])
                if not entries:
                    continue
                for found in await self._match_scope(scope, entries, locators):
                    target = found.target
                    assert isinstance(target, _CamoufoxTarget)
                    found_by_ref[target.ref] = found
            return tuple(
                found_by_ref[entry.ref]
                for _, entry in ordered_entries
                if entry.ref in found_by_ref
            )
        except Exception as error:  # noqa: BLE001 - translate engine failures
            await _raise_observation_error(
                error,
                page=page,
                failure_detail="semantic lookup failed",
            )

    async def _collect_entries(
        self,
        roots: list[_AriaEntry],
        page: CamoufoxPage,
        matches: Callable[[_AriaEntry], bool],
    ) -> tuple[
        dict[_AriaRefScope, list[_AriaEntry]],
        list[_AriaRefScope],
        list[tuple[_AriaRefScope, _AriaEntry]],
    ]:
        """Walk one parsed snapshot and retain cross-frame document order."""

        grouped: dict[_AriaRefScope, list[_AriaEntry]] = {}
        scopes: list[_AriaRefScope] = []
        ordered: list[tuple[_AriaRefScope, _AriaEntry]] = []
        stack: list[tuple[_AriaEntry, _AriaRefScope]] = [
            (entry, page) for entry in reversed(roots)
        ]
        while stack:
            entry, scope = stack.pop()
            if entry.role == "iframe":
                if entry.ref is None or not entry.children:
                    continue
                frame = await _attached_frame(entry.ref, scope)
                if frame is None:
                    continue
                if frame not in grouped:
                    scopes.append(frame)
                    grouped[frame] = []
                stack.extend(
                    (child, frame)
                    for child in reversed(_unwrap_anonymous_generic(entry.children))
                )
                continue
            if entry.role != "text" and entry.ref is not None and matches(entry):
                if scope not in grouped:
                    scopes.append(scope)
                    grouped[scope] = []
                grouped[scope].append(entry)
                ordered.append((scope, entry))
            stack.extend((child, scope) for child in reversed(entry.children))
        return grouped, scopes, ordered

    async def _match_scope(
        self,
        scope: _AriaRefScope,
        entries: list[_AriaEntry],
        locators: Callable[[_AriaRefScope], Sequence[CamoufoxLocator]],
    ) -> list[DriverElementMatch]:
        entry_pairs: list[tuple[_AriaEntry, CamoufoxElement]] = []
        for entry in entries:
            ref = entry.ref
            assert ref is not None
            handle = await _resolve_aria_ref(scope, ref)
            if handle is not None:
                entry_pairs.append((entry, handle))
        candidates: list[CamoufoxElement] = []
        for locator in locators(scope):
            for located in await locator.all():
                candidate = await _candidate_handle(located)
                if candidate is not None:
                    candidates.append(candidate)
        if not entry_pairs or not candidates:
            return []
        handles = [handle for _, handle in entry_pairs]
        matrix = await handles[0].evaluate(
            "(probe, both) => both.entries.map("
            "(entry) => both.candidates.map((candidate) => candidate === entry))",
            {"entries": handles, "candidates": candidates},
        )
        if not _is_bool_matrix(matrix, len(handles), len(candidates)):
            raise _invalid_lookup()
        rows = cast("list[list[bool]]", matrix)
        found: list[DriverElementMatch] = []
        for (entry, _), row in zip(entry_pairs, rows):
            for equal, candidate in zip(row, candidates):
                if equal:
                    found.append(
                        DriverElementMatch(
                            role=entry.role,
                            name=entry.name,
                            target=_CamoufoxTarget(candidate, cast("str", entry.ref)),
                        )
                    )
                    break
        return found

    @staticmethod
    def _input_type(result: object) -> str | None:
        if result is None:
            return None
        if isinstance(result, str):
            return result
        raise ProtocolError(
            BROWSER_CRASHED, "the browser returned an invalid element inspection"
        )

    @staticmethod
    def _inspection_payload(result: object) -> tuple[str | None, object | None]:
        invalid = ProtocolError(
            BROWSER_CRASHED, "the browser returned an invalid element inspection"
        )
        if not isinstance(result, Mapping):
            raise invalid
        input_type = result.get("type")
        if input_type is not None and not isinstance(input_type, str):
            raise invalid
        return input_type, result.get("value")

    def _scoped_target(self, target: object) -> _CamoufoxTarget:
        """Return the exact engine target behind a broker ref."""

        if not isinstance(target, _CamoufoxTarget):
            raise ProtocolError(STALE_REF, "element is detached")
        return target

    async def _wait_until(
        self, timeout_ms: int, description: str, condition: Callable[[], object]
    ) -> None:
        """Poll one observation condition until it holds or the deadline passes."""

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

    async def _read_rendered_root(self, root: CamoufoxElement) -> DriverRenderedText:
        raw_parts = await root.evaluate(_RENDERED_PARTS_SCRIPT)
        frame_elements = await root.query_selector_all("iframe, frame")
        if not isinstance(raw_parts, list):
            raise TypeError("browser returned invalid rendered text")
        parts: list[DriverTextChunk | DriverChildFrame] = []
        for raw in raw_parts:
            if not isinstance(raw, Mapping):
                raise TypeError("browser returned invalid rendered text part")
            text = raw.get("text")
            if isinstance(text, str):
                parts.append(DriverTextChunk(text))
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
                            timeout=_FRAME_READY_TIMEOUT_MS
                        )
                        document = await self._read_rendered_root(frame_root)
                except Exception:  # noqa: BLE001 - one unavailable frame is local
                    document = None
            parts.append(DriverChildFrame(document))
        return DriverRenderedText(tuple(parts))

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
