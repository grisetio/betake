from __future__ import annotations

import select
import socket
import socketserver
import struct
import threading
from collections.abc import Collection, Mapping
from types import TracebackType
from typing import Final, Self, cast

from benchmark.switch.sandbox import LOOPBACK

TLS_PORT: Final = 443
API_ENDPOINTS: Final[Mapping[str, frozenset[tuple[str, int]]]] = {
    "pi": frozenset(
        {
            ("chatgpt.com", TLS_PORT),
            ("api.openai.com", TLS_PORT),
            ("auth.openai.com", TLS_PORT),
        }
    ),
    "claude": frozenset({("api.anthropic.com", TLS_PORT)}),
}
HEADER_LIMIT: Final = 8192
RELAY_CHUNK: Final = 65536
CONNECT_TIMEOUT_SECONDS: Final = 15.0
HELLO_TIMEOUT_SECONDS: Final = 15.0
RECORD_HEADER: Final = 5
RECORD_LIMIT: Final = 16384 + 256
HELLO_LIMIT: Final = 1 << 16
HANDSHAKE_RECORD: Final = 0x16
CLIENT_HELLO: Final = 1
SERVER_NAME: Final = 0x0000
HOST_NAME: Final = 0
ENCRYPTED_HELLO: Final = frozenset({0xFE0D, 0xFFCE})


class HelloError(ValueError):
    pass


class _Reader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.offset = 0

    def take(self, size: int) -> bytes:
        if self.offset + size > len(self.data):
            raise HelloError("the ClientHello is truncated")
        piece = self.data[self.offset : self.offset + size]
        self.offset += size
        return piece

    def number(self, size: int) -> int:
        return int.from_bytes(self.take(size))

    def vector(self, size: int) -> bytes:
        return self.take(self.number(size))

    @property
    def done(self) -> bool:
        return self.offset == len(self.data)


def _server_names(data: bytes) -> list[str]:
    names = _Reader(_Reader(data).vector(2))
    found = []
    while not names.done:
        kind = names.number(1)
        name = names.vector(2)
        if kind != HOST_NAME:
            raise HelloError("the ClientHello names a server that is not a host")
        try:
            found.append(name.decode("ascii").rstrip(".").lower())
        except UnicodeDecodeError as error:
            raise HelloError("the ClientHello's server name is not ASCII") from error
    return found


def client_hello_server_name(message: bytes) -> str:
    reader = _Reader(message)
    if reader.number(1) != CLIENT_HELLO:
        raise HelloError("the first handshake message is not a ClientHello")
    body = _Reader(reader.vector(3))
    if not reader.done:
        raise HelloError("the ClientHello carries trailing data")
    body.take(2 + 32)
    body.vector(1)
    body.vector(2)
    body.vector(1)
    if body.done:
        raise HelloError("the ClientHello has no extensions, so no server name")
    extensions = _Reader(body.vector(2))
    if not body.done:
        raise HelloError("the ClientHello carries trailing data")
    seen: set[int] = set()
    names: list[str] = []
    while not extensions.done:
        kind = extensions.number(2)
        data = extensions.vector(2)
        if kind in seen:
            raise HelloError("the ClientHello repeats an extension")
        seen.add(kind)
        if kind in ENCRYPTED_HELLO:
            raise HelloError("the ClientHello hides its server name")
        if kind == SERVER_NAME:
            names = _server_names(data)
    if len(names) != 1:
        raise HelloError("the ClientHello names no single server")
    return names[0]


def _receive_exactly(connection: socket.socket, size: int) -> bytes:
    received = b""
    while len(received) < size:
        chunk = connection.recv(size - len(received))
        if not chunk:
            raise HelloError("the client closed before its ClientHello ended")
        received += chunk
    return received


def read_client_hello(connection: socket.socket) -> tuple[bytes, str]:
    raw = b""
    handshake = b""
    while True:
        header = _receive_exactly(connection, RECORD_HEADER)
        kind, major, _minor, length = struct.unpack(">BBBH", header)
        if kind != HANDSHAKE_RECORD or major != 3:
            raise HelloError("the tunnel did not open with a TLS handshake")
        if length == 0 or length > RECORD_LIMIT:
            raise HelloError("the TLS record has an invalid length")
        payload = _receive_exactly(connection, length)
        raw += header + payload
        handshake += payload
        if len(raw) > HELLO_LIMIT:
            raise HelloError("the ClientHello is too large")
        if len(handshake) >= 4:
            needed = 4 + int.from_bytes(handshake[1:4])
            if len(handshake) >= needed:
                if len(handshake) > needed:
                    raise HelloError("the first record carries more than a ClientHello")
                return raw, client_hello_server_name(handshake)


def _connect_target(request: bytes) -> tuple[str, int] | None:
    line = request.split(b"\r\n", 1)[0].decode("latin-1")
    parts = line.split()
    if len(parts) != 3 or parts[0] != "CONNECT":
        return None
    host, _, port = parts[1].rpartition(":")
    if not host or not port.isdigit():
        return None
    return host.lower().strip("[]"), int(port)


class _Server(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True
    allowed: frozenset[tuple[str, int]]
    refused: list[str]
    tunnels: int
    counts_lock: threading.Lock


def _refuse(server: _Server, reason: str) -> None:
    with server.counts_lock:
        server.refused.append(reason)


class _Tunnel(socketserver.BaseRequestHandler):
    def handle(self) -> None:
        server = cast("_Server", self.server)
        client: socket.socket = self.request
        client.settimeout(HELLO_TIMEOUT_SECONDS)
        request = b""
        try:
            while b"\r\n\r\n" not in request and len(request) < HEADER_LIMIT:
                chunk = client.recv(1024)
                if not chunk:
                    return
                request += chunk
            target = _connect_target(request)
            if target is None or target not in server.allowed:
                _refuse(server, "endpoint")
                client.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                return
            client.sendall(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            try:
                hello, name = read_client_hello(client)
            except HelloError:
                _refuse(server, "hello")
                return
            if name != target[0]:
                _refuse(server, "server_name")
                return
            upstream = socket.create_connection(target, CONNECT_TIMEOUT_SECONDS)
        except OSError:
            return
        with server.counts_lock:
            server.tunnels += 1
        client.settimeout(None)
        with upstream:
            upstream.sendall(hello)
            _relay(client, upstream)


def _relay(first: socket.socket, second: socket.socket) -> None:
    peers = {first: second, second: first}
    while True:
        ready, _, failed = select.select(list(peers), [], list(peers))
        if failed:
            return
        for source in ready:
            try:
                data = source.recv(RELAY_CHUNK)
            except OSError:
                return
            if not data:
                return
            peers[source].sendall(data)


class AllowlistProxy:
    def __init__(self, allowed: Collection[tuple[str, int]]) -> None:
        self.server = _Server((LOOPBACK, 0), _Tunnel)
        self.server.allowed = frozenset(allowed)
        self.server.refused = []
        self.server.tunnels = 0
        self.server.counts_lock = threading.Lock()
        self._thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return int(self.server.server_address[1])

    @property
    def refused(self) -> list[str]:
        with self.server.counts_lock:
            return list(self.server.refused)

    @property
    def tunnels(self) -> int:
        return self.server.tunnels

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(
        self,
        _type: type[BaseException] | None,
        _error: BaseException | None,
        _traceback: TracebackType | None,
    ) -> None:
        self.server.shutdown()
        self.server.server_close()
        self._thread.join()
