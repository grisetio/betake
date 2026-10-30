from __future__ import annotations

import json
import os
import re
import threading
from datetime import UTC, datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import TracebackType
from typing import Final, Self

PAGE_DIR: Final = Path(__file__).resolve().parent
REFERENCE_DIR: Final = Path.home() / ".local" / "share" / "live-web" / "reference"
MAX_RESULT_BYTES: Final = 32 * 1024 * 1024
STATIC: Final = {
    "/": ("capture.html", "text/html; charset=utf-8"),
    "/capture.js": ("capture.js", "text/javascript; charset=utf-8"),
}
SECURITY_HEADERS: Final = (
    ("Cache-Control", "no-store"),
    ("Referrer-Policy", "no-referrer"),
    ("X-Frame-Options", "DENY"),
    ("X-Content-Type-Options", "nosniff"),
    (
        "Content-Security-Policy",
        (
            "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; "
            "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
        ),
    ),
)
_LABEL: Final = re.compile(r"[^A-Za-z0-9._-]+")


def result_name(label: str, now: datetime) -> str:
    stem = _LABEL.sub("-", label).strip("-.")[:64] or "capture"
    return f"{stem}-{now.strftime('%Y%m%dT%H%M%S%fZ')}.json"


def write_private(directory: Path, name: str, payload: bytes) -> Path:
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    directory.chmod(0o700)
    path = directory / name
    descriptor = os.open(
        path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600
    )
    with os.fdopen(descriptor, "wb") as handle:
        handle.write(payload)
    return path


class CaptureServer:
    def __init__(
        self,
        output_dir: Path,
        *,
        double_agent: Path | None = None,
        port: int = 0,
    ) -> None:
        self.output_dir = output_dir
        self.double_agent = double_agent
        self.saved: list[Path] = []
        self._saved_event = threading.Condition()
        self._server = ThreadingHTTPServer(("127.0.0.1", port), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return int(self._server.server_address[1])

    @property
    def origin(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def wait_for_result(self, count: int, timeout: float) -> Path | None:
        with self._saved_event:
            self._saved_event.wait_for(lambda: len(self.saved) >= count, timeout)
            return self.saved[count - 1] if len(self.saved) >= count else None

    def _store(self, body: bytes, user_agent: str | None) -> Path:
        record = json.loads(body)
        if not isinstance(record, dict) or record.get("schema") != 1:
            raise ValueError("not a capture record")
        record["received"] = {"userAgentHeader": user_agent}
        body = json.dumps(record, separators=(",", ":")).encode()
        config = record.get("config")
        label = config.get("label", "") if isinstance(config, dict) else ""
        mode = config.get("mode", "") if isinstance(config, dict) else ""
        name = result_name(f"{mode}-{label}" if label else str(mode), datetime.now(UTC))
        path = write_private(self.output_dir, name, body)
        with self._saved_event:
            self.saved.append(path)
            self._saved_event.notify_all()
        return path

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        server = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _send(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                for name, value in SECURITY_HEADERS:
                    self.send_header(name, value)
                self.end_headers()
                if self.command != "HEAD":
                    self.wfile.write(body)

            def _host_allowed(self) -> bool:
                return self.headers.get("Host") == f"127.0.0.1:{server.port}"

            def do_GET(self) -> None:
                if not self._host_allowed():
                    self._send(421, b"", "text/plain")
                    return
                path = self.path.split("?", 1)[0]
                if path == "/double-agent.js" and server.double_agent is not None:
                    self._send(200, server.double_agent.read_bytes(), "text/javascript")
                    return
                entry = STATIC.get(path)
                if entry is None:
                    self._send(404, b"", "text/plain")
                    return
                name, content_type = entry
                self._send(200, (PAGE_DIR / name).read_bytes(), content_type)

            def do_POST(self) -> None:
                if (
                    not self._host_allowed()
                    or self.headers.get("Origin") != server.origin
                ):
                    self._send(403, b"", "text/plain")
                    return
                if self.path != "/result":
                    self._send(404, b"", "text/plain")
                    return
                length = int(self.headers.get("Content-Length", "0"))
                if not 0 < length <= MAX_RESULT_BYTES:
                    self._send(413, b"", "text/plain")
                    return
                try:
                    path = server._store(
                        self.rfile.read(length), self.headers.get("User-Agent")
                    )
                except (ValueError, json.JSONDecodeError):
                    self._send(400, b"", "text/plain")
                    return
                self._send(
                    200, json.dumps({"path": str(path)}).encode(), "application/json"
                )

        return Handler

    def __enter__(self) -> Self:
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
        self._thread.join()
