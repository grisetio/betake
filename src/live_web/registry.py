from __future__ import annotations

import re
from collections.abc import Mapping
from dataclasses import dataclass
from enum import Enum
from typing import Final
from urllib.parse import urlsplit

_DURATION = re.compile(r"(?P<number>(?:\d+(?:\.\d*)?|\.\d+))(?P<unit>ms|s|m|h)")
_REF = re.compile(r"@e[1-9]\d*")
_IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]*")


class Audience(Enum):
    MODEL = "model"
    ADMINISTRATOR = "administrator"


class Authority(Enum):
    WORKSPACE = "workspace"
    ADMINISTRATOR = "administrator"


class CommandKind(Enum):
    OBSERVATION = "observation"
    ACTION = "action"


class InputLane(Enum):
    NOT_REQUIRED = "not_required"
    REQUIRED = "required"


class CoordinationTurn(Enum):
    NONE = "none"
    WORKSPACE = "workspace"
    TAB = "tab"


class Gate(Enum):
    BROWSER_RUNNING = "browser_running"
    HTTPS_URL = "https_url"


class ArgumentType(Enum):
    TEXT = "text"
    REF = "ref"
    URL = "url"
    HTTPS_URL = "https_url"
    IDENTIFIER = "identifier"
    POSITIVE_INTEGER = "positive_integer"
    DURATION = "duration"
    CHOICE = "choice"
    BOOLEAN = "boolean"


class OutputBound(Enum):
    NONE = "none"
    CONTENT = "content"
    LIST = "list"


class PlainResult(Enum):
    NONE = "none"
    CONTENT = "content"
    FIELD = "field"
    NAVIGATION = "navigation"
    MATCH_LIST = "match_list"
    LOG_LIST = "log_list"
    LOG_EXPORT = "log_export"
    STATUS = "status"
    CAPTURE_STATUS = "capture_status"
    TAB_LIST = "tab_list"
    WORKSPACE_CREDENTIAL = "workspace_credential"
    WORKSPACE_LIST = "workspace_list"
    DETECTION_REPORT = "detection_report"


class CommonOption(Enum):
    FULL = "full"
    TAB = "tab"
    TIMEOUT = "timeout"
    QUEUE_TIMEOUT = "queue_timeout"
    JSON = "json"
    DEBUG = "debug"


@dataclass(frozen=True)
class Argument:
    name: str
    kind: ArgumentType
    metavar: str | None = None
    flags: tuple[str, ...] = ()
    required: bool = True
    choices: tuple[str, ...] = ()
    default: object | None = None
    max_duration_ms: int | None = None

    @property
    def is_option(self) -> bool:
        return bool(self.flags)

    def usage(self) -> str:
        if self.is_option:
            flag = self.flags[0]
            if self.kind is ArgumentType.BOOLEAN:
                value = flag
            else:
                value = f"{flag} {self.metavar or self.name.upper()}"
            return value if self.required else f"[{value}]"
        value = self.metavar or self.name.upper()
        return value if self.required else f"[{value}]"

    def parse_cli_value(self, value: str) -> object:

        label = self.metavar or self.name.upper()
        if self.kind is ArgumentType.TEXT:
            return value
        if self.kind is ArgumentType.REF:
            if not _REF.fullmatch(value):
                raise ValueError(f"{label} must be a broker ref such as @e1")
            return value
        if self.kind in {ArgumentType.URL, ArgumentType.HTTPS_URL}:
            _validate_url(self, value)
            return value
        if self.kind is ArgumentType.IDENTIFIER:
            if not _IDENTIFIER.fullmatch(value):
                raise ValueError(f"{label} is not a valid identifier")
            return value
        if self.kind is ArgumentType.POSITIVE_INTEGER:
            try:
                number = int(value, 10)
            except ValueError as error:
                raise ValueError(f"{label} must be a positive integer") from error
            if number <= 0:
                raise ValueError(f"{label} must be a positive integer")
            return number
        if self.kind is ArgumentType.DURATION:
            match = _DURATION.fullmatch(value)
            if not match:
                raise ValueError(
                    f"{label} must be a positive duration with ms, s, m, or h units"
                )
            number = float(match.group("number"))
            multiplier = {"ms": 1, "s": 1_000, "m": 60_000, "h": 3_600_000}[
                match.group("unit")
            ]
            milliseconds = number * multiplier
            if milliseconds < 1 or not milliseconds.is_integer():
                raise ValueError(f"{label} must resolve to whole positive milliseconds")
            if self.max_duration_ms is not None and milliseconds > self.max_duration_ms:
                raise ValueError(
                    f"{label} must not exceed {self.max_duration_ms} milliseconds"
                )
            return int(milliseconds)
        if self.kind is ArgumentType.CHOICE:
            if value not in self.choices:
                raise ValueError(f"{label} must be one of: {', '.join(self.choices)}")
            return value
        raise ValueError(f"unsupported argument type: {self.kind.value}")

    def validate_wire_value(self, value: object) -> None:

        label = self.name
        if self.kind is ArgumentType.TEXT:
            valid = isinstance(value, str)
        elif self.kind is ArgumentType.REF:
            valid = isinstance(value, str) and _REF.fullmatch(value) is not None
        elif self.kind in {ArgumentType.URL, ArgumentType.HTTPS_URL}:
            if not isinstance(value, str):
                valid = False
            else:
                try:
                    _validate_url(self, value)
                except ValueError:
                    valid = False
                else:
                    valid = True
        elif self.kind is ArgumentType.IDENTIFIER:
            valid = isinstance(value, str) and _IDENTIFIER.fullmatch(value) is not None
        elif self.kind in {ArgumentType.POSITIVE_INTEGER, ArgumentType.DURATION}:
            valid = not isinstance(value, bool) and isinstance(value, int) and value > 0
            if self.kind is ArgumentType.DURATION and self.max_duration_ms is not None:
                valid = (
                    valid and isinstance(value, int) and value <= self.max_duration_ms
                )
        elif self.kind is ArgumentType.CHOICE:
            valid = isinstance(value, str) and value in self.choices
        elif self.kind is ArgumentType.BOOLEAN:
            valid = isinstance(value, bool)
        else:
            valid = False
        if not valid:
            raise ValueError(f"{label} has an invalid {self.kind.value} value")


