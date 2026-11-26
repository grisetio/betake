from __future__ import annotations

import asyncio
import contextlib
import copy
import dataclasses
import json
from collections import deque
from collections.abc import Awaitable, Callable, Mapping, Sequence
from pathlib import Path
from typing import Final, cast

from betake import firefox_data, firefox_page, firefox_signals, page_scripts
from betake.adapter import PYTHON_BINDINGS, AdapterCodec
from betake.adapter.schema import Ref, TypeExpr
from betake.driver import (
    DriverBox,
    DriverPageLoad,
    ElementInspectionKind,
)
from betake.firefox_data import FirefoxPageData
from betake.firefox_page import FirefoxTarget
from betake.firefox_signals import FirefoxPageSignals
from betake.observation import ObservationLookupKind

FIXTURE_ROOT: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "firefox" / "page"
)
TAB_ID: Final = "tab-1"
PAGE_RUN: Final = "page_run"
SCRIPT_MODULES: Final = (firefox_page, firefox_signals, firefox_data, page_scripts)
BINDINGS: Final = {
    name: binding
    for name, binding in PYTHON_BINDINGS.items()
    if name != "ElementTarget"
}
CODEC: Final = AdapterCodec(bindings=BINDINGS)


def _scripts() -> dict[str, str]:
    named: dict[str, str] = {}
    for module in SCRIPT_MODULES:
        for name, value in vars(module).items():
            if (
                name.isupper()
                and isinstance(value, str)
                and name.endswith(("_SOURCE", "_SCRIPT"))
            ):
                named.setdefault(value, name)
    return named


SCRIPT_NAMES: Final[Mapping[str, str]] = _scripts()
SCRIPT_SOURCES: Final[Mapping[str, str]] = {
    name: source for source, name in SCRIPT_NAMES.items()
}


def target_token(target: FirefoxTarget) -> str:
    return json.dumps([target.frame, target.document, target.handle])


def token_target(token: str) -> FirefoxTarget:
    frame, document, handle = json.loads(token)
    if not (
        type(frame) is int and isinstance(document, str) and isinstance(handle, str)
    ):
        raise ValueError("the token names no Firefox element")
    return FirefoxTarget(frame, document, handle)


def _held(value: object) -> list[object] | None:
    if isinstance(value, (tuple, list)):
        return list(cast("Sequence[object]", value))
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return [getattr(value, field.name) for field in dataclasses.fields(value)]
    return None


def _rebuilt(value: object, held: list[object]) -> object:
    if isinstance(value, (tuple, list)):
        return tuple(held)
    assert dataclasses.is_dataclass(value) and not isinstance(value, type)
    names = [field.name for field in dataclasses.fields(value)]
    return dataclasses.replace(value, **dict(zip(names, held, strict=True)))


def with_tokens(value: object) -> object:
    done: dict[int, object] = {}
    pending: list[tuple[object, bool]] = [(value, False)]
    while pending:
        item, entered = pending.pop()
        if isinstance(item, FirefoxTarget):
            done[id(item)] = target_token(item)
            continue
        held = _held(item)
        if held is None:
            done[id(item)] = item
        elif entered:
            done[id(item)] = _rebuilt(item, [done[id(part)] for part in held])
        else:
            pending.append((item, True))
            pending.extend((part, False) for part in held)
    return done[id(value)]


def recorded_call(
    method: str, params: Mapping[str, object], reply: object
) -> dict[str, object]:
    if method != PAGE_RUN:
        return {"method": method, "params": dict(params), "reply": reply}
    return {
        "method": method,
        "tab": params["tab"],
        "frame": params["frame"],
        "script": SCRIPT_NAMES[cast("str", params["source"])],
        "receiver": params["receiver"],
        "arg": params["arg"],
        "reply": reply,
    }


def _key(call: Mapping[str, object]) -> str:
    return json.dumps(
        {name: value for name, value in call.items() if name != "reply"},
        sort_keys=True,
    )


class NoRecordedReply(BaseException):
    pass


type Respond = Callable[[Mapping[str, object]], object]


