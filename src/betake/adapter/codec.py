from __future__ import annotations

import math
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from types import MappingProxyType
from typing import Final, cast

from ..protocol.errors import ProtocolViolation
from .bindings import (
    PYTHON_BINDINGS,
    Binding,
    EnumBinding,
    StructBinding,
    TokenBinding,
    UnionBinding,
)
from .framing import RawMessage, encode_message
from .schema import (
    EnumDef,
    Field,
    ListOf,
    OptionOf,
    Ref,
    Schema,
    StructDef,
    TokenDef,
    TypeExpr,
    UnionDef,
    load_schema,
)

INVALID_MESSAGE: Final = "invalid_message"
MAX_INT: Final = 2**63 - 1
MIN_INT: Final = -(2**63)
LONE_SURROGATE: Final = re.compile("[\ud800-\udfff]")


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
    error: BaseException | None = field(default=None, compare=False)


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
    def __init__(
        self,
        schema: Schema | None = None,
        bindings: Mapping[str, Binding] = PYTHON_BINDINGS,
    ) -> None:
        self.schema = load_schema() if schema is None else schema
        self._bindings = bindings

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
        binding = self._bindings.get(name)
        if isinstance(definition, TokenDef):
            if isinstance(binding, TokenBinding):
                try:
                    value = binding.to_token(value)
                except (TypeError, ValueError) as error:
                    raise EncodeError(f"{where}: {error}") from None
            if not isinstance(value, str) or not value:
                raise EncodeError(f"{where} must be a non-empty token")
            return value
        if isinstance(definition, EnumDef):
            text = (
                value.value
                if isinstance(binding, EnumBinding)
                and isinstance(value, binding.python_type)
                else value
            )
            if text not in definition.values:
                raise EncodeError(f"{where} is not a {name}")
            return text
        if isinstance(definition, StructDef):
            return self._encode_struct(definition, value, out, where)
        assert isinstance(definition, UnionDef)
        tag, variant = self._split(definition, binding, value, where)
        struct = self.schema.struct(cast("str", definition.variant(tag)))
        return {definition.tag: tag, **self._encode_struct(struct, variant, out, where)}

    def _split(
        self, union: UnionDef, binding: Binding | None, value: object, where: str
    ) -> tuple[str, object]:
        if isinstance(binding, UnionBinding):
            try:
                tag, variant = binding.split(value)
            except TypeError as error:
                raise EncodeError(f"{where}: {error}") from None
        elif isinstance(value, Mapping):
            mapping = cast("Mapping[str, object]", value)
            tag = mapping.get(union.tag)
            variant = {key: item for key, item in mapping.items() if key != union.tag}
        else:
            tag = next(
                (
                    candidate
                    for candidate, struct in union.variants
                    if isinstance(bound := self._bindings.get(struct), StructBinding)
                    and type(value) is bound.python_type
                ),
                None,
            )
            variant = value
        if not isinstance(tag, str) or union.variant(tag) is None:
            raise EncodeError(f"{where} is no variant of {union.name}")
        return tag, variant

    def _encode_struct(
        self, struct: StructDef, value: object, out: list[bytes], where: str
    ) -> dict[str, object]:
        binding = self._bindings.get(struct.name)
        if isinstance(binding, StructBinding):
            try:
                fields = binding.to_fields(value)
            except TypeError as error:
                raise EncodeError(f"{where}: {error}") from None
        elif isinstance(value, Mapping):
            fields = cast("Mapping[str, object]", value)
        else:
            raise EncodeError(f"{where} must be a {struct.name}")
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
        binding = self._bindings.get(name)
        if isinstance(definition, TokenDef):
            if not isinstance(value, str) or not value:
                raise _invalid(f"{where} must be a non-empty token")
            if not isinstance(binding, TokenBinding):
                return value
            try:
                return binding.from_token(value)
            except (TypeError, ValueError) as error:
                raise _invalid(f"{where}: {error}") from None
        if isinstance(definition, EnumDef):
            if value not in definition.values:
                raise _invalid(f"{where} is not a {name}")
            text = cast("str", value)
            return (
                binding.python_type(text) if isinstance(binding, EnumBinding) else text
            )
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
        if isinstance(binding, UnionBinding):
            return binding.join(cast("str", tag), variant)
        if isinstance(variant, Mapping):
            return {definition.tag: tag, **cast("Mapping[str, object]", variant)}
        return variant

    def _decode_struct(
        self,
        struct: StructDef,
        value: object,
        reader: _Reader,
        where: str,
        extra: tuple[str, ...],
    ) -> object:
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
        binding = self._bindings.get(struct.name)
        if not isinstance(binding, StructBinding):
            return fields
        try:
            return binding.from_fields(fields)
        except (TypeError, ValueError) as error:
            raise _invalid(f"{where}: {error}") from None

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
                return Result(request_id, operation, error=cast("BaseException", error))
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
