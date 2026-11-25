from __future__ import annotations

import math
import re
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass
from enum import Enum
from typing import Final, cast

from .data_paths import WIRE_INTEGER_LIMIT, parse_path
from .input_pace import PLAN_ADMIT_FACTOR, SHIFTED_CHARACTER_SECONDS
from .uploads import is_upload
from .web_addresses import UnsafeUrl, canonical_url

_NATURAL = re.compile(r"0|[1-9][0-9]*")
_DURATION = re.compile(
    r"(?P<whole>0|[1-9][0-9]*)?(?:\.(?P<fraction>[0-9]*))?(?P<unit>ms|s|m|h)"
)
_DURATION_UNIT_MS: Final = {"ms": 1, "s": 1_000, "m": 60_000, "h": 3_600_000}
_WHOLE_FRACTION_DIGITS: Final = len(str(max(_DURATION_UNIT_MS.values())))
_IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]*")
REF_PREFIX: Final = "@e"
BROWSER_TIMER_LIMIT_MS: Final = 2**31 - 1
POINTER_COORDINATE_LIMIT: Final = 100_000


class AboveMaximum(ValueError):
    pass


class FractionalMilliseconds(ValueError):
    pass


def natural_number(text: str, maximum: int = WIRE_INTEGER_LIMIT) -> int:
    if _NATURAL.fullmatch(text) is None:
        raise ValueError(text)
    if len(text) > len(str(maximum)) or int(text) > maximum:
        raise AboveMaximum(text)
    return int(text)


def signed_number(text: str, maximum: int) -> int:
    if text.startswith("-") and text != "-0":
        return -natural_number(text[1:], maximum)
    return natural_number(text, maximum)


def number_list(
    text: str, count: int, parse: Callable[[str, int], int], maximum: int
) -> list[int]:
    parts = text.split(",")
    if len(parts) != count:
        raise ValueError(text)
    return [parse(part, maximum) for part in parts]


def is_ref(value: str) -> bool:
    if not value.startswith(REF_PREFIX):
        return False
    try:
        return natural_number(value[len(REF_PREFIX) :]) > 0
    except ValueError:
        return False


def duration_ms(text: str, maximum: int) -> int:
    match = _DURATION.fullmatch(text)
    if match is None or not (match["whole"] or match["fraction"]):
        raise ValueError(text)
    whole = match["whole"] or "0"
    fraction = (match["fraction"] or "").rstrip("0")
    if len(whole) > len(str(maximum)):
        raise AboveMaximum(text)
    if len(fraction) > _WHOLE_FRACTION_DIGITS:
        raise FractionalMilliseconds(text)
    scale = 10 ** len(fraction)
    scaled = (int(whole) * scale + int(fraction or "0")) * _DURATION_UNIT_MS[
        match["unit"]
    ]
    if scaled % scale:
        raise FractionalMilliseconds(text)
    milliseconds = scaled // scale
    if milliseconds < 1:
        raise FractionalMilliseconds(text)
    if milliseconds > maximum:
        raise AboveMaximum(text)
    return milliseconds


def is_ref_shaped(value: str) -> bool:
    return value.startswith(REF_PREFIX)


def has_lone_surrogate(value: object) -> bool:
    if isinstance(value, str):
        try:
            value.encode("utf-8")
        except UnicodeEncodeError:
            return True
        return False
    if isinstance(value, list):
        return any(has_lone_surrogate(item) for item in value)
    if isinstance(value, dict):
        return any(has_lone_surrogate(item) for item in value.values())
    return False


VIEW_SETUP_OPERATION: Final = "view.setup"
HANDOFF_OPERATION: Final = "tab.handoff"
TAKE_BACK_OPERATION: Final = "tab.take_back"
_DRAG_ENDS: Final = frozenset({"ref", "to_ref", "from_point", "to_point", "by"})
HANDOFF_MAX_TIMEOUT_MS: Final = 60 * 60_000
HANDOFF_DEFAULT_TIMEOUT_MS: Final = HANDOFF_MAX_TIMEOUT_MS
HANDOFF_REASON_CHARS: Final = 200
HANDOFF_PERSON_ACTIVE_SECONDS: Final = 5.0
INPUT_TIMEOUT_MS: Final = 10_000
STATED_DURATION_STEP_MS: Final = 100
TYPE_TIMEOUT_MS_PER_CHARACTER: Final = STATED_DURATION_STEP_MS * math.ceil(
    PLAN_ADMIT_FACTOR * SHIFTED_CHARACTER_SECONDS * 1000 / STATED_DURATION_STEP_MS
)


class Audience(Enum):
    MODEL = "model"
    MAINTENANCE = "maintenance"


class CommandKind(Enum):
    OBSERVATION = "observation"
    ACTION = "action"


class InputLane(Enum):
    NOT_REQUIRED = "not_required"
    REQUIRED = "required"


class Gate(Enum):
    BROWSER_RUNNING = "browser_running"


class AfterHandoff(Enum):
    NO_TAB = "no_tab"
    UNGUARDED = "unguarded"
    REPLACES_PAGE = "replaces_page"
    SHOWS_PAGE = "shows_page"
    NEEDS_REF_OR_VIEW = "needs_ref_or_view"


PARTIAL_VIEW_ARGUMENTS: Final = frozenset({"ref", "region"})


class ArgumentType(Enum):
    TEXT = "text"
    REF = "ref"
    URL = "url"
    IDENTIFIER = "identifier"
    POSITIVE_INTEGER = "positive_integer"
    DURATION = "duration"
    CHOICE = "choice"
    BOOLEAN = "boolean"
    POINT = "point"
    OFFSET = "offset"
    BOX = "box"
    FILE = "file"


_NUMERIC_LIMITS: Final = {
    ArgumentType.DURATION: "max_duration_ms",
    ArgumentType.POSITIVE_INTEGER: "maximum",
}


class OutputBound(Enum):
    NONE = "none"
    CONTENT = "content"
    LIST = "list"