class ScriptedPage(FirefoxPageSignals, FirefoxPageData):
    def __init__(self, handle: object) -> None:
        self._tab_handle = handle

    def _handle(self, tab_id: str) -> str:
        return cast("str", self._tab_handle)

    def _requests_holding(self, tab_id: str) -> int:
        return 0

    async def _reveal(self, tab_id: str, target: FirefoxTarget) -> None:
        return None


class Replay(ScriptedPage):
    def __init__(self, calls: Sequence[Mapping[str, object]], handle: object) -> None:
        super().__init__(handle)
        self._replies: dict[str, deque[object]] = {}
        for call in calls:
            self._replies.setdefault(_key(call), deque()).append(call["reply"])

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        key = _key(recorded_call(method, params or {}, None))
        replies = self._replies.get(key)
        if not replies:
            raise NoRecordedReply(key)
        return copy.deepcopy(replies.popleft())

    def unused(self) -> list[str]:
        return [key for key, replies in self._replies.items() if replies]


class Answered(ScriptedPage):
    def __init__(self, respond: Respond, handle: object) -> None:
        super().__init__(handle)
        self._respond = respond
        self.calls: list[dict[str, object]] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        call = recorded_call(method, params or {}, None)
        del call["reply"]
        try:
            reply = self._respond(call)
        except (KeyError, IndexError):
            raise NoRecordedReply(_key(call)) from None
        self.calls.append(json.loads(json.dumps({**call, "reply": reply})))
        return copy.deepcopy(reply)


type Arguments = Mapping[str, object]
type Operation = Callable[[ScriptedPage, str, Arguments], Awaitable[object]]


def _one(arguments: Arguments, name: str) -> FirefoxTarget:
    return token_target(cast("str", arguments[name]))


def _optional(arguments: Arguments, name: str) -> FirefoxTarget | None:
    token = arguments[name]
    return None if token is None else token_target(cast("str", token))


def _many(arguments: Arguments, name: str) -> tuple[FirefoxTarget, ...]:
    return tuple(token_target(token) for token in cast("list[str]", arguments[name]))


def _box(value: object) -> DriverBox | None:
    if value is None:
        return None
    fields = cast("Mapping[str, float]", value)
    return DriverBox(fields["x"], fields["y"], fields["width"], fields["height"])


