from __future__ import annotations

import argparse
import binascii
import http.server
import signal
import struct
import sys
import threading
import zlib
from typing import Any

PICTURE = (
    "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='80' "
    "height='40'%3E%3Crect width='80' height='40' fill='teal'/%3E%3C/svg%3E"
)

PLATE_TEXTS = (
    "Atlas of estuary channels",
    "Plate two shows the northern delta",
    "Plate three closes the survey",
)


def pdf_document(*texts: str) -> bytes:
    font = 3 + 2 * len(texts)
    pages = [3 + 2 * index for index in range(len(texts))]
    objects: list[bytes] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [%s] /Count %d >>"
        % (b" ".join(b"%d 0 R" % page for page in pages), len(texts)),
    ]
    for page, text in zip(pages, texts, strict=True):
        stream = f"BT /F1 18 Tf 20 70 Td ({text}) Tj ET".encode()
        objects.append(
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] "
            b"/Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> >>"
            % (page + 1, font)
        )
        objects.append(
            b"<< /Length %d >>\nstream\n%s\nendstream" % (len(stream), stream)
        )
    objects.append(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    document = bytearray(b"%PDF-1.4\n")
    offsets: list[int] = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(document))
        document += b"%d 0 obj\n%s\nendobj\n" % (number, body)
    table = len(document)
    document += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    document += b"".join(b"%010d 00000 n \n" % offset for offset in offsets)
    document += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (
        len(objects) + 1,
        table,
    )
    return bytes(document)


def solid_png(width: int, height: int) -> bytes:
    def chunk(kind: bytes, payload: bytes) -> bytes:
        crc = binascii.crc32(kind + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", crc)

    row = b"\x00" + b"\x00\x80\x80\xff" * width
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(row * height)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", idat)
        + chunk(b"IEND", b"")
    )


