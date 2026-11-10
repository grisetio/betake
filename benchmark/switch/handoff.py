from __future__ import annotations

import base64
import hashlib
import hmac
import json
import struct
import tempfile
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from html import escape
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from statistics import median
from types import TracebackType
from typing import Final, Self
from urllib.parse import parse_qs, urlsplit

from benchmark.broker import IsolatedBroker
from benchmark.handoff_viewer import ScriptedViewer, StreamedFrame
from benchmark.switch.arms import Arm
from benchmark.switch.broker_main import broker_command
from benchmark.switch.client import Client
from benchmark.switch.decision import Finding

USER: Final = "ada@example.test"
PASSWORD: Final = "correct horse battery"
TOTP_SECRET: Final = base64.b32encode(b"live-web-381-totp").decode().rstrip("=")
TOTP_STEP: Final = 30
TOTP_DIGITS: Final = 6
REASON: Final = "Sign in with your password and the code from your authenticator"
HANDOFF_COMMAND_SECONDS: Final = 660.0
DONE_WAIT_SECONDS: Final = 60.0
REPETITIONS: Final = 5
URL_WAIT_SECONDS: Final = 60.0
EVENT_WAIT_SECONDS: Final = 20.0
RATIO_MARGIN: Final = 0.10
LATENCY_FLOOR_SECONDS: Final = 0.05
FIELDS: Final = {
    "user": (40, 60),
    "password": (40, 120),
    "submit": (40, 180),
    "code": (40, 60),
}


