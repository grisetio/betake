from __future__ import annotations

import asyncio
import dataclasses
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from enum import StrEnum
from types import MappingProxyType
from typing import Final, cast

from ..deadlines import DeadlineExpired
from ..diagnostics import DiagnosticStage, SanitizedCause
from ..downloads import DownloadedFile, DownloadFailure
from ..driver import (
    UNSET,
    BrowserMode,
    Crop,
    DownloadWait,
    DriverBox,
    DriverChildFrame,
    DriverClickable,
    DriverControlMark,
    DriverDialog,
    DriverElementAttributeInspection,
    DriverElementAttributeMissing,
    DriverElementTextInspection,
    DriverElementValueInspection,
    DriverEmbeddedScript,
    DriverFailureError,
    DriverFrame,
    DriverGeometry,
    DriverInertness,
    DriverJsonResponse,
    DriverMedia,
    DriverMediaBody,
    DriverMetaTag,
    DriverModalCover,
    DriverPageData,
    DriverPageLoad,
    DriverPageOpened,
    DriverPlacement,
    DriverPoint,
    DriverRenderedText,
    DriverScroll,
    DriverShownDocument,
    DriverShownFile,
    DriverTab,
    DriverTextChunk,
    DriverView,
    ElementInspectionKind,
    ElementWaitState,
    EmbeddedDataKind,
    EncodedCodec,
    EncodedMessage,
    EncodedProfile,
    FilledLogin,
    FocusedField,
    HistoryDirection,
    KeyPress,
    KeyStroke,
    LaunchConfiguration,
    LoadState,
    LoginRole,
    MediaKind,
    NavigationFailureReason,
    ObservationLookupKind,
    PanGesture,
    PanPhase,
    PastedText,
    PathPoint,
    PointerAim,
    PointerButton,
    PointerMove,
    PointerPath,
    PointerPress,
    PointerTap,
    ScrollDirection,
    ScrollStop,
    ShownDocumentState,
    TextEntry,
    UnsupportedCodecError,
    WheelTurn,
    WindowRoom,
    WindowSize,
    navigation_failure,
)
from ..launch_failures import LaunchCheckError, LaunchFailureCause
from ..machine_setup import MachineSetupError
from ..observation import (
    ObservationAdapterError,
    ObservationAdapterFailure,
    ObservationDocument,
    ObservationFrame,
    ObservationMatch,
    ObservationNode,
    ObservationPage,
)
from ..page_classifier import AbckState, PageSignals
from ..protocol.errors import BROWSER_UNAVAILABLE, IDENTITY_INCOMPATIBLE, ProtocolError
from ..shown_documents import ViewerShown
from ..uploads import UploadFile
from .schema import EnumDef, load_schema

BROWSER_UNAVAILABLE_DETAIL: Final = "the browser is unavailable; retry shortly"


@dataclass(frozen=True)
class ElementTarget:
    token: str


class AdapterUnexpectedError(Exception):
    def __init__(self, detail: str) -> None:
        super().__init__(detail)
        self.detail = detail


@dataclass(frozen=True)
class StructBinding:
    python_type: type
    to_fields: Callable[[object], Mapping[str, object]]
    from_fields: Callable[[Mapping[str, object]], object]


@dataclass(frozen=True)
class EnumBinding:
    python_type: type[StrEnum]


@dataclass(frozen=True)
class TokenBinding:
    to_token: Callable[[object], str]
    from_token: Callable[[str], object]


@dataclass(frozen=True)
class UnionBinding:
    split: Callable[[object], tuple[str, object]]
    join: Callable[[str, object], object]


type Binding = StructBinding | EnumBinding | TokenBinding | UnionBinding


