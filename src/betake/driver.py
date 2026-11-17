from __future__ import annotations

import hashlib
import math
from collections.abc import Awaitable, Callable, Mapping, Sequence
from contextlib import AbstractAsyncContextManager, AbstractContextManager
from dataclasses import dataclass, field
from enum import StrEnum
from typing import TYPE_CHECKING, Final, Protocol

from .diagnostics import DiagnosticStage, SanitizedCause
from .downloads import DownloadedFile
from .protocol.errors import (
    BROWSER_CRASHED,
    INVALID_TARGET,
    NAVIGATION_FAILED,
    UNSUPPORTED_OPERATION,
    ProtocolError,
)
from .reference import command_invocation
from .uploads import UploadFile


class DriverFailureError(ProtocolError):
    stage: DiagnosticStage
    cause: SanitizedCause

    def __init__(
        self,
        stage: DiagnosticStage,
        cause: SanitizedCause,
        detail: str,
        code: str = BROWSER_CRASHED,
    ) -> None:
        super().__init__(code, detail)
        self.stage = stage
        self.cause = cause


class NavigationFailureReason(StrEnum):
    NAME_NOT_RESOLVED = "name_not_resolved"
    CONNECTION_REFUSED = "connection_refused"
    CONNECTION_RESET = "connection_reset"
    CONNECTION_TIMED_OUT = "connection_timed_out"
    CONNECTION_FAILED = "connection_failed"
    TLS_FAILED = "tls_failed"
    ABORTED = "aborted"
    REDIRECT_LOOP = "redirect_loop"
    BLOCKED = "blocked"
    DOWNLOAD_STARTED = "download_started"
    FAILED = "failed"


def navigation_failure(reason: NavigationFailureReason) -> DriverFailureError:
    return DriverFailureError(
        DiagnosticStage.NAVIGATION,
        SanitizedCause.NAVIGATION_FAILURE,
        f"navigation failed: {reason.value}",
        NAVIGATION_FAILED,
    )


UNROUTED_SCROLL_DETAIL: Final = (
    "the wheel reaches no visible point of the ref's scroll area"
)
FIXED_OUT_OF_VIEW_DETAIL: Final = (
    "the ref is fixed outside the viewport, so no scroll can bring it into view"
)
UNREADY_DETAILS: Final[Mapping[str, str]] = {
    "visible": "the ref is hidden",
    "enabled": "the ref is disabled",
    "editable": "the ref is read-only",
    "stable": "the ref is still moving",
}
COVERED_REF_DETAIL: Final = "the ref is covered by another element"
UNREADY_GUIDANCE: Final = (
    "it may still become ready: wait for the page to change, for example with "
    f"{command_invocation('page.wait_text')}, or with "
    f"{command_invocation('page.wait_ref')} while it is hidden, then try again"
)


def invalid_target(detail: str) -> DriverFailureError:
    return DriverFailureError(
        DiagnosticStage.TARGET_VALIDATION,
        SanitizedCause.INVALID_TARGET,
        detail,
        INVALID_TARGET,
    )


def unready_target(reason: str) -> DriverFailureError:
    return invalid_target(f"{reason}; {UNREADY_GUIDANCE}")


def _scroll_steps(before: DriverPoint, after: DriverPoint) -> str:
    dx, dy = round(after.x - before.x), round(after.y - before.y)
    return " and ".join(
        f"{direction} {abs(distance)} px"
        for distance, direction in (
            (dy, "down" if dy > 0 else "up"),
            (dx, "right" if dx > 0 else "left"),
        )
        if distance
    )


def drop_outside_after_scroll(before: DriverPoint, after: DriverPoint) -> str:
    steps = _scroll_steps(before, after)
    if not steps:
        return "the drop point is outside the viewport; scroll so both ends are visible"
    return (
        f"the drop point is outside the viewport after the page scrolled {steps} "
        "to bring the ref into view; points from the previous page image no longer "
        "apply; run look again and scroll so both ends are visible"
    )


class BrowserMode(StrEnum):
    HEADED = "headed"
    HEADLESS = "headless"


