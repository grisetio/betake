from __future__ import annotations

import os
import socket
import struct
import subprocess
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import cast

from benchmark.binaries import CLI_ENV, CLI_NAME
from betake.protocol import decode_payload, encode_frame
from tests.hang_guard import HANG_GUARD_SECONDS

_LENGTH_PREFIX = struct.Struct(">I")


def receive_message(connection: socket.socket) -> dict[str, object]:
    prefix = connection.recv(_LENGTH_PREFIX.size)
    if len(prefix) != _LENGTH_PREFIX.size:
        raise RuntimeError("connection closed before the frame prefix")
    (length,) = _LENGTH_PREFIX.unpack(prefix)
    payload = bytearray()
    while len(payload) < length:
        chunk = connection.recv(length - len(payload))
        if not chunk:
            raise RuntimeError("connection closed before the frame payload")
        payload.extend(chunk)
    return decode_payload(bytes(payload))


def result_of(message: Mapping[str, object]) -> dict[str, object]:
    return cast("dict[str, object]", message["result"])


def error_of(message: Mapping[str, object]) -> dict[str, object]:
    return cast("dict[str, object]", message["error"])


def connect_command(
    socket_path: Path,
    *,
    session: str | None = None,
    timeout: float = HANG_GUARD_SECONDS,
) -> socket.socket:
    connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        connection.settimeout(timeout)
        connection.connect(str(socket_path))
        hello: dict[str, object] = {
            "type": "hello",
            "protocol": {"major": 1, "minors": [0]},
            "role": "command",
        }
        if session is not None:
            hello["session"] = session
        connection.sendall(encode_frame(hello))
        welcome = receive_message(connection)
        if welcome.get("type") != "welcome":
            raise RuntimeError(f"broker rejected command connection: {welcome!r}")
        return connection
    except BaseException:
        connection.close()
        raise


class HarnessRefused(RuntimeError):
    def __init__(self, message: Mapping[str, object]) -> None:
        super().__init__(f"broker refused the harness role: {message!r}")
        self.message = message


def tell_harness(
    socket_path: Path,
    operation: str,
    *,
    session: str | None = None,
    timeout: float = HANG_GUARD_SECONDS,
) -> dict[str, object]:
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(timeout)
        connection.connect(str(socket_path))
        hello: dict[str, object] = {
            "type": "hello",
            "protocol": {"major": 1, "minors": [0]},
            "role": "harness",
        }
        if session is not None:
            hello["session"] = session
        connection.sendall(encode_frame(hello))
        welcome = receive_message(connection)
        if welcome.get("type") != "welcome":
            raise HarnessRefused(welcome)
        connection.sendall(
            encode_frame(
                {
                    "type": "request",
                    "request_id": "harness",
                    "operation": operation,
                    "arguments": {},
                }
            )
        )
        answer = receive_message(connection)
        if answer.get("status") != "succeeded":
            raise HarnessRefused(answer)
        return result_of(answer)


def send_command_request(
    connection: socket.socket,
    *,
    request_id: str,
    operation: str,
    arguments: Mapping[str, object],
    debug: bool = False,
) -> None:
    message: dict[str, object] = {
        "type": "request",
        "request_id": request_id,
        "operation": operation,
        "arguments": arguments,
    }
    if debug:
        message["debug"] = True
    connection.sendall(encode_frame(message))


def open_command_request(
    socket_path: Path,
    *,
    session: str | None = None,
    request_id: str,
    operation: str,
    arguments: Mapping[str, object],
    timeout: float = HANG_GUARD_SECONDS,
    debug: bool = False,
) -> socket.socket:
    connection = connect_command(socket_path, session=session, timeout=timeout)
    try:
        send_command_request(
            connection,
            request_id=request_id,
            operation=operation,
            arguments=arguments,
            debug=debug,
        )
        return connection
    except BaseException:
        connection.close()
        raise


def run_cli(
    root: Path,
    arguments: Sequence[str],
    *,
    session: str | None = None,
    start_new_session: bool = False,
    timeout: float = HANG_GUARD_SECONDS,
) -> subprocess.CompletedProcess[str]:
    environment = os.environ.copy()
    environment["BETAKE_SOCKET_PATH"] = str(root / "broker.sock")
    environment.pop("BETAKE_SESSION", None)
    if session is not None:
        environment["BETAKE_SESSION"] = session
    return subprocess.run(
        [project_cli(), *arguments],
        text=True,
        capture_output=True,
        env=environment,
        check=False,
        start_new_session=start_new_session,
        timeout=timeout,
    )


def project_cli(environ: Mapping[str, str] = os.environ) -> Path:
    named = environ.get(CLI_ENV)
    if named:
        executable = Path(named).absolute()
        if not executable.is_file():
            raise RuntimeError(f"{CLI_ENV} names no file: {executable}")
        return executable
    executable = Path(sys.executable).parent / CLI_NAME
    if not executable.is_file():
        raise RuntimeError(f"the project's betake CLI is not at {executable}")
    return executable
