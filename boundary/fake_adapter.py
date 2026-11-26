from __future__ import annotations

import argparse
import json
import struct
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import IO, Any, Final, cast

PROTOCOL: Final = "betake-adapter"
MAJOR: Final = 2
REQUEST_ID: Final = "$request_id"
SYNC: Final = "sync"
LENGTH: Final = struct.Struct(">I")


class Closed(Exception):
    pass


def read_exactly(stream: IO[bytes], size: int) -> bytes:
    data = stream.read(size)
    if len(data) < size:
        raise Closed
    return data


def read_frame(stream: IO[bytes]) -> bytes:
    (length,) = LENGTH.unpack(read_exactly(stream, LENGTH.size))
    return read_exactly(stream, length)


def read_message(stream: IO[bytes]) -> tuple[dict[str, Any], list[bytes]]:
    message = json.loads(read_frame(stream))
    count = message.pop("attachments", 0)
    return message, [read_frame(stream) for _ in range(count)]


def frame(payload: bytes) -> bytes:
    return LENGTH.pack(len(payload)) + payload


def substitute(value: object, request_id: int | None) -> object:
    if value == REQUEST_ID:
        return request_id
    if isinstance(value, dict):
        return {key: substitute(item, request_id) for key, item in value.items()}
    if isinstance(value, list):
        return [substitute(item, request_id) for item in value]
    return value


def matches(expected: Mapping[str, object], given: Mapping[str, object]) -> bool:
    return all(key in given and given[key] == value for key, value in expected.items())


class FakeAdapter:
    def __init__(
        self, script: Mapping[str, Any], output: IO[bytes], record: IO[str] | None
    ) -> None:
        self.script = script
        self.output = output
        self.record = record
        self.replies: list[dict[str, Any]] = [
            dict(reply) for reply in script.get("replies", [])
        ]
        self.pending: set[int] = set()
        self.held: dict[int, Mapping[str, Any]] = {}

    def send(
        self, message: Mapping[str, object], attachments_hex: list[str] | None = None
    ) -> None:
        attachments = [bytes.fromhex(blob) for blob in attachments_hex or []]
        body = dict(message)
        if attachments:
            body["attachments"] = len(attachments)
        data = json.dumps(body, separators=(",", ":"), allow_nan=False).encode("utf-8")
        self.output.write(frame(data) + b"".join(frame(blob) for blob in attachments))
        self.output.flush()

    def send_events(
        self, events: list[Mapping[str, Any]], request_id: int | None
    ) -> None:
        for event in events:
            self.send(
                {
                    "type": "event",
                    "event": event["event"],
                    "data": substitute(event["data"], request_id),
                },
                event.get("attachments_hex"),
            )

    def note(self, message: Mapping[str, object], attachments: list[bytes]) -> None:
        if self.record is not None:
            self.record.write(
                json.dumps(
                    {
                        "received": message,
                        "attachments_hex": [blob.hex() for blob in attachments],
                    }
                )
                + "\n"
            )
            self.record.flush()

    def greet(self, hello: Mapping[str, Any]) -> bool:
        welcome = self.script.get("welcome", {})
        protocol = hello.get("protocol", {})
        major = welcome.get("major", MAJOR)
        common = set(protocol.get("minors", [])) & set(welcome.get("minors", [0]))
        if hello.get("type") != "hello" or protocol.get("name") != PROTOCOL:
            self.send(
                {
                    "type": "violation",
                    "reason": "invalid_handshake",
                    "detail": "expected a hello for betake-adapter",
                }
            )
            return False
        if protocol.get("major") != major or not common:
            self.send(
                {
                    "type": "refused",
                    "error": {
                        "code": "incompatible_protocol",
                        "detail": f"the fake adapter speaks major {major}",
                    },
                }
            )
            return False
        self.send(
            {
                "type": "welcome",
                "protocol": {"name": PROTOCOL, "major": major, "minor": max(common)},
                "engine": welcome.get("engine", {"name": "fake", "version": "0"}),
                "capabilities": welcome.get("capabilities", ["core"]),
            }
        )
        self.send_events(self.script.get("after_welcome", []), None)
        return True

    def finish(self, request_id: int, reply: Mapping[str, Any]) -> None:
        if "error" in reply:
            self.send(
                {
                    "type": "result",
                    "request_id": request_id,
                    "status": "failed",
                    "error": substitute(reply["error"], request_id),
                }
            )
        else:
            self.send(
                {
                    "type": "result",
                    "request_id": request_id,
                    "status": "succeeded",
                    "result": substitute(reply.get("result"), request_id),
                },
                reply.get("attachments_hex"),
            )

    def cancel(self, request_id: object) -> None:
        if request_id in self.pending or request_id in self.held:
            self.pending.discard(cast("int", request_id))
            self.held.pop(cast("int", request_id), None)
            self.send(
                {
                    "type": "result",
                    "request_id": request_id,
                    "status": "failed",
                    "error": {"kind": "cancelled"},
                }
            )

    def answer(self, request: Mapping[str, Any]) -> int | None:
        request_id = request["request_id"]
        operation = request["operation"]
        if operation == SYNC:
            held, self.held = self.held, {}
            for held_id, held_reply in held.items():
                self.finish(held_id, held_reply)
        reply = next(
            (
                candidate
                for candidate in self.replies
                if candidate["operation"] == operation
                and matches(candidate.get("arguments", {}), request["arguments"])
            ),
            None,
        )
        if reply is None and operation == SYNC:
            reply = {"operation": SYNC, "result": None}
        if reply is None:
            self.send(
                {
                    "type": "result",
                    "request_id": request_id,
                    "status": "failed",
                    "error": {
                        "kind": "unexpected",
                        "detail": f"the script has no reply for {operation}",
                    },
                }
            )
            return None
        if reply in self.replies and not reply.get("repeat", False):
            self.replies.remove(reply)
        self.send_events(reply.get("send", []), request_id)
        if "exit" in reply:
            return int(reply["exit"])
        if reply.get("await_cancel", False):
            self.pending.add(request_id)
        elif reply.get("await_sync", False):
            self.held[request_id] = reply
        else:
            self.finish(request_id, reply)
        return None

    def serve(self, stream: IO[bytes]) -> int:
        try:
            hello, attachments = read_message(stream)
            self.note(hello, attachments)
            if not self.greet(hello):
                return 1
            while True:
                message, attachments = read_message(stream)
                self.note(message, attachments)
                if message.get("type") == "request":
                    code = self.answer(message)
                    if code is not None:
                        return code
                elif message.get("type") == "cancel":
                    self.cancel(message.get("request_id"))
                else:
                    self.send(
                        {
                            "type": "violation",
                            "reason": "invalid_message",
                            "detail": "the fake adapter reads requests and cancels",
                        }
                    )
                    return 1
        except Closed:
            return 0


def main(arguments: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="A scripted betake adapter that speaks over standard input and output."
    )
    parser.add_argument("script", type=Path)
    parser.add_argument("--record", type=Path)
    parser.add_argument("--config", type=Path)
    options = parser.parse_args(arguments)
    script = json.loads(options.script.read_text(encoding="utf-8"))
    record = (
        None if options.record is None else options.record.open("w", encoding="utf-8")
    )
    try:
        return FakeAdapter(script, sys.stdout.buffer, record).serve(sys.stdin.buffer)
    finally:
        if record is not None:
            record.close()


if __name__ == "__main__":
    sys.exit(main())
