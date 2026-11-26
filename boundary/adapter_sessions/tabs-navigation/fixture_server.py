from __future__ import annotations

import argparse
import http.server
import signal
import socket
import struct
import sys
import threading
import time
from typing import Any


class ReusableHTTPServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True


def make_handler() -> type[http.server.BaseHTTPRequestHandler]:
    reloads = {"count": 0}

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            pass

        def _send_bytes(self, status: int, content_type: str, body: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            if self.path == "/page1":
                self._send_bytes(
                    200,
                    "text/html; charset=utf-8",
                    b"<!doctype html><title>Page One</title><p>Hello One</p>",
                )
            elif self.path == "/page2":
                reloads["count"] += 1
                body = (
                    f"<!doctype html><title>Page Two</title>"
                    f"<p>Visit {reloads['count']}</p>"
                    f"<script>fetch('/api').then(r => r.json());</script>"
                ).encode()
                self._send_bytes(200, "text/html; charset=utf-8", body)
            elif self.path == "/api":
                time.sleep(0.05)
                self._send_bytes(200, "application/json", b'{"ok":true}')
            elif self.path == "/opener":
                body = (
                    b"<!doctype html><title>Opener</title>"
                    b"<a id='pop' target='_blank' href='/popup'>Open Popup</a>"
                    b"<script>setTimeout(() => {"
                    b"  document.getElementById('pop').click();"
                    b"}, 150);</script>"
                )
                self._send_bytes(200, "text/html; charset=utf-8", body)
            elif self.path == "/popup":
                self._send_bytes(
                    200,
                    "text/html; charset=utf-8",
                    b"<!doctype html><title>Popup Page</title><p>Opened</p>",
                )
            elif self.path == "/loop":
                self.send_response(302)
                self.send_header("Location", "/loop")
                self.send_header("Content-Length", "0")
                self.end_headers()
            elif self.path == "/notfound":
                self._send_bytes(
                    404,
                    "text/html; charset=utf-8",
                    b"<!doctype html><title>Missing</title><p>404</p>",
                )
            elif self.path == "/slow":
                time.sleep(5.0)
                try:
                    self.send_response(200)
                    self.end_headers()
                except OSError:
                    pass
            else:
                self.send_response(404)
                self.end_headers()

    return Handler


def start_reset_listener(
    port: int, stop: threading.Event
) -> tuple[socket.socket, threading.Thread]:
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind(("127.0.0.1", port))
    sock.listen(5)
    sock.settimeout(0.2)

    def serve() -> None:
        while not stop.is_set():
            try:
                conn, _ = sock.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            conn.setsockopt(
                socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0)
            )
            conn.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return sock, thread


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--http-port", type=int, default=18693)
    parser.add_argument("--rst-port", type=int, default=18695)
    args = parser.parse_args()

    stop = threading.Event()
    httpd = ReusableHTTPServer(("127.0.0.1", args.http_port), make_handler())
    http_thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    http_thread.start()
    rst_sock, rst_thread = start_reset_listener(args.rst_port, stop)

    def handle_signal(_signum: int, _frame: Any) -> None:
        stop.set()

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)

    sys.stdout.write("ready\n")
    sys.stdout.flush()

    try:
        while not stop.is_set():
            stop.wait(0.2)
    finally:
        stop.set()
        rst_sock.close()
        httpd.shutdown()
        httpd.server_close()
        http_thread.join(2)
        rst_thread.join(2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
