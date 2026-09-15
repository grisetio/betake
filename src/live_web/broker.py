"""Authenticated Unix-socket broker for semantic browser operations."""

from __future__ import annotations

import asyncio
import ctypes
import hashlib
import hmac
import os
import socket
import uuid
from collections import deque
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import cast

from .driver import SemanticDriver
from .protocol import (
    BROKER_PROTOCOL_RANGE,
    Acceptance,
    ConnectionRole,
    FrameDecoder,
    Handshake,
    ProtocolError,
    ProtocolViolation,
    Request,
    TerminalResult,
    encode_frame,
    ensure_operation_available,
    negotiate_handshake,
)
from .protocol.errors import (
    AUTHENTICATION_FAILED,
    INVALID_HANDSHAKE,
    UNSUPPORTED_OPERATION,
)
from .protocol.requests import INVALID_REQUEST
from .registry import REGISTRY, Authority, Command

_READ_CHUNK_BYTES = 64 * 1024


def _credential_digest(principal: str, workspace_id: str, credential: str) -> bytes:
    value = f"live-web-v1\0{principal}\0{workspace_id}\0{credential}".encode()
    return hashlib.sha256(value).digest()


@dataclass(frozen=True)
class WorkspaceCredential:
    """Stored verifier and immutable workspace scope."""

    principal: str
    workspace_id: str
    verifier: bytes

    @classmethod
    def create(
        cls, *, principal: str, workspace_id: str, credential: str
    ) -> WorkspaceCredential:
        if not principal or not workspace_id or not credential:
            raise ValueError("credential scope and value must be non-empty")
        return cls(
            principal=principal,
            workspace_id=workspace_id,
            verifier=_credential_digest(principal, workspace_id, credential),
        )

    def matches(self, credential: str) -> bool:
        candidate = _credential_digest(self.principal, self.workspace_id, credential)
        return hmac.compare_digest(self.verifier, candidate)


def _peer_effective_uid(connection: socket.socket) -> int:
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
    """Signal that the peer closed its connection between protocol messages."""


class _AsyncMessageReader:
    """Adapt an asyncio byte stream to the protocol's streaming decoder."""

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
    """One private socket serving authenticated command connections."""

    def __init__(
        self,
        socket_path: Path,
        *,
        credentials: Iterable[WorkspaceCredential],
        driver: SemanticDriver,
        peer_uid: Callable[[socket.socket], int] = _peer_effective_uid,
        effective_uid: int | None = None,
    ) -> None:
        self.socket_path = Path(socket_path)
        self._credentials = tuple(credentials)
        self._driver = driver
        self._peer_uid = peer_uid
        self._effective_uid = os.geteuid() if effective_uid is None else effective_uid
        self._server: asyncio.Server | None = None
        self._instance_id = str(uuid.uuid4())

    async def start(self) -> None:
        if self._server is not None:
            raise RuntimeError("broker is already started")
        self.socket_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        if self.socket_path.exists():
            raise FileExistsError(self.socket_path)
        self._server = await asyncio.start_unix_server(
            self._handle_connection, path=self.socket_path
        )
        self.socket_path.chmod(0o600)

    async def close(self) -> None:
        if self._server is None:
            return
        self._server.close()
        await self._server.wait_closed()
        self._server = None

    def _authenticate(self, credential: str) -> WorkspaceCredential | None:
        match: WorkspaceCredential | None = None
        for candidate in self._credentials:
            if candidate.matches(credential):
                match = candidate
        return match

    async def _reject(self, writer: asyncio.StreamWriter) -> None:
        error = ProtocolError(
            AUTHENTICATION_FAILED, "peer or credential was not accepted"
        )
        await _send_message(writer, error.to_message())

    async def _handle_connection(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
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
            credential = self._authenticate(handshake.credential)
            if credential is None:
                await self._reject(writer)
                return
            if handshake.role is not ConnectionRole.COMMAND:
                raise ProtocolViolation(
                    INVALID_HANDSHAKE,
                    "this broker path requires a command connection",
                )
            version = negotiate_handshake(handshake, BROKER_PROTOCOL_RANGE)
            await _send_message(
                writer,
                {
                    "type": "welcome",
                    "protocol": {"major": version.major, "minor": version.minor},
                    "broker_instance_id": self._instance_id,
                    "principal": credential.principal,
                    "authority": Authority.WORKSPACE.value,
                    "workspace": {"id": credential.workspace_id},
                },
            )

            request = Request.parse(await messages.receive())
            command = self._workspace_command(request.operation)
            if command is not None:
                try:
                    command.validate_wire_arguments(request.arguments)
                except ValueError as error:
                    raise ProtocolViolation(INVALID_REQUEST, str(error)) from error
            await _send_message(writer, Acceptance(request.request_id).to_message())
            try:
                ensure_operation_available(request.operation, version.minor)
                result = await self._execute(request.operation, request.arguments)
            except ProtocolError as error:
                terminal = TerminalResult(request.request_id, error=error)
            else:
                terminal = TerminalResult(request.request_id, result=result)
            await _send_message(writer, terminal.to_message())
        except ProtocolViolation as error:
            await _send_message(writer, error.to_protocol_error().to_message())
        except ProtocolError as error:
            await _send_message(writer, error.to_message())
        except _PeerClosedConnection:
            pass
        finally:
            writer.close()
            await writer.wait_closed()

    @staticmethod
    def _workspace_command(operation: str) -> Command | None:
        return next(
            (
                candidate
                for candidate in REGISTRY
                if candidate.operation == operation
                and candidate.authority is Authority.WORKSPACE
            ),
            None,
        )

    async def _execute(
        self, operation: str, arguments: Mapping[str, object]
    ) -> Mapping[str, object]:
        command = self._workspace_command(operation)
        if command is None:
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"operation {operation!r} is unavailable"
            )
        if operation != "page.get_url":
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"operation {operation!r} is not implemented"
            )

        tab_id = arguments.get("tab_id")
        return {"url": await self._driver.get_url(cast("str | None", tab_id))}
