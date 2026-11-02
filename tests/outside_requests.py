from __future__ import annotations

import functools
import socket
import socketserver
import threading
from dataclasses import dataclass
from typing import Self
from urllib.parse import urlsplit

LOOPBACK = "127.0.0.1"
REQUEST_LINE_LIMIT = 8192
READ_TIMEOUT_SECONDS = 5.0
SOCKS_VERSIONS = frozenset({4, 5})
REFUSAL = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"


@dataclass(frozen=True)
class OutsideRequest:
    host: str
    method: str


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
    def __init__(self) -> None:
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
                recorder._record(OutsideRequest(host, method))
                if method != "SOCKS":
                    try:
                        connection.sendall(REFUSAL)
                    except OSError:
                        pass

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
        self._thread.join(5)

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self.close()


@functools.cache
def outside_requests() -> OutsideRequestRecorder:
    return OutsideRequestRecorder()