def build_pages(port: int) -> dict[str, tuple[str, bytes, dict[str, str]]]:
    other_origin = f"http://localhost:{port}"
    form_page = f"""<!doctype html><html lang="en"><title>Order form</title>
<style>body {{ font: 16px sans-serif; margin: 20px; }}</style>
<h1>Order a survey</h1>
<p>Fill the form and <a href="/table">see the plates</a>.</p>
<img src="{PICTURE}" alt="Estuary map" width="80" height="40">
<form action="/form">
<label>Name <input name="name" value="Ada"></label>
<label>Email <input type="email" name="email" placeholder="you@example.test"></label>
<label><input type="checkbox" name="gift" checked> Gift wrap</label>
<fieldset><legend>Size</legend>
<label><input type="radio" name="size" value="s"> Small</label>
<label><input type="radio" name="size" value="l" checked> Large</label>
</fieldset>
<label>Paper <select name="paper"><option>Matte</option><option selected>Gloss</option>
</select></label>
<label>Notes <textarea name="notes">Leave at the door</textarea></label>
<button type="submit">Send order</button>
<button type="button" disabled>Save draft</button>
</form></html>"""

    inner_page = """<!doctype html><html lang="en"><title>Inner</title>
<style>body { font: 14px sans-serif; margin: 8px; }</style>
<p>Inner note</p><button>Inner action</button>
<label>Inner field <input value="inside"></label></html>"""

    nesting_page = """<!doctype html><html lang="en"><title>Nesting</title>
<style>body { font: 14px sans-serif; margin: 8px; }</style>
<p>Middle note</p>
<iframe src="/inner" title="Innermost" width="260" height="90"></iframe></html>"""

    frames_page = f"""<!doctype html><html lang="en"><title>Frames</title>
<style>body {{ font: 16px sans-serif; margin: 20px; }} iframe {{ display: block;
margin: 10px 0; border: 1px solid gray; }}</style>
<h1>Framed plates</h1>
<button>Outer action</button>
<iframe src="/inner" title="Same origin" width="300" height="100"></iframe>
<iframe src="{other_origin}/nesting" title="Other origin" width="320" height="180">
</iframe>
<p>After the frames</p></html>"""

    shadow_page = """<!doctype html><html lang="en"><title>Shadow roots</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Widgets</h1>
<open-card><span>Slotted text</span><a href="/form" slot="more">Slotted link</a>
</open-card>
<closed-card></closed-card>
<script>
customElements.define("open-card", class extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    root.innerHTML = "<section><h2>Open card</h2><slot></slot>"
      + "<button>Open action</button><slot name='more'></slot>"
      + "<label>Open field <input value='in shadow'></label></section>";
  }
});
customElements.define("closed-card", class extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: "closed" });
    root.innerHTML = "<section><h2>Closed card</h2>"
      + "<button>Closed action</button></section>";
  }
});
</script></html>"""

    dialog_page = """<!doctype html><html lang="en"><title>Dialog</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Behind the dialog</h1>
<button id="behind">Behind action</button>
<a href="/form">Behind link</a>
<dialog id="ask" aria-label="Confirm order"><p>Send the order now?</p>
<form method="dialog"><button value="yes">Confirm</button>
<button value="no">Cancel</button></form></dialog>
<script>document.getElementById("ask").showModal();</script></html>"""

    table_page = """<!doctype html><html lang="en"><title>Plates</title>
<style>body { font: 16px sans-serif; margin: 20px; } td, th { padding: 4px 12px; }
</style>
<h1>Plates</h1>
<table><caption>Survey plates</caption>
<thead><tr><th>Plate</th><th>Region</th><th>Action</th></tr></thead>
<tbody>
<tr><td>One</td><td>Northern delta</td><td><button>Open</button></td></tr>
<tr><td>Two</td><td>Southern marsh</td><td><button>Open</button></td></tr>
<tr><td>Three</td><td><a href="/form">Tidal flats</a></td>
<td><button>Open</button></td></tr>
</tbody></table>
<div style="height: 1600px"></div>
<p id="deep">Below the fold <button>Deep action</button></p></html>"""

    data_page = """<!doctype html><html lang="en"><head>
<title>Survey data</title>
<meta name="description" content="Survey data">
<script type="application/ld+json">{"@type":"Dataset","name":"Estuary"}</script>
<script id="app-data" type="application/json">{"region":"delta"}</script>
<script>window.__STATE__ = {"ready": true};</script>
</head><body>
<h1>Survey data</h1>
<p id="status">Loading</p>
<script>
Promise.all([
  fetch('/api/items?token=secret&q=survey').then(r => r.text()),
  fetch('/api/deep').then(r => r.text())
]).then(() => { document.getElementById('status').textContent = 'Loaded'; });
</script>
</body></html>"""

    media_page = """<!doctype html><html lang="en"><title>Media</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Media</h1>
<img src="/plate.png" alt="Plate image" width="80" height="40">
<svg role="img" aria-label="Vector mark" width="40" height="40"><rect width="40" height="40" fill="teal"/></svg>
<canvas id="chart" role="img" aria-label="Drawn chart" width="60" height="30"></canvas>
<script>
const ctx = document.getElementById('chart').getContext('2d');
ctx.fillStyle = '#008080';
ctx.fillRect(0, 0, 60, 30);
</script></html>"""

    edges_page = """<!doctype html><html lang="en"><title>Edges</title>
<style>body { font: 16px sans-serif; margin: 20px; }</style>
<h1>Edge cases</h1>
<p id="surrogate"></p>
<button id="ephemeral">Ephemeral</button>
<iframe id="temp-frame" src="/inner" title="Temporary" width="300" height="100"></iframe>
<script>
document.getElementById('surrogate').textContent = 'a\\uD800b';
</script></html>"""

    deep_json = ("[" * 5000 + "1" + "]" * 5000).encode("ascii")

    return {
        "/form": ("text/html; charset=utf-8", form_page.encode("utf-8"), {}),
        "/inner": ("text/html; charset=utf-8", inner_page.encode("utf-8"), {}),
        "/nesting": ("text/html; charset=utf-8", nesting_page.encode("utf-8"), {}),
        "/frames": ("text/html; charset=utf-8", frames_page.encode("utf-8"), {}),
        "/shadow": ("text/html; charset=utf-8", shadow_page.encode("utf-8"), {}),
        "/dialog": ("text/html; charset=utf-8", dialog_page.encode("utf-8"), {}),
        "/table": ("text/html; charset=utf-8", table_page.encode("utf-8"), {}),
        "/plates.pdf": (
            "application/pdf",
            pdf_document(*PLATE_TEXTS),
            {"Cache-Control": "no-store"},
        ),
        "/data": (
            "text/html; charset=utf-8",
            data_page.encode("utf-8"),
            {"Set-Cookie": "cf_clearance=ok; Path=/"},
        ),
        "/api/items": (
            "application/json; charset=utf-8",
            b'{"items":["one","two"],"access_token":"tok-123"}',
            {"Cache-Control": "no-store"},
        ),
        "/api/deep": (
            "application/json; charset=utf-8",
            deep_json,
            {"Cache-Control": "no-store"},
        ),
        "/media": ("text/html; charset=utf-8", media_page.encode("utf-8"), {}),
        "/plate.png": (
            "image/png",
            solid_png(8, 8),
            {"Cache-Control": "no-store"},
        ),
        "/edges": ("text/html; charset=utf-8", edges_page.encode("utf-8"), {}),
    }


class ReusableHTTPServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True


def make_handler(
    pages: dict[str, tuple[str, bytes, dict[str, str]]],
) -> type[http.server.BaseHTTPRequestHandler]:
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            pass

        def do_GET(self) -> None:
            path = self.path.split("?", 1)[0]
            found = pages.get(path)
            if found is None:
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            content_type, body, extra = found
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            for name, value in extra.items():
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    return Handler


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--http-port", type=int, default=18694)
    args = parser.parse_args()

    stop = threading.Event()
    httpd = ReusableHTTPServer(
        ("127.0.0.1", args.http_port), make_handler(build_pages(args.http_port))
    )
    http_thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    http_thread.start()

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
        httpd.shutdown()
        httpd.server_close()
        http_thread.join(2)
    return 0


if __name__ == "__main__":
    sys.exit(main())