def totp(secret: str, at: float, step: int = TOTP_STEP) -> str:
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    counter = struct.pack(">Q", int(at // step))
    digest = hmac.new(key, counter, hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    value = struct.unpack(">I", digest[offset : offset + 4])[0] & 0x7FFFFFFF
    return str(value % 10**TOTP_DIGITS).zfill(TOTP_DIGITS)


def accepts_totp(code: str, at: float) -> bool:
    return any(
        hmac.compare_digest(code, totp(TOTP_SECRET, at + drift * TOTP_STEP))
        for drift in (-1, 0, 1)
    )


def _field_style(name: str) -> str:
    left, top = FIELDS[name]
    return f"position:absolute;left:{left}px;top:{top}px;width:240px;height:32px"


REPORTER: Final = (
    "const report=(value)=>fetch('/event?value='+encodeURIComponent(value),"
    "{keepalive:true});"
    "addEventListener('pointerdown',(event)=>report('down:'+event.isTrusted));"
    "addEventListener('keydown',(event)=>report('key:'+event.isTrusted));"
    "addEventListener('input',(event)=>report('filled:'+event.target.value.length+':'));"
)


def sign_in_page() -> str:
    return (
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>"
        "<title>Sign in</title></head><body style='margin:0'>"
        "<form method='post' action='/sign-in'>"
        f"<input name='user' aria-label='Email' style='{_field_style('user')}'>"
        "<input name='password' type='password' aria-label='Password'"
        f" style='{_field_style('password')}'>"
        f"<button style='{_field_style('submit')}'>Sign in</button></form>"
        f"<script>{REPORTER}report('ready:sign-in');</script></body></html>"
    )


def code_page(error: str = "") -> str:
    return (
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>"
        "<title>Two-step verification</title></head><body style='margin:0'>"
        f"<p style='position:absolute;left:40px;top:10px'>{escape(error)}</p>"
        "<form method='post' action='/code'>"
        "<input name='code' inputmode='numeric' aria-label='Code'"
        f" style='{_field_style('code')}'></form>"
        f"<script>{REPORTER}report('ready:code');</script></body></html>"
    )


def done_page() -> str:
    return (
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>"
        "<title>Signed in</title></head><body><h1>Signed in</h1>"
        f"<script>{REPORTER}report('ready:done');</script></body></html>"
    )


@dataclass
class SignInSite:
    events: list[tuple[float, str]] = field(default_factory=list)
    signed_in: bool = False
    verified: bool = False
    rejected: int = 0
    clock: Callable[[], float] = time.time
    lock: threading.Lock = field(default_factory=threading.Lock)

    def handle(
        self, method: str, target: str, body: bytes
    ) -> tuple[int, str, str | None]:
        parts = urlsplit(target)
        if method == "GET" and parts.path == "/event":
            value = parse_qs(parts.query).get("value", [""])[0]
            with self.lock:
                self.events.append((time.monotonic(), value))
            return 204, "", None
        if method == "GET" and parts.path == "/sign-in":
            return 200, sign_in_page(), None
        form = {key: values[0] for key, values in parse_qs(body.decode()).items()}
        if method == "POST" and parts.path == "/sign-in":
            if form.get("user") == USER and form.get("password") == PASSWORD:
                self.signed_in = True
                return 303, "", "/code"
            self.rejected += 1
            return 303, "", "/sign-in"
        if method == "GET" and parts.path == "/code":
            return 200, code_page(), None
        if method == "POST" and parts.path == "/code":
            if self.signed_in and accepts_totp(form.get("code", ""), self.clock()):
                self.verified = True
                return 303, "", "/done"
            self.rejected += 1
            return 200, code_page("That code did not work"), None
        if method == "GET" and parts.path == "/done" and self.verified:
            return 200, done_page(), None
        return 404, "", None

    def wait_for(
        self, prefix: str, since: int, timeout: float = EVENT_WAIT_SECONDS
    ) -> float | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            with self.lock:
                for at, value in self.events[since:]:
                    if value.startswith(prefix):
                        return at
            time.sleep(0.01)
        return None

    def untrusted(self) -> int:
        with self.lock:
            return sum(1 for _at, value in self.events if value.endswith(":false"))


class SignInServer:
    def __init__(self, site: SignInSite | None = None) -> None:
        self.site = site or SignInSite()
        site_ref = self.site

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                pass

            def _respond(self, body: bytes) -> None:
                status, text, location = site_ref.handle(self.command, self.path, body)
                payload = text.encode()
                self.send_response(status)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                if location:
                    self.send_header("Location", location)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def do_GET(self) -> None:
                self._respond(b"")

            def do_POST(self) -> None:
                self._respond(
                    self.rfile.read(int(self.headers.get("Content-Length", "0")))
                )

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_address[1]}"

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


class ViewerReader:
    def __init__(self, viewer: ScriptedViewer) -> None:
        self.viewer = viewer
        self.frames: list[float] = []
        self.messages: list[dict[str, object]] = []
        self.thread = threading.Thread(target=self._read, daemon=True)
        self.thread.start()

    def _read(self) -> None:
        try:
            while True:
                received = self.viewer.receive()
                if received is None:
                    return
                if isinstance(received, StreamedFrame):
                    self.frames.append(time.monotonic())
                else:
                    self.messages.append(received)
        except (ConnectionError, OSError):
            return

    def wait_frame(self, timeout: float = EVENT_WAIT_SECONDS) -> float | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.frames:
                return self.frames[0]
            time.sleep(0.01)
        return None


@dataclass(frozen=True)
class HandoffResult:
    engine: str
    repetition: int
    outcome: str | None
    completed: bool
    first_frame_seconds: float | None
    click_latencies: tuple[float, ...]
    frames_per_second: float
    untrusted_events: int
    rejected_submissions: int
    total_seconds: float
    missed_waits: tuple[str, ...] = ()

    def record(self) -> dict[str, object]:
        return {
            "part": "D",
            "measure": "handoff",
            "engine": self.engine,
            "repetition": self.repetition,
            "outcome": self.outcome,
            "completed": self.completed,
            "first_frame_seconds": self.first_frame_seconds,
            "click_latency_median": median(self.click_latencies)
            if self.click_latencies
            else None,
            "click_latencies": list(self.click_latencies),
            "missed_waits": list(self.missed_waits),
            "frames_per_second": round(self.frames_per_second, 2),
            "untrusted_events": self.untrusted_events,
            "rejected_submissions": self.rejected_submissions,
            "total_seconds": round(self.total_seconds, 2),
        }


def click(viewer: ScriptedViewer, point: tuple[int, int]) -> None:
    x, y = point[0] + 20, point[1] + 16
    viewer.send({"type": "move", "x": x, "y": y})
    for kind in ("down", "up"):
        viewer.send({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1})


def wait_for_url(path: Path, timeout: float = URL_WAIT_SECONDS) -> str | None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file():
            try:
                record = json.loads(path.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                record = {}
            if isinstance(record, dict) and isinstance(record.get("url"), str):
                return record["url"]
        time.sleep(0.05)
    return None


@dataclass
class ScriptedRun:
    latencies: list[float] = field(default_factory=list)
    missed: list[str] = field(default_factory=list)


def scripted_user(
    viewer: ScriptedViewer, site: SignInSite, timeout: float = EVENT_WAIT_SECONDS
) -> ScriptedRun:
    run = ScriptedRun()

    def waited(step: str, prefix: str, since: int) -> float | None:
        arrived = site.wait_for(prefix, since, timeout)
        if arrived is None:
            run.missed.append(step)
        return arrived

    def clicked(step: str) -> None:
        since = len(site.events)
        sent = time.monotonic()
        click(viewer, FIELDS[step])
        arrived = waited(f"click:{step}", "down:", since)
        if arrived is not None:
            run.latencies.append(arrived - sent)

    def typed(step: str, text: str) -> None:
        since = len(site.events)
        viewer.send({"type": "text", "text": text})
        waited(f"type:{step}", f"filled:{len(text)}:", since)

    clicked("user")
    typed("user", USER)
    clicked("password")
    typed("password", PASSWORD)
    since = len(site.events)
    clicked("submit")
    waited("ready:code", "ready:code", since)
    clicked("code")
    typed("code", totp(TOTP_SECRET, time.time()))
    since = len(site.events)
    viewer.send({"type": "keydown", "key": "Enter"})
    viewer.send({"type": "keyup", "key": "Enter"})
    waited("ready:done", "ready:done", since)
    viewer.send({"type": "done"})
    return run


def run_handoff(client: Client, holder: list[str | None]) -> None:
    reply = client("handoff", REASON, timeout=HANDOFF_COMMAND_SECONDS)
    outcome = reply.result.get("outcome")
    holder.append(outcome if isinstance(outcome, str) else reply.code)


def handoff_once(arm: Arm, repetition: int, executable_dir: Path) -> HandoffResult:
    with (
        SignInServer() as server,
        tempfile.TemporaryDirectory(prefix="lw381-handoff-") as scratch,
    ):
        handoff_file = Path(scratch) / "handoff.json"
        viewer_file = Path(scratch) / "viewer.json"
        broker = IsolatedBroker(
            browser_dir=arm.browser_dir,
            addon_path=arm.addon_value,
            executable_dir=executable_dir,
            engine=arm.engine,
            machine_identity=arm.machine_identity,
            phishing_list=arm.phishing_list,
            broker_command=broker_command(handoff_file, viewer_file=viewer_file),
        )
        try:
            broker.start()
            client = Client(
                executable_dir / "live-web", broker.agent_environment(), "handoff"
            )
            site = server.site
            client("tab", "new", server.base_url + "/sign-in")
            site.wait_for("ready:sign-in", 0)
            started = time.monotonic()
            holder: list[str | None] = []
            command = threading.Thread(target=run_handoff, args=(client, holder))
            command.start()
            url = wait_for_url(viewer_file)
            scripted = ScriptedRun()
            first_frame = None
            frames: list[float] = []
            if url is not None:
                viewer = ScriptedViewer.connect(url)
                if isinstance(viewer, ScriptedViewer):
                    reader = ViewerReader(viewer)
                    opened = time.monotonic()
                    shown = reader.wait_frame()
                    first_frame = None if shown is None else shown - opened
                    scripted = scripted_user(viewer, site)
                    command.join(DONE_WAIT_SECONDS)
                    frames = list(reader.frames)
                    viewer.close()
            command.join(DONE_WAIT_SECONDS)
            outcome = holder[0] if holder else None
            span = frames[-1] - frames[0] if len(frames) > 1 else 0.0
            return HandoffResult(
                engine=arm.engine.value,
                repetition=repetition,
                outcome=outcome,
                completed=outcome == "done" and site.verified,
                first_frame_seconds=None
                if first_frame is None
                else round(first_frame, 3),
                click_latencies=tuple(round(value, 4) for value in scripted.latencies),
                frames_per_second=(len(frames) - 1) / span if span > 0 else 0.0,
                untrusted_events=site.untrusted(),
                rejected_submissions=site.rejected,
                total_seconds=time.monotonic() - started,
                missed_waits=tuple(scripted.missed),
            )
        finally:
            broker.close()


def handoff_order(repetitions: int) -> list[tuple[int, int]]:
    order: list[tuple[int, int]] = []
    for repetition in range(1, repetitions + 1):
        pair = (0, 1) if repetition % 2 else (1, 0)
        order.extend((repetition, index) for index in pair)
    return order


def handoff_engines(
    arms: Sequence[Arm],
    executable_dir: Path,
    repetitions: int = REPETITIONS,
    attempt: Callable[[Arm, int, Path], HandoffResult] = handoff_once,
) -> list[dict[str, object]]:
    return [
        attempt(arms[index], repetition, executable_dir).record()
        for repetition, index in handoff_order(repetitions)
    ]


def handoff_findings(
    records: Sequence[Mapping[str, object]], baseline: str, candidate: str
) -> list[Finding]:
    def mine(engine: str) -> list[Mapping[str, object]]:
        return [record for record in records if record.get("engine") == engine]

    first, second = mine(baseline), mine(candidate)
    found = []
    completed = (
        sum(1 for record in first if record.get("completed")),
        sum(1 for record in second if record.get("completed")),
    )
    if completed[1] * max(1, len(first)) < completed[0] * max(1, len(second)):
        found.append(
            Finding(
                "handoff:completed",
                f"completed {completed[1]}/{len(second)} against {completed[0]}/{len(first)}",
            )
        )
    if any(int(str(record.get("untrusted_events", 0))) for record in second):
        found.append(
            Finding("handoff:untrusted", "the page saw untrusted input events")
        )
    for metric in ("first_frame_seconds", "click_latency_median"):
        values = [
            [
                float(str(record[metric]))
                for record in group
                if record.get(metric) is not None
            ]
            for group in (first, second)
        ]
        if not values[0] or not values[1]:
            continue
        before, after = median(values[0]), median(values[1])
        if (
            after > before * (1 + RATIO_MARGIN)
            and after - before > LATENCY_FLOOR_SECONDS
        ):
            found.append(
                Finding(
                    f"handoff:{metric}", f"median {after:.3f} s against {before:.3f} s"
                )
            )
    return found
