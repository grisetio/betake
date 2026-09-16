"""Authenticated Unix-socket broker for semantic browser operations."""

from __future__ import annotations

import asyncio
import ctypes
import os
import socket
import uuid
from collections import deque
from collections.abc import Callable, Iterable, Mapping
from pathlib import Path
from typing import cast

from .authority import (
    AdministratorCredential,
    WorkspaceAuthorityStore,
    WorkspaceCredential,
)
from .driver import DriverPageOpened, DriverTab, SemanticDriver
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
    NOT_FOUND,
    TAB_LIMIT_REACHED,
    UNSUPPORTED_OPERATION,
)
from .protocol.requests import INVALID_REQUEST
from .registry import REGISTRY, Authority, Command

_READ_CHUNK_BYTES = 64 * 1024
_MAX_WORKSPACE_TABS = 8

_AuthenticatedCredential = WorkspaceCredential | AdministratorCredential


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
        administrator_credentials: Iterable[AdministratorCredential] = (),
        workspace_authority_path: Path | None = None,
        peer_uid: Callable[[socket.socket], int] = _peer_effective_uid,
        effective_uid: int | None = None,
    ) -> None:
        self.socket_path = Path(socket_path)
        self._workspace_authority = WorkspaceAuthorityStore(
            workspace_authority_path, credentials
        )
        self._administrator_credentials = tuple(administrator_credentials)
        self._driver = driver
        self._peer_uid = peer_uid
        self._effective_uid = os.geteuid() if effective_uid is None else effective_uid
        self._server: asyncio.Server | None = None
        self._socket_identity: tuple[int, int] | None = None
        self._instance_id = str(uuid.uuid4())
        self._request_statuses: dict[tuple[str, str], str] = {}
        self._tabs: dict[str, tuple[str | None, DriverTab]] = {}
        self._workspace_tab_ids: dict[str, list[str]] = {}
        self._current_tabs: dict[str, str] = {}
        self._workspace_warnings: dict[str, deque[dict[str, object]]] = {}
        self._tab_lock = asyncio.Lock()
        self._driver.set_page_opened_handler(self._page_opened)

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
        metadata = self.socket_path.stat()
        self._socket_identity = (metadata.st_dev, metadata.st_ino)

    async def close(self) -> None:
        if self._server is None:
            return
        self._server.close()
        await self._server.wait_closed()
        self._server = None
        try:
            metadata = self.socket_path.stat()
        except FileNotFoundError:
            pass
        else:
            if self._socket_identity == (metadata.st_dev, metadata.st_ino):
                self.socket_path.unlink()
        self._socket_identity = None

    def _authenticate(self, credential: str) -> _AuthenticatedCredential | None:
        administrator_match: AdministratorCredential | None = None
        for candidate in self._administrator_credentials:
            if candidate.matches(credential):
                administrator_match = candidate
        workspace_match = self._workspace_authority.authenticate(credential)
        return administrator_match if administrator_match is not None else workspace_match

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
            authority = self._authority(credential)
            workspace_id = (
                credential.workspace_id
                if isinstance(credential, WorkspaceCredential)
                else None
            )
            await _send_message(
                writer,
                {
                    "type": "welcome",
                    "protocol": {"major": version.major, "minor": version.minor},
                    "broker_instance_id": self._instance_id,
                    "principal": credential.principal,
                    "authority": authority.value,
                    "workspace": (
                        {"id": workspace_id} if workspace_id is not None else None
                    ),
                },
            )

            request = Request.parse(await messages.receive())
            if isinstance(credential, WorkspaceCredential):
                current = self._workspace_authority.authenticate(handshake.credential)
                if current != credential:
                    await self._reject(writer)
                    return
            command = self._command(request.operation)
            if command is not None and command.authority is authority:
                try:
                    command.validate_wire_arguments(request.arguments)
                except ValueError as error:
                    raise ProtocolViolation(INVALID_REQUEST, str(error)) from error
            await _send_message(writer, Acceptance(request.request_id).to_message())
            result: Mapping[str, object] | None = None
            operation_error: ProtocolError | None = None
            try:
                ensure_operation_available(request.operation, version.minor)
                result = await self._execute(
                    credential, request.operation, request.arguments
                )
            except ProtocolError as error:
                operation_error = error
            warnings = (
                self._drain_warnings(credential.workspace_id)
                if isinstance(credential, WorkspaceCredential)
                else ()
            )
            terminal = TerminalResult(
                request.request_id,
                result=result,
                error=operation_error,
                warnings=warnings,
            )
            if isinstance(credential, WorkspaceCredential):
                self._request_statuses[(credential.workspace_id, request.request_id)] = (
                    "succeeded" if terminal.succeeded else "failed"
                )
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
    def _authority(credential: _AuthenticatedCredential) -> Authority:
        if isinstance(credential, AdministratorCredential):
            return Authority.ADMINISTRATOR
        return Authority.WORKSPACE

    @staticmethod
    def _command(operation: str) -> Command | None:
        return next(
            (candidate for candidate in REGISTRY if candidate.operation == operation),
            None,
        )

    def _drain_warnings(
        self, workspace_id: str
    ) -> tuple[Mapping[str, object], ...]:
        warnings = self._workspace_warnings.get(workspace_id)
        if not warnings:
            return ()
        drained = tuple(warnings)
        warnings.clear()
        return drained

    async def _page_opened(self, event: DriverPageOpened) -> None:
        owner: str | None = None
        async with self._tab_lock:
            if event.opener_tab_id is not None:
                opener = self._tabs.get(event.opener_tab_id)
                if opener is not None:
                    owner = opener[0]
            owned_tabs = (
                self._workspace_tab_ids.setdefault(owner, [])
                if owner is not None
                else []
            )
            overflow = owner is not None and len(owned_tabs) >= _MAX_WORKSPACE_TABS
            if not overflow:
                self._tabs[event.tab.tab_id] = (owner, event.tab)
                if owner is not None:
                    owned_tabs.append(event.tab.tab_id)
        if not overflow:
            return
        assert owner is not None
        await self._driver.close_tab(event.tab.tab_id)
        detail = (
            f"popup {event.tab.tab_id} from {event.opener_tab_id} was closed "
            f"because workspace {owner} already owns {_MAX_WORKSPACE_TABS} tabs"
        )
        warning: dict[str, object] = {
            "code": "popup_closed_tab_limit",
            "detail": detail,
            "tab_id": event.tab.tab_id,
            "opener_tab_id": event.opener_tab_id,
            "limit": _MAX_WORKSPACE_TABS,
        }
        self._workspace_warnings.setdefault(owner, deque()).append(warning)

    async def _workspace_tab(
        self, workspace_id: str, requested_tab_id: object | None
    ) -> DriverTab:
        if requested_tab_id is not None:
            tab_id = cast("str", requested_tab_id)
            owned = self._tabs.get(tab_id)
            if owned is None or owned[0] != workspace_id:
                raise ProtocolError(NOT_FOUND, "tab was not found")
            return owned[1]
        current_id = self._current_tabs.get(workspace_id)
        if current_id is not None:
            return self._tabs[current_id][1]
        tab = await self._driver.create_tab()
        self._tabs[tab.tab_id] = (workspace_id, tab)
        self._workspace_tab_ids.setdefault(workspace_id, []).append(tab.tab_id)
        self._current_tabs[workspace_id] = tab.tab_id
        return tab

    async def _record_navigation(
        self, workspace_id: str, tab: DriverTab
    ) -> Mapping[str, object]:
        async with self._tab_lock:
            self._tabs[tab.tab_id] = (workspace_id, tab)
        return {"tab_id": tab.tab_id, "final_url": tab.url, "title": tab.title}

    async def _execute(
        self,
        credential: _AuthenticatedCredential,
        operation: str,
        arguments: Mapping[str, object],
    ) -> Mapping[str, object]:
        command = self._command(operation)
        if command is None or command.authority is not self._authority(credential):
            raise ProtocolError(
                UNSUPPORTED_OPERATION, f"operation {operation!r} is unavailable"
            )
        if operation == "page.open":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab = await self._workspace_tab(
                    workspace.workspace_id, arguments.get("tab_id")
                )
            navigated = await self._driver.navigate(
                tab.tab_id,
                cast("str", arguments["url"]),
                wait_until="domcontentloaded",
            )
            return await self._record_navigation(workspace.workspace_id, navigated)
        if operation in {"page.back", "page.forward", "page.reload"}:
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab = await self._workspace_tab(
                    workspace.workspace_id, arguments.get("tab_id")
                )
            if operation == "page.reload":
                navigated = await self._driver.reload(
                    tab.tab_id, wait_until="domcontentloaded"
                )
            else:
                navigated = await self._driver.traverse_history(
                    tab.tab_id,
                    operation.removeprefix("page."),
                    wait_until="domcontentloaded",
                )
            return await self._record_navigation(workspace.workspace_id, navigated)
        if operation == "page.get_url":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab = await self._workspace_tab(
                    workspace.workspace_id, arguments.get("tab_id")
                )
            return {"url": await self._driver.get_url(tab.tab_id)}
        if operation == "tab.list":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                await self._workspace_tab(workspace.workspace_id, None)
                current_id = self._current_tabs[workspace.workspace_id]
                tabs = [
                    self._tabs[tab_id][1]
                    for tab_id in self._workspace_tab_ids[workspace.workspace_id]
                ]
            return {
                "tabs": [
                    {
                        "tab_id": tab.tab_id,
                        "url": tab.url,
                        "title": tab.title,
                        "current": tab.tab_id == current_id,
                    }
                    for tab in tabs
                ],
                "count": len(tabs),
                "limit": _MAX_WORKSPACE_TABS,
            }
        if operation == "tab.new":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab_ids = self._workspace_tab_ids.setdefault(
                    workspace.workspace_id, []
                )
                if len(tab_ids) >= _MAX_WORKSPACE_TABS:
                    raise ProtocolError(
                        TAB_LIMIT_REACHED,
                        "workspace already owns the maximum of 8 tabs",
                    )
                tab = await self._driver.create_tab()
                self._tabs[tab.tab_id] = (workspace.workspace_id, tab)
                self._workspace_tab_ids.setdefault(workspace.workspace_id, []).append(
                    tab.tab_id
                )
                self._current_tabs[workspace.workspace_id] = tab.tab_id
            url = arguments.get("url")
            if url is not None:
                tab = await self._driver.navigate(
                    tab.tab_id,
                    cast("str", url),
                    wait_until="domcontentloaded",
                )
                await self._record_navigation(workspace.workspace_id, tab)
            return {"tab_id": tab.tab_id, "url": tab.url, "title": tab.title}
        if operation == "tab.select":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab = await self._workspace_tab(
                    workspace.workspace_id, arguments["tab_id"]
                )
                self._current_tabs[workspace.workspace_id] = tab.tab_id
            return {"tab_id": tab.tab_id}
        if operation == "tab.close":
            workspace = cast("WorkspaceCredential", credential)
            async with self._tab_lock:
                tab = await self._workspace_tab(
                    workspace.workspace_id, arguments["tab_id"]
                )
            await self._driver.close_tab(tab.tab_id)
            async with self._tab_lock:
                tab_ids = self._workspace_tab_ids[workspace.workspace_id]
                tab_ids.remove(tab.tab_id)
                self._tabs.pop(tab.tab_id)
                if not tab_ids:
                    replacement = await self._driver.create_tab()
                    self._tabs[replacement.tab_id] = (
                        workspace.workspace_id,
                        replacement,
                    )
                    tab_ids.append(replacement.tab_id)
                current_id = self._current_tabs.get(workspace.workspace_id)
                if current_id == tab.tab_id or current_id is None:
                    self._current_tabs[workspace.workspace_id] = tab_ids[-1]
                current_id = self._current_tabs[workspace.workspace_id]
            return {"closed_tab_id": tab.tab_id, "current_tab_id": current_id}
        if operation == "request.status":
            workspace = cast("WorkspaceCredential", credential)
            request_id = cast("str", arguments["request_id"])
            status = self._request_statuses.get((workspace.workspace_id, request_id))
            if status is None:
                raise ProtocolError(NOT_FOUND, "request was not found")
            return {"request_id": request_id, "status": status}
        if operation == "admin.tab.list":
            async with self._tab_lock:
                tabs = tuple(self._tabs.values())
                current_tabs = dict(self._current_tabs)
            return {
                "tabs": [
                    {
                        "tab_id": tab.tab_id,
                        "url": tab.url,
                        "title": tab.title,
                        "ownership": "owned" if owner is not None else "unowned",
                        **(
                            {
                                "workspace_id": owner,
                                "current": current_tabs.get(owner) == tab.tab_id,
                            }
                            if owner is not None
                            else {}
                        ),
                    }
                    for owner, tab in tabs
                ]
            }
        if operation == "admin.tab.claim":
            tab_id = cast("str", arguments["tab_id"])
            workspace_id = cast("str", arguments["workspace_id"])
            if not any(
                workspace.workspace_id == workspace_id
                for workspace in self._workspace_authority.list()
            ):
                raise ProtocolError(NOT_FOUND, "workspace was not found")
            async with self._tab_lock:
                record = self._tabs.get(tab_id)
                if record is None or record[0] is not None:
                    raise ProtocolError(NOT_FOUND, "unowned tab was not found")
                tab_ids = self._workspace_tab_ids.setdefault(workspace_id, [])
                if len(tab_ids) >= _MAX_WORKSPACE_TABS:
                    raise ProtocolError(
                        TAB_LIMIT_REACHED,
                        "workspace already owns the maximum of 8 tabs",
                    )
                self._tabs[tab_id] = (workspace_id, record[1])
                tab_ids.append(tab_id)
                self._current_tabs.setdefault(workspace_id, tab_id)
            return {"tab_id": tab_id, "workspace_id": workspace_id}
        if operation == "admin.tab.release":
            tab_id = cast("str", arguments["tab_id"])
            async with self._tab_lock:
                record = self._tabs.get(tab_id)
                if record is None or record[0] is None:
                    raise ProtocolError(NOT_FOUND, "owned tab was not found")
                owner = record[0]
                self._tabs[tab_id] = (None, record[1])
                tab_ids = self._workspace_tab_ids[owner]
                tab_ids.remove(tab_id)
                if self._current_tabs.get(owner) == tab_id:
                    if tab_ids:
                        self._current_tabs[owner] = tab_ids[-1]
                    else:
                        self._current_tabs.pop(owner, None)
            return {"tab_id": tab_id, "ownership": "unowned"}
        if operation == "admin.tab.close":
            tab_id = cast("str", arguments["tab_id"])
            async with self._tab_lock:
                record = self._tabs.get(tab_id)
                if record is None:
                    raise ProtocolError(NOT_FOUND, "tab was not found")
            await self._driver.close_tab(tab_id)
            async with self._tab_lock:
                self._tabs.pop(tab_id)
                owner = record[0]
                if owner is not None:
                    tab_ids = self._workspace_tab_ids[owner]
                    tab_ids.remove(tab_id)
                    if not tab_ids:
                        replacement = await self._driver.create_tab()
                        self._tabs[replacement.tab_id] = (owner, replacement)
                        tab_ids.append(replacement.tab_id)
                    if self._current_tabs.get(owner) == tab_id:
                        self._current_tabs[owner] = tab_ids[-1]
            return {"tab_id": tab_id}
        if operation == "admin.workspace.create":
            return self._workspace_authority.create().to_result()
        if operation == "admin.workspace.list":
            return {
                "workspaces": [
                    {
                        "workspace_id": workspace.workspace_id,
                        "principal": workspace.principal,
                    }
                    for workspace in self._workspace_authority.list()
                ]
            }
        if operation == "admin.workspace.rotate":
            workspace_id = cast("str", arguments["workspace_id"])
            issued = self._workspace_authority.rotate(workspace_id)
            if issued is None:
                raise ProtocolError(NOT_FOUND, "workspace was not found")
            return issued.to_result()
        if operation == "admin.workspace.close":
            workspace_id = cast("str", arguments["workspace_id"])
            if not any(
                item.workspace_id == workspace_id
                for item in self._workspace_authority.list()
            ):
                raise ProtocolError(NOT_FOUND, "workspace was not found")
            disposition = cast("str", arguments["tabs"])
            async with self._tab_lock:
                tab_ids = tuple(self._workspace_tab_ids.get(workspace_id, ()))
            await self._driver.dispose_workspace_tabs(
                workspace_id, tab_ids, disposition
            )
            async with self._tab_lock:
                self._workspace_tab_ids.pop(workspace_id, None)
                for tab_id in tab_ids:
                    owned = self._tabs.get(tab_id)
                    if owned is None:
                        continue
                    if disposition == "release":
                        self._tabs[tab_id] = (None, owned[1])
                    else:
                        self._tabs.pop(tab_id)
                self._current_tabs.pop(workspace_id, None)
                self._workspace_warnings.pop(workspace_id, None)
            if self._workspace_authority.close(workspace_id) is None:
                raise ProtocolError(NOT_FOUND, "workspace was not found")
            return {"workspace_id": workspace_id}
        raise ProtocolError(
            UNSUPPORTED_OPERATION, f"operation {operation!r} is not implemented"
        )
