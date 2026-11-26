from __future__ import annotations

import json
import struct
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Final, cast

from betake.adapter import (
    AdapterCodec,
    Cancel,
    Hello,
    Refused,
    Violation,
    Welcome,
    encode_message,
    load_schema,
)
from betake.adapter.schema import (
    EnumDef,
    Field,
    ListOf,
    OptionOf,
    Schema,
    StructDef,
    TokenDef,
    TypeExpr,
    UnionDef,
)
from betake.adapter.server import machine_report_fields
from betake.machine_setup import SetupReport
from betake.protocol import MAX_FRAME_BYTES
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

FIXTURE_ROOT: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "adapter" / "v2"
)
REGENERATE: Final = "devenv shell -- uv run python -m tests.adapter_vectors"
MAX_DEPTH: Final = 3
ENCODING: Final = (
    "bytes_hex is the encoding the Python codec writes. Another codec must decode it "
    "to the value it describes, and its own encoding must decode to the same value. "
    "received_hex is a frame a peer may send in another form; a codec must decode it "
    "and encode it as bytes_hex."
)


@dataclass(frozen=True)
class Blob:
    content: bytes


PRIMITIVE_SAMPLES: Final[Mapping[str, tuple[object, ...]]] = {
    "bool": (True, False),
    "int": (0, 7),
    "float": (0.5, -12.25),
    "string": ("text", "é ✓"),
    "bytes": (Blob(b""), Blob(b"\x89PNG\r\n")),
    "json": (None, {"a": [1, "b", True, 2.5]}),
    "unit": (None,),
}


def _entry(kind: str, depth: int, **fields: object) -> dict[str, object]:
    base: dict[str, object] = (
        {
            "kind": "node",
            "depth": depth,
            "role": "text",
            "name": None,
            "states": [],
            "target": None,
            "interactive": False,
        }
        if kind == "node"
        else {
            "kind": "frame",
            "depth": depth,
            "loaded": True,
            "target": None,
            "url": None,
        }
    )
    return {**base, **fields}


SNAPSHOT_DOCUMENTS: Final = (
    {"entries": []},
    {
        "entries": [
            _entry(
                "node",
                0,
                role="button",
                name="Go",
                states=["focused"],
                target="e1",
                interactive=True,
            ),
            _entry("node", 1, name="é ✓"),
            _entry("frame", 0, target="e2", url="https://frame.example/"),
            _entry("node", 1, role="link", name="a", target="e3"),
            _entry("node", 2),
            _entry("frame", 1, loaded=False),
            _entry("node", 0, role="heading", name="End"),
        ]
    },
)

MACHINE_REPORTS: Final = (
    machine_report_fields(SetupReport(None, SYNTHETIC_IDENTITY, False)),
    machine_report_fields(
        SetupReport(
            replace(SYNTHETIC_IDENTITY, time_zone="Asia/Tokyo"),
            SYNTHETIC_IDENTITY,
            True,
        )
    ),
)


class Sampler:
    def __init__(self, schema: Schema) -> None:
        self.schema = schema

    def expression(self, expression: TypeExpr, depth: int = 0) -> tuple[object, ...]:
        if isinstance(expression, OptionOf):
            return (
                (None,)
                if depth > MAX_DEPTH
                else (None, *self.expression(expression.item, depth + 1))
            )
        if isinstance(expression, ListOf):
            if depth > MAX_DEPTH:
                return ([],)
            return ([], list(self.expression(expression.item, depth + 1)[:3]))
        return self.named(expression.name, depth)

    def named(self, name: str, depth: int = 0) -> tuple[object, ...]:
        if name in PRIMITIVE_SAMPLES:
            return PRIMITIVE_SAMPLES[name]
        if name == "SnapshotDocument":
            return SNAPSHOT_DOCUMENTS
        if name == "MachineReport":
            return MACHINE_REPORTS
        definition = self.schema.types[name]
        if isinstance(definition, TokenDef):
            return ("e1", "e2")
        if isinstance(definition, EnumDef):
            return definition.values
        if isinstance(definition, StructDef):
            return self.fields(definition.fields, depth)
        assert isinstance(definition, UnionDef)
        return tuple(
            {
                definition.tag: tag,
                **cast("dict[str, object]", self.named(struct, depth + 1)[0]),
            }
            for tag, struct in definition.variants
        )

    def fields(
        self, fields: Sequence[Field], depth: int = 0
    ) -> tuple[dict[str, object], ...]:
        samples = [self.expression(field.type, depth + 1) for field in fields]
        count = max((len(sample) for sample in samples), default=1)
        return tuple(
            {
                field.name: sample[case % len(sample)]
                for field, sample in zip(fields, samples, strict=True)
            }
            for case in range(count)
        )


def wire(template: object, attachments: list[bytes]) -> object:
    if isinstance(template, Blob):
        attachments.append(template.content)
        return len(attachments) - 1
    if isinstance(template, dict):
        return {
            key: wire(value, attachments)
            for key, value in cast("dict[str, object]", template).items()
        }
    if isinstance(template, list):
        return [wire(value, attachments) for value in cast("list[object]", template)]
    return template


