from __future__ import annotations

import json
import threading
import time
from collections import defaultdict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Self

FIXTURES = Path(__file__).resolve().parent
PAGES = {"/tells.html": "tells.html", "/eme.html": "eme.html"}
LANDING = b"<!doctype html><meta charset=utf-8><title>landing</title><p>landing</p>"


class FixtureSite:
    def __init__(self) -> None:
        self.reports: dict[str, list[Any]] = defaultdict(list)
        self.requests: list[dict[str, Any]] = []
        self.condition = threading.Condition()
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def url(self, page: str, run: str) -> str:
        return f"{self.origin}/{page}?run={run}"

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    def latest(self, name: str) -> Any:
        with self.condition:
            items = self.reports.get(name) or []
            return items[-1] if items else None

    def wait_for(self, name: str, timeout: float = 20.0) -> Any:
        deadline = time.monotonic() + timeout
        with self.condition:
            while not self.reports.get(name) and time.monotonic() < deadline:
                self.condition.wait(deadline - time.monotonic())
            items = self.reports.get(name) or []
            return items[-1] if items else None

    def documents(self, run: str) -> list[dict[str, Any]]:
        with self.condition:
            return [
                r
                for r in self.requests
                if f"run={run}" in r["path"] or r["path"].startswith("/landing")
            ]

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        site = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                path = self.path.split("?", 1)[0]
                with site.condition:
                    site.requests.append(
                        {
                            "path": self.path,
                            "headers": list(self.headers.items()),
                            "at": time.time(),
                        }
                    )
                if path in PAGES:
                    body = (FIXTURES / PAGES[path]).read_bytes()
                    self._send(200, body, "text/html; charset=utf-8")
                elif path == "/landing":
                    self._send(200, LANDING, "text/html; charset=utf-8")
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
