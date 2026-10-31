from __future__ import annotations

import json
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Self
from urllib.parse import parse_qs, urlsplit

HERE = Path(__file__).resolve().parent
FIXTURES = {"/cadence.html": HERE / "cadence.html"}
REPORT_KEYS = ("frames", "moves", "raws", "timeouts", "marks")


def merge_report(store: dict[str, Any], report: dict[str, Any]) -> None:
    for key in REPORT_KEYS:
        store.setdefault(key, []).extend(report.get(key, []))
    store["posts"] = store.get("posts", 0) + 1
    store["final"] = bool(report.get("final"))


class CadenceSite:
    def __init__(self) -> None:
        self.reports: dict[str, dict[str, Any]] = {}
        self._cv = threading.Condition()
        self._server = ThreadingHTTPServer(("127.0.0.1", 0), self._handler())
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self) -> Self:
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()

    @property
    def origin(self) -> str:
        host, port = self._server.server_address[:2]
        return f"http://{host}:{port}"

    def url(self, run: str, mode: str = "probe", **params: object) -> str:
        query = "&".join(
            f"{k}={v}" for k, v in {"run": run, "mode": mode, **params}.items()
        )
        return f"{self.origin}/cadence.html?{query}"

    def report(self, run: str) -> dict[str, Any]:
        with self._cv:
            return json.loads(json.dumps(self.reports.get(run, {})))

    def wait_mark(self, run: str, name: str, timeout: float) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        with self._cv:
            while not any(
                m[0] == name for m in self.reports.get(run, {}).get("marks", [])
            ):
                left = deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError(f"{run} never reported {name}")
                self._cv.wait(left)
        return self.report(run)

    def _handler(self) -> type[BaseHTTPRequestHandler]:
        site = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def _send(self, status: int, body: bytes, content_type: str) -> None:
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self) -> None:
                fixture = FIXTURES.get(urlsplit(self.path).path)
                if fixture is None:
                    self._send(404, b"", "text/plain")
                    return
                self._send(200, fixture.read_bytes(), "text/html; charset=utf-8")

            def do_POST(self) -> None:
                parts = urlsplit(self.path)
                run = parse_qs(parts.query).get("run", [""])[0]
                length = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(length) or b"{}")
                if parts.path != "/report" or not run:
                    self._send(404, b"", "text/plain")
                    return
                with site._cv:
                    merge_report(site.reports.setdefault(run, {}), body)
                    site._cv.notify_all()
                self._send(204, b"", "text/plain")

        return Handler