def _validate_url(argument: Argument, value: str) -> None:
    allowed = (
        {"https"} if argument.kind is ArgumentType.HTTPS_URL else {"http", "https"}
    )
    schemes = "HTTPS" if argument.kind is ArgumentType.HTTPS_URL else "HTTP or HTTPS"
    label = argument.metavar or argument.name.upper()
    try:
        parsed = urlsplit(value)
        hostname = parsed.hostname
        _port = parsed.port
    except ValueError as error:
        raise ValueError(f"{label} must be an absolute {schemes} URL") from error
    if (
        parsed.scheme.lower() not in allowed
        or not parsed.netloc
        or hostname is None
        or any(character.isspace() for character in value)
    ):
        raise ValueError(f"{label} must be an absolute {schemes} URL")


COMMON_ARGUMENTS: Final[dict[CommonOption, Argument]] = {
    CommonOption.TAB: Argument(
        "tab_id", ArgumentType.IDENTIFIER, "TAB_ID", flags=("--tab",), required=False
    ),
    CommonOption.TIMEOUT: Argument(
        "timeout_ms",
        ArgumentType.DURATION,
        "DURATION",
        flags=("--timeout",),
        required=False,
    ),
    CommonOption.QUEUE_TIMEOUT: Argument(
        "queue_timeout_ms",
        ArgumentType.DURATION,
        "DURATION",
        flags=("--queue-timeout",),
        required=False,
        default=120_000,
    ),
    CommonOption.JSON: Argument(
        "json", ArgumentType.BOOLEAN, flags=("--json",), required=False, default=False
    ),
    CommonOption.DEBUG: Argument(
        "debug", ArgumentType.BOOLEAN, flags=("--debug",), required=False, default=False
    ),
    CommonOption.FULL: Argument(
        "full", ArgumentType.BOOLEAN, flags=("--full",), required=False, default=False
    ),
}


