from __future__ import annotations

import json
import os
import shlex
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from types import TracebackType
from typing import Any, Self

MESSAGE_END = b"\0"
CALL_TIMEOUT_SECONDS = 30.0
EXIT_TIMEOUT_SECONDS = 10.0
READ_CHUNK = 1 << 16

BASE_SWITCHES = (
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--use-mock-keychain",
    "--password-store=basic",
    "--disable-background-networking",
    "--disable-component-update",
)


class ProtocolError(RuntimeError):
    pass


def encode_message(message: Mapping[str, object]) -> bytes:
    return json.dumps(message, separators=(",", ":")).encode() + MESSAGE_END


class MessageSplitter:
    def __init__(self) -> None:
        self._buffer = bytearray()

    def feed(self, data: bytes) -> list[dict[str, Any]]:
        self._buffer.extend(data)
        messages: list[dict[str, Any]] = []
        while (end := self._buffer.find(MESSAGE_END)) >= 0:
            raw = bytes(self._buffer[:end])
            del self._buffer[: end + 1]
            if raw:
                messages.append(json.loads(raw))
        return messages


@dataclass
class _Pending:
    done: threading.Event = field(default_factory=threading.Event)
    message: dict[str, Any] | None = None
    sent_at: float = 0.0
    answered_at: float = 0.0


@dataclass(frozen=True)
class Event:
    method: str
    params: dict[str, Any]
    session_id: str | None
    received_at: float


def launch_command(
    binary: Path,
    user_data_dir: Path,
    switches: Sequence[str],
    read_fd: int,
    write_fd: int,
) -> list[str]:
    browser = shlex.join(
        [str(binary), f"--user-data-dir={user_data_dir}", *BASE_SWITCHES, *switches]
    )
    return ["/bin/sh", "-c", f"exec {browser} 3<&{read_fd} 4>&{write_fd}"]


class Chromium:
    def __init__(
        self, binary: Path, user_data_dir: Path, switches: Sequence[str] = ()
    ) -> None:
        self.binary = binary
        self.user_data_dir = user_data_dir
        self.switches = tuple(switches)
        self.process: subprocess.Popen[bytes] | None = None
        self._to_browser = -1
        self._from_browser = -1
        self._next_id = 0
        self._pending: dict[int, _Pending] = {}
        self._events: list[Event] = []
        self._condition = threading.Condition()
        self._send_lock = threading.Lock()
        self._reader: threading.Thread | None = None
        self.listeners: list[Callable[[Event], None]] = []

    def __enter__(self) -> Self:
        self.start()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()

    def start(self) -> None:
        browser_reads, self._to_browser = os.pipe()
        self._from_browser, browser_writes = os.pipe()
        command = launch_command(
            self.binary,
            self.user_data_dir,
            self.switches,
            browser_reads,
            browser_writes,
        )
        self.process = subprocess.Popen(
            command,
            pass_fds=(browser_reads, browser_writes),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        os.close(browser_reads)
        os.close(browser_writes)
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _read_loop(self) -> None:
        splitter = MessageSplitter()
        while True:
            try:
                data = os.read(self._from_browser, READ_CHUNK)
            except OSError:
                data = b""
            if not data:
                break
            now = time.perf_counter()
            for message in splitter.feed(data):
                if "id" in message:
                    pending = self._pending.get(message["id"])
                    if pending is not None:
                        pending.message = message
                        pending.answered_at = now
                        pending.done.set()
                    continue
                event = Event(
                    message.get("method", ""),
                    message.get("params", {}),
                    message.get("sessionId"),
                    now,
                )
                for listener in self.listeners:
                    listener(event)
                with self._condition:
                    self._events.append(event)
                    self._condition.notify_all()
        with self._condition:
            for pending in self._pending.values():
                pending.done.set()
            self._condition.notify_all()

    def send(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        session_id: str | None = None,
    ) -> int:
        with self._send_lock:
            self._next_id += 1
            identifier = self._next_id
            message: dict[str, object] = {"id": identifier, "method": method}
            if params:
                message["params"] = dict(params)
            if session_id is not None:
                message["sessionId"] = session_id
            pending = _Pending(sent_at=time.perf_counter())
            self._pending[identifier] = pending
            os.write(self._to_browser, encode_message(message))
        return identifier

    def result(
        self, identifier: int, timeout: float = CALL_TIMEOUT_SECONDS
    ) -> dict[str, Any]:
        pending = self._pending[identifier]
        if not pending.done.wait(timeout) or pending.message is None:
            raise ProtocolError(f"no answer to call {identifier}")
        if "error" in pending.message:
            raise ProtocolError(str(pending.message["error"]))
        return dict(pending.message.get("result", {}))

    def answer_seconds(self, identifier: int) -> float:
        pending = self._pending[identifier]
        return pending.answered_at - pending.sent_at

    def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        session_id: str | None = None,
        timeout: float = CALL_TIMEOUT_SECONDS,
    ) -> dict[str, Any]:
        return self.result(self.send(method, params, session_id), timeout)

    def mark(self) -> int:
        with self._condition:
            return len(self._events)

    def wait_event(
        self,
        method: str,
        session_id: str | None = None,
        since: int = 0,
        timeout: float = CALL_TIMEOUT_SECONDS,
        predicate: Callable[[Event], bool] = lambda _event: True,
    ) -> Event:
        deadline = time.monotonic() + timeout
        with self._condition:
            while True:
                for event in self._events[since:]:
                    if (
                        event.method == method
                        and (session_id is None or event.session_id == session_id)
                        and predicate(event)
                    ):
                        return event
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ProtocolError(f"no {method} within {timeout} s")
                self._condition.wait(remaining)

    def events(self, method: str, since: int = 0) -> list[Event]:
        with self._condition:
            return [event for event in self._events[since:] if event.method == method]

    def close(self) -> None:
        if self.process is None:
            return
        try:
            if self.process.poll() is None:
                self.send("Browser.close")
            self.process.wait(EXIT_TIMEOUT_SECONDS)
        except (OSError, subprocess.TimeoutExpired):
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait(EXIT_TIMEOUT_SECONDS)
        finally:
            for descriptor in (self._to_browser, self._from_browser):
                try:
                    os.close(descriptor)
                except OSError:
                    pass
            if self._reader is not None:
                self._reader.join(EXIT_TIMEOUT_SECONDS)
            self.process = None