@dataclass(frozen=True)
class LaunchConfiguration:
    browser_mode: BrowserMode
    browser_build: str
    addons: tuple[str, ...]
    identity_digest: str

    @property
    def config_id(self) -> str:
        material = "\0".join(
            (
                self.browser_mode.value,
                self.browser_build,
                *self.addons,
                self.identity_digest,
            )
        )
        return hashlib.sha256(material.encode("utf-8")).hexdigest()[:16]


LOADING_KEY: Final = "loading"


@dataclass(frozen=True)
class DownloadWait:
    started: bool
    loading: str | None = None


@dataclass(frozen=True)
class DriverTab:
    tab_id: str
    url: str
    title: str


@dataclass(frozen=True)
class DriverPageLoad:
    url: str
    status: int | None


@dataclass(frozen=True)
class DriverDialog:
    kind: str
    message: str
    default_value: str = ""


@dataclass(frozen=True)
class DriverPageOpened:
    tab: DriverTab
    opener_tab_id: str | None
    private: bool = False


@dataclass(frozen=True)
class DriverTextChunk:
    text: str


@dataclass(frozen=True)
class DriverControlMark:
    target: object
    value: str | None = None
    placeholder: str | None = None
    shown_text: str | None = None


@dataclass(frozen=True)
class DriverRenderedText:
    parts: tuple[DriverTextChunk | DriverControlMark | DriverChildFrame, ...]


@dataclass(frozen=True)
class DriverBox:
    x: float
    y: float
    width: float
    height: float


@dataclass(frozen=True)
class DriverPoint:
    x: float
    y: float


PAGE_ORIGIN: Final = DriverPoint(0.0, 0.0)
RELEASE_WATCH_SECONDS: Final = 1.5


@dataclass(frozen=True)
class DriverFrame:
    jpeg: bytes = field(repr=False)
    width: int
    height: int


class EncodedCodec(StrEnum):
    H264 = "h264"
    PNG = "png"


class EncodedProfile(StrEnum):
    CONSTRAINED_BASELINE = "constrained-baseline"
    CONSTRAINED_HIGH = "constrained-high"


@dataclass(frozen=True)
class EncodedMessage:
    header: Mapping[str, object]
    payload: bytes = field(repr=False)


@dataclass(frozen=True)
class Crop:
    x: int
    y: int
    width: int
    height: int


@dataclass(frozen=True)
class WindowSize:
    width: int
    height: int


@dataclass(frozen=True)
class WindowRoom:
    normal: WindowSize
    chrome: WindowSize
    available_height: int


class Unset(StrEnum):
    UNSET = "unset"


UNSET: Final = Unset.UNSET
UNSUPPORTED_CODEC_DETAIL: Final = "the browser cannot encode this stream"
MIN_ENCODED_BITRATE: Final = 100_000
STREAM_FRAME_QUALITY: Final = 70
BITRATE_FLOOR_DETAIL: Final = f"the encoder takes at least {MIN_ENCODED_BITRATE} bit/s"


class UnsupportedCodecError(ProtocolError):
    def __init__(self) -> None:
        super().__init__(UNSUPPORTED_OPERATION, UNSUPPORTED_CODEC_DETAIL)


class PointerButton(StrEnum):
    LEFT = "left"
    MIDDLE = "middle"
    RIGHT = "right"


@dataclass(frozen=True)
class PointerMove:
    point: DriverPoint


@dataclass(frozen=True)
class PathPoint:
    point: DriverPoint
    at_ms: float


@dataclass(frozen=True)
class PointerPath:
    points: tuple[PathPoint, ...]


@dataclass(frozen=True)
class PointerPress:
    point: DriverPoint
    button: PointerButton
    pressed: bool
    clicks: int = 1


@dataclass(frozen=True)
class WheelTurn:
    point: DriverPoint
    delta: DriverPoint


@dataclass(frozen=True)
class KeyPress:
    key: str = field(repr=False)
    pressed: bool


@dataclass(frozen=True)
class TextEntry:
    text: str = field(repr=False)


