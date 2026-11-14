from __future__ import annotations

import json
import threading
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib import resources
from typing import Any, Final

ASSETS: Final = {
    "/": ("index.html", "text/html; charset=utf-8"),
    "/fixture.js": ("fixture.js", "text/javascript; charset=utf-8"),
    "/fixture.css": ("fixture.css", "text/css; charset=utf-8"),
}
LOG_BYTES: Final = 16 << 20


def entry_time(entry: dict[str, Any]) -> float:
    stamp = entry.get("t")
    return float(stamp) if isinstance(stamp, (int, float)) else float("-inf")


class PageLog:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._entries: list[dict[str, Any]] = []

    def extend(self, entries: list[dict[str, Any]]) -> None:
        with self._lock:
            self._entries.extend(entries)

    def entries(self) -> list[dict[str, Any]]:
        with self._lock:
            return list(self._entries)

    def since(self, at: float) -> list[dict[str, Any]]:
        return [entry for entry in self.entries() if entry_time(entry) >= at]

    def latest(self, kind: str) -> dict[str, Any] | None:
        for entry in reversed(self.entries()):
            if entry.get("k") == kind:
                return entry
        return None


class FixtureServer:
    def __init__(self) -> None:
        self.log = PageLog()
        self.animate = True
        self.delegated = False
        log = self.log
        server = self
        files = resources.files("benchmark.viewbench") / "fixture"

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                asset = ASSETS.get(self.path.split("?", 1)[0])
                if asset is None:
                    self.send_error(HTTPStatus.NOT_FOUND)
                    return
                body = (files / asset[0]).read_bytes()
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", asset[1])
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                if self.path != "/log" or not 0 < length <= LOG_BYTES:
                    self.send_error(HTTPStatus.BAD_REQUEST)
                    return
                try:
                    batch = json.loads(self.rfile.read(length))
                except ValueError:
                    self.send_error(HTTPStatus.BAD_REQUEST)
                    return
                if isinstance(batch, list):
                    log.extend([entry for entry in batch if isinstance(entry, dict)])
                body = json.dumps(
                    {"animate": server.animate, "delegated": server.delegated}
                ).encode()
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}/"

    def start(self) -> None:
        self._thread.start()

    def stop(self) -> None:
        self._server.shutdown()
        self._server.server_close()
