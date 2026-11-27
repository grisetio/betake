from __future__ import annotations

import re
import threading
import time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, Self, cast

PAPER_PATH: Final = "/papers/tidewater.pdf"
ATTACHED_PATH: Final = "/papers/tidewater-attached.pdf"
REVISED_PATH: Final = "/notes/revised.txt"
NOTES_PATH: Final = "/notes/"
NOTES: Final = b"<!doctype html><title>Field notes</title>"
REDIRECT_PATH: Final = "/doi/tidewater"
LANDING_PATH: Final = "/abs/tidewater"
PAPER_NAME: Final = "tidewater.pdf"
CSRF_TOKEN: Final = "csrf-sentinel-6f1c"
PAPER_AUTHORS: Final = ("Mara Lindqvist", "Jonas Ekholm")
PLATES_PATH: Final = "/papers/plates.pdf"
ATLAS_PATH: Final = "/papers/atlas.pdf"
CORRUPT_PATH: Final = "/papers/corrupt.pdf"
ATLAS_NAME: Final = "atlas.pdf"
PLATE_TEXTS: Final = (
    "Atlas of estuary channels",
    "Plate two shows the northern delta",
    "Plate three closes the survey",
)
ATLAS_PADDING: Final = 3 * 1024 * 1024
ATLAS_CHUNK: Final = 128 * 1024
ATLAS_CHUNK_SECONDS: Final = 0.1


def pdf_document(*texts: str, padding: int = 0) -> bytes:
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
    if padding:
        objects.append(
            b"<< /Length %d >>\nstream\n%s\nendstream" % (padding, b"0" * padding)
        )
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


PAPER: Final = pdf_document("Tidewater sediment survey")
PLATES: Final = pdf_document(*PLATE_TEXTS)
ATLAS: Final = pdf_document(*PLATE_TEXTS, padding=ATLAS_PADDING)
CORRUPT: Final = b"%PDF-1.4\nnot valid pdf data\n"
RANGE: Final = re.compile(r"bytes=(\d+)-(\d*)")


def revision(number: int) -> bytes:
    return f"Tidewater field notes, revision {number}\n".encode()


def landing_page(base_url: str) -> str:
    authors = "".join(
        f'<meta name="citation_author" content="{author}">' for author in PAPER_AUTHORS
    )
    return (
        "<!doctype html><html><head><title>Tidewater sediment survey</title>"
        '<meta charset="utf-8">'
        '<meta name="citation_title" content="Tidewater sediment survey">'
        f"{authors}"
        f'<meta name="citation_pdf_url" content="{base_url}{PAPER_PATH}">'
        f'<meta name="csrf-token" content="{CSRF_TOKEN}">'
        '<meta property="og:type" content="article">'
        "</head><body><h1>Tidewater sediment survey</h1>"
        f'<a href="{PAPER_PATH}">Full text (PDF)</a></body></html>'
    )


class PaperSite:
    def __init__(self) -> None:
        self.served: Counter[str] = Counter()
        self.ranges: list[str] = []
        site = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def do_GET(self) -> None:
                path = self.path.split("?", 1)[0]
                site.served[path] += 1
                if path == REDIRECT_PATH:
                    self.send_response(302)
                    self.send_header("Location", f"{PAPER_PATH}?from=doi")
                    self.end_headers()
                    return
                if path in {PAPER_PATH, ATTACHED_PATH}:
                    disposition = "attachment" if path == ATTACHED_PATH else "inline"
                    self.respond(
                        "application/pdf",
                        PAPER,
                        f'{disposition}; filename="{PAPER_NAME}"',
                    )
                    return
                if path == PLATES_PATH:
                    self.respond("application/pdf", PLATES)
                    return
                if path == CORRUPT_PATH:
                    self.respond("application/pdf", CORRUPT)
                    return
                if path == ATLAS_PATH:
                    self.respond_ranged(ATLAS)
                    return
                if path == REVISED_PATH:
                    self.respond("text/plain", revision(site.served[path]), stored=True)
                    return
                if path == NOTES_PATH:
                    self.respond("text/html; charset=utf-8", NOTES, stored=True)
                    return
                if path == LANDING_PATH:
                    self.respond(
                        "text/html; charset=utf-8",
                        landing_page(site.base_url).encode(),
                    )
                    return
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def respond_ranged(self, body: bytes) -> None:
                asked = self.headers.get("Range")
                matched = None if asked is None else RANGE.fullmatch(asked)
                if matched is None:
                    self.send_response(200)
                    self.send_header("Content-Type", "application/pdf")
                    self.send_header("Accept-Ranges", "bytes")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    for start in range(0, len(body), ATLAS_CHUNK):
                        self.wfile.write(body[start : start + ATLAS_CHUNK])
                        self.wfile.flush()
                        time.sleep(ATLAS_CHUNK_SECONDS)
                    return
                site.ranges.append(cast("str", asked))
                first = int(matched.group(1))
                last = min(int(matched.group(2) or len(body) - 1), len(body) - 1)
                part = body[first : last + 1]
                self.send_response(206)
                self.send_header("Content-Type", "application/pdf")
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Range", f"bytes {first}-{last}/{len(body)}")
                self.send_header("Content-Length", str(len(part)))
                self.end_headers()
                self.wfile.write(part)

            def respond(
                self,
                kind: str,
                body: bytes,
                disposition: str | None = None,
                *,
                stored: bool = False,
            ) -> None:
                self.send_response(200)
                self.send_header("Content-Type", kind)
                if not stored:
                    self.send_header("Cache-Control", "no-store")
                if disposition is not None:
                    self.send_header("Content-Disposition", disposition)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

    def url(self, path: str) -> str:
        return self.base_url + path

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(5)