class PlainResult(Enum):
    NONE = "none"
    CONTENT = "content"
    FIELD = "field"
    NAVIGATION = "navigation"
    ACTION_CHANGES = "action_changes"
    MATCH_LIST = "match_list"
    LOG_LIST = "log_list"
    LOG_EXPORT = "log_export"
    CAPTURE_STATUS = "capture_status"
    SECURITY_STATUS = "security_status"
    TAB_LIST = "tab_list"
    DETECTION_REPORT = "detection_report"
    USAGE_REPORT = "usage_report"
    SEARCH_RESULTS = "search_results"
    FETCH_PAGES = "fetch_pages"
    IMAGE = "image"
    IMAGE_MATCHES = "image_matches"
    IMAGE_CHANGE = "image_change"
    ROUND_TURNS = "round_turns"
    SAVED = "saved"
    HANDOFF = "handoff"
    HANDOFF_STARTED = "handoff_started"
    LATE_DOWNLOADS = "late_downloads"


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
    maximum: int | None = None
    max_items: int | None = None

    def __post_init__(self) -> None:
        for kind, field in _NUMERIC_LIMITS.items():
            if self.kind is not kind:
                assert getattr(self, field) is None, f"{self.name} takes no {field}"
            elif getattr(self, field) is None:
                object.__setattr__(self, field, WIRE_INTEGER_LIMIT)

    @property
    def limit(self) -> int:
        limit = getattr(self, _NUMERIC_LIMITS[self.kind])
        assert isinstance(limit, int)
        return limit

    @property
    def is_option(self) -> bool:
        return bool(self.flags)

    @property
    def is_variadic(self) -> bool:
        return self.max_items is not None

    def usage(self) -> str:
        if self.is_variadic:
            label = self.metavar or self.name.upper()
            return f"{label} [{label}...]"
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
        if self.kind is ArgumentType.FILE:
            if not value:
                raise ValueError(f"{label} must be a file path")
            return value
        if self.kind is ArgumentType.REF:
            if not is_ref(value):
                raise ValueError(f"{label} must be a broker ref such as @e1")
            return value
        if self.kind is ArgumentType.URL:
            return _canonical_url(self, value)
        if self.kind is ArgumentType.IDENTIFIER:
            if not _IDENTIFIER.fullmatch(value):
                raise ValueError(f"{label} is not a valid identifier")
            return value
        if self.kind is ArgumentType.POSITIVE_INTEGER:
            try:
                number = natural_number(value, self.limit)
            except AboveMaximum:
                raise ValueError(f"{label} must not exceed {self.limit}") from None
            except ValueError:
                number = 0
            if number <= 0:
                raise ValueError(f"{label} must be a positive integer")
            return number
        if self.kind is ArgumentType.DURATION:
            try:
                return duration_ms(value, self.limit)
            except AboveMaximum:
                raise ValueError(
                    f"{label} must not exceed {self.limit} milliseconds"
                ) from None
            except FractionalMilliseconds:
                raise ValueError(
                    f"{label} must resolve to whole positive milliseconds"
                ) from None
            except ValueError:
                raise ValueError(
                    f"{label} must be a positive duration with ms, s, m, or h units"
                ) from None
        if self.kind is ArgumentType.CHOICE:
            if value not in self.choices:
                raise ValueError(f"{label} must be one of: {', '.join(self.choices)}")
            return value
        if self.kind in {ArgumentType.POINT, ArgumentType.OFFSET}:
            parse = natural_number if self.kind is ArgumentType.POINT else signed_number
            try:
                pair = number_list(value, 2, parse, POINTER_COORDINATE_LIMIT)
            except ValueError:
                pair = None
            if pair is None or not self._is_valid_wire_item(pair):
                raise ValueError(
                    f"{label} must be two whole pixel numbers such as 40,12"
                    if self.kind is ArgumentType.POINT
                    else f"{label} must be a nonzero pixel offset such as -40,0"
                )
            return pair
        if self.kind is ArgumentType.BOX:
            try:
                box = number_list(value, 4, natural_number, POINTER_COORDINATE_LIMIT)
            except ValueError:
                box = None
            if box is None or not self._is_valid_wire_item(box):
                raise ValueError(
                    f"{label} must be a pixel box X,Y,WIDTH,HEIGHT such as 40,12,200,80"
                )
            return box
        raise ValueError(f"unsupported argument type: {self.kind.value}")

    def canonical_wire_value(self, value: object) -> object:
        if self.kind is not ArgumentType.URL:
            return value
        if isinstance(value, list):
            return [_canonical_url(self, cast("str", item)) for item in value]
        return _canonical_url(self, cast("str", value))

    def validate_wire_value(self, value: object) -> None:

        if self.max_items is not None:
            valid = (
                isinstance(value, list)
                and 0 < len(value) <= self.max_items
                and all(self._is_valid_wire_item(item) for item in value)
            )
            if not valid:
                raise ValueError(f"{self.name} has an invalid {self.kind.value} list")
        elif not self._is_valid_wire_item(value):
            raise ValueError(f"{self.name} has an invalid {self.kind.value} value")
        if has_lone_surrogate(value):
            raise ValueError(f"{self.name} must be valid UTF-8")

    def _is_valid_wire_item(self, value: object) -> bool:
        if self.kind is ArgumentType.TEXT:
            valid = isinstance(value, str)
        elif self.kind is ArgumentType.REF:
            valid = isinstance(value, str) and is_ref(value)
        elif self.kind is ArgumentType.URL:
            if not isinstance(value, str):
                valid = False
            else:
                _canonical_url(self, value)
                valid = True
        elif self.kind is ArgumentType.IDENTIFIER:
            valid = isinstance(value, str) and _IDENTIFIER.fullmatch(value) is not None
        elif self.kind in {ArgumentType.POSITIVE_INTEGER, ArgumentType.DURATION}:
            valid = type(value) is int and 0 < value <= self.limit
        elif self.kind is ArgumentType.CHOICE:
            valid = isinstance(value, str) and value in self.choices
        elif self.kind is ArgumentType.BOOLEAN:
            valid = isinstance(value, bool)
        elif self.kind is ArgumentType.FILE:
            valid = is_upload(value)
        elif self.kind in {ArgumentType.POINT, ArgumentType.OFFSET}:
            minimum = (
                0 if self.kind is ArgumentType.POINT else -POINTER_COORDINATE_LIMIT
            )
            valid = (
                isinstance(value, list)
                and len(value) == 2
                and all(
                    type(item) is int and minimum <= item <= POINTER_COORDINATE_LIMIT
                    for item in value
                )
                and (self.kind is ArgumentType.POINT or any(value))
            )
        elif self.kind is ArgumentType.BOX:
            valid = (
                isinstance(value, list)
                and len(value) == 4
                and all(
                    type(item) is int and 0 <= item <= POINTER_COORDINATE_LIMIT
                    for item in value
                )
                and all(side > 0 for side in value[2:])
            )
        else:
            valid = False
        return valid


