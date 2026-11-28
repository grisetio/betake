from __future__ import annotations

import json
import math
import re
import struct
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from functools import cache
from pathlib import Path
from types import MappingProxyType
from typing import Final, cast

SCHEMA_PATH: Final = Path(__file__).resolve().parents[1] / "schema" / "adapter.json"
MAX_FRAME_BYTES: Final = 64 * 1024 * 1024
INVALID_UTF8: Final = "invalid_utf8"
DUPLICATE_KEY: Final = "duplicate_key"
NON_FINITE_NUMBER: Final = "non_finite_number"
MALFORMED_JSON: Final = "malformed_json"
NOT_AN_OBJECT: Final = "not_an_object"
FRAME_TOO_LARGE: Final = "frame_too_large"


class ProtocolViolation(Exception):
    def __init__(self, reason: str, detail: str) -> None:
        super().__init__(f"{reason}: {detail}")
        self.reason = reason
        self.detail = detail


class FrameTooLargeError(ValueError):
    pass


class _DuplicateKeyError(ValueError):
    pass


class _NonFiniteError(ValueError):
    pass


def _reject_constant(token: str) -> float:
    raise _NonFiniteError(f"non-finite number literal {token}")


def _parse_float(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise _NonFiniteError(f"number {text} is not finite")
    return value


def _reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise _DuplicateKeyError(f"duplicate object key {key!r}")
        result[key] = value
    return result


def encode_frame(message: Mapping[str, object]) -> bytes:
    payload = json.dumps(message, allow_nan=False, separators=(",", ":")).encode(
        "utf-8"
    )
    if len(payload) > MAX_FRAME_BYTES:
        raise FrameTooLargeError(
            f"frame payload of {len(payload)} bytes exceeds the {MAX_FRAME_BYTES}-byte limit"
        )
    return _LENGTH_PREFIX.pack(len(payload)) + payload


def decode_payload(payload: bytes) -> dict[str, object]:
    try:
        text = payload.decode("utf-8")
    except UnicodeDecodeError as error:
        raise ProtocolViolation(
            INVALID_UTF8, f"payload is not valid UTF-8: {error}"
        ) from error
    try:
        message = json.loads(
            text,
            object_pairs_hook=_reject_duplicate_keys,
            parse_constant=_reject_constant,
            parse_float=_parse_float,
        )
    except _DuplicateKeyError as error:
        raise ProtocolViolation(DUPLICATE_KEY, str(error)) from error
    except _NonFiniteError as error:
        raise ProtocolViolation(NON_FINITE_NUMBER, str(error)) from error
    except ValueError as error:
        raise ProtocolViolation(MALFORMED_JSON, str(error)) from error
    if not isinstance(message, dict):
        raise ProtocolViolation(
            NOT_AN_OBJECT, f"message is {type(message).__name__}, not an object"
        )
    return message


PRIMITIVES: Final = frozenset(
    {"bool", "int", "float", "string", "bytes", "json", "unit"}
)
SHAPES: Final = frozenset({"call", "handler", "mirror", "context", "stream"})
MESSAGE_TYPES: Final = frozenset({"request", "cancel", "result", "event", "violation"})
SERIAL_INPUT: Final = "serial_input"


class SchemaError(ValueError):
    pass


@dataclass(frozen=True)
class Ref:
    name: str


@dataclass(frozen=True)
class ListOf:
    item: TypeExpr


@dataclass(frozen=True)
class OptionOf:
    item: TypeExpr


type TypeExpr = Ref | ListOf | OptionOf


@dataclass(frozen=True)
class Field:
    name: str
    type: TypeExpr


@dataclass(frozen=True)
class StructDef:
    name: str
    fields: tuple[Field, ...]


@dataclass(frozen=True)
class EnumDef:
    name: str
    values: tuple[str, ...]


@dataclass(frozen=True)
class UnionDef:
    name: str
    tag: str
    variants: tuple[tuple[str, str], ...]

    def variant(self, tag: str) -> str | None:
        return dict(self.variants).get(tag)


@dataclass(frozen=True)
class TokenDef:
    name: str


type TypeDef = StructDef | EnumDef | UnionDef | TokenDef


@dataclass(frozen=True)
class RequestDef:
    name: str
    capabilities: tuple[str, ...]
    arguments: tuple[Field, ...]
    result: TypeExpr
    ordered: bool


@dataclass(frozen=True)
class EventDef:
    name: str
    capabilities: tuple[str, ...]
    fields: tuple[Field, ...]


@dataclass(frozen=True)
class SeamMember:
    name: str
    shape: str
    spec: Mapping[str, object]


@dataclass(frozen=True)
class Schema:
    name: str
    major: int
    minors: tuple[int, ...]
    max_frame_bytes: int
    max_message_bytes: int
    capabilities: tuple[str, ...]
    types: Mapping[str, TypeDef]
    requests: Mapping[str, RequestDef]
    events: Mapping[str, EventDef]
    handshake: Mapping[str, tuple[Field, ...]]
    messages: Mapping[str, tuple[str, ...]]
    seam: Mapping[str, SeamMember]

    def struct(self, name: str) -> StructDef:
        definition = self.types[name]
        if not isinstance(definition, StructDef):
            raise SchemaError(f"{name} is not a struct")
        return definition


def _reject_duplicates(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise SchemaError(f"duplicate key {key!r}")
        result[key] = value
    return result


def _object(value: object, where: str) -> Mapping[str, object]:
    if not isinstance(value, dict):
        raise SchemaError(f"{where} must be an object")
    return cast("Mapping[str, object]", value)


def _list(value: object, where: str) -> Sequence[object]:
    if not isinstance(value, list):
        raise SchemaError(f"{where} must be a list")
    return cast("Sequence[object]", value)


def _text(value: object, where: str) -> str:
    if not isinstance(value, str) or not value:
        raise SchemaError(f"{where} must be a non-empty string")
    return value


def _type_expr(value: object, where: str) -> TypeExpr:
    if isinstance(value, str):
        return Ref(value)
    expression = _object(value, where)
    if set(expression) == {"list"}:
        return ListOf(_type_expr(expression["list"], where))
    if set(expression) == {"option"}:
        return OptionOf(_type_expr(expression["option"], where))
    raise SchemaError(f"{where} has an unknown type expression")


def _fields(value: object, where: str) -> tuple[Field, ...]:
    fields: list[Field] = []
    for entry in _list(value, where):
        parts = _list(entry, where)
        if len(parts) not in (2, 3) or (
            len(parts) == 3 and not isinstance(parts[2], str)
        ):
            raise SchemaError(f"{where} fields are [name, type] or [name, type, doc]")
        fields.append(Field(_text(parts[0], where), _type_expr(parts[1], where)))
    names = [field.name for field in fields]
    if len(set(names)) != len(names):
        raise SchemaError(f"{where} repeats a field name")
    return tuple(fields)


def _type_def(name: str, value: object) -> TypeDef:
    definition = _object(value, name)
    kind = definition.get("kind")
    if kind == "struct":
        return StructDef(name, _fields(definition.get("fields"), name))
    if kind == "enum":
        values = tuple(
            _text(item, name) for item in _list(definition.get("values"), name)
        )
        if not values or len(set(values)) != len(values):
            raise SchemaError(f"{name} needs distinct values")
        return EnumDef(name, values)
    if kind == "union":
        variants: list[tuple[str, str]] = []
        for entry in _list(definition.get("variants"), name):
            parts = _list(entry, name)
            if len(parts) != 2:
                raise SchemaError(f"{name} variants are [tag, struct]")
            variants.append((_text(parts[0], name), _text(parts[1], name)))
        if not variants or len({tag for tag, _ in variants}) != len(variants):
            raise SchemaError(f"{name} needs distinct variant tags")
        return UnionDef(name, _text(definition.get("tag"), name), tuple(variants))
    if kind == "token":
        return TokenDef(name)
    raise SchemaError(f"{name} has an unknown kind")


def _capabilities(value: object, where: str, known: frozenset[str]) -> tuple[str, ...]:
    names = tuple(_text(item, where) for item in _list(value, where))
    if not names or not set(names) <= known:
        raise SchemaError(f"{where} names no capability or an unknown one")
    return names


def _references(expression: TypeExpr) -> str:
    while not isinstance(expression, Ref):
        expression = expression.item
    return expression.name


def _check_type_references(schema: Schema) -> None:
    def resolve(expression: TypeExpr, where: str) -> None:
        name = _references(expression)
        if name not in PRIMITIVES and name not in schema.types:
            raise SchemaError(f"{where} names unknown type {name}")
        if name == "unit" and expression != Ref("unit"):
            raise SchemaError(f"{where} nests unit")

    for definition in schema.types.values():
        if isinstance(definition, StructDef):
            for field in definition.fields:
                if field.type == Ref("unit"):
                    raise SchemaError(f"{definition.name}.{field.name} is unit")
                resolve(field.type, f"{definition.name}.{field.name}")
        if isinstance(definition, UnionDef):
            for _, struct in definition.variants:
                variant = schema.types.get(struct)
                if not isinstance(variant, StructDef):
                    raise SchemaError(
                        f"{definition.name} variant {struct} is not a struct"
                    )
                if any(field.name == definition.tag for field in variant.fields):
                    raise SchemaError(
                        f"{struct} has a field named like {definition.name}'s tag"
                    )
    for request in schema.requests.values():
        for field in request.arguments:
            resolve(field.type, f"{request.name}.{field.name}")
        resolve(request.result, f"{request.name} result")
    for event in schema.events.values():
        for field in event.fields:
            resolve(field.type, f"{event.name}.{field.name}")
    for message, fields in schema.handshake.items():
        for field in fields:
            resolve(field.type, f"{message}.{field.name}")


def _seam(
    value: object, requests: Mapping[str, RequestDef], events: Mapping[str, EventDef]
) -> dict[str, SeamMember]:
    members = _object(_object(value, "seam").get("members"), "seam members")
    seam: dict[str, SeamMember] = {}
    for name, entry in members.items():
        spec = _object(entry, name)
        shape = spec.get("shape")
        if shape not in SHAPES:
            raise SchemaError(f"seam member {name} has an unknown shape")
        named_requests = [
            spec[key]
            for key in ("request", "begin", "end", "open", "close")
            if key in spec
        ]
        named_events = (
            [spec["event"]]
            if "event" in spec
            else list(_list(spec.get("events", []), name))
        )
        for callback in _object(spec.get("callbacks", {}), name).values():
            named_events.append(_object(callback, name).get("event"))
        if any(request not in requests for request in named_requests):
            raise SchemaError(f"seam member {name} names an unknown request")
        if any(event not in events for event in named_events):
            raise SchemaError(f"seam member {name} names an unknown event")
        seam[name] = SeamMember(name, cast("str", shape), MappingProxyType(dict(spec)))
    return seam


def parse_schema(text: str) -> Schema:
    document = _object(json.loads(text, object_pairs_hook=_reject_duplicates), "schema")
    version = _object(document.get("version"), "version")
    capabilities = tuple(_object(document.get("capabilities"), "capabilities"))
    if "core" not in capabilities:
        raise SchemaError("the capabilities must include core")
    known = frozenset(capabilities)
    types = {
        name: _type_def(name, value)
        for name, value in _object(document.get("types"), "types").items()
    }
    if set(types) & PRIMITIVES:
        raise SchemaError("a type is named like a primitive")
    requests: dict[str, RequestDef] = {}
    for name, value in _object(document.get("requests"), "requests").items():
        request = _object(value, name)
        ordered = request.get("ordered", False)
        if type(ordered) is not bool:
            raise SchemaError(f"{name} ordered must be a boolean")
        requests[name] = RequestDef(
            name,
            _capabilities(request.get("capabilities"), name, known),
            _fields(request.get("arguments"), name),
            _type_expr(request.get("result"), name),
            ordered,
        )
    events = {
        name: EventDef(
            name,
            _capabilities(_object(value, name).get("capabilities"), name, known),
            _fields(_object(value, name).get("fields"), name),
        )
        for name, value in _object(document.get("events"), "events").items()
    }
    handshake = _object(document.get("handshake"), "handshake")
    messages = _object(document.get("messages"), "messages")
    if set(messages) - {"doc"} != MESSAGE_TYPES:
        raise SchemaError(
            "the messages must be exactly " + ", ".join(sorted(MESSAGE_TYPES))
        )
    minors = tuple(_list(version.get("minors"), "minors"))
    major = version.get("major")
    frame = _object(document.get("frame"), "frame")
    if set(_object(document.get("primitives"), "primitives")) != PRIMITIVES:
        raise SchemaError(
            "the primitives must be exactly " + ", ".join(sorted(PRIMITIVES))
        )
    if (
        type(major) is not int
        or not minors
        or any(type(minor) is not int for minor in minors)
    ):
        raise SchemaError("version needs an integer major and minors")
    schema = Schema(
        name=_text(document.get("name"), "name"),
        major=major,
        minors=cast("tuple[int, ...]", minors),
        max_frame_bytes=cast("int", frame.get("max_frame_bytes")),
        max_message_bytes=cast("int", frame.get("max_message_bytes")),
        capabilities=capabilities,
        types=MappingProxyType(types),
        requests=MappingProxyType(requests),
        events=MappingProxyType(events),
        handshake=MappingProxyType(
            {
                name: _fields(handshake.get(name), name)
                for name in ("hello", "welcome", "refused")
            }
        ),
        messages=MappingProxyType(
            {
                name: tuple(
                    _text(_list(field, name)[0], name)
                    for field in _list(
                        _object(messages[name], name).get("fields"), name
                    )
                )
                for name in sorted(MESSAGE_TYPES)
            }
        ),
        seam=MappingProxyType(_seam(document.get("seam"), requests, events)),
    )
    _check_type_references(schema)
    capability_enum = types.get("Capability")
    if (
        not isinstance(capability_enum, EnumDef)
        or capability_enum.values != capabilities
    ):
        raise SchemaError("the Capability enum must list the capabilities in order")
    return schema


def schema_text() -> str:
    return SCHEMA_PATH.read_text(encoding="utf-8")


@cache
def load_schema() -> Schema:
    return parse_schema(schema_text())


ATTACHMENTS_KEY: Final = "attachments"
INVALID_ATTACHMENTS: Final = "invalid_attachments"
INVALID_MESSAGE: Final = "invalid_message"
MAX_MESSAGE_BYTES: Final = 4 * MAX_FRAME_BYTES

_LENGTH_PREFIX = struct.Struct(">I")


@dataclass(frozen=True)
class RawMessage:
    message: Mapping[str, object]
    attachments: tuple[bytes, ...] = field(default=(), repr=False)


def _raw_frame(payload: bytes) -> bytes:
    if len(payload) > MAX_FRAME_BYTES:
        raise FrameTooLargeError(
            f"attachment of {len(payload)} bytes exceeds the {MAX_FRAME_BYTES}-byte limit"
        )
    return _LENGTH_PREFIX.pack(len(payload)) + payload


def encode_message(
    message: Mapping[str, object], attachments: Sequence[bytes] = ()
) -> bytes:
    if ATTACHMENTS_KEY in message:
        raise ValueError("the attachments member is the encoder's to write")
    if not attachments:
        return encode_frame(message)
    head = encode_frame({**message, ATTACHMENTS_KEY: len(attachments)})
    return head + b"".join(_raw_frame(bytes(payload)) for payload in attachments)


def _attachment_count(message: Mapping[str, object]) -> int:
    if ATTACHMENTS_KEY not in message:
        return 0
    count = message[ATTACHMENTS_KEY]
    if type(count) is not int or count < 1:
        raise ProtocolViolation(
            INVALID_ATTACHMENTS, "attachments must be a positive integer when present"
        )
    return count


def _check_attachment_references(message: Mapping[str, object], count: int) -> None:
    referenced: set[int] = set()
    stack = [value for key, value in message.items() if key != ATTACHMENTS_KEY]
    while stack and len(referenced) < count:
        value = stack.pop()
        if type(value) is int and 0 <= value < count:
            referenced.add(value)
        elif isinstance(value, Mapping):
            stack.extend(cast("Mapping[str, object]", value).values())
        elif isinstance(value, list):
            stack.extend(cast("list[object]", value))
    if len(referenced) < count:
        raise ProtocolViolation(
            INVALID_MESSAGE,
            f"the message references {len(referenced)} of its {count} attachments",
        )


class AdapterFrameDecoder:
    def __init__(
        self,
        max_frame_bytes: int = MAX_FRAME_BYTES,
        max_message_bytes: int = MAX_MESSAGE_BYTES,
    ) -> None:
        self._max_frame_bytes = max_frame_bytes
        self._max_message_bytes = max_message_bytes
        self._held = 0
        self._buffer = bytearray()
        self._message: dict[str, object] | None = None
        self._expected = 0
        self._attachments: list[bytes] = []
        self._violation: ProtocolViolation | None = None

    def _frame(self) -> bytes | None:
        if len(self._buffer) < _LENGTH_PREFIX.size:
            return None
        (length,) = _LENGTH_PREFIX.unpack_from(self._buffer)
        if length > self._max_frame_bytes:
            raise ProtocolViolation(
                FRAME_TOO_LARGE,
                f"declared frame of {length} bytes exceeds the {self._max_frame_bytes}-byte limit",
            )
        if self._held + length > self._max_message_bytes:
            raise ProtocolViolation(
                FRAME_TOO_LARGE,
                f"declared frame of {length} bytes takes the message past its {self._max_message_bytes}-byte limit",
            )
        end = _LENGTH_PREFIX.size + length
        if len(self._buffer) < end:
            return None
        payload = bytes(self._buffer[_LENGTH_PREFIX.size : end])
        del self._buffer[:end]
        self._held += length
        return payload

    def feed(self, data: bytes) -> list[RawMessage]:
        if self._violation is not None:
            raise ProtocolViolation(self._violation.reason, self._violation.detail)
        self._buffer.extend(data)
        decoded: list[RawMessage] = []
        try:
            while (payload := self._frame()) is not None:
                if self._message is None:
                    message = decode_payload(payload)
                    count = _attachment_count(message)
                    if count == 0:
                        decoded.append(RawMessage(message))
                        self._held = 0
                        continue
                    _check_attachment_references(message, count)
                    del message[ATTACHMENTS_KEY]
                    self._message, self._expected = message, count
                    continue
                self._attachments.append(payload)
                if len(self._attachments) == self._expected:
                    decoded.append(RawMessage(self._message, tuple(self._attachments)))
                    self._message, self._expected, self._attachments = None, 0, []
                    self._held = 0
        except ProtocolViolation as violation:
            self._buffer.clear()
            self._violation = violation
            raise
        return decoded

    @property
    def idle(self) -> bool:
        return self._message is None and not self._buffer


MAX_INT: Final = 2**63 - 1
MIN_INT: Final = -(2**63)
LONE_SURROGATE: Final = re.compile("[\ud800-\udfff]")
SNAPSHOT_DOCUMENT: Final = "SnapshotDocument"


class EncodeError(ValueError):
    pass


@dataclass(frozen=True)
class Hello:
    minors: tuple[int, ...]
    major: int


@dataclass(frozen=True)
class Welcome:
    minor: int
    engine_name: str
    engine_version: str
    capabilities: tuple[str, ...]
    major: int


@dataclass(frozen=True)
class Refused:
    detail: str
    code: str = "incompatible_protocol"


@dataclass(frozen=True)
class Request:
    request_id: int
    operation: str
    deadline_ms: int | None
    arguments: Mapping[str, object]


@dataclass(frozen=True)
class Cancel:
    request_id: int


@dataclass(frozen=True)
class Result:
    request_id: int
    operation: str
    value: object = None
    error: Mapping[str, object] | None = field(default=None, compare=False)


@dataclass(frozen=True)
class Event:
    name: str
    data: Mapping[str, object]


@dataclass(frozen=True)
class Violation:
    reason: str
    detail: str


type AdapterMessage = (
    Hello | Welcome | Refused | Request | Cancel | Result | Event | Violation
)


def _invalid(detail: str) -> ProtocolViolation:
    return ProtocolViolation(INVALID_MESSAGE, detail)


def choose_minor(offered: Sequence[int], supported: Sequence[int]) -> int | None:
    common = set(offered) & set(supported)
    return max(common) if common else None


class _Reader:
    def __init__(self, attachments: Sequence[bytes]) -> None:
        self.attachments = attachments
        self.used: set[int] = set()

    def take(self, index: object, where: str) -> bytes:
        if type(index) is not int or not 0 <= index < len(self.attachments):
            raise _invalid(f"{where} names no attachment")
        if index in self.used:
            raise _invalid(f"{where} names an attachment already used")
        self.used.add(index)
        return self.attachments[index]

    def finish(self) -> None:
        if len(self.used) != len(self.attachments):
            raise _invalid("an attachment is not referenced")


class AdapterCodec:
    def __init__(self, schema: Schema | None = None) -> None:
        self.schema = load_schema() if schema is None else schema

    def encode_value(
        self, expression: TypeExpr, value: object, out: list[bytes]
    ) -> object:
        return self._encode(expression, value, out, expression_name(expression))

    def decode_value(
        self, expression: TypeExpr, value: object, attachments: Sequence[bytes] = ()
    ) -> object:
        reader = _Reader(attachments)
        decoded = self._decode(expression, value, reader, expression_name(expression))
        reader.finish()
        return decoded

    def _encode(
        self, expression: TypeExpr, value: object, out: list[bytes], where: str
    ) -> object:
        if isinstance(expression, OptionOf):
            return (
                None
                if value is None
                else self._encode(expression.item, value, out, where)
            )
        if isinstance(expression, ListOf):
            if not isinstance(value, (list, tuple)):
                raise EncodeError(f"{where} must be a list")
            return [
                self._encode(expression.item, item, out, where)
                for item in cast("Sequence[object]", value)
            ]
        return self._encode_named(expression.name, value, out, where)

    def _encode_named(
        self, name: str, value: object, out: list[bytes], where: str
    ) -> object:
        if name == "unit":
            if value is not None:
                raise EncodeError(f"{where} must be None")
            return None
        if name == "bool":
            if type(value) is not bool:
                raise EncodeError(f"{where} must be a bool")
            return value
        if name == "int":
            if type(value) is not int or not MIN_INT <= value <= MAX_INT:
                raise EncodeError(f"{where} must be a 64-bit integer")
            return value
        if name == "float":
            if type(value) not in (int, float) or not math.isfinite(
                cast("float", value)
            ):
                raise EncodeError(f"{where} must be a finite number")
            return float(cast("float", value))
        if name == "string":
            if not isinstance(value, str):
                raise EncodeError(f"{where} must be a string")
            return str(value)
        if name == "bytes":
            if not isinstance(value, (bytes, bytearray, memoryview)):
                raise EncodeError(f"{where} must be bytes")
            out.append(bytes(value))
            return len(out) - 1
        if name == "json":
            _check_json(value, where)
            return value
        definition = self.schema.types[name]
        if isinstance(definition, TokenDef):
            if not isinstance(value, str) or not value:
                raise EncodeError(f"{where} must be a non-empty token")
            return value
        if isinstance(definition, EnumDef):
            if value not in definition.values:
                raise EncodeError(f"{where} is not a {name}")
            return value
        if isinstance(definition, StructDef):
            return self._encode_struct(definition, value, out, where)
        assert isinstance(definition, UnionDef)
        tag, variant = self._split(definition, value, where)
        struct = self.schema.struct(cast("str", definition.variant(tag)))
        return {definition.tag: tag, **self._encode_struct(struct, variant, out, where)}

    def _split(self, union: UnionDef, value: object, where: str) -> tuple[str, object]:
        if not isinstance(value, Mapping):
            raise EncodeError(f"{where} is no variant of {union.name}")
        mapping = cast("Mapping[str, object]", value)
        tag = mapping.get(union.tag)
        variant = {key: item for key, item in mapping.items() if key != union.tag}
        if not isinstance(tag, str) or union.variant(tag) is None:
            raise EncodeError(f"{where} is no variant of {union.name}")
        return tag, variant

    def _encode_struct(
        self, struct: StructDef, value: object, out: list[bytes], where: str
    ) -> dict[str, object]:
        if not isinstance(value, Mapping):
            raise EncodeError(f"{where} must be a {struct.name}")
        fields = cast("Mapping[str, object]", value)
        names = [item.name for item in struct.fields]
        if set(fields) != set(names):
            raise EncodeError(f"{where} needs exactly the fields {', '.join(names)}")
        return {
            item.name: self._encode(
                item.type, fields[item.name], out, f"{where}.{item.name}"
            )
            for item in struct.fields
        }

    def _decode(
        self, expression: TypeExpr, value: object, reader: _Reader, where: str
    ) -> object:
        if isinstance(expression, OptionOf):
            return (
                None
                if value is None
                else self._decode(expression.item, value, reader, where)
            )
        if isinstance(expression, ListOf):
            if not isinstance(value, list):
                raise _invalid(f"{where} must be a list")
            return tuple(
                self._decode(expression.item, item, reader, where)
                for item in cast("list[object]", value)
            )
        return self._decode_named(expression.name, value, reader, where)

    def _decode_named(
        self, name: str, value: object, reader: _Reader, where: str
    ) -> object:
        if name == "unit":
            if value is not None:
                raise _invalid(f"{where} must be null")
            return None
        if name == "bool":
            if type(value) is not bool:
                raise _invalid(f"{where} must be a boolean")
            return value
        if name == "int":
            if type(value) is not int or not MIN_INT <= value <= MAX_INT:
                raise _invalid(f"{where} must be a 64-bit integer")
            return value
        if name == "float":
            if type(value) not in (int, float):
                raise _invalid(f"{where} must be a number")
            return float(cast("float", value))
        if name == "string":
            if not isinstance(value, str):
                raise _invalid(f"{where} must be a string")
            return value
        if name == "bytes":
            return reader.take(value, where)
        if name == "json":
            return value
        definition = self.schema.types[name]
        if isinstance(definition, TokenDef):
            if not isinstance(value, str) or not value:
                raise _invalid(f"{where} must be a non-empty token")
            return value
        if isinstance(definition, EnumDef):
            if value not in definition.values:
                raise _invalid(f"{where} is not a {name}")
            return value
        if isinstance(definition, StructDef):
            return self._decode_struct(definition, value, reader, where, ())
        assert isinstance(definition, UnionDef)
        if not isinstance(value, dict):
            raise _invalid(f"{where} must be an object")
        tag = cast("dict[str, object]", value).get(definition.tag)
        struct_name = definition.variant(tag) if isinstance(tag, str) else None
        if struct_name is None:
            raise _invalid(f"{where} is no variant of {name}")
        variant = self._decode_struct(
            self.schema.struct(struct_name), value, reader, where, (definition.tag,)
        )
        return {definition.tag: tag, **variant}

    def _decode_struct(
        self,
        struct: StructDef,
        value: object,
        reader: _Reader,
        where: str,
        extra: tuple[str, ...],
    ) -> dict[str, object]:
        if not isinstance(value, dict):
            raise _invalid(f"{where} must be an object")
        given = cast("dict[str, object]", value)
        names = [item.name for item in struct.fields]
        if set(given) != {*names, *extra}:
            raise _invalid(f"{where} needs exactly the fields {', '.join(names)}")
        fields = {
            item.name: self._decode(
                item.type, given[item.name], reader, f"{where}.{item.name}"
            )
            for item in struct.fields
        }
        if struct.name == SNAPSHOT_DOCUMENT:
            problem = _snapshot_problem(
                cast("Sequence[Mapping[str, object]]", fields["entries"])
            )
            if problem is not None:
                raise _invalid(f"{where}: {problem}")
        return fields

    def _encode_fields(
        self,
        fields: Sequence[Field],
        values: Mapping[str, object],
        out: list[bytes],
        where: str,
    ) -> dict[str, object]:
        names = [item.name for item in fields]
        if set(values) != set(names):
            raise EncodeError(
                f"{where} needs exactly {', '.join(names) or 'no fields'}"
            )
        return {
            item.name: self._encode(
                item.type, values[item.name], out, f"{where}.{item.name}"
            )
            for item in fields
        }

    def _decode_fields(
        self, fields: Sequence[Field], value: object, reader: _Reader, where: str
    ) -> dict[str, object]:
        if not isinstance(value, dict):
            raise _invalid(f"{where} must be an object")
        given = cast("dict[str, object]", value)
        names = [item.name for item in fields]
        if set(given) != set(names):
            raise _invalid(f"{where} needs exactly {', '.join(names) or 'no fields'}")
        return {
            item.name: self._decode(
                item.type, given[item.name], reader, f"{where}.{item.name}"
            )
            for item in fields
        }

    def message(self, message: AdapterMessage) -> tuple[dict[str, object], list[bytes]]:
        out: list[bytes] = []
        handshake = self.schema.handshake
        if isinstance(message, Hello):
            body: dict[str, object] = {
                "type": "hello",
                **self._encode_fields(
                    handshake["hello"],
                    {
                        "protocol": {
                            "name": self.schema.name,
                            "major": message.major,
                            "minors": list(message.minors),
                        }
                    },
                    out,
                    "hello",
                ),
            }
        elif isinstance(message, Welcome):
            body = {
                "type": "welcome",
                **self._encode_fields(
                    handshake["welcome"],
                    {
                        "protocol": {
                            "name": self.schema.name,
                            "major": message.major,
                            "minor": message.minor,
                        },
                        "engine": {
                            "name": message.engine_name,
                            "version": message.engine_version,
                        },
                        "capabilities": list(
                            self._in_schema_order(message.capabilities)
                        ),
                    },
                    out,
                    "welcome",
                ),
            }
        elif isinstance(message, Refused):
            body = {
                "type": "refused",
                **self._encode_fields(
                    handshake["refused"],
                    {"error": {"code": message.code, "detail": message.detail}},
                    out,
                    "refused",
                ),
            }
        elif isinstance(message, Request):
            request = self.schema.requests.get(message.operation)
            if request is None:
                raise EncodeError(f"unknown operation {message.operation}")
            _check_id(message.request_id)
            if message.deadline_ms is not None:
                _check_id(message.deadline_ms)
            body = {
                "type": "request",
                "request_id": message.request_id,
                "operation": message.operation,
                "deadline_ms": message.deadline_ms,
                "arguments": self._encode_fields(
                    request.arguments, message.arguments, out, message.operation
                ),
            }
        elif isinstance(message, Cancel):
            _check_id(message.request_id)
            body = {"type": "cancel", "request_id": message.request_id}
        elif isinstance(message, Result):
            request = self.schema.requests.get(message.operation)
            if request is None:
                raise EncodeError(f"unknown operation {message.operation}")
            _check_id(message.request_id)
            if message.error is None:
                body = {
                    "type": "result",
                    "request_id": message.request_id,
                    "status": "succeeded",
                    "result": self._encode(
                        request.result,
                        message.value,
                        out,
                        f"{message.operation} result",
                    ),
                }
            else:
                body = {
                    "type": "result",
                    "request_id": message.request_id,
                    "status": "failed",
                    "error": self._encode(
                        Ref("AdapterError"), message.error, out, "error"
                    ),
                }
        elif isinstance(message, Event):
            event = self.schema.events.get(message.name)
            if event is None:
                raise EncodeError(f"unknown event {message.name}")
            body = {
                "type": "event",
                "event": message.name,
                "data": self._encode_fields(
                    event.fields, message.data, out, message.name
                ),
            }
        else:
            body = {
                "type": "violation",
                "reason": message.reason,
                "detail": message.detail,
            }
        return cast("dict[str, object]", _portable(body)), out

    def encode(self, message: AdapterMessage) -> bytes:
        body, attachments = self.message(message)
        return encode_message(body, attachments)

    def decode(
        self, raw: RawMessage, operations: Mapping[int, str] = MappingProxyType({})
    ) -> AdapterMessage:
        _check_domains(raw.message)
        reader = _Reader(raw.attachments)
        decoded = self._decode_message(raw.message, reader, operations)
        reader.finish()
        return decoded

    def _decode_message(
        self,
        message: Mapping[str, object],
        reader: _Reader,
        operations: Mapping[int, str],
    ) -> AdapterMessage:
        kind = message.get("type")
        body = {key: value for key, value in message.items() if key != "type"}
        if kind in ("hello", "welcome", "refused"):
            fields = self._decode_fields(
                self.schema.handshake[kind], body, reader, kind
            )
            return self._handshake(kind, fields)
        if kind == "request":
            _keys(
                body, ("request_id", "operation", "deadline_ms", "arguments"), "request"
            )
            request = (
                self.schema.requests.get(cast("str", body["operation"]))
                if isinstance(body["operation"], str)
                else None
            )
            if request is None:
                raise _invalid("the request names an unknown operation")
            return Request(
                _id(body["request_id"], "request_id"),
                request.name,
                None
                if body["deadline_ms"] is None
                else _id(body["deadline_ms"], "deadline_ms"),
                MappingProxyType(
                    self._decode_fields(
                        request.arguments, body["arguments"], reader, request.name
                    )
                ),
            )
        if kind == "cancel":
            _keys(body, ("request_id",), "cancel")
            return Cancel(_id(body["request_id"], "request_id"))
        if kind == "result":
            status = body.get("status")
            request_id = _id(body.get("request_id"), "request_id")
            operation = operations.get(request_id)
            if operation is None:
                raise _invalid(f"result for request {request_id}, which is not pending")
            if status == "succeeded":
                _keys(body, ("request_id", "status", "result"), "result")
                value = self._decode(
                    self.schema.requests[operation].result,
                    body["result"],
                    reader,
                    f"{operation} result",
                )
                return Result(request_id, operation, value)
            if status == "failed":
                _keys(body, ("request_id", "status", "error"), "result")
                error = self._decode(
                    Ref("AdapterError"), body["error"], reader, "error"
                )
                return Result(
                    request_id, operation, error=cast("Mapping[str, object]", error)
                )
            raise _invalid("result status must be succeeded or failed")
        if kind == "event":
            _keys(body, ("event", "data"), "event")
            event = (
                self.schema.events.get(cast("str", body["event"]))
                if isinstance(body["event"], str)
                else None
            )
            if event is None:
                raise _invalid("the event is unknown")
            return Event(
                event.name,
                MappingProxyType(
                    self._decode_fields(event.fields, body["data"], reader, event.name)
                ),
            )
        if kind == "violation":
            _keys(body, ("reason", "detail"), "violation")
            if not isinstance(body["reason"], str) or not isinstance(
                body["detail"], str
            ):
                raise _invalid("violation needs a reason and a detail")
            return Violation(body["reason"], body["detail"])
        raise _invalid("unknown message type")

    def _handshake(self, kind: str, fields: Mapping[str, object]) -> AdapterMessage:
        if kind == "refused":
            error = cast("Mapping[str, str]", fields["error"])
            return Refused(error["detail"], error["code"])
        protocol = cast("Mapping[str, object]", fields["protocol"])
        if protocol["name"] != self.schema.name:
            raise _invalid(
                f"the peer speaks {protocol['name']}, not {self.schema.name}"
            )
        if kind == "hello":
            return Hello(
                cast("tuple[int, ...]", protocol["minors"]),
                cast("int", protocol["major"]),
            )
        engine = cast("Mapping[str, str]", fields["engine"])
        capabilities = cast("tuple[str, ...]", fields["capabilities"])
        if "core" not in capabilities:
            raise _invalid("the adapter must declare core")
        return Welcome(
            cast("int", protocol["minor"]),
            engine["name"],
            engine["version"],
            self._in_schema_order(capabilities),
            cast("int", protocol["major"]),
        )

    def _in_schema_order(self, capabilities: Sequence[str]) -> tuple[str, ...]:
        known = self.schema.capabilities
        return (
            *(capability for capability in known if capability in capabilities),
            *(
                capability
                for capability in dict.fromkeys(capabilities)
                if capability not in known
            ),
        )


def _snapshot_problem(entries: Sequence[Mapping[str, object]]) -> str | None:
    open_parts: list[Mapping[str, object]] = []
    for entry in entries:
        depth = cast("int", entry["depth"])
        if not 0 <= depth <= len(open_parts):
            return "a snapshot entry skips a depth"
        del open_parts[depth:]
        parent = open_parts[-1] if open_parts else None
        if parent is not None and parent["kind"] == "frame" and not parent["loaded"]:
            return "a frame that did not load has children"
        open_parts.append(entry)
    return None


def expression_name(expression: TypeExpr) -> str:
    if isinstance(expression, Ref):
        return expression.name
    inner = expression_name(expression.item)
    return f"list of {inner}" if isinstance(expression, ListOf) else f"optional {inner}"


def _check_json(value: object, where: str) -> None:
    stack = [value]
    while stack:
        item = stack.pop()
        if item is None or type(item) in (bool, str, int):
            continue
        if type(item) is float:
            if not math.isfinite(item):
                raise EncodeError(f"{where} holds a non-finite number")
            continue
        if isinstance(item, (list, tuple)):
            stack.extend(cast("Sequence[object]", item))
            continue
        if isinstance(item, dict) and all(isinstance(key, str) for key in item):
            stack.extend(cast("dict[str, object]", item).values())
            continue
        raise EncodeError(f"{where} holds a value JSON cannot carry")


def _portable(value: object) -> object:
    if type(value) is str:
        return LONE_SURROGATE.sub("\ufffd", value)
    if type(value) is int and not MIN_INT <= value <= MAX_INT:
        raise EncodeError(f"{value} is beyond a 64-bit integer")
    if isinstance(value, (list, tuple)):
        return [_portable(item) for item in cast("Sequence[object]", value)]
    if isinstance(value, dict):
        return {
            cast("str", _portable(key)): _portable(item)
            for key, item in cast("dict[str, object]", value).items()
        }
    return value


def _check_domains(message: Mapping[str, object]) -> None:
    stack: list[object] = [message]
    while stack:
        item = stack.pop()
        if type(item) is str:
            if LONE_SURROGATE.search(item):
                raise _invalid("a string holds a lone surrogate")
        elif type(item) is int:
            if not MIN_INT <= item <= MAX_INT:
                raise _invalid("an integer is beyond 64 bits")
        elif isinstance(item, list):
            stack.extend(cast("list[object]", item))
        elif isinstance(item, dict):
            stack.extend(cast("dict[str, object]", item))
            stack.extend(cast("dict[str, object]", item).values())


def _check_id(value: int) -> None:
    if type(value) is not int or not 1 <= value <= MAX_INT:
        raise EncodeError("request ids and deadlines are positive 64-bit integers")


def _id(value: object, where: str) -> int:
    if type(value) is not int or not 1 <= value <= MAX_INT:
        raise _invalid(f"{where} must be a positive 64-bit integer")
    return value


def _keys(body: Mapping[str, object], names: tuple[str, ...], where: str) -> None:
    if set(body) != set(names):
        raise _invalid(f"{where} needs exactly {', '.join(names)}")
