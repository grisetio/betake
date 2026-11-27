from __future__ import annotations

import argparse
import http.server
import signal
import sys
import threading
from typing import Any

CHUNK = 1 << 16
REPORT = b"hello from the betake download fixture\n"
LARGE_BYTES = 26 * 1024 * 1024
SLOW_BYTES = 1024 * 1024
SLOW_SECONDS = 30.0
STOPPED = threading.Event()

DIALOG_PAGE = """<!doctype html>
<meta charset="utf-8">
<title>waiting</title>
<p>dialog</p>
<script>
setTimeout(() => {{ document.title = "{kind}=" + {call}; }}, 300);
</script>
"""

ALERT_PAGE = b"""<!doctype html>
<meta charset="utf-8">
<title>waiting</title>
<script>
alert("Hello from the fixture");
document.title = "alert=done";
</script>
"""

OUTSIDE_PAGE = b"""<!doctype html>
<meta charset="utf-8">
<title>outside</title>
<style>
body { margin: 0; font: 16px sans-serif; }
.spot { position: fixed; left: 0; width: 200px; height: 40px; margin: 0; }
#portrait { top: 0; }
#print { top: 60px; }
#app { top: 120px; display: block; }
#name { position: fixed; left: 300px; top: 0; }
</style>
<input type="file" id="portrait" class="spot">
<button type="button" id="print" class="spot">Print</button>
<a id="app" class="spot" href="x-betake-unknown:open">Open the app</a>
<label id="name" for="portrait">Attachment</label>
<script>
const portrait = document.getElementById("portrait");
portrait.addEventListener("change", () => {
  const file = portrait.files[0];
  document.title = "upload=" + file.name + ":" + file.size;
});
document.getElementById("print").addEventListener("click", () => window.print());
</script>
"""

PAGES = {
    "/alert": ALERT_PAGE,
    "/confirm": DIALOG_PAGE.format(kind="confirm", call='confirm("Proceed?")').encode(),
    "/prompt": DIALOG_PAGE.format(
        kind="prompt", call='prompt("Name?", "anon")'
    ).encode(),
    "/outside": OUTSIDE_PAGE,
}


class ReusableHTTPServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: Any) -> None:
        pass

    def attachment(self, name: str, length: int) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Disposition", f'attachment; filename="{name}"')
        self.send_header("Content-Length", str(length))
        self.end_headers()

    def do_GET(self) -> None:
        try:
            self.answer()
        except (BrokenPipeError, ConnectionResetError):
            pass

    def answer(self) -> None:
        if self.path == "/file/report.txt":
            self.attachment("report.txt", len(REPORT))
            self.wfile.write(REPORT)
            return
        if self.path == "/file/large.bin":
            self.attachment("large.bin", LARGE_BYTES)
            block = b"\0" * CHUNK
            for _ in range(LARGE_BYTES // CHUNK):
                self.wfile.write(block)
            return
        if self.path == "/file/slow.bin":
            self.attachment("slow.bin", SLOW_BYTES)
            self.wfile.write(b"\0" * 1024)
            self.wfile.flush()
            STOPPED.wait(SLOW_SECONDS)
            return
        page = PAGES.get(self.path)
        if page is None:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--http-port", type=int, default=18698)
    args = parser.parse_args()

    httpd = ReusableHTTPServer(("127.0.0.1", args.http_port), Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()

    def handle_signal(_signum: int, _frame: Any) -> None:
        STOPPED.set()

    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)

    sys.stdout.write("ready\n")
    sys.stdout.flush()

    try:
        while not STOPPED.is_set():
            STOPPED.wait(0.2)
    finally:
        httpd.shutdown()
        httpd.server_close()
        thread.join(2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