def _canonical_url(argument: Argument, value: str) -> str:
    try:
        return canonical_url(value)
    except UnsafeUrl as error:
        label = argument.metavar or argument.name.upper()
        raise ValueError(f"{label} refused: {error}") from None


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
        max_duration_ms=BROWSER_TIMER_LIMIT_MS,
    ),
    CommonOption.QUEUE_TIMEOUT: Argument(
        "queue_timeout_ms",
        ArgumentType.DURATION,
        "DURATION",
        flags=("--queue-timeout",),
        required=False,
        default=120_000,
        max_duration_ms=BROWSER_TIMER_LIMIT_MS,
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
SHARED_OPTION_SUMMARIES: Final[dict[CommonOption, str]] = {
    CommonOption.TIMEOUT: "Limit how long the command runs once started.",
    CommonOption.QUEUE_TIMEOUT: "Limit how long the command waits to start.",
    CommonOption.JSON: "Print the result as JSON.",
    CommonOption.DEBUG: "Print a request trace to stderr.",
}
SHARED_OPTIONS: Final[tuple[CommonOption, ...]] = tuple(SHARED_OPTION_SUMMARIES)


@dataclass(frozen=True)
class Command:
    path: tuple[str, ...]
    operation: str
    summary: str
    audience: Audience
    kind: CommandKind
    input_lane: InputLane
    gates: frozenset[Gate]
    arguments: tuple[Argument, ...] = ()
    declared_common_options: tuple[CommonOption, ...] = ()
    output_bound: OutputBound = OutputBound.NONE
    output_bound_field: str | None = None
    plain_result: PlainResult = PlainResult.NONE
    plain_result_field: str | None = None
    timeout_default_ms: int | None = None
    timeout_ms_per_character: int = 0
    recovery_tags: frozenset[str] = frozenset()
    targets_existing_tab: bool = False
    mutually_exclusive_arguments: tuple[frozenset[str], ...] = ()
    details: str = ""
    after_handoff: AfterHandoff | None = None
    wait_timeout_detail: str | None = None

    def __post_init__(self) -> None:
        if len(set(self.accepted_common_options)) != len(self.accepted_common_options):
            raise ValueError("each common option is accepted once")
        if (
            self.timeout_default_ms is not None
            and CommonOption.TIMEOUT not in self.accepted_common_options
        ):
            raise ValueError("a timeout default needs the timeout option")
        if (self.output_bound is OutputBound.NONE) != (self.output_bound_field is None):
            raise ValueError("output bounds require exactly one declared result field")
        if self.targets_existing_tab and not (
            self.audience is Audience.MODEL and self.kind is CommandKind.ACTION
        ):
            raise ValueError("only model actions target existing tabs")
        if (self.after_handoff is None) != (self.audience is Audience.MAINTENANCE):
            raise ValueError("exactly the model commands declare their post-handoff")
        if self.targets_existing_tab and self.after_handoff is AfterHandoff.NO_TAB:
            raise ValueError("a command that targets a tab cannot declare no tab")
        if self.input_lane is InputLane.REQUIRED and (
            self.after_handoff is not AfterHandoff.NEEDS_REF_OR_VIEW
        ):
            raise ValueError("input commands need a ref or a viewed page after handoff")
        if self.wait_timeout_detail is not None and self.timeout_default_ms is None:
            raise ValueError("a wait timeout detail needs a timeout")
        if self.timeout_ms_per_character and (
            self.timeout_default_ms is None
            or "text" not in {argument.name for argument in self.arguments}
        ):
            raise ValueError("a per-character timeout needs a timeout and a text")

    def lifts_handoff_block(self, arguments: Mapping[str, object]) -> bool:
        if self.after_handoff is AfterHandoff.REPLACES_PAGE:
            return True
        return self.after_handoff is AfterHandoff.SHOWS_PAGE and all(
            arguments.get(name) is None for name in PARTIAL_VIEW_ARGUMENTS
        )

    def blocked_after_handoff(self, arguments: Mapping[str, object]) -> bool:
        if self.after_handoff is not AfterHandoff.NEEDS_REF_OR_VIEW:
            return False
        given = [
            argument
            for argument in self.arguments
            if arguments.get(argument.name) is not None
        ]
        return not any(argument.kind is ArgumentType.REF for argument in given) or any(
            argument.kind is ArgumentType.POINT for argument in given
        )
        positionals = [
            argument for argument in self.arguments if not argument.is_option
        ]
        if any(argument.is_variadic for argument in positionals) and (
            len(positionals) != 1
        ):
            raise ValueError("a variadic argument must be the only positional")

    @property
    def accepted_common_options(self) -> tuple[CommonOption, ...]:
        if self.output_bound is OutputBound.NONE:
            return self.declared_common_options
        return (CommonOption.FULL, *self.declared_common_options)

    @property
    def syntax(self) -> str:
        arguments = list(self.arguments)
        if CommonOption.FULL in self.accepted_common_options:
            arguments.append(COMMON_ARGUMENTS[CommonOption.FULL])
        suffix = " ".join(argument.usage() for argument in arguments)
        command = "betake " + " ".join(self.path)
        return f"{command} {suffix}" if suffix else command

    def _syntax_with_common_options(self, options: tuple[CommonOption, ...]) -> str:
        common = " ".join(
            COMMON_ARGUMENTS[option].usage()
            for option in options
            if option is not CommonOption.FULL
        )
        return f"{self.syntax} {common}" if common else self.syntax

    def accepted_syntax(self) -> str:
        return self._syntax_with_common_options(self.accepted_common_options)

    def listed_syntax(self) -> str:
        return self._syntax_with_common_options(
            tuple(
                option
                for option in self.accepted_common_options
                if option not in SHARED_OPTIONS
            )
        )

    def _semantic_arguments(self) -> tuple[Argument, ...]:
        return self.arguments + tuple(
            COMMON_ARGUMENTS[option]
            for option in self.accepted_common_options
            if option not in {CommonOption.JSON, CommonOption.DEBUG}
        )

    def canonical_wire_arguments(
        self, values: Mapping[str, object]
    ) -> dict[str, object]:
        by_name = {argument.name: argument for argument in self._semantic_arguments()}
        return {
            name: by_name[name].canonical_wire_value(value)
            for name, value in values.items()
        }

    def arguments_with_defaults(
        self, values: Mapping[str, object]
    ) -> dict[str, object]:

        defaulted = dict(values)
        for argument in self._semantic_arguments():
            if argument.default is not None:
                defaulted.setdefault(argument.name, argument.default)
        if self.timeout_default_ms is not None:
            defaulted.setdefault(
                "timeout_ms",
                self.timeout_default_ms
                + self.timeout_ms_per_character * len(str(values.get("text", ""))),
            )
        for group in self.mutually_exclusive_arguments:
            if any(defaulted.get(name) is True for name in group):
                for name in group:
                    if name not in values:
                        defaulted.pop(name, None)
        return {
            argument.name: defaulted[argument.name]
            for argument in self._semantic_arguments()
            if argument.name in defaulted
        }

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
        if (
            self.operation == "page.data"
            and "path" in values
            and ("source" not in values)
        ):
            raise ValueError("--path needs a SOURCE")
        if self.operation == "page.data" and "path" in values:
            parse_path(cast("str", values["path"]))
        if self.operation == HANDOFF_OPERATION:
            reason = cast("str", values["reason"])
            if not reason.strip() or len(reason) > HANDOFF_REASON_CHARS:
                raise ValueError(
                    f"REASON must be 1 to {HANDOFF_REASON_CHARS} characters"
                )
            if cast("int", values.get("timeout_ms", 0)) > HANDOFF_MAX_TIMEOUT_MS:
                raise ValueError(
                    f"--timeout must not exceed {HANDOFF_MAX_TIMEOUT_MS // 60_000} "
                    "minutes for a handoff"
                )
        if self.operation == "page.click" and not ({"ref", "at"} & values.keys()):
            raise ValueError("click needs a @REF or --at X,Y")
        key = values.get("key")
        if self.operation == "page.press" and isinstance(key, str):
            if is_ref(key):
                raise ValueError("KEY is missing after @REF")
            if is_ref_shaped(key):
                raise ValueError("@REF must be a broker ref such as @e1")
        if self.operation == "page.drag" and values.get("release") is True:
            if values.get("hold") is True or _DRAG_ENDS & values.keys():
                raise ValueError("drag --release takes no ref, point, offset or --hold")
        elif self.operation == "page.drag" and "ref" not in values:
            if "to_ref" in values or ("to_point" in values) == ("by" in values):
                raise ValueError(
                    "drag without a @REF needs --to X,Y or --by DX,DY, from "
                    "--from X,Y or from where drag --hold holds the button"
                )
        elif self.operation == "page.drag":
            if ("to_ref" in values) == ("by" in values):
                raise ValueError("drag needs a destination @REF or --by, not both")
            if "to_point" in values and "to_ref" not in values:
                raise ValueError("--to needs a destination @REF")


class RedirectEncoding(Enum):
    PLAIN = "plain"
    BASE64_A1 = "base64_a1"


@dataclass(frozen=True)
class RedirectWrapper:
    path: str
    parameter: str
    encoding: RedirectEncoding


@dataclass(frozen=True)
class SearchEngine:
    name: str
    host: str
    url_template: str
    result_selector: str
    link_selector: str
    title_selector: str
    snippet_selector: str
    wrappers: tuple[RedirectWrapper, ...]


@dataclass(frozen=True)
class SearchLimits:
    default_results: int
    max_results: int
    engine_timeout_ms: int
    render_wait_ms: int
    stable_ms: int
    script_attempts: int
    snippet_chars: int
    title_chars: int


@dataclass(frozen=True)
class FetchLimits:
    max_urls: int
    concurrency: int
    url_timeout_ms: int
    content_bytes: int
    full_content_bytes: int
    quiet_ms: int
    settle_ms: int
    min_article_chars: int
    min_article_coverage: float
    find_context_lines: int
    reuse_seconds: int
    reused_pages: int


SEARCH_ENGINES: Final[tuple[SearchEngine, ...]] = (
    SearchEngine(
        name="duckduckgo",
        host="duckduckgo.com",
        url_template="https://duckduckgo.com/?q={query}",
        result_selector='li[data-layout="organic"]',
        link_selector='a[data-testid="result-title-a"]',
        title_selector='a[data-testid="result-title-a"]',
        snippet_selector='[data-result="snippet"]',
        wrappers=(RedirectWrapper("/l/", "uddg", RedirectEncoding.PLAIN),),
    ),
    SearchEngine(
        name="bing",
        host="bing.com",
        url_template="https://www.bing.com/search?q={query}",
        result_selector="#b_results > li.b_algo",
        link_selector="h2 > a",
        title_selector="h2",
        snippet_selector=".b_caption p, p.b_lineclamp2",
        wrappers=(RedirectWrapper("/ck/a", "u", RedirectEncoding.BASE64_A1),),
    ),
)
SEARCH_LIMITS: Final = SearchLimits(
    default_results=8,
    max_results=20,
    engine_timeout_ms=20_000,
    render_wait_ms=4_000,
    stable_ms=150,
    script_attempts=3,
    snippet_chars=240,
    title_chars=160,
)
FETCH_LIMITS: Final = FetchLimits(
    max_urls=8,
    concurrency=4,
    url_timeout_ms=30_000,
    content_bytes=12_000,
    full_content_bytes=262_144,
    quiet_ms=150,
    settle_ms=2_000,
    min_article_chars=400,
    min_article_coverage=0.25,
    find_context_lines=2,
    reuse_seconds=120,
    reused_pages=32,
)


REF = lambda required=True: Argument("ref", ArgumentType.REF, "@REF", required=required)
TEXT = lambda name, metavar=None, required=True: Argument(
    name, ArgumentType.TEXT, metavar or name.upper(), required=required
)
ID = lambda name, metavar: Argument(name, ArgumentType.IDENTIFIER, metavar)
URL = lambda required=True: Argument("url", ArgumentType.URL, "URL", required=required)
MATCH_BOX_LIMIT: Final = 6
FLAG = lambda name, flag: Argument(
    name, ArgumentType.BOOLEAN, flags=(flag,), required=False, default=False
)
OPTION = lambda name, flag, kind, metavar, **kwargs: Argument(
    name, kind, metavar, flags=(flag,), **kwargs
)
POINT = lambda name, flag: OPTION(name, flag, ArgumentType.POINT, "X,Y", required=False)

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

ALL_SESSION_OPTIONS = (
    CommonOption.TAB,
    CommonOption.TIMEOUT,
    CommonOption.QUEUE_TIMEOUT,
    CommonOption.JSON,
    CommonOption.DEBUG,
)
NO_TAB_OPTIONS = (
    CommonOption.TIMEOUT,
    CommonOption.QUEUE_TIMEOUT,
    CommonOption.JSON,
    CommonOption.DEBUG,
)
STATUS_OPTIONS = (CommonOption.QUEUE_TIMEOUT, CommonOption.JSON, CommonOption.DEBUG)
WAIT_DOWNLOAD_OPTIONS = (
    CommonOption.TIMEOUT,
    CommonOption.QUEUE_TIMEOUT,
    CommonOption.JSON,
    CommonOption.DEBUG,
)
LOG_LIST_OPTIONS = (CommonOption.FULL, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON)
LOG_EXPORT_OPTIONS = (CommonOption.FULL, CommonOption.QUEUE_TIMEOUT)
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
REPORT_OPTIONS = (CommonOption.TIMEOUT, CommonOption.QUEUE_TIMEOUT, CommonOption.JSON)
MAINTENANCE_OPTIONS = (*REPORT_OPTIONS, CommonOption.DEBUG)


def _session(
    path: tuple[str, ...],
    operation: str,
    summary: str,
    kind: CommandKind,
    *,
    arguments: tuple[Argument, ...] = (),
    declared_common_options: tuple[CommonOption, ...] = ALL_SESSION_OPTIONS,
    input_lane: InputLane = InputLane.NOT_REQUIRED,
    output_bound: OutputBound = OutputBound.NONE,
    output_bound_field: str | None = None,
    plain_result: PlainResult = PlainResult.NONE,
    plain_result_field: str | None = None,
    timeout_default_ms: int | None = None,
    timeout_ms_per_character: int = 0,
    recovery_tags: frozenset[str] = frozenset(),
    gates: frozenset[Gate] = frozenset({Gate.BROWSER_RUNNING}),
    after_handoff: AfterHandoff,
    targets_existing_tab: bool | None = None,
    mutually_exclusive_arguments: tuple[frozenset[str], ...] = (),
    details: str = "",
    wait_timeout_detail: str | None = None,
) -> Command:
    return Command(
        path=path,
        operation=operation,
        summary=summary,
        audience=Audience.MODEL,
        kind=kind,
        input_lane=input_lane,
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
        timeout_ms_per_character=timeout_ms_per_character,
        recovery_tags=recovery_tags,
        targets_existing_tab=(
            kind is CommandKind.ACTION
            if targets_existing_tab is None
            else targets_existing_tab
        ),
        mutually_exclusive_arguments=mutually_exclusive_arguments,
        details=details,
        after_handoff=after_handoff,
        wait_timeout_detail=wait_timeout_detail,
    )


def _maintenance(
    path: tuple[str, ...],
    operation: str,
    summary: str,
    kind: CommandKind,
    *,
    arguments: tuple[Argument, ...] = (),
    declared_common_options: tuple[CommonOption, ...] = MAINTENANCE_OPTIONS,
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
        audience=Audience.MAINTENANCE,
        kind=kind,
        input_lane=InputLane.NOT_REQUIRED,
        gates=frozenset(),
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
    _session(
        ("search",),
        "web.search",
        "Search the web; lists title, URL, and snippet per result. "
        "--private searches in a private tab.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=(
            TEXT("query", "QUERY"),
            OPTION(
                "limit",
                "--limit",
                ArgumentType.POSITIVE_INTEGER,
                "N",
                required=False,
                default=SEARCH_LIMITS.default_results,
                maximum=SEARCH_LIMITS.max_results,
            ),
            FLAG("private", "--private"),
        ),
        declared_common_options=NO_TAB_OPTIONS,
        plain_result=PlainResult.SEARCH_RESULTS,
        timeout_default_ms=60_000,
    ),
    _session(
        ("fetch",),
        "web.fetch",
        "Read up to eight pages in parallel; each returns at most "
        f"{FETCH_LIMITS.content_bytes // 1000} KB of main content, "
        "and a longer page ends with the command that continues it. "
        "For specific facts, --find PATTERN returns only the lines around those "
        "matching PATTERN, a case-insensitive regular expression such as "
        "'price|cost', or the page itself when no line matches. --private reads "
        "through private tabs.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=(
            Argument(
                "urls",
                ArgumentType.URL,
                "URL",
                max_items=FETCH_LIMITS.max_urls,
            ),
            OPTION(
                "from_byte",
                "--from",
                ArgumentType.POSITIVE_INTEGER,
                "N",
                required=False,
            ),
            OPTION("find", "--find", ArgumentType.TEXT, "PATTERN", required=False),
            FLAG("private", "--private"),
        ),
        declared_common_options=(CommonOption.FULL, *NO_TAB_OPTIONS),
        plain_result=PlainResult.FETCH_PAGES,
        timeout_default_ms=90_000,
        details=(
            f"Fetching a page again within {FETCH_LIMITS.reuse_seconds // 60} "
            "minutes, to continue or try another pattern, reuses that load "
            "unless the session has since acted on a page."
        ),
    ),
    _session(
        ("open",),
        "page.open",
        "Open an HTTP or HTTPS URL in the current tab.",
        ACT,
        after_handoff=AfterHandoff.REPLACES_PAGE,
        arguments=(URL(),),
        plain_result=PlainResult.NAVIGATION,
        timeout_default_ms=30_000,
        recovery_tags=frozenset({"open_url"}),
    ),
    _session(
        ("back",),
        "page.back",
        "Go back in the current tab.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        timeout_default_ms=30_000,
    ),
    _session(
        ("forward",),
        "page.forward",
        "Go forward in the current tab.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        timeout_default_ms=30_000,
        recovery_tags=frozenset({"go_forward"}),
    ),
    _session(
        ("reload",),
        "page.reload",
        "Reload the current tab.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        timeout_default_ms=30_000,
    ),
    _session(
        ("read",),
        "page.read",
        "Read the page, a PDF, or a ref as text, with refs on its links, buttons, form "
        "controls, and the named images and figures that save keeps.",
        OBS,
        after_handoff=AfterHandoff.SHOWS_PAGE,
        arguments=(REF(False),),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
        recovery_tags=frozenset({"fresh_read"}),
    ),
    _session(
        ("snapshot",),
        "page.snapshot",
        "Show the accessibility tree of the page or a ref; -i keeps interactive elements.",
        OBS,
        after_handoff=AfterHandoff.SHOWS_PAGE,
        arguments=(FLAG("interactive", "-i"), REF(False)),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
        recovery_tags=frozenset({"fresh_snapshot", "interactive_snapshot"}),
    ),
    _session(
        ("look",),
        "page.look",
        "Save an image of the page or a ref, print its path, and list its "
        "visible refs with boxes in its pixels. --region X,Y,W,H enlarges that "
        "box of the latest plain look.",
        OBS,
        after_handoff=AfterHandoff.SHOWS_PAGE,
        arguments=(
            REF(False),
            OPTION("region", "--region", ArgumentType.BOX, "X,Y,W,H", required=False),
        ),
        details=(
            "A plain look, without --region, images the page or the ref and sets "
            "the pixels that every later --region counts. A region box always "
            "counts pixels of that plain look, even right after another region, "
            "so move from one region to the next without looking again. The "
            "image line names the space: the plain look, or the region's box in "
            "the plain look and how many times the region image enlarges it. "
            "Points given after a look count pixels of that look's image, region "
            "or plain, until the next look. Looking keeps a held drag held."
        ),
        plain_result=PlainResult.IMAGE,
        recovery_tags=frozenset({"fresh_look"}),
    ),
    _session(
        ("match",),
        "page.match",
        "Rank where each box X,Y,W,H of the latest look reappears, by outline "
        "not colour, within --in X,Y,W,H or the whole look; --loose allows "
        "turned, resized or recoloured copies.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(
            Argument("boxes", ArgumentType.BOX, "X,Y,W,H", max_items=MATCH_BOX_LIMIT),
            OPTION("within", "--in", ArgumentType.BOX, "X,Y,W,H", required=False),
            FLAG("loose", "--loose"),
        ),
        plain_result=PlainResult.IMAGE_MATCHES,
        details=(
            "Use it to pick which of several similar slots, gaps, tiles or icons "
            "fits a part, or to find a repeated mark. Boxes count pixels of the "
            "latest look of the page, region or plain. Matching compares edges, "
            "so a part and its shadow, hole or outline match although their "
            "colours differ; places mostly covering the box itself are skipped. "
            "Scores run up to 1: a clear leader is a good answer, close scores "
            "need a look. The offset from the box is how far the part must "
            "travel in the look's pixels, which is the drag needed only when the "
            "part follows the pointer one to one; otherwise measure a known move "
            "first. --loose suits symbols, glyphs or icons shown again turned, "
            "recoloured, or at 0.8 to 1.8 times their size, as when a sample "
            "row asks for its symbols to be clicked in a picture. Small symbols "
            "match far more reliably enlarged, so first look --region over the "
            "sample row and the picture together. Then box each sample on its "
            "own, snugly, never the whole row, and pass the boxes in order with "
            "--in around the picture. It reports each place's centre, turn and "
            "size against the box, best score first, and how far it stands out "
            "from other places. With several boxes it also names the best set "
            "of distinct places, one per box, in box order. Lines or clutter "
            "crossing a symbol lower its score; look again when the leaders are "
            "close."
        ),
    ),
    _session(
        ("measure",),
        "page.measure",
        "Report how box X,Y,W,H's content shifted and turned since the "
        "previous look showing it, in latest-look pixels and degrees clockwise.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(Argument("box", ArgumentType.BOX, "X,Y,W,H"),),
        plain_result=PlainResult.IMAGE_CHANGE,
        details=(
            "The box counts pixels of the latest look of the page, region or "
            "plain. The shift fits content that slides; the turn fits roughly "
            "round content spinning about the box's centre. Each has a score up "
            "to 1, and a low score means that kind of change does not explain "
            "the difference. To learn how a control drives what it changes, as "
            "with sliders that pan, zoom or rotate something, look, move the "
            "control a known amount, look again and measure, then scale the "
            "remaining move."
        ),
    ),
    _session(
        ("orient",),
        "page.orient",
        "Rank clockwise turns that make the round part in box X,Y,W,H continue "
        "the picture around it.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(Argument("box", ArgumentType.BOX, "X,Y,W,H"),),
        plain_result=PlainResult.ROUND_TURNS,
        details=(
            "Box the round part snugly in a plain look; an enlarged region look "
            "makes it less reliable. It finds the part's edge within a few "
            "pixels, then compares the colours and grain just inside the edge "
            "with those just outside, across any plain ring between them. A "
            "leader that stands out is a good answer; on a close call, turn by "
            "it, look, and try the next if it does not fit. To turn the part, "
            "learn how far its control turns it: drag --hold the control a short way with --measure on the part's "
            "box, divide the remaining turn by the degrees each pixel gave, drag "
            "on by that, look, and run orient again: a leader near 0° means it "
            "fits. It needs picture around the part; a part alone cannot be set "
            "upright this way."
        ),
    ),
    _session(
        ("save",),
        "page.save",
        "Save the media a ref shows, or with no ref the file the tab shows, such "
        "as a PDF, in its original form; print its path, type, and size.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(REF(False),),
        plain_result=PlainResult.SAVED,
        timeout_default_ms=30_000,
        details=(
            "It saves an image at its largest source, an SVG, a CSS background "
            "image, a video poster, or a canvas as drawn. It reuses what the page "
            "already received, and loads anything else as the page would. With "
            "no ref it keeps the file the tab received, such as a PDF in the "
            "viewer, and requests nothing."
        ),
    ),
    _session(
        ("data",),
        "page.data",
        "List the JSON the page received and the data it embeds, with each "
        "source's size and top-level keys; sends no request. --find PATTERN, as "
        "in fetch, lists matching keys and values in context; SOURCE prints one "
        "source, or its value at --path.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(
            Argument("source", ArgumentType.IDENTIFIER, "SOURCE", required=False),
            OPTION("find", "--find", ArgumentType.TEXT, "PATTERN", required=False),
            OPTION("path", "--path", ArgumentType.TEXT, "PATH", required=False),
        ),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
        mutually_exclusive_arguments=(frozenset({"find", "path"}),),
        details=(
            "The page's meta tags are one source, m1, keyed by name, such as "
            "data m1 --path citation_pdf_url; a name the page repeats holds a "
            "list."
        ),
    ),
    _session(
        ("find", "role"),
        "page.find_role",
        "Find elements by accessibility role; --name matches whole names, and "
        "--with-url adds link targets.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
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
    _session(
        ("find", "label"),
        "page.find_label",
        "Find elements by label.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=_semantic_find_arguments(TEXT("label", "LABEL")),
        output_bound=OutputBound.LIST,
        output_bound_field="matches",
        plain_result=PlainResult.MATCH_LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
        mutually_exclusive_arguments=_FIND_MUTUALLY_EXCLUSIVE,
    ),
    _session(
        ("find", "text"),
        "page.find_text",
        "Find elements by literal text; lists the text around each match.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=_semantic_find_arguments(TEXT("text", "TEXT")),
        output_bound=OutputBound.LIST,
        output_bound_field="matches",
        plain_result=PlainResult.MATCH_LIST,
        recovery_tags=frozenset({"semantic_lookup"}),
        mutually_exclusive_arguments=_FIND_MUTUALLY_EXCLUSIVE,
    ),
    _session(
        ("click",),
        "page.click",
        "Click a ref, or --at X,Y in pixels of the latest look of that ref or "
        "else the page.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(False), POINT("at", "--at")),
        details=(
            "--at X,Y counts pixels of the latest look of the ref, or without a "
            "ref of the page; after look --region it counts pixels of the "
            "region image. The pointer lands on whole page pixels, so an "
            "enlarged image picks finer spots than the plain look. When a click "
            "adds no control, the report says whether the page's pixels around "
            "the point changed."
        ),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("hover",),
        "page.hover",
        "Hover over a ref.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(),),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("check",),
        "page.check",
        "Check a checkbox or radio button.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(),),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("uncheck",),
        "page.uncheck",
        "Uncheck a checkbox.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(),),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("fill",),
        "page.fill",
        "Replace a field's value; give dates and times as 2026-11-02T14:30.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(), TEXT("text", "TEXT")),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("type",),
        "page.type",
        "Type after a field's current value, a key at a time; --timeout "
        f"defaults to {INPUT_TIMEOUT_MS / 1000:g}s plus "
        f"{TYPE_TIMEOUT_MS_PER_CHARACTER / 1000:g}s per character.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(), TEXT("text", "TEXT")),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=INPUT_TIMEOUT_MS,
        timeout_ms_per_character=TYPE_TIMEOUT_MS_PER_CHARACTER,
    ),
    _session(
        ("press",),
        "page.press",
        "Press a key, such as Enter, on a ref or else the focused element.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(False), TEXT("key", "KEY")),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("drag",),
        "page.drag",
        "Drag a ref onto a ref or --by DX,DY, or from --from X,Y to --to X,Y "
        "or --by DX,DY, in latest-look pixels. --hold keeps the button down "
        "for later drag --to or --by steps until drag --release. --measure "
        "X,Y,W,H reports that box's shift and turn.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        details=(
            "--from, --to and --by count pixels of the latest look, as click "
            "--at does; after look --region they count the region image's "
            "pixels, so the same --by moves a shorter way on the page. To place "
            "something where it must line up by eye: drag --from X,Y --to X,Y "
            "--hold presses, moves and keeps the button down; look, or look "
            "--region on the part that must line up; drag --by DX,DY --hold or "
            "drag --to X,Y --hold corrects while holding; drag --release lets "
            "go, which is when most pages act on the drop, and says whether the "
            "page's pixels changed in the moment after. While the button is "
            "down, other input is refused. Each move glides like a hand and "
            "lands on whole page pixels; a step under one page pixel moves one. "
            "--measure X,Y,W,H, a box of the latest look, compares that "
            "box before and after the drag, as measure does between looks, so a "
            "held step shows what it changed even where no ref changes: move a "
            "control a known amount, read the shift or turn it caused, and scale "
            "the remaining move."
        ),
        arguments=(
            REF(False),
            Argument("to_ref", ArgumentType.REF, "@REF", required=False),
            POINT("from_point", "--from"),
            POINT("to_point", "--to"),
            OPTION("by", "--by", ArgumentType.OFFSET, "DX,DY", required=False),
            FLAG("hold", "--hold"),
            FLAG("release", "--release"),
            OPTION("measure", "--measure", ArgumentType.BOX, "X,Y,W,H", required=False),
        ),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("select",),
        "page.select",
        "Choose an option in a select control.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(), TEXT("value", "VALUE")),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("scroll",),
        "page.scroll",
        "Scroll the page or a ref.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(
            REF(False),
            CHOICE("direction", "DIRECTION", ("up", "down", "left", "right")),
            Argument("pixels", ArgumentType.POSITIVE_INTEGER, "PIXELS"),
        ),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("upload",),
        "page.upload",
        "Give a file input, or the control that opens its file chooser, the file "
        "at FILE.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(REF(), Argument("file", ArgumentType.FILE, "FILE")),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("dialog", "accept"),
        "dialog.accept",
        "Accept the dialog an action left open; TEXT answers a prompt in place "
        "of its default.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        arguments=(TEXT("text", "TEXT", required=False),),
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("dialog", "dismiss"),
        "dialog.dismiss",
        "Dismiss the dialog an action left open.",
        ACT,
        after_handoff=AfterHandoff.NEEDS_REF_OR_VIEW,
        input_lane=INPUT,
        plain_result=PlainResult.ACTION_CHANGES,
        timeout_default_ms=10_000,
    ),
    _session(
        ("wait",),
        "page.wait_ref",
        "Wait until a ref is visible or hidden.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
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
    _session(
        ("wait",),
        "page.wait_url",
        "Wait until the URL matches a glob.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(
            OPTION("url_glob", "--url", ArgumentType.TEXT, "GLOB", required=True),
        ),
        timeout_default_ms=30_000,
    ),
    _session(
        ("wait",),
        "page.wait_text",
        "Wait until literal text appears.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(OPTION("text", "--text", ArgumentType.TEXT, "TEXT", required=True),),
        timeout_default_ms=30_000,
    ),
    _session(
        ("wait",),
        "page.wait_download",
        "Wait for a download an earlier action started and print where it was saved.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=(
            Argument(
                "download",
                ArgumentType.BOOLEAN,
                flags=("--download",),
                required=True,
            ),
        ),
        declared_common_options=WAIT_DOWNLOAD_OPTIONS,
        plain_result=PlainResult.LATE_DOWNLOADS,
        timeout_default_ms=30_000,
        gates=frozenset(),
        wait_timeout_detail="no late download was saved within the wait",
    ),
    _session(
        ("get", "url"),
        "page.get_url",
        "Get the current URL.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        plain_result_field="url",
        recovery_tags=frozenset({"confirm_url"}),
    ),
    _session(
        ("get", "title"),
        "page.get_title",
        "Get the current title.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        plain_result_field="title",
    ),
    _session(
        ("get", "text"),
        "page.get_text",
        "Get a ref's rendered text.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(REF(),),
        output_bound=OutputBound.CONTENT,
        output_bound_field="content",
        plain_result=PlainResult.CONTENT,
        plain_result_field="content",
    ),
    _session(
        ("get", "value"),
        "page.get_value",
        "Get a field's current value.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(REF(),),
        plain_result_field="value",
    ),
    _session(
        ("get", "attribute"),
        "page.get_attribute",
        "Get a ref's attribute.",
        OBS,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(REF(), TEXT("name", "NAME")),
        plain_result_field="value",
    ),
    _session(
        ("tab", "list"),
        "tab.list",
        "List your tabs and mark the current and private ones.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        declared_common_options=NO_TAB_OPTIONS,
        output_bound=OutputBound.LIST,
        output_bound_field="tabs",
        plain_result=PlainResult.TAB_LIST,
    ),
    _session(
        ("tab", "new"),
        "tab.new",
        "Open a new current tab; you can hold eight. --private opens a private "
        "tab, which stays private until closed.",
        ACT,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=(URL(False), FLAG("private", "--private")),
        declared_common_options=NO_TAB_OPTIONS,
        plain_result_field="tab_id",
        timeout_default_ms=10_000,
        targets_existing_tab=False,
    ),
    _session(
        ("tab", "select"),
        "tab.select",
        "Make a tab current.",
        ACT,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        plain_result_field="tab_id",
        timeout_default_ms=10_000,
    ),
    _session(
        ("tab", "close"),
        "tab.close",
        "Close a tab; closing the last leaves a blank one.",
        ACT,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(ID("tab_id", "TAB_ID"),),
        declared_common_options=NO_TAB_OPTIONS,
        timeout_default_ms=10_000,
    ),
    _session(
        ("handoff",),
        HANDOFF_OPERATION,
        "Give the tab to the person and print at once its link, or why the "
        "view cannot open; REASON says what to do in at most "
        f"{HANDOFF_REASON_CHARS} characters. It ends at takeback, at --timeout "
        f"({HANDOFF_DEFAULT_TIMEOUT_MS // 60_000} minutes by default) or if the "
        "tab closes.",
        ACT,
        after_handoff=AfterHandoff.UNGUARDED,
        arguments=(TEXT("reason", "REASON"),),
        plain_result=PlainResult.HANDOFF_STARTED,
        timeout_default_ms=HANDOFF_DEFAULT_TIMEOUT_MS,
        recovery_tags=frozenset({"hand_off"}),
    ),
    _session(
        ("takeback",),
        TAKE_BACK_OPERATION,
        "Take a handed-over tab back once the person has replied, and print "
        "how its handoff ended.",
        ACT,
        after_handoff=AfterHandoff.UNGUARDED,
        plain_result=PlainResult.HANDOFF,
        timeout_default_ms=10_000,
        gates=frozenset(),
        targets_existing_tab=False,
    ),
    _session(
        ("logs",),
        "logs.list",
        "List sanitized operational records newest first.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=LOG_ARGUMENTS,
        declared_common_options=LOG_LIST_OPTIONS,
        plain_result=PlainResult.LOG_LIST,
        gates=frozenset(),
    ),
    _session(
        ("logs", "export"),
        "logs.export",
        "Export sanitized operational records as JSON Lines.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=LOG_ARGUMENTS,
        declared_common_options=LOG_EXPORT_OPTIONS,
        plain_result=PlainResult.LOG_EXPORT,
        plain_result_field="content",
        gates=frozenset(),
    ),
    _session(
        ("request", "status"),
        "request.status",
        "Get the final outcome of an earlier request.",
        OBS,
        after_handoff=AfterHandoff.NO_TAB,
        arguments=(ID("request_id", "REQUEST_ID"),),
        declared_common_options=STATUS_OPTIONS,
        recovery_tags=frozenset({"request_status"}),
        gates=frozenset(),
    ),
    _maintenance(
        ("detection", "report"),
        "detection.report",
        "Report page load challenge and block rates per site.",
        OBS,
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
        declared_common_options=REPORT_OPTIONS,
        output_bound=OutputBound.LIST,
        output_bound_field="rows",
        plain_result=PlainResult.DETECTION_REPORT,
    ),
    _maintenance(
        ("report", "usage"),
        "usage.report",
        "Report how agents move between commands: retry loops, what follows "
        "each error, late downloads, the first action after a handoff, and "
        "which observation minted the refs used. Local only.",
        OBS,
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
        ),
        declared_common_options=REPORT_OPTIONS,
        plain_result=PlainResult.USAGE_REPORT,
    ),
    _maintenance(
        ("machine", "identity"),
        "machine.setup",
        "Show the machine identity the browser presents, measured from this "
        "machine, and apply a change while the browser is stopped.",
        ACT,
        plain_result=PlainResult.FIELD,
        plain_result_field="report",
    ),
    _maintenance(
        ("setup",),
        VIEW_SETUP_OPERATION,
        "Interactive only. Set up the live view's tailnet node when one is "
        "configured: its name, the Tailscale sign-in, the MagicDNS and HTTPS "
        "certificate checks, and its key expiry.",
        ACT,
    ),
    _maintenance(
        ("view", "status"),
        "view.status",
        "Show whether the live view can open: the mode, the tailnet node's state "
        "and key expiry, and why the view is unavailable.",
        OBS,
        plain_result=PlainResult.FIELD,
        plain_result_field="report",
    ),
    _maintenance(
        ("security", "status"),
        "security.status",
        "Show the patched Firefox version, the newest Firefox release on its "
        "line, how long it has been behind, and whether browsing is paused "
        "for a security update.",
        OBS,
        plain_result=PlainResult.SECURITY_STATUS,
    ),
    _maintenance(
        ("diagnostics", "capture", "start"),
        "diagnostics.capture.start",
        "Start a one-failure capture for at most one hour. Artifacts may contain authenticated page data.",
        ACT,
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
    _maintenance(
        ("diagnostics", "capture", "status"),
        "diagnostics.capture.status",
        "Show whether a diagnostics capture is active.",
        OBS,
        plain_result=PlainResult.CAPTURE_STATUS,
    ),
    _maintenance(
        ("diagnostics", "capture", "stop"),
        "diagnostics.capture.stop",
        "Stop the active diagnostics capture.",
        ACT,
    ),
    _maintenance(
        ("diagnostics", "capture", "purge"),
        "diagnostics.capture.purge",
        "Purge stored diagnostics artifacts.",
        ACT,
    ),
)

