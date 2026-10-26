from __future__ import annotations

import os
import socket
import uuid
from collections import deque
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol, cast

from .diagnostics import DebugTrace
from .protected_fs import ProtectedPathError, verify_private_file
from .protocol import (
    Acceptance,
    FrameDecoder,
    HandshakeResult,
    ProtocolViolation,
    Request,
    TerminalResult,
    encode_frame,
)
from .registry import Authority, command_for_operation
from .session import SESSION_ENVIRONMENT_VARIABLE

_READ_CHUNK_BYTES = 64 * 1024


class SemanticCommand(Protocol):
    @property
    def operation(self) -> str: ...

    @property
    def arguments(self) -> Mapping[str, object]: ...

    @property
    def debug(self) -> bool: ...


@dataclass(frozen=True)
class ClientResult:
    request_id: str
    result: Mapping[str, object]
    warnings: tuple[Mapping[str, object], ...] = ()
    debug: DebugTrace | None = None


class MalformedBrokerResponse(RuntimeError):
    pass


class ClientOperationError(Exception):
    def __init__(
        self,
        code: str,
        detail: str,
        request_id: str | None = None,
        warnings: tuple[Mapping[str, object], ...] = (),
        debug: DebugTrace | None = None,
    ) -> None:
        super().__init__(detail)
        self.code = code
        self.detail = detail
        self.request_id = request_id
        self.warnings = warnings
        self.debug = debug


class _MessageReceiver:
    def __init__(self, connection: socket.socket) -> None:
        self._connection = connection
        self._decoder = FrameDecoder()
        self._messages: deque[dict[str, object]] = deque()

    def receive(self) -> dict[str, object]:
        while not self._messages:
            data = self._connection.recv(_READ_CHUNK_BYTES)
            if not data:
                raise RuntimeError("broker closed the connection")
            self._messages.extend(self._decoder.feed(data))
        return self._messages.popleft()


def _send_message(connection: socket.socket, message: Mapping[str, object]) -> None:
    connection.sendall(encode_frame(message))


def _error_fields(message: Mapping[str, object]) -> tuple[str, str] | None:
    if message.get("type") != "error":
        return None
    error = message.get("error")
    if not isinstance(error, Mapping):
        raise MalformedBrokerResponse("broker sent a malformed error")
    code = error.get("code")
    detail = error.get("detail")
    if not isinstance(code, str) or not isinstance(detail, str):
        raise MalformedBrokerResponse("broker sent a malformed error")
    return code, detail


def _credential(path: Path) -> str:
    try:
        verify_private_file(path)
    except ProtectedPathError as error:
        raise RuntimeError(
            "credential path must be a mode-0600 regular file"
        ) from error
    value = path.read_text(encoding="utf-8").strip()
    if not value:
        raise RuntimeError("credential file is empty")
    return value


def _identity(operation: str) -> dict[str, str]:
    registered = command_for_operation(operation)
    if registered is not None and registered.authority is Authority.ADMINISTRATOR:
        credential_value = os.environ.get("LIVE_WEB_CREDENTIAL_PATH")
        if not credential_value:
            raise RuntimeError(
                "LIVE_WEB_CREDENTIAL_PATH must name the administrator credential file"
            )
        return {"credential": _credential(Path(credential_value))}
    session = os.environ.get(SESSION_ENVIRONMENT_VARIABLE)
    return {"session": session} if session else {}


def dispatch(command: SemanticCommand) -> ClientResult:

    socket_value = os.environ.get("LIVE_WEB_SOCKET_PATH")
    if not socket_value:
        raise RuntimeError("LIVE_WEB_SOCKET_PATH must name the local broker")
    identity = _identity(command.operation)

    request_id = str(uuid.uuid4())
    request_sent = False
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.connect(socket_value)
        receiver = _MessageReceiver(connection)
        try:
            _send_message(
                connection,
                {
                    "type": "hello",
                    "protocol": {"major": 1, "minors": [0]},
                    "role": "command",
                    **identity,
                    "client": "live-web",
                },
            )
            welcome = receiver.receive()
            error = _error_fields(welcome)
            if error is not None:
                raise ClientOperationError(*error)
            HandshakeResult.parse(welcome)

            _send_message(
                connection,
                Request(
                    request_id,
                    command.operation,
                    command.arguments,
                    debug=command.debug,
                ).to_message(),
            )
            request_sent = True
            accepted_message = receiver.receive()
            error = _error_fields(accepted_message)
            if error is not None:
                raise ClientOperationError(*error, request_id=request_id)
            accepted = Acceptance.parse(accepted_message)
            if accepted.request_id != request_id:
                raise RuntimeError("broker accepted a different request")

            terminal_message = receiver.receive()
            error = _error_fields(terminal_message)
            if error is not None:
                raise ClientOperationError(*error, request_id=request_id)
            terminal = TerminalResult.parse(terminal_message)
            if terminal.request_id != request_id:
                raise RuntimeError("broker returned a different request")
            if terminal.error is not None:
                raise ClientOperationError(
                    terminal.error.code,
                    terminal.error.detail,
                    request_id,
                    terminal.warnings,
                    terminal.debug,
                )
            return ClientResult(
                request_id,
                cast("Mapping[str, object]", terminal.result),
                terminal.warnings,
                terminal.debug,
            )
        except ProtocolViolation as error:
            detail = f"broker sent an invalid protocol message: {error}"
            if request_sent:
                detail = f"{detail}; request_id={request_id}"
            raise MalformedBrokerResponse(detail) from error
        except (OSError, RuntimeError) as error:
            if request_sent:
                raise RuntimeError(f"{error}; request_id={request_id}") from error
            raise