@dataclass(frozen=True)
class Command:
    path: tuple[str, ...]
    operation: str
    summary: str
    audience: Audience
    authority: Authority
    kind: CommandKind
    input_lane: InputLane
    coordination_turn: CoordinationTurn
    gates: frozenset[Gate]
    arguments: tuple[Argument, ...] = ()
    declared_common_options: frozenset[CommonOption] = frozenset()
    output_bound: OutputBound = OutputBound.NONE
    output_bound_field: str | None = None
    plain_result: PlainResult = PlainResult.NONE
    plain_result_field: str | None = None
    timeout_default_ms: int | None = None
    recovery_tags: frozenset[str] = frozenset()
    targets_existing_tab: bool = False
    mutually_exclusive_arguments: tuple[frozenset[str], ...] = ()

    def __post_init__(self) -> None:
        if (self.output_bound is OutputBound.NONE) != (self.output_bound_field is None):
            raise ValueError("output bounds require exactly one declared result field")
        coordination_argument = {
            CoordinationTurn.NONE: None,
            CoordinationTurn.WORKSPACE: "workspace_id",
            CoordinationTurn.TAB: "tab_id",
        }[self.coordination_turn]
        if coordination_argument is not None and not any(
            argument.name == coordination_argument for argument in self.arguments
        ):
            raise ValueError(
                f"{self.coordination_turn.value} coordination requires "
                f"a {coordination_argument} argument"
            )
        if (
            self.authority is not Authority.ADMINISTRATOR
            and self.coordination_turn is not CoordinationTurn.NONE
        ):
            raise ValueError("only administrator commands use coordination turns")
        if self.targets_existing_tab and not (
            self.authority is Authority.WORKSPACE and self.kind is CommandKind.ACTION
        ):
            raise ValueError("only workspace actions target existing tabs")

    @property
    def accepted_common_options(self) -> frozenset[CommonOption]:
        if self.output_bound is OutputBound.NONE:
            return self.declared_common_options
        return self.declared_common_options | {CommonOption.FULL}

    @property
    def syntax(self) -> str:
        arguments = list(self.arguments)
        if CommonOption.FULL in self.accepted_common_options:
            arguments.append(COMMON_ARGUMENTS[CommonOption.FULL])
        suffix = " ".join(argument.usage() for argument in arguments)
        command = "live-web " + " ".join(self.path)
        return f"{command} {suffix}" if suffix else command

    def _syntax_with_common_options(self, options: frozenset[CommonOption]) -> str:
        common = " ".join(
            COMMON_ARGUMENTS[option].usage()
            for option in CommonOption
            if option in options and option is not CommonOption.FULL
        )
        return f"{self.syntax} {common}" if common else self.syntax

    def accepted_syntax(self) -> str:
        return self._syntax_with_common_options(self.accepted_common_options)

    def _semantic_arguments(self) -> tuple[Argument, ...]:
        return self.arguments + tuple(
            COMMON_ARGUMENTS[option]
            for option in self.accepted_common_options
            if option not in {CommonOption.JSON, CommonOption.DEBUG}
        )

    def arguments_with_defaults(
        self, values: Mapping[str, object]
    ) -> dict[str, object]:

        defaulted = dict(values)
        for argument in self._semantic_arguments():
            if argument.default is not None:
                defaulted.setdefault(argument.name, argument.default)
        if self.timeout_default_ms is not None:
            defaulted.setdefault("timeout_ms", self.timeout_default_ms)
        for group in self.mutually_exclusive_arguments:
            if any(defaulted.get(name) is True for name in group):
                for name in group:
                    if name not in values:
                        defaulted.pop(name, None)
        return defaulted

    def validate_wire_arguments(self, values: Mapping[str, object]) -> None:

        declared = self._semantic_arguments()
        by_name = {argument.name: argument for argument in declared}
        unknown = set(values) - set(by_name)
        if unknown:
            raise ValueError(f"unknown arguments: {', '.join(sorted(unknown))}")
        missing = [
            argument.name
            for argument in declared
            if argument.required and argument.name not in values
        ]
        if missing:
            raise ValueError(f"missing required arguments: {', '.join(missing)}")
        for name, value in values.items():
            by_name[name].validate_wire_value(value)
        for group in self.mutually_exclusive_arguments:
            supplied = {
                name for name in group if name in values and (values[name] is not False)
            }
            if len(supplied) > 1:
                raise ValueError(
                    "arguments are mutually exclusive: " + ", ".join(sorted(supplied))
                )
        if (
            self.operation == "page.find_role"
            and values.get("with_url") is True
            and values.get("role") != "link"
        ):
            raise ValueError("--with-url requires ROLE to be link")


REF = lambda required=True: Argument("ref", ArgumentType.REF, "@REF", required=required)
TEXT = lambda name, metavar=None, required=True: Argument(
    name, ArgumentType.TEXT, metavar or name.upper(), required=required
)
ID = lambda name, metavar: Argument(name, ArgumentType.IDENTIFIER, metavar)
URL = lambda required=True: Argument("url", ArgumentType.URL, "URL", required=required)
FLAG = lambda name, flag: Argument(
    name, ArgumentType.BOOLEAN, flags=(flag,), required=False, default=False
)
OPTION = lambda name, flag, kind, metavar, **kwargs: Argument(
    name, kind, metavar, flags=(flag,), **kwargs
)