_COMMANDS_BY_OPERATION: Final[dict[str, Command]] = {
    command.operation: command for command in REGISTRY
}
_COMMANDS_BY_PATH: Final[dict[str, Command]] = {
    " ".join(command.path): command for command in REGISTRY
}


def command_for_path(path: str) -> Command | None:
    return _COMMANDS_BY_PATH.get(path)


def command_for_operation(operation: str) -> Command | None:

    return _COMMANDS_BY_OPERATION.get(operation)


RECOVERY_ARGUMENTS: Final[dict[str, frozenset[str]]] = {
    "confirm_url": frozenset(),
    "hand_off": frozenset(),
    "fresh_look": frozenset(),
    "fresh_read": frozenset(),
    "fresh_snapshot": frozenset(),
    "go_forward": frozenset(),
    "interactive_snapshot": frozenset({"interactive"}),
    "open_url": frozenset(),
    "request_status": frozenset(),
    "semantic_lookup": frozenset(),
}

RECOVERY_RULES: Final[dict[tuple[str, str | None], tuple[str, ...]]] = {
    ("output_too_large", "page.snapshot"): (
        "interactive_snapshot",
        "semantic_lookup",
    ),
    ("not_found", "page.find_role"): ("interactive_snapshot",),
    ("not_found", "page.find_label"): ("interactive_snapshot",),
    ("not_found", "page.find_text"): ("interactive_snapshot",),
    ("unknown_outcome", None): ("request_status",),
    ("queue_timeout", None): ("request_status",),
    ("browser_state_changed", None): ("fresh_read", "confirm_url"),
    ("stale_ref", None): ("fresh_read", "semantic_lookup"),
    ("navigation_failed", None): ("confirm_url",),
    ("invalid_target", "page.drag"): ("fresh_look",),
    ("invalid_target", "page.look"): ("fresh_look",),
    ("invalid_target", "page.match"): ("fresh_look",),
    ("invalid_target", "page.measure"): ("fresh_look",),
    ("invalid_target", "page.orient"): ("fresh_look",),
    ("invalid_target", None): ("interactive_snapshot", "semantic_lookup"),
    ("browser_unavailable", None): ("confirm_url", "fresh_snapshot"),
    ("browser_page", None): ("open_url", "go_forward"),
    ("browser_cannot_start", None): (),
    ("security_update_pending", None): (),
    ("site_blocked", None): (),
    ("challenge_needs_human", None): ("hand_off",),
    ("tab_handed_over", None): (),
}

