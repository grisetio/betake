from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from functools import cache
from importlib import resources
from types import MappingProxyType
from typing import Final, cast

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


def _check_references(schema: Schema) -> None:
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
    _check_references(schema)
    capability_enum = types.get("Capability")
    if (
        not isinstance(capability_enum, EnumDef)
        or capability_enum.values != capabilities
    ):
        raise SchemaError("the Capability enum must list the capabilities in order")
    return schema


def schema_text() -> str:
    return (resources.files("betake.adapter") / "schema.json").read_text(
        encoding="utf-8"
    )


@cache
def load_schema() -> Schema:
    return parse_schema(schema_text())