def dataclass_binding(python_type: type) -> StructBinding:
    names = tuple(field.name for field in dataclasses.fields(python_type))

    def to_fields(value: object) -> Mapping[str, object]:
        if type(value) is not python_type:
            raise TypeError(
                f"expected {python_type.__name__}, got {type(value).__name__}"
            )
        return {name: getattr(value, name) for name in names}

    def from_fields(fields: Mapping[str, object]) -> object:
        return python_type(**fields)

    return StructBinding(python_type, to_fields, from_fields)


def _snapshot_entries(document: object) -> Mapping[str, object]:
    if not isinstance(document, ObservationDocument):
        raise TypeError("expected ObservationDocument")
    entries: list[dict[str, object]] = []
    stack: list[tuple[object, int]] = [(part, 0) for part in reversed(document.parts)]
    while stack:
        part, depth = stack.pop()
        if isinstance(part, ObservationFrame):
            entries.append(
                {
                    "kind": "frame",
                    "depth": depth,
                    "loaded": part.document is not None,
                    "target": part.target,
                    "url": part.url,
                }
            )
            children = () if part.document is None else part.document.parts
        elif isinstance(part, ObservationNode):
            entries.append(
                {
                    "kind": "node",
                    "depth": depth,
                    "role": part.role,
                    "name": part.name,
                    "states": part.states,
                    "target": part.target,
                    "interactive": part.interactive,
                }
            )
            children = part.children
        else:
            raise TypeError("a document part is neither a node nor a frame")
        stack.extend((child, depth + 1) for child in reversed(children))
    return {"entries": entries}


@dataclass
class _Built:
    entry: Mapping[str, object]
    children: list[_Built]
    value: ObservationNode | ObservationFrame | None = None


def _snapshot_document(fields: Mapping[str, object]) -> object:
    entries = cast("tuple[Mapping[str, object], ...]", fields["entries"])
    top: list[_Built] = []
    open_parts: list[_Built] = []
    built: list[_Built] = []
    for entry in entries:
        depth = cast("int", entry["depth"])
        if not 0 <= depth <= len(open_parts):
            raise ValueError("a snapshot entry skips a depth")
        del open_parts[depth:]
        parent = open_parts[-1] if open_parts else None
        if (
            parent is not None
            and parent.entry["kind"] == "frame"
            and not parent.entry["loaded"]
        ):
            raise ValueError("a frame that did not load has children")
        part = _Built(entry, [])
        (top if parent is None else parent.children).append(part)
        open_parts.append(part)
        built.append(part)
    for part in reversed(built):
        children = tuple(
            cast("ObservationNode | ObservationFrame", child.value)
            for child in part.children
        )
        entry = part.entry
        if entry["kind"] == "frame":
            part.value = ObservationFrame(
                ObservationDocument(children) if entry["loaded"] else None,
                entry["target"],
                cast("str | None", entry["url"]),
            )
        else:
            part.value = ObservationNode(
                cast("str", entry["role"]),
                cast("str | None", entry["name"]),
                cast("tuple[str, ...]", entry["states"]),
                entry["target"],
                cast("bool", entry["interactive"]),
                children,
            )
    return ObservationDocument(
        tuple(cast("ObservationNode | ObservationFrame", part.value) for part in top)
    )


def _element_token(value: object) -> str:
    if not isinstance(value, ElementTarget):
        raise TypeError(f"expected ElementTarget, got {type(value).__name__}")
    return value.token


def _split_crop(value: object) -> tuple[str, object]:
    if value is UNSET:
        return "keep", {}
    if value is None:
        return "clear", {}
    if isinstance(value, Crop):
        return "set", {"crop": value}
    raise TypeError("expected a Crop, None or UNSET")


def _join_crop(tag: str, fields: object) -> object:
    if tag == "keep":
        return UNSET
    if tag == "clear":
        return None
    return cast("Mapping[str, object]", fields)["crop"]


def _error_codes() -> frozenset[str]:
    codes = load_schema().types["ErrorCode"]
    assert isinstance(codes, EnumDef)
    return frozenset(codes.values)


