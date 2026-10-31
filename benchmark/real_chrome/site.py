from __future__ import annotations

import json
import threading
import time
from collections import defaultdict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Self

FIXTURES = Path(__file__).resolve().parent / "fixtures"
CONTENT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".gif": "image/gif",
}
HIGH_ENTROPY_HINTS = (
    "Sec-CH-UA-Arch",
    "Sec-CH-UA-Bitness",
    "Sec-CH-UA-Full-Version",
    "Sec-CH-UA-Full-Version-List",
    "Sec-CH-UA-Model",
    "Sec-CH-UA-Platform-Version",
    "Sec-CH-UA-WoW64",
    "Sec-CH-UA-Form-Factors",
)
ACCEPT_CH = ", ".join(HIGH_ENTROPY_HINTS)
PIXEL = (
    b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01"
    b"\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;"
)
PAGE_HOST = "news.example.com"
FIXTURE_HOSTS = ("127.0.0.1", "localhost", PAGE_HOST)


def client_hints(headers: list[tuple[str, str]]) -> dict[str, str]:
    return {
        name.lower(): value
        for name, value in headers
        if name.lower().startswith("sec-ch-")
    }


def third_party_body(path: str) -> tuple[bytes, str]:
    suffix = Path(path.split("?", 1)[0]).suffix
    if suffix == ".js":
        name = json.dumps(path.split("?", 1)[0])
        return f"window.loaded = (window.loaded || []).concat([{name}]);".encode(), (
            CONTENT_TYPES[".js"]
        )
    if suffix == ".css":
        return b"", CONTENT_TYPES[".css"]
    return PIXEL, CONTENT_TYPES[".gif"]


class QuietServer(ThreadingHTTPServer):
    def handle_error(self, request: object, client_address: object) -> None:
        pass


class FixtureSite:
    def __init__(self, accept_ch: bool = True) -> None:
        self.reports: dict[str, list[Any]] = defaultdict(list)
        self.requests: list[dict[str, Any]] = []
        self.condition = threading.Condition()
        self.accept_ch = accept_ch
        self._server = QuietServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def url(self, page: str, run: str) -> str:
        return f"{self.origin}/{page}?run={run}"

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    def wait_for(self, name: str, timeout: float = 20.0) -> Any:
        deadline = time.monotonic() + timeout
        with self.condition:
            while not self.reports.get(name) and time.monotonic() < deadline:
                self.condition.wait(deadline - time.monotonic())
            items = self.reports.get(name) or []
            return items[-1] if items else None

    def requests_for(self, run: str) -> list[dict[str, Any]]:
        with self.condition:
            return [r for r in self.requests if f"run={run}" in r["path"]]

    def third_party(self) -> list[dict[str, Any]]:
        with self.condition:
            return [
                r
                for r in self.requests
                if r["host"].split(":", 1)[0] not in FIXTURE_HOSTS
            ]

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        site = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(
                self,
                status: int,
                body: bytes,
                content_type: str,
                extra: dict[str, str] | None = None,
            ) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                for name, value in (extra or {}).items():
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                host = self.headers.get("Host", "")
                with site.condition:
                    site.requests.append(
                        {
                            "host": host,
                            "path": self.path,
                            "headers": list(self.headers.items()),
                            "at": time.time(),
                        }
                    )
                if host.split(":", 1)[0] not in FIXTURE_HOSTS:
                    body, kind = third_party_body(self.path)
                    self._send(200, body, kind)
                    return
                name = self.path.split("?", 1)[0].lstrip("/")
                fixture = FIXTURES / name
                if name and "/" not in name and fixture.is_file():
                    extra = {"Accept-CH": ACCEPT_CH} if site.accept_ch else {}
                    if fixture.suffix == ".js":
                        extra["Service-Worker-Allowed"] = "/"
                    self._send(
                        200,
                        fixture.read_bytes(),
                        CONTENT_TYPES.get(fixture.suffix, "application/octet-stream"),
                        extra,
                    )
                elif name == "hints":
                    self._send(204, b"", "text/plain")
                else:
                    self._send(404, b"not found", "text/plain")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length)
                name = self.path.split("?", 1)[0].rsplit("/", 1)[1]
                with site.condition:
                    site.reports[name].append(json.loads(body or b"null"))
                    site.condition.notify_all()
                self._send(204, b"", "text/plain")

        return Handler
