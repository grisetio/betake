from __future__ import annotations

import asyncio
import contextlib
import socket
import subprocess
from collections.abc import Awaitable, Callable, Mapping, Sequence
from contextlib import AbstractAsyncContextManager
from dataclasses import dataclass, field
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import Final, Protocol

from .driver import (
    MIN_ENCODED_BITRATE,
    DriverFrame,
    EncodedCodec,
    EncodedMessage,
    EncodedProfile,
    SemanticDriver,
    UnsupportedCodecError,
)
from .firefox_channel import (
    BinaryFrame,
    ChannelClosedError,
    ChannelProtocolError,
    encode_binary,
    encode_message,
    read_frame,
)
from .handoff import (
    MAX_PATH_POINTS,
    NAMED_KEYS,
    PENDING_INPUTS,
    Handoff,
    HandoffOutcome,
    ViewEntry,
    ViewerEvent,
    finish_forwarding,
    forward_viewer_input,
    parse_viewer_message,
)
from .handoff_window import VIEWER_GRACE_SECONDS, WindowFit, parse_viewer_report
from .protocol.errors import UNSUPPORTED_OPERATION, ProtocolError
from .tailnet_node import (
    NODE_NOT_SET_UP,
    NODE_OFFLINE,
    NodeReport,
    NodeState,
    TailnetSettings,
    UnsafeStateError,
    check_state_directory,
)

HELPER_STOP_SECONDS: Final = 5.0
HELPER_ANSWER_SECONDS: Final = 10.0


class ViewTransport(StrEnum):
    WEBRTC = "webrtc"
    WEBSOCKET = "websocket"


class ViewFallback(StrEnum):
    NO_CANDIDATES = "no_candidates"
    ICE_TIMEOUT = "ice_timeout"
    NO_H264 = "no_h264"


@dataclass(frozen=True)
class BitrateCaps:
    minimum: int
    initial: int
    maximum: int

    def __post_init__(self) -> None:
        if not MIN_ENCODED_BITRATE <= self.minimum <= self.initial <= self.maximum:
            raise ValueError(
                f"bitrate caps need {MIN_ENCODED_BITRATE} <= minimum <= initial <= maximum"
            )

    def message(self) -> dict[str, int]:
        return {"min": self.minimum, "initial": self.initial, "max": self.maximum}


class HelperRefusedError(Exception):
    pass


class HelperStoppedError(HelperRefusedError):
    pass


class HelperProcess(Protocol):
    @property
    def returncode(self) -> int | None: ...

    async def wait(self) -> int: ...

    def kill(self) -> None: ...


@dataclass
class HelperConnection:
    reader: asyncio.StreamReader
    writer: asyncio.StreamWriter
    process: HelperProcess


HelperSpawner = Callable[[], Awaitable[HelperConnection]]


def helper_spawner(
    command: Sequence[str], *, state_dir: Path | None = None
) -> HelperSpawner:
    async def spawn() -> HelperConnection:
        if state_dir is not None:
            check_state_directory(state_dir)
        ours, theirs = socket.socketpair()
        try:
            process = await asyncio.create_subprocess_exec(
                *command,
                "-pipe-fd",
                str(theirs.fileno()),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                pass_fds=(theirs.fileno(),),
            )
        except BaseException:
            ours.close()
            raise
        finally:
            theirs.close()
        reader, writer = await asyncio.open_unix_connection(sock=ours)
        return HelperConnection(reader, writer, process)

    return spawn


def tailnet_spawner(settings: TailnetSettings) -> HelperSpawner:
    return helper_spawner(settings.command("serve"), state_dir=settings.state_dir)


def jpeg_media(frame: DriverFrame) -> dict[str, object]:
    return {
        "type": "frame",
        "codec": "jpeg",
        "width": frame.width,
        "height": frame.height,
    }


def _now() -> datetime:
    return datetime.now(UTC)


class TailnetNotSetUp:
    NODE: Final = "not_set_up"

    def viewing(self, handoff: Handoff) -> bool:
        return False

    def start(self) -> None:
        pass

    def refusal(self) -> str | None:
        return NODE_NOT_SET_UP

    async def admit(self, handoff: Handoff) -> str | None:
        raise ProtocolError(UNSUPPORTED_OPERATION, NODE_NOT_SET_UP)

    def entry(self, handoff: Handoff) -> ViewEntry:
        return ViewEntry(None, NODE_NOT_SET_UP)

    def status(self) -> dict[str, object]:
        return {"mode": "tailnet", "node": self.NODE, "unavailable": NODE_NOT_SET_UP}

    async def revoke(self, handoff: Handoff) -> None:
        pass

    async def close(self) -> None:
        pass