def _split_error(error: object) -> tuple[str, object]:
    codes = _error_codes()
    if isinstance(error, asyncio.CancelledError):
        return "cancelled", {}
    if isinstance(error, DeadlineExpired):
        return "deadline_expired", {}
    if isinstance(error, UnsupportedCodecError):
        return "unsupported_codec", {}
    if isinstance(error, ViewerShown):
        return "viewer_shown", {}
    if isinstance(error, LaunchCheckError):
        return "launch_failed", {"cause": error.cause, "detail": error.detail}
    if isinstance(error, DriverFailureError):
        if error.code in codes:
            for reason in NavigationFailureReason:
                expected = navigation_failure(reason)
                if (error.stage, error.cause, error.code, error.detail) == (
                    expected.stage,
                    expected.cause,
                    expected.code,
                    expected.detail,
                ):
                    return "navigation_failed", {"reason": reason}
            return "driver_failure", {
                "stage": error.stage,
                "cause": error.cause,
                "code": error.code,
                "detail": error.detail,
            }
        return "unexpected", {"detail": error.code}
    if isinstance(error, ObservationAdapterError):
        return "observation_failed", {"failure": error.failure}
    if isinstance(error, AdapterUnexpectedError):
        return "unexpected", {"detail": error.detail}
    if isinstance(error, ProtocolError):
        if error.code == IDENTITY_INCOMPATIBLE and isinstance(
            error.__cause__, MachineSetupError
        ):
            return "machine_setup_failed", {"detail": error.detail}
        if error.code in codes:
            return "failed", {"code": error.code, "detail": error.detail}
        return "unexpected", {"detail": error.code}
    if isinstance(error, BaseException):
        return "unexpected", {"detail": type(error).__name__}
    raise TypeError("expected an exception")


def _join_error(tag: str, value: object) -> object:
    fields = cast("Mapping[str, object]", value)
    if tag == "failed":
        return ProtocolError(cast("str", fields["code"]), cast("str", fields["detail"]))
    if tag == "driver_failure":
        return DriverFailureError(
            cast("DiagnosticStage", fields["stage"]),
            cast("SanitizedCause", fields["cause"]),
            cast("str", fields["detail"]),
            cast("str", fields["code"]),
        )
    if tag == "navigation_failed":
        return navigation_failure(cast("NavigationFailureReason", fields["reason"]))
    if tag == "launch_failed":
        return LaunchCheckError(
            cast("LaunchFailureCause", fields["cause"]), cast("str", fields["detail"])
        )
    if tag == "machine_setup_failed":
        detail = cast("str", fields["detail"])
        failure = ProtocolError(IDENTITY_INCOMPATIBLE, detail)
        failure.__cause__ = MachineSetupError(detail)
        return failure
    if tag == "observation_failed":
        return ObservationAdapterError(
            cast("ObservationAdapterFailure", fields["failure"])
        )
    if tag == "unsupported_codec":
        return UnsupportedCodecError()
    if tag == "viewer_shown":
        return ViewerShown()
    if tag == "deadline_expired":
        return DeadlineExpired()
    if tag == "cancelled":
        return asyncio.CancelledError()
    detail = cast("str", fields["detail"])
    if detail == BROWSER_UNAVAILABLE:
        return ProtocolError(BROWSER_UNAVAILABLE, BROWSER_UNAVAILABLE_DETAIL)
    return AdapterUnexpectedError(detail)