_FIND_LIMIT: Final = OPTION(
    "limit",
    "--limit",
    ArgumentType.POSITIVE_INTEGER,
    "N",
    required=False,
    default=100,
)
_FIND_MUTUALLY_EXCLUSIVE: Final = (frozenset({"limit", "full"}),)


def _semantic_find_arguments(
    *arguments: Argument, suffix: tuple[Argument, ...] = ()
) -> tuple[Argument, ...]:
    return (*arguments, _FIND_LIMIT, *suffix)


CHOICE = lambda name, metavar, choices: Argument(
    name, ArgumentType.CHOICE, metavar, choices=choices
)

ALL_WORKSPACE_OPTIONS = frozenset(
    {
        CommonOption.TAB,
        CommonOption.TIMEOUT,
        CommonOption.QUEUE_TIMEOUT,
        CommonOption.JSON,
        CommonOption.DEBUG,
    }
)
NO_TAB_OPTIONS = frozenset(
    {
        CommonOption.TIMEOUT,
        CommonOption.QUEUE_TIMEOUT,
        CommonOption.JSON,
        CommonOption.DEBUG,
    }
)
STATUS_OPTIONS = frozenset(
    {CommonOption.QUEUE_TIMEOUT, CommonOption.JSON, CommonOption.DEBUG}
)
LOG_LIST_OPTIONS = frozenset(
    {CommonOption.FULL, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON}
)
LOG_EXPORT_OPTIONS = frozenset({CommonOption.FULL, CommonOption.QUEUE_TIMEOUT})
LOG_ARGUMENTS = (
    FLAG("failed", "--failed"),
    OPTION("since_ms", "--since", ArgumentType.DURATION, "DURATION", required=False),
    OPTION(
        "operation", "--operation", ArgumentType.IDENTIFIER, "OPERATION", required=False
    ),
    OPTION(
        "before_sequence",
        "--before",
        ArgumentType.POSITIVE_INTEGER,
        "SEQUENCE",
        required=False,
    ),
)
ADMIN_LOG_ARGUMENTS = (
    OPTION(
        "workspace_id",
        "--workspace",
        ArgumentType.IDENTIFIER,
        "WORKSPACE_ID",
        required=False,
    ),
    *LOG_ARGUMENTS,
)
ADMIN_SERVICE_OPTIONS = frozenset(
    {CommonOption.TIMEOUT, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON}
)
ADMIN_OPTIONS = ADMIN_SERVICE_OPTIONS | {CommonOption.DEBUG}
ADMIN_LOG_LIST_OPTIONS = LOG_LIST_OPTIONS
ADMIN_LOG_EXPORT_OPTIONS = LOG_EXPORT_OPTIONS
BROWSER_GATES = frozenset({Gate.BROWSER_RUNNING})


def _workspace(
    path: tuple[str, ...],
    operation: str,
    summary: str,
    kind: CommandKind,
    *,
    arguments: tuple[Argument, ...] = (),
    declared_common_options: frozenset[CommonOption] = ALL_WORKSPACE_OPTIONS,
    input_lane: InputLane = InputLane.NOT_REQUIRED,
    output_bound: OutputBound = OutputBound.NONE,
    output_bound_field: str | None = None,
    plain_result: PlainResult = PlainResult.NONE,
    plain_result_field: str | None = None,
    timeout_default_ms: int | None = None,
    recovery_tags: frozenset[str] = frozenset(),
    gates: frozenset[Gate] = frozenset({Gate.BROWSER_RUNNING}),
    targets_existing_tab: bool | None = None,
    mutually_exclusive_arguments: tuple[frozenset[str], ...] = (),
) -> Command:
    return Command(
        path=path,
        operation=operation,
        summary=summary,
        audience=Audience.MODEL,
        authority=Authority.WORKSPACE,
        kind=kind,
        input_lane=input_lane,
        coordination_turn=CoordinationTurn.NONE,
        gates=gates,
        arguments=arguments,
        declared_common_options=declared_common_options,
        output_bound=output_bound,
        output_bound_field=output_bound_field,
        plain_result=(
            PlainResult.FIELD
            if plain_result_field is not None and plain_result is PlainResult.NONE
            else plain_result
        ),
        plain_result_field=plain_result_field,
        timeout_default_ms=timeout_default_ms,
        recovery_tags=recovery_tags,
        targets_existing_tab=(
            kind is CommandKind.ACTION
            if targets_existing_tab is None
            else targets_existing_tab
        ),
        mutually_exclusive_arguments=mutually_exclusive_arguments,
    )