async def _capture(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.capture(tab_id, target=_optional(arguments, "target"))


async def _find(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.find(
        tab_id,
        ObservationLookupKind(arguments["kind"]),
        cast("str", arguments["query"]),
        name=cast("str | None", arguments["name"]),
        limit=cast("int | None", arguments["limit"]),
    )


async def _resolve_url(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.resolve_url(tab_id, target=_one(arguments, "target"))


async def _read_rendered_text(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.read_rendered_text(
        tab_id,
        target=_optional(arguments, "target"),
        controls=_many(arguments, "controls"),
        media=_many(arguments, "media"),
    )


async def _inspect_element(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.inspect_element(
        tab_id,
        target=_one(arguments, "target"),
        kind=ElementInspectionKind(arguments["kind"]),
        attribute_name=cast("str | None", arguments["attribute_name"]),
    )


async def _inertness(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.inertness(tab_id, dialogs=_many(arguments, "dialogs"))


async def _consent_handler_busy(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.consent_handler_busy(tab_id)


async def _behind_dialog(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.behind_dialog(
        tab_id, _one(arguments, "dialog"), _many(arguments, "targets")
    )


async def _same_elements(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.same_elements(
        tab_id, _many(arguments, "known"), _many(arguments, "found")
    )


async def _row_texts(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.row_texts(tab_id, _many(arguments, "targets"))


async def _geometry(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.geometry(
        tab_id, _many(arguments, "targets"), shown=cast("bool", arguments["shown"])
    )


async def _capture_view(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.capture_view(
        tab_id,
        target=_optional(arguments, "target"),
        marks=_many(arguments, "marks"),
        media=_many(arguments, "media"),
        region=_box(arguments["region"]),
    )


async def _capture_pixels(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    box = _box(arguments["box"])
    assert box is not None
    return await page.capture_pixels(tab_id, box)


async def _shown_document(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.shown_document(tab_id)


async def _shown_file(page: ScriptedPage, tab_id: str, arguments: Arguments) -> object:
    return await page.shown_file(tab_id)


async def _received_media(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.received_media(tab_id, cast("str", arguments["url"]))


async def _read_page_signals(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    load = cast("Mapping[str, object]", arguments["load"])
    return await page.read_page_signals(
        tab_id,
        DriverPageLoad(cast("str", load["url"]), cast("int | None", load["status"])),
    )


async def _read_current_page_signals(
    page: ScriptedPage, tab_id: str, arguments: Arguments
) -> object:
    return await page.read_current_page_signals(tab_id)


OPERATIONS: Final[Mapping[str, Operation]] = {
    "capture": _capture,
    "find": _find,
    "resolve_url": _resolve_url,
    "read_rendered_text": _read_rendered_text,
    "inspect_element": _inspect_element,
    "inertness": _inertness,
    "consent_handler_busy": _consent_handler_busy,
    "behind_dialog": _behind_dialog,
    "same_elements": _same_elements,
    "row_texts": _row_texts,
    "geometry": _geometry,
    "capture_view": _capture_view,
    "capture_pixels": _capture_pixels,
    "shown_document": _shown_document,
    "shown_file": _shown_file,
    "received_media": _received_media,
    "read_page_signals": _read_page_signals,
    "read_current_page_signals": _read_current_page_signals,
}


def encoded(expression: TypeExpr, value: object) -> dict[str, object]:
    attachments: list[bytes] = []
    wire = CODEC.encode_value(expression, with_tokens(value), attachments)
    return {"value": wire, "attachments_hex": [blob.hex() for blob in attachments]}


def encoded_error(error: BaseException) -> object:
    return CODEC.encode_value(Ref("AdapterError"), error, [])


async def _outcome(case: Mapping[str, object]) -> dict[str, object]:
    operation = cast("str", case["operation"])
    page = Replay(cast("list[Mapping[str, object]]", case["calls"]), case["tab"])
    try:
        value = await OPERATIONS[operation](
            page, TAB_ID, cast("Mapping[str, object]", case["arguments"])
        )
    except Exception as error:  # noqa: BLE001
        outcome: dict[str, object] = {"error": encoded_error(error)}
    else:
        outcome = {"result": encoded(CODEC.schema.requests[operation].result, value)}
    unused = page.unused()
    if unused:
        raise AssertionError(f"{case['name']}: replies never asked for: {unused}")
    return outcome


def outcome(case: Mapping[str, object]) -> dict[str, object]:
    return asyncio.run(_outcome(case))


def case_inputs(case: Mapping[str, object]) -> dict[str, object]:
    return {
        name: case[name] for name in ("name", "operation", "tab", "arguments", "calls")
    }


def with_outcome(case: Mapping[str, object]) -> dict[str, object]:
    inputs = case_inputs(case)
    return {**inputs, **outcome(inputs)}


def render_cases(cases: Sequence[Mapping[str, object]]) -> str:
    lines = ",\n".join(
        json.dumps(case, ensure_ascii=False, separators=(",", ":")) for case in cases
    )
    return '{"cases":[\n' + lines + "\n]}\n"


def render(content: object) -> str:
    return json.dumps(content, indent=1, ensure_ascii=False) + "\n"


async def _answered(
    name: str, operation: str, arguments: Arguments, respond: Respond, tab: object
) -> dict[str, object]:
    page = Answered(respond, tab)
    with contextlib.suppress(Exception):
        await OPERATIONS[operation](page, TAB_ID, arguments)
    return {
        "name": name,
        "operation": operation,
        "tab": tab,
        "arguments": dict(arguments),
        "calls": page.calls,
    }


def answered(
    name: str,
    operation: str,
    arguments: Arguments,
    respond: Respond,
    tab: object = "7",
) -> dict[str, object]:
    return with_outcome(
        asyncio.run(_answered(name, operation, arguments, respond, tab))
    )