@dataclass(frozen=True)
class PastedText:
    text: str = field(repr=False)
    chord: bool = False


@dataclass(frozen=True)
class FilledLogin:
    username: str | None = field(default=None, repr=False)
    password: str | None = field(default=None, repr=False)
    code: str | None = field(default=None, repr=False)


@dataclass(frozen=True)
class PointerAim:
    point: DriverPoint


@dataclass(frozen=True)
class PointerTap:
    point: DriverPoint
    button: PointerButton = PointerButton.LEFT
    clicks: int = 1


class PanPhase(StrEnum):
    BEGIN = "begin"
    UPDATE = "update"
    END = "end"


@dataclass(frozen=True)
class PanGesture:
    point: DriverPoint
    phase: PanPhase
    delta: DriverPoint


@dataclass(frozen=True)
class KeyStroke:
    key: str = field(repr=False)
    count: int = 1


ForwardedInput = (
    PointerMove
    | PointerPath
    | PointerPress
    | PointerAim
    | PointerTap
    | WheelTurn
    | PanGesture
    | KeyPress
    | KeyStroke
    | TextEntry
    | PastedText
    | FilledLogin
)


class LoginRole(StrEnum):
    NONE = "none"
    USERNAME = "username"
    CURRENT_PASSWORD = "current-password"
    NEW_PASSWORD = "new-password"
    ONE_TIME_CODE = "one-time-code"


@dataclass(frozen=True)
class FocusedField:
    editable: bool
    password: bool
    box: DriverBox | None
    caret: DriverBox | None
    login: LoginRole = LoginRole.NONE
    paired: bool = False


NO_FOCUSED_FIELD: Final = FocusedField(False, False, None, None)


def _field_box(value: object) -> DriverBox | None:
    if not isinstance(value, Sequence) or isinstance(value, str) or len(value) != 4:
        return None
    if not all(
        isinstance(item, (int, float))
        and not isinstance(item, bool)
        and math.isfinite(item)
        for item in value
    ):
        return None
    x, y, width, height = (float(item) for item in value)
    if width < 0 or height < 0:
        return None
    return DriverBox(x, y, width, height)


def focused_field_of(value: object) -> FocusedField:
    if not isinstance(value, Mapping):
        return NO_FOCUSED_FIELD
    box = _field_box(value.get("rect"))
    if box is None:
        return NO_FOCUSED_FIELD
    try:
        login = LoginRole(value.get("login", LoginRole.NONE))
    except ValueError:
        login = LoginRole.NONE
    return FocusedField(
        True,
        value.get("password") is True,
        box,
        _field_box(value.get("caret")),
        login,
        login is not LoginRole.NONE and value.get("paired") is True,
    )


@dataclass(frozen=True)
class DriverPlacement:
    box: DriverBox
    view: DriverPoint
    scrolled_within: DriverPoint
    shown: bool = True


@dataclass(frozen=True)
class DriverGeometry:
    scroll: DriverPoint
    placements: tuple[DriverPlacement | None, ...]
    viewport: DriverPoint | None = None


@dataclass(frozen=True)
class DriverClickable:
    target: object
    box: DriverBox
    name: str | None


@dataclass(frozen=True)
class DriverView:
    png: bytes
    width: int
    height: int
    marks: tuple[DriverBox | None, ...]
    clickables: tuple[DriverClickable, ...] = ()
    origin: DriverPoint = PAGE_ORIGIN
    scroll: DriverPoint = PAGE_ORIGIN
    media: tuple[DriverBox | None, ...] = ()


class EmbeddedDataKind(StrEnum):
    JSON_LD = "json-ld"
    JSON = "json"
    STATE = "state"


@dataclass(frozen=True)
class DriverJsonResponse:
    sequence: int
    url: str
    size: int
    content: bytes = field(repr=False)


@dataclass(frozen=True)
class DriverEmbeddedScript:
    kind: EmbeddedDataKind
    name: str
    text: str = field(repr=False)


@dataclass(frozen=True)
class DriverMetaTag:
    name: str
    content: str = field(repr=False)