def _admin(
    path: tuple[str, ...],
    operation: str,
    summary: str,
    kind: CommandKind,
    *,
    coordination_turn: CoordinationTurn,
    arguments: tuple[Argument, ...] = (),
    declared_common_options: frozenset[CommonOption] = ADMIN_OPTIONS,
    gates: frozenset[Gate] = frozenset(),
    output_bound: OutputBound = OutputBound.NONE,
    output_bound_field: str | None = None,
    plain_result: PlainResult = PlainResult.NONE,
    plain_result_field: str | None = None,
    timeout_default_ms: int | None = None,
) -> Command:
    return Command(
        path=path,
        operation=operation,
        summary=summary,
        audience=Audience.ADMINISTRATOR,
        authority=Authority.ADMINISTRATOR,
        kind=kind,
        input_lane=InputLane.NOT_REQUIRED,
        coordination_turn=coordination_turn,
        gates=gates,
        arguments=arguments,
        declared_common_options=declared_common_options,
        output_bound=output_bound,
        output_bound_field=output_bound_field,
        plain_result=plain_result,
        plain_result_field=plain_result_field,
        timeout_default_ms=(
            timeout_default_ms
            if timeout_default_ms is not None
            else 10_000
            if kind is CommandKind.ACTION
            else None
        ),
    )


OBS = CommandKind.OBSERVATION
ACT = CommandKind.ACTION
INPUT = InputLane.REQUIRED