DATACLASSES: Final[Mapping[str, type]] = MappingProxyType(
    {
        "LaunchConfiguration": LaunchConfiguration,
        "Tab": DriverTab,
        "PageOpened": DriverPageOpened,
        "PageLoad": DriverPageLoad,
        "Dialog": DriverDialog,
        "DownloadWait": DownloadWait,
        "DownloadedFile": DownloadedFile,
        "UploadFile": UploadFile,
        "Point": DriverPoint,
        "Box": DriverBox,
        "Crop": Crop,
        "WindowSize": WindowSize,
        "WindowRoom": WindowRoom,
        "Scroll": DriverScroll,
        "PageSnapshot": ObservationPage,
        "ElementMatch": ObservationMatch,
        "RenderedText": DriverRenderedText,
        "TextChunk": DriverTextChunk,
        "ControlMark": DriverControlMark,
        "ChildFrame": DriverChildFrame,
        "TextInspection": DriverElementTextInspection,
        "ValueInspection": DriverElementValueInspection,
        "AttributeInspection": DriverElementAttributeInspection,
        "AttributeMissing": DriverElementAttributeMissing,
        "ModalCover": DriverModalCover,
        "Inertness": DriverInertness,
        "Placement": DriverPlacement,
        "Geometry": DriverGeometry,
        "Clickable": DriverClickable,
        "View": DriverView,
        "JsonResponse": DriverJsonResponse,
        "EmbeddedScript": DriverEmbeddedScript,
        "MetaTag": DriverMetaTag,
        "PageData": DriverPageData,
        "MediaBody": DriverMediaBody,
        "Media": DriverMedia,
        "ShownDocument": DriverShownDocument,
        "ShownFile": DriverShownFile,
        "PageSignals": PageSignals,
        "PathPoint": PathPoint,
        "PointerMove": PointerMove,
        "PointerPath": PointerPath,
        "PointerPress": PointerPress,
        "PointerAim": PointerAim,
        "PointerTap": PointerTap,
        "WheelTurn": WheelTurn,
        "PanGesture": PanGesture,
        "KeyPress": KeyPress,
        "KeyStroke": KeyStroke,
        "TextEntry": TextEntry,
        "PastedText": PastedText,
        "FilledLogin": FilledLogin,
        "FocusedField": FocusedField,
        "Frame": DriverFrame,
        "EncodedMessage": EncodedMessage,
    }
)

ENUMS: Final[Mapping[str, type[StrEnum]]] = MappingProxyType(
    {
        "BrowserMode": BrowserMode,
        "DownloadFailure": DownloadFailure,
        "LoadState": LoadState,
        "HistoryDirection": HistoryDirection,
        "LookupKind": ObservationLookupKind,
        "ElementWaitState": ElementWaitState,
        "ElementInspectionKind": ElementInspectionKind,
        "ScrollDirection": ScrollDirection,
        "ScrollStop": ScrollStop,
        "EmbeddedDataKind": EmbeddedDataKind,
        "MediaKind": MediaKind,
        "ShownDocumentState": ShownDocumentState,
        "AbckState": AbckState,
        "PointerButton": PointerButton,
        "PanPhase": PanPhase,
        "LoginRole": LoginRole,
        "EncodedCodec": EncodedCodec,
        "EncodedProfile": EncodedProfile,
        "DiagnosticStage": DiagnosticStage,
        "SanitizedCause": SanitizedCause,
        "NavigationFailureReason": NavigationFailureReason,
        "LaunchFailureCause": LaunchFailureCause,
        "ObservationFailure": ObservationAdapterFailure,
    }
)

FLATTENED: Final[Mapping[str, type]] = MappingProxyType(
    {"SnapshotDocument": ObservationDocument}
)

PYTHON_BINDINGS: Final[Mapping[str, Binding]] = MappingProxyType(
    {
        **{
            name: dataclass_binding(python_type)
            for name, python_type in DATACLASSES.items()
        },
        **{name: EnumBinding(python_type) for name, python_type in ENUMS.items()},
        "SnapshotDocument": StructBinding(
            ObservationDocument, _snapshot_entries, _snapshot_document
        ),
        "ElementTarget": TokenBinding(_element_token, ElementTarget),
        "CropChange": UnionBinding(_split_crop, _join_crop),
        "AdapterError": UnionBinding(_split_error, _join_error),
    }
)
