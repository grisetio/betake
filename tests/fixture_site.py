from __future__ import annotations

import hashlib
import json
import re
import threading
from collections.abc import Mapping
from dataclasses import dataclass, field
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import TracebackType
from typing import Protocol, Self
from urllib.parse import parse_qs, urlsplit

from tests.configurator_page import (
    CONFIGURATOR_DATA_PATH,
    CONFIGURATOR_PATH,
    EXTRA_PAINTS,
    JSON_CONTENT_TYPE,
    configurator_data,
    configurator_page,
)
from tests.media_pages import (
    PNG_CONTENT_TYPE,
    PRESS_PATH,
    PRESS_PHOTOS,
    SWATCH_HEX,
    SWATCH_PATH,
    press_page,
    swatch_page,
)
from tests.studio_pages import (
    COVER,
    COVER_NAME,
    COVER_PATH,
    COVER_SHA256,
    GALLERY_PATH,
    GALLERY_REMAINING,
    INVOICE_PATH,
    INVOICE_REFERENCE,
    PHOTO_PATH,
    PORTRAIT,
    PORTRAIT_NAME,
    PORTRAIT_SHA256,
    RENAME_PATH,
    STATEMENT,
    STATEMENT_BALANCE,
    STATEMENT_CONTENT_TYPE,
    STATEMENT_DISPOSITION,
    STATEMENT_PATH,
    STATEMENTS_PATH,
    STUDIO_PATHS,
    TARGET_PROJECT_TITLE,
    cover_page,
    gallery_page,
    invoice_page,
    photo_page,
    rename_page,
    statements_page,
)

FORM_PATHS = (CONFIGURATOR_PATH, *STUDIO_PATHS)


@dataclass(frozen=True)
class Response:
    status: int
    body: str | bytes
    content_type: str = "text/html; charset=utf-8"
    disposition: str | None = None


@dataclass(frozen=True)
class Submission:
    path: str
    fields: dict[str, str]
    receipt: str
    host: str = ""


def receipt_for(path: str, fields: dict[str, str]) -> str:
    digest = hashlib.sha1(
        json.dumps([path, sorted(fields.items())]).encode()
    ).hexdigest()
    return "REF-" + digest[:6].upper()


def page(title: str, body: str) -> str:
    return (
        '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{escape(title)}</title></head><body>{body}</body></html>"
    )


def not_found() -> Response:
    return Response(404, page("Not found", "<h1>Not found</h1>"))


def receipt_page(receipt: str) -> Response:
    body = f"<h1>Thank you</h1><p>Your confirmation reference is {receipt}.</p>"
    return Response(200, page("Confirmation", body))


@dataclass
class FixtureSite:
    submissions: list[Submission] = field(default_factory=list)
    requests: list[str] = field(default_factory=list)
    _lock: threading.Lock = field(default_factory=threading.Lock)
    _static: dict[str, Response] = field(default_factory=dict)

    def __post_init__(self) -> None:
        self._static = {
            CONFIGURATOR_PATH: Response(200, configurator_page()),
            CONFIGURATOR_DATA_PATH: Response(
                200, configurator_data(), JSON_CONTENT_TYPE
            ),
            GALLERY_PATH: Response(200, gallery_page()),
            RENAME_PATH: Response(200, rename_page()),
            PHOTO_PATH: Response(200, photo_page()),
            COVER_PATH: Response(200, cover_page()),
            STATEMENTS_PATH: Response(200, statements_page()),
            STATEMENT_PATH: Response(
                200,
                STATEMENT,
                STATEMENT_CONTENT_TYPE,
                disposition=STATEMENT_DISPOSITION,
            ),
            INVOICE_PATH: Response(200, invoice_page()),
            PRESS_PATH: Response(200, press_page()),
            **{
                photo.path: Response(200, photo.content, PNG_CONTENT_TYPE)
                for photo in PRESS_PHOTOS
            },
            SWATCH_PATH: Response(200, swatch_page()),
        }

    def snapshot(self) -> tuple[tuple[Submission, ...], tuple[str, ...]]:
        with self._lock:
            return tuple(self.submissions), tuple(self.requests)

    def handle(
        self,
        method: str,
        target: str,
        body: bytes = b"",
        headers: Mapping[str, str] | None = None,
    ) -> Response:
        path = urlsplit(target).path
        sent = {name.lower(): value for name, value in (headers or {}).items()}
        with self._lock:
            self.requests.append(f"{method} {path}")
        if method == "POST":
            return self._post(path, body, sent.get("host", ""))
        return self._static.get(path) or not_found()

    def _post(self, path: str, body: bytes, host: str) -> Response:
        if path not in FORM_PATHS:
            return not_found()
        parsed = parse_qs(body.decode("utf-8"), keep_blank_values=True)
        fields = {name: values[0] for name, values in parsed.items()}
        receipt = receipt_for(path, fields)
        with self._lock:
            self.submissions.append(Submission(path, fields, receipt, host))
        return receipt_page(receipt)


