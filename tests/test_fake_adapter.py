from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

from boundary.adapter_client import (
    AdapterCodec,
    AdapterFrameDecoder,
    Cancel,
    Event,
    Hello,
    Request,
    Result,
    Welcome,
    load_schema,
)

FAKE_ADAPTER = Path(__file__).resolve().parents[1] / "boundary" / "fake_adapter.py"
CODEC = AdapterCodec()
MAJOR = load_schema().major
PNG = bytes.fromhex("89504e470d0a1a0a")
ORIGIN = {"x": 0.0, "y": 0.0}
SCRIPT: dict[str, Any] = {
    "welcome": {
        "engine": {"name": "fake", "version": "1"},
        "capabilities": ["core", "view", "frame_stream"],
    },
    "after_welcome": [
        {"event": "launch_configuration", "data": {"configuration": None}}
    ],
    "replies": [
        {
            "operation": "create_tab",
            "arguments": {"url": "https://example.test/"},
            "send": [
                {
                    "event": "page_loaded",
                    "data": {
                        "tab_id": "tab-1",
                        "load": {"url": "https://example.test/", "status": 200},
                    },
                }
            ],
            "result": {
                "tab_id": "tab-1",
                "url": "https://example.test/",
                "title": "Example",
            },
        },
        {
            "operation": "capture_view",
            "result": {
                "png": 0,
                "width": 1,
                "height": 1,
                "marks": [{"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0}],
                "clickables": [],
                "origin": {"x": 0.0, "y": 0.0},
                "scroll": {"x": 0.0, "y": 0.0},
                "media": [],
            },
            "attachments_hex": [PNG.hex()],
        },
        {"operation": "stream_frames_open", "result": None, "await_cancel": True},
    ],
}


def run(
    script: dict[str, Any], *messages: Any
) -> tuple[subprocess.CompletedProcess[bytes], list[dict[str, Any]]]:
    with tempfile.TemporaryDirectory() as directory:
        script_path = Path(directory) / "script.json"
        record_path = Path(directory) / "record.jsonl"
        script_path.write_text(json.dumps(script), encoding="utf-8")
        finished = subprocess.run(
            [
                sys.executable,
                "-I",
                str(FAKE_ADAPTER),
                str(script_path),
                "--record",
                str(record_path),
            ],
            input=b"".join(CODEC.encode(message) for message in messages),
            capture_output=True,
            env={},
            timeout=30,
            check=False,
        )
        lines = record_path.read_text(encoding="utf-8").splitlines()
    return finished, [json.loads(line) for line in lines]


def decode(stdout: bytes, operations: dict[int, str]) -> list[object]:
    return [CODEC.decode(raw, operations) for raw in AdapterFrameDecoder().feed(stdout)]


class FakeAdapterTests(unittest.TestCase):
    def test_a_script_answers_requests_sends_events_on_cue_and_records_them(
        self,
    ) -> None:
        requests = [
            Request(
                1,
                "create_tab",
                30000,
                {"url": "https://example.test/", "tab_id": None, "jar": None},
            ),
            Request(
                2,
                "capture_view",
                30000,
                {
                    "tab_id": "tab-1",
                    "target": None,
                    "marks": ["e1"],
                    "media": [],
                    "region": None,
                },
            ),
            Request(3, "stream_frames_open", 30000, {"tab_id": "tab-1"}),
            Request(4, "get_title", 30000, {"tab_id": "tab-1"}),
        ]
        finished, record = run(SCRIPT, Hello((0,), MAJOR), *requests, Cancel(3))

        received = decode(
            finished.stdout,
            {request.request_id: request.operation for request in requests},
        )
        self.assertEqual(finished.returncode, 0, finished.stderr)
        self.assertEqual(
            received[:6],
            [
                Welcome(0, "fake", "1", ("core", "view", "frame_stream"), MAJOR),
                Event("launch_configuration", {"configuration": None}),
                Event(
                    "page_loaded",
                    {
                        "tab_id": "tab-1",
                        "load": {"url": "https://example.test/", "status": 200},
                    },
                ),
                Result(
                    1,
                    "create_tab",
                    {
                        "tab_id": "tab-1",
                        "url": "https://example.test/",
                        "title": "Example",
                    },
                ),
                Result(
                    2,
                    "capture_view",
                    {
                        "png": PNG,
                        "width": 1,
                        "height": 1,
                        "marks": ({"x": 0.0, "y": 0.0, "width": 1.0, "height": 1.0},),
                        "clickables": (),
                        "origin": ORIGIN,
                        "scroll": ORIGIN,
                        "media": (),
                    },
                ),
                Result(4, "get_title"),
            ],
        )
        unscripted, cancelled = received[5], received[6]
        assert isinstance(unscripted, Result) and isinstance(cancelled, Result)
        assert unscripted.error is not None and cancelled.error is not None
        self.assertEqual("unexpected", unscripted.error["kind"])
        self.assertEqual(
            (cancelled.request_id, cancelled.error["kind"]), (3, "cancelled")
        )
        self.assertEqual(len(received), 7)
        self.assertEqual(
            [entry["received"]["type"] for entry in record],
            ["hello", "request", "request", "request", "request", "cancel"],
        )
        self.assertEqual(record[2]["received"]["arguments"]["marks"], ["e1"])
        self.assertEqual(
            record[1]["received"]["arguments"]["url"], "https://example.test/"
        )

    def test_events_on_cue_name_their_request_and_an_exit_step_ends_without_a_result(
        self,
    ) -> None:
        script = {
            "replies": [
                {
                    "operation": "click",
                    "send": [
                        {
                            "event": "input_visible",
                            "data": {"request_id": "$request_id"},
                        }
                    ],
                    "exit": 3,
                }
            ]
        }
        click = Request(
            9,
            "click",
            500,
            {"tab_id": "tab-1", "target": "e4", "point": None},
        )
        finished, record = run(script, Hello((0,), MAJOR), click)

        self.assertEqual(finished.returncode, 3)
        self.assertEqual(
            decode(finished.stdout, {9: "click"})[1:],
            [Event("input_visible", {"request_id": 9})],
        )
        self.assertEqual(record[-1]["received"]["deadline_ms"], 500)

    def test_an_await_sync_reply_waits_for_the_next_sync_unless_it_is_cancelled(
        self,
    ) -> None:
        script = {
            "replies": [
                {"operation": "get_url", "result": "about:blank", "await_sync": True},
                {"operation": "get_title", "result": "Held", "await_sync": True},
            ]
        }
        requests = [
            Request(1, "get_url", None, {"tab_id": "tab-1"}),
            Request(2, "get_title", None, {"tab_id": "tab-1"}),
            Request(3, "sync", None, {}),
        ]
        finished, _ = run(
            script, Hello((0,), MAJOR), *requests[:2], Cancel(2), requests[2]
        )

        received = decode(
            finished.stdout,
            {request.request_id: request.operation for request in requests},
        )
        self.assertEqual(finished.returncode, 0, finished.stderr)
        cancelled = received[1]
        assert isinstance(cancelled, Result) and cancelled.error is not None
        self.assertEqual(
            (cancelled.request_id, cancelled.error["kind"]), (2, "cancelled")
        )
        self.assertEqual(
            received[2:],
            [Result(1, "get_url", "about:blank"), Result(3, "sync")],
        )
