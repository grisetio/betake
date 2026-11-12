from __future__ import annotations

import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import TracebackType

from benchmark.fixtures import FixtureSite


class FixtureServer:
    def __init__(self, site: FixtureSite | None = None) -> None:
        self.site = FixtureSite() if site is None else site
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        site = self.site

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _respond(self, body: bytes) -> None:
                response = site.handle(
                    self.command, self.path, body, dict(self.headers.items())
                )
                if response.delay_seconds:
                    time.sleep(response.delay_seconds)
                payload = (
                    response.body
                    if isinstance(response.body, bytes)
                    else response.body.encode("utf-8")
                )
                self.send_response(response.status)
                self.send_header("Content-Type", response.content_type)
                if response.disposition is not None:
                    self.send_header("Content-Disposition", response.disposition)
                if response.location is not None:
                    self.send_header("Location", response.location)
                if response.cookie is not None:
                    self.send_header("Set-Cookie", response.cookie)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(payload)

            def do_GET(self) -> None:
                self._respond(b"")

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                self._respond(self.rfile.read(length))

        return Handler

    def __enter__(self) -> FixtureServer:
        self._thread.start()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)