REGISTRY: Final[tuple[Command, ...]] = (
    _workspace(
        ("open",),
        "page.open",
        "Open an HTTP or HTTPS URL.",
        ACT,
        arguments=(URL(),),
        plain_result=PlainResult.NAVIGATION,
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("back",),
        "page.back",
        "Go back in the current tab.",
        ACT,
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("forward",),
        "page.forward",
        "Go forward in the current tab.",
        ACT,
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("reload",),
        "page.reload",
        "Reload the current tab.",
        ACT,
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("read",),
        "page.read",
        "Read rendered text from the page or an observed element.",
        OBS,
        arguments=(REF(False),),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
    ),
    _workspace(
        ("snapshot",),
        "page.snapshot",
        "Take an accessibility snapshot of the page or an observed element.",
        OBS,
        arguments=(FLAG("interactive", "-i"), REF(False)),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
        recovery_tags=frozenset({"fresh_snapshot", "interactive_snapshot"}),
    ),
    _workspace(
        ("find", "role"),
        "page.find_role",
        "Find elements by accessibility role.",
        OBS,
        arguments=_semantic_find_arguments(
            TEXT("role", "ROLE"),
            OPTION("name", "--name", ArgumentType.TEXT, "NAME", required=False),
            suffix=(FLAG("with_url", "--with-url"),),
        ),
        output_bound=OutputBound.LIST,
        output_bound_field="matches",
        plain_result=PlainResult.MATCH_LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
        mutually_exclusive_arguments=_FIND_MUTUALLY_EXCLUSIVE,
    ),
    _workspace(
        ("find", "label"),
        "page.find_label",
        "Find elements by label.",
        OBS,
        arguments=_semantic_find_arguments(TEXT("label", "LABEL")),
        output_bound=OutputBound.LIST,
        output_bound_field="matches",
        plain_result=PlainResult.MATCH_LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
        mutually_exclusive_arguments=_FIND_MUTUALLY_EXCLUSIVE,
    ),
    _workspace(
        ("find", "text"),
        "page.find_text",
        "Find elements by literal text.",
        OBS,
        arguments=_semantic_find_arguments(TEXT("text", "TEXT")),
        output_bound=OutputBound.LIST,
        output_bound_field="matches",
        plain_result=PlainResult.MATCH_LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
        mutually_exclusive_arguments=_FIND_MUTUALLY_EXCLUSIVE,
    ),
    _workspace(
        ("click",),
        "page.click",
        "Click an observed element.",
        ACT,
        arguments=(REF(),),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("hover",),
        "page.hover",
        "Hover over an observed element.",
        ACT,
        arguments=(REF(),),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("check",),
        "page.check",
        "Check an observed control.",
        ACT,
        arguments=(REF(),),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("uncheck",),
        "page.uncheck",
        "Uncheck an observed control.",
        ACT,
        arguments=(REF(),),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("fill",),
        "page.fill",
        "Replace an observed control's value.",
        ACT,
        arguments=(REF(), TEXT("text", "TEXT")),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("type",),
        "page.type",
        "Append text to an observed control.",
        ACT,
        arguments=(REF(), TEXT("text", "TEXT")),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("press",),
        "page.press",
        "Press a key on an observed element.",
        ACT,
        arguments=(REF(), TEXT("key", "KEY")),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("select",),
        "page.select",
        "Select a value in an observed control.",
        ACT,
        arguments=(REF(), TEXT("value", "VALUE")),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("scroll",),
        "page.scroll",
        "Scroll the page or an observed element.",
        ACT,
        arguments=(
            REF(False),
            CHOICE("direction", "DIRECTION", ("up", "down", "left", "right")),
            Argument("pixels", ArgumentType.POSITIVE_INTEGER, "PIXELS"),
        ),
        input_lane=INPUT,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("wait",),
        "page.wait_ref",
        "Wait for an observed element.",
        OBS,
        arguments=(
            REF(),
            OPTION(
                "state",
                "--state",
                ArgumentType.CHOICE,
                "visible|hidden",
                required=False,
                choices=("visible", "hidden"),
                default="visible",
            ),
        ),
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("wait",),
        "page.wait_url",
        "Wait for a URL glob.",
        OBS,
        arguments=(
            OPTION("url_glob", "--url", ArgumentType.TEXT, "GLOB", required=True),
        ),
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("wait",),
        "page.wait_text",
        "Wait for literal text.",
        OBS,
        arguments=(OPTION("text", "--text", ArgumentType.TEXT, "TEXT", required=True),),
        timeout_default_ms=30_000,
    ),
    _workspace(
        ("get", "url"),
        "page.get_url",
        "Get the current URL.",
        OBS,
        plain_result_field="url",
        recovery_tags=frozenset({"confirm_url"}),
    ),
    _workspace(
        ("get", "title"),
        "page.get_title",
        "Get the current title.",
        OBS,
        plain_result_field="title",
    ),
    _workspace(
        ("get", "text"),
        "page.get_text",
        "Get rendered text from an observed element.",
        OBS,
        arguments=(REF(),),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
    ),
    _workspace(
        ("get", "value"),
        "page.get_value",
        "Get the current value of an observed element.",
        OBS,
        arguments=(REF(),),
        plain_result_field="value",
    ),
    _workspace(
        ("get", "attribute"),
        "page.get_attribute",
        "Get a named attribute from an observed element.",
        OBS,
        arguments=(REF(), TEXT("name", "NAME")),
        plain_result_field="value",
    ),
    _workspace(
        ("tab", "list"),
        "tab.list",
        "List up to eight owned tabs and show the current tab.",
        OBS,
        declared_common_options=NO_TAB_OPTIONS,
        output_bound=OutputBound.LIST,
        output_bound_field="tabs",
        plain_result=PlainResult.TAB_LIST,
    ),
    _workspace(
        ("tab", "new"),
        "tab.new",
        "Create and select an owned tab; each workspace can own eight.",
        ACT,
        arguments=(URL(False),),
        declared_common_options=NO_TAB_OPTIONS,
        plain_result_field="tab_id",
        timeout_default_ms=10_000,
        targets_existing_tab=False,
    ),
    _workspace(
        ("tab", "select"),
        "tab.select",
        "Select the workspace's current tab.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        plain_result_field="tab_id",
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("tab", "close"),
        "tab.close",
        "Close an owned tab; closing the last creates a blank current tab.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("logs",),
        "logs.list",
        "List sanitized operational records newest first.",
        OBS,
        arguments=LOG_ARGUMENTS,
        declared_common_options=LOG_LIST_OPTIONS,
        plain_result=PlainResult.LOG_LIST,
        gates=frozenset(),
    ),
    _workspace(
        ("logs", "export"),
        "logs.export",
        "Export sanitized operational records as JSON Lines.",
        OBS,
        arguments=LOG_ARGUMENTS,
        declared_common_options=LOG_EXPORT_OPTIONS,
        plain_result=PlainResult.LOG_EXPORT,
        plain_result_field="content",
        gates=frozenset(),
    ),
    _workspace(
        ("request", "status"),
        "request.status",
        "Get one request's terminal state.",
        OBS,
        arguments=(ID("request_id", "REQUEST_ID"),),
        declared_common_options=STATUS_OPTIONS,
        recovery_tags=frozenset({"request_status"}),
        gates=frozenset(),
    ),
    _admin(
        ("admin", "setup"),
        "admin.setup",
        "Set up or resume this installation.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        declared_common_options=ADMIN_SERVICE_OPTIONS,
    ),
    _admin(
        ("admin", "status"),
        "admin.status",
        "Show broker and browser status.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        plain_result=PlainResult.STATUS,
    ),
    _admin(
        ("admin", "logs"),
        "admin.logs.list",
        "List sanitized operational records newest first.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        arguments=ADMIN_LOG_ARGUMENTS,
        declared_common_options=ADMIN_LOG_LIST_OPTIONS,
        plain_result=PlainResult.LOG_LIST,
    ),
    _admin(
        ("admin", "logs", "export"),
        "admin.logs.export",
        "Export sanitized operational records as JSON Lines.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        arguments=ADMIN_LOG_ARGUMENTS,
        declared_common_options=ADMIN_LOG_EXPORT_OPTIONS,
        plain_result=PlainResult.LOG_EXPORT,
        plain_result_field="content",
    ),
    _admin(
        ("admin", "detection", "report"),
        "admin.detection.report",
        "Report page load challenge and block rates per site.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        arguments=(
            OPTION(
                "since_ms",
                "--since",
                ArgumentType.DURATION,
                "DURATION",
                required=False,
                default=7 * 86_400_000,
                max_duration_ms=3_660 * 86_400_000,
            ),
            FLAG("by_launch", "--by-launch"),
        ),
        declared_common_options=ADMIN_SERVICE_OPTIONS,
        output_bound=OutputBound.LIST,
        output_bound_field="rows",
        plain_result=PlainResult.DETECTION_REPORT,
    ),
    _admin(
        ("admin", "diagnostics", "capture", "start"),
        "admin.diagnostics.capture.start",
        "Start a one-failure capture for at most one hour. Artifacts may contain authenticated page data.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        arguments=(
            OPTION("operation", "--operation", ArgumentType.IDENTIFIER, "OPERATION"),
            OPTION(
                "duration_ms",
                "--duration",
                ArgumentType.DURATION,
                "DURATION",
                max_duration_ms=3_600_000,
            ),
            Argument(
                "next_failure",
                ArgumentType.BOOLEAN,
                flags=("--next-failure",),
                required=True,
            ),
        ),
        plain_result=PlainResult.FIELD,
        plain_result_field="warning",
    ),
    _admin(
        ("admin", "diagnostics", "capture", "status"),
        "admin.diagnostics.capture.status",
        "Show whether a diagnostics capture is active.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        plain_result=PlainResult.CAPTURE_STATUS,
    ),
    _admin(
        ("admin", "diagnostics", "capture", "stop"),
        "admin.diagnostics.capture.stop",
        "Stop the active diagnostics capture.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
    ),
    _admin(
        ("admin", "diagnostics", "capture", "purge"),
        "admin.diagnostics.capture.purge",
        "Purge stored diagnostics artifacts.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
    ),
    _admin(
        ("admin", "browser", "start"),
        "admin.browser.start",
        "Start the managed browser.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
    ),
    _admin(
        ("admin", "browser", "stop"),
        "admin.browser.stop",
        "Stop the managed browser.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
    ),
    _admin(
        ("admin", "takeover", "begin"),
        "admin.takeover.begin",
        "Begin explicit browser takeover.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        gates=BROWSER_GATES,
    ),
    _admin(
        ("admin", "takeover", "release"),
        "admin.takeover.release",
        "Release explicit browser takeover.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        gates=BROWSER_GATES,
    ),
    _admin(
        ("admin", "workspace", "create"),
        "admin.workspace.create",
        "Create a workspace credential.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        plain_result=PlainResult.WORKSPACE_CREDENTIAL,
    ),
    _admin(
        ("admin", "workspace", "list"),
        "admin.workspace.list",
        "List workspaces.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        output_bound=OutputBound.LIST,
        output_bound_field="workspaces",
        plain_result=PlainResult.WORKSPACE_LIST,
    ),
    _admin(
        ("admin", "workspace", "rotate"),
        "admin.workspace.rotate",
        "Rotate a workspace credential.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        arguments=(ID("workspace_id", "WORKSPACE_ID"),),
        plain_result=PlainResult.WORKSPACE_CREDENTIAL,
    ),
    _admin(
        ("admin", "workspace", "close"),
        "admin.workspace.close",
        "Close a workspace.",
        ACT,
        coordination_turn=CoordinationTurn.WORKSPACE,
        arguments=(
            ID("workspace_id", "WORKSPACE_ID"),
            OPTION(
                "tabs",
                "--tabs",
                ArgumentType.CHOICE,
                "close|release",
                required=True,
                choices=("close", "release"),
            ),
        ),
    ),
    _admin(
        ("admin", "tab", "list"),
        "admin.tab.list",
        "List all tabs.",
        OBS,
        coordination_turn=CoordinationTurn.NONE,
        gates=BROWSER_GATES,
        output_bound=OutputBound.LIST,
        output_bound_field="tabs",
    ),
    _admin(
        ("admin", "tab", "claim"),
        "admin.tab.claim",
        "Assign an unowned tab to a workspace.",
        ACT,
        coordination_turn=CoordinationTurn.WORKSPACE,
        arguments=(ID("tab_id", "TAB_ID"), ID("workspace_id", "WORKSPACE_ID")),
        gates=BROWSER_GATES,
    ),
    _admin(
        ("admin", "tab", "release"),
        "admin.tab.release",
        "Release a tab as unowned.",
        ACT,
        coordination_turn=CoordinationTurn.TAB,
        arguments=(ID("tab_id", "TAB_ID"),),
        gates=BROWSER_GATES,
    ),
    _admin(
        ("admin", "tab", "close"),
        "admin.tab.close",
        "Close a tab.",
        ACT,
        coordination_turn=CoordinationTurn.TAB,
        arguments=(ID("tab_id", "TAB_ID"),),
        gates=BROWSER_GATES,
    ),
    _admin(
        ("admin", "login"),
        "admin.login",
        "Open an HTTPS page for manual login.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        arguments=(Argument("url", ArgumentType.HTTPS_URL, "URL"),),
        gates=frozenset({Gate.BROWSER_RUNNING, Gate.HTTPS_URL}),
        timeout_default_ms=30_000,
    ),
    _admin(
        ("admin", "broker", "serve"),
        "admin.broker.serve",
        "Run the resident broker until terminated.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        declared_common_options=ADMIN_SERVICE_OPTIONS,
        gates=frozenset(),
    ),
    _admin(
        ("admin", "broker", "shutdown"),
        "admin.broker.shutdown",
        "Shut down the resident broker.",
        ACT,
        coordination_turn=CoordinationTurn.NONE,
        declared_common_options=ADMIN_SERVICE_OPTIONS,
    ),
)

