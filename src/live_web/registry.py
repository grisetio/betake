"""Declarative v1 command contract.

The command registry is the only place that defines public CLI grammar and the
policy metadata attached to each semantic operation.
"""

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


class Gate(Enum):
    CONTROLLING_TERMINAL = "controlling_terminal"
    PREPARE_CONFIRM = "prepare_confirm"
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
    FIELD = "field"
    WORKSPACE_CREDENTIAL = "workspace_credential"
    WORKSPACE_LIST = "workspace_list"


class CommonOption(Enum):
    FULL = "full"
    TAB = "tab"
    TIMEOUT = "timeout"
    QUEUE_TIMEOUT = "queue_timeout"
    JSON = "json"


@dataclass(frozen=True)
class Argument:
    name: str
    kind: ArgumentType
    metavar: str | None = None
    flags: tuple[str, ...] = ()
    required: bool = True
    choices: tuple[str, ...] = ()
    default: object | None = None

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
        """Parse one shell argument according to this declaration."""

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
            return int(milliseconds)
        if self.kind is ArgumentType.CHOICE:
            if value not in self.choices:
                raise ValueError(f"{label} must be one of: {', '.join(self.choices)}")
            return value
        raise ValueError(f"unsupported argument type: {self.kind.value}")

    def validate_wire_value(self, value: object) -> None:
        """Validate one decoded JSON value against this declaration."""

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
    gates: frozenset[Gate]
    arguments: tuple[Argument, ...] = ()
    declared_common_options: frozenset[CommonOption] = frozenset()
    output_bound: OutputBound = OutputBound.NONE
    plain_result: PlainResult = PlainResult.NONE
    plain_result_field: str | None = None
    timeout_default_ms: int | None = None
    recovery_tags: frozenset[str] = frozenset()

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

    def accepted_syntax(self) -> str:
        common = " ".join(
            COMMON_ARGUMENTS[option].usage()
            for option in CommonOption
            if option in self.accepted_common_options
            and option is not CommonOption.FULL
        )
        return f"{self.syntax} {common}" if common else self.syntax

    def validate_wire_arguments(self, values: Mapping[str, object]) -> None:
        """Validate decoded protocol arguments from this registry declaration."""

        declared = list(self.arguments)
        declared.extend(
            COMMON_ARGUMENTS[option]
            for option in self.accepted_common_options
            if option is not CommonOption.JSON
        )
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
CHOICE = lambda name, metavar, choices: Argument(
    name, ArgumentType.CHOICE, metavar, choices=choices
)

ALL_WORKSPACE_OPTIONS = frozenset(
    {
        CommonOption.TAB,
        CommonOption.TIMEOUT,
        CommonOption.QUEUE_TIMEOUT,
        CommonOption.JSON,
    }
)
NO_TAB_OPTIONS = frozenset(
    {CommonOption.TIMEOUT, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON}
)
STATUS_OPTIONS = frozenset({CommonOption.QUEUE_TIMEOUT, CommonOption.JSON})
ADMIN_OPTIONS = frozenset(
    {CommonOption.TIMEOUT, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON}
)
ADMIN_GATES = frozenset({Gate.CONTROLLING_TERMINAL})
ADMIN_CONFIRM_GATES = frozenset({Gate.CONTROLLING_TERMINAL, Gate.PREPARE_CONFIRM})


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
    plain_result_field: str | None = None,
    timeout_default_ms: int | None = None,
    recovery_tags: frozenset[str] = frozenset(),
) -> Command:
    return Command(
        path=path,
        operation=operation,
        summary=summary,
        audience=Audience.MODEL,
        authority=Authority.WORKSPACE,
        kind=kind,
        input_lane=input_lane,
        gates=frozenset(),
        arguments=arguments,
        declared_common_options=declared_common_options,
        output_bound=output_bound,
        plain_result=(
            PlainResult.FIELD
            if plain_result_field is not None
            else PlainResult.NONE
        ),
        plain_result_field=plain_result_field,
        timeout_default_ms=timeout_default_ms,
        recovery_tags=recovery_tags,
    )