@dataclass
class Page:
    browser: Chromium
    target_id: str
    session_id: str

    def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        timeout: float = CALL_TIMEOUT_SECONDS,
    ) -> dict[str, Any]:
        return self.browser.call(method, params, self.session_id, timeout)

    def send(self, method: str, params: Mapping[str, object] | None = None) -> int:
        return self.browser.send(method, params, self.session_id)

    def navigate(self, url: str, timeout: float = CALL_TIMEOUT_SECONDS) -> None:
        since = self.browser.mark()
        self.call("Page.navigate", {"url": url})
        self.browser.wait_event("Page.loadEventFired", self.session_id, since, timeout)

    def evaluate(self, expression: str, context_id: int | None = None) -> Any:
        params: dict[str, object] = {
            "expression": expression,
            "returnByValue": True,
            "awaitPromise": True,
        }
        if context_id is not None:
            params["contextId"] = context_id
        answer = self.call("Runtime.evaluate", params)
        if "exceptionDetails" in answer:
            raise ProtocolError(str(answer["exceptionDetails"]))
        return answer["result"].get("value")

    def isolated_world(self, name: str) -> int:
        frame = self.call("Page.getFrameTree")["frameTree"]["frame"]["id"]
        created = self.call(
            "Page.createIsolatedWorld", {"frameId": frame, "worldName": name}
        )
        return int(created["executionContextId"])

    def detach(self) -> None:
        self.browser.call("Target.detachFromTarget", {"sessionId": self.session_id})


def open_window(
    browser: Chromium, url: str, width: int, height: int, enable_page: bool = True
) -> Page:
    created = browser.call(
        "Target.createTarget",
        {"url": "about:blank", "newWindow": True, "width": width, "height": height},
    )
    target = created["targetId"]
    attached = browser.call(
        "Target.attachToTarget", {"targetId": target, "flatten": True}
    )
    page = Page(browser, target, attached["sessionId"])
    if enable_page:
        page.call("Page.enable")
    if url != "about:blank":
        page.navigate(url)
    return page


def page_targets(browser: Chromium) -> list[str]:
    infos = browser.call("Target.getTargets")["targetInfos"]
    return [info["targetId"] for info in infos if info["type"] == "page"]