@dataclass(eq=False)
class _Viewing:
    handoff: Handoff
    fit: WindowFit
    link: str | None = None
    opened: asyncio.Future[str] | None = None
    pending: asyncio.Queue[ViewerEvent] = field(
        default_factory=lambda: asyncio.Queue(PENDING_INPUTS)
    )
    transports: asyncio.Queue[ViewTransport | None] = field(
        default_factory=asyncio.Queue
    )
    tasks: list[asyncio.Task[None]] = field(default_factory=list)
    forwarder: asyncio.Task[None] | None = None
    encoded: bool = False
    watched: bool = False


class TailnetView:
    def __init__(
        self,
        driver: SemanticDriver,
        spawn: HelperSpawner,
        caps: BitrateCaps,
        profile: EncodedProfile = EncodedProfile.CONSTRAINED_BASELINE,
        clock: Callable[[], datetime] = _now,
        grace_seconds: float = VIEWER_GRACE_SECONDS,
    ) -> None:
        self._driver = driver
        self._grace_seconds = grace_seconds
        self._spawn = spawn
        self._caps = caps
        self._profile = profile
        self._clock = clock
        self._helper: HelperConnection | None = None
        self._host: str | None = None
        self._ready = False
        self._report = NodeReport(NodeState.OFFLINE)
        self._supervisor: asyncio.Task[None] | None = None
        self._closing = False
        self._viewings: dict[str, _Viewing] = {}
        self._openings: set[asyncio.Task[None]] = set()
        self._controls: set[asyncio.Task[None]] = set()

    @property
    def serving(self) -> bool:
        return self._ready

    @property
    def host(self) -> str | None:
        return self._host

    @property
    def report(self) -> NodeReport:
        return self._report

    def viewing(self, handoff: Handoff) -> bool:
        viewing = self._viewings.get(handoff.name)
        return viewing is not None and viewing.watched

    def refusal(self) -> str | None:
        return None

    def start(self) -> None:
        if self._closing or (
            self._supervisor is not None and not self._supervisor.done()
        ):
            return
        if not self._report.needs_person:
            self._report = NodeReport(NodeState.STARTING)
        self._supervisor = asyncio.ensure_future(self._supervise())

    async def admit(self, handoff: Handoff) -> str | None:
        viewing = _Viewing(
            handoff, WindowFit(self._driver, handoff.tab_id, self._grace_seconds)
        )
        self._viewings[handoff.name] = viewing
        self.start()
        if not self._ready:
            return None
        try:
            return await self._open(viewing)
        except (HelperStoppedError, TimeoutError):
            viewing.opened = None
            return None
        except BaseException:
            self._viewings.pop(handoff.name, None)
            raise

    def entry(self, handoff: Handoff) -> ViewEntry:
        now = self._clock()
        warning = self._report.warning(now)
        reason = self._report.unavailable(now)
        viewing = self._viewings.get(handoff.name)
        link = viewing.link if viewing is not None and self._ready else None
        if reason is None and link is None:
            reason = NODE_OFFLINE
        return ViewEntry(None if reason else link, reason, warning)

    def status(self) -> dict[str, object]:
        now = self._clock()
        report = self._report
        result: dict[str, object] = {
            "mode": "tailnet",
            "node": report.state.value,
            "tagged": report.tagged,
        }
        if self._host is not None:
            result["host"] = self._host
        if report.key_expiry is not None:
            result["key_expiry"] = report.key_expiry.astimezone(UTC).isoformat()
        unavailable = report.unavailable(now)
        if unavailable is None and not self._ready:
            unavailable = NODE_OFFLINE
        if unavailable is not None:
            result["unavailable"] = unavailable
        warning = report.warning(now)
        if warning is not None:
            result["warning"] = warning
        return result

    async def revoke(self, handoff: Handoff) -> None:
        viewing = self._viewings.pop(handoff.name, None)
        if viewing is None:
            return
        outcome = (
            handoff.ending.result() if handoff.ending.done() else HandoffOutcome.CLOSED
        )
        helper = self._helper
        if helper is not None and viewing.link is not None:
            with contextlib.suppress(ConnectionError, RuntimeError):
                await self._write(
                    helper,
                    encode_message(
                        {
                            "type": "close",
                            "handoff": handoff.name,
                            "outcome": outcome.value,
                        }
                    ),
                )
        if viewing.forwarder is not None:
            await finish_forwarding(viewing.forwarder, viewing.pending)
        await self._stop_viewing(viewing)
        await viewing.fit.restore()

    async def close(self) -> None:
        self._closing = True
        for viewing in tuple(self._viewings.values()):
            viewing.handoff.finish(HandoffOutcome.CLOSED)
            await self._stop_viewing(viewing)
            await viewing.fit.restore()
        self._viewings.clear()
        helper = self._helper
        if helper is not None:
            helper.writer.close()
        supervisor, self._supervisor = self._supervisor, None
        if supervisor is not None:
            try:
                await asyncio.wait_for(
                    asyncio.shield(supervisor), HELPER_STOP_SECONDS * 2
                )
            except TimeoutError:
                supervisor.cancel()
                await asyncio.gather(supervisor, return_exceptions=True)
        pending = (*self._openings, *self._controls)
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    async def _supervise(self) -> None:
        try:
            helper = await self._spawn()
        except UnsafeStateError:
            self._report = NodeReport(NodeState.UNSAFE_STATE)
            return
        except OSError:
            self._report = NodeReport(NodeState.OFFLINE)
            return
        self._helper = helper
        try:
            await self._read(helper)
        finally:
            self._helper = None
            self._ready = False
            self._host = None
            for viewing in tuple(self._viewings.values()):
                viewing.watched = False
                viewing.fit.viewer_gone()
                await self._stop_viewing(viewing)
                viewing.link = None
                viewing.transports = asyncio.Queue()
            if not self._report.needs_person:
                self._report = NodeReport(NodeState.OFFLINE)
            await self._stop_helper(helper)

    async def _stop_helper(self, helper: HelperConnection) -> None:
        helper.writer.close()
        with contextlib.suppress(ConnectionError):
            await helper.writer.wait_closed()
        try:
            await asyncio.wait_for(helper.process.wait(), HELPER_STOP_SECONDS)
        except TimeoutError:
            with contextlib.suppress(ProcessLookupError):
                helper.process.kill()
            await helper.process.wait()

    async def _open(self, viewing: _Viewing) -> str:
        helper = self._helper
        if helper is None:
            raise HelperStoppedError("the tailnet helper stopped")
        handoff = viewing.handoff
        viewing.opened = asyncio.get_running_loop().create_future()
        await self._write(
            helper,
            encode_message(
                {
                    "type": "open",
                    "handoff": handoff.name,
                    "site": handoff.site,
                    "reason": handoff.reason,
                    "named_keys": sorted(NAMED_KEYS),
                    "path_points": MAX_PATH_POINTS,
                    "profile": self._profile,
                    "caps": self._caps.message(),
                }
            ),
        )
        link = await asyncio.wait_for(
            asyncio.shield(viewing.opened), HELPER_ANSWER_SECONDS
        )
        viewing.link = link

        async def report(message: dict[str, object]) -> None:
            await self._write(
                helper,
                encode_message(
                    {"type": "control", "handoff": handoff.name, "message": message}
                ),
            )

        viewing.forwarder = asyncio.ensure_future(
            forward_viewer_input(self._driver, handoff, viewing.pending, report)
        )
        viewing.tasks = [
            viewing.forwarder,
            asyncio.ensure_future(self._stream(viewing)),
        ]
        return link

    def _open_waiting(self) -> None:
        for viewing in self._viewings.values():
            if viewing.link is None and viewing.opened is None:

                async def open_one(viewing: _Viewing = viewing) -> None:
                    try:
                        await self._open(viewing)
                    except (HelperRefusedError, TimeoutError, ConnectionError):
                        if viewing.link is None:
                            viewing.opened = None

                task = asyncio.ensure_future(open_one())
                self._openings.add(task)
                task.add_done_callback(self._openings.discard)

    async def _write(self, helper: HelperConnection, frame: bytes) -> None:
        helper.writer.write(frame)
        await helper.writer.drain()

    def _send(self, frame: bytes) -> None:
        helper = self._helper
        if helper is not None and not helper.writer.is_closing():
            helper.writer.write(frame)

    async def _read(self, helper: HelperConnection) -> None:
        try:
            while True:
                frame = await read_frame(helper.reader)
                if isinstance(frame, BinaryFrame):
                    continue
                await self._dispatch(frame.message)
        except (ChannelClosedError, ChannelProtocolError, ConnectionError):
            pass
        finally:
            for viewing in tuple(self._viewings.values()):
                if viewing.opened is not None and not viewing.opened.done():
                    viewing.opened.set_exception(
                        HelperStoppedError("the tailnet helper stopped")
                    )
                viewing.opened = None

    async def _dispatch(self, message: Mapping[str, object]) -> None:
        kind = message.get("type")
        if kind == "node":
            report = NodeReport.parse(message)
            if report is not None:
                self._report = report
            return
        if kind == "ready":
            host = message.get("host")
            if isinstance(host, str) and host:
                self._host = host
                self._ready = True
                self._open_waiting()
            return
        name = message.get("handoff")
        viewing = self._viewings.get(name) if isinstance(name, str) else None
        if kind == "refused":
            detail = str(message.get("detail", "the tailnet helper refused"))
            if (
                viewing is not None
                and viewing.opened is not None
                and not viewing.opened.done()
            ):
                viewing.opened.set_exception(HelperRefusedError(detail))
            return
        if viewing is None:
            return
        if kind == "opened":
            link = message.get("link")
            if (
                isinstance(link, str)
                and viewing.opened is not None
                and not viewing.opened.done()
            ):
                viewing.opened.set_result(link)
        elif kind in {"input", "report"}:
            payload = message.get("message")
            if not isinstance(payload, str):
                return
            if kind == "input":
                parsed = parse_viewer_message(payload)
                if parsed is not None:
                    await viewing.pending.put(parsed)
            else:
                area = parse_viewer_report(payload)
                if area is not None:
                    viewing.fit.report(area)
        elif kind == "viewer":
            with contextlib.suppress(ValueError):
                viewing.transports.put_nowait(
                    ViewTransport(str(message.get("transport")))
                )
                viewing.watched = True
                viewing.fit.viewer_present()
        elif kind == "viewer_gone":
            viewing.watched = False
            viewing.transports.put_nowait(None)
            viewing.fit.viewer_gone()
        elif kind == "fallback":
            with contextlib.suppress(ValueError):
                viewing.handoff.view_fallback = ViewFallback(
                    str(message.get("reason"))
                ).value
        elif kind == "keyframe":
            self._control(viewing, keyframe=True)
        elif kind == "bitrate":
            bitrate = message.get("bitrate")
            if isinstance(bitrate, int) and not isinstance(bitrate, bool):
                self._control(viewing, bitrate=bitrate)
        elif kind == "frame_rate":
            max_fps = message.get("max_fps")
            if (
                isinstance(max_fps, int)
                and not isinstance(max_fps, bool)
                and max_fps > 0
            ):
                self._control(viewing, max_fps=max_fps)

    def _control(
        self,
        viewing: _Viewing,
        *,
        bitrate: int | None = None,
        max_fps: int | None = None,
        keyframe: bool = False,
    ) -> None:
        if not viewing.encoded:
            return

        async def control() -> None:
            with contextlib.suppress(Exception):
                await self._driver.stream_control(
                    viewing.handoff.tab_id,
                    bitrate=bitrate,
                    max_fps=max_fps,
                    keyframe=keyframe,
                )

        task = asyncio.ensure_future(control())
        self._controls.add(task)
        task.add_done_callback(self._controls.discard)

    async def _stream(self, viewing: _Viewing) -> None:
        name = viewing.handoff.name
        tab_id = viewing.handoff.tab_id

        def on_encoded(message: EncodedMessage) -> None:
            self._send(
                encode_binary(
                    {"type": "media", "handoff": name, "media": dict(message.header)},
                    message.payload,
                )
            )

        def on_frame(frame: DriverFrame) -> None:
            self._send(
                encode_binary(
                    {"type": "media", "handoff": name, "media": jpeg_media(frame)},
                    frame.jpeg,
                )
            )

        transport = await viewing.transports.get()
        while True:
            if transport is None:
                transport = await viewing.transports.get()
                continue
            stream: AbstractAsyncContextManager[None]
            if transport is ViewTransport.WEBRTC:
                stream = self._driver.stream_encoded(
                    tab_id,
                    on_encoded,
                    codec=EncodedCodec.H264,
                    stills=True,
                    profile=self._profile,
                    bitrate=self._caps.initial,
                )
            else:
                stream = self._driver.stream_tab(tab_id, on_frame)
            try:
                async with stream:
                    viewing.encoded = transport is ViewTransport.WEBRTC
                    try:
                        transport = await viewing.transports.get()
                    finally:
                        viewing.encoded = False
            except UnsupportedCodecError:
                viewing.handoff.view_fallback = ViewFallback.NO_H264.value
                await self._use_frames(viewing)
                transport = await viewing.transports.get()
            except ProtocolError:
                transport = await viewing.transports.get()

    async def _use_frames(self, viewing: _Viewing) -> None:
        helper = self._helper
        if helper is not None:
            await self._write(
                helper,
                encode_message(
                    {
                        "type": "fallback",
                        "handoff": viewing.handoff.name,
                        "reason": ViewFallback.NO_H264.value,
                    }
                ),
            )

    async def _stop_viewing(self, viewing: _Viewing) -> None:
        if viewing.opened is not None and not viewing.opened.done():
            viewing.opened.cancel()
        for task in viewing.tasks:
            task.cancel()
        await asyncio.gather(*viewing.tasks, return_exceptions=True)
