from __future__ import annotations

import json
import os
import shlex
import signal
import subprocess
import threading
import time
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

PIPE_SWITCHES = (
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--use-mock-keychain",
    "--password-store=basic",
)
FAKE_MEDIA_SWITCHES = (
    "--use-fake-device-for-media-stream",
    "--use-fake-ui-for-media-stream",
)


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


def browser_command(
    binary: Path, profile: Path, switches: Sequence[str], pipe: bool
) -> list[str]:
    base = (*PIPE_SWITCHES,) if pipe else PIPE_SWITCHES[1:]
    return [
        str(binary),
        f"--user-data-dir={profile}",
        *base,
        *FAKE_MEDIA_SWITCHES,
        *switches,
    ]


class Browser:
    def __init__(
        self,
        binary: Path,
        profile: Path,
        switches: Sequence[str],
        url: str | None = None,
    ) -> None:
        self.command = browser_command(binary, profile, switches, pipe=url is None)
        if url is not None:
            self.command.append(url)
        self.process: subprocess.Popen[bytes] | None = None
        self._ids = 0
        self._replies: dict[int, dict[str, Any]] = {}
        self.events: list[dict[str, Any]] = []
        self._cv = threading.Condition()
        self._lock = threading.Lock()
        self._to = self._from = -1

    def start(self) -> None:
        if "--remote-debugging-pipe" not in self.command:
            self.process = subprocess.Popen(
                self.command,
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
                with self._cv:
                    if "id" in message:
                        self._replies[message["id"]] = message
                    else:
                        message["receivedAt"] = time.time()
                        self.events.append(message)
                    self._cv.notify_all()

    def _safe_read(self) -> bytes:
        try:
            return os.read(self._from, 1 << 16)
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


class Tab:
    def __init__(self, browser: Browser, width: int = 1440, height: int = 900) -> None:
        self.browser = browser
        targets = [
            t["targetId"]
            for t in browser.call("Target.getTargets")["targetInfos"]
            if t["type"] == "page"
        ]
        created = browser.call(
            "Target.createTarget",
            {"url": "about:blank", "newWindow": True, "width": width, "height": height},
        )
        for target in targets:
            browser.call("Target.closeTarget", {"targetId": target})
        self.target = created["targetId"]
        self.session = browser.call(
            "Target.attachToTarget", {"targetId": self.target, "flatten": True}
        )["sessionId"]
        self._frame = browser.call("Page.getFrameTree", session=self.session)[
            "frameTree"
        ]["frame"]["id"]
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

    def world(self, name: str = "e14") -> int:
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

    def wait_title(self, title: str, timeout: float = 20.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                if self.evaluate("document.title", self.world()) == title:
                    return
            except ProtocolError:
                self._worlds.clear()
            time.sleep(0.1)
        raise TimeoutError(f"title {title!r} never appeared")