@dataclass(frozen=True)
class DriverPageData:
    responses: tuple[DriverJsonResponse, ...]
    embedded: tuple[DriverEmbeddedScript, ...]
    loading: int = 0
    meta: tuple[DriverMetaTag, ...] = ()


class MediaKind(StrEnum):
    IMAGE = "image"
    SVG = "svg"
    BACKGROUND = "background"
    POSTER = "poster"
    CANVAS = "canvas"


@dataclass(frozen=True)
class DriverMediaBody:
    content: bytes = field(repr=False)
    declared_type: str | None = None


@dataclass(frozen=True)
class DriverMedia:
    kind: MediaKind
    url: str | None
    body: DriverMediaBody | None = None


class ShownDocumentState(StrEnum):
    KEPT = "kept"
    WEB_PAGE = "web_page"
    LOADING = "loading"
    TOO_LARGE = "too_large"
    UNKEPT = "unkept"


@dataclass(frozen=True)
class DriverShownDocument:
    url: str
    state: ShownDocumentState
    body: DriverMediaBody | None = None
    file_name: str = ""


@dataclass(frozen=True)
class DriverShownFile:
    url: str
    media_type: str
    file_name: str = ""
    size: int | None = None


@dataclass(frozen=True)
class DriverModalCover:
    inert_controls: int
    escapable: bool


@dataclass(frozen=True)
class DriverInertness:
    dialogs: tuple[DriverModalCover | None, ...]
    inert_controls: int


@dataclass(frozen=True)
class DriverElementTextInspection:
    input_type: str | None
    rendered_text: DriverRenderedText


@dataclass(frozen=True)
class DriverElementValueInspection:
    input_type: str | None
    value: str


@dataclass(frozen=True)
class DriverElementAttributeInspection:
    input_type: str | None
    value: str


@dataclass(frozen=True)
class DriverElementAttributeMissing:
    input_type: str | None


type DriverElementInspection = (
    DriverElementTextInspection
    | DriverElementValueInspection
    | DriverElementAttributeInspection
    | DriverElementAttributeMissing
)


@dataclass(frozen=True)
class DriverChildFrame:
    document: DriverRenderedText | None


if TYPE_CHECKING:
    from .observation import NAMED_REF_ROLES as _NAMED_REF_ROLES
    from .observation import (
        ObservationDocument,
        ObservationFrame,
        ObservationMatch,
        ObservationNode,
        ObservationPage,
    )
    from .page_classifier import PageSignals

    NAMED_REF_ROLES = _NAMED_REF_ROLES
    DriverAccessibilityNode = ObservationNode
    DriverSnapshotDocument = ObservationDocument
    DriverChildFrameSnapshot = ObservationFrame
    DriverPageSnapshot = ObservationPage
    DriverElementMatch = ObservationMatch


_PAGE_OBSERVATION_TYPES = {
    "NAMED_REF_ROLES": "NAMED_REF_ROLES",
    "DriverAccessibilityNode": "ObservationNode",
    "DriverSnapshotDocument": "ObservationDocument",
    "DriverChildFrameSnapshot": "ObservationFrame",
    "DriverPageSnapshot": "ObservationPage",
    "DriverElementMatch": "ObservationMatch",
}


def __getattr__(name: str) -> object:
    observation_name = _PAGE_OBSERVATION_TYPES.get(name)
    if observation_name is None:
        raise AttributeError(name)
    from . import observation

    value = getattr(observation, observation_name)
    globals()[name] = value
    return value


PageOpenedHandler = Callable[[DriverPageOpened], Awaitable[None]]
DocumentChangedHandler = Callable[[str], None]
NavigationHandler = Callable[[str, str], None]
PageClosedHandler = Callable[[str], None]
DownloadStartedHandler = Callable[[str], None]
VisibleInputMarker = Callable[[], None]
FrameHandler = Callable[[DriverFrame], None]
EncodedHandler = Callable[[EncodedMessage], None]


class ObservationLookupKind(StrEnum):
    ROLE = "role"
    LABEL = "label"
    TEXT = "text"