def _admin(
    path: tuple[str, ...],
    operation: str,
    summary: str,
    kind: CommandKind,
    *,
    arguments: tuple[Argument, ...] = (),
    gates: frozenset[Gate] = ADMIN_GATES,
    output_bound: OutputBound = OutputBound.NONE,
    plain_result: PlainResult = PlainResult.NONE,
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
        gates=gates,
        arguments=arguments,
        declared_common_options=ADMIN_OPTIONS,
        output_bound=output_bound,
        plain_result=plain_result,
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
        "Read rendered page text.",
        OBS,
        arguments=(REF(False),),
        output_bound=OutputBound.CONTENT,
        recovery_tags=frozenset({"scoped_read"}),
    ),
    _workspace(
        ("snapshot",),
        "page.snapshot",
        "Take an accessibility snapshot.",
        OBS,
        arguments=(FLAG("interactive", "-i"), REF(False)),
        output_bound=OutputBound.CONTENT,
        recovery_tags=frozenset(
            {"fresh_snapshot", "interactive_snapshot", "scoped_snapshot"}
        ),
    ),
    _workspace(
        ("find", "role"),
        "page.find_role",
        "Find elements by accessibility role.",
        OBS,
        arguments=(
            TEXT("role", "ROLE"),
            OPTION("name", "--name", ArgumentType.TEXT, "NAME", required=False),
        ),
        output_bound=OutputBound.LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
    ),
    _workspace(
        ("find", "label"),
        "page.find_label",
        "Find elements by label.",
        OBS,
        arguments=(TEXT("label", "LABEL"),),
        output_bound=OutputBound.LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
    ),
    _workspace(
        ("find", "text"),
        "page.find_text",
        "Find elements by literal text.",
        OBS,
        arguments=(TEXT("text", "TEXT"),),
        output_bound=OutputBound.LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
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
    _workspace(("get", "title"), "page.get_title", "Get the current title.", OBS),
    _workspace(
        ("get", "text"),
        "page.get_text",
        "Get rendered text from an observed element.",
        OBS,
        arguments=(REF(),),
        output_bound=OutputBound.CONTENT,
    ),
    _workspace(
        ("get", "value"),
        "page.get_value",
        "Get the current value of an observed element.",
        OBS,
        arguments=(REF(),),
    ),
    _workspace(
        ("get", "attribute"),
        "page.get_attribute",
        "Get a named attribute from an observed element.",
        OBS,
        arguments=(REF(), TEXT("name", "NAME")),
    ),
    _workspace(
        ("tab", "list"),
        "tab.list",
        "List owned tabs.",
        OBS,
        declared_common_options=NO_TAB_OPTIONS,
        output_bound=OutputBound.LIST,
    ),
    _workspace(
        ("tab", "new"),
        "tab.new",
        "Create an owned tab.",
        ACT,
        arguments=(URL(False),),
        declared_common_options=NO_TAB_OPTIONS,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("tab", "select"),
        "tab.select",
        "Select the workspace's current tab.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("tab", "close"),
        "tab.close",
        "Close an owned tab.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        timeout_default_ms=10_000,
    ),
    _workspace(
        ("request", "status"),
        "request.status",
        "Get one request's terminal state.",
        OBS,
        arguments=(ID("request_id", "REQUEST_ID"),),
        declared_common_options=STATUS_OPTIONS,
        recovery_tags=frozenset({"request_status"}),
    ),
    _admin(
        ("admin", "setup"), "admin.setup", "Set up or resume this installation.", ACT
    ),
    _admin(("admin", "status"), "admin.status", "Show broker and browser status.", OBS),
    _admin(
        ("admin", "browser", "start"),
        "admin.browser.start",
        "Start the managed browser.",
        ACT,
    ),
    _admin(
        ("admin", "browser", "stop"),
        "admin.browser.stop",
        "Stop the managed browser.",
        ACT,
        gates=ADMIN_CONFIRM_GATES,
    ),
    _admin(
        ("admin", "takeover", "begin"),
        "admin.takeover.begin",
        "Begin explicit browser takeover.",
        ACT,
    ),
    _admin(
        ("admin", "takeover", "release"),
        "admin.takeover.release",
        "Release explicit browser takeover.",
        ACT,
    ),
    _admin(
        ("admin", "workspace", "create"),
        "admin.workspace.create",
        "Create a workspace credential.",
        ACT,
        plain_result=PlainResult.WORKSPACE_CREDENTIAL,
    ),
    _admin(
        ("admin", "workspace", "list"),
        "admin.workspace.list",
        "List workspaces.",
        OBS,
        output_bound=OutputBound.LIST,
        plain_result=PlainResult.WORKSPACE_LIST,
    ),
    _admin(
        ("admin", "workspace", "rotate"),
        "admin.workspace.rotate",
        "Rotate a workspace credential.",
        ACT,
        arguments=(ID("workspace_id", "WORKSPACE_ID"),),
        plain_result=PlainResult.WORKSPACE_CREDENTIAL,
    ),
    _admin(
        ("admin", "workspace", "close"),
        "admin.workspace.close",
        "Close a workspace.",
        ACT,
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
        output_bound=OutputBound.LIST,
    ),
    _admin(
        ("admin", "tab", "claim"),
        "admin.tab.claim",
        "Assign an unowned tab to a workspace.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"), ID("workspace_id", "WORKSPACE_ID")),
    ),
    _admin(
        ("admin", "tab", "release"),
        "admin.tab.release",
        "Release a tab as unowned.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
    ),
    _admin(
        ("admin", "tab", "close"),
        "admin.tab.close",
        "Close a tab.",
        ACT,
        arguments=(ID("tab_id", "TAB_ID"),),
        gates=ADMIN_CONFIRM_GATES,
    ),
    _admin(
        ("admin", "request", "list"),
        "admin.request.list",
        "List bounded request projections.",
        OBS,
        output_bound=OutputBound.LIST,
    ),
    _admin(
        ("admin", "request", "status"),
        "admin.request.status",
        "Show a request projection.",
        OBS,
        arguments=(ID("request_id", "REQUEST_ID"),),
    ),
    _admin(
        ("admin", "audit", "list"),
        "admin.audit.list",
        "List bounded audit projections.",
        OBS,
        output_bound=OutputBound.LIST,
    ),
    _admin(
        ("admin", "login"),
        "admin.login",
        "Open an HTTPS page for manual login.",
        ACT,
        arguments=(Argument("url", ArgumentType.HTTPS_URL, "URL"),),
        gates=frozenset({Gate.CONTROLLING_TERMINAL, Gate.HTTPS_URL}),
        timeout_default_ms=30_000,
    ),
    _admin(
        ("admin", "cookies", "import"),
        "admin.cookies.import",
        "Import selected cookies from a Firefox-compatible profile.",
        ACT,
        arguments=(TEXT("source", "SOURCE"),),
        gates=ADMIN_CONFIRM_GATES,
    ),
    _admin(
        ("admin", "identity", "reset"),
        "admin.identity.reset",
        "Reset the profile and browser identity.",
        ACT,
        gates=ADMIN_CONFIRM_GATES,
    ),
    _admin(
        ("admin", "recovery", "status"),
        "admin.recovery.status",
        "Show recovery status.",
        OBS,
    ),
    _admin(
        ("admin", "recovery", "retry"),
        "admin.recovery.retry",
        "Retry profile-changing recovery.",
        ACT,
        gates=ADMIN_CONFIRM_GATES,
    ),
    _admin(
        ("admin", "broker", "shutdown"),
        "admin.broker.shutdown",
        "Shut down the resident broker.",
        ACT,
        gates=ADMIN_CONFIRM_GATES,
    ),
)

RECOVERY_ARGUMENTS: Final[dict[str, frozenset[str]]] = {
    "confirm_url": frozenset(),
    "fresh_snapshot": frozenset(),
    "interactive_snapshot": frozenset({"interactive"}),
    "request_status": frozenset(),
    "scoped_read": frozenset({"ref"}),
    "scoped_snapshot": frozenset({"ref"}),
    "semantic_lookup": frozenset(),
}

RECOVERY_RULES: Final[dict[tuple[str, str | None], tuple[str, ...]]] = {
    ("output_too_large", "page.snapshot"): (
        "interactive_snapshot",
        "scoped_snapshot",
        "semantic_lookup",
    ),
    ("output_too_large", "page.read"): ("scoped_read",),
    ("unknown_outcome", None): ("request_status",),
    ("queue_timeout", None): ("request_status",),
    ("browser_state_changed", None): ("confirm_url", "fresh_snapshot"),
    ("stale_ref", None): ("fresh_snapshot", "semantic_lookup"),
}


def commands_for(audience: Audience) -> tuple[Command, ...]:
    return tuple(command for command in REGISTRY if command.audience is audience)
