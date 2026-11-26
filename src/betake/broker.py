from __future__ import annotations

import asyncio
import contextlib
import ctypes
import dataclasses
import importlib.metadata
import json
import math
import os
import shlex
import socket
import stat
import struct
import sys
import uuid
from collections import deque
from collections.abc import (
    AsyncIterator,
    Awaitable,
    Callable,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from contextlib import asynccontextmanager
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Any, Final, TypedDict, TypeVar, cast
from urllib.parse import urlsplit

from .action_changes import ActionBaseline, ActionChangeReporter, clip_text
from .capture_store import CaptureStore, CaptureStoreError
from .challenges import ChallengeHandler, ChallengeNeedsHuman
from .controllable_clock import ControllableClock
from .date_keys import VALUE_REPORTED_TYPES
from .deadlines import (
    Deadline,
    DeadlineClock,
    DeadlineExpired,
    EventLoopClock,
    engine_deadline,
    engine_timeout_ms,
    run_within,
)
from .diagnostics import (
    MAX_DEBUG_EVENTS,
    DebugEvent,
    DebugEventType,
    DebugOutcome,
    DebugPhase,
    DebugTrace,
    DiagnosticStage,
    SanitizedCause,
)
from .download_claims import LATE_DOWNLOADS_KEY, DownloadClaims, Unclaimed
from .downloads import DOWNLOAD_MAX_BYTES, DownloadedFile, DownloadFailure
from .driver import (
    LOADING_KEY,
    PAGE_ORIGIN,
    RELEASE_WATCH_SECONDS,
    DownloadWait,
    DriverBox,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementInspection,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverFailureError,
    DriverMedia,
    DriverMediaBody,
    DriverPageOpened,
    DriverPoint,
    DriverScroll,
    DriverShownDocument,
    DriverTab,
    ElementInspectionKind,
    ElementWaitState,
    HistoryDirection,
    LoadState,
    ScrollDirection,
    SemanticDriver,
    ShownDocumentState,
    VisibleInputMarker,
)
from .handoff import Handoff, HandoffOutcome, HandoffServer, HandoffView
from .journal import (
    MAX_QUERY_RECORDS,
    MAX_SQLITE_INTEGER,
    UNKNOWN_VALUE,
    UNRECOGNIZED_OPERATION,
    BrokerEvent,
    BrokerPhase,
    BrowserEvent,
    BrowserPhase,
    CaptureEvent,
    CapturePhase,
    DriverFailureEvent,
    EventContext,
    EventOutcome,
    EventScope,
    HandoffEvent,
    HandoffPhase,
    JournalError,
    JournalEvent,
    JournalQuery,
    JournalValidationError,
    LaunchEvent,
    MachineIdentityEvent,
    OperationalJournal,
    OwnershipEvent,
    OwnershipKind,
    PageLoadEvent,
    QueryPage,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RequestUsage,
    StateValue,
    UsageCount,
    WarningEvent,
    WarningKind,
    project_record,
    project_report,
    project_usage_report,
)
from .launch_failures import LaunchFailure, classify_launch_failure
from .look import look_at
from .look_image import (
    MEASURE_MIN_SIDE,
    Change,
    LookImage,
    LooseMatch,
    Match,
    PixelBox,
)
from .machine_setup import MachineSetup, MachineSetupError, setup_text
from .modals import (
    Modal,
    ModalCheck,
    ModalGuard,
    describe_dismissed,
    describe_modal,
)
from .observation import (
    BROWSER_PAGE_DETAIL,
    PAGE_NOT_OBSERVABLE_DETAIL,
    ObservationEngine,
    ObservationEngineError,
    ObservationErrorCode,
    ObservationLookupKind,
    PreparedFind,
    PreparedSnapshot,
)
from .output_bounds import (
    DEFAULT_CONTENT_BYTES,
    DEFAULT_LIST_ITEMS,
    HARD_OUTPUT_BYTES,
    bound_items,
    bound_text,
    normalize_rendered_text,
    render_page_text,
)
from .page_classifier import (
    LOOPBACK_SITE,
    PRIVATE_SITE,
    ChallengeOutcome,
    registrable_site,
)
from .page_data import (
    DataLookupError,
    embedded_sources,
    meta_sources,
    render_data,
    response_sources,
    safe_url,
)
from .page_loads import PageLoadRecorder
from .page_media import MEDIA_FETCHED_SCHEMES, is_storable, media_file
from .protocol import (
    BROKER_PROTOCOL_RANGE,
    MAX_FRAME_BYTES,
    Acceptance,
    ConnectionRole,
    FrameDecoder,
    Handshake,
    ProtocolError,
    ProtocolVersion,
    ProtocolViolation,
    Request,
    TerminalResult,
    encode_frame,
    ensure_operation_available,
    negotiate_handshake,
)
from .protocol.clock import CLOCK_ROLE_REFUSED_DETAIL, parse_clock_request
from .protocol.errors import (
    AUTHENTICATION_FAILED,
    BROWSER_CANNOT_START,
    BROWSER_CRASHED,
    BROWSER_PAGE,
    BROWSER_STATE_CHANGED,
    BROWSER_UNAVAILABLE,
    COVERED_BY_MODAL,
    IDENTITY_INCOMPATIBLE,
    INVALID_HANDSHAKE,
    INVALID_TARGET,
    JOURNAL_FAILED,
    NOT_FOUND,
    NOT_RUNNING,
    OBSERVATION_FAILED,
    OUTPUT_TOO_LARGE,
    QUEUE_TIMEOUT,
    SENSITIVE_INPUT,
    STALE_REF,
    TAB_HANDED_OVER,
    UNKNOWN_OUTCOME,
    UNSUPPORTED_OPERATION,
    WAIT_TIMEOUT,
)
from .protocol.framing import FrameTooLargeError
from .protocol.harness import (
    HARNESS_ROLE_REFUSED_DETAIL,
    HarnessOperation,
    parse_harness_request,
)
from .protocol.requests import INVALID_REQUEST
from .protocol.warning_codes import (
    BROWSER_RESTARTED,
    HANDOFF_VIEW_FELL_BACK,
    MACHINE_IDENTITY_CHANGED,
    MACHINE_IDENTITY_SET_UP,
    POPUP_CLOSED_TAB_LIMIT,
    SECURITY_UPDATE_PENDING,
    TABS_RECLAIMED,
)
from .read_refs import main_text_arrived, read_text, shown_page_text
from .reference import (
    bounded_output_recovery,
    command_invocation,
    dismissed_holder_notice,
    modal_notice,
    no_matches_notice,
    tab_invocation,
    unanswered_dialog_notice,
)
from .registry import (
    BROWSER_IDLE_STOP_SECONDS,
    CHALLENGE_WAIT_SECONDS,
    CHANGE_REPORT_LIMITS,
    COMMON_ARGUMENTS,
    DOWNLOAD_START_WAIT_MS,
    HANDOFF_OPERATION,
    HANDOFF_PERSON_ACTIVE_SECONDS,
    LATE_DOWNLOAD_FINISH_MS,
    POINTER_COORDINATE_LIMIT,
    SEARCH_ENGINES,
    SESSION_FORGET_SECONDS,
    SESSION_TABS_RECLAIM_SECONDS,
    TAKE_BACK_OPERATION,
    AfterHandoff,
    ArgumentType,
    Audience,
    Command,
    CommandKind,
    CommonOption,
    Gate,
    InputLane,
    OutputBound,
    PlainResult,
    SearchEngine,
    command_for_operation,
)
from .security_hold import SecurityHold, SecurityStanding
from .session import SessionIdentity, session_identity
from .session_activity import SessionActivity
from .shown_documents import (
    DOCUMENT_KIND,
    VIEWER_DETAIL,
    document_file,
    shown_file_entry,
    unsaved_document,
)
from .site_pacing import (
    SiteBlocked,
    SiteBreaker,
    SitePacer,
    format_reopen_time,
    opens_breaker,
)
from .supervision import SupervisionPolicy
from .tab_state import TabCloseResult, TabLoad, TabState, WorkspaceTabKey
from .tailnet_view import TailnetNotSetUp, ViewFallback
from .told_apart import tell_apart
from .uploads import UploadFile, decode_upload, is_within
from .usage import NO_CLIENT_USAGE, ClientUsage, CommandStep, UsageTracker
from .web_addresses import UnsafeUrl, canonical_url
from .web_reader import WebReader

_READ_CHUNK_BYTES = 64 * 1024


def _betake_version() -> str:
    try:
        return importlib.metadata.version("betake")
    except importlib.metadata.PackageNotFoundError:
        return UNKNOWN_VALUE


_MAX_WORKSPACE_TABS = 8
_TAB_LOAD_BY_OPERATION = {
    "page.open": TabLoad.BLANK,
    "tab.select": TabLoad.DEFERRED,
    "tab.close": TabLoad.DEFERRED,
}
LOOK_SUFFIX = ".png"
LOOK_FRAME_LIMIT = 64
MATCH_LIMIT = 3
LOOK_HISTORY_LIMIT = 6
_EDGE_TOLERANCE = 1.0
_SCROLL_TOLERANCE = 1.0
_CLICK_WATCH_PX = 24.0
_SETTLE_POLL_SECONDS = 0.1
_VIEWPORT_WATCH = DriverBox(0, 0, POINTER_COORDINATE_LIMIT, POINTER_COORDINATE_LIMIT)
_HELD_BUTTON_DETAIL = (
    "the mouse button is still down from drag --hold; move on with drag --to X,Y "
    "or --by DX,DY, or let go with drag --release"
)
_PAGE_LOOK = ""
_DIALOG_OPERATIONS = frozenset({"dialog.accept", "dialog.dismiss"})
_GESTURE_OPERATIONS = frozenset({"page.drag", "page.scroll"})
_VALUE_REPORTING_OPERATIONS = frozenset({"page.type", "page.fill"})
_QUEUE_TIMEOUT_DETAIL = "request waited past the queue deadline without starting"
_EXECUTION_TIMEOUT_DETAIL = "request exceeded its execution timeout"
_MODAL_EXPLANATION_MS = 1_500
_PAGE_LEFT_KEYS: Final = frozenset({"navigated", "dialog", LOADING_KEY})
_HANDOFF_OPERATIONS: Final = frozenset({HANDOFF_OPERATION, TAKE_BACK_OPERATION})
_VIEW_UNAVAILABLE: Final = "the live view is unavailable"
_HANDOFF_LINK_NEXT: Final = (
    "put the link in your reply with what the person must do there, then end "
    "your turn and wait for their reply in chat; take the tab back only after "
    "they reply"
)
_HANDOFF_UNAVAILABLE_NEXT: Final = (
    "tell the person in your reply why the view cannot open and what to do "
    "about it, then end your turn and wait for their reply in chat; once they "
    "say it is fixed, run handoff again for the link"
)
_VIEW_FALLBACK_CAUSES: Final[dict[str, str]] = {
    ViewFallback.NO_CANDIDATES: "the person's browser blocks WebRTC",
    ViewFallback.ICE_TIMEOUT: (
        "the person's browser could not connect over WebRTC in time, as when "
        "a browser setting, extension, firewall or VPN blocks it"
    ),
    ViewFallback.NO_H264: "betake's browser could not encode H.264 for it",
}
_HANDED_BACK_TAB_DETAIL = (
    f"the tab changed during its handoff; run {command_invocation('page.read')} "
    "on it first, or act on a ref from that tab's latest read, find, or look"
)
_PAGE_CHANGED_DURING_OBSERVATION_DETAIL = (
    "the page changed while it was observed; re-observe before acting"
)
_BROWSER_TRANSITION_CONFLICT_DETAIL = (
    "browser lifecycle transition conflicts with its current state"
)
_FRAME_OUTPUT_TOO_LARGE_DETAIL = (
    f"result exceeds the {MAX_FRAME_BYTES // (1024 * 1024)} MiB protocol frame "
    "limit; narrow the request"
)
_UNEXPECTED_REQUEST_FAILURE_DETAIL = "request failed unexpectedly"
_BROWSER_STOPPED_DETAIL = "the browser is stopped; retry the request"
_JOURNAL_FAILED_DETAIL = (
    "the operational journal failed; repair storage and restart the broker"
)
_LOG_LIST_DEFAULT_RECORDS = 100
_MILLISECONDS_PER_DAY = 86_400_000
_LOG_EXPORT_DEFAULT_BYTES = 16_384
_LOG_EXPORT_FULL_BYTES = HARD_OUTPUT_BYTES
_JOURNAL_FAILURE_ALLOWED = frozenset({"logs.list", "logs.export"})
_LIFECYCLE_CONFLICT_RETRY_SECONDS = 0.05
_ScopedResult = TypeVar("_ScopedResult")


class _ProbeOutcome(StrEnum):
    HEALTHY = "healthy"
    DEAD = "dead"
    UNRESPONSIVE = "unresponsive"


class BrowserState(StrEnum):
    STOPPED = "stopped"
    STARTING = "starting"
    RUNNING = "running"
    RECOVERING = "recovering"
    FAILED = "failed"


LINUX_PEER_CREDENTIALS: Final = struct.Struct("iII")


def _peer_effective_uid(connection: socket.socket) -> int:
    if sys.platform.startswith("linux"):
        credentials = connection.getsockopt(
            socket.SOL_SOCKET, socket.SO_PEERCRED, LINUX_PEER_CREDENTIALS.size
        )
        return LINUX_PEER_CREDENTIALS.unpack(credentials)[1]
    libc = ctypes.CDLL(None, use_errno=True)
    getpeereid = libc.getpeereid
    getpeereid.argtypes = [
        ctypes.c_int,
        ctypes.POINTER(ctypes.c_uint),
        ctypes.POINTER(ctypes.c_uint),
    ]
    getpeereid.restype = ctypes.c_int
    uid = ctypes.c_uint()
    gid = ctypes.c_uint()
    if getpeereid(connection.fileno(), ctypes.byref(uid), ctypes.byref(gid)) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
    return uid.value


class _PeerClosedConnection(Exception):
    pass


class _AutomaticRecoveryOperationError(ProtocolError):
    pass


class _VisibleInputState:
    def __init__(self) -> None:
        self.started = False

    def mark_started(self) -> None:
        self.started = True


def _box_list(box: PixelBox) -> list[int]:
    return [box.x, box.y, box.width, box.height]


def _match_fields(match: Match | LooseMatch) -> dict[str, object]:
    fields: dict[str, object] = {
        "box": _box_list(match.box),
        "score": round(match.score, 2),
    }
    if isinstance(match, LooseMatch):
        fields |= {
            "standout": round(match.standout, 1),
            "turned": round(match.degrees),
            "scale": round(match.scale, 2),
        }
    return fields


def _change_fields(change: Change, page_pixels_per_pixel: float) -> dict[str, object]:
    return {
        "moved": [
            round(change.dx / page_pixels_per_pixel, 1),
            round(change.dy / page_pixels_per_pixel, 1),
        ],
        "move_score": round(change.shift_score, 2),
        "turned": round(change.degrees, 1),
        "turn_score": round(change.turn_score, 2),
    }


@dataclass(frozen=True)
class _UncheckedHold:
    refs: tuple[str, ...]
    look: _LookFrame | None


@dataclass(frozen=True)
class _LookFrame:
    target: object | None
    origin: DriverPoint
    scale: float
    scroll: DriverPoint
    width: int
    height: int
    scrolled: bool = False
    base: _LookFrame | None = None
    png: bytes = dataclasses.field(default=b"", repr=False, compare=False)


def _region_box(
    base: _LookFrame, origin: DriverPoint, scale: float, width: int, height: int
) -> list[int]:
    return [
        round((origin.x - base.origin.x) / base.scale),
        round((origin.y - base.origin.y) / base.scale),
        round(width * scale / base.scale),
        round(height * scale / base.scale),
    ]


def _latest_image(frame: _LookFrame) -> str:
    image = f"the latest look image, {frame.width}x{frame.height}"
    if frame.base is None:
        return image
    x, y, width, height = _region_box(
        frame.base, frame.origin, frame.scale, frame.width, frame.height
    )
    return (
        f"{image}, which shows region {x},{y},{width},{height} of the plain look; "
        "use that image's pixels, or look without --region for plain-look pixels"
    )


@dataclass(frozen=True)
class _DrivenInput:
    frame: _LookFrame | None = None
    start: DriverPoint | None = None
    scroll: DriverScroll | None = None
    watched: DriverBox | None = None
    pixels: bytes | None = None
    nudged: bool = False
    travel: DriverPoint | None = None
    replacement: object | None = None


def _page_offset(scale: float, value: object) -> tuple[DriverPoint, bool]:
    x, y = cast("list[int]", value)
    whole = [
        math.copysign(max(round(abs(step * scale)), 1), step) if step else 0.0
        for step in (x, y)
    ]
    return DriverPoint(whole[0], whole[1]), any(
        step and abs(step * scale) < 1.0 for step in (x, y)
    )


def _whole(point: DriverPoint) -> DriverPoint:
    return DriverPoint(round(point.x), round(point.y))


@dataclass(eq=False)
class _HandedOver:
    handoff: Handoff
    ends_at: datetime
    returned: asyncio.Future[None]
    context: EventContext | None
    told_fallback: str | None = None


@dataclass(frozen=True)
class _EndedHandoff:
    outcome: HandoffOutcome
    view_fallback: str | None = None


def view_fallback_detail(view_fallback: str, *, link_open: bool) -> str:
    cause = _VIEW_FALLBACK_CAUSES.get(
        view_fallback, _VIEW_FALLBACK_CAUSES[ViewFallback.NO_CANDIDATES]
    )
    fell_back = f"the view fell back to frames over its WebSocket because {cause}"
    if view_fallback == ViewFallback.NO_H264:
        return f"{fell_back}; nothing in the person's browser needs to change"
    when = (
        "once they reload the link"
        if link_open
        else "the next time they open a handoff link"
    )
    return (
        f"{fell_back}; tell them that allowing WebRTC in that browser, in its "
        f"settings or an extension that blocks it, makes the view sharper and "
        f"quicker {when}"
    )


def _view_fallback_fields(
    view_fallback: str | None, *, link_open: bool
) -> dict[str, object]:
    if view_fallback is None:
        return {}
    return {
        "view_fallback": view_fallback,
        "view_fallback_detail": view_fallback_detail(
            view_fallback, link_open=link_open
        ),
    }


class _VisibleInputCall(TypedDict):
    target: object
    mark_visible_input: VisibleInputMarker


def _handoff_site(url: str) -> str:
    site = registrable_site(url)
    if site is None or site in {LOOPBACK_SITE, PRIVATE_SITE}:
        return urlsplit(url).hostname or "a blank page"
    return site


class _SessionTurn:
    def __init__(self, lock: asyncio.Lock) -> None:
        self._lock = lock
        self._held = True

    def release(self) -> None:
        if self._held:
            self._held = False
            self._lock.release()


@dataclass
class _RequestProgress:
    session_turn: _SessionTurn | None = None
    browser_generation: int | None = None
    dialogs_dismissed: tuple[Mapping[str, object], ...] = ()
    page_seen: WorkspaceTabKey | None = None
    download_windows: contextlib.ExitStack = dataclasses.field(
        default_factory=contextlib.ExitStack
    )


@dataclass
class _JournalRequest:
    context: EventContext
    operation: str
    accepted_at: float
    journaled: bool
    execution_started_at: float | None = None
    queue_duration_us: int | None = None
    command: Command | None = None
    arguments: Mapping[str, object] = dataclasses.field(default_factory=dict)
    client: ClientUsage = NO_CLIENT_USAGE
    next_ref: int | None = None


@dataclass
class _DebugCollector:
    trace_id: uuid.UUID
    events: list[DebugEvent]
    truncated: bool = False

    def append(self, event: DebugEvent) -> None:
        if len(self.events) == MAX_DEBUG_EVENTS:
            self.truncated = True
            return
        self.events.append(event)

    def trace(self) -> DebugTrace:
        return DebugTrace(str(self.trace_id), tuple(self.events), self.truncated)


@dataclass(frozen=True)
class _WorkspaceActionTarget:
    key: WorkspaceTabKey
    tab: DriverTab


def _action_may_have_started(
    command: Command, visible_input: _VisibleInputState
) -> bool:
    return command.kind is CommandKind.ACTION and (
        command.input_lane is not InputLane.REQUIRED or visible_input.started
    )


def _duration_us(started: float, finished: float) -> int:
    return max(0, int((finished - started) * 1_000_000))


@dataclass(frozen=True)
class _RequestExecution:
    protocol_minor: int
    queue_deadline: Deadline | None
    session_turn: _SessionTurn | None
    journal_request: _JournalRequest | None


@dataclass(frozen=True)
class _TerminalRequest:
    terminal: TerminalResult
    journal_request: _JournalRequest | None


_RequestStart = _RequestExecution | _TerminalRequest


_SecurityWarningKey = tuple[str | None, str, frozenset[str]]
_SecurityWarningToken = tuple[int, _SecurityWarningKey]


@dataclass(frozen=True)
class _EncodedTerminal:
    terminal: TerminalResult
    frame: bytes
    debug: DebugTrace | None = None
    eligible_for_security_warning: bool = False


@dataclass(frozen=True)
class _DebugTerminalEncoding:
    terminal: TerminalResult
    debug: DebugTrace
    output_too_large: bool = False


class _AsyncMessageReader:
    def __init__(self, reader: asyncio.StreamReader) -> None:
        self._reader = reader
        self._decoder = FrameDecoder()
        self._messages: deque[dict[str, object]] = deque()

    async def receive(self) -> dict[str, object]:
        while not self._messages:
            data = await self._reader.read(_READ_CHUNK_BYTES)
            if not data:
                raise _PeerClosedConnection
            self._messages.extend(self._decoder.feed(data))
        return self._messages.popleft()


async def _send_message(
    writer: asyncio.StreamWriter, message: Mapping[str, object]
) -> None:
    writer.write(encode_frame(message))
    await writer.drain()


class Broker:
    def __init__(
        self,
        socket_path: Path,
        *,
        driver: SemanticDriver,
        observations: ObservationEngine | None = None,
        prepare_launch: Callable[[], None] | None = None,
        peer_uid: Callable[[socket.socket], int] = _peer_effective_uid,
        effective_uid: int | None = None,
        clock: DeadlineClock | None = None,
        wall_clock: Callable[[], datetime] | None = None,
        before_tab_ownership_assignment: (
            Callable[[str, str], Awaitable[None]] | None
        ) = None,
        journal_factory: Callable[[], OperationalJournal] | None = None,
        capture_dir: Path | None = None,
        look_dir: Path | None = None,
        download_dir: Path | None = None,
        supervision: SupervisionPolicy | None = None,
        handoff_view: HandoffView | None = None,
        serve_view_on_loopback: bool = False,
        account_sites: Iterable[str] = (),
        challenge_wait_seconds: float = CHALLENGE_WAIT_SECONDS,
        person_active_seconds: float = HANDOFF_PERSON_ACTIVE_SECONDS,
        search_engines: Sequence[SearchEngine] = SEARCH_ENGINES,
        protected_paths: Iterable[Path] = (),
        security_hold: SecurityHold | None = None,
        machine_setup: MachineSetup | None = None,
        clock_control: ControllableClock | None = None,
        harness_control: bool = False,
    ) -> None:
        if clock_control is not None and (clock is not None or wall_clock is not None):
            raise ValueError("a controlled broker reads only its controllable clock")
        self.socket_path = Path(socket_path)
        self.socket_failure: OSError | None = None
        self._clock_control = clock_control
        self._harness_control = harness_control
        if clock_control is not None:
            clock, wall_clock = clock_control, clock_control.now
        self._security_hold = security_hold
        self._machine_setup = machine_setup
        self._machine_notices: list[dict[str, object]] = []
        self._machine_failure: ProtocolError | None = None
        self._security_warned: dict[str, set[_SecurityWarningKey]] = {}
        self._security_in_flight: dict[str, set[_SecurityWarningToken]] = {}
        self._security_warning_epoch = 0
        self._security_standing_active = False
        self._sessions: dict[str, SessionIdentity] = {}
        self._prepare_launch = prepare_launch
        self._driver = driver
        self._peer_uid = peer_uid
        self._effective_uid = os.geteuid() if effective_uid is None else effective_uid
        self._clock = EventLoopClock() if clock is None else clock
        self._wall_clock = (
            (lambda: datetime.now(UTC)) if wall_clock is None else wall_clock
        )
        self._server: asyncio.Server | None = None
        self._socket_identity: tuple[int, int] | None = None
        self._instance_uuid = uuid.uuid4()
        self._instance_id = str(self._instance_uuid)
        self._journal_factory = journal_factory
        self._capture_dir = (
            Path(capture_dir)
            if capture_dir is not None
            else self.socket_path.parent / "capture"
        )
        self._capture_store: CaptureStore | None = None
        self._look_dir = (
            Path(look_dir)
            if look_dir is not None
            else self.socket_path.parent / "looks"
        )
        self._look_store: CaptureStore | None = None
        self._download_dir = (
            Path(download_dir)
            if download_dir is not None
            else self.socket_path.parent / "downloads"
        )
        self._download_store: CaptureStore | None = None
        self._protected_paths = (
            self._capture_dir,
            self._look_dir,
            self._download_dir,
            *map(Path, protected_paths),
        )
        self._look_frames: dict[tuple[str, str], dict[str, _LookFrame]] = {}
        self._look_history: dict[tuple[str, str], list[_LookFrame]] = {}
        self._unchecked_holds: dict[tuple[str, str], _UncheckedHold] = {}
        self._capture_retention_task: asyncio.Task[None] | None = None
        self._capture_retention_changed = asyncio.Event()
        self._capture_operation: str | None = None
        self._capture_deadline: float | None = None
        self._journal: OperationalJournal | None = None
        self._journal_failed = False
        self._journal_failure_task: asyncio.Task[None] | None = None
        self._closing = False
        self._request_statuses: dict[tuple[str, str], str] = {}
        self._requests: dict[tuple[str, str], asyncio.Task[_EncodedTerminal]] = {}
        self._request_journals: dict[tuple[str, str], _JournalRequest] = {}
        self._debug_collectors: dict[uuid.UUID, _DebugCollector] = {}
        self._observations = (
            ObservationEngine(driver) if observations is None else observations
        )
        self._tabs = TabState(
            driver,
            workspace_limit=_MAX_WORKSPACE_TABS,
            on_tab_invalidated=self._observations.invalidate_tab,
            on_tab_opened=self._record_lazy_tab_opened,
            before_ownership_assignment=before_tab_ownership_assignment,
            restore_navigation=self._restore_tab_navigation,
            confirm_page_close=self._page_close_is_confirmed,
        )
        self._modals = ModalGuard(driver, self._observations, self._clock)
        self._action_changes = ActionChangeReporter(
            driver,
            self._observations,
            self._tabs,
            modals=self._modals,
            clock=self._clock,
        )
        self._dialog_baselines: dict[tuple[str, str], ActionBaseline] = {}
        self._workspace_warnings: dict[str, deque[dict[str, object]]] = {}
        self._restart_pending = False
        self._workspace_command_locks: dict[str, asyncio.Lock] = {}
        self._browser_lifecycle_lock = asyncio.Lock()
        self._browser_requests_idle = asyncio.Event()
        self._browser_requests_idle.set()
        self._active_browser_requests = 0
        self._page_close_tasks: set[asyncio.Task[TabCloseResult | None]] = set()
        self._page_close_failures: list[BaseException] = []
        self._page_close_drain: asyncio.Task[BaseException | None] | None = None
        self._browser_generation = 0
        self._browser_state = BrowserState.STOPPED
        self._supervision = SupervisionPolicy() if supervision is None else supervision
        self._desired_running = False
        self._last_session_activity = 0.0
        self._session_activity = SessionActivity(self._clock.time)
        self._session_wake = asyncio.Event()
        self._session_reaper_task: asyncio.Task[None] | None = None
        self._on_demand_start: asyncio.Task[None] | None = None
        self._driver_possibly_open = False
        self._failure_streak = 0
        self._launch_failure: LaunchFailure | None = None
        self._running_since: float | None = None
        self._next_restart_at = 0.0
        self._restart_attempt_done = asyncio.Event()
        self._supervisor_task: asyncio.Task[None] | None = None
        self._supervisor_wake = asyncio.Event()
        self._probe_task: asyncio.Task[bool] | None = None
        self._handed_back_tabs: set[WorkspaceTabKey] = set()
        self._usage = UsageTracker(_betake_version())
        self._handoffs: dict[WorkspaceTabKey, _HandedOver] = {}
        self._ended_handoffs: dict[WorkspaceTabKey, _EndedHandoff] = {}
        self._person_active_seconds = person_active_seconds
        self._handoff_server: HandoffView = (
            handoff_view
            if handoff_view is not None
            else HandoffServer(driver)
            if serve_view_on_loopback
            else TailnetNotSetUp()
        )
        self._page_loads = PageLoadRecorder(
            driver, self._tabs.owner, self._record_page_load, clock=self._clock
        )
        self._pacing = SitePacer(
            self._clock,
            self._wall_clock,
            account_sites=account_sites,
            on_breaker=self._persist_breaker,
            on_wait=self._persist_pacing_wait,
        )
        self._challenges = ChallengeHandler(
            driver, self._clock, wait_seconds=challenge_wait_seconds
        )
        self._claims = DownloadClaims(
            driver, self._tabs.owner_of, self._collect_late_downloads
        )
        self._late_download_tasks: set[asyncio.Task[None]] = set()
        self._reader = WebReader(
            driver,
            self._tabs,
            self._clock,
            self._pacing,
            search_engines,
            self._paced_navigation,
            self._clear_challenge,
            self._store_download,
            self._claims,
        )
        self._driver.set_page_opened_handler(self._page_opened)
        self._driver.set_document_changed_handler(self._document_changed)
        self._driver.set_navigation_handler(self._tabs.navigated)
        self._driver.set_page_closed_handler(self._page_closed)
        self._driver.set_download_started_handler(self._claims.started)

    def _document_changed(self, tab_id: str) -> None:
        self._observations.invalidate_tab_id(tab_id)
        self._forget_look_frames(lambda key: key[1] == tab_id)
        self._modals.forget_tab(tab_id)

    def _forget_look_frames(self, matches: Callable[[tuple[str, str]], bool]) -> None:
        for key in [key for key in self._look_frames if matches(key)]:
            del self._look_frames[key]
        for key in [key for key in self._look_history if matches(key)]:
            del self._look_history[key]
        for key in [key for key in self._unchecked_holds if matches(key)]:
            del self._unchecked_holds[key]

    def _page_closed(self, tab_id: str) -> None:
        self._page_loads.forget_site(tab_id)
        self._end_handoffs(lambda key: key.tab_id == tab_id)
        if (
            self._closing
            or self._browser_state
            not in {
                BrowserState.STARTING,
                BrowserState.RUNNING,
                BrowserState.RECOVERING,
            }
            or self._tabs.page_close_is_expected(tab_id)
        ):
            return
        task = self._tabs.begin_external_page_closed(tab_id)
        if task is None:
            return
        self._observations.invalidate_tab_id(tab_id)
        self._forget_look_frames(lambda key: key[1] == tab_id)
        self._modals.forget_tab(tab_id)
        self._forget_dialog_baselines(lambda key: key[1] == tab_id)
        self._page_close_tasks.add(task)
        task.add_done_callback(self._page_close_task_done)

    def _page_close_task_done(self, task: asyncio.Task[TabCloseResult | None]) -> None:
        if task not in self._page_close_tasks:
            return
        self._page_close_tasks.discard(task)
        try:
            closed = task.result()
        except asyncio.CancelledError:
            return
        except BaseException as error:  # noqa: BLE001
            self._page_close_failures.append(error)
            return
        if closed is None:
            return
        self._record_tab_close_transitions(None, closed)
        if closed.replacement_error is not None:
            self._page_close_failures.append(closed.replacement_error)

    async def _page_close_is_confirmed(self) -> bool:
        if self._browser_state is not BrowserState.RUNNING:
            return self._browser_state in {
                BrowserState.STARTING,
                BrowserState.RECOVERING,
            }
        generation = self._browser_generation
        if await self._browser_is_healthy():
            return True
        self._mark_browser_unhealthy(None, BROWSER_CRASHED, generation)
        return False

    async def _discard_tabs_for_restart(self) -> None:
        await self._tabs.suspend()
        self._restart_pending = True

    async def _announce_restart(self) -> None:
        if not self._restart_pending:
            return
        restarted_at = self._wall_clock().astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
        for workspace_id, tab_ids in (await self._tabs.remembered()).items():
            queue = self._workspace_warnings.setdefault(workspace_id, deque())
            for earlier in tuple(queue):
                if earlier.get("code") in {BROWSER_RESTARTED, TABS_RECLAIMED}:
                    queue.remove(earlier)
            queue.append(
                {
                    "code": BROWSER_RESTARTED,
                    "detail": (
                        f"the browser restarted at {restarted_at}; this session's "
                        "earlier refs are gone; its tabs reopen at their last URL "
                        f"when used: {', '.join(tab_ids)}"
                    ),
                    "restarted_at": restarted_at,
                    "tab_ids": list(tab_ids),
                }
            )
        self._restart_pending = False

    async def _restore_tab_navigation(
        self, workspace_id: str, tab: DriverTab, url: str
    ) -> DriverTab:
        async with self._paced_navigation(url):
            navigated = await self._driver.navigate(
                tab.tab_id, url, wait_until=LoadState.DOM_CONTENT_LOADED
            )
        cleared, unresolved = await self._clear_challenge(navigated)
        await self._tabs.record_navigation(workspace_id, cleared)
        if unresolved is not None:
            raise unresolved
        return cleared

    def _require_idle_lifecycle(self) -> None:
        if self._browser_lifecycle_lock.locked():
            raise ProtocolError(
                BROWSER_STATE_CHANGED, _BROWSER_TRANSITION_CONFLICT_DETAIL
            )

    async def _transition_browser(
        self,
        *,
        allowed_states: frozenset[BrowserState],
        transition_state: BrowserState,
        completed_state: BrowserState,
        body: Callable[[], Awaitable[None]],
        event_context: EventContext | None,
        starting_phase: BrowserPhase,
        completed_phase: BrowserPhase,
        failure_from: StateValue,
        stopped_error: ProtocolError | None = None,
    ) -> None:
        self._require_idle_lifecycle()
        if self._browser_state not in allowed_states:
            if (
                stopped_error is not None
                and self._browser_state is BrowserState.STOPPED
            ):
                raise stopped_error
            raise ProtocolError(
                BROWSER_STATE_CHANGED, _BROWSER_TRANSITION_CONFLICT_DETAIL
            )
        async with self._browser_lifecycle_lock:
            previous_state = StateValue(self._browser_state.value)
            self._browser_generation += 1
            generation = self._browser_generation
            self._browser_state = transition_state
            self._record_browser_transition(
                starting_phase,
                event_context,
                generation=generation,
                previous_state=(
                    previous_state if starting_phase is BrowserPhase.STARTING else None
                ),
            )
            try:
                await body()
            except BaseException as error:
                self._browser_state = BrowserState.FAILED
                self._browser_state_changed()
                error_code = (
                    error.code if isinstance(error, ProtocolError) else BROWSER_CRASHED
                )
                self._record_browser_transition(
                    BrowserPhase.FAILED,
                    event_context,
                    generation=generation,
                    outcome=EventOutcome.FAILED,
                    error_code=error_code,
                    previous_state=failure_from,
                )
                raise
            self._browser_state = completed_state
            if completed_state is BrowserState.RUNNING:
                self._launch_failure = None
                self._machine_failure = None
                self._running_since = self._clock.time()
                self._last_session_activity = self._running_since
            self._record_browser_transition(
                completed_phase,
                event_context,
                generation=generation,
            )
            if completed_state is BrowserState.RUNNING:
                self._record_launch_configuration(event_context, generation)
                self._record_machine_reports(event_context, generation)
            self._browser_state_changed()

    def _record_launch_configuration(
        self, base: EventContext | None, generation: int
    ) -> None:
        try:
            configuration = self._driver.launch_configuration()
            if configuration is None:
                return
            event = LaunchEvent(
                self._event_context(
                    EventScope.system(), base, browser_generation=generation
                ),
                configuration,
            )
        except Exception:  # noqa: BLE001
            return
        self._page_loads.launch_config = configuration.config_id
        self._record_event(event)

    def _record_machine_reports(
        self, base: EventContext | None, generation: int, *, notify: bool = True
    ) -> None:
        if self._machine_setup is None:
            return
        for report in self._machine_setup.take_reports():
            context = self._event_context(
                EventScope.system(), base, browser_generation=generation
            )
            for change in report.changes:
                self._record_event(
                    MachineIdentityEvent(context, change.field, change.old, change.new)
                )
            if notify and report.notice is not None:
                self._machine_notices.append(
                    {
                        "code": MACHINE_IDENTITY_SET_UP
                        if report.set_up
                        else MACHINE_IDENTITY_CHANGED,
                        "detail": report.notice,
                    }
                )

    async def _machine_setup_report(self) -> str:
        setup = self._machine_setup
        if setup is None:
            return "this browser engine presents no measured machine identity"
        stopped = self._browser_state is BrowserState.STOPPED
        try:
            report = await asyncio.to_thread(setup.apply if stopped else setup.pending)
        except MachineSetupError as error:
            raise ProtocolError(IDENTITY_INCOMPATIBLE, str(error)) from error
        if stopped:
            self._record_machine_reports(None, self._browser_generation, notify=False)
        return setup_text(report, applied=stopped)

    def _deliver_machine_notices(self, workspace_id: str | None) -> None:
        if workspace_id is None or not self._machine_notices:
            return
        self._workspace_warnings.setdefault(workspace_id, deque()).extend(
            self._machine_notices
        )
        self._machine_notices.clear()

    @staticmethod
    def _security_warning_key(standing: SecurityStanding) -> _SecurityWarningKey | None:
        if standing.warning_reason is None:
            return None
        return (
            None if standing.newest is None else str(standing.newest),
            standing.warning_reason.value,
            frozenset(standing.exploited),
        )

    def _observe_security_standing(self) -> SecurityStanding | None:
        if self._security_hold is None:
            return None
        standing = self._security_hold.standing(self._wall_clock())
        if standing.warning_reason is None:
            if (
                self._security_standing_active
                or self._security_warned
                or self._security_in_flight
            ):
                self._security_standing_active = False
                self._security_warned.clear()
                self._security_in_flight.clear()
                self._security_warning_epoch += 1
        else:
            self._security_standing_active = True
        return standing

    def _claim_security_warning(
        self, workspace_id: str
    ) -> tuple[_SecurityWarningToken, dict[str, object]] | None:
        standing = self._observe_security_standing()
        if standing is None:
            return None
        key = self._security_warning_key(standing)
        if key is None or key in self._security_warned.get(workspace_id, ()):
            return None
        token = (self._security_warning_epoch, key)
        in_flight = self._security_in_flight.setdefault(workspace_id, set())
        if token in in_flight:
            return None
        in_flight.add(token)
        return token, standing.warning()

    def _release_security_warning(
        self, workspace_id: str, token: _SecurityWarningToken
    ) -> None:
        in_flight = self._security_in_flight.get(workspace_id)
        if in_flight is None:
            return
        in_flight.discard(token)
        if not in_flight:
            del self._security_in_flight[workspace_id]

    def _note_security_warning_delivered(
        self, workspace_id: str, token: _SecurityWarningToken
    ) -> None:
        self._release_security_warning(workspace_id, token)
        epoch, key = token
        standing = self._observe_security_standing()
        if standing is None or epoch != self._security_warning_epoch:
            return
        self._security_warned.setdefault(workspace_id, set()).add(key)

    def _forget_dialog_baselines(
        self, matches: Callable[[tuple[str, str]], bool]
    ) -> None:
        for key in [key for key in self._dialog_baselines if matches(key)]:
            del self._dialog_baselines[key]

    def _clear_browser_tab_state(self) -> None:
        self._end_handoffs()
        self._observations.invalidate_all()
        self._dialog_baselines.clear()
        self._handed_back_tabs.clear()
        self._claims.forget_actions()
        self._page_loads.forget_sites()
        self._page_close_failures.clear()

    def _page_close_drain_done(self, task: asyncio.Task[BaseException | None]) -> None:
        if self._page_close_drain is task:
            self._page_close_drain = None

    def _page_close_drain_task(self) -> asyncio.Task[BaseException | None]:
        task = self._page_close_drain
        if task is None:
            task = asyncio.create_task(self._drain_page_close_tasks_impl())
            self._page_close_drain = task
            task.add_done_callback(self._page_close_drain_done)
        return task

    async def _drain_page_close_tasks(self) -> BaseException | None:
        drain_task = self._page_close_drain_task()
        try:
            return await asyncio.shield(drain_task)
        except asyncio.CancelledError:
            try:
                await asyncio.shield(drain_task)
            finally:
                raise

    async def _drain_page_close_tasks_impl(self) -> BaseException | None:
        failures: list[BaseException] = []
        while self._page_close_tasks:
            tasks = tuple(self._page_close_tasks)
            await asyncio.gather(*tasks, return_exceptions=True)
            for task in tasks:
                self._page_close_task_done(task)
            failures.extend(
                error
                for error in self._page_close_failures
                if not isinstance(error, asyncio.CancelledError)
            )
            self._page_close_failures.clear()
        failures.extend(
            error
            for error in self._page_close_failures
            if not isinstance(error, asyncio.CancelledError)
        )
        self._page_close_failures.clear()
        return failures[0] if failures else None

    async def _cleanup_failed_browser_transition(
        self, *, context_known_open: bool
    ) -> None:
        await self._drain_page_close_tasks()
        self._clear_browser_tab_state()
        try:
            await self._tabs.suspend()
        finally:
            if context_known_open:
                await self._driver.stop()
            self._driver_possibly_open = False

    async def _start_browser(self, event_context: EventContext | None) -> None:
        attempted = False

        async def start() -> None:
            nonlocal attempted
            attempted = True
            self._desired_running = True
            self._failure_streak = 0
            context_known_open = False
            try:
                if self._driver_possibly_open:
                    await self._release_unhealthy_driver()
                await self._prepare_browser_launch()
                await self._driver.start()
                context_known_open = True
                await self._tabs.open()
                page_close_error = await self._drain_page_close_tasks()
                if page_close_error is not None:
                    raise page_close_error
                await self._announce_restart()
            except BaseException:
                await self._cleanup_failed_browser_transition(
                    context_known_open=context_known_open
                )
                raise

        try:
            await self._transition_browser(
                allowed_states=frozenset({BrowserState.STOPPED, BrowserState.FAILED}),
                transition_state=BrowserState.STARTING,
                completed_state=BrowserState.RUNNING,
                body=start,
                event_context=event_context,
                starting_phase=BrowserPhase.STARTING,
                completed_phase=BrowserPhase.STARTED,
                failure_from=StateValue.STARTING,
            )
        except BaseException as error:
            if attempted and self._browser_state is BrowserState.FAILED:
                self._note_launch_failed(error)
                self._note_restart_failed()
            raise

    async def _prepare_browser_launch(self) -> None:
        if self._prepare_launch is not None:
            await asyncio.to_thread(self._prepare_launch)

    async def _release_unhealthy_driver(self) -> None:
        try:
            await self._driver.stop()
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001
            return
        finally:
            self._driver_possibly_open = False

    async def _stop_browser(
        self, event_context: EventContext | None, *, idle: bool = False
    ) -> None:
        attempted = False

        async def stop() -> None:
            nonlocal attempted
            attempted = True
            if not idle:
                self._desired_running = False
                self._failure_streak = 0
            self._end_handoffs()
            await self._settle_handoffs()
            await self._browser_requests_idle.wait()
            page_close_error = await self._drain_page_close_tasks()
            self._clear_browser_tab_state()
            await self._discard_tabs_for_restart()
            await self._driver.stop()
            self._driver_possibly_open = False
            if page_close_error is not None:
                raise page_close_error

        try:
            await self._transition_browser(
                allowed_states=frozenset({BrowserState.RUNNING, BrowserState.FAILED}),
                transition_state=BrowserState.STOPPED,
                completed_state=BrowserState.STOPPED,
                body=stop,
                event_context=event_context,
                starting_phase=BrowserPhase.STOPPING,
                completed_phase=BrowserPhase.STOPPED,
                failure_from=StateValue.STOPPING,
                stopped_error=ProtocolError(NOT_RUNNING, _BROWSER_STOPPED_DETAIL),
            )
        except BaseException:
            if idle and attempted and self._browser_state is BrowserState.FAILED:
                self._note_restart_failed()
            raise

    async def _recover_browser(
        self,
        event_context: EventContext | None = None,
        *,
        propagate_page_close_error: bool = True,
    ) -> None:
        page_close_error: BaseException | None = None
        attempted = False

        async def recover() -> None:
            nonlocal page_close_error, attempted
            attempted = True
            await self._drain_browser_requests()
            page_close_error = await self._drain_page_close_tasks()
            self._clear_browser_tab_state()
            await self._discard_tabs_for_restart()
            context_known_open = False
            try:
                await self._prepare_browser_launch()
                await self._driver.recover()
                context_known_open = True
                await self._tabs.open()
                replacement_error = await self._drain_page_close_tasks()
                if replacement_error is not None:
                    raise replacement_error
                await self._announce_restart()
            except BaseException:
                await self._cleanup_failed_browser_transition(
                    context_known_open=context_known_open
                )
                raise

        try:
            await self._transition_browser(
                allowed_states=frozenset({BrowserState.RUNNING, BrowserState.FAILED}),
                transition_state=BrowserState.RECOVERING,
                completed_state=BrowserState.RUNNING,
                body=recover,
                event_context=event_context,
                starting_phase=BrowserPhase.RECOVERY_STARTED,
                completed_phase=BrowserPhase.RECOVERED,
                failure_from=StateValue.RECOVERING,
            )
        except BaseException as error:
            if attempted and self._browser_state is BrowserState.FAILED:
                self._note_launch_failed(error)
                self._note_restart_failed()
            raise
        if propagate_page_close_error and page_close_error is not None:
            raise page_close_error

    def _browser_state_changed(self) -> None:
        self._restart_attempt_done.set()
        self._supervisor_wake.set()
        self._session_wake.set()

    def _schedule_restart(self) -> None:
        self._next_restart_at = self._clock.time() + self._supervision.restart_delay(
            self._failure_streak
        )
        self._restart_attempt_done = asyncio.Event()
        self._supervisor_wake.set()

    def _note_launch_failed(self, error: BaseException) -> None:
        if not isinstance(error, Exception):
            return
        self._machine_failure = (
            error
            if isinstance(error, ProtocolError)
            and isinstance(error.__cause__, MachineSetupError)
            else None
        )
        previous = self._launch_failure
        self._launch_failure = LaunchFailure(
            cause=classify_launch_failure(error),
            failed_at=self._wall_clock(),
            consecutive_failures=(
                1 if previous is None else previous.consecutive_failures + 1
            ),
        )

    def _note_restart_failed(self) -> None:
        self._failure_streak = max(self._failure_streak + 1, 2)
        self._schedule_restart()

    def _restart_guidance(self) -> str:
        wait = (
            0.0
            if self._browser_state is BrowserState.RECOVERING
            else max(0.0, self._next_restart_at - self._clock.time())
        )
        seconds = self._supervision.retry_hint_seconds(wait)
        return f"the browser is restarting; retry in about {seconds} seconds"

    async def _start_browser_on_demand(self) -> None:
        task = self._on_demand_start
        if task is None or task.done():
            if self._browser_state is not BrowserState.STOPPED:
                return
            task = asyncio.create_task(
                self._run_on_demand_start(), name="browser-on-demand-start"
            )
            task.add_done_callback(self._on_demand_start_done)
            self._on_demand_start = task
        try:
            await asyncio.shield(task)
        except Exception:  # noqa: BLE001
            return

    async def _run_on_demand_start(self) -> None:
        async with self._browser_lifecycle_lock:
            pass
        if (
            self._closing
            or self._journal_failed
            or self._browser_state is not BrowserState.STOPPED
        ):
            return
        await self._start_browser(None)

    def _on_demand_start_done(self, task: asyncio.Task[None]) -> None:
        if not task.cancelled():
            task.exception()

    def _browser_gate_error(self) -> ProtocolError:
        if (
            self._browser_state in {BrowserState.FAILED, BrowserState.RECOVERING}
            and self._desired_running
        ):
            if self._machine_failure is not None:
                return self._machine_failure
            failure = self._launch_failure
            if failure is not None and self._supervision.needs_user(
                failure.consecutive_failures
            ):
                return ProtocolError(
                    BROWSER_CANNOT_START,
                    f"the browser cannot start ({failure.cause}, "
                    f"{failure.consecutive_failures} failed launches); "
                    "the user must fix this computer before browsing works",
                )
            return ProtocolError(BROWSER_UNAVAILABLE, self._restart_guidance())
        return ProtocolError(NOT_RUNNING, _BROWSER_STOPPED_DETAIL)

    async def _drain_browser_requests(self) -> None:
        deadline = Deadline(
            self._clock, max(1, round(self._supervision.drain_timeout * 1000))
        )
        try:
            await deadline.run(self._browser_requests_idle.wait())
        except DeadlineExpired:
            return

    async def _browser_is_healthy(self) -> bool:
        task = self._probe_task
        if task is None or task.done():
            task = asyncio.ensure_future(self._probe_browser())
            self._probe_task = task
        return await asyncio.shield(task)

    async def _probe_browser(self) -> bool:
        policy = self._supervision
        timeout_ms = max(1, round(policy.probe_timeout * 1000))
        for attempt in range(policy.probe_attempts):
            if attempt:
                await self._clock.sleep_until(
                    self._clock.time() + policy.probe_retry_pause
                )
            outcome = await self._probe_once(timeout_ms)
            if outcome is not _ProbeOutcome.UNRESPONSIVE:
                return outcome is _ProbeOutcome.HEALTHY
        return False

    async def _probe_once(self, timeout_ms: int) -> _ProbeOutcome:
        try:
            await Deadline(self._clock, timeout_ms).run(self._driver.check_health())
        except DeadlineExpired:
            return _ProbeOutcome.UNRESPONSIVE
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001
            return _ProbeOutcome.DEAD
        return _ProbeOutcome.HEALTHY

    async def _browser_failure_is_confirmed(self) -> tuple[bool, int]:
        generation = self._browser_generation
        if self._browser_state is not BrowserState.RUNNING:
            return True, generation
        return not await self._browser_is_healthy(), generation

    def _mark_browser_unhealthy(
        self,
        event_context: EventContext | None,
        cause_code: str,
        expected_generation: int,
    ) -> bool:
        if (
            self._closing
            or self._journal_failed
            or self._browser_state is not BrowserState.RUNNING
            or self._browser_generation != expected_generation
            or self._browser_lifecycle_lock.locked()
        ):
            return False
        now = self._clock.time()
        stable = (
            self._running_since is not None
            and now - self._running_since >= self._supervision.stable_after
        )
        self._failure_streak = 1 if stable else self._failure_streak + 1
        self._browser_generation += 1
        self._browser_state = BrowserState.FAILED
        self._end_handoffs()
        self._driver_possibly_open = True
        self._record_browser_transition(
            BrowserPhase.FAILED,
            event_context,
            generation=self._browser_generation,
            outcome=EventOutcome.FAILED,
            error_code=cause_code,
            previous_state=StateValue.RUNNING,
        )
        self._schedule_restart()
        return True

    async def _await_immediate_restart(
        self, event_context: EventContext | None, operation: str
    ) -> None:
        if (
            self._supervisor_task is None
            or not self._desired_running
            or self._browser_state not in {BrowserState.FAILED, BrowserState.RECOVERING}
        ):
            return
        if self._browser_state is BrowserState.RECOVERING:
            await self._restart_attempt_done.wait()
            return
        if self._next_restart_at > self._clock.time():
            return
        await self._attempt_restart(event_context, operation)

    async def _sleep_or_wake(
        self, until: float | None, event: asyncio.Event | None = None
    ) -> bool:
        wake_event = self._supervisor_wake if event is None else event
        wake = asyncio.ensure_future(wake_event.wait())
        waits: set[asyncio.Future[Any]] = {wake}
        timer: asyncio.Future[None] | None = None
        if until is not None:
            timer = asyncio.ensure_future(self._clock.sleep_until(until))
            waits.add(timer)
        try:
            done, _ = await asyncio.wait(waits, return_when=asyncio.FIRST_COMPLETED)
            wake_event.clear()
        finally:
            pending = tuple(task for task in waits if not task.done())
            for task in pending:
                task.cancel()
            await asyncio.gather(*pending, return_exceptions=True)
        return timer is not None and timer in done and wake not in done

    async def _supervise_browser(self) -> None:
        while not self._closing:
            state = self._browser_state
            if (
                state is BrowserState.FAILED
                and self._desired_running
                and not self._journal_failed
            ):
                await self._sleep_or_wake(self._next_restart_at)
                if (
                    not self._closing
                    and self._browser_state is BrowserState.FAILED
                    and self._desired_running
                    and self._clock.time() >= self._next_restart_at
                ):
                    await self._attempt_restart()
            elif state is BrowserState.RUNNING and self._browser_is_idle():
                await self._stop_idle_browser()
            elif state is BrowserState.RUNNING:
                now = self._clock.time()
                wake_at = now + self._supervision.watchdog_interval
                idle_at = self._idle_stop_at()
                if now < idle_at < wake_at:
                    wake_at = idle_at
                timed_out = await self._sleep_or_wake(wake_at)
                if timed_out and not self._closing:
                    if self._browser_is_idle():
                        await self._stop_idle_browser()
                    else:
                        await self._probe_running_browser()
            else:
                await self._sleep_or_wake(None)

    async def _reap_sessions(self) -> None:
        while not self._closing:
            try:
                next_due = await self._reap_idle_sessions()
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001
                next_due = self._clock.time() + SESSION_TABS_RECLAIM_SECONDS
            if self._closing:
                return
            await self._sleep_or_wake(next_due, self._session_wake)

    async def _reap_idle_sessions(self) -> float | None:
        now = self._clock.time()
        loaded = await self._tabs.loaded_workspaces()
        upcoming: list[float] = []
        for session_id in self._session_activity.sessions():
            last = self._session_activity.last(session_id)
            if last is None:
                continue
            forget_at = last + SESSION_FORGET_SECONDS
            reclaim_at = last + SESSION_TABS_RECLAIM_SECONDS
            if now >= forget_at:
                if self._session_in_flight(session_id):
                    upcoming.append(now + SESSION_FORGET_SECONDS)
                else:
                    await self._forget_session(session_id, session_id in loaded)
                continue
            upcoming.append(forget_at)
            if session_id not in loaded:
                continue
            if now < reclaim_at:
                upcoming.append(reclaim_at)
            elif self._session_in_flight(session_id):
                upcoming.append(now + SESSION_TABS_RECLAIM_SECONDS)
            else:
                await self._reclaim_session(session_id)
        return min(upcoming, default=None)

    def _session_in_flight(self, session_id: str) -> bool:
        return (
            self._session_activity.busy(session_id)
            or self._workspace_command_lock(session_id).locked()
            or any(key.workspace_id == session_id for key in self._handoffs)
        )

    def _session_is_idle_for(self, session_id: str, seconds: float) -> bool:
        last = self._session_activity.last(session_id)
        return (
            last is not None
            and self._clock.time() >= last + seconds
            and not self._session_in_flight(session_id)
        )

    def _tabs_can_be_closed(self) -> bool:
        return (
            not self._closing
            and self._browser_state is BrowserState.RUNNING
            and not self._browser_lifecycle_lock.locked()
        )

    @asynccontextmanager
    async def _tab_reclamation_turn(self, session_id: str) -> AsyncIterator[None]:
        lock = self._workspace_command_lock(session_id)
        await lock.acquire()
        self._active_browser_requests += 1
        self._browser_requests_idle.clear()
        try:
            yield
        finally:
            self._active_browser_requests -= 1
            if self._active_browser_requests == 0:
                self._browser_requests_idle.set()
            lock.release()

    async def _reclaim_session(self, session_id: str) -> None:
        if not self._tabs_can_be_closed() or not self._session_is_idle_for(
            session_id, SESSION_TABS_RECLAIM_SECONDS
        ):
            return
        generation = self._browser_generation
        async with self._tab_reclamation_turn(session_id):
            try:
                reclaimed = await self._tabs.reclaim(session_id)
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001
                self._mark_browser_unhealthy(None, BROWSER_CRASHED, generation)
                return
            if reclaimed:
                await self._announce_reclaim(session_id)

    async def _announce_reclaim(self, session_id: str) -> None:
        tab_ids = await self._tabs.workspace_tab_ids(session_id)
        queue = self._workspace_warnings.setdefault(session_id, deque())
        if any(
            warning.get("code") in {BROWSER_RESTARTED, TABS_RECLAIMED}
            for warning in queue
        ):
            return
        reclaimed_at = self._wall_clock().astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
        queue.append(
            {
                "code": TABS_RECLAIMED,
                "detail": (
                    f"this session was idle and its tabs were closed at {reclaimed_at} "
                    "to free browser memory; its earlier refs are gone; its tabs "
                    f"reopen at their last URL when used: {', '.join(tab_ids)}"
                ),
                "reclaimed_at": reclaimed_at,
                "tab_ids": list(tab_ids),
            }
        )

    async def _forget_session(self, session_id: str, has_loaded_tabs: bool) -> None:
        if has_loaded_tabs and not self._tabs_can_be_closed():
            return
        if not self._session_is_idle_for(session_id, SESSION_FORGET_SECONDS):
            return
        generation = self._browser_generation
        async with self._tab_reclamation_turn(session_id):
            try:
                await self._tabs.forget(session_id)
            except asyncio.CancelledError:
                raise
            except Exception:  # noqa: BLE001
                self._mark_browser_unhealthy(None, BROWSER_CRASHED, generation)
                return
            self._drop_session_state(session_id)

    def _drop_session_state(self, session_id: str) -> None:
        self._workspace_warnings.pop(session_id, None)
        self._forget_dialog_baselines(lambda key: key[0] == session_id)
        self._observations.forget_workspace(session_id)
        self._forget_look_frames(lambda key: key[0] == session_id)
        self._reader.forget(session_id)
        self._usage.forget(session_id)
        self._modals.forget_workspace(session_id)
        self._handed_back_tabs = {
            key for key in self._handed_back_tabs if key.workspace_id != session_id
        }
        self._ended_handoffs = {
            key: ended
            for key, ended in self._ended_handoffs.items()
            if key.workspace_id != session_id
        }
        self._claims.forget_workspace(session_id)
        if self._session_activity.busy(session_id):
            return
        self._security_warned.pop(session_id, None)
        self._security_in_flight.pop(session_id, None)
        scope = f"session:{session_id}"
        for key in [key for key in self._requests if key[0] == scope]:
            del self._requests[key]
        for key in [key for key in self._request_journals if key[0] == scope]:
            del self._request_journals[key]
        for key in [key for key in self._request_statuses if key[0] == session_id]:
            del self._request_statuses[key]
        self._sessions.pop(session_id, None)
        self._session_activity.drop(session_id)
        self._workspace_command_locks.pop(session_id, None)

    def _note_session_activity(self) -> None:
        self._last_session_activity = self._clock.time()

    def _idle_stop_at(self) -> float:
        return self._last_session_activity + BROWSER_IDLE_STOP_SECONDS

    def _browser_is_idle(self) -> bool:
        return (
            self._browser_state is BrowserState.RUNNING
            and self._active_browser_requests == 0
            and not self._handoffs
            and not self._browser_lifecycle_lock.locked()
            and self._clock.time() >= self._idle_stop_at()
        )

    async def _stop_idle_browser(self) -> None:
        try:
            await self._stop_browser(None, idle=True)
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001
            return

    async def _probe_running_browser(self) -> None:
        if self._browser_state is not BrowserState.RUNNING:
            return
        generation = self._browser_generation
        if await self._browser_is_healthy():
            return
        self._mark_browser_unhealthy(None, BROWSER_CRASHED, generation)

    async def _attempt_restart(
        self, event_context: EventContext | None = None, operation: str | None = None
    ) -> None:
        if self._browser_state is not BrowserState.FAILED:
            return
        try:
            await self._recover_browser(event_context, propagate_page_close_error=False)
        except asyncio.CancelledError:
            raise
        except Exception as error:  # noqa: BLE001
            if isinstance(error, ProtocolError) and error.code == BROWSER_STATE_CHANGED:
                await self._sleep_or_wake(
                    self._clock.time() + _LIFECYCLE_CONFLICT_RETRY_SECONDS
                )
            elif operation is not None:
                self._record_driver_failure(
                    event_context,
                    operation,
                    DiagnosticStage.BROWSER_RECOVERY,
                    SanitizedCause.RECOVERY_FAILURE,
                )

    def _start_supervisor(self) -> None:
        self._supervisor_wake.clear()
        self._session_wake.clear()
        self._supervisor_task = asyncio.create_task(
            self._supervise_browser(), name="browser-supervisor"
        )
        self._session_reaper_task = asyncio.create_task(
            self._reap_sessions(), name="session-reaper"
        )

    async def _stop_supervisor(self) -> bool:
        task, self._supervisor_task = self._supervisor_task, None
        reaper, self._session_reaper_task = self._session_reaper_task, None
        probe, self._probe_task = self._probe_task, None
        self._supervisor_wake.set()
        self._session_wake.set()
        self._restart_attempt_done.set()
        cancelled = False
        if probe is not None and not probe.done():
            probe.cancel()
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(probe, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        if task is not None:
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(task, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        if reaper is not None:
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(reaper, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        return cancelled

    @contextlib.contextmanager
    def _socket_setup(self) -> Iterator[None]:
        try:
            yield
        except OSError as error:
            self.socket_failure = error
            raise

    async def start(self) -> None:
        if self._server is not None:
            raise RuntimeError("broker is already started")
        if self._clock_control is not None:
            self._clock_control.attach()
        self._closing = False
        with self._socket_setup():
            self.socket_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            _remove_dead_socket(self.socket_path)
            if self.socket_path.exists():
                raise FileExistsError(self.socket_path)
        journal = self._journal_factory() if self._journal_factory is not None else None
        if journal is not None:
            try:
                journal.append(
                    BrokerEvent(
                        EventContext(self._instance_uuid, EventScope.system()),
                        BrokerPhase.STARTED,
                    )
                )
                self._pacing.restore(journal.breaker_states())
            except BaseException:
                journal.close()
                raise
        self._journal = journal
        try:
            try:
                self._capture_store = CaptureStore.open(
                    self._capture_dir, self._wall_clock
                )
            except CaptureStoreError:
                self._capture_store = None
            try:
                self._look_store = CaptureStore.open(
                    self._look_dir, self._wall_clock, suffix=LOOK_SUFFIX
                )
            except CaptureStoreError:
                self._look_store = None
            try:
                self._download_store = CaptureStore.open(
                    self._download_dir, self._wall_clock, named=True
                )
            except CaptureStoreError:
                self._download_store = None
            with self._socket_setup():
                self._server = await asyncio.start_unix_server(
                    self._handle_connection, path=self.socket_path
                )
            self.socket_path.chmod(0o600)
            metadata = self.socket_path.stat()
            self._socket_identity = (metadata.st_dev, metadata.st_ino)
            if self._artifact_stores_open():
                self._capture_retention_task = asyncio.create_task(
                    self._capture_retention_loop(), name="capture-retention"
                )
            self._start_supervisor()
            self._handoff_server.start()
        except BaseException:
            self._journal = None
            if journal is not None:
                journal.close()
            raise

    async def _await_cleanup(
        self, awaitable: Awaitable[_ScopedResult]
    ) -> tuple[_ScopedResult, bool]:
        task = asyncio.ensure_future(awaitable)
        cancelled = False
        while not task.done():
            try:
                await asyncio.shield(task)
            except asyncio.CancelledError:
                cancelled = True
        return task.result(), cancelled

    async def start_browser(self) -> None:
        await self._start_browser_on_demand()

    async def close(self) -> None:
        if self._server is None:
            return
        cancelled = False
        self._closing = True
        self._end_handoffs()
        _, cancelled = await self._await_cleanup(self._settle_handoffs())
        was_stopped = await self._stop_supervisor()
        cancelled = cancelled or was_stopped
        starting, self._on_demand_start = self._on_demand_start, None
        if starting is not None and not starting.done():
            starting.cancel()
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(starting, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        self._stop_capture(CapturePhase.STOPPED)
        retention_task = self._capture_retention_task
        self._capture_retention_task = None
        if retention_task is not None:
            retention_task.cancel()
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(retention_task, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        late_download_tasks = tuple(self._late_download_tasks)
        for task in late_download_tasks:
            task.cancel()
        if late_download_tasks:
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(*late_download_tasks, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        server = self._server
        server.close()
        _, was_cancelled = await self._await_cleanup(server.wait_closed())
        cancelled = cancelled or was_cancelled
        self._server = None
        active_requests = tuple(
            task for task in self._requests.values() if not task.done()
        )
        if active_requests:
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(*active_requests, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
        page_close_error, was_cancelled = await self._await_cleanup(
            self._page_close_drain_task()
        )
        cancelled = cancelled or was_cancelled
        _, was_cancelled = await self._await_cleanup(self._handoff_server.close())
        cancelled = cancelled or was_cancelled
        if self._journal_failure_task is not None:
            _, was_cancelled = await self._await_cleanup(
                asyncio.gather(self._journal_failure_task, return_exceptions=True)
            )
            cancelled = cancelled or was_cancelled
            self._journal_failure_task = None
        stop_error, was_cancelled = await self._await_cleanup(
            self._stop_browser_for_close()
        )
        cancelled = cancelled or was_cancelled
        journal = self._journal
        self._journal = None
        if journal is not None:
            if not self._journal_failed:
                try:
                    journal.append(
                        BrokerEvent(
                            EventContext(self._instance_uuid, EventScope.system()),
                            BrokerPhase.CLEAN_STOPPED,
                        )
                    )
                except JournalError:
                    self._journal_failed = True
            journal.close()
        try:
            metadata = self.socket_path.stat()
        except FileNotFoundError:
            pass
        else:
            if self._socket_identity == (metadata.st_dev, metadata.st_ino):
                self.socket_path.unlink()
        self._socket_identity = None
        self._capture_store = None
        self._look_store = None
        self._download_store = None
        if cancelled:
            raise asyncio.CancelledError
        if stop_error is not None:
            raise stop_error
        if page_close_error is not None:
            raise page_close_error

    async def _stop_browser_for_close(self) -> Exception | None:
        if self._browser_state not in {BrowserState.RUNNING, BrowserState.FAILED}:
            return None
        try:
            await self._stop_browser(None)
        except Exception as error:  # noqa: BLE001
            return error
        return None

    def _capture_event(
        self, operation: str, phase: CapturePhase, artifact_id: str | None = None
    ) -> None:
        self._record_event(
            CaptureEvent(
                self._event_context(EventScope.system()),
                phase,
                operation,
                artifact_id=None if artifact_id is None else uuid.UUID(hex=artifact_id),
            )
        )

    def _stop_capture(self, phase: CapturePhase) -> None:
        operation = self._capture_operation
        self._capture_operation = None
        self._capture_deadline = None
        if operation is not None:
            self._capture_event(operation, phase)

    def _capture_storage_failed(self) -> None:
        self._capture_store = None
        self._stop_capture(CapturePhase.FAILED)

    def _expire_capture(self) -> None:
        if (
            self._capture_deadline is not None
            and self._clock.time() >= self._capture_deadline
        ):
            self._stop_capture(CapturePhase.EXPIRED)
        store = self._capture_store
        if store is not None:
            try:
                store.expire()
            except CaptureStoreError:
                self._capture_storage_failed()
        look_store = self._look_store
        if look_store is not None:
            try:
                look_store.expire()
            except CaptureStoreError:
                self._look_store = None
        download_store = self._download_store
        if download_store is not None:
            try:
                download_store.expire()
            except CaptureStoreError:
                self._download_store = None

    def _next_store_expiry(self) -> float | None:
        delays: list[float] = []
        store = self._capture_store
        if store is not None:
            try:
                delay = store.seconds_until_next_expiry()
            except CaptureStoreError:
                self._capture_storage_failed()
            else:
                if delay is not None:
                    delays.append(delay)
        look_store = self._look_store
        if look_store is not None:
            try:
                delay = look_store.seconds_until_next_expiry()
            except CaptureStoreError:
                self._look_store = None
            else:
                if delay is not None:
                    delays.append(delay)
        download_store = self._download_store
        if download_store is not None:
            try:
                delay = download_store.seconds_until_next_expiry()
            except CaptureStoreError:
                self._download_store = None
            else:
                if delay is not None:
                    delays.append(delay)
        return min(delays) if delays else None

    def _artifact_stores_open(self) -> bool:
        return any(
            store is not None
            for store in (
                self._capture_store,
                self._look_store,
                self._download_store,
            )
        )

    def _remember_look_frame(
        self,
        key: tuple[str, str],
        public_ref: str,
        target: object | None,
        image: LookImage,
        base: _LookFrame | None = None,
    ) -> None:
        frames = self._look_frames.setdefault(key, {})
        frames.pop(public_ref, None)
        frame = frames[public_ref] = _LookFrame(
            target,
            image.origin,
            image.page_pixels_per_pixel,
            image.scroll,
            image.width,
            image.height,
            base=base,
            png=image.png if public_ref == _PAGE_LOOK else b"",
        )
        while len(frames) > LOOK_FRAME_LIMIT:
            frames.pop(next(iter(frames)))
        if public_ref == _PAGE_LOOK:
            history = self._look_history.setdefault(key, [])
            history.append(frame)
            del history[:-LOOK_HISTORY_LIMIT]

    def _page_look_scrolled(self, key: tuple[str, str]) -> None:
        frames = self._look_frames.get(key, {})
        frame = frames.get(_PAGE_LOOK)
        if frame is not None:
            frames[_PAGE_LOOK] = dataclasses.replace(frame, scrolled=True)

    async def _pixels_changed(
        self, tab_id: str, box: DriverBox, before: bytes, *, settle: float
    ) -> bool | None:
        deadline = self._clock.time() + settle
        while True:
            after = await self._driver.capture_pixels(tab_id, box)
            if after is None or after != before:
                return None if after is None else True
            if self._clock.time() >= deadline:
                return False
            await self._clock.sleep_until(self._clock.time() + _SETTLE_POLL_SECONDS)

    @staticmethod
    def _image_point(frame: _LookFrame, value: object) -> DriverPoint:
        x, y = cast("list[int]", value)
        if frame.target is None and (x >= frame.width or y >= frame.height):
            raise ProtocolError(
                INVALID_TARGET,
                f"point {x},{y} must lie inside {_latest_image(frame)}",
            )
        return DriverPoint(
            frame.origin.x + x * frame.scale, frame.origin.y + y * frame.scale
        )

    @staticmethod
    def _image_region(frame: _LookFrame, value: object) -> DriverBox:
        x, y, width, height = cast("list[int]", value)
        if x + width > frame.width or y + height > frame.height:
            raise ProtocolError(
                INVALID_TARGET,
                "--region must lie inside the plain look image, "
                f"{frame.width}x{frame.height}",
            )
        return DriverBox(
            frame.origin.x + x * frame.scale,
            frame.origin.y + y * frame.scale,
            width * frame.scale,
            height * frame.scale,
        )

    @staticmethod
    def _pixel_box(frame: _LookFrame, value: object, name: str) -> PixelBox:
        x, y, width, height = cast("list[int]", value)
        if x + width > frame.width or y + height > frame.height:
            raise ProtocolError(
                INVALID_TARGET, f"{name} must lie inside {_latest_image(frame)}"
            )
        if min(width, height) < MEASURE_MIN_SIDE:
            raise ProtocolError(
                INVALID_TARGET,
                f"{name} must be at least {MEASURE_MIN_SIDE} pixels on each side",
            )
        return PixelBox(x, y, width, height)

    @staticmethod
    def _page_area(frame: _LookFrame, box: PixelBox) -> DriverBox:
        return DriverBox(
            frame.origin.x + box.x * frame.scale,
            frame.origin.y + box.y * frame.scale,
            box.width * frame.scale,
            box.height * frame.scale,
        )

    @staticmethod
    def _shown_area(
        frame: _LookFrame, area: DriverBox
    ) -> tuple[float, float, float, float] | None:
        x = (area.x - frame.origin.x) / frame.scale
        y = (area.y - frame.origin.y) / frame.scale
        width, height = area.width / frame.scale, area.height / frame.scale
        if (
            x < -_EDGE_TOLERANCE
            or y < -_EDGE_TOLERANCE
            or x + width > frame.width + _EDGE_TOLERANCE
            or y + height > frame.height + _EDGE_TOLERANCE
        ):
            return None
        return x, y, width, height

    def _earlier_look(
        self, key: tuple[str, str], latest: _LookFrame, area: DriverBox
    ) -> tuple[_LookFrame, tuple[float, float, float, float]]:
        for frame in reversed(self._look_history.get(key, [])):
            if frame is latest or not frame.png:
                continue
            shown = self._shown_area(frame, area)
            if (
                shown is not None
                and abs(frame.scroll.x - latest.scroll.x) <= _SCROLL_TOLERANCE
                and abs(frame.scroll.y - latest.scroll.y) <= _SCROLL_TOLERANCE
            ):
                return frame, shown
        raise ProtocolError(
            INVALID_TARGET,
            "measure compares the latest look with an earlier look of the page "
            "that shows the whole box; look before and after the change",
        )

    async def _measuring(
        self,
        key: tuple[str, str],
        tab_id: str,
        operation: str,
        arguments: Mapping[str, object],
    ) -> tuple[DriverBox, float, bytes] | None:
        if operation != "page.drag" or arguments.get("measure") is None:
            return None
        frame = self._look_frame(key, None, None)
        area = self._page_area(
            frame, self._pixel_box(frame, arguments.get("measure"), "--measure")
        )
        before = await self._driver.capture_pixels(tab_id, area)
        return None if before is None else (area, frame.scale, before)

    async def _measured(
        self,
        tab_id: str,
        arguments: Mapping[str, object],
        area: DriverBox,
        scale: float,
        before: bytes,
    ) -> dict[str, object] | None:
        after = await self._driver.capture_pixels(tab_id, area)
        if after is None:
            return None
        from .image_measure import change_of_pixels

        change = await asyncio.to_thread(change_of_pixels, before, after)
        if change is None:
            return None
        return {"box": arguments.get("measure"), **_change_fields(change, scale)}

    def _look_frame(
        self, key: tuple[str, str], public_ref: str | None, target: object | None
    ) -> _LookFrame:
        frame = self._look_frames.get(key, {}).get(public_ref or _PAGE_LOOK)
        if frame is not None and frame.target is target:
            if frame.scrolled:
                raise ProtocolError(
                    INVALID_TARGET, "the page scrolled since look; run look again"
                )
            return frame
        if public_ref is None:
            raise ProtocolError(
                INVALID_TARGET,
                "points without a ref are in pixels of the page's look; run look first",
            )
        raise ProtocolError(
            INVALID_TARGET,
            f"points for {public_ref} are in pixels of its look; "
            f"run look {public_ref} first",
        )

    def _offset_frame(
        self, key: tuple[str, str], public_ref: str, target: object
    ) -> _LookFrame:
        frames = self._look_frames.get(key, {})
        latest = next(
            (
                frame
                for name, frame in reversed(frames.items())
                if name == _PAGE_LOOK or (name == public_ref and frame.target is target)
            ),
            None,
        )
        if latest is None:
            raise ProtocolError(
                INVALID_TARGET,
                f"--by for {public_ref} is in pixels of the latest look of the page "
                f"or {public_ref}; run look first",
            )
        return latest

    def _latest_look_scale(self, key: tuple[str, str]) -> float:
        latest = self._latest_look(key)
        return 1.0 if latest is None else latest.scale

    def _latest_look(self, key: tuple[str, str]) -> _LookFrame | None:
        return next(reversed(self._look_frames.get(key, {}).values()), None)

    def _held_travel(self, tab_id: str, driven: _DrivenInput) -> DriverPoint | None:
        held = self._driver.held_pointer(tab_id)
        if held is None or driven.travel is not None:
            return None if held is None else driven.travel
        start = driven.start
        return (
            None if start is None else DriverPoint(held.x - start.x, held.y - start.y)
        )

    def _with_unchecked_release(
        self, key: tuple[str, str], report: Mapping[str, object], *, releasing: bool
    ) -> Mapping[str, object]:
        unchecked = self._unchecked_holds.pop(key, None)
        lagged = cast("list[dict[str, object]]", report.get("out_of_step", []))
        if lagged and self._driver.held_pointer(key[1]) is not None:
            self._unchecked_holds[key] = _UncheckedHold(
                tuple(cast("str", row["ref"]) for row in lagged),
                self._latest_look(key),
            )
        elif (
            releasing
            and unchecked is not None
            and unchecked.look is self._latest_look(key)
        ):
            return {**report, "released_out_of_step": list(unchecked.refs)}
        return report

    def _store_look(
        self,
        image: LookImage,
        public_ref: str | None,
        *,
        region_of: _LookFrame | None = None,
    ) -> dict[str, object]:
        store = self._look_store
        if store is None:
            raise ProtocolError(UNSUPPORTED_OPERATION, "image storage is unavailable")
        try:
            artifact_id = store.write(image.png)
        except CaptureStoreError:
            self._look_store = None
            raise ProtocolError(
                UNSUPPORTED_OPERATION, "image storage is unavailable"
            ) from None
        self._capture_retention_changed.set()
        result: dict[str, object] = {
            "path": str(store.path_of(artifact_id)),
            "width": image.width,
            "height": image.height,
            "zoom": round(1 / image.page_pixels_per_pixel, 2),
        }
        if public_ref is not None:
            result["ref"] = public_ref
        if region_of is not None:
            result["region"] = _region_box(
                region_of,
                image.origin,
                image.page_pixels_per_pixel,
                image.width,
                image.height,
            )
            result["enlarged"] = round(region_of.scale / image.page_pixels_per_pixel, 2)
        result["refs"] = [
            {
                "ref": listed.ref,
                "role": listed.role,
                "name": listed.name,
                "box": [
                    round(listed.box.x),
                    round(listed.box.y),
                    round(listed.box.width),
                    round(listed.box.height),
                ],
            }
            for listed in image.refs
        ]
        return result

    async def _capture_retention_loop(self) -> None:
        while True:
            self._capture_retention_changed.clear()
            delay = self._next_store_expiry()
            if not self._artifact_stores_open():
                return
            if delay is None:
                await self._capture_retention_changed.wait()
                continue

            deadline = self._clock.time() + min(delay, 60)
            changed = asyncio.create_task(self._capture_retention_changed.wait())
            timer = asyncio.create_task(self._clock.sleep_until(deadline))
            try:
                done, _ = await asyncio.wait(
                    (changed, timer), return_when=asyncio.FIRST_COMPLETED
                )
            finally:
                for task in (changed, timer):
                    if not task.done():
                        task.cancel()
                await asyncio.gather(changed, timer, return_exceptions=True)
            if changed in done:
                continue
            if self._server is None:
                return
            self._expire_capture()

    async def _capture_failure(
        self,
        caller: SessionIdentity,
        operation: str,
        arguments: Mapping[str, object],
        candidate: bytes | None,
        command: Command | None,
        execution_deadline: Deadline | None,
    ) -> None:
        self._expire_capture()
        if self._capture_operation != operation:
            return
        self._capture_operation = None
        self._capture_deadline = None
        store = self._capture_store
        try:
            if (
                candidate is None
                and command is not None
                and Gate.BROWSER_RUNNING in command.gates
                and self._browser_state is BrowserState.RUNNING
            ):

                async def snapshot_fallback() -> bytes | None:
                    async with self._browser_request_turn(command, caller.workspace_id):
                        _, tab = await self._workspace_tab(
                            caller, arguments.get("tab_id")
                        )
                        if not self._tabs.is_public(caller.workspace_id, tab.tab_id):
                            return None
                        prepared = await self._observations.prepare_snapshot(
                            caller.workspace_id,
                            tab.tab_id,
                            interactive_only=False,
                        )
                        return prepared.content.encode("utf-8")

                snapshot_call = snapshot_fallback()
                if execution_deadline is None:
                    candidate = await snapshot_call
                else:
                    candidate = await execution_deadline.run(snapshot_call)
            if candidate is None or len(candidate) > 25 * 1024 * 1024 or store is None:
                self._capture_event(operation, CapturePhase.FAILED)
                return
            artifact_id = store.write(candidate)
            self._capture_retention_changed.set()
        except (Exception, asyncio.CancelledError):  # noqa: BLE001
            self._capture_event(operation, CapturePhase.FAILED)
        else:
            self._capture_event(operation, CapturePhase.COMPLETED, artifact_id)

    async def _close_browser_after_journal_failure(self) -> None:
        self._end_handoffs()
        await self._settle_handoffs()
        await self._browser_requests_idle.wait()
        async with self._browser_lifecycle_lock:
            if self._browser_state is BrowserState.STOPPED:
                return
            await self._drain_page_close_tasks()
            self._clear_browser_tab_state()
            try:
                await self._tabs.clear()
                await self._driver.stop()
            finally:
                self._browser_state = BrowserState.STOPPED

    def _latch_journal_failure(self) -> None:
        if self._journal_failed:
            return
        self._journal_failed = True
        journal = self._journal
        if journal is not None:
            try:
                journal.append(
                    BrokerEvent(
                        EventContext(self._instance_uuid, EventScope.system()),
                        BrokerPhase.JOURNAL_FAILED,
                    )
                )
            except JournalError:
                pass
        self._journal_failure_task = asyncio.create_task(
            self._close_browser_after_journal_failure()
        )

    def _record_driver_failure(
        self,
        event_context: EventContext | None,
        operation: str,
        stage: DiagnosticStage,
        cause: SanitizedCause,
    ) -> None:
        if event_context is None or event_context.trace_id is None:
            return
        self._record_event(DriverFailureEvent(event_context, operation, stage, cause))

    def _collect_debug_event(self, event: JournalEvent) -> None:
        trace_id = event.context.trace_id
        collector = None if trace_id is None else self._debug_collectors.get(trace_id)
        if collector is None:
            return
        debug_event: DebugEvent | None = None
        if isinstance(event, RequestEvent):
            phase = DebugPhase(event.phase.value)
            outcome = (
                None if event.outcome is None else DebugOutcome(event.outcome.value)
            )
            debug_event = DebugEvent(
                DebugEventType.REQUEST,
                phase=phase,
                outcome=outcome,
                error_code=event.error_code,
            )
        elif isinstance(event, DriverFailureEvent):
            debug_event = DebugEvent(
                DebugEventType.DIAGNOSTIC,
                stage=event.stage,
                cause=event.cause,
            )
        elif isinstance(event, BrowserEvent):
            if event.phase is BrowserPhase.RECOVERY_STARTED:
                phase = DebugPhase.STARTED
            elif event.phase is BrowserPhase.RECOVERED:
                phase = DebugPhase.SUCCEEDED
            elif (
                event.phase is BrowserPhase.FAILED
                and event.previous_state is StateValue.RECOVERING
            ):
                phase = DebugPhase.FAILED
            else:
                return
            debug_event = DebugEvent(DebugEventType.RECOVERY, phase=phase)
        if debug_event is not None:
            collector.append(debug_event)

    def _record_event(self, event: JournalEvent) -> None:
        self._collect_debug_event(event)
        journal = self._journal
        if journal is None or self._journal_failed:
            return
        try:
            journal.append(event)
        except JournalError:
            self._latch_journal_failure()

    def _record_page_load(self, event: JournalEvent) -> None:
        if (
            isinstance(event, PageLoadEvent)
            and event.site is not None
            and opens_breaker(event.page_class, event.challenge_outcome)
        ):
            self._pacing.challenged(event.site)
        self._record_event(event)

    def _persist_breaker(self, site: str, breaker: SiteBreaker) -> None:
        journal = self._journal
        if journal is None or self._journal_failed:
            return
        try:
            journal.save_breaker(site, breaker)
        except JournalError:
            self._latch_journal_failure()

    def _persist_pacing_wait(self, site: str, wait_ms: int) -> None:
        journal = self._journal
        if journal is None or self._journal_failed:
            return
        try:
            journal.record_pacing_wait(site, wait_ms)
        except JournalError:
            self._latch_journal_failure()

    @asynccontextmanager
    async def _paced_navigation(self, url: str | None) -> AsyncIterator[None]:
        site = None if url is None else registrable_site(url)
        if site is None:
            yield
            return
        async with self._pacing.navigation(site, engine_timeout_ms()):
            yield

    def _event_context(
        self,
        scope: EventScope,
        base: EventContext | None = None,
        *,
        browser_generation: int | None = None,
    ) -> EventContext:
        trace_id = (
            base.trace_id
            if base is not None and base.trace_id is not None and base.scope == scope
            else None
        )
        generation = (
            browser_generation
            if browser_generation is not None
            else base.browser_generation
            if base is not None
            else self._browser_generation
        )
        return EventContext(
            broker_instance_id=self._instance_uuid,
            scope=scope,
            trace_id=trace_id,
            browser_generation=generation,
        )

    def _workspace_event_context(
        self,
        workspace_id: str,
        base: EventContext | None = None,
        *,
        browser_generation: int | None = None,
    ) -> EventContext:
        return self._event_context(
            EventScope.workspace(workspace_id),
            base,
            browser_generation=browser_generation,
        )

    def _event_context_for_scope(
        self,
        base: EventContext | None,
        *,
        workspace_id: str | None = None,
        browser_generation: int | None = None,
    ) -> EventContext:
        scope = (
            EventScope.workspace(workspace_id)
            if workspace_id is not None
            else base.scope
            if base is not None
            else EventScope.system()
        )
        return self._event_context(scope, base, browser_generation=browser_generation)

    def _record_shared_events(
        self,
        base: EventContext | None,
        event_for_context: Callable[[EventContext], JournalEvent],
        *,
        browser_generation: int | None = None,
    ) -> None:
        if self._journal is None or self._journal_failed:
            if base is not None and base.trace_id is not None:
                self._collect_debug_event(
                    event_for_context(
                        self._event_context(
                            base.scope,
                            base,
                            browser_generation=browser_generation,
                        )
                    )
                )
            return
        contexts = [
            self._event_context(
                EventScope.system(), base, browser_generation=browser_generation
            )
        ]
        contexts.extend(
            self._workspace_event_context(
                workspace.workspace_id,
                base,
                browser_generation=browser_generation,
            )
            for workspace in self._sessions.values()
        )
        for context in contexts:
            self._record_event(event_for_context(context))

    def _record_browser_transition(
        self,
        phase: BrowserPhase,
        base: EventContext | None,
        *,
        generation: int,
        outcome: EventOutcome = EventOutcome.SUCCEEDED,
        error_code: str | None = None,
        previous_state: StateValue | None = None,
    ) -> None:
        self._record_shared_events(
            base,
            lambda context: BrowserEvent(
                context,
                phase,
                outcome=outcome,
                error_code=error_code,
                previous_state=previous_state,
            ),
            browser_generation=generation,
        )

    def _record_ownership(
        self,
        kind: OwnershipKind,
        base: EventContext | None,
        *,
        workspace_id: str | None = None,
        browser_generation: int | None = None,
    ) -> None:
        context = self._event_context_for_scope(
            base,
            workspace_id=workspace_id,
            browser_generation=browser_generation,
        )
        self._record_event(OwnershipEvent(context, kind))

    def _record_lazy_tab_opened(self, workspace_id: str) -> None:
        self._record_ownership(
            OwnershipKind.TAB_OPENED, None, workspace_id=workspace_id
        )

    def _record_tab_close_transitions(
        self, base: EventContext | None, closed: TabCloseResult
    ) -> None:
        workspace_id = closed.workspace_id
        self._record_ownership(
            OwnershipKind.TAB_CLOSED, base, workspace_id=workspace_id
        )
        if closed.replacement_created:
            self._record_ownership(
                OwnershipKind.TAB_OPENED, base, workspace_id=workspace_id
            )
        elif closed.current_tab_changed:
            self._record_ownership(
                OwnershipKind.TAB_SELECTED, base, workspace_id=workspace_id
            )

    def _record_warning(
        self,
        kind: WarningKind,
        base: EventContext | None,
        *,
        workspace_id: str | None = None,
    ) -> None:
        context = self._event_context_for_scope(base, workspace_id=workspace_id)
        self._record_event(WarningEvent(context, kind))

    @staticmethod
    def _event_outcome_for_error(error: Exception) -> tuple[EventOutcome, str | None]:
        if isinstance(error, ProtocolError):
            outcome = (
                EventOutcome.REJECTED
                if error.code in {NOT_FOUND, UNSUPPORTED_OPERATION}
                else EventOutcome.FAILED
            )
            return outcome, error.code
        return EventOutcome.FAILED, BROWSER_CRASHED

    @staticmethod
    def _event_scope(caller: SessionIdentity) -> EventScope:
        return EventScope.workspace(caller.workspace_id)

    def _begin_request_journal(
        self,
        caller: SessionIdentity,
        request: Request,
        command: Command | None,
        client: ClientUsage = NO_CLIENT_USAGE,
    ) -> _JournalRequest | None:
        journal = self._journal
        journaled = journal is not None and not self._journal_failed
        key = self._request_key(caller, request)
        existing = self._request_journals.get(key)
        if existing is not None:
            return existing
        started = self._clock.time()
        context = EventContext(
            broker_instance_id=self._instance_uuid,
            trace_id=uuid.uuid4(),
            scope=self._event_scope(caller),
            browser_generation=self._browser_generation,
        )
        operation = command.operation if command is not None else UNRECOGNIZED_OPERATION
        journal_request = _JournalRequest(
            context,
            operation,
            started,
            journaled,
            command=command,
            arguments=request.arguments if command is not None else {},
            client=client,
        )
        assert context.trace_id is not None
        self._debug_collectors[context.trace_id] = _DebugCollector(context.trace_id, [])
        accepted = RequestEvent(context, RequestPhase.ACCEPTED, operation)
        queued = RequestEvent(context, RequestPhase.QUEUED, operation)
        self._collect_debug_event(accepted)
        self._collect_debug_event(queued)
        if journaled:
            assert journal is not None
            try:
                journal.append(accepted)
                journal.append(queued)
            except JournalError:
                if context.trace_id is not None:
                    self._debug_collectors.pop(context.trace_id, None)
                self._latch_journal_failure()
                raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL) from None
        self._request_journals[key] = journal_request
        return journal_request

    def _mark_request_execution_started(
        self, journal_request: _JournalRequest | None
    ) -> bool:
        if journal_request is None:
            return True
        started = self._clock.time()
        queue_duration_us = _duration_us(journal_request.accepted_at, started)
        event = RequestEvent(
            journal_request.context,
            RequestPhase.EXECUTION_STARTED,
            journal_request.operation,
            queue_duration_us=queue_duration_us,
        )
        if journal_request.journaled:
            if self._journal_failed or self._journal is None:
                return False
            try:
                self._journal.append(event)
            except JournalError:
                self._latch_journal_failure()
                return False
        self._collect_debug_event(event)
        workspace_id = journal_request.context.scope.workspace_id
        if workspace_id is not None:
            journal_request.next_ref = self._observations.next_ref_number(workspace_id)
        journal_request.execution_started_at = started
        journal_request.queue_duration_us = queue_duration_us
        return True

    def _finish_request_journal(
        self,
        journal_request: _JournalRequest | None,
        terminal: TerminalResult,
    ) -> None:
        if journal_request is None:
            return
        finished = self._clock.time()
        queue_duration_us = journal_request.queue_duration_us
        if queue_duration_us is None:
            queue_duration_us = _duration_us(journal_request.accepted_at, finished)
        execution_duration_us = (
            None
            if journal_request.execution_started_at is None
            else _duration_us(journal_request.execution_started_at, finished)
        )
        error_code = terminal.error.code if terminal.error is not None else None
        outcome = (
            EventOutcome.SUCCEEDED
            if terminal.succeeded
            else EventOutcome.UNKNOWN
            if error_code == UNKNOWN_OUTCOME
            else EventOutcome.REJECTED
            if journal_request.execution_started_at is None
            else EventOutcome.FAILED
        )
        journaled = (
            journal_request.journaled
            and self._journal is not None
            and not self._journal_failed
        )
        usage, counts = (
            self._request_usage(
                journal_request, terminal, outcome, error_code, finished
            )
            if journaled
            else (None, ())
        )
        event = RequestEvent(
            journal_request.context,
            RequestPhase.TERMINAL,
            journal_request.operation,
            outcome=outcome,
            error_code=error_code,
            queue_duration_us=queue_duration_us,
            execution_duration_us=execution_duration_us,
            usage=usage,
        )
        self._collect_debug_event(event)
        if not journaled or self._journal is None:
            return
        try:
            self._journal.append(event, usage=counts)
        except JournalError:
            self._latch_journal_failure()

    def _request_usage(
        self,
        journal_request: _JournalRequest,
        terminal: TerminalResult,
        outcome: EventOutcome,
        error_code: str | None,
        finished: float,
    ) -> tuple[RequestUsage | None, tuple[UsageCount, ...]]:
        command = journal_request.command
        workspace_id = journal_request.context.scope.workspace_id
        if command is None or workspace_id is None:
            return None, ()
        arguments = journal_request.arguments
        tab_id: str | None = None
        site: str | None = None
        if command.audience is Audience.MODEL:
            requested = arguments.get("tab_id")
            tab_id = (
                requested
                if isinstance(requested, str)
                else self._tabs.current_tab_id(workspace_id)
            )
            site = (
                self._page_loads.recorded_site(tab_id)
                if tab_id is not None and self._tabs.is_public(workspace_id, tab_id)
                else None
            )
        ref = arguments.get("ref")
        minted = (
            range(0)
            if journal_request.next_ref is None
            else range(
                journal_request.next_ref,
                self._observations.next_ref_number(workspace_id),
            )
        )
        try:
            return self._usage.finish(
                CommandStep(
                    session=workspace_id,
                    operation=command.operation,
                    kind=command.kind,
                    outcome=outcome,
                    error_code=error_code,
                    tab_id=tab_id,
                    site=site,
                    hands_off=command.plain_result is PlainResult.HANDOFF,
                    result=terminal.result,
                    warning_codes=tuple(
                        code
                        for warning in terminal.warnings
                        if isinstance(code := warning.get("code"), str)
                    ),
                    ref=ref if isinstance(ref, str) else None,
                    minted=minted,
                    client=journal_request.client,
                ),
                finished,
            )
        except JournalValidationError:
            return None, ()

    def _session_for(self, handshake: Handshake) -> SessionIdentity:
        identity = session_identity(handshake.session)
        return self._sessions.setdefault(identity.workspace_id, identity)

    async def _reject(self, writer: asyncio.StreamWriter) -> None:
        error = ProtocolError(AUTHENTICATION_FAILED, "peer was not accepted")
        await _send_message(writer, error.to_message())

    def _welcome(
        self, version: ProtocolVersion, caller: SessionIdentity
    ) -> dict[str, object]:
        return {
            "type": "welcome",
            "protocol": {"major": version.major, "minor": version.minor},
            "broker_instance_id": self._instance_id,
            "principal": caller.principal,
            "session": {"id": caller.workspace_id},
        }

    async def _serve_clock(
        self,
        handshake: Handshake,
        messages: _AsyncMessageReader,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        if self._clock_control is None:
            raise ProtocolViolation(INVALID_HANDSHAKE, CLOCK_ROLE_REFUSED_DETAIL)
        version = negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE)
        await _send_message(
            writer, self._welcome(version, session_identity(handshake.session))
        )
        request = Request.parse(await messages.receive())
        answer = asyncio.ensure_future(
            self._clock_control.answer(parse_clock_request(request))
        )
        peer_gone = asyncio.ensure_future(reader.read(1))
        try:
            await asyncio.wait((answer, peer_gone), return_when=asyncio.FIRST_COMPLETED)
        finally:
            for task in (answer, peer_gone):
                task.cancel()
            await asyncio.gather(answer, peer_gone, return_exceptions=True)
        if not answer.cancelled():
            await _send_message(
                writer,
                TerminalResult(
                    request.request_id, result=answer.result().to_result()
                ).to_message(),
            )

    async def _serve_harness(
        self,
        handshake: Handshake,
        messages: _AsyncMessageReader,
        writer: asyncio.StreamWriter,
    ) -> None:
        if not self._harness_control:
            raise ProtocolViolation(INVALID_HANDSHAKE, HARNESS_ROLE_REFUSED_DETAIL)
        version = negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE)
        caller = session_identity(handshake.session)
        await _send_message(writer, self._welcome(version, caller))
        request = Request.parse(await messages.receive())
        match parse_harness_request(request):
            case HarnessOperation.END_SESSION:
                await self._end_session(caller.workspace_id)
                result: dict[str, object] = {}
            case HarnessOperation.CHECK_BROWSER:
                result = {
                    "healthy": self._browser_state is BrowserState.RUNNING
                    and await self._browser_is_healthy()
                }
        await _send_message(
            writer, TerminalResult(request.request_id, result=result).to_message()
        )

    async def _end_session(self, session_id: str) -> None:
        if (
            session_id in await self._tabs.loaded_workspaces()
            and not self._tabs_can_be_closed()
        ):
            raise ProtocolError(NOT_RUNNING, _BROWSER_STOPPED_DETAIL)
        async with self._tab_reclamation_turn(session_id):
            await self._tabs.forget(session_id)
            self._drop_session_state(session_id)

    async def _handle_connection(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        queue_deadline: Deadline | None = None
        counted_session: str | None = None
        try:
            raw_socket = writer.get_extra_info("socket")
            if (
                raw_socket is None
                or self._peer_uid(cast("socket.socket", raw_socket))
                != self._effective_uid
            ):
                await self._reject(writer)
                return

            messages = _AsyncMessageReader(reader)
            handshake = Handshake.parse(await messages.receive())
            if handshake.role is ConnectionRole.CLOCK:
                await self._serve_clock(handshake, messages, reader, writer)
                return
            if handshake.role is ConnectionRole.HARNESS:
                await self._serve_harness(handshake, messages, writer)
                return
            caller = self._session_for(handshake)
            if self._session_activity.touch(caller.workspace_id):
                self._session_wake.set()
            if handshake.role is not ConnectionRole.COMMAND:
                raise ProtocolViolation(
                    INVALID_HANDSHAKE,
                    "this broker path requires a command connection",
                )
            version = negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE)
            workspace_id = caller.workspace_id
            await _send_message(writer, self._welcome(version, caller))

            request = Request.parse(await messages.receive())
            counted_session = caller.workspace_id
            self._session_activity.begin(counted_session)
            command = command_for_operation(request.operation)
            if request.debug and (
                command is None
                or CommonOption.DEBUG not in command.accepted_common_options
            ):
                raise ProtocolViolation(
                    INVALID_REQUEST,
                    "debug is not available for this operation",
                )
            journal_request: _JournalRequest | None = None
            if command is not None:
                try:
                    command.validate_wire_arguments(request.arguments)
                except ValueError as error:
                    raise ProtocolViolation(INVALID_REQUEST, str(error)) from error
                request = Request(
                    request.request_id,
                    request.operation,
                    command.arguments_with_defaults(
                        command.canonical_wire_arguments(request.arguments)
                    ),
                    debug=request.debug,
                )
                queue_timeout_ms = cast("int", request.arguments["queue_timeout_ms"])
                queue_deadline = Deadline(self._clock, queue_timeout_ms)
            journal_request = self._begin_request_journal(
                caller,
                request,
                command,
                ClientUsage(handshake.skill_hash, handshake.stderr_discarded),
            )
            if queue_deadline is not None:
                workspace_lock = self._workspace_command_lock(caller.workspace_id)
                try:
                    await self._acquire_before_deadline(workspace_lock, queue_deadline)
                except ProtocolError as error:
                    task = self._request_task(
                        caller,
                        request,
                        _TerminalRequest(
                            TerminalResult(request.request_id, error=error),
                            journal_request,
                        ),
                    )
                    await _send_message(
                        writer, Acceptance(request.request_id).to_message()
                    )
                    await self._send_terminal(
                        writer,
                        await asyncio.shield(task),
                        include_debug=request.debug,
                        workspace_id=workspace_id,
                    )
                    return
                task = self._requests.get(self._request_key(caller, request))
                if task is None:
                    task = self._request_task(
                        caller,
                        request,
                        _RequestExecution(
                            protocol_minor=version.minor,
                            queue_deadline=queue_deadline,
                            session_turn=_SessionTurn(workspace_lock),
                            journal_request=journal_request,
                        ),
                    )
                else:
                    workspace_lock.release()
                await _send_message(writer, Acceptance(request.request_id).to_message())
                await self._send_terminal(
                    writer,
                    await asyncio.shield(task),
                    include_debug=request.debug,
                    workspace_id=workspace_id,
                )
            else:
                task = self._request_task(
                    caller,
                    request,
                    _RequestExecution(
                        protocol_minor=version.minor,
                        queue_deadline=queue_deadline,
                        session_turn=None,
                        journal_request=journal_request,
                    ),
                )
                await _send_message(writer, Acceptance(request.request_id).to_message())
                await self._send_terminal(
                    writer,
                    await asyncio.shield(task),
                    include_debug=request.debug,
                    workspace_id=workspace_id,
                )
        except ProtocolViolation as error:
            await _send_message(writer, error.to_protocol_error().to_message())
        except ProtocolError as error:
            await _send_message(writer, error.to_message())
        except (_PeerClosedConnection, ConnectionError):
            pass
        finally:
            if counted_session is not None:
                self._session_activity.end(counted_session)
            writer.close()
            try:
                await writer.wait_closed()
            except ConnectionError:
                pass

    @asynccontextmanager
    async def _browser_request_turn(
        self, command: Command, workspace_id: str | None = None
    ) -> AsyncIterator[None]:
        if Gate.BROWSER_RUNNING not in command.gates:
            yield
            return
        if self._browser_state is not BrowserState.RUNNING:
            await self._start_browser_on_demand()
        if self._browser_state is not BrowserState.RUNNING:
            raise self._browser_gate_error()
        self._deliver_machine_notices(workspace_id)
        self._active_browser_requests += 1
        self._browser_requests_idle.clear()
        try:
            yield
        finally:
            self._active_browser_requests -= 1
            self._note_session_activity()
            if self._active_browser_requests == 0:
                self._browser_requests_idle.set()

    async def _execute_in_turn(
        self,
        caller: SessionIdentity,
        command: Command,
        arguments: Mapping[str, object],
        execution_deadline: Deadline | None,
        visible_input: _VisibleInputState,
        progress: _RequestProgress,
        event_context: EventContext | None,
    ) -> Mapping[str, object] | PreparedSnapshot | PreparedFind:
        self._note_session_activity()
        if self._journal_failed and command.operation not in _JOURNAL_FAILURE_ALLOWED:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
        async with self._browser_request_turn(command, caller.workspace_id):
            progress.browser_generation = self._browser_generation
            with engine_deadline(execution_deadline), progress.download_windows:
                return await self._execute(
                    caller,
                    command.operation,
                    arguments,
                    visible_input=visible_input,
                    event_context=event_context,
                    progress=progress,
                )

    async def _acquire_before_deadline(
        self, lock: asyncio.Lock, deadline: Deadline
    ) -> None:
        try:
            await deadline.run(lock.acquire())
        except DeadlineExpired as error:
            raise ProtocolError(QUEUE_TIMEOUT, _QUEUE_TIMEOUT_DETAIL) from error

    def _request_key(
        self, caller: SessionIdentity, request: Request
    ) -> tuple[str, str]:
        return f"session:{caller.workspace_id}", request.request_id

    def _request_task(
        self,
        caller: SessionIdentity,
        request: Request,
        start: _RequestStart,
    ) -> asyncio.Task[_EncodedTerminal]:
        key = self._request_key(caller, request)
        existing = self._requests.get(key)
        if existing is not None:
            return existing
        if isinstance(start, _RequestExecution):
            task = asyncio.create_task(self._complete_request(caller, request, start))
        else:
            task = asyncio.create_task(
                self._complete_terminal(caller, start.terminal, start.journal_request)
            )
        self._requests[key] = task
        return task

    async def _complete_request(
        self,
        caller: SessionIdentity,
        request: Request,
        execution: _RequestExecution,
    ) -> _EncodedTerminal:
        try:
            terminal = await self._run_request(
                caller,
                request,
                execution.protocol_minor,
                execution.queue_deadline,
                execution.journal_request,
                execution.session_turn,
            )
            return self._record_terminal(caller, terminal)
        finally:
            if execution.session_turn is not None:
                execution.session_turn.release()
            self._session_activity.touch(caller.workspace_id)

    async def _complete_terminal(
        self,
        caller: SessionIdentity,
        terminal: TerminalResult,
        journal_request: _JournalRequest | None = None,
    ) -> _EncodedTerminal:
        prepared = self._normalize_terminal(
            caller, terminal, journal_request=journal_request
        )
        self._finish_request_journal(journal_request, prepared.terminal)
        prepared = self._attach_debug_trace(prepared, journal_request)
        return self._record_terminal(caller, prepared)

    def _normalize_terminal(
        self,
        caller: SessionIdentity,
        terminal: TerminalResult,
        *,
        journal_request: _JournalRequest | None = None,
        eligible_for_security_warning: bool = False,
    ) -> _EncodedTerminal:
        try:
            frame = encode_frame(terminal.to_message())
        except FrameTooLargeError:
            if (
                journal_request is not None
                and journal_request.operation != UNRECOGNIZED_OPERATION
            ):
                self._record_driver_failure(
                    journal_request.context,
                    journal_request.operation,
                    DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                    SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                )
            if terminal.warnings:
                self._requeue_warnings(caller.workspace_id, terminal.warnings)
            terminal = TerminalResult(
                terminal.request_id,
                error=ProtocolError(OUTPUT_TOO_LARGE, _FRAME_OUTPUT_TOO_LARGE_DETAIL),
                debug=terminal.debug,
            )
            frame = encode_frame(terminal.to_message())
            eligible_for_security_warning = False
        return _EncodedTerminal(
            terminal,
            frame,
            eligible_for_security_warning=eligible_for_security_warning,
        )

    def _terminal_debug_event(self, terminal: TerminalResult) -> DebugEvent:
        error_code = None if terminal.error is None else terminal.error.code
        outcome = (
            DebugOutcome.SUCCEEDED
            if terminal.succeeded
            else DebugOutcome.UNKNOWN
            if error_code == UNKNOWN_OUTCOME
            else DebugOutcome.FAILED
        )
        return DebugEvent(
            DebugEventType.REQUEST,
            phase=DebugPhase.TERMINAL,
            outcome=outcome,
            error_code=error_code,
        )

    def _preview_debug_trace(
        self,
        journal_request: _JournalRequest | None,
        terminal: TerminalResult,
    ) -> DebugTrace | None:
        trace_id = None if journal_request is None else journal_request.context.trace_id
        collector = None if trace_id is None else self._debug_collectors.get(trace_id)
        if collector is None:
            return None
        return self._debug_trace_for_terminal(collector.trace(), terminal)

    @staticmethod
    def _debug_terminal(terminal: TerminalResult, debug: DebugTrace) -> TerminalResult:
        return TerminalResult(
            terminal.request_id,
            result=terminal.result,
            error=terminal.error,
            warnings=terminal.warnings,
            debug=debug,
        )

    def _minimal_debug_trace(
        self, trace_id: str, terminal: TerminalResult
    ) -> DebugTrace:
        return DebugTrace(
            trace_id,
            (self._terminal_debug_event(terminal),),
            truncated=True,
        )

    def _encode_debug_terminal(
        self, terminal: TerminalResult, debug: DebugTrace
    ) -> bytes | None:
        try:
            return encode_frame(self._debug_terminal(terminal, debug).to_message())
        except FrameTooLargeError:
            return None

    def _debug_terminal_with_fallback(
        self,
        terminal: TerminalResult,
        debug: DebugTrace,
        *,
        workspace_id: str | None,
    ) -> _DebugTerminalEncoding:
        if self._encode_debug_terminal(terminal, debug) is not None:
            return _DebugTerminalEncoding(terminal, debug)

        minimal_debug = self._minimal_debug_trace(debug.trace_id, terminal)
        if self._encode_debug_terminal(terminal, minimal_debug) is not None:
            return _DebugTerminalEncoding(terminal, minimal_debug)

        output_error = TerminalResult(
            terminal.request_id,
            error=ProtocolError(OUTPUT_TOO_LARGE, _FRAME_OUTPUT_TOO_LARGE_DETAIL),
            warnings=terminal.warnings,
        )
        output_debug = self._minimal_debug_trace(debug.trace_id, output_error)
        if self._encode_debug_terminal(output_error, output_debug) is not None:
            return _DebugTerminalEncoding(output_error, output_debug, True)

        if workspace_id is not None and output_error.warnings:
            self._requeue_warnings(workspace_id, output_error.warnings)
        output_error = TerminalResult(
            terminal.request_id,
            error=output_error.error,
        )
        output_debug = self._minimal_debug_trace(debug.trace_id, output_error)
        assert self._encode_debug_terminal(output_error, output_debug) is not None
        return _DebugTerminalEncoding(output_error, output_debug, True)

    def _attach_debug_trace(
        self,
        prepared: _EncodedTerminal,
        journal_request: _JournalRequest | None,
    ) -> _EncodedTerminal:
        trace_id = None if journal_request is None else journal_request.context.trace_id
        collector = (
            None if trace_id is None else self._debug_collectors.pop(trace_id, None)
        )
        if collector is None:
            return prepared
        debug = (
            prepared.debug
            if prepared.debug is not None
            else self._debug_trace_for_terminal(collector.trace(), prepared.terminal)
        )
        return _EncodedTerminal(
            prepared.terminal,
            prepared.frame,
            debug,
            eligible_for_security_warning=prepared.eligible_for_security_warning,
        )

    def _record_terminal(
        self,
        caller: SessionIdentity,
        terminal: _EncodedTerminal,
    ) -> _EncodedTerminal:
        self._request_statuses[(caller.workspace_id, terminal.terminal.request_id)] = (
            "succeeded" if terminal.terminal.succeeded else "failed"
        )
        return terminal

    def _debug_trace_for_terminal(
        self, trace: DebugTrace, terminal: TerminalResult
    ) -> DebugTrace:
        events = list(trace.events)
        terminal_event = self._terminal_debug_event(terminal)
        for index in range(len(events) - 1, -1, -1):
            event = events[index]
            if (
                event.type is DebugEventType.REQUEST
                and event.phase is DebugPhase.TERMINAL
            ):
                events[index] = terminal_event
                return DebugTrace(
                    trace.trace_id,
                    tuple(events),
                    truncated=trace.truncated,
                )
        if len(events) >= MAX_DEBUG_EVENTS:
            return DebugTrace(
                trace.trace_id,
                tuple(events[: MAX_DEBUG_EVENTS - 1]) + (terminal_event,),
                truncated=True,
            )
        return DebugTrace(
            trace.trace_id,
            tuple(events) + (terminal_event,),
            truncated=trace.truncated,
        )

    async def _send_terminal(
        self,
        writer: asyncio.StreamWriter,
        recorded: _EncodedTerminal,
        *,
        include_debug: bool,
        workspace_id: str | None,
    ) -> None:
        delivered_terminal = recorded.terminal
        delivered_debug: DebugTrace | None = None
        frame = recorded.frame
        if include_debug and recorded.debug is not None:
            debug_trace = self._debug_trace_for_terminal(
                recorded.debug, recorded.terminal
            )
            encoded = self._debug_terminal_with_fallback(
                recorded.terminal,
                debug_trace,
                workspace_id=workspace_id,
            )
            delivered_terminal = encoded.terminal
            delivered_debug = encoded.debug
            frame = self._encode_debug_terminal(delivered_terminal, delivered_debug)
            assert frame is not None
        claimed: _SecurityWarningToken | None = None
        if workspace_id is not None and recorded.eligible_for_security_warning:
            pending = self._claim_security_warning(workspace_id)
            if pending is not None:
                token, warning_entry = pending
                augmented = TerminalResult(
                    delivered_terminal.request_id,
                    result=delivered_terminal.result,
                    error=delivered_terminal.error,
                    warnings=(*delivered_terminal.warnings, warning_entry),
                    debug=delivered_debug,
                )
                try:
                    frame = encode_frame(augmented.to_message())
                except FrameTooLargeError:
                    self._release_security_warning(workspace_id, token)
                else:
                    claimed = token
        try:
            writer.write(frame)
            await writer.drain()
        except BaseException:
            if workspace_id is not None and claimed is not None:
                self._release_security_warning(workspace_id, claimed)
            raise
        if workspace_id is not None and claimed is not None:
            self._note_security_warning_delivered(workspace_id, claimed)

    @asynccontextmanager
    async def _lock_before_deadline(
        self, lock: asyncio.Lock, deadline: Deadline
    ) -> AsyncIterator[None]:
        await self._acquire_before_deadline(lock, deadline)
        try:
            yield
        finally:
            lock.release()

    async def _run_request(
        self,
        caller: SessionIdentity,
        request: Request,
        protocol_minor: int,
        queue_deadline: Deadline | None,
        journal_request: _JournalRequest | None,
        session_turn: _SessionTurn | None = None,
    ) -> _EncodedTerminal:
        result: Mapping[str, object] | None = None
        operation_error: ProtocolError | None = None
        browser_unhealthy = False
        probed_generation = self._browser_generation
        command: Command | None = None
        visible_input = _VisibleInputState()
        progress = _RequestProgress(session_turn=session_turn)
        event_context = None if journal_request is None else journal_request.context
        capture_candidate: bytes | None = None
        execution_deadline: Deadline | None = None
        prepared_observation: PreparedSnapshot | PreparedFind | None = None
        self._expire_capture()
        try:
            ensure_operation_available(request.operation, protocol_minor)
            command = command_for_operation(request.operation)
            if command is None:
                raise RuntimeError("executed command is absent from the registry")
            if (
                self._journal_failed
                and request.operation not in _JOURNAL_FAILURE_ALLOWED
            ):
                raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
            if queue_deadline is None:
                raise RuntimeError("validated command has no scheduling state")
            try:
                queue_deadline.check()
            except DeadlineExpired as error:
                raise ProtocolError(QUEUE_TIMEOUT, _QUEUE_TIMEOUT_DETAIL) from error
            if not self._mark_request_execution_started(journal_request):
                raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
            timeout_ms = request.arguments.get("timeout_ms")
            execution_deadline = (
                Deadline(self._clock, cast("int", timeout_ms))
                if timeout_ms is not None
                else None
            )
            if Gate.BROWSER_RUNNING in command.gates:
                progress.browser_generation = self._browser_generation
            execution_call = self._execute_in_turn(
                caller,
                command,
                request.arguments,
                execution_deadline,
                visible_input,
                progress,
                event_context,
            )
            if execution_deadline is None:
                execution = await execution_call
            else:
                execution = await execution_deadline.run(execution_call)
            if isinstance(execution, (PreparedSnapshot, PreparedFind)):
                prepared_observation = execution
                if (
                    self._capture_operation == request.operation
                    and isinstance(prepared_observation, PreparedSnapshot)
                    and self._tabs.is_public(
                        prepared_observation.workspace_id, prepared_observation.tab_id
                    )
                ):
                    capture_candidate = prepared_observation.content.encode("utf-8")
                result = self._prepared_result(
                    command, request.arguments, prepared_observation, event_context
                )
            else:
                result = self._apply_output_bound(
                    command, request.arguments, execution, event_context
                )
            if (
                prepared_observation is not None
                and progress.browser_generation != self._browser_generation
            ):
                raise ProtocolError(
                    BROWSER_STATE_CHANGED,
                    "the browser stopped or restarted during the request; "
                    "re-observe before acting",
                )
            if progress.dialogs_dismissed:
                result = {
                    "dialogs_dismissed": list(progress.dialogs_dismissed),
                    **result,
                }
        except DeadlineExpired:
            operation_error = self._deadline_error(command, visible_input)
            self._record_driver_failure(
                event_context,
                request.operation,
                DiagnosticStage.DEADLINE,
                SanitizedCause.DEADLINE_EXPIRED,
            )
        except ObservationEngineError as error:
            operation_error = self._protocol_error_for_observation(error)
            if error.code is ObservationErrorCode.BROWSER_CRASHED:
                (
                    browser_unhealthy,
                    probed_generation,
                ) = await self._confirm_suspect_failure(
                    event_context,
                    request.operation,
                    DiagnosticStage.TRANSPORT,
                    SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                )
            elif (
                error.code is ObservationErrorCode.OBSERVATION_FAILED
                and error.detail == PAGE_NOT_OBSERVABLE_DETAIL
            ):
                self._record_driver_failure(
                    event_context,
                    request.operation,
                    DiagnosticStage.SNAPSHOT_CAPTURE,
                    SanitizedCause.ENGINE_PAGE_FAILURE,
                )
            elif error.code is ObservationErrorCode.OUTPUT_TOO_LARGE:
                self._record_driver_failure(
                    event_context,
                    request.operation,
                    DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                    SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                )
                self._record_warning(WarningKind.OUTPUT_BOUND, event_context)
        except ProtocolError as error:
            operation_error = error
            if error.code == BROWSER_CRASHED or isinstance(
                error, _AutomaticRecoveryOperationError
            ):
                stage, cause = (
                    (error.stage, error.cause)
                    if isinstance(error, DriverFailureError)
                    else (
                        DiagnosticStage.TRANSPORT,
                        SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                    )
                )
                (
                    browser_unhealthy,
                    probed_generation,
                ) = await self._confirm_suspect_failure(
                    event_context, request.operation, stage, cause
                )
            elif isinstance(error, DriverFailureError):
                self._record_driver_failure(
                    event_context, request.operation, error.stage, error.cause
                )
        except Exception:  # noqa: BLE001
            if command is not None and Gate.BROWSER_RUNNING in command.gates:
                (
                    browser_unhealthy,
                    probed_generation,
                ) = await self._confirm_suspect_failure(
                    event_context,
                    request.operation,
                    DiagnosticStage.TRANSPORT,
                    SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                )
            code = (
                UNKNOWN_OUTCOME
                if command is not None
                and _action_may_have_started(command, visible_input)
                else BROWSER_CRASHED
            )
            operation_error = ProtocolError(code, _UNEXPECTED_REQUEST_FAILURE_DETAIL)
        if (
            operation_error is not None
            and operation_error.code == WAIT_TIMEOUT
            and not browser_unhealthy
            and command is not None
            and command.after_handoff is not AfterHandoff.NO_TAB
        ):
            operation_error = await self._name_blocking_modal(
                caller.workspace_id, operation_error
            )
        if operation_error is not None and progress.dialogs_dismissed:
            operation_error = ProtocolError(
                operation_error.code,
                "; ".join(
                    (
                        operation_error.detail,
                        *map(unanswered_dialog_notice, progress.dialogs_dismissed),
                    )
                ),
            )
        if (
            journal_request is not None
            and journal_request.journaled
            and command is not None
            and Gate.BROWSER_RUNNING in command.gates
            and not browser_unhealthy
            and self._browser_state is BrowserState.RUNNING
        ):
            await self._page_loads.record_pending(
                journal_request.context,
                caller.workspace_id,
            )
        if operation_error is not None:
            await self._capture_failure(
                caller,
                request.operation,
                request.arguments,
                capture_candidate,
                command,
                execution_deadline,
            )
        warnings = self._drain_warnings(caller.workspace_id)
        eligible_for_security_warning = (
            command is not None
            and Gate.BROWSER_RUNNING in command.gates
            and progress.browser_generation is not None
        )
        late_downloads = (
            self._claims.deliver(caller.workspace_id)
            if result is not None and operation_error is None
            else ()
        )
        if result is not None and late_downloads:
            result = {**result, LATE_DOWNLOADS_KEY: list(late_downloads)}
        terminal = self._normalize_terminal(
            caller,
            TerminalResult(
                request.request_id,
                result=result,
                error=operation_error,
                warnings=warnings,
            ),
            journal_request=journal_request,
            eligible_for_security_warning=eligible_for_security_warning,
        )
        journal_finished = False
        debug_frame_ready = False
        if prepared_observation is not None and operation_error is None:
            if terminal.terminal.error is not None:
                operation_error = terminal.terminal.error
                await self._capture_failure(
                    caller,
                    request.operation,
                    request.arguments,
                    capture_candidate,
                    command,
                    execution_deadline,
                )
            else:
                if request.debug:
                    preview = self._preview_debug_trace(
                        journal_request, terminal.terminal
                    )
                    if preview is not None:
                        encoded = self._debug_terminal_with_fallback(
                            terminal.terminal,
                            preview,
                            workspace_id=caller.workspace_id,
                        )
                        if encoded.output_too_large:
                            assert encoded.terminal.error is not None
                            operation_error = encoded.terminal.error
                            self._record_driver_failure(
                                event_context,
                                request.operation,
                                DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                                SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                            )
                            self._record_warning(
                                WarningKind.OUTPUT_BOUND, event_context
                            )
                            no_debug_frame = encode_frame(encoded.terminal.to_message())
                            terminal = _EncodedTerminal(
                                encoded.terminal,
                                no_debug_frame,
                                encoded.debug,
                                eligible_for_security_warning=False,
                            )
                            await self._capture_failure(
                                caller,
                                request.operation,
                                request.arguments,
                                capture_candidate,
                                command,
                                execution_deadline,
                            )
                        else:
                            terminal = _EncodedTerminal(
                                terminal.terminal,
                                terminal.frame,
                                encoded.debug,
                                eligible_for_security_warning=terminal.eligible_for_security_warning,
                            )
                            debug_frame_ready = True
                if operation_error is None:
                    try:
                        self._observations.publish(prepared_observation)
                    except ObservationEngineError as error:
                        operation_error = self._protocol_error_for_observation(error)
                        debug_frame_ready = False
                        if error.code is ObservationErrorCode.BROWSER_CRASHED:
                            (
                                browser_unhealthy,
                                probed_generation,
                            ) = await self._confirm_suspect_failure(
                                event_context,
                                request.operation,
                                DiagnosticStage.TRANSPORT,
                                SanitizedCause.ENGINE_TRANSPORT_FAILURE,
                            )
                        await self._capture_failure(
                            caller,
                            request.operation,
                            request.arguments,
                            capture_candidate,
                            command,
                            execution_deadline,
                        )
                        terminal = self._normalize_terminal(
                            caller,
                            TerminalResult(
                                request.request_id,
                                error=operation_error,
                                warnings=terminal.terminal.warnings,
                            ),
                            journal_request=journal_request,
                            eligible_for_security_warning=terminal.eligible_for_security_warning,
                        )
                    else:
                        if debug_frame_ready:
                            self._finish_request_journal(
                                journal_request, terminal.terminal
                            )
                            terminal = self._attach_debug_trace(
                                terminal, journal_request
                            )
                            journal_finished = True
        if not journal_finished:
            self._finish_request_journal(journal_request, terminal.terminal)
        if progress.page_seen is not None and terminal.terminal.succeeded:
            self._handed_back_tabs.discard(progress.page_seen)
        if not terminal.terminal.succeeded:
            self._claims.undeliver(caller.workspace_id, late_downloads)
        if browser_unhealthy:
            self._mark_browser_unhealthy(
                event_context,
                BROWSER_CRASHED if operation_error is None else operation_error.code,
                probed_generation,
            )
            await self._await_immediate_restart(event_context, request.operation)
        if debug_frame_ready:
            return terminal
        return self._attach_debug_trace(terminal, journal_request)

    @staticmethod
    def _deadline_error(
        command: Command | None, visible_input: _VisibleInputState
    ) -> ProtocolError:
        code = (
            UNKNOWN_OUTCOME
            if command is not None and _action_may_have_started(command, visible_input)
            else WAIT_TIMEOUT
        )
        detail = (
            command.wait_timeout_detail
            if code == WAIT_TIMEOUT
            and command is not None
            and command.wait_timeout_detail is not None
            else _EXECUTION_TIMEOUT_DETAIL
        )
        return ProtocolError(code, detail)

    async def _confirm_suspect_failure(
        self,
        event_context: EventContext | None,
        operation: str,
        stage: DiagnosticStage,
        cause: SanitizedCause,
    ) -> tuple[bool, int]:
        unhealthy, generation = await self._browser_failure_is_confirmed()
        if unhealthy:
            self._record_driver_failure(event_context, operation, stage, cause)
        else:
            self._record_driver_failure(
                event_context,
                operation,
                DiagnosticStage.TRANSPORT,
                SanitizedCause.ENGINE_PAGE_FAILURE,
            )
        return unhealthy, generation

    def _workspace_command_lock(self, workspace_id: str) -> asyncio.Lock:
        return self._workspace_command_locks.setdefault(workspace_id, asyncio.Lock())

    def _drain_warnings(self, workspace_id: str) -> tuple[Mapping[str, object], ...]:
        self._queue_view_fallbacks(workspace_id)
        warnings = self._workspace_warnings.get(workspace_id)
        if not warnings:
            return ()
        drained = tuple(warnings)
        warnings.clear()
        return drained

    def _requeue_warnings(
        self, workspace_id: str, warnings: tuple[Mapping[str, object], ...]
    ) -> None:
        kept = [
            dict(warning)
            for warning in reversed(warnings)
            if warning.get("code") != SECURITY_UPDATE_PENDING
        ]
        if not kept:
            return
        queue = self._workspace_warnings.setdefault(workspace_id, deque())
        queue.extendleft(kept)

    async def _page_opened(self, event: DriverPageOpened) -> None:
        overflow = await self._tabs.page_opened(event)
        if overflow is None:
            snapshots = await self._tabs.snapshots()
            opened = next(
                (item for item in snapshots if item.tab.tab_id == event.tab.tab_id),
                None,
            )
            if opened is not None:
                self._record_ownership(
                    OwnershipKind.TAB_OPENED, None, workspace_id=opened.owner
                )
            return
        detail = (
            f"popup {overflow.tab_id} from {overflow.opener_tab_id} was closed "
            f"because the session already owns "
            f"{overflow.limit} tabs"
        )
        warning: dict[str, object] = {
            "code": POPUP_CLOSED_TAB_LIMIT,
            "detail": detail,
            "tab_id": overflow.tab_id,
            "opener_tab_id": overflow.opener_tab_id,
            "limit": overflow.limit,
        }
        self._workspace_warnings.setdefault(overflow.workspace_id, deque()).append(
            warning
        )
        self._record_warning(
            WarningKind.POPUP_LIMIT,
            None,
            workspace_id=overflow.workspace_id,
        )

    async def _workspace_tab(
        self,
        caller: SessionIdentity,
        requested_tab_id: object | None,
        load: TabLoad = TabLoad.RESTORED,
    ) -> tuple[str, DriverTab]:
        workspace = cast("SessionIdentity", caller)
        return workspace.workspace_id, await self._tabs.resolve(
            workspace.workspace_id, requested_tab_id, load=load
        )

    def _refuse_handed_over_tab(
        self, workspace_id: str, command: Command, arguments: Mapping[str, object]
    ) -> None:
        if not self._handoffs or command.operation in _HANDOFF_OPERATIONS:
            return
        requested = arguments.get("tab_id")
        if requested is None and CommonOption.TAB in command.accepted_common_options:
            requested = self._tabs.current_tab_id(workspace_id)
        if requested is None:
            return
        key = WorkspaceTabKey(workspace_id, str(requested))
        handed_over = self._handoffs.get(key)
        if handed_over is not None:
            raise ProtocolError(
                TAB_HANDED_OVER,
                f"tab {key.tab_id} is with the person until you take it back, or "
                f"until its timeout ends the handoff {self._ending_time(handed_over)}"
                "; if you have not yet given them its link, run handoff again for "
                "it, then end your turn and wait for their reply in chat; take the "
                f"tab back with {self._take_back_invocation(key)} only after they "
                "reply, and work in another tab meanwhile"
                f"{self._fallback_note(handed_over)}",
            )

    def _fallback_note(self, handed_over: _HandedOver) -> str:
        fallback = handed_over.handoff.view_fallback
        if fallback is None:
            return ""
        handed_over.told_fallback = fallback
        return f"; {view_fallback_detail(fallback, link_open=True)}"

    def _queue_view_fallbacks(self, workspace_id: str) -> None:
        for key, handed_over in self._handoffs.items():
            fallback = handed_over.handoff.view_fallback
            if (
                key.workspace_id != workspace_id
                or fallback is None
                or handed_over.handoff.ending.done()
                or handed_over.told_fallback == fallback
            ):
                continue
            handed_over.told_fallback = fallback
            self._workspace_warnings.setdefault(workspace_id, deque()).append(
                {
                    "code": HANDOFF_VIEW_FELL_BACK,
                    "detail": (
                        f"tab {key.tab_id}: "
                        f"{view_fallback_detail(fallback, link_open=True)}"
                    ),
                }
            )

    def _end_handoffs(
        self, matches: Callable[[WorkspaceTabKey], bool] = lambda key: True
    ) -> None:
        for key, handed_over in tuple(self._handoffs.items()):
            if matches(key):
                handed_over.handoff.finish(HandoffOutcome.CLOSED)
        for key in tuple(self._ended_handoffs):
            if matches(key):
                self._ended_handoffs[key] = _EndedHandoff(HandoffOutcome.CLOSED)

    async def _settle_handoffs(self) -> None:
        returns = [handed_over.returned for handed_over in self._handoffs.values()]
        await asyncio.gather(*returns, return_exceptions=True)

    async def _hand_off(
        self,
        target: _WorkspaceActionTarget,
        reason: str,
        timeout_ms: int,
        event_context: EventContext | None,
    ) -> Mapping[str, object]:
        key = target.key
        already = self._handoffs.get(key)
        if already is not None:
            return self._handoff_report(key, already, repeated=True)
        refusal = self._handoff_server.refusal()
        if refusal is not None:
            raise ProtocolError(UNSUPPORTED_OPERATION, refusal)
        if self._driver.held_pointer(key.tab_id) is not None:
            raise ProtocolError(INVALID_TARGET, _HELD_BUTTON_DETAIL)
        url = await self._driver.get_url(key.tab_id)
        handoff = Handoff(key.tab_id, _handoff_site(url), reason, self._clock.time)
        ends_at = self._wall_clock() + timedelta(milliseconds=timeout_ms)
        self._ended_handoffs.pop(key, None)
        self._record_handoff(HandoffPhase.STARTED, event_context, key.workspace_id)
        handed_over = _HandedOver(
            handoff,
            ends_at,
            asyncio.ensure_future(
                self._return_after_handoff(key, handoff, timeout_ms / 1000)
            ),
            event_context,
        )
        self._handoffs[key] = handed_over
        try:
            await self._handoff_server.admit(handoff)
        except BaseException:
            handoff.finish(HandoffOutcome.CLOSED)
            await asyncio.gather(handed_over.returned, return_exceptions=True)
            self._ended_handoffs.pop(key, None)
            raise
        return self._handoff_report(key, handed_over, repeated=False)

    async def _return_after_handoff(
        self, key: WorkspaceTabKey, handoff: Handoff, seconds: float
    ) -> None:
        try:
            with contextlib.suppress(TimeoutError):
                await run_within(self._clock, asyncio.shield(handoff.ending), seconds)
            handoff.finish(HandoffOutcome.TIMED_OUT)
        finally:
            handoff.finish(HandoffOutcome.CLOSED)
            handed_over = self._handoffs[key]
            try:
                with contextlib.suppress(Exception):
                    await self._handoff_server.revoke(handoff)
            finally:
                del self._handoffs[key]
                self._note_session_activity()
                self._return_handed_over_tab(key)
                outcome = handoff.ending.result()
                if outcome is not HandoffOutcome.TAKEN_BACK:
                    self._ended_handoffs[key] = _EndedHandoff(
                        outcome, handoff.view_fallback
                    )
                self._record_handoff(
                    HandoffPhase(outcome.value), handed_over.context, key.workspace_id
                )

    def _handoff_target(
        self, workspace_id: str, requested: object | None
    ) -> WorkspaceTabKey:
        if requested is not None:
            return WorkspaceTabKey(workspace_id, str(requested))
        current = self._tabs.current_tab_id(workspace_id)
        if current is not None:
            key = WorkspaceTabKey(workspace_id, current)
            if key in self._handoffs or key in self._ended_handoffs:
                return key
        held = {
            key
            for key in (*self._handoffs, *self._ended_handoffs)
            if key.workspace_id == workspace_id
        }
        if len(held) == 1:
            return held.pop()
        return WorkspaceTabKey(workspace_id, current or "")

    async def _take_back(
        self,
        caller: SessionIdentity,
        requested: object | None,
        event_context: EventContext | None,
    ) -> Mapping[str, object]:
        key = self._handoff_target(caller.workspace_id, requested)
        handed_over = self._handoffs.get(key)
        if (
            handed_over is not None
            and not handed_over.handoff.ending.done()
            and handed_over.handoff.active(self._person_active_seconds)
        ):
            raise ProtocolError(
                TAB_HANDED_OVER,
                f"the person is still using tab {key.tab_id}: they sent input to it "
                f"in the last {self._person_active_seconds:g} seconds; do not take "
                "it back now and do not retry; end your turn and wait for their "
                "reply in chat, then take it back once"
                f"{self._fallback_note(handed_over)}",
            )
        if handed_over is not None:
            handed_over.context = event_context
            handed_over.handoff.finish(HandoffOutcome.TAKEN_BACK)
            await asyncio.shield(handed_over.returned)
        ended = self._ended_handoffs.pop(key, None)
        if handed_over is not None:
            ended = _EndedHandoff(
                handed_over.handoff.ending.result(), handed_over.handoff.view_fallback
            )
        if ended is None:
            raise ProtocolError(
                NOT_FOUND,
                f"tab {key.tab_id or 'current'} is not handed over and no handoff "
                "of it is left to take back",
            )
        outcome = ended.outcome
        if outcome is HandoffOutcome.CLOSED:
            return {
                "tab_id": key.tab_id,
                "outcome": outcome.value,
                "detail": "the tab closed or the browser stopped during the handoff",
                "recovery": [command_invocation("tab.list")],
            }
        returned = DriverTab(
            key.tab_id,
            await self._driver.get_url(key.tab_id),
            await self._driver.get_title(key.tab_id),
        )
        await self._tabs.record_navigation(key.workspace_id, returned)
        current = self._tabs.current_tab_id(key.workspace_id) == key.tab_id
        result: dict[str, object] = {
            "tab_id": key.tab_id,
            "outcome": outcome.value,
            "url": returned.url,
            "title": returned.title,
            "recovery": [tab_invocation("page.read", None if current else key.tab_id)],
        }
        result.update(_view_fallback_fields(ended.view_fallback, link_open=False))
        return result

    def _ending_time(self, handed_over: _HandedOver) -> str:
        left = handed_over.ends_at - self._wall_clock()
        minutes = math.ceil(max(0.0, left.total_seconds()) / 60)
        stamp = handed_over.ends_at.astimezone(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
        return f"at {stamp}, in {minutes} minute{'' if minutes == 1 else 's'}"

    def _take_back_invocation(self, key: WorkspaceTabKey) -> str:
        current = self._tabs.current_tab_id(key.workspace_id) == key.tab_id
        return tab_invocation(TAKE_BACK_OPERATION, None if current else key.tab_id)

    def _handoff_report(
        self, key: WorkspaceTabKey, handed_over: _HandedOver, *, repeated: bool
    ) -> Mapping[str, object]:
        handoff = handed_over.handoff
        entry = self._handoff_server.entry(handoff)
        result: dict[str, object] = {
            "tab_id": key.tab_id,
            "ends_at": handed_over.ends_at.astimezone(UTC).strftime(
                "%Y-%m-%dT%H:%M:%SZ"
            ),
            "ends": self._ending_time(handed_over),
            "viewing": self._handoff_server.viewing(handoff),
        }
        if repeated:
            result["already_handed_over"] = True
        if entry.link is not None:
            result["link"] = entry.link
            result["next"] = _HANDOFF_LINK_NEXT
        else:
            result["unavailable"] = entry.unavailable or _VIEW_UNAVAILABLE
            result["next"] = _HANDOFF_UNAVAILABLE_NEXT
            current = self._tabs.current_tab_id(key.workspace_id) == key.tab_id
            result["handoff_again"] = tab_invocation(
                HANDOFF_OPERATION, None if current else key.tab_id
            )
        result["take_back"] = self._take_back_invocation(key)
        if entry.warning is not None:
            result["view_warning"] = entry.warning
        if handoff.view_fallback is not None:
            handed_over.told_fallback = handoff.view_fallback
        result.update(_view_fallback_fields(handoff.view_fallback, link_open=True))
        return result

    def _view_status(self) -> Mapping[str, object]:
        status = self._handoff_server.status()
        report = "\n".join(
            f"{name}: {'yes' if value is True else 'no' if value is False else value}"
            for name, value in status.items()
        )
        return {**status, "report": report}

    def _return_handed_over_tab(self, key: WorkspaceTabKey) -> None:
        self._observations.invalidate_tab(key.workspace_id, key.tab_id)
        self._forget_look_frames(lambda look: look[1] == key.tab_id)
        self._modals.forget_tab(key.tab_id)
        self._forget_dialog_baselines(lambda baseline: baseline[1] == key.tab_id)
        self._reader.forget(key.workspace_id)
        self._handed_back_tabs.add(key)

    def _record_handoff(
        self, phase: HandoffPhase, base: EventContext | None, workspace_id: str
    ) -> None:
        self._record_event(
            HandoffEvent(
                self._event_context_for_scope(base, workspace_id=workspace_id), phase
            )
        )

    @staticmethod
    def _note_page_seen(
        progress: _RequestProgress | None,
        command: Command,
        arguments: Mapping[str, object],
        key: WorkspaceTabKey,
    ) -> None:
        if progress is not None and command.lifts_handoff_block(arguments):
            progress.page_seen = key

    def _require_observation_after_handoff(self, key: WorkspaceTabKey) -> None:
        if key in self._handed_back_tabs:
            raise ProtocolError(BROWSER_STATE_CHANGED, _HANDED_BACK_TAB_DETAIL)

    async def _resolve_workspace_action_target(
        self,
        caller: SessionIdentity,
        requested_tab_id: object | None,
        load: TabLoad = TabLoad.RESTORED,
    ) -> _WorkspaceActionTarget:
        workspace_id, tab = await self._workspace_tab(caller, requested_tab_id, load)
        return _WorkspaceActionTarget(
            key=WorkspaceTabKey(workspace_id, tab.tab_id),
            tab=tab,
        )

    async def _record_navigation(
        self, workspace_id: str, tab: DriverTab
    ) -> Mapping[str, object]:
        await self._tabs.record_navigation(workspace_id, tab)
        return {
            "tab_id": tab.tab_id,
            "final_url": tab.url,
            "title": tab.title,
            **await self._shown_file(tab.tab_id),
        }

    async def _shown_file(self, tab_id: str) -> Mapping[str, object]:
        shown = await self._driver.shown_file(tab_id)
        return {} if shown is None else {"file": shown_file_entry(shown)}

    async def _listed_file(self, tab_id: str, loaded: bool) -> Mapping[str, object]:
        if not loaded:
            return {}
        try:
            return await self._shown_file(tab_id)
        except ProtocolError:
            return {}

    async def _record_settled_navigation(
        self, workspace_id: str, tab: DriverTab
    ) -> Mapping[str, object]:
        cleared, unresolved = await self._clear_challenge(tab)
        if unresolved is None:
            try:
                await self._driver.settle(
                    cleared.tab_id,
                    quiet_ms=CHANGE_REPORT_LIMITS.quiet_ms,
                    timeout_ms=engine_timeout_ms(CHANGE_REPORT_LIMITS.settle_ms),
                )
            except ProtocolError as error:
                if error.code != BROWSER_PAGE:
                    raise
        recorded = await self._record_navigation(workspace_id, cleared)
        if unresolved is not None:
            raise unresolved
        return recorded

    async def _clear_challenge(
        self, tab: DriverTab
    ) -> tuple[DriverTab, ProtocolError | None]:
        landing = self._page_loads.landed(tab.tab_id)
        settled = await self._challenges.settle(tab.tab_id, landing)
        resolution = settled.resolution
        blocked_site = registrable_site(tab.url) if settled.blocked else None
        if blocked_site is not None:
            return tab, SiteBlocked(
                blocked_site, self._pacing.challenged(blocked_site).reopens_at
            )
        if resolution is None:
            if not settled.left_consent_wall:
                return tab, None
            return DriverTab(
                tab.tab_id,
                await self._driver.get_url(tab.tab_id),
                await self._driver.get_title(tab.tab_id),
            ), None
        self._page_loads.resolved(tab.tab_id, resolution)
        unresolved = None
        site = registrable_site(resolution.url)
        if resolution.outcome is ChallengeOutcome.UNRESOLVED and site is not None:
            unresolved = ChallengeNeedsHuman(
                resolution, site, self._pacing.challenged(site).reopens_at
            )
        current = DriverTab(
            tab.tab_id,
            await self._driver.get_url(tab.tab_id),
            await self._driver.get_title(tab.tab_id),
        )
        return current, unresolved

    @staticmethod
    def _protocol_error_for_observation(error: ObservationEngineError) -> ProtocolError:
        if error.code is ObservationErrorCode.OBSERVATION_FAILED:
            return ProtocolError(
                error.code.value,
                error.detail
                if error.detail in {PAGE_NOT_OBSERVABLE_DETAIL, VIEWER_DETAIL}
                else "captured observation data was malformed",
            )
        if error.code is ObservationErrorCode.BROWSER_CRASHED:
            return ProtocolError(error.code.value, "browser observation failed")
        if error.code is ObservationErrorCode.BROWSER_STATE_CHANGED:
            return ProtocolError(
                error.code.value, _PAGE_CHANGED_DURING_OBSERVATION_DETAIL
            )
        if error.code is ObservationErrorCode.OUTPUT_TOO_LARGE:
            detail = (
                "full output exceeds the 16 MiB ceiling; narrow the request"
                if "full-output" in error.detail
                else _FRAME_OUTPUT_TOO_LARGE_DETAIL
            )
            return ProtocolError(error.code.value, detail)
        if error.code is ObservationErrorCode.BROWSER_PAGE:
            return ProtocolError(error.code.value, BROWSER_PAGE_DETAIL)
        if error.code is ObservationErrorCode.STALE_REF:
            return ProtocolError(error.code.value, "ref is stale")
        if error.code is ObservationErrorCode.NOT_FOUND:
            return ProtocolError(error.code.value, "ref was not found")
        return ProtocolError(BROWSER_CRASHED, "browser observation failed")

    async def _run_scoped_ref(
        self,
        workspace_id: str,
        tab_id: str,
        public_ref: str,
        drive: Callable[[object], Awaitable[_ScopedResult]],
        *,
        replace_stale_before: _VisibleInputState | None = None,
    ) -> _ScopedResult:
        try:
            target = self._observations.resolve(workspace_id, tab_id, public_ref)
        except ObservationEngineError as error:
            superseded = (
                await self._superseded_error(workspace_id, tab_id, public_ref)
                if error.code is ObservationErrorCode.STALE_REF
                else None
            )
            raise (superseded or self._protocol_error_for_observation(error)) from None
        try:
            try:
                return await drive(target)
            except (ObservationEngineError, ProtocolError) as error:
                stale = (
                    error.code is ObservationErrorCode.STALE_REF
                    if isinstance(error, ObservationEngineError)
                    else error.code == STALE_REF
                )
                if (
                    not stale
                    or replace_stale_before is None
                    or replace_stale_before.started
                ):
                    raise
            target = await self._replacement_target(
                workspace_id, tab_id, public_ref, target
            )
            return await drive(target)
        except ObservationEngineError as error:
            if error.code is ObservationErrorCode.STALE_REF:
                self._observations.expire_ref(workspace_id, tab_id, public_ref)
            raise self._protocol_error_for_observation(error) from None
        except ProtocolError as error:
            if error.code == STALE_REF:
                self._observations.expire_ref(workspace_id, tab_id, public_ref)
            raise

    async def _superseded_error(
        self, workspace_id: str, tab_id: str, public_ref: str
    ) -> ProtocolError | None:
        supersession = self._observations.superseded(workspace_id, tab_id, public_ref)
        if supersession is None:
            return None
        detail = f"ref is stale: a later {supersession.observation} replaced it"
        current = await self._ref_now(workspace_id, tab_id, supersession.target)
        if current is not None:
            detail += f"; the same element is now {current}"
        return ProtocolError(STALE_REF, detail)

    async def _ref_now(
        self, workspace_id: str, tab_id: str, target: object
    ) -> str | None:
        try:
            return await self._current_ref_of(workspace_id, tab_id, target)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return None

    async def _current_ref_of(
        self, workspace_id: str, tab_id: str, target: object
    ) -> str | None:
        active = self._observations.active_refs(workspace_id, tab_id)
        listed = list(active)
        if listed:
            matches = await self._driver.same_elements(
                tab_id, [active[ref] for ref in listed], [target]
            )
            if matches and matches[0] is not None:
                return listed[matches[0]]
        survey = await self._observations.survey(workspace_id, tab_id)
        present = [element for element in survey.elements if element.target is not None]
        if not present:
            return None
        matches = await self._driver.same_elements(
            tab_id, [element.target for element in present], [target]
        )
        if not matches or matches[0] is None:
            return None
        return self._observations.attach(
            workspace_id, tab_id, survey.token, [present[matches[0]]]
        )[0]

    async def _replacement_target(
        self, workspace_id: str, tab_id: str, public_ref: str, stale_target: object
    ) -> object:
        detached = ProtocolError(STALE_REF, "element is detached")
        try:
            replacement = await self._observations.replacement_for(
                workspace_id,
                tab_id,
                public_ref,
                stale_target,
                listing_limit=CHANGE_REPORT_LIMITS.max_elements,
            )
        except ObservationEngineError:
            raise detached from None
        if replacement.target is not None:
            return replacement.target
        if not replacement.listed:
            raise detached
        controls = []
        for listed_ref, element in replacement.listed:
            name = element.descriptor.name
            quoted = "" if name is None else " " + json.dumps(name, ensure_ascii=False)
            controls.append(f"{listed_ref or '-'} {element.descriptor.role}{quoted}")
        raise ProtocolError(
            STALE_REF,
            "element was replaced and no single match remains; current controls: "
            + "; ".join(controls),
        )

    async def _inspect_element(
        self,
        workspace_id: str,
        tab_id: str,
        public_ref: str,
        kind: ElementInspectionKind,
        *,
        attribute_name: str | None = None,
    ) -> DriverElementInspection:
        try:
            inspection = await self._run_scoped_ref(
                workspace_id,
                tab_id,
                public_ref,
                lambda target: self._driver.inspect_element(
                    tab_id,
                    target=target,
                    kind=kind,
                    attribute_name=attribute_name,
                ),
            )
        except (ProtocolError, DeadlineExpired):
            raise
        except Exception as error:
            raise ProtocolError(BROWSER_CRASHED, "element inspection failed") from error
        if not isinstance(
            inspection,
            (
                DriverElementTextInspection,
                DriverElementValueInspection,
                DriverElementAttributeInspection,
                DriverElementAttributeMissing,
            ),
        ) or not isinstance(inspection.input_type, (str, type(None))):
            raise ProtocolError(
                OBSERVATION_FAILED,
                "browser driver returned an invalid element inspection",
            )
        input_type = inspection.input_type.lower() if inspection.input_type else None
        if input_type == "hidden" or (
            input_type == "password" and kind is ElementInspectionKind.VALUE
        ):
            raise ProtocolError(
                SENSITIVE_INPUT, "inspection of sensitive input is not allowed"
            )
        return inspection

    async def _typed_value(self, tab_id: str, target: object) -> str | None:
        try:
            inspection = await self._driver.inspect_element(
                tab_id, target=target, kind=ElementInspectionKind.VALUE
            )
        except ProtocolError:
            return None
        if (
            isinstance(inspection, DriverElementValueInspection)
            and inspection.input_type in VALUE_REPORTED_TYPES
        ):
            return inspection.value
        return None

    async def _drive_input(
        self,
        operation: str,
        key: tuple[str, str],
        arguments: Mapping[str, object],
        target: object | None,
        mark_visible_input: VisibleInputMarker,
        *,
        uncovered: Callable[[str, object], Awaitable[None]] | None = None,
    ) -> _DrivenInput:
        workspace_id, tab_id = key
        public_ref = cast("str | None", arguments.get("ref"))
        input_call = _VisibleInputCall(
            target=target,
            mark_visible_input=mark_visible_input,
        )
        hold = arguments.get("hold") is True
        held = self._driver.held_pointer(tab_id)
        continuing = (
            operation == "page.drag"
            and public_ref is None
            and arguments.get("from_point") is None
        )
        if held is not None and not continuing:
            raise ProtocolError(INVALID_TARGET, _HELD_BUTTON_DETAIL)
        if continuing and held is None:
            raise ProtocolError(
                INVALID_TARGET,
                "no drag holds the button; start one with --from X,Y or a @REF",
            )
        if continuing and arguments.get("release") is True:
            pixels = await self._driver.release_drag(
                tab_id, mark_visible_input=mark_visible_input, watch=_VIEWPORT_WATCH
            )
            return _DrivenInput(watched=_VIEWPORT_WATCH, pixels=pixels)
        if continuing:
            assert held is not None
            if arguments.get("to_point") is None:
                offset, nudged = _page_offset(
                    self._latest_look_scale(key), arguments.get("by")
                )
                start = _whole(held)
                await self._driver.drag_held(
                    tab_id,
                    DriverPoint(start.x + offset.x, start.y + offset.y),
                    scroll=None,
                    mark_visible_input=mark_visible_input,
                    hold=hold,
                )
                return _DrivenInput(start=held, nudged=nudged)
            page_look = self._look_frame(key, None, None)
            await self._driver.drag_held(
                tab_id,
                _whole(self._image_point(page_look, arguments.get("to_point"))),
                scroll=page_look.scroll,
                mark_visible_input=mark_visible_input,
                hold=hold,
            )
            return _DrivenInput(page_look, held)
        if operation == "page.click":
            if target is None:
                page_look = self._look_frame(key, None, None)
                point = self._image_point(page_look, arguments.get("at"))
                watched = DriverBox(
                    point.x - _CLICK_WATCH_PX,
                    point.y - _CLICK_WATCH_PX,
                    2 * _CLICK_WATCH_PX,
                    2 * _CLICK_WATCH_PX,
                )
                pixels = await self._driver.click_at(
                    tab_id,
                    point,
                    scroll=page_look.scroll,
                    mark_visible_input=mark_visible_input,
                    watch=watched,
                )
                return _DrivenInput(page_look, watched=watched, pixels=pixels)
            if arguments.get("at") is None:
                await self._driver.click(tab_id, **input_call)
                return _DrivenInput()
            frame = self._look_frame(key, public_ref, target)
            await self._driver.click(
                tab_id, point=self._image_point(frame, arguments["at"]), **input_call
            )
            return _DrivenInput(frame)
        elif operation == "page.drag" and target is None:
            page_look = self._look_frame(key, None, None)
            start = _whole(self._image_point(page_look, arguments.get("from_point")))
            nudged = False
            if arguments.get("to_point") is None:
                offset, nudged = _page_offset(page_look.scale, arguments.get("by"))
                end = DriverPoint(start.x + offset.x, start.y + offset.y)
            else:
                end = _whole(self._image_point(page_look, arguments.get("to_point")))
            await self._driver.drag_at(
                tab_id,
                start,
                end,
                scroll=page_look.scroll,
                mark_visible_input=mark_visible_input,
                hold=hold,
            )
            return _DrivenInput(page_look, start, nudged=nudged)
        elif operation == "page.drag":
            assert public_ref is not None
            source_frame = (
                None
                if arguments.get("from_point") is None
                else self._look_frame(key, public_ref, target)
            )
            source_point = (
                None
                if source_frame is None
                else self._image_point(source_frame, arguments["from_point"])
            )
            destination_ref = cast("str | None", arguments.get("to_ref"))
            if destination_ref is None:
                offset_frame = source_frame or self._offset_frame(
                    key, public_ref, target
                )
                offset, nudged = _page_offset(offset_frame.scale, arguments.get("by"))
                await self._driver.drag(
                    tab_id,
                    source_point=source_point,
                    offset=offset,
                    hold=hold,
                    **input_call,
                )
                return _DrivenInput(offset_frame, nudged=nudged, travel=offset)
            destination_frame: _LookFrame | None = None

            async def drop_on(destination: object) -> None:
                nonlocal destination_frame
                if uncovered is not None:
                    await uncovered(cast("str", destination_ref), destination)
                destination_point: DriverPoint | None = None
                if arguments.get("to_point") is not None:
                    destination_frame = self._look_frame(
                        key, destination_ref, destination
                    )
                    destination_point = self._image_point(
                        destination_frame, arguments["to_point"]
                    )
                await self._driver.drag(
                    tab_id,
                    source_point=source_point,
                    destination=destination,
                    destination_point=destination_point,
                    hold=hold,
                    **input_call,
                )

            await self._run_scoped_ref(workspace_id, tab_id, destination_ref, drop_on)
            return _DrivenInput(source_frame or destination_frame)
        elif operation == "page.hover":
            await self._driver.hover(tab_id, **input_call)
        elif operation == "page.check":
            await self._driver.check(tab_id, **input_call)
        elif operation == "page.uncheck":
            await self._driver.uncheck(tab_id, **input_call)
        elif operation == "page.fill":
            return _DrivenInput(
                replacement=await self._driver.fill(
                    tab_id, cast("str", arguments["text"]), **input_call
                )
            )
        elif operation == "page.type":
            return _DrivenInput(
                replacement=await self._driver.type_text(
                    tab_id, cast("str", arguments["text"]), **input_call
                )
            )
        elif operation == "page.press":
            await self._driver.press(
                tab_id, cast("str", arguments["key"]), **input_call
            )
        elif operation == "page.select":
            await self._driver.select(
                tab_id, cast("str", arguments["value"]), **input_call
            )
        elif operation == "page.upload":
            await self._driver.upload(
                tab_id, self._upload_file(arguments["file"]), **input_call
            )
        elif operation == "page.scroll":
            return _DrivenInput(
                scroll=await self._driver.scroll(
                    tab_id,
                    ScrollDirection(cast("str", arguments["direction"])),
                    cast("int", arguments["pixels"]),
                    **input_call,
                )
            )
        else:
            raise RuntimeError(f"input command {operation!r} has no driver dispatch")
        return _DrivenInput()

    def _upload_file(self, value: object) -> UploadFile:
        upload = cast("Mapping[str, object]", value)
        if is_within(str(upload["path"]), self._protected_paths):
            raise ProtocolError(
                SENSITIVE_INPUT, "files holding betake's own state cannot be uploaded"
            )
        try:
            return decode_upload(upload)
        except ValueError as error:
            raise ProtocolError(INVALID_REQUEST, str(error)) from None

    async def _run_action(
        self,
        action_target: _WorkspaceActionTarget,
        public_ref: str | None,
        drive: Callable[[object | None], Awaitable[None]],
        visible_input: _VisibleInputState,
    ) -> Mapping[str, object]:
        try:
            if public_ref is None:
                await drive(None)
            else:
                await self._run_scoped_ref(
                    action_target.key.workspace_id,
                    action_target.key.tab_id,
                    public_ref,
                    drive,
                    replace_stale_before=visible_input,
                )
        except (ProtocolError, DeadlineExpired):
            raise
        except Exception as error:
            if not visible_input.started:
                raise _AutomaticRecoveryOperationError(
                    BROWSER_CRASHED,
                    "action failed before visible input started",
                ) from error
            raise _AutomaticRecoveryOperationError(
                UNKNOWN_OUTCOME,
                "action outcome is unknown; inspect page state before continuing",
            ) from error
        return {}

    async def _check_modals(
        self,
        workspace_id: str,
        tab_id: str,
        *,
        dismiss: bool = True,
        acting_on: object | None = None,
    ) -> ModalCheck:
        if self._driver.open_dialog(tab_id) is not None:
            return ModalCheck()
        allowed = WorkspaceTabKey(workspace_id, tab_id) not in (self._handed_back_tabs)
        try:
            return await self._modals.before(
                workspace_id,
                tab_id,
                dismiss=dismiss and allowed,
                acting_on=acting_on,
            )
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return ModalCheck()

    def _ref_target(
        self, workspace_id: str, tab_id: str, public_ref: str | None
    ) -> object | None:
        if public_ref is None:
            return None
        try:
            return self._observations.resolve(workspace_id, tab_id, public_ref)
        except ObservationEngineError:
            return None

    async def _modal_close_ref(
        self, workspace_id: str, tab_id: str, modal: Modal
    ) -> str | None:
        try:
            return await self._modals.close_ref(workspace_id, tab_id, modal)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return None

    async def _modal_hides(self, tab_id: str, modal: Modal, target: object) -> bool:
        try:
            return await self._modals.hides(tab_id, modal, target)
        except DeadlineExpired:
            raise
        except Exception:  # noqa: BLE001
            return False

    async def _name_blocking_modal(
        self, workspace_id: str, error: ProtocolError
    ) -> ProtocolError:
        checked = self._modals.checked(workspace_id)
        if checked is None or self._browser_state is not BrowserState.RUNNING:
            return error
        tab_id, modal = checked
        if self._driver.open_dialog(tab_id) is not None:
            return error
        close_ref: str | None = None
        try:
            with engine_deadline(Deadline(self._clock, _MODAL_EXPLANATION_MS)):
                modal = await run_within(
                    self._clock,
                    self._modals.inspect(workspace_id, tab_id),
                    _MODAL_EXPLANATION_MS / 1000,
                )
                if modal is not None:
                    close_ref = await run_within(
                        self._clock,
                        self._modals.close_ref(workspace_id, tab_id, modal),
                        _MODAL_EXPLANATION_MS / 1000,
                    )
        except Exception:  # noqa: BLE001, S110
            pass
        if modal is None:
            return error
        return ProtocolError(
            error.code,
            f"{error.detail}; {modal_notice(describe_modal(modal, close_ref))}",
        )

    async def _modal_notice(
        self, workspace_id: str, tab_id: str, check: ModalCheck
    ) -> dict[str, object]:
        notice: dict[str, object] = {}
        if check.dismissed:
            notice["modal_dismissed"] = [
                describe_dismissed(modal) for modal in check.dismissed
            ]
        if check.open is not None:
            notice["modal"] = describe_modal(
                check.open,
                await self._modal_close_ref(workspace_id, tab_id, check.open),
            )
        return notice

    async def _with_modal_notice[Prepared: (PreparedSnapshot, PreparedFind)](
        self, prepared: Prepared, check: ModalCheck
    ) -> Prepared:
        extra: dict[str, object] = {}
        if check.dismissed:
            extra["modal_dismissed"] = [
                describe_dismissed(modal) for modal in check.dismissed
            ]
        if check.open is not None:
            close_ref: str | None = None
            try:
                prepared, close_ref = await self._modals.include_close(
                    prepared, check.open
                )
            except DeadlineExpired:
                raise
            except Exception:  # noqa: BLE001, S110
                pass
            extra["modal"] = describe_modal(check.open, close_ref)
        if not extra:
            return prepared
        return dataclasses.replace(prepared, extra=extra)

    async def _report_holding_dialogs(
        self,
        action_target: _WorkspaceActionTarget,
        act: Callable[[], Awaitable[object]],
        measured: Callable[[], ActionBaseline],
    ) -> Mapping[str, object]:
        key = (action_target.key.workspace_id, action_target.tab.tab_id)
        began = self._clock.time()
        with self._driver.holding_dialogs(action_target.tab.tab_id):
            await act()
            waited = await self._await_download(action_target.tab.tab_id, began)
            baseline = measured()
            report = await self._action_changes.finish(baseline)
        if waited is not None and waited.loading is not None:
            report = self._with_loading(report, waited.loading)
        report = await self._with_downloads(
            action_target.tab.tab_id, report, action=True
        )
        if "dialog" in report:
            self._dialog_baselines[key] = baseline
        if "scrolled" in report or "scrolled_within" in report:
            self._page_look_scrolled(key)
        return report

    def _with_scroll(
        self,
        key: tuple[str, str],
        report: Mapping[str, object],
        scrolled: DriverScroll,
        arguments: Mapping[str, object],
    ) -> Mapping[str, object]:
        entry: dict[str, object] = {
            "direction": arguments["direction"],
            "moved": scrolled.moved,
        }
        if scrolled.stop is not None:
            entry["asked"] = arguments["pixels"]
            entry["stop"] = scrolled.stop.value
        shown = {name: value for name, value in report.items() if name != "no_effect"}
        if scrolled.moved > 0:
            self._page_look_scrolled(key)
            shown["changed"] = True
        shown["scroll"] = entry
        return shown

    @staticmethod
    def _with_loading(report: Mapping[str, object], url: str) -> Mapping[str, object]:
        if not _PAGE_LEFT_KEYS.isdisjoint(report):
            return report
        shown = {name: value for name, value in report.items() if name != "no_effect"}
        return {**shown, "changed": True, LOADING_KEY: {"url": url}}

    async def _await_download(self, tab_id: str, began: float) -> DownloadWait | None:
        try:
            return await self._driver.await_download(
                tab_id,
                since_ms=math.ceil((self._clock.time() - began) * 1000),
                timeout_ms=min(DOWNLOAD_START_WAIT_MS, engine_timeout_ms() // 3),
            )
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001
            return None

    def _note_tab_action(
        self, workspace_id: str, command: Command, arguments: Mapping[str, object]
    ) -> None:
        if (
            command.kind is not CommandKind.ACTION
            or CommonOption.TAB not in command.accepted_common_options
        ):
            return
        tab_id = arguments.get("tab_id") or self._tabs.current_tab_id(workspace_id)
        if tab_id is not None:
            self._claims.acted(workspace_id, str(tab_id), " ".join(command.path))

    def _collect_downloads_of(
        self, progress: _RequestProgress | None, tab_id: str
    ) -> None:
        if progress is not None:
            progress.download_windows.enter_context(self._claims.collecting(tab_id))

    def _collect_late_downloads(self, unclaimed: Unclaimed) -> None:
        task = asyncio.get_running_loop().create_task(
            self._store_late_downloads(unclaimed)
        )
        self._late_download_tasks.add(task)
        task.add_done_callback(self._late_download_tasks.discard)

    async def _store_late_downloads(self, unclaimed: Unclaimed) -> None:
        try:
            downloads = await self._driver.take_downloads(
                unclaimed.tab_id, timeout_ms=LATE_DOWNLOAD_FINISH_MS
            )
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001
            return
        workspace_id = unclaimed.workspace_id
        if workspace_id is None:
            return
        for download in downloads:
            if not self._claims.has_room(workspace_id, unclaimed.tab_id):
                return
            entry: dict[str, object] = {
                **self._store_download(download),
                "tab_id": unclaimed.tab_id,
            }
            if unclaimed.after is not None:
                entry["after"] = unclaimed.after
            self._claims.arrived(workspace_id, entry)

    async def _with_downloads(
        self, tab_id: str, result: Mapping[str, object], *, action: bool = False
    ) -> Mapping[str, object]:
        downloads = await self._claims.take(tab_id, timeout_ms=engine_timeout_ms() // 2)
        if not downloads:
            return result
        extra: dict[str, object] = {
            "downloads": [self._store_download(download) for download in downloads]
        }
        if action:
            extra["changed"] = True
        return {**result, **extra}

    async def _media_body(
        self, tab_id: str, media: DriverMedia
    ) -> tuple[DriverMediaBody, bool]:
        if media.body is not None:
            return media.body, False
        url = media.url
        if url is None or urlsplit(url).scheme.lower() not in MEDIA_FETCHED_SCHEMES:
            raise ProtocolError(
                NOT_FOUND, "the media has no web address it can be saved from"
            )
        received = await self._driver.received_media(tab_id, url)
        if received is not None:
            return received, False
        try:
            url = canonical_url(url)
        except UnsafeUrl:
            raise ProtocolError(
                NOT_FOUND,
                "the media's web address could reach another site than it names, "
                "so it is not fetched; save another image on the page",
            ) from None
        async with self._paced_navigation(url):
            return await self._driver.request_media(tab_id, url), True

    def _store_media(
        self, media: DriverMedia, body: DriverMediaBody, *, loaded: bool
    ) -> dict[str, object]:
        fetched = media.url is not None and media.body is None
        name, kind = media_file(media.kind, media.url, body)
        if not is_storable(body, kind):
            raise ProtocolError(
                NOT_FOUND,
                f"the {media.kind.value} is not an image file of at most "
                f"{DOWNLOAD_MAX_BYTES // (1024 * 1024)} MiB",
            )
        result: dict[str, object] = {
            "path": self._keep_saved(body.content, name, "media"),
            "name": name,
            "type": kind,
            "size": len(body.content),
            "kind": media.kind.value,
            "loaded": loaded,
        }
        if fetched:
            result["source"] = safe_url(cast("str", media.url))
        return result

    def _store_document(self, shown: DriverShownDocument) -> dict[str, object]:
        body = shown.body
        if shown.state is not ShownDocumentState.KEPT or body is None:
            raise unsaved_document(shown.state)
        name, kind = document_file(shown.url, shown.file_name, body.declared_type)
        return {
            "path": self._keep_saved(body.content, name, DOCUMENT_KIND),
            "name": name,
            "type": kind,
            "size": len(body.content),
            "kind": DOCUMENT_KIND,
            "final_url": shown.url,
        }

    def _keep_saved(self, content: bytes, name: str, kind: str) -> str:
        store = self._download_store
        if store is None:
            raise ProtocolError(UNSUPPORTED_OPERATION, f"{kind} storage is unavailable")
        try:
            artifact_id = store.write(content, name=name)
        except CaptureStoreError:
            self._download_store = None
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"{kind} storage is unavailable"
            ) from None
        self._capture_retention_changed.set()
        return str(store.path_of(artifact_id, name))

    def _store_download(self, download: DownloadedFile) -> dict[str, object]:
        entry: dict[str, object] = {"name": download.name, "type": download.mime_type}
        failure = download.failure
        store = self._download_store
        if failure is None and store is not None:
            try:
                artifact_id = store.write(download.content, name=download.name)
            except CaptureStoreError:
                self._download_store = None
            else:
                self._capture_retention_changed.set()
                return {
                    "path": str(store.path_of(artifact_id, download.name)),
                    **entry,
                    "size": len(download.content),
                }
        return {**entry, "error": (failure or DownloadFailure.UNSTORED).value}

    async def _answer_dialog(
        self,
        action_target: _WorkspaceActionTarget,
        accept: bool,
        text: str | None,
        visible_input: _VisibleInputState,
    ) -> Mapping[str, object]:
        workspace_id, tab_id = action_target.key.workspace_id, action_target.tab.tab_id
        key = (workspace_id, tab_id)
        dialog = self._driver.open_dialog(tab_id)
        if dialog is None:
            self._dialog_baselines.pop(key, None)
            raise ProtocolError(NOT_FOUND, "no dialog is open")
        if text is not None and dialog.kind != "prompt":
            raise ProtocolError(INVALID_TARGET, "only a prompt dialog takes text")
        baseline = self._dialog_baselines.pop(
            key, None
        ) or await self._action_changes.resume(workspace_id, tab_id)

        async def answer(_target: object | None) -> None:
            visible_input.mark_started()
            await self._driver.answer_dialog(tab_id, accept=accept, text=text)

        return await self._report_holding_dialogs(
            action_target,
            lambda: self._run_action(action_target, None, answer, visible_input),
            lambda: baseline,
        )

    async def _dismiss_open_dialogs(
        self, workspace_id: str
    ) -> tuple[Mapping[str, object], ...]:
        dismissed: list[Mapping[str, object]] = []
        for tab_id in await self._tabs.workspace_tab_ids(workspace_id):
            self._dialog_baselines.pop((workspace_id, tab_id), None)
            dialog = self._driver.open_dialog(tab_id)
            if dialog is None:
                continue
            try:
                await self._driver.answer_dialog(tab_id, accept=False)
            except Exception:  # noqa: BLE001, S112
                continue
            dismissed.append(
                {
                    "kind": dialog.kind,
                    "message": clip_text(
                        dialog.message, CHANGE_REPORT_LIMITS.max_text_chars
                    ),
                }
            )
        return tuple(dismissed)

    @staticmethod
    def _output_too_large() -> ProtocolError:
        return ProtocolError(
            OUTPUT_TOO_LARGE,
            "full output exceeds the 16 MiB ceiling; narrow the request",
        )

    def _prepared_result(
        self,
        command: Command,
        arguments: Mapping[str, object],
        prepared: PreparedSnapshot | PreparedFind,
        event_context: EventContext | None,
    ) -> Mapping[str, object]:
        if isinstance(prepared, PreparedSnapshot):
            result: dict[str, object] = {"content": prepared.content}
            truncated = prepared.truncated
            if truncated:
                result.update(
                    {
                        "truncated": True,
                        "returned_bytes": prepared.returned_bytes,
                        "total_bytes": prepared.total_bytes,
                    }
                )
        else:
            result = {"matches": list(prepared.matches)}
            if prepared.has_more:
                result["has_more"] = True
            truncated = False
        result.update(prepared.extra)
        if truncated:
            self._record_warning(WarningKind.OUTPUT_TRUNCATED, event_context)
            result["recovery"] = list(
                bounded_output_recovery(command.operation, arguments)
            )
        return result

    def _apply_output_bound(
        self,
        command: Command,
        arguments: Mapping[str, object],
        result: Mapping[str, object],
        event_context: EventContext | None = None,
    ) -> Mapping[str, object]:
        if command.output_bound is OutputBound.NONE:
            return result
        full = arguments.get("full") is True
        bounded_result = dict(result)
        field = command.output_bound_field
        if field is None:
            raise RuntimeError("bounded command has no declared result field")
        if command.output_bound is OutputBound.CONTENT:
            content = result.get(field)
            if not isinstance(content, str):
                raise RuntimeError(f"bounded content result has no {field!r} string")
            bounded = bound_text(
                content, HARD_OUTPUT_BYTES if full else DEFAULT_CONTENT_BYTES
            )
            if full and bounded.truncated:
                self._record_driver_failure(
                    event_context,
                    command.operation,
                    DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                    SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                )
                self._record_warning(WarningKind.OUTPUT_BOUND, event_context)
                raise self._output_too_large()
            bounded_result[field] = bounded.content
            truncated = bounded.truncated
            if truncated:
                bounded_result.update(
                    {
                        "truncated": True,
                        "returned_bytes": bounded.returned_bytes,
                        "total_bytes": bounded.total_bytes,
                    }
                )
        else:
            items = result.get(field)
            if not isinstance(items, list):
                raise RuntimeError(f"bounded list result has no {field!r} list")
            bounded_items = bound_items(
                items, len(items) if full else DEFAULT_LIST_ITEMS
            )
            if full and bounded_items.total_bytes > HARD_OUTPUT_BYTES:
                self._record_driver_failure(
                    event_context,
                    command.operation,
                    DiagnosticStage.REQUEST_OUTPUT_BOUNDING,
                    SanitizedCause.OUTPUT_LIMIT_EXCEEDED,
                )
                self._record_warning(WarningKind.OUTPUT_BOUND, event_context)
                raise self._output_too_large()
            bounded_result[field] = list(bounded_items.items)
            truncated = bounded_items.truncated
            if truncated:
                bounded_result.update(
                    {
                        "truncated": True,
                        "returned_items": bounded_items.returned_items,
                        "total_items": bounded_items.total_items,
                        "returned_bytes": bounded_items.returned_bytes,
                        "total_bytes": bounded_items.total_bytes,
                    }
                )
        if truncated:
            self._record_warning(WarningKind.OUTPUT_TRUNCATED, event_context)
            bounded_result["recovery"] = list(
                bounded_output_recovery(command.operation, arguments)
            )
        return bounded_result

    def _query_logs(
        self,
        caller: SessionIdentity,
        arguments: Mapping[str, object],
        *,
        limit: int,
        before_sequence: int | None = None,
        ignore_before: bool = False,
    ) -> QueryPage:
        journal = self._journal
        if journal is None:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
        scope = QueryScope.workspace(caller.workspace_id)
        operation = cast("str | None", arguments.get("operation"))
        if operation is not None and command_for_operation(operation) is None:
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"operation {operation!r} is unavailable"
            )
        since_ms = cast("int | None", arguments.get("since_ms"))
        try:
            since = (
                None
                if since_ms is None
                else self._wall_clock() - timedelta(milliseconds=since_ms)
            )
        except OverflowError:
            since = None
        selected_before = (
            None
            if ignore_before
            else (
                before_sequence
                if before_sequence is not None
                else cast("int | None", arguments.get("before_sequence"))
            )
        )
        if selected_before is not None and selected_before > MAX_SQLITE_INTEGER:
            selected_before = None
        query = JournalQuery(
            limit=limit,
            before_sequence=selected_before,
            since=since,
            operation=operation,
            failed_only=arguments.get("failed") is True,
        )
        try:
            return journal.query(scope, query)
        except JournalError:
            self._latch_journal_failure()
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL) from None

    def _logs_have_more(
        self,
        caller: SessionIdentity,
        arguments: Mapping[str, object],
        oldest_sequence: int,
    ) -> bool:
        return bool(
            self._query_logs(
                caller,
                arguments,
                limit=1,
                before_sequence=oldest_sequence,
            ).records
        )

    @staticmethod
    def _log_operation(*, export: bool) -> str:
        return "logs.export" if export else "logs.list"

    @staticmethod
    def _log_recovery(
        operation: str, arguments: Mapping[str, object], before_sequence: int
    ) -> str:
        command = command_for_operation(operation)
        if command is None:
            return ""
        parts = ["betake", *command.path]
        declarations = {argument.name: argument for argument in command.arguments}
        if CommonOption.FULL in command.accepted_common_options:
            declarations["full"] = COMMON_ARGUMENTS[CommonOption.FULL]
        values = dict(arguments)
        values["before_sequence"] = before_sequence
        for name in (
            "session_id",
            "failed",
            "since_ms",
            "operation",
            "before_sequence",
            "full",
        ):
            argument = declarations.get(name)
            value = values.get(name)
            if argument is None or value is None:
                continue
            if argument.kind is ArgumentType.BOOLEAN:
                if value is True:
                    parts.append(argument.flags[0])
                continue
            rendered = (
                f"{value}ms" if argument.kind is ArgumentType.DURATION else str(value)
            )
            try:
                argument.parse_cli_value(rendered)
            except (OverflowError, ValueError):
                continue
            parts.extend((argument.flags[0], rendered))
        return shlex.join(parts)

    def _query_log_projection(
        self,
        caller: SessionIdentity,
        arguments: Mapping[str, object],
        *,
        limit: int,
    ) -> tuple[QueryPage, bool]:
        page = self._query_logs(caller, arguments, limit=limit)
        before = cast("int | None", arguments.get("before_sequence"))
        oldest = page.retained_range.oldest_sequence
        cursor_expired = before is not None and oldest is not None and before < oldest
        if cursor_expired:
            page = self._query_logs(caller, arguments, limit=limit, ignore_before=True)
        return page, cursor_expired

    @staticmethod
    def _retained_range_projection(page: QueryPage) -> dict[str, int | None]:
        return {
            "oldest_sequence": page.retained_range.oldest_sequence,
            "newest_sequence": page.retained_range.newest_sequence,
        }

    def _usage_report(self, arguments: Mapping[str, object]) -> Mapping[str, object]:
        journal = self._journal
        if journal is None or self._journal_failed:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
        since_ms = cast("int", arguments["since_ms"])
        try:
            report = journal.usage_report(-(-since_ms // _MILLISECONDS_PER_DAY))
        except JournalError:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL) from None
        return project_usage_report(report)

    def _detection_report(
        self, arguments: Mapping[str, object]
    ) -> Mapping[str, object]:
        journal = self._journal
        if journal is None or self._journal_failed:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL)
        since_ms = cast("int", arguments["since_ms"])
        try:
            report = journal.page_load_report(
                -(-since_ms // _MILLISECONDS_PER_DAY),
                split_by_launch=arguments.get("by_launch") is True,
            )
        except JournalError:
            raise ProtocolError(JOURNAL_FAILED, _JOURNAL_FAILED_DETAIL) from None
        return {
            **project_report(report),
            "cooldowns": [
                {
                    "site": site,
                    "level": breaker.level,
                    "reopens_at": format_reopen_time(breaker.reopens_at),
                }
                for site, breaker in self._pacing.open_cooldowns()
            ],
        }

    def _list_logs(
        self,
        caller: SessionIdentity,
        arguments: Mapping[str, object],
    ) -> Mapping[str, object]:
        limit = (
            MAX_QUERY_RECORDS
            if arguments.get("full") is True
            else _LOG_LIST_DEFAULT_RECORDS
        )
        page, cursor_expired = self._query_log_projection(
            caller, arguments, limit=limit
        )
        records = [project_record(record) for record in page.records]
        result: dict[str, object] = {
            "records": records,
            "retained_range": self._retained_range_projection(page),
        }
        if cursor_expired:
            result["cursor_expired"] = True
        if page.pruning_occurred:
            result["pruned"] = True
        if (
            page.records
            and len(page.records) == limit
            and self._logs_have_more(caller, arguments, page.records[-1].sequence)
        ):
            next_before = page.records[-1].sequence
            operation = self._log_operation(export=False)
            result.update(
                {
                    "next_before": next_before,
                    "recovery": [self._log_recovery(operation, arguments, next_before)],
                }
            )
        return result

    def _export_logs(
        self,
        caller: SessionIdentity,
        arguments: Mapping[str, object],
    ) -> Mapping[str, object]:
        page, cursor_expired = self._query_log_projection(
            caller, arguments, limit=MAX_QUERY_RECORDS
        )
        byte_limit = (
            _LOG_EXPORT_FULL_BYTES
            if arguments.get("full") is True
            else _LOG_EXPORT_DEFAULT_BYTES
        )
        lines: list[str] = []
        returned_bytes = 0
        selected_count = 0
        for record in page.records:
            line = (
                json.dumps(
                    project_record(record),
                    allow_nan=False,
                    separators=(",", ":"),
                )
                + "\n"
            )
            line_bytes = len(line.encode("utf-8"))
            if returned_bytes + line_bytes > byte_limit:
                break
            lines.append(line)
            returned_bytes += line_bytes
            selected_count += 1
        result: dict[str, object] = {
            "content": "".join(lines),
            "retained_range": self._retained_range_projection(page),
        }
        if cursor_expired:
            result["cursor_expired"] = True
        if selected_count:
            oldest_sequence = page.records[selected_count - 1].sequence
            has_more = selected_count < len(page.records) or (
                len(page.records) == MAX_QUERY_RECORDS
                and self._logs_have_more(caller, arguments, oldest_sequence)
            )
            if has_more:
                result.update(
                    {
                        "next_before": oldest_sequence,
                        "recovery": [
                            self._log_recovery(
                                self._log_operation(export=True),
                                arguments,
                                oldest_sequence,
                            )
                        ],
                    }
                )
        return result

    async def _execute(
        self,
        caller: SessionIdentity,
        operation: str,
        arguments: Mapping[str, object],
        *,
        visible_input: _VisibleInputState | None = None,
        event_context: EventContext | None = None,
        progress: _RequestProgress | None = None,
    ) -> Mapping[str, object] | PreparedSnapshot | PreparedFind:
        command = command_for_operation(operation)
        if command is None:
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"operation {operation!r} is unavailable"
            )
        if (
            Gate.BROWSER_RUNNING in command.gates
            and self._browser_state is not BrowserState.RUNNING
        ):
            raise self._browser_gate_error()
        self._refuse_handed_over_tab(caller.workspace_id, command, arguments)
        self._note_tab_action(caller.workspace_id, command, arguments)
        if (
            Gate.BROWSER_RUNNING in command.gates
            and operation not in _DIALOG_OPERATIONS
        ):
            dismissed = await self._dismiss_open_dialogs(caller.workspace_id)
            if progress is not None:
                progress.dialogs_dismissed = dismissed
        if command.input_lane is InputLane.REQUIRED:
            self._reader.forget(caller.workspace_id)
        workspace_action_target: _WorkspaceActionTarget | None = None
        if command.targets_existing_tab:
            workspace_action_target = await self._resolve_workspace_action_target(
                caller,
                arguments.get("tab_id"),
                _TAB_LOAD_BY_OPERATION.get(operation, TabLoad.RESTORED),
            )
            if command.blocked_after_handoff(arguments):
                self._require_observation_after_handoff(workspace_action_target.key)
            self._note_page_seen(
                progress, command, arguments, workspace_action_target.key
            )
            self._collect_downloads_of(progress, workspace_action_target.tab.tab_id)
        if operation == "diagnostics.capture.start":
            selected = cast("str", arguments["operation"])
            duration = cast("int", arguments["duration_ms"])
            selected_command = command_for_operation(selected)
            if (
                selected_command is None
                or selected_command.audience is not Audience.MODEL
            ):
                raise ProtocolError(
                    UNSUPPORTED_OPERATION,
                    "capture operation must be a declared session operation",
                )
            if duration > 3_600_000 or arguments.get("next_failure") is not True:
                raise ProtocolError(
                    UNSUPPORTED_OPERATION,
                    "capture requires --next-failure and a duration no greater than one hour",
                )
            if self._capture_store is None:
                raise ProtocolError(
                    UNSUPPORTED_OPERATION, "capture storage is unavailable"
                )
            self._stop_capture(CapturePhase.STOPPED)
            self._capture_operation = selected
            self._capture_deadline = self._clock.time() + duration / 1000
            self._capture_event(selected, CapturePhase.ARMED)
            return {
                "warning": "Artifacts may contain authenticated page data. Keep them out of Git and ordinary agent context."
            }
        if operation == "diagnostics.capture.status":
            self._expire_capture()
            return {
                "active": self._capture_operation is not None,
                "operation": self._capture_operation,
            }
        if operation == "machine.setup":
            return {"report": await self._machine_setup_report()}
        if operation == "view.status":
            return self._view_status()
        if operation == "security.status":
            standing = self._observe_security_standing()
            if standing is None:
                return {"applies": False}
            return standing.status()
        if operation == "diagnostics.capture.stop":
            self._stop_capture(CapturePhase.STOPPED)
            return {"active": False}
        if operation == "diagnostics.capture.purge":
            self._stop_capture(CapturePhase.STOPPED)
            if self._capture_store is None:
                raise ProtocolError(
                    UNSUPPORTED_OPERATION, "capture storage is unavailable"
                )
            try:
                removed = self._capture_store.purge()
            except CaptureStoreError as error:
                raise ProtocolError(
                    UNSUPPORTED_OPERATION, "capture storage is unavailable"
                ) from error
            self._capture_event("diagnostics.capture.purge", CapturePhase.PURGED)
            return {"purged": removed}
        if operation == "detection.report":
            return self._detection_report(arguments)
        if operation == "usage.report":
            return self._usage_report(arguments)
        if operation == "logs.list":
            return self._list_logs(caller, arguments)
        if operation == "logs.export":
            return self._export_logs(caller, arguments)
        if operation == "page.open":
            assert workspace_action_target is not None
            url = cast("str", arguments["url"])
            async with self._paced_navigation(url):
                navigated = await self._driver.navigate(
                    workspace_action_target.tab.tab_id,
                    url,
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )
            return await self._with_downloads(
                navigated.tab_id,
                await self._record_settled_navigation(
                    workspace_action_target.key.workspace_id, navigated
                ),
            )
        if operation in {"page.back", "page.forward", "page.reload"}:
            assert workspace_action_target is not None
            async with self._paced_navigation(workspace_action_target.tab.url):
                if operation == "page.reload":
                    navigated = await self._driver.reload(
                        workspace_action_target.tab.tab_id,
                        wait_until=LoadState.DOM_CONTENT_LOADED,
                    )
                else:
                    direction = (
                        HistoryDirection.BACK
                        if operation == "page.back"
                        else HistoryDirection.FORWARD
                    )
                    navigated = await self._driver.traverse_history(
                        workspace_action_target.tab.tab_id,
                        direction,
                        wait_until=LoadState.DOM_CONTENT_LOADED,
                    )
            return await self._with_downloads(
                navigated.tab_id,
                await self._record_settled_navigation(
                    workspace_action_target.key.workspace_id, navigated
                ),
            )
        if operation == "page.read":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            self._note_page_seen(
                progress, command, arguments, WorkspaceTabKey(workspace_id, tab.tab_id)
            )
            modals = await self._check_modals(workspace_id, tab.tab_id)
            public_ref = arguments.get("ref")
            if public_ref is None:
                content = await read_text(
                    self._driver, self._observations, workspace_id, tab.tab_id
                )
            else:
                content = await self._run_scoped_ref(
                    workspace_id,
                    tab.tab_id,
                    cast("str", public_ref),
                    lambda target: read_text(
                        self._driver,
                        self._observations,
                        workspace_id,
                        tab.tab_id,
                        target=target,
                    ),
                )
            shown = None
            if public_ref is None:
                shown = await shown_page_text(self._driver, tab.tab_id, content)
                if shown is not None and await main_text_arrived(
                    self._driver, tab.tab_id, self._clock
                ):
                    await self._driver.settle(
                        tab.tab_id,
                        quiet_ms=CHANGE_REPORT_LIMITS.quiet_ms,
                        timeout_ms=engine_timeout_ms(CHANGE_REPORT_LIMITS.settle_ms),
                    )
                    content = await read_text(
                        self._driver, self._observations, workspace_id, tab.tab_id
                    )
                    shown = await shown_page_text(self._driver, tab.tab_id, content)
            read: dict[str, object] = {
                "content": content,
                **await self._modal_notice(workspace_id, tab.tab_id, modals),
            }
            if shown is not None:
                read["page_text"] = shown.value
            return read
        if operation == "page.save":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            if arguments.get("ref") is None:
                return self._store_document(
                    await self._driver.shown_document(tab.tab_id)
                )
            media = await self._run_scoped_ref(
                workspace_id,
                tab.tab_id,
                cast("str", arguments["ref"]),
                lambda target: self._driver.find_media(tab.tab_id, target=target),
            )
            body, loaded = await self._media_body(tab.tab_id, media)
            return self._store_media(media, body, loaded=loaded)
        if operation == "page.data":
            _, tab = await self._workspace_tab(caller, arguments.get("tab_id"))
            await self._driver.settle(
                tab.tab_id,
                quiet_ms=CHANGE_REPORT_LIMITS.quiet_ms,
                timeout_ms=CHANGE_REPORT_LIMITS.settle_ms,
            )
            data = await self._driver.page_data(tab.tab_id)
            try:
                content = render_data(
                    [
                        *response_sources(data.responses),
                        *embedded_sources(data.embedded),
                        *meta_sources(data.meta),
                    ],
                    source_id=cast("str | None", arguments.get("source")),
                    find=cast("str | None", arguments.get("find")),
                    path=cast("str | None", arguments.get("path")),
                    full=arguments.get("full") is True,
                    loading=data.loading,
                )
            except DataLookupError as error:
                raise ProtocolError(NOT_FOUND, str(error)) from None
            return {"content": content}
        if operation == "page.look":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            self._note_page_seen(
                progress, command, arguments, WorkspaceTabKey(workspace_id, tab.tab_id)
            )
            modals = await self._check_modals(workspace_id, tab.tab_id)
            public_ref = arguments.get("ref")
            look_key = (workspace_id, tab.tab_id)
            region_value = arguments.get("region")
            region_from: _LookFrame | None = None

            def region_in(
                framed_ref: str | None, target: object | None
            ) -> DriverBox | None:
                nonlocal region_from
                if region_value is None:
                    return None
                if region_from is None:
                    latest = self._look_frame(look_key, framed_ref, target)
                    region_from = latest.base or latest
                return self._image_region(region_from, region_value)

            async def look_at_page() -> LookImage:
                region = region_in(None, None)
                image = await look_at(
                    self._driver,
                    self._observations,
                    workspace_id,
                    tab.tab_id,
                    region=region,
                )
                if region_from is not None and (
                    abs(image.scroll.x - region_from.scroll.x) > _SCROLL_TOLERANCE
                    or abs(image.scroll.y - region_from.scroll.y) > _SCROLL_TOLERANCE
                ):
                    raise ProtocolError(
                        INVALID_TARGET, "the page scrolled since look; run look again"
                    )
                self._remember_look_frame(
                    look_key, _PAGE_LOOK, None, image, region_from
                )
                return image

            async def look_at_ref(target: object) -> LookImage:
                image = await look_at(
                    self._driver,
                    self._observations,
                    workspace_id,
                    tab.tab_id,
                    target=target,
                    target_ref=cast("str", public_ref),
                    region=region_in(cast("str", public_ref), target),
                )
                self._remember_look_frame(
                    (workspace_id, tab.tab_id),
                    cast("str", public_ref),
                    target,
                    image,
                    region_from,
                )
                return image

            async def capture() -> LookImage:
                if public_ref is None:
                    return await look_at_page()
                return await self._run_scoped_ref(
                    workspace_id, tab.tab_id, cast("str", public_ref), look_at_ref
                )

            image = await capture()
            if modals.open is None:
                late = await self._check_modals(workspace_id, tab.tab_id)
                if late.dismissed:
                    image = await capture()
                modals = ModalCheck(
                    open=late.open, dismissed=(*modals.dismissed, *late.dismissed)
                )
            return {
                **self._store_look(
                    image,
                    cast("str | None", public_ref),
                    region_of=region_from,
                ),
                **await self._modal_notice(workspace_id, tab.tab_id, modals),
            }
        if operation == "page.match":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            frame = self._look_frame((workspace_id, tab.tab_id), None, None)
            templates = tuple(
                self._pixel_box(frame, box, "each box")
                for box in cast("list[object]", arguments.get("boxes"))
            )
            within = arguments.get("within")
            area = (
                PixelBox(0, 0, frame.width, frame.height)
                if within is None
                else self._pixel_box(frame, within, "--in")
            )
            loose = arguments.get("loose") is True
            if not loose and any(
                area.width < template.width or area.height < template.height
                for template in templates
            ):
                raise ProtocolError(
                    INVALID_TARGET, "--in must be at least as large as each box"
                )
            from .image_measure import distinct_picks, loose_matches, matches_in

            ranked: tuple[tuple[Match, ...] | tuple[LooseMatch, ...], ...]
            if loose:
                ranked = await asyncio.to_thread(
                    loose_matches, frame.png, templates, area, MATCH_LIMIT
                )
            else:
                ranked = tuple(
                    [
                        await asyncio.to_thread(
                            matches_in, frame.png, template, area, MATCH_LIMIT
                        )
                        for template in templates
                    ]
                )
            picks = distinct_picks(ranked) if len(templates) > 1 else None
            return {
                "templates": [
                    {
                        "box": _box_list(template),
                        "matches": [_match_fields(match) for match in matches],
                    }
                    for template, matches in zip(templates, ranked, strict=True)
                ],
                **({} if picks is None else {"picks": list(picks)}),
            }
        if operation == "page.orient":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            frame = self._look_frame((workspace_id, tab.tab_id), None, None)
            box = self._pixel_box(frame, arguments.get("box"), "the box")
            from .image_measure import ROUND_CLEAR_LEAD, round_part

            part = await asyncio.to_thread(round_part, frame.png, box, MATCH_LIMIT)
            return {
                "centre": [round(part.x), round(part.y)],
                "radius": round(part.radius),
                "turns": [
                    {"turned": round(turn.degrees), "score": round(turn.score, 2)}
                    for turn in part.turns
                ],
                **(
                    {}
                    if not part.turns
                    else {
                        "lead": round(part.lead, 2),
                        "stands_out": part.lead >= ROUND_CLEAR_LEAD,
                    }
                ),
            }
        if operation == "page.measure":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            look_key = (workspace_id, tab.tab_id)
            latest = self._look_frame(look_key, None, None)
            box = self._pixel_box(latest, arguments.get("box"), "the box")
            earlier, shown = self._earlier_look(
                look_key, latest, self._page_area(latest, box)
            )
            from .image_measure import change_across

            change = await asyncio.to_thread(
                change_across,
                (earlier.png, shown),
                (latest.png, (box.x, box.y, box.width, box.height)),
                (box.width, box.height),
            )
            return {"box": _box_list(box), **_change_fields(change, 1.0)}
        if operation == "page.snapshot":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            self._note_page_seen(
                progress, command, arguments, WorkspaceTabKey(workspace_id, tab.tab_id)
            )
            interactive_only = arguments.get("interactive") is True
            full = arguments.get("full") is True
            public_ref = arguments.get("ref")
            modals = await self._check_modals(workspace_id, tab.tab_id)
            if public_ref is None:
                snapshot = await self._observations.prepare_snapshot(
                    workspace_id,
                    tab.tab_id,
                    interactive_only=interactive_only,
                    full=full,
                )
            else:
                snapshot = await self._run_scoped_ref(
                    workspace_id,
                    tab.tab_id,
                    cast("str", public_ref),
                    lambda target: self._observations.prepare_snapshot(
                        workspace_id,
                        tab.tab_id,
                        interactive_only=interactive_only,
                        target=target,
                        full=full,
                    ),
                )
            return await self._with_modal_notice(snapshot, modals)
        if command.input_lane is InputLane.REQUIRED:
            if visible_input is None:
                raise RuntimeError("input command has no visible-input state")
            assert workspace_action_target is not None
            if operation in _DIALOG_OPERATIONS:
                return await self._answer_dialog(
                    workspace_action_target,
                    operation == "dialog.accept",
                    cast("str | None", arguments.get("text")),
                    visible_input,
                )

            public_ref = cast("str | None", arguments.get("ref"))

            async def uncovered(ref: str, target: object) -> None:
                if (
                    modals.open is None
                    or covering is None
                    or not await self._modal_hides(tab_id, modals.open, target)
                ):
                    return
                raise ProtocolError(
                    COVERED_BY_MODAL,
                    f"{ref} is covered by the modal: {modal_notice(covering)}",
                )

            scrolled: DriverScroll | None = None
            watched: tuple[DriverBox, bytes] | None = None
            nudged = False
            typed_value: str | None = None
            replaced = False
            typed_into: str | None = None

            async def drive(target: object | None) -> None:
                nonlocal baseline, scrolled, watched, nudged, typed_value
                nonlocal replaced, typed_into
                if target is not None and public_ref is not None:
                    await uncovered(public_ref, target)
                    baseline = await self._action_changes.measure(
                        baseline, public_ref, target
                    )
                key = (
                    workspace_action_target.key.workspace_id,
                    workspace_action_target.tab.tab_id,
                )
                driven = await self._drive_input(
                    operation,
                    key,
                    arguments,
                    target,
                    visible_input.mark_started,
                    uncovered=uncovered,
                )
                baseline = dataclasses.replace(
                    baseline,
                    scale=self._latest_look_scale(key)
                    if driven.frame is None
                    else driven.frame.scale,
                    start=driven.start,
                    travel=self._held_travel(key[1], driven),
                )
                scrolled = driven.scroll
                if driven.watched is not None and driven.pixels is not None:
                    watched = (driven.watched, driven.pixels)
                nudged = driven.nudged
                typed = target if driven.replacement is None else driven.replacement
                if operation in _VALUE_REPORTING_OPERATIONS and typed is not None:
                    typed_value = await self._typed_value(key[1], typed)
                if driven.replacement is not None:
                    replaced = True
                    typed_into = await self._ref_now(*key, driven.replacement)

            workspace_id = workspace_action_target.key.workspace_id
            tab_id = workspace_action_target.tab.tab_id
            modals = await self._check_modals(
                workspace_id,
                tab_id,
                acting_on=self._ref_target(workspace_id, tab_id, public_ref),
            )
            if modals.holding is not None and public_ref is not None:
                self._observations.expire_ref(workspace_id, tab_id, public_ref)
                raise ProtocolError(
                    STALE_REF,
                    dismissed_holder_notice(describe_dismissed(modals.holding)),
                )
            covering = (
                None
                if modals.open is None
                else describe_modal(
                    modals.open,
                    await self._modal_close_ref(workspace_id, tab_id, modals.open),
                )
            )
            measuring = await self._measuring(
                (workspace_id, tab_id), tab_id, operation, arguments
            )
            releasing = arguments.get("release") is True
            baseline = await self._action_changes.begin(
                workspace_id,
                tab_id,
                modal=modals.open,
                gesture=operation in _GESTURE_OPERATIONS and not releasing,
                drag=operation == "page.drag" and not releasing,
                hover=operation == "page.hover",
            )
            report = await self._report_holding_dialogs(
                workspace_action_target,
                lambda: self._run_action(
                    workspace_action_target, public_ref, drive, visible_input
                ),
                lambda: baseline,
            )
            if scrolled is not None:
                report = self._with_scroll(
                    (workspace_id, tab_id), report, scrolled, arguments
                )
            if nudged:
                report = {**report, "nudged": True}
            if self._driver.held_pointer(tab_id) is not None:
                report = {**report, "holding": True}
            if operation == "page.drag":
                report = self._with_unchecked_release(
                    (workspace_id, tab_id), report, releasing=releasing
                )
            if measuring is not None and not _PAGE_LEFT_KEYS & report.keys():
                measured = await self._measured(tab_id, arguments, *measuring)
                if measured is not None:
                    report = {**report, "measured": measured}
            if watched is not None and not _PAGE_LEFT_KEYS & report.keys():
                changed = await self._pixels_changed(
                    tab_id,
                    *watched,
                    settle=RELEASE_WATCH_SECONDS if releasing else 0.0,
                )
                if changed is not None:
                    redrawn = "redrawn_on_release" if releasing else "drawn_at_point"
                    report = {**report, redrawn: changed}
            if typed_value is not None:
                report = {**report, "value": typed_value}
            if replaced:
                report = {**report, "replaced": True}
            if typed_into is not None:
                report = {**report, "typed_into": typed_into}
            if "dialog" in report and covering is not None:
                report = {**report, "modal": covering}
            if not modals.dismissed:
                return report
            return {
                "modal_dismissed": [
                    describe_dismissed(modal) for modal in modals.dismissed
                ],
                **report,
            }
        if operation in {"page.find_role", "page.find_label", "page.find_text"}:
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            if operation == "page.find_role":
                kind = ObservationLookupKind.ROLE
                query = cast("str", arguments["role"])
                name = cast("str | None", arguments.get("name"))
            elif operation == "page.find_label":
                kind = ObservationLookupKind.LABEL
                query = cast("str", arguments["label"])
                name = None
            else:
                kind = ObservationLookupKind.TEXT
                query = cast("str", arguments["text"])
                name = None
            full = arguments.get("full") is True
            modals = await self._check_modals(workspace_id, tab.tab_id)
            found = await self._observations.prepare_find(
                workspace_id,
                tab.tab_id,
                kind,
                query,
                name=name,
                limit=None if full else cast("int", arguments["limit"]),
                full=full,
                with_url=arguments.get("with_url") is True,
            )
            page_look = self._look_frames.get((workspace_id, tab.tab_id), {}).get(
                _PAGE_LOOK
            )
            found = dataclasses.replace(
                found,
                matches=await tell_apart(
                    self._driver,
                    tab.tab_id,
                    found.matches,
                    found.refs,
                    None if page_look is None else page_look.scale,
                    PAGE_ORIGIN if page_look is None else page_look.origin,
                ),
            )
            if not found.matches:
                modal = (
                    None
                    if modals.open is None
                    else describe_modal(
                        modals.open,
                        await self._modal_close_ref(
                            workspace_id, tab.tab_id, modals.open
                        ),
                    )
                )
                raise ProtocolError(
                    NOT_FOUND,
                    no_matches_notice(name is not None, found.near_names, modal),
                )
            return await self._with_modal_notice(found, modals)
        if operation == "page.wait_ref":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            await self._check_modals(workspace_id, tab.tab_id, dismiss=False)
            await self._run_scoped_ref(
                workspace_id,
                tab.tab_id,
                cast("str", arguments["ref"]),
                lambda target: self._driver.wait_for_element(
                    tab.tab_id,
                    target=target,
                    state=ElementWaitState(cast("str", arguments["state"])),
                    timeout_ms=cast("int", arguments["timeout_ms"]),
                ),
            )
            return {}
        if operation == "page.wait_download":
            await self._claims.held(caller.workspace_id)
            return {}
        if operation in {"page.wait_url", "page.wait_text"}:
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            await self._check_modals(workspace_id, tab.tab_id, dismiss=False)
            timeout_ms = cast("int", arguments["timeout_ms"])
            if operation == "page.wait_url":
                await self._driver.wait_for_url(
                    tab.tab_id,
                    cast("str", arguments["url_glob"]),
                    timeout_ms=timeout_ms,
                )
            else:
                await self._driver.wait_for_text(
                    tab.tab_id,
                    cast("str", arguments["text"]),
                    timeout_ms=timeout_ms,
                )
            return {}
        if operation == "page.get_text":
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            inspection = await self._inspect_element(
                workspace_id,
                tab.tab_id,
                cast("str", arguments["ref"]),
                ElementInspectionKind.TEXT,
            )
            if not isinstance(inspection, DriverElementTextInspection):
                raise ProtocolError(
                    OBSERVATION_FAILED,
                    "browser driver returned an invalid element inspection",
                )
            return {
                "content": normalize_rendered_text(
                    render_page_text(inspection.rendered_text)
                )
            }
        if operation in {"page.get_value", "page.get_attribute"}:
            workspace_id, tab = await self._workspace_tab(
                caller, arguments.get("tab_id")
            )
            kind = (
                ElementInspectionKind.VALUE
                if operation == "page.get_value"
                else ElementInspectionKind.ATTRIBUTE
            )
            inspection = await self._inspect_element(
                workspace_id,
                tab.tab_id,
                cast("str", arguments["ref"]),
                kind,
                attribute_name=cast("str | None", arguments.get("name")),
            )
            if kind is ElementInspectionKind.ATTRIBUTE and isinstance(
                inspection, DriverElementAttributeMissing
            ):
                raise ProtocolError(NOT_FOUND, "attribute was not found")
            expected_type = (
                DriverElementValueInspection
                if kind is ElementInspectionKind.VALUE
                else DriverElementAttributeInspection
            )
            if not isinstance(inspection, expected_type):
                raise ProtocolError(
                    OBSERVATION_FAILED,
                    "browser driver returned an invalid element inspection",
                )
            return {"value": inspection.value}
        if operation in {"page.get_url", "page.get_title"}:
            _, tab = await self._workspace_tab(caller, arguments.get("tab_id"))
            if operation == "page.get_url":
                return {"url": await self._driver.get_url(tab.tab_id)}
            return {"title": await self._driver.get_title(tab.tab_id)}
        if operation == "tab.list":
            workspace = cast("SessionIdentity", caller)
            tabs = await self._tabs.list_workspace_tabs(workspace.workspace_id)
            return {
                "tabs": [
                    {
                        "tab_id": entry.tab.tab_id,
                        "url": entry.tab.url,
                        "title": entry.tab.title,
                        "current": entry.current,
                        **({} if entry.loaded else {"loaded": False}),
                        **({"private": True} if entry.private else {}),
                        **(await self._listed_file(entry.tab.tab_id, entry.loaded)),
                    }
                    for entry in tabs
                ],
                "count": len(tabs),
                "limit": _MAX_WORKSPACE_TABS,
            }
        if operation in {"web.search", "web.fetch"}:
            workspace_id = cast("SessionIdentity", caller).workspace_id

            async def record_loads() -> None:
                if (
                    event_context is not None
                    and self._journal is not None
                    and not self._journal_failed
                ):
                    await self._page_loads.record_pending(event_context, workspace_id)

            if operation == "web.search":
                return await self._reader.search(
                    workspace_id,
                    cast("str", arguments["query"]),
                    cast("int", arguments["limit"]),
                    record_loads,
                    private=arguments.get("private") is True,
                )
            return await self._reader.fetch(
                workspace_id,
                cast("list[str]", arguments["urls"]),
                start=cast("int", arguments.get("from_byte", 0)),
                full=arguments.get("full") is True,
                find=cast("str | None", arguments.get("find")),
                record_loads=record_loads,
                private=arguments.get("private") is True,
            )
        if operation == "tab.new":
            workspace = cast("SessionIdentity", caller)
            url = cast("str | None", arguments.get("url"))
            private = arguments.get("private") is True
            async with self._paced_navigation(url):
                tab = await self._tabs.create(workspace.workspace_id, private=private)
                self._collect_downloads_of(progress, tab.tab_id)
                self._record_ownership(
                    OwnershipKind.TAB_OPENED,
                    event_context,
                    workspace_id=workspace.workspace_id,
                )
                if url is not None:
                    tab = await self._driver.navigate(
                        tab.tab_id,
                        url,
                        wait_until=LoadState.DOM_CONTENT_LOADED,
                    )
            if url is None:
                return {"tab_id": tab.tab_id, "url": tab.url, "title": tab.title}
            tab, unresolved = await self._clear_challenge(tab)
            await self._tabs.record_navigation(workspace.workspace_id, tab)
            if unresolved is not None:
                raise unresolved
            return await self._with_downloads(
                tab.tab_id,
                {
                    "tab_id": tab.tab_id,
                    "url": tab.url,
                    "title": tab.title,
                    **await self._shown_file(tab.tab_id),
                },
            )
        if operation == HANDOFF_OPERATION:
            assert workspace_action_target is not None
            return await self._hand_off(
                workspace_action_target,
                cast("str", arguments["reason"]),
                cast("int", arguments["timeout_ms"]),
                event_context,
            )
        if operation == TAKE_BACK_OPERATION:
            return await self._take_back(caller, arguments.get("tab_id"), event_context)
        if operation == "tab.select":
            assert workspace_action_target is not None
            await self._tabs.select(
                workspace_action_target.key.workspace_id,
                workspace_action_target.key.tab_id,
            )
            self._record_ownership(
                OwnershipKind.TAB_SELECTED,
                event_context,
                workspace_id=workspace_action_target.key.workspace_id,
            )
            return {"tab_id": workspace_action_target.key.tab_id}
        if operation == "tab.close":
            assert workspace_action_target is not None
            workspace_id = workspace_action_target.key.workspace_id
            closed = await self._tabs.close_workspace_tab(
                workspace_id,
                workspace_action_target.key.tab_id,
                on_closed=lambda result: self._record_tab_close_transitions(
                    event_context, result
                ),
            )
            return {
                "closed_tab_id": closed.tab_id,
                "current_tab_id": closed.current_tab_id,
            }
        if operation == "request.status":
            workspace = cast("SessionIdentity", caller)
            request_id = cast("str", arguments["request_id"])
            status = self._request_statuses.get((workspace.workspace_id, request_id))
            if status is None:
                raise ProtocolError(NOT_FOUND, "request was not found")
            return {"request_id": request_id, "status": status}
        raise ProtocolError(
            UNSUPPORTED_OPERATION, f"operation {operation!r} is not implemented"
        )


def _remove_dead_socket(path: Path) -> None:
    try:
        if not stat.S_ISSOCK(path.lstat().st_mode):
            return
    except FileNotFoundError:
        return
    probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        probe.connect(str(path))
    except ConnectionRefusedError:
        path.unlink(missing_ok=True)
    except OSError:
        return
    finally:
        probe.close()
