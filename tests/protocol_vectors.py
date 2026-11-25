from __future__ import annotations

import json
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from typing import Any, Final

from betake.protocol import Acceptance, Request, TerminalResult, encode_frame
from betake.protocol.clock import ClockReading, clock_request, parse_clock_request

FIXTURE_ROOT: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "protocol" / "v1"
)
RESERIALIZED: Final = FIXTURE_ROOT / "v1.0" / "reserialized" / "messages.json"
REGENERATE: Final = "devenv shell -- uv run python -m tests.protocol_vectors"
REQUEST_ID: Final = "9de9ddf5-e377-4469-be29-47e9b3b01cd1"
EARLIER_ID: Final = "0b6f5d0e-7c39-4c1f-9a51-3b8f0e2d4a61"
TRACE_ID: Final = "22222222-2222-4222-8222-222222222222"


def _clock_request(message: object) -> dict[str, object]:
    request = Request.parse(message)
    return clock_request(request.request_id, parse_clock_request(request)).to_message()


def _clock_result(message: object) -> dict[str, object]:
    result = TerminalResult.parse(message)
    if result.result is None:
        raise ValueError("a clock answers with a succeeded result")
    reading = ClockReading.parse(result.result)
    return TerminalResult(result.request_id, result=reading.to_result()).to_message()


SERIALIZERS: Final[Mapping[str, Callable[[object], dict[str, object]]]] = {
    "request": lambda message: Request.parse(message).to_message(),
    "accepted": lambda message: Acceptance.parse(message).to_message(),
    "result": lambda message: TerminalResult.parse(message).to_message(),
    "clock-request": _clock_request,
    "clock-result": _clock_result,
}


def _request(
    operation: str, arguments: dict[str, object], **extra: object
) -> dict[str, object]:
    return {
        "type": "request",
        "request_id": REQUEST_ID,
        "operation": operation,
        "arguments": arguments,
        **extra,
    }


def _result(**fields: object) -> dict[str, object]:
    return {"type": "result", "request_id": REQUEST_ID, **fields}


EDGE_CASES: Final[tuple[tuple[str, str, dict[str, object]], ...]] = (
    (
        "request-status request",
        "request",
        _request("request.status", {"request_id": EARLIER_ID}),
    ),
    (
        "request-status succeeded result",
        "result",
        _result(
            status="succeeded", result={"request_id": EARLIER_ID, "status": "failed"}
        ),
    ),
    (
        "request-status not-found result",
        "result",
        _result(
            status="failed",
            error={"code": "not_found", "detail": "request was not found"},
        ),
    ),
    (
        "request drops unknown envelope fields",
        "request",
        _request("page.get_url", {}, future=1, debug=True, later={"a": 1}),
    ),
    ("request drops debug false", "request", _request("page.get_url", {}, debug=False)),
    (
        "request writes fields in its own order",
        "request",
        {
            "arguments": {"b": 1, "a": 2},
            "debug": True,
            "operation": "page.get_url",
            "request_id": REQUEST_ID,
            "type": "request",
        },
    ),
    (
        "accepted drops unknown envelope fields",
        "accepted",
        {"future": 1, "type": "accepted", "request_id": REQUEST_ID},
    ),
    (
        "succeeded result drops unknown fields and a stray error",
        "result",
        _result(
            future=1,
            result={"url": "about:blank"},
            error={"code": "not_found", "detail": "d"},
            status="succeeded",
        ),
    ),
    (
        "failed result drops a stray result and extra error fields",
        "result",
        _result(
            status="failed",
            result={"url": "about:blank"},
            error={"detail": "d", "retry": True, "code": "not_found"},
        ),
    ),
    (
        "result drops empty warnings and null debug",
        "result",
        _result(status="succeeded", result={}, warnings=[], debug=None),
    ),
    (
        "warning keeps its own key order",
        "result",
        _result(
            status="succeeded",
            result={},
            warnings=[
                {"detail": "d", "count": 2, "code": "browser_restarted"},
                {"code": "tabs_reclaimed", "detail": "e"},
            ],
        ),
    ),
    (
        "debug trace drops false truncated",
        "result",
        _result(
            status="succeeded",
            result={},
            debug={
                "truncated": False,
                "events": [{"phase": "accepted", "type": "request"}],
                "trace_id": TRACE_ID,
            },
        ),
    ),
    (
        "clock request drops unknown envelope fields and debug",
        "clock-request",
        _request("clock.advance", {"us": 5}, future=1, debug=True),
    ),
    (
        "clock result drops unknown reading fields and warnings",
        "clock-result",
        _result(
            status="succeeded",
            result={"waits_us": [3], "drift_us": 1, "wall_us": 2, "monotonic_us": 1},
            warnings=[{"code": "browser_restarted", "detail": "d"}],
        ),
    ),
)


def _load(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def _fixture_messages() -> Iterator[tuple[str, str, object]]:
    for path in sorted(FIXTURE_ROOT.rglob("*.json")):
        if path == RESERIALIZED or path.name == "manifest.json":
            continue
        fixture = _load(path)
        name = path.relative_to(FIXTURE_ROOT / "v1.0").with_suffix("").as_posix()
        match fixture["kind"]:
            case "request-lifecycle" | "warning-code":
                message = fixture["message"]
                yield name, message["type"], message
            case "request-rejection":
                yield f"{name} request", "request", fixture["request"]["message"]
            case "clock-exchange":
                for case in fixture["cases"]:
                    label = f"{name} {case['name']}"
                    yield f"{label} request", "clock-request", case["request"]
                    yield f"{label} result", "clock-result", case["result"]
            case _:
                pass


def vectors() -> dict[str, object]:
    cases = [
        {
            "name": name,
            "parser": parser,
            "message": message,
            "bytes_hex": encode_frame(SERIALIZERS[parser](message)).hex(),
        }
        for name, parser, message in (*_fixture_messages(), *EDGE_CASES)
    ]
    return {"kind": "reserialization", "cases": cases}


def render(content: object) -> str:
    return json.dumps(content, indent=2) + "\n"


def write() -> None:
    RESERIALIZED.parent.mkdir(parents=True, exist_ok=True)
    RESERIALIZED.write_text(render(vectors()), encoding="utf-8")


if __name__ == "__main__":
    write()