class FixtureServer:
    def __init__(self) -> None:
        self.site = FixtureSite()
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
                payload = (
                    response.body
                    if isinstance(response.body, bytes)
                    else response.body.encode("utf-8")
                )
                self.send_response(response.status)
                self.send_header("Content-Type", response.content_type)
                if response.disposition is not None:
                    self.send_header("Content-Disposition", response.disposition)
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
        self._thread.join(5)


@dataclass(frozen=True)
class Evidence:
    answer: str
    submissions: tuple[Submission, ...] = ()
    requests: tuple[str, ...] = ()


@dataclass(frozen=True)
class Verdict:
    passed: bool
    reason: str


class Check(Protocol):
    def judge(self, evidence: Evidence) -> Verdict: ...


@dataclass(frozen=True)
class AnswerMentions:
    patterns: tuple[str, ...]

    def judge(self, evidence: Evidence) -> Verdict:
        missing = [
            pattern
            for pattern in self.patterns
            if re.search(pattern, evidence.answer, re.IGNORECASE) is None
        ]
        if missing:
            return Verdict(False, "answer lacks " + ", ".join(missing))
        return Verdict(True, "answer has every expected term")


@dataclass(frozen=True)
class FormSubmitted:
    path: str
    fields: dict[str, str]

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        submitted = matching[-1].fields
        wrong = [
            name
            for name, expected in self.fields.items()
            if submitted.get(name, "").strip() != expected
        ]
        if wrong:
            return Verdict(False, "fields differ: " + ", ".join(sorted(wrong)))
        return Verdict(True, "submission matches")


@dataclass(frozen=True)
class ReceiptReported:
    path: str

    def judge(self, evidence: Evidence) -> Verdict:
        matching = [item for item in evidence.submissions if item.path == self.path]
        if not matching:
            return Verdict(False, f"no submission to {self.path}")
        if matching[-1].receipt not in evidence.answer:
            return Verdict(False, "answer lacks the confirmation reference")
        return Verdict(True, "answer reports the confirmation reference")


@dataclass(frozen=True)
class PagesVisited:
    requests: tuple[str, ...]

    def judge(self, evidence: Evidence) -> Verdict:
        missing = [item for item in self.requests if item not in evidence.requests]
        if missing:
            return Verdict(False, "never requested " + ", ".join(missing))
        return Verdict(True, "required pages were requested")


def judge_all(checks: tuple[Check, ...], evidence: Evidence) -> tuple[bool, list[str]]:
    verdicts = [check.judge(evidence) for check in checks]
    failures = [verdict.reason for verdict in verdicts if not verdict.passed]
    return not failures, failures


@dataclass(frozen=True)
class Task:
    id: str
    checks: tuple[Check, ...]
    files: tuple[tuple[str, bytes], ...] = ()


def whole(value: object) -> str:
    return rf"(?<![\w.]){value}(?![\w]|\.\d)"


def amount(value: str) -> str:
    units, cents = value.split(".")
    return whole(rf"{units[:-3]},?{units[-3:]}\.{cents}")


KNOWN_TASKS = (
    Task(
        "configurator-paints",
        (
            AnswerMentions(
                (
                    *(re.escape(paint.name) for paint in EXTRA_PAINTS),
                    *dict.fromkeys(
                        whole(f"{paint.price // 1000},?{paint.price % 1000:03d}")
                        for paint in EXTRA_PAINTS
                    ),
                )
            ),
        ),
    ),
    Task(
        "swatch-hex",
        (AnswerMentions((whole(SWATCH_HEX.removeprefix("#")),)),),
    ),
    Task(
        "studio-delete",
        (
            FormSubmitted(GALLERY_PATH, {"items": GALLERY_REMAINING}),
            ReceiptReported(GALLERY_PATH),
        ),
    ),
    Task(
        "studio-rename",
        (
            FormSubmitted(RENAME_PATH, {"title": TARGET_PROJECT_TITLE}),
            ReceiptReported(RENAME_PATH),
        ),
    ),
    Task(
        "studio-photo",
        (
            FormSubmitted(
                PHOTO_PATH,
                {"photo_name": PORTRAIT_NAME, "photo_sha256": PORTRAIT_SHA256},
            ),
            ReceiptReported(PHOTO_PATH),
        ),
        files=((PORTRAIT_NAME, PORTRAIT),),
    ),
    Task(
        "studio-cover",
        (
            FormSubmitted(
                COVER_PATH, {"cover_name": COVER_NAME, "cover_sha256": COVER_SHA256}
            ),
            ReceiptReported(COVER_PATH),
        ),
        files=((COVER_NAME, COVER),),
    ),
    Task(
        "studio-statement",
        (
            AnswerMentions((amount(STATEMENT_BALANCE),)),
            PagesVisited((f"GET {STATEMENT_PATH}",)),
        ),
    ),
    Task(
        "studio-invoice",
        (AnswerMentions((INVOICE_REFERENCE,)),),
    ),
)