def _case(template: object) -> dict[str, object]:
    attachments: list[bytes] = []
    value = wire(template, attachments)
    return {"value": value, "attachments_hex": [blob.hex() for blob in attachments]}


def _vector(
    name: str,
    message: Mapping[str, object],
    operations: Mapping[int, str] | None = None,
) -> dict[str, object]:
    attachments: list[bytes] = []
    body = cast("dict[str, object]", wire(dict(message), attachments))
    vector: dict[str, object] = {"name": name}
    if operations:
        vector["operations"] = {str(key): value for key, value in operations.items()}
    vector["message"] = body
    vector["attachments_hex"] = [blob.hex() for blob in attachments]
    vector["bytes_hex"] = encode_message(body, attachments).hex()
    return vector


def _codec_vector(
    codec: AdapterCodec,
    name: str,
    message: Hello | Welcome | Refused | Cancel | Violation,
) -> dict[str, object]:
    body, attachments = codec.message(message)
    return {
        "name": name,
        "message": body,
        "attachments_hex": [blob.hex() for blob in attachments],
        "bytes_hex": encode_message(body, attachments).hex(),
    }


def _received_vector(
    codec: AdapterCodec, name: str, message: Welcome
) -> dict[str, object]:
    vector = _codec_vector(codec, name, message)
    received = {
        **cast("dict[str, object]", vector["message"]),
        "capabilities": list(message.capabilities),
    }
    return {**vector, "received_hex": encode_message(received, []).hex()}


def _invalid(
    name: str, frames: bytes, reason: str, operations: Mapping[int, str] | None = None
) -> dict[str, object]:
    vector: dict[str, object] = {"name": name}
    if operations:
        vector["operations"] = {str(key): value for key, value in operations.items()}
    vector["bytes_hex"] = frames.hex()
    vector["reason"] = reason
    return vector


def _raw(payload: bytes) -> bytes:
    return struct.pack(">I", len(payload)) + payload


def _frame(text: str) -> bytes:
    return _raw(text.encode("utf-8"))