def parse_observation_lookup_kind(value: object) -> ObservationLookupKind | None:
    try:
        return ObservationLookupKind(value)
    except (TypeError, ValueError):
        return None


class LoadState(StrEnum):
    DOM_CONTENT_LOADED = "domcontentloaded"


class HistoryDirection(StrEnum):
    BACK = "back"
    FORWARD = "forward"


class ScrollDirection(StrEnum):
    UP = "up"
    DOWN = "down"
    LEFT = "left"
    RIGHT = "right"


class ScrollStop(StrEnum):
    EDGE = "edge"
    STALLED = "stalled"
    UNSCROLLABLE = "unscrollable"


@dataclass(frozen=True)
class DriverScroll:
    moved: int
    stop: ScrollStop | None = None


class ElementInspectionKind(StrEnum):
    TEXT = "text"
    VALUE = "value"
    ATTRIBUTE = "attribute"


class ElementWaitState(StrEnum):
    VISIBLE = "visible"
    HIDDEN = "hidden"


class SemanticDriver(Protocol):
    async def capture(
        self, tab_id: str, *, target: object | None = None
    ) -> DriverPageSnapshot: ...

    async def find(
        self,
        tab_id: str,
        kind: ObservationLookupKind,
        query: str,
        *,
        name: str | None = None,
        limit: int | None = None,
    ) -> tuple[DriverElementMatch, ...]: ...

    async def resolve_url(self, tab_id: str, *, target: object) -> str | None: ...

    def set_page_opened_handler(self, handler: PageOpenedHandler) -> None: ...

    def set_document_changed_handler(self, handler: DocumentChangedHandler) -> None: ...

    def set_navigation_handler(self, handler: NavigationHandler) -> None: ...

    def set_page_closed_handler(self, handler: PageClosedHandler) -> None: ...

    def launch_configuration(self) -> LaunchConfiguration | None: ...

    def page_load_tab_ids(self) -> tuple[str, ...]: ...

    def take_page_loads(self, tab_id: str) -> tuple[DriverPageLoad, ...]: ...

    async def read_page_signals(
        self, tab_id: str, load: DriverPageLoad
    ) -> PageSignals: ...

    async def read_current_page_signals(self, tab_id: str) -> PageSignals: ...

    async def click_challenge_checkbox(self, tab_id: str) -> bool: ...

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]: ...

    def take_unanswered_file_chooser(self, tab_id: str) -> bool: ...

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]: ...

    def take_print_request(self, tab_id: str) -> bool: ...

    def holding_dialogs(self, tab_id: str) -> AbstractContextManager[None]: ...

    def open_dialog(self, tab_id: str) -> DriverDialog | None: ...

    async def answer_dialog(
        self, tab_id: str, *, accept: bool, text: str | None = None
    ) -> None: ...

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]: ...

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait: ...

    def set_download_started_handler(self, handler: DownloadStartedHandler) -> None: ...

    async def settle(self, tab_id: str, *, quiet_ms: int, timeout_ms: int) -> None: ...

    def requests_in_flight(self, tab_id: str, *, started_within_ms: int) -> int: ...

    async def start(self) -> None: ...

    async def stop(self) -> None: ...

    async def recover(self) -> None: ...

    async def check_health(self) -> None: ...

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab: ...

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab: ...

    async def traverse_history(
        self,
        tab_id: str,
        direction: HistoryDirection,
        *,
        wait_until: LoadState,
    ) -> DriverTab: ...

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab: ...

    async def get_url(self, tab_id: str) -> str: ...

    async def get_title(self, tab_id: str) -> str: ...

    async def wait_for_element(
        self,
        tab_id: str,
        *,
        target: object,
        state: ElementWaitState,
        timeout_ms: int,
    ) -> None: ...

    async def wait_for_url(
        self, tab_id: str, url_glob: str, *, timeout_ms: int
    ) -> None: ...

    async def wait_for_text(
        self, tab_id: str, text: str, *, timeout_ms: int
    ) -> None: ...

    async def read_rendered_text(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        controls: Sequence[object] = (),
        media: Sequence[object] = (),
    ) -> DriverRenderedText: ...

    async def run_page_script(
        self, tab_id: str, script: str, argument: object | None = None
    ) -> object: ...

    async def page_data(self, tab_id: str) -> DriverPageData: ...

    async def find_media(self, tab_id: str, *, target: object) -> DriverMedia: ...

    async def received_media(self, tab_id: str, url: str) -> DriverMediaBody | None: ...

    async def request_media(self, tab_id: str, url: str) -> DriverMediaBody: ...

    async def shown_document(self, tab_id: str) -> DriverShownDocument: ...

    async def shown_file(self, tab_id: str) -> DriverShownFile | None: ...

    async def capture_view(
        self,
        tab_id: str,
        *,
        target: object | None = None,
        marks: Sequence[object] = (),
        media: Sequence[object] = (),
        region: DriverBox | None = None,
    ) -> DriverView: ...

    async def inspect_element(
        self,
        tab_id: str,
        *,
        target: object,
        kind: ElementInspectionKind,
        attribute_name: str | None = None,
    ) -> DriverElementInspection: ...

    async def inertness(
        self, tab_id: str, *, dialogs: Sequence[object] = ()
    ) -> DriverInertness: ...

    async def consent_handler_busy(self, tab_id: str) -> bool: ...

    async def behind_dialog(
        self, tab_id: str, dialog: object, targets: Sequence[object]
    ) -> tuple[bool, ...]: ...

    async def same_elements(
        self, tab_id: str, known: Sequence[object], found: Sequence[object]
    ) -> tuple[int | None, ...]: ...

    async def row_texts(
        self, tab_id: str, targets: Sequence[object]
    ) -> tuple[str | None, ...]: ...

    async def geometry(
        self, tab_id: str, targets: Sequence[object], *, shown: bool = False
    ) -> DriverGeometry: ...

    async def finish_animations(
        self, tab_id: str, around: object, *, margin_px: int, timeout_ms: int
    ) -> bool: ...

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
        point: DriverPoint | None = None,
    ) -> None: ...

    async def click_at(
        self,
        tab_id: str,
        point: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None: ...

    async def capture_pixels(self, tab_id: str, box: DriverBox) -> bytes | None: ...

    async def drag_at(
        self,
        tab_id: str,
        start: DriverPoint,
        end: DriverPoint,
        *,
        scroll: DriverPoint,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None: ...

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
    ) -> None: ...

    def held_pointer(self, tab_id: str) -> DriverPoint | None: ...

    async def drag_held(
        self,
        tab_id: str,
        end: DriverPoint,
        *,
        scroll: DriverPoint | None,
        mark_visible_input: VisibleInputMarker,
        hold: bool = False,
    ) -> None: ...

    async def release_drag(
        self,
        tab_id: str,
        *,
        mark_visible_input: VisibleInputMarker,
        watch: DriverBox | None = None,
    ) -> bytes | None: ...

    async def hover(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def check(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def uncheck(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def fill(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None: ...

    async def type_text(
        self,
        tab_id: str,
        text: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> object | None: ...

    async def press(
        self,
        tab_id: str,
        key: str,
        *,
        target: object | None,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None: ...

    async def scroll(
        self,
        tab_id: str,
        direction: ScrollDirection,
        pixels: int,
        *,
        target: object | None = None,
        mark_visible_input: VisibleInputMarker,
    ) -> DriverScroll | None: ...

    async def close_tab(self, tab_id: str) -> None: ...

    def stream_tab(
        self, tab_id: str, on_frame: FrameHandler
    ) -> AbstractAsyncContextManager[None]: ...

    def stream_encoded(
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
    ) -> AbstractAsyncContextManager[None]: ...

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
    ) -> Mapping[str, object]: ...

    async def forward_input(self, tab_id: str, event: ForwardedInput) -> None: ...

    async def focused_field(self, tab_id: str) -> FocusedField: ...

    async def window_room(self, tab_id: str) -> WindowRoom | None: ...

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None: ...
