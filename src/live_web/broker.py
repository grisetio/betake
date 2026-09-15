"""Authenticated Unix-socket broker for semantic browser operations."""

from __future__ import annotations

import asyncio
import ctypes
import hashlib
import hmac
import os
import socket
import struct
import uuid
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import cast

from .driver import SemanticDriver
from .protocol import (
    BROKER_PROTOCOL_RANGE,
    MAX_FRAME_BYTES,
    Acceptance,
    ConnectionRole,
    Handshake,
    ProtocolError,
    ProtocolViolation,
    Request,
    TerminalResult,
    decode_payload,
    encode_frame,
    ensure_operation_available,
    negotiate_handshake,
)
from .registry import REGISTRY, Authority

_LENGTH_PREFIX = struct.Struct(">I")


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


async def _read_message(reader: asyncio.StreamReader) -> dict[str, object]:
    prefix = await reader.readexactly(_LENGTH_PREFIX.size)
    (length,) = _LENGTH_PREFIX.unpack(prefix)
    if length > MAX_FRAME_BYTES:
        raise ProtocolViolation(
            "frame_too_large",
            f"declared frame of {length} bytes exceeds the {MAX_FRAME_BYTES}-byte limit",
        )
    return decode_payload(await reader.readexactly(length))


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
        await _send_message(
            writer,
            {
                "type": "error",
                "error": {
                    "code": "authentication_failed",
                    "detail": "peer or credential was not accepted",
                },
            },
        )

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

            handshake = Handshake.parse(await _read_message(reader))
            credential = self._authenticate(handshake.credential)
            if credential is None:
                await self._reject(writer)
                return
            if handshake.role is not ConnectionRole.COMMAND:
                raise ProtocolViolation(
                    "invalid_handshake",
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

            request = Request.parse(await _read_message(reader))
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
        except asyncio.IncompleteReadError:
            pass
        finally:
            writer.close()
            await writer.wait_closed()

    async def _execute(
        self, operation: str, arguments: Mapping[str, object]
    ) -> Mapping[str, object]:
        command = next(
            (candidate for candidate in REGISTRY if candidate.operation == operation),
            None,
        )
        if command is None or command.authority is not Authority.WORKSPACE:
            raise ProtocolError(
                "unsupported_operation", f"operation {operation!r} is unavailable"
            )
        if operation != "page.get_url":
            raise ProtocolError(
                "unsupported_operation", f"operation {operation!r} is not implemented"
            )

        tab_id = arguments.get("tab_id")
        if tab_id is not None and not isinstance(tab_id, str):
            raise ProtocolViolation("invalid_request", "tab_id must be a string")
        queue_timeout = arguments.get("queue_timeout_ms")
        if (
            isinstance(queue_timeout, bool)
            or not isinstance(queue_timeout, int)
            or queue_timeout <= 0
        ):
            raise ProtocolViolation(
                "invalid_request", "queue_timeout_ms must be a positive integer"
            )
        unknown = set(arguments) - {"tab_id", "timeout_ms", "queue_timeout_ms"}
        if unknown:
            raise ProtocolViolation(
                "invalid_request", f"unknown arguments: {', '.join(sorted(unknown))}"
            )
        timeout = arguments.get("timeout_ms")
        if timeout is not None and (
            isinstance(timeout, bool) or not isinstance(timeout, int) or timeout <= 0
        ):
            raise ProtocolViolation(
                "invalid_request", "timeout_ms must be a positive integer"
            )
        return {"url": await self._driver.get_url(tab_id)}
