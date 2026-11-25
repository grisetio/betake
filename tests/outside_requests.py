from __future__ import annotations

import contextlib
import functools
import socket
import socketserver
import threading
from collections.abc import Collection
from dataclasses import dataclass
from typing import Self
from urllib.parse import urlsplit

from tests.hang_guard import HANG_GUARD_SECONDS

LOOPBACK = "127.0.0.1"
REQUEST_LINE_LIMIT = 8192
READ_TIMEOUT_SECONDS = 5.0
TUNNEL_IDLE_SECONDS = 60.0
TUNNEL_CHUNK = 65536
TUNNEL_PORT = "443"
SOCKS_VERSIONS = frozenset({4, 5})
REFUSAL = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
TUNNEL_OPENED = b"HTTP/1.1 200 Connection established\r\n\r\n"
HEAD_END = b"\r\n\r\n"


@dataclass(frozen=True)
class OutsideRequest:
    host: str
    method: str
    tunnelled: bool = False


def tunnel_allowed(method: str, target: str, hosts: Collection[str]) -> bool:
    host, separator, port = target.rpartition(":")
    if method != "CONNECT" or not separator or port != TUNNEL_PORT:
        return False
    return any(
        host == allowed or (allowed.startswith(".") and host.endswith(allowed))
        for allowed in hosts
    )


def _pump(source: socket.socket, sink: socket.socket) -> None:
    try:
        while chunk := source.recv(TUNNEL_CHUNK):
            sink.sendall(chunk)
    except OSError:
        pass
    finally:
        with contextlib.suppress(OSError):
            sink.shutdown(socket.SHUT_WR)


def splice(client: socket.socket, upstream: socket.socket, early: bytes) -> None:
    client.settimeout(TUNNEL_IDLE_SECONDS)
    upstream.settimeout(TUNNEL_IDLE_SECONDS)
    if early:
        upstream.sendall(early)
    outward = threading.Thread(target=_pump, args=(client, upstream), daemon=True)
    outward.start()
    _pump(upstream, client)
    outward.join(TUNNEL_IDLE_SECONDS)


def parse_request_line(head: bytes) -> tuple[str, str] | None:
    if head and head[0] in SOCKS_VERSIONS:
        return "SOCKS", "socks"
    parts = head.split(b"\r\n", 1)[0].decode("latin-1").split(" ")
    if len(parts) != 3:
        return None
    method, target, _version = parts
    if method == "CONNECT":
        return method, target
    host = urlsplit(target).netloc
    return (method, host) if host else None


class OutsideRequestRecorder:
    def __init__(self, tunnelled_hosts: Collection[str] = ()) -> None:
        self._lock = threading.Lock()
        self._requests: list[OutsideRequest] = []
        recorder = self

        class Handler(socketserver.BaseRequestHandler):
            def handle(self) -> None:
                connection: socket.socket = self.request
                connection.settimeout(READ_TIMEOUT_SECONDS)
                head = b""
                try:
                    while b"\r\n" not in head and len(head) < REQUEST_LINE_LIMIT:
                        chunk = connection.recv(REQUEST_LINE_LIMIT)
                        if not chunk:
                            break
                        head += chunk
                        if head[0] in SOCKS_VERSIONS:
                            break
                except OSError:
                    pass
                parsed = parse_request_line(head)
                if parsed is None:
                    return
                method, host = parsed
                if tunnel_allowed(method, host, tunnelled_hosts):
                    recorder._record(OutsideRequest(host, method, tunnelled=True))
                    self.tunnel(connection, host, head)
                    return
                recorder._record(OutsideRequest(host, method))
                if method != "SOCKS":
                    try:
                        connection.sendall(REFUSAL)
                    except OSError:
                        pass

            def tunnel(
                self, connection: socket.socket, target: str, head: bytes
            ) -> None:
                try:
                    while HEAD_END not in head and len(head) < REQUEST_LINE_LIMIT:
                        chunk = connection.recv(REQUEST_LINE_LIMIT)
                        if not chunk:
                            return
                        head += chunk
                    host, _, port = target.rpartition(":")
                    upstream = socket.create_connection(
                        (host, int(port)), timeout=READ_TIMEOUT_SECONDS
                    )
                except OSError:
                    with contextlib.suppress(OSError):
                        connection.sendall(REFUSAL)
                    return
                with upstream:
                    connection.sendall(TUNNEL_OPENED)
                    splice(connection, upstream, head.split(HEAD_END, 1)[1])

        class Server(socketserver.ThreadingTCPServer):
            daemon_threads = True
            allow_reuse_address = True

        self._server = Server((LOOPBACK, 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    def _record(self, request: OutsideRequest) -> None:
        with self._lock:
            self._requests.append(request)

    def take(self) -> tuple[OutsideRequest, ...]:
        with self._lock:
            taken = tuple(self._requests)
            self._requests.clear()
        return taken

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(HANG_GUARD_SECONDS)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


@functools.cache
def outside_requests() -> OutsideRequestRecorder:
    return OutsideRequestRecorder()