def fixtures(schema: Schema | None = None) -> dict[str, object]:
    schema = load_schema() if schema is None else schema
    codec = AdapterCodec(schema)
    sampler = Sampler(schema)
    files: dict[str, object] = {}
    for name in sorted(schema.types):
        files[f"values/{name}.json"] = {
            "type": name,
            "cases": [_case(sample) for sample in sampler.named(name)],
        }
    files["messages/handshake.json"] = {
        "vectors": [
            _codec_vector(codec, "hello", Hello(schema.minors, schema.major)),
            _codec_vector(
                codec,
                "welcome",
                Welcome(
                    max(schema.minors),
                    "firefox-patched",
                    "150.0.1-20261101",
                    schema.capabilities,
                    schema.major,
                ),
            ),
            _received_vector(
                codec,
                "welcome_with_capabilities_out_of_order",
                Welcome(
                    max(schema.minors),
                    "firefox-patched",
                    "150.0.1-20261101",
                    ("serial_input", "core", "observe", "core"),
                    schema.major,
                ),
            ),
            _codec_vector(
                codec,
                "refused",
                Refused(
                    f"the adapter speaks major {schema.major},"
                    f" the broker offered major {schema.major + 1}"
                ),
            ),
        ]
    }
    files["messages/control.json"] = {
        "vectors": [
            _codec_vector(codec, "cancel", Cancel(9)),
            _codec_vector(
                codec,
                "violation",
                Violation("invalid_message", "the request names an unknown operation"),
            ),
        ]
    }
    requests: list[dict[str, object]] = []
    results: list[dict[str, object]] = []
    for index, (name, request) in enumerate(sorted(schema.requests.items()), start=1):
        arguments = sampler.fields(request.arguments)[-1]
        requests.append(
            _vector(
                name,
                {
                    "type": "request",
                    "request_id": index,
                    "operation": name,
                    "deadline_ms": 30000,
                    "arguments": arguments,
                },
            )
        )
        result = sampler.expression(request.result)[-1]
        results.append(
            _vector(
                name,
                {
                    "type": "result",
                    "request_id": index,
                    "status": "succeeded",
                    "result": result,
                },
                {index: name},
            )
        )
    requests.append(
        _vector(
            "sync_without_deadline",
            {
                "type": "request",
                "request_id": len(requests) + 1,
                "operation": "sync",
                "deadline_ms": None,
                "arguments": {},
            },
        )
    )
    files["messages/requests.json"] = {"vectors": requests}
    files["messages/results.json"] = {"vectors": results}
    error_union = schema.types["AdapterError"]
    assert isinstance(error_union, UnionDef)
    files["messages/errors.json"] = {
        "vectors": [
            _vector(
                tag,
                {"type": "result", "request_id": 4, "status": "failed", "error": error},
                {4: "navigate"},
            )
            for (tag, _), error in zip(
                error_union.variants, sampler.named("AdapterError"), strict=True
            )
        ]
    }
    files["messages/events.json"] = {
        "vectors": [
            _vector(
                name,
                {
                    "type": "event",
                    "event": name,
                    "data": sampler.fields(event.fields)[-1],
                },
            )
            for name, event in sorted(schema.events.items())
        ]
    }
    view = '{"type":"result","request_id":7,"status":"succeeded","result":{"png":0,"width":1,"height":1,"marks":[],"clickables":[],"origin":{"x":0.0,"y":0.0},"scroll":{"x":0.0,"y":0.0},"media":[]}'
    files["invalid.json"] = {
        "vectors": [
            _invalid(
                "frame_over_the_limit",
                struct.pack(">I", MAX_FRAME_BYTES + 1),
                "frame_too_large",
            ),
            _invalid(
                "duplicate_key",
                _frame('{"type":"cancel","request_id":1,"request_id":2}'),
                "duplicate_key",
            ),
            _invalid(
                "unknown_argument",
                _frame(
                    '{"type":"request","request_id":1,"operation":"get_url","deadline_ms":5,"arguments":{"tab_id":"tab-1","frame":0}}'
                ),
                "invalid_message",
            ),
            _invalid(
                "null_for_a_required_field",
                _frame(
                    '{"type":"request","request_id":1,"operation":"get_url","deadline_ms":5,"arguments":{"tab_id":null}}'
                ),
                "invalid_message",
            ),
            _invalid(
                "zero_request_id",
                _frame('{"type":"cancel","request_id":0}'),
                "invalid_message",
            ),
            _invalid(
                "result_for_no_pending_request",
                _frame(
                    '{"type":"result","request_id":3,"status":"succeeded","result":null}'
                ),
                "invalid_message",
            ),
            _invalid(
                "zero_attachments",
                _frame(view + ',"attachments":0}'),
                "invalid_attachments",
                {7: "capture_view"},
            ),
            _invalid(
                "unreferenced_attachment",
                _frame(view + ',"attachments":2}') + _raw(b"a") + _raw(b"b"),
                "invalid_message",
                {7: "capture_view"},
            ),
            _invalid(
                "attachments_beyond_references",
                _frame(view + ',"attachments":9223372036854775807}'),
                "invalid_message",
                {7: "capture_view"},
            ),
            _invalid(
                "attachment_out_of_range",
                _frame(view.replace('"png":0', '"png":1') + ',"attachments":1}')
                + _raw(b"a"),
                "invalid_message",
                {7: "capture_view"},
            ),
            _invalid(
                "attachment_used_twice",
                _frame(
                    '{"type":"result","request_id":8,"status":"succeeded","result":[{"name":"a","mime_type":"text/plain","content":0,"failure":null},{"name":"b","mime_type":"text/plain","content":0,"failure":null}],"attachments":1}'
                )
                + _raw(b"a"),
                "invalid_message",
                {8: "take_downloads"},
            ),
            _invalid(
                "snapshot_skips_a_depth",
                _frame(
                    '{"type":"result","request_id":2,"status":"succeeded","result":{"url":"u","document":{"entries":[{"kind":"node","depth":1,"role":"text","name":null,"states":[],"target":null,"interactive":false}]}}}'
                ),
                "invalid_message",
                {2: "capture"},
            ),
            _invalid(
                "unknown_variant",
                _frame(
                    '{"type":"request","request_id":1,"operation":"forward_input","deadline_ms":5,"arguments":{"tab_id":"tab-1","event":{"kind":"pointer_teleport"}}}'
                ),
                "invalid_message",
            ),
            _invalid(
                "integer_beyond_64_bits",
                _frame('{"type":"cancel","request_id":9223372036854775808}'),
                "invalid_message",
            ),
            _invalid(
                "json_integer_beyond_64_bits",
                _frame(
                    '{"type":"request","request_id":1,"operation":"run_page_script","deadline_ms":5,"arguments":{"tab_id":"tab-1","script":"s","argument":[-9223372036854775809]}}'
                ),
                "invalid_message",
            ),
            _invalid(
                "lone_surrogate_in_a_string",
                _frame(
                    '{"type":"request","request_id":1,"operation":"get_url","deadline_ms":5,"arguments":{"tab_id":"tab-\\ud800"}}'
                ),
                "invalid_message",
            ),
            _invalid(
                "lone_surrogate_in_a_json_key",
                _frame(
                    '{"type":"request","request_id":1,"operation":"run_page_script","deadline_ms":5,"arguments":{"tab_id":"tab-1","script":"s","argument":{"\\udc00":1}}}'
                ),
                "invalid_message",
            ),
        ]
    }
    files["manifest.json"] = {
        "protocol": schema.name,
        "major": schema.major,
        "minors": list(schema.minors),
        "frame_limit_bytes": schema.max_frame_bytes,
        "encoding": ENCODING,
        "files": sorted(files),
    }
    return files


def render(content: object) -> str:
    return json.dumps(content, indent=2, ensure_ascii=False) + "\n"


def write(root: Path = FIXTURE_ROOT) -> None:
    for relative, content in fixtures().items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(render(content), encoding="utf-8")


if __name__ == "__main__":
    write()
