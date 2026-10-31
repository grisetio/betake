from __future__ import annotations

import json
import os
import shlex
import signal
import subprocess
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from pathlib import Path
from typing import Any

from benchmark.real_chrome.launch import command


class ProtocolError(RuntimeError):
    pass


def encode(message: Mapping[str, object]) -> bytes:
    return json.dumps(message, separators=(",", ":")).encode() + b"\0"


def split_messages(buffer: bytearray) -> list[dict[str, Any]]:
    messages = []
    while (end := buffer.find(b"\0")) >= 0:
        raw = bytes(buffer[:end])
        del buffer[: end + 1]
        if raw:
            messages.append(json.loads(raw))
    return messages


class Browser:
    def __init__(
        self,
        binary: Path,
        profile: Path,
        switches: Sequence[str],
        environment: Mapping[str, str] | None = None,
        url: str | None = None,
    ) -> None:
        self.command = command(binary, profile, switches, pipe=url is None)
        if url is not None:
            self.command.append(url)
        self.environment = {**os.environ, **(environment or {})}
        self.process: subprocess.Popen[bytes] | None = None
        self.events: list[dict[str, Any]] = []
        self.listeners: list[Callable[[dict[str, Any]], None]] = []
        self._ids = 0
        self._replies: dict[int, dict[str, Any]] = {}
        self._cv = threading.Condition()
        self._lock = threading.Lock()
        self._to = self._from = -1

    @property
    def pid(self) -> int:
        assert self.process is not None
        return self.process.pid

    def start(self) -> None:
        if "--remote-debugging-pipe" not in self.command:
            self.process = subprocess.Popen(
                self.command,
                env=self.environment,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            return
        child_read, self._to = os.pipe()
        self._from, child_write = os.pipe()
        shell = f"exec {shlex.join(self.command)} 3<&{child_read} 4>&{child_write}"
        self.process = subprocess.Popen(
            ["/bin/sh", "-c", shell],
            env=self.environment,
            pass_fds=(child_read, child_write),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        os.close(child_read)
        os.close(child_write)
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        buffer = bytearray()
        while data := self._safe_read():
            buffer.extend(data)
            for message in split_messages(buffer):
                if "id" not in message:
                    message["receivedAt"] = time.time()
                    for listener in list(self.listeners):
                        listener(message)
                with self._cv:
                    if "id" in message:
                        self._replies[message["id"]] = message
                    else:
                        self.events.append(message)
                    self._cv.notify_all()

    def _safe_read(self) -> bytes:
        try:
            return os.read(self._from, 1 << 20)
        except OSError:
            return b""

    def send(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        session: str | None = None,
    ) -> int:
        with self._lock:
            self._ids += 1
            message: dict[str, object] = {
                "id": self._ids,
                "method": method,
                "params": dict(params or {}),
            }
            if session:
                message["sessionId"] = session
            os.write(self._to, encode(message))
            return self._ids

    def wait(self, message_id: int, timeout: float = 30.0) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        with self._cv:
            while message_id not in self._replies:
                left = deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError(f"no reply to {message_id}")
                self._cv.wait(left)
            reply = self._replies.pop(message_id)
        if "error" in reply:
            raise ProtocolError(json.dumps(reply["error"]))
        return reply.get("result", {})

    def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        session: str | None = None,
        timeout: float = 30.0,
    ) -> dict[str, Any]:
        return self.wait(self.send(method, params, session), timeout)

    def wait_event(
        self, method: str, predicate: Callable[[dict[str, Any]], bool], timeout: float
    ) -> dict[str, Any]:
        deadline = time.monotonic() + timeout
        with self._cv:
            while True:
                for event in self.events:
                    if event.get("method") == method and predicate(event):
                        return event
                left = deadline - time.monotonic()
                if left <= 0:
                    raise TimeoutError(f"no {method} event")
                self._cv.wait(left)

    def close(self) -> None:
        if self.process is None or self.process.poll() is not None:
            return
        if self._to < 0:
            self.process.terminate()
        else:
            try:
                self.call("Browser.close", timeout=5)
            except (ProtocolError, TimeoutError, OSError):
                pass
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait(5)

    def pages(self) -> list[str]:
        return [
            t["targetId"]
            for t in self.call("Target.getTargets")["targetInfos"]
            if t["type"] == "page"
        ]


def target_params(
    url: str, width: int, height: int, new_window: bool
) -> dict[str, object]:
    if not new_window:
        return {"url": url, "newWindow": False}
    return {"url": url, "newWindow": True, "width": width, "height": height}


class Tab:
    def __init__(
        self,
        browser: Browser,
        url: str = "about:blank",
        width: int = 1440,
        height: int = 900,
        new_window: bool = True,
        close_others: bool = True,
    ) -> None:
        self.browser = browser
        others = browser.pages() if close_others else []
        created = browser.call(
            "Target.createTarget", target_params(url, width, height, new_window)
        )
        for target in others:
            browser.call("Target.closeTarget", {"targetId": target})
        self.target = created["targetId"]
        self.session = browser.call(
            "Target.attachToTarget", {"targetId": self.target, "flatten": True}
        )["sessionId"]
        self._worlds: dict[str, int] = {}

    def call(
        self,
        method: str,
        params: Mapping[str, object] | None = None,
        timeout: float = 30.0,
    ) -> dict[str, Any]:
        return self.browser.call(method, params, self.session, timeout)

    def send(self, method: str, params: Mapping[str, object] | None = None) -> int:
        return self.browser.send(method, params, self.session)

    def navigate(self, url: str) -> None:
        self.call("Page.navigate", {"url": url})
        self._worlds.clear()

    def world(self, name: str = "e15") -> int:
        if name not in self._worlds:
            frame = self.call("Page.getFrameTree")["frameTree"]["frame"]["id"]
            self._worlds[name] = self.call(
                "Page.createIsolatedWorld", {"frameId": frame, "worldName": name}
            )["executionContextId"]
        return self._worlds[name]

    def evaluate(
        self, expression: str, world: int | None = None, await_promise: bool = True
    ) -> Any:
        params: dict[str, object] = {
            "expression": expression,
            "returnByValue": True,
            "awaitPromise": await_promise,
        }
        if world is not None:
            params["contextId"] = world
        result = self.call("Runtime.evaluate", params)
        if "exceptionDetails" in result:
            raise ProtocolError(json.dumps(result["exceptionDetails"])[:400])
        return result["result"].get("value")

    def read(self, expression: str) -> Any:
        try:
            return self.evaluate(expression, self.world())
        except ProtocolError:
            self._worlds.clear()
            return self.evaluate(expression, self.world())

    def wait_title(self, title: str, timeout: float = 20.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if self.read("document.title") == title:
                    return
            except ProtocolError:
                pass
            time.sleep(0.1)
        raise TimeoutError(f"title {title!r} never appeared")

    def detach(self) -> None:
        self.browser.call("Target.detachFromTarget", {"sessionId": self.session})

    def reattach(self) -> None:
        self.session = self.browser.call(
            "Target.attachToTarget", {"targetId": self.target, "flatten": True}
        )["sessionId"]
        self._worlds.clear()
