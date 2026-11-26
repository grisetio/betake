from __future__ import annotations

import collections.abc
import contextlib
import dataclasses
import inspect
import types
import typing
import unittest
from collections.abc import Callable, Mapping
from typing import Final, cast

from betake import driver, page_classifier
from betake.adapter import PYTHON_BINDINGS, load_schema
from betake.adapter.bindings import DATACLASSES, ENUMS, FLATTENED
from betake.adapter.schema import (
    EnumDef,
    Field,
    ListOf,
    OptionOf,
    Ref,
    StructDef,
    TypeExpr,
    UnionDef,
)
from betake.observation import ObservationFrame, ObservationNode

SCHEMA = load_schema()
NARROWED: Final[Mapping[tuple[str, str], tuple[object, TypeExpr]]] = {
    ("run_page_script", "argument"): (object | None, Ref("json")),
    ("run_page_script", "return"): (object, Ref("json")),
    ("stream_control", "crop"): (
        driver.Crop | driver.Unset | None,
        Ref("CropChange"),
    ),
    ("stream_control", "return"): (Mapping[str, object], Ref("StreamApplied")),
    ("DriverDialog", "kind"): (str, Ref("DialogKind")),
    ("EncodedMessage", "header"): (Mapping[str, object], Ref("EncodedHeader")),
}
UNSERVED_REQUESTS: Final = frozenset({"sync"})
UNSERVED_EVENTS: Final = frozenset({"stream_ended", "machine_report"})
WIRE_ONLY_TYPES: Final = frozenset(
    {
        "ProtocolOffer",
        "ProtocolChoice",
        "EngineInfo",
        "RefusalError",
        "Capability",
        "DialogKind",
        "SnapshotNode",
        "SnapshotFrame",
        "Rectangle",
        "EncodedUnit",
        "EncodedStill",
        "Nothing",
        "CropSet",
        "StreamApplied",
        "StreamEndReason",
        "ErrorCode",
        "PlainFailure",
        "DriverFailure",
        "NavigationFailed",
        "LaunchFailed",
        "MachineSetupFailed",
        "MachineReport",
        "ObservationFailed",
        "Unexpected",
    }
)


def _namespace() -> dict[str, object]:
    namespace = dict(vars(driver))
    for name in (
        "DriverPageSnapshot",
        "DriverElementMatch",
        "DriverAccessibilityNode",
        "DriverSnapshotDocument",
        "DriverChildFrameSnapshot",
    ):
        namespace[name] = getattr(driver, name)
    namespace["PageSignals"] = page_classifier.PageSignals
    return namespace


NAMESPACE: Final = _namespace()
SCHEMA_NAMES: Final[Mapping[type, str]] = {
    **{python_type: name for name, python_type in DATACLASSES.items()},
    **{python_type: name for name, python_type in ENUMS.items()},
    **{python_type: name for name, python_type in FLATTENED.items()},
}


def translate(hint: object) -> TypeExpr:
    if isinstance(hint, typing.TypeAliasType):
        return translate(hint.__value__)
    if hint is None or hint is types.NoneType:
        return Ref("unit")
    primitive = {
        str: "string",
        bool: "bool",
        int: "int",
        float: "float",
        bytes: "bytes",
        object: "ElementTarget",
    }
    if isinstance(hint, type) and hint in primitive:
        return Ref(primitive[hint])
    origin = typing.get_origin(hint)
    arguments = typing.get_args(hint)
    if origin in (types.UnionType, typing.Union):
        present = tuple(
            argument for argument in arguments if argument is not types.NoneType
        )
        inner = translate(present[0]) if len(present) == 1 else union_of(present)
        return OptionOf(inner) if len(present) < len(arguments) else inner
    if origin in (tuple, collections.abc.Sequence) and (
        origin is not tuple or arguments[1:] == (Ellipsis,)
    ):
        return ListOf(translate(arguments[0]))
    if isinstance(hint, type) and hint in SCHEMA_NAMES:
        return Ref(SCHEMA_NAMES[hint])
    raise AssertionError(f"{hint!r} has no schema translation")


def union_of(members: tuple[object, ...]) -> TypeExpr:
    variants = {cast("Ref", translate(member)).name for member in members}
    for name, definition in SCHEMA.types.items():
        if (
            isinstance(definition, UnionDef)
            and {struct for _, struct in definition.variants} == variants
        ):
            return Ref(name)
    raise AssertionError(f"no schema union has the variants {sorted(variants)}")


def expect(owner: str, name: str, hint: object) -> TypeExpr:
    if (owner, name) not in NARROWED:
        return translate(hint)
    annotation, wire = NARROWED[owner, name]
    if hint != annotation:
        raise AssertionError(
            f"{owner}.{name} is {hint!r}, not the {annotation!r} NARROWED narrows"
        )
    return wire


def schema_type(value: object) -> TypeExpr:
    if isinstance(value, str):
        return Ref(value)
    entry = cast("Mapping[str, object]", value)
    if "list" in entry:
        return ListOf(schema_type(entry["list"]))
    return OptionOf(schema_type(entry["option"]))


def callable_arguments(hint: object) -> tuple[object, ...]:
    if isinstance(hint, typing.TypeAliasType):
        hint = hint.__value__
    return tuple(typing.get_args(hint)[0])


def fields_of(fields: tuple[Field, ...], names: list[str]) -> list[TypeExpr]:
    by_name = {field.name: field.type for field in fields}
    return [by_name[name] for name in names]