WARNING_RECOVERY_RULES: Final[dict[str, tuple[str, ...]]] = {
    "browser_restarted": ("confirm_url", "fresh_snapshot"),
    "tabs_reclaimed": ("confirm_url", "fresh_snapshot"),
}


def error_recovery_tags(error_code: str, operation: str | None) -> tuple[str, ...]:
    return RECOVERY_RULES.get(
        (error_code, operation), RECOVERY_RULES.get((error_code, None), ())
    )


def warning_recovery_tags(code: str) -> tuple[str, ...]:
    return WARNING_RECOVERY_RULES.get(code, ())


def commands_for_recovery_tags(tags: Iterable[str]) -> tuple[Command, ...]:
    selected = tuple(dict.fromkeys(tags))
    return tuple(
        command
        for tag in selected
        for command in REGISTRY
        if command.audience is Audience.MODEL and tag in command.recovery_tags
    )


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
CONSENT_WALL_WAIT_SECONDS: Final = 10.0
BROWSER_IDLE_STOP_SECONDS: Final = 30 * 60
PRIVATE_BROWSER_IDLE_STOP_SECONDS: Final = 60
SESSION_TABS_RECLAIM_SECONDS: Final = 30 * 60
SESSION_FORGET_SECONDS: Final = 24 * 60 * 60