_COMMANDS_BY_OPERATION: Final[dict[str, Command]] = {
    command.operation: command for command in REGISTRY
}


def command_for_operation(operation: str) -> Command | None:

    return _COMMANDS_BY_OPERATION.get(operation)


RECOVERY_ARGUMENTS: Final[dict[str, frozenset[str]]] = {
    "confirm_url": frozenset(),
    "fresh_snapshot": frozenset(),
    "interactive_snapshot": frozenset({"interactive"}),
    "request_status": frozenset(),
    "semantic_lookup": frozenset(),
}

RECOVERY_RULES: Final[dict[tuple[str, str | None], tuple[str, ...]]] = {
    ("output_too_large", "page.snapshot"): (
        "interactive_snapshot",
        "semantic_lookup",
    ),
    ("unknown_outcome", None): ("request_status",),
    ("queue_timeout", None): ("request_status",),
    ("browser_state_changed", None): ("confirm_url", "fresh_snapshot"),
    ("stale_ref", None): ("fresh_snapshot", "semantic_lookup"),
    ("navigation_failed", None): ("confirm_url",),
    ("invalid_target", None): ("interactive_snapshot", "semantic_lookup"),
    ("browser_unavailable", None): ("confirm_url", "fresh_snapshot"),
}

WARNING_RECOVERY_RULES: Final[dict[str, tuple[str, ...]]] = {
    "browser_restarted": ("confirm_url", "fresh_snapshot"),
}


@dataclass(frozen=True)
class SitePacing:
    min_gap_seconds: float
    burst: int


DEFAULT_SITE_PACING: Final = SitePacing(min_gap_seconds=2.0, burst=3)
ACCOUNT_SITE_PACING: Final = SitePacing(min_gap_seconds=5.0, burst=2)
ACCOUNT_TIER_SITES: Final[frozenset[str]] = frozenset(
    {
        "amazon.com",
        "facebook.com",
        "github.com",
        "google.com",
        "instagram.com",
        "linkedin.com",
        "live.com",
        "microsoft.com",
        "microsoftonline.com",
        "reddit.com",
        "twitter.com",
        "x.com",
        "youtube.com",
    }
)
BREAKER_INITIAL_COOLDOWN_SECONDS: Final = 10 * 60
BREAKER_MAX_COOLDOWN_SECONDS: Final = 24 * 60 * 60
BREAKER_RESET_SECONDS: Final = 24 * 60 * 60
CHALLENGE_WAIT_SECONDS: Final = 20.0


def commands_for(audience: Audience) -> tuple[Command, ...]:
    return tuple(command for command in REGISTRY if command.audience is audience)