class SemanticDriverSeamTests(unittest.TestCase):
    def members(self) -> dict[str, Callable[..., object]]:
        return {
            name: member
            for name, member in vars(driver.SemanticDriver).items()
            if not name.startswith("_") and inspect.isfunction(member)
        }

    def test_every_driver_member_maps_onto_the_schema(self) -> None:
        members = self.members()

        self.assertEqual(set(members), set(SCHEMA.seam))
        for name, member in members.items():
            with self.subTest(member=name):
                self.check_member(name, member)

    def check_member(self, name: str, member: Callable[..., object]) -> None:
        seam = SCHEMA.seam[name]
        spec = seam.spec
        hints = typing.get_type_hints(member, globalns=NAMESPACE)
        parameters = [
            parameter
            for parameter in inspect.signature(member).parameters
            if parameter != "self"
        ]
        callbacks = cast(
            "Mapping[str, Mapping[str, object]]", spec.get("callbacks", {})
        )
        is_async = inspect.iscoroutinefunction(member)
        self.assertEqual(is_async, seam.shape == "call")
        for callback, binding in callbacks.items():
            event = SCHEMA.events[cast("str", binding["event"])]
            passed = cast("list[str]", binding["passes"])
            self.assertEqual(
                [
                    translate(argument)
                    for argument in callable_arguments(hints[callback])
                ],
                fields_of(event.fields, passed),
            )
        values = [parameter for parameter in parameters if parameter not in callbacks]
        request = SCHEMA.requests.get(
            cast("str", spec.get("request") or spec.get("begin") or spec.get("open"))
        )
        self.assertEqual(request is None, seam.shape in ("handler", "mirror"))
        if request is not None:
            self.assertEqual(values, [field.name for field in request.arguments])
            self.assertEqual(
                [expect(name, value, hints[value]) for value in values],
                [field.type for field in request.arguments],
            )
        if seam.shape == "call":
            assert request is not None
            self.assertEqual(expect(name, "return", hints["return"]), request.result)
        elif seam.shape == "context":
            assert request is not None
            self.assertIs(
                typing.get_origin(hints["return"]), contextlib.AbstractContextManager
            )
            self.assertTrue(
                request.ordered and SCHEMA.requests[cast("str", spec["end"])].ordered
            )
        elif seam.shape == "stream":
            assert request is not None
            self.assertIs(
                typing.get_origin(hints["return"]),
                contextlib.AbstractAsyncContextManager,
            )
            self.assertEqual(request.result, Ref("unit"))
        elif seam.shape == "handler":
            event = SCHEMA.events[cast("str", spec["event"])]
            self.assertEqual(
                [
                    translate(argument)
                    for argument in callable_arguments(hints["handler"])
                ],
                fields_of(event.fields, cast("list[str]", spec["passes"])),
            )
        else:
            declared = cast("list[list[object]]", spec["parameters"])
            self.assertEqual(
                values, [cast("str", parameter[0]) for parameter in declared]
            )
            self.assertEqual(
                [translate(hints[value]) for value in values],
                [schema_type(parameter[1]) for parameter in declared],
            )
            self.assertEqual(translate(hints["return"]), schema_type(spec["returns"]))

    def test_every_request_and_event_serves_a_driver_member(self) -> None:
        requests: set[str] = set()
        events: set[str] = set()
        for seam in SCHEMA.seam.values():
            spec = seam.spec
            requests.update(
                cast("str", spec[key])
                for key in ("request", "begin", "end", "open", "close")
                if key in spec
            )
            events.update(cast("list[str]", spec.get("events", [])))
            if "event" in spec:
                events.add(cast("str", spec["event"]))
            for callback in cast(
                "Mapping[str, Mapping[str, str]]", spec.get("callbacks", {})
            ).values():
                events.add(callback["event"])

        self.assertEqual(set(SCHEMA.requests) - requests, UNSERVED_REQUESTS)
        self.assertEqual(set(SCHEMA.events) - events, UNSERVED_EVENTS)

    def test_bound_python_types_match_their_schema_types(self) -> None:
        for name, definition in SCHEMA.types.items():
            with self.subTest(type=name):
                if name in WIRE_ONLY_TYPES:
                    self.assertNotIn(name, PYTHON_BINDINGS)
                    continue
                if isinstance(definition, UnionDef):
                    continue
                self.assertIn(name, PYTHON_BINDINGS)
                if isinstance(definition, EnumDef):
                    self.assertEqual(
                        tuple(member.value for member in ENUMS[name]), definition.values
                    )
                if isinstance(definition, StructDef) and name in DATACLASSES:
                    python_type = DATACLASSES[name]
                    hints = typing.get_type_hints(python_type)
                    names = [field.name for field in dataclasses.fields(python_type)]
                    self.assertEqual(names, [field.name for field in definition.fields])
                    self.assertEqual(
                        [
                            expect(python_type.__name__, field, hints[field])
                            for field in names
                        ],
                        [field.type for field in definition.fields],
                    )

    def test_flat_snapshot_entries_carry_the_tree_fields(self) -> None:
        for python_type, struct, replaced, added in (
            (ObservationNode, "SnapshotNode", "children", ("depth",)),
            (ObservationFrame, "SnapshotFrame", "document", ("depth", "loaded")),
        ):
            with self.subTest(type=struct):
                hints = typing.get_type_hints(python_type)
                kept = [
                    field.name
                    for field in dataclasses.fields(python_type)
                    if field.name != replaced
                ]
                definition = SCHEMA.struct(struct)
                self.assertEqual(
                    [field.name for field in definition.fields], [*added, *kept]
                )
                self.assertEqual(
                    [translate(hints[field]) for field in kept],
                    fields_of(definition.fields, kept),
                )