@dataclass(frozen=True)
class ChangeReportLimits:
    max_elements: int
    max_text_chars: int
    max_dialogs: int
    max_new_tabs: int
    max_tracked_refs: int
    max_geometry_rows: int
    quiet_ms: int
    settle_ms: int
    observe_ms: int
    near_px: int
    animation_ms: int


CHANGE_REPORT_LIMITS: Final = ChangeReportLimits(
    max_elements=20,
    max_text_chars=120,
    max_dialogs=3,
    max_new_tabs=3,
    max_tracked_refs=200,
    max_geometry_rows=10,
    quiet_ms=150,
    settle_ms=2_000,
    observe_ms=3_000,
    near_px=48,
    animation_ms=1_000,
)


READ_REF_LIMIT: Final = 100
MODAL_RELEASE_MS: Final = 2_000
CONSENT_HANDLER_QUIET_MS: Final = 2_500
CONSENT_HANDLER_WAIT_MS: Final = 12_000
TARGET_READY_GRACE_MS: Final = 3_000
MAIN_TEXT_WAIT_MS: Final = 4_000
MAIN_TEXT_IDLE_MS: Final = 1_000
MAIN_TEXT_DEADLINE_RESERVE_MS: Final = 5_000
DOWNLOAD_START_WAIT_MS: Final = 5_000
LATE_DOWNLOAD_FINISH_MS: Final = 10 * 60_000
MODAL_POLL_MS: Final = 100
LOOK_MAX_EDGE: Final = 1280
LOOK_MAX_ZOOM: Final = 4.0
LOOK_ZOOM_EDGE: Final = 640
LOOK_CLICKABLE_LIMIT: Final = 60


def commands_for(audience: Audience) -> tuple[Command, ...]:
    return tuple(command for command in REGISTRY if command.audience is audience)
