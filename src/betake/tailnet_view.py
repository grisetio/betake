from __future__ import annotations

import asyncio
import contextlib
import socket
import subprocess
from collections.abc import Awaitable, Callable, Mapping, Sequence
from contextlib import AbstractAsyncContextManager
from dataclasses import dataclass, field
from enum import StrEnum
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
    MessageFrame,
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
    ViewerEvent,
    forward_viewer_input,
    parse_viewer_message,
)
from .protocol.errors import ProtocolError

HELPER_READY_SECONDS: Final = 90.0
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


def helper_spawner(command: Sequence[str]) -> HelperSpawner:
    async def spawn() -> HelperConnection:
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


def jpeg_media(frame: DriverFrame) -> dict[str, object]:
    return {
        "type": "frame",
        "codec": "jpeg",
        "width": frame.width,
        "height": frame.height,
    }


@dataclass(eq=False)
class _Viewing:
    handoff: Handoff
    opened: asyncio.Future[str]
    pending: asyncio.Queue[ViewerEvent] = field(
        default_factory=lambda: asyncio.Queue(PENDING_INPUTS)
    )
    transports: asyncio.Queue[ViewTransport | None] = field(
        default_factory=asyncio.Queue
    )
    tasks: list[asyncio.Task[None]] = field(default_factory=list)
    encoded: bool = False


