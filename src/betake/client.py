from __future__ import annotations

import errno
import os
import socket
import uuid
from collections import deque
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Final, Protocol, cast

from .diagnostics import DebugTrace
from .protocol import (
    Acceptance,
    FrameDecoder,
    HandshakeResult,
    ProtocolViolation,
    Request,
    TerminalResult,
    encode_frame,
)
from .session import SESSION_ENVIRONMENT_VARIABLE

_READ_CHUNK_BYTES = 64 * 1024
_TELL_THE_USER: Final = (
    "tell the user, and run the command again once they say it is fixed"
)
BROKER_NOT_RUNNING: Final = (
    "the broker is not running; tell the user, and run the command again once "
    "they say it is running"
)
BROKER_DENIED: Final = (
    f"betake may not connect to the broker's socket; {_TELL_THE_USER}"
)
BROKER_UNREACHABLE: Final = f"betake cannot reach the broker; {_TELL_THE_USER}"
SOCKET_PATH_UNSET: Final = f"BETAKE_SOCKET_PATH is not set; {_TELL_THE_USER}"
SOCKET_PATH_TOO_LONG: Final = (
    f"BETAKE_SOCKET_PATH is too long for a socket path; {_TELL_THE_USER}"
)
BROKER_CLOSED_BEFORE_START: Final = (
    "the broker closed the connection before the command started; run it again, "
    "and tell the user if it closes again"
)
_NO_LISTENER_ERRNOS: Final = frozenset(
    {
        errno.ENOENT,
        errno.ECONNREFUSED,
        errno.ENOTSOCK,
        errno.ENOTDIR,
        errno.ELOOP,
        errno.EPROTOTYPE,
    }
)
_DENIED_ERRNOS: Final = frozenset({errno.EACCES, errno.EPERM})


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


class BrokerClosed(RuntimeError):
    pass


class BrokerUnreachable(RuntimeError):
    pass


def connect_failure(error: OSError) -> str:
    if error.errno is None or error.errno == errno.ENAMETOOLONG:
        return SOCKET_PATH_TOO_LONG
    if error.errno in _NO_LISTENER_ERRNOS:
        return BROKER_NOT_RUNNING
    if error.errno in _DENIED_ERRNOS:
        return BROKER_DENIED
    return BROKER_UNREACHABLE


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
                raise BrokerClosed("broker closed the connection")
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


def _identity() -> dict[str, str]:
    session = os.environ.get(SESSION_ENVIRONMENT_VARIABLE)
    return {"session": session} if session else {}


def dispatch(
    command: SemanticCommand, usage: Mapping[str, object] | None = None
) -> ClientResult:

    socket_value = os.environ.get("BETAKE_SOCKET_PATH")
    if not socket_value:
        raise BrokerUnreachable(SOCKET_PATH_UNSET)
    identity = _identity()

    request_id = str(uuid.uuid4())
    request_sent = False
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        try:
            connection.connect(socket_value)
        except OSError as error:
            raise BrokerUnreachable(connect_failure(error)) from error
        receiver = _MessageReceiver(connection)
        try:
            _send_message(
                connection,
                {
                    "type": "hello",
                    "protocol": {"major": 1, "minors": [0]},
                    "role": "command",
                    **identity,
                    "client": "betake",
                    **(usage or {}),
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
            if isinstance(error, (OSError, BrokerClosed)):
                raise BrokerUnreachable(BROKER_CLOSED_BEFORE_START) from error
            raise