class TailnetView:
    def __init__(
        self,
        driver: SemanticDriver,
        spawn: HelperSpawner,
        caps: BitrateCaps,
        profile: EncodedProfile = EncodedProfile.CONSTRAINED_BASELINE,
    ) -> None:
        self._driver = driver
        self._spawn = spawn
        self._caps = caps
        self._profile = profile
        self._helper: HelperConnection | None = None
        self._host: str | None = None
        self._reading: asyncio.Task[None] | None = None
        self._starting: asyncio.Lock | None = None
        self._viewings: dict[str, _Viewing] = {}
        self._controls: set[asyncio.Task[None]] = set()

    @property
    def serving(self) -> bool:
        return self._helper is not None

    @property
    def host(self) -> str | None:
        return self._host

    def viewing(self, handoff: Handoff) -> bool:
        return handoff.token in self._viewings

    async def admit(self, handoff: Handoff) -> str:
        helper = await self._ensure_helper()
        viewing = _Viewing(handoff, asyncio.get_running_loop().create_future())
        self._viewings[handoff.token] = viewing
        try:
            await self._write(
                helper,
                encode_message(
                    {
                        "type": "open",
                        "handoff": handoff.token,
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
        except BaseException:
            del self._viewings[handoff.token]
            viewing.opened.cancel()
            raise
        viewing.tasks = [
            asyncio.ensure_future(
                forward_viewer_input(self._driver, handoff, viewing.pending)
            ),
            asyncio.ensure_future(self._stream(viewing)),
        ]
        return link

    async def revoke(self, handoff: Handoff) -> None:
        viewing = self._viewings.pop(handoff.token, None)
        if viewing is not None:
            outcome = (
                handoff.ending.result()
                if handoff.ending.done()
                else HandoffOutcome.CLOSED
            )
            helper = self._helper
            if helper is not None:
                with contextlib.suppress(ConnectionError, RuntimeError):
                    await self._write(
                        helper,
                        encode_message(
                            {
                                "type": "close",
                                "handoff": handoff.token,
                                "outcome": outcome.value,
                            }
                        ),
                    )
            await self._stop_viewing(viewing)

    async def close(self) -> None:
        for viewing in tuple(self._viewings.values()):
            viewing.handoff.finish(HandoffOutcome.CLOSED)
            await self._stop_viewing(viewing)
        self._viewings.clear()
        helper, self._helper = self._helper, None
        self._host = None
        reading, self._reading = self._reading, None
        controls = tuple(self._controls)
        for control in controls:
            control.cancel()
        await asyncio.gather(*controls, return_exceptions=True)
        if helper is None:
            return
        helper.writer.close()
        with contextlib.suppress(ConnectionError):
            await helper.writer.wait_closed()
        try:
            await asyncio.wait_for(helper.process.wait(), HELPER_STOP_SECONDS)
        except TimeoutError:
            with contextlib.suppress(ProcessLookupError):
                helper.process.kill()
            await helper.process.wait()
        if reading is not None:
            reading.cancel()
            await asyncio.gather(reading, return_exceptions=True)

    async def _ensure_helper(self) -> HelperConnection:
        if self._starting is None:
            self._starting = asyncio.Lock()
        async with self._starting:
            if self._helper is not None:
                return self._helper
            helper = await self._spawn()
            try:
                self._host = await asyncio.wait_for(
                    self._await_ready(helper), HELPER_READY_SECONDS
                )
            except BaseException:
                helper.writer.close()
                with contextlib.suppress(ProcessLookupError):
                    helper.process.kill()
                await helper.process.wait()
                raise
            self._helper = helper
            self._reading = asyncio.ensure_future(self._read(helper))
            return helper

    async def _await_ready(self, helper: HelperConnection) -> str:
        try:
            frame = await read_frame(helper.reader)
        except ChannelClosedError as error:
            code = await helper.process.wait()
            raise HelperRefusedError(
                f"the tailnet helper stopped before it was ready (exit {code})"
            ) from error
        if not isinstance(frame, MessageFrame) or frame.message.get("type") != "ready":
            raise ChannelProtocolError("the tailnet helper did not report ready")
        host = frame.message.get("host")
        if not isinstance(host, str) or not host:
            raise ChannelProtocolError("the tailnet helper reported no host")
        return host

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
                if not viewing.opened.done():
                    viewing.opened.set_exception(
                        HelperRefusedError("the tailnet helper stopped")
                    )
                viewing.handoff.finish(HandoffOutcome.CLOSED)

    async def _dispatch(self, message: Mapping[str, object]) -> None:
        kind = message.get("type")
        token = message.get("handoff")
        viewing = self._viewings.get(token) if isinstance(token, str) else None
        if kind == "refused":
            detail = str(message.get("detail", "the tailnet helper refused"))
            if viewing is not None and not viewing.opened.done():
                viewing.opened.set_exception(HelperRefusedError(detail))
            return
        if viewing is None:
            return
        if kind == "opened":
            link = message.get("link")
            if isinstance(link, str) and not viewing.opened.done():
                viewing.opened.set_result(link)
        elif kind in {"input", "report"}:
            payload = message.get("message")
            if kind == "input" and isinstance(payload, str):
                parsed = parse_viewer_message(payload)
                if parsed is not None:
                    await viewing.pending.put(parsed)
        elif kind == "viewer":
            with contextlib.suppress(ValueError):
                viewing.transports.put_nowait(
                    ViewTransport(str(message.get("transport")))
                )
        elif kind == "viewer_gone":
            viewing.transports.put_nowait(None)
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

    def _control(
        self, viewing: _Viewing, *, bitrate: int | None = None, keyframe: bool = False
    ) -> None:
        if not viewing.encoded:
            return

        async def control() -> None:
            with contextlib.suppress(Exception):
                await self._driver.stream_control(
                    viewing.handoff.tab_id, bitrate=bitrate, keyframe=keyframe
                )

        task = asyncio.ensure_future(control())
        self._controls.add(task)
        task.add_done_callback(self._controls.discard)

    async def _stream(self, viewing: _Viewing) -> None:
        token = viewing.handoff.token
        tab_id = viewing.handoff.tab_id

        def on_encoded(message: EncodedMessage) -> None:
            self._send(
                encode_binary(
                    {"type": "media", "handoff": token, "media": dict(message.header)},
                    message.payload,
                )
            )

        def on_frame(frame: DriverFrame) -> None:
            self._send(
                encode_binary(
                    {"type": "media", "handoff": token, "media": jpeg_media(frame)},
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
                        "handoff": viewing.handoff.token,
                        "reason": ViewFallback.NO_H264.value,
                    }
                ),
            )

    async def _stop_viewing(self, viewing: _Viewing) -> None:
        if not viewing.opened.done():
            viewing.opened.cancel()
        for task in viewing.tasks:
            task.cancel()
        await asyncio.gather(*viewing.tasks, return_exceptions=True)
