from __future__ import annotations

import contextlib
import io
import json
import os
import signal
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import date, datetime
from types import MappingProxyType
from typing import Final, TextIO, cast

from .client import ClientOperationError, ClientResult
from .client import dispatch as dispatch_client
from .diagnostics import DebugEventType, DebugTrace
from .download_claims import LATE_DOWNLOADS_KEY
from .downloads import DOWNLOAD_MAX_BYTES, DownloadFailure
from .driver import LOADING_KEY, RELEASE_WATCH_SECONDS, ScrollStop
from .page_text import PageText
from .reference import (
    dismissed_notice,
    format_recovery,
    format_warning,
    modal_notice,
    page_text_notice,
    unanswered_dialog_notice,
)
from .registry import (
    COMMON_ARGUMENTS,
    REGISTRY,
    SHARED_OPTION_SUMMARIES,
    VIEW_SETUP_OPERATION,
    Argument,
    ArgumentType,
    Audience,
    Command,
    PlainResult,
    command_for_operation,
)
from .shown_documents import DOCUMENT_KIND
from .uploads import read_upload
from .view_setup import (
    NO_HELPER,
    interactive_refusal,
    run_tailnet_setup,
    tailnet_helper,
    unrunnable_helper,
)

FORMER_NAME: Final = "live-web"
FORMER_NAME_ENDS: Final = date(2026, 11, 25)
HELP_COMMAND: Final = "help"
HELP_FLAGS: Final = frozenset({"-h", "--help"})
HELP_SYNTAX: Final = f"betake {HELP_COMMAND} [COMMAND...]"
SECURITY_STATUS_FIELDS: Final = (
    "line",
    "running_version",
    "newest_version",
    "behind_since",
    "hours_behind",
    "tolerance_hours_left",
    "warning",
    "warning_reason",
    "exploited",
    "unknown",
    "checked_at",
)


class OperationError(Exception):
    def __init__(
        self,
        code: str,
        failure: str,
        request_id: str | None = None,
        warnings: tuple[Mapping[str, object], ...] = (),
        debug: DebugTrace | None = None,
    ) -> None:
        super().__init__(failure)
        self.code = code
        self.failure = failure
        self.request_id = request_id
        self.warnings = warnings
        self.debug = debug


@dataclass(frozen=True)
class ParsedCommand:
    command: Command
    arguments: Mapping[str, object]
    json: bool = False
    debug: bool = False

    @property
    def operation(self) -> str:
        return self.command.operation


def _parse_positionals(
    arguments: Sequence[Argument], raw_values: Sequence[str]
) -> dict[str, object]:
    matches: list[dict[str, object]] = []
    refused_urls: list[str] = []

    def visit(argument_index: int, value_index: int, parsed: dict[str, object]) -> None:
        if argument_index == len(arguments):
            if value_index == len(raw_values):
                matches.append(parsed.copy())
            return
        argument = arguments[argument_index]
        if value_index < len(raw_values):
            try:
                value = argument.parse_cli_value(raw_values[value_index])
            except ValueError as error:
                if argument.kind is ArgumentType.URL:
                    refused_urls.append(str(error))
            else:
                parsed[argument.name] = value
                visit(argument_index + 1, value_index + 1, parsed)
                parsed.pop(argument.name)
        if not argument.required:
            visit(argument_index + 1, value_index, parsed)

    visit(0, 0, {})
    if not matches and refused_urls:
        raise ValueError(refused_urls[0])
    if not matches:
        raise ValueError("positional arguments do not match the command syntax")
    return matches[0]


def _parse_candidate(command: Command, tokens: Sequence[str]) -> ParsedCommand:
    declared_options = [
        argument for argument in command.arguments if argument.is_option
    ]
    declared_options.extend(
        COMMON_ARGUMENTS[option] for option in command.accepted_common_options
    )
    option_by_flag = {
        flag: argument for argument in declared_options for flag in argument.flags
    }
    positionals = [argument for argument in command.arguments if not argument.is_option]

    raw_options: dict[str, str | bool] = {}
    raw_positionals: list[str] = []
    index = 0
    options_enabled = True
    while index < len(tokens):
        token = tokens[index]
        if options_enabled and token == "--":
            options_enabled = False
            index += 1
            continue
        if options_enabled and token.startswith("-"):
            argument = option_by_flag.get(token)
            if argument is None:
                raise ValueError(f"unrecognized option: {token}")
            if argument.name in raw_options:
                raise ValueError(f"option used more than once: {token}")
            if argument.kind is ArgumentType.BOOLEAN:
                raw_options[argument.name] = True
                index += 1
                continue
            if index + 1 >= len(tokens):
                raise ValueError(f"option requires a value: {token}")
            if tokens[index + 1] == "--":
                if index + 2 >= len(tokens):
                    raise ValueError(f"option requires a value: {token}")
                raw_options[argument.name] = tokens[index + 2]
                options_enabled = False
                index += 3
                continue
            if (
                tokens[index + 1].startswith("-")
                and tokens[index + 1] != "-"
                and argument.kind is not ArgumentType.OFFSET
            ):
                raise ValueError(f"option requires a value: {token}")
            raw_options[argument.name] = tokens[index + 1]
            index += 2
            continue
        raw_positionals.append(token)
        index += 1

    variadic = next(
        (argument for argument in positionals if argument.is_variadic), None
    )
    if variadic is not None:
        assert variadic.max_items is not None
        if not 1 <= len(raw_positionals) <= variadic.max_items:
            raise ValueError(f"arguments do not match {command.syntax}")
        values: dict[str, object] = {
            variadic.name: [variadic.parse_cli_value(raw) for raw in raw_positionals]
        }
    else:
        minimum = sum(argument.required for argument in positionals)
        if len(raw_positionals) < minimum or len(raw_positionals) > len(positionals):
            raise ValueError(f"arguments do not match {command.syntax}")
        values = _parse_positionals(positionals, raw_positionals)

    for argument in declared_options:
        if argument.name in raw_options:
            raw = raw_options[argument.name]
            values[argument.name] = (
                True
                if argument.kind is ArgumentType.BOOLEAN
                else argument.parse_cli_value(str(raw))
            )
        elif argument.required:
            raise ValueError(f"required option missing: {argument.flags[0]}")

    json_mode = bool(values.pop("json", False))
    debug_mode = bool(values.pop("debug", False))
    for argument in positionals:
        if argument.kind is ArgumentType.FILE and argument.name in values:
            values[argument.name] = read_upload(str(values[argument.name]))
    command.validate_wire_arguments(values)
    return ParsedCommand(
        command,
        MappingProxyType(command.arguments_with_defaults(values)),
        json_mode,
        debug_mode,
    )


def parse_command(argv: Sequence[str]) -> ParsedCommand:

    tokens = list(argv)
    if not tokens:
        raise ValueError("a command is required")

    candidates = [
        command
        for command in REGISTRY
        if len(tokens) >= len(command.path)
        and tuple(tokens[: len(command.path)]) == command.path
    ]
    if not candidates:
        raise ValueError(f"unknown command: {' '.join(tokens)}")

    longest = max(len(command.path) for command in candidates)
    candidates = [command for command in candidates if len(command.path) == longest]
    successes: list[ParsedCommand] = []
    failures: list[str] = []
    for command in candidates:
        try:
            successes.append(_parse_candidate(command, tokens[len(command.path) :]))
        except ValueError as error:
            failures.append(str(error))
    if len(successes) == 1:
        return successes[0]
    if len(successes) > 1:
        raise ValueError("arguments match more than one command form")
    expected = " or ".join(command.syntax for command in candidates)
    detail = failures[0] if len(failures) == 1 else f"arguments do not match {expected}"
    raise ValueError(detail)


def render_help(prefix: Sequence[str] = ()) -> str:

    path = tuple(prefix)
    maintenance_roots = {
        command.path[0]
        for command in REGISTRY
        if command.audience is Audience.MAINTENANCE
    }
    audience = (
        Audience.MAINTENANCE
        if path and path[0] in maintenance_roots
        else Audience.MODEL
    )
    commands = [
        command
        for command in REGISTRY
        if command.audience is audience
        and (not path or command.path[: len(path)] == path)
    ]
    if not commands:
        raise ValueError(f"unknown help topic: {' '.join(path)}")

    heading = "Maintenance commands" if audience is Audience.MAINTENANCE else "Commands"
    lines = [
        "Usage:",
        f"  betake {' '.join(path)} COMMAND [ARGS] [OPTIONS]"
        if path
        else "  betake COMMAND [ARGS] [OPTIONS]",
        f"  {HELP_SYNTAX}",
        "",
        f"{heading}:",
    ]
    for command in commands:
        syntax = (
            command.listed_syntax()
            if audience is Audience.MODEL
            else command.accepted_syntax()
        )
        lines.append(f"  {syntax}")
        lines.append(f"      {command.summary}")
        if command.details and command.path == path:
            lines.append(f"      {command.details}")
    if audience is Audience.MODEL:
        lines.extend(["", "Options:", *_shared_option_lines(commands)])
        lines.extend(["", "Durations use ms, s, m, or h units."])
    return "\n".join(lines) + "\n"


def _shared_option_lines(commands: Sequence[Command]) -> list[str]:
    lines = []
    for option, summary in SHARED_OPTION_SUMMARIES.items():
        lacking = list(
            dict.fromkeys(
                " ".join(command.path)
                for command in commands
                if option not in command.accepted_common_options
            )
        )
        if len(lacking) == len({command.path for command in commands}):
            continue
        argument = COMMON_ARGUMENTS[option]
        usage = " ".join(filter(None, (argument.flags[0], argument.metavar)))
        line = f"  {usage}  {summary}"
        if lacking:
            line += f" Not on {', '.join(lacking)}."
        lines.append(line)
    return lines


def _help_topic(argv: Sequence[str]) -> tuple[str, ...] | None:
    if argv[:1] == [HELP_COMMAND]:
        return _help_prefix([token for token in argv[1:] if token not in HELP_FLAGS])
    for index, token in enumerate(argv):
        if token == "--":
            return None
        if token in HELP_FLAGS:
            return _help_prefix(argv[:index])
    return None


def _help_prefix(tokens: Sequence[str]) -> tuple[str, ...]:
    for command in sorted(REGISTRY, key=lambda item: len(item.path), reverse=True):
        if tuple(tokens[: len(command.path)]) == command.path:
            return command.path
    return tuple(tokens)


def stderr_discarded(descriptor: int = 2) -> bool | None:
    try:
        stderr = os.fstat(descriptor)
        null = os.stat(os.devnull)
    except OSError:
        return None
    return (stderr.st_dev, stderr.st_ino) == (null.st_dev, null.st_ino)


def usage_context() -> dict[str, object]:
    from .skill import skill_hash

    discarded = stderr_discarded()
    return {
        "skill_hash": skill_hash(),
        **({} if discarded is None else {"stderr_discarded": discarded}),
    }


def _default_dispatch(command: ParsedCommand) -> ClientResult:
    try:
        return dispatch_client(command, usage_context())
    except ClientOperationError as error:
        raise OperationError(
            error.code,
            error.detail,
            error.request_id,
            error.warnings,
            error.debug,
        ) from error


def _warning_message(warning: Mapping[str, object]) -> str:
    code = warning.get("code")
    detail = warning.get("detail")
    if not isinstance(code, str) or not isinstance(detail, str):
        raise RuntimeError("broker returned an invalid warning")  # noqa: TRY004
    return format_warning(code, detail)


def _render_debug(trace: DebugTrace, err: TextIO) -> None:
    err.write(f"debug\t{trace.trace_id}\n")
    for event in trace.events:
        if event.type is DebugEventType.REQUEST:
            assert event.phase is not None
            fields = ["debug", event.type.value, event.phase.value]
            if event.outcome is not None:
                fields.append(event.outcome.value)
            if event.error_code is not None:
                fields.append(event.error_code)
        elif event.type is DebugEventType.DIAGNOSTIC:
            assert event.stage is not None and event.cause is not None
            fields = ["debug", event.type.value, event.stage.value, event.cause.value]
        else:
            assert event.phase is not None
            fields = ["debug", event.type.value, event.phase.value]
        err.write("\t".join(fields) + "\n")
    if trace.truncated:
        err.write("debug\ttruncated\n")


def _render_truncation(result: Mapping[str, object], err: TextIO) -> None:
    if result.get("truncated") is not True:
        return
    returned_bytes = result.get("returned_bytes")
    total_bytes = result.get("total_bytes")
    recovery = result.get("recovery")
    if (
        not isinstance(returned_bytes, int)
        or isinstance(returned_bytes, bool)
        or not isinstance(total_bytes, int)
        or isinstance(total_bytes, bool)
        or not isinstance(recovery, list)
        or not all(isinstance(item, str) and item for item in recovery)
    ):
        raise RuntimeError("broker returned invalid truncation metadata")
    err.write(
        f"output_truncated: returned {returned_bytes} of {total_bytes} UTF-8 bytes\n"
    )
    if recovery:
        err.write("Try:\n")
        err.writelines(f"  {invocation}\n" for invocation in recovery)


def _render_next_steps(result: Mapping[str, object], out: TextIO) -> None:
    recovery = result.get("recovery")
    if not isinstance(recovery, list) or not all(
        isinstance(item, str) and item for item in recovery
    ):
        raise RuntimeError("broker returned invalid next steps")
    out.write("Next:\n")
    out.writelines(f"  {invocation}\n" for invocation in recovery)


_RETURNED_TAB_FIELDS: Final = ("outcome", "tab_id", "url", "title")


def _render_view_fallback(result: Mapping[str, object], out: TextIO) -> None:
    detail = result.get("view_fallback_detail")
    if isinstance(detail, str):
        out.write(f"view_fallback: {detail}\n")


def _render_handoff_started(result: Mapping[str, object], out: TextIO) -> None:
    entry = "link" if "link" in result else "unavailable"
    fields = ("tab_id", entry, "ends", "next")
    values = [result.get(field) for field in fields]
    viewing = result.get("viewing")
    if not all(isinstance(value, str) for value in values) or not isinstance(
        viewing, bool
    ):
        raise RuntimeError("broker returned an invalid handoff result")
    tab_id, opening, ends, next_step = values
    if result.get("already_handed_over") is True:
        out.write("already handed over: this is that handoff; nothing new started\n")
    out.write(f"tab_id: {tab_id}\n{entry}: {opening}\nends: {ends}\n")
    out.write(f"view open: {'yes' if viewing else 'no'}\n")
    warning = result.get("view_warning")
    if isinstance(warning, str):
        out.write(f"view_warning: {warning}\n")
    _render_view_fallback(result, out)
    take_back = result.get("take_back")
    again = result.get("handoff_again")
    if not isinstance(take_back, str) or not (again is None or isinstance(again, str)):
        raise RuntimeError("broker returned invalid next steps")
    out.write(f"Next: {next_step}.\n")
    if again is not None:
        out.write(f"Once they say the view is fixed: {again}\n")
    out.write(f"Only after the person replies: {take_back}\n")


def _render_log_continuation(result: Mapping[str, object], err: TextIO) -> None:
    if result.get("cursor_expired") is True:
        retained_range = result.get("retained_range")
        oldest = (
            retained_range.get("oldest_sequence")
            if isinstance(retained_range, Mapping)
            else None
        )
        if not isinstance(oldest, int) or isinstance(oldest, bool):
            raise RuntimeError("broker returned invalid expired-cursor metadata")
        err.write(f"cursor_expired: oldest retained sequence is {oldest}\n")
    next_before = result.get("next_before")
    recovery = result.get("recovery")
    if next_before is None and recovery is None:
        return
    if (
        not isinstance(next_before, int)
        or isinstance(next_before, bool)
        or next_before <= 0
        or not isinstance(recovery, list)
        or not all(isinstance(item, str) and item for item in recovery)
    ):
        raise RuntimeError("broker returned invalid log continuation metadata")
    err.write("More records:\n")
    err.writelines(f"  {invocation}\n" for invocation in recovery)


def _render_detection_report(result: Mapping[str, object], out: TextIO) -> None:
    rows = result.get("rows")
    launches = result.get("launches")
    if not isinstance(rows, list) or not isinstance(launches, list):
        raise RuntimeError(  # noqa: TRY004
            "broker returned an invalid detection report result"
        )
    for row in rows:
        if not isinstance(row, Mapping):
            raise RuntimeError(  # noqa: TRY004
                "broker returned an invalid detection report result"
            )
        classes = row.get("classes")
        vendors = row.get("vendors")
        rate = row.get("non_ok_rate")
        if (
            not isinstance(row.get("site"), str)
            or not isinstance(row.get("loads"), int)
            or not isinstance(rate, (int, float))
            or not isinstance(classes, Mapping)
            or not isinstance(vendors, Mapping)
        ):
            raise RuntimeError(  # noqa: TRY004
                "broker returned an invalid detection report result"
            )
        counts = ",".join(f"{name}={count}" for name, count in classes.items())
        named = ",".join(f"{name}={count}" for name, count in vendors.items())
        out.write(
            f"{row['site']}\t{row['loads']}\t{rate:.1%}\t{counts or '-'}"
            f"\t{named or '-'}\t{row.get('launch', '-')}\n"
        )
    for launch in launches:
        if not isinstance(launch, Mapping):
            raise RuntimeError(  # noqa: TRY004
                "broker returned an invalid detection report result"
            )
        addons = launch.get("addons")
        if not isinstance(addons, list):
            raise RuntimeError(  # noqa: TRY004
                "broker returned an invalid detection report result"
            )
        out.write(
            f"launch {launch.get('launch')}\t{launch.get('browser_mode')}"
            f"\t{launch.get('browser_build')}\t{','.join(map(str, addons)) or '-'}"
            f"\t{launch.get('identity_digest')}\n"
        )
    cooldowns = cast("Sequence[Mapping[str, object]]", result.get("cooldowns", ()))
    out.writelines(
        f"cooldown\t{cooldown['site']}\t{cooldown['level']}\t{cooldown['reopens_at']}\n"
        for cooldown in cooldowns
    )
    pacing = cast("Sequence[Mapping[str, object]]", result.get("pacing", ()))
    out.writelines(
        f"pacing\t{waited['site']}\t{waited['waits']}\t{waited['wait_ms']}\n"
        for waited in pacing
    )


def _command_name(operation: object) -> str:
    command = command_for_operation(operation) if isinstance(operation, str) else None
    return "-" if command is None else " ".join(command.path)


def _counted(bucket: object, noun: str) -> str:
    return f"{bucket} {noun}" if bucket == "1" else f"{bucket} {noun}s"


def _outcome_phrase(outcome: object, error_code: object) -> str:
    if outcome == "succeeded":
        return "succeeded"
    return f"{outcome} {error_code}" if error_code else str(outcome)


_HINT_PHRASES: Final[Mapping[object, str]] = {
    "yes": "followed the hint",
    "no": "did not follow the hint",
    "n/a": "no hint shown",
    "unknown": "hint unknown",
}
_STDERR_PHRASES: Final[Mapping[object, str]] = {
    "yes": "stderr discarded",
    "no": "stderr kept",
    "unknown": "stderr unknown",
}
_USAGE_SECTIONS: Final[
    Mapping[str, tuple[str, Callable[[Mapping[str, object]], str]]]
] = {
    "loops": (
        "retry loops",
        lambda row: (
            f"{row['kind']} commands failed {row['error_code'] or 'without a code'} "
            f"3+ times in a row"
        ),
    ),
    "after_error": (
        "after an error, the next command on the tab",
        lambda row: (
            f"{_command_name(row['operation'])} failed {row['error_code'] or '-'}, "
            f"then {_command_name(row['next_operation'])} "
            f"{_outcome_phrase(row['next_outcome'], row['next_error_code'])}, "
            f"{_HINT_PHRASES.get(row['hint_followed'], '-')}"
        ),
    ),
    "recovery": (
        "tries until a command of the same kind succeeded",
        lambda row: (
            f"{row['kind']} after {row['error_code'] or '-'}: {row['tries']} tries, "
            f"then {_command_name(row['recovered_by'])} succeeded after "
            f"{_command_name(row['preceded_by'])}"
        ),
    ),
    "flags": (
        "result flags",
        lambda row: (
            f"{_command_name(row['operation']) if row['operation'] else 'no action'}: "
            f"{str(row['flag']).replace('_', ' ')}"
        ),
    ),
    "handoff": (
        "first successful action after a handoff",
        lambda row: (
            f"{_command_name(row['first_action'])} after {row['gap']}, "
            f"{_counted(row['refused'], 'action')} refused before it"
        ),
    ),
    "refs": (
        "refs used, by the command that minted them",
        lambda row: (
            f"{_command_name(row['operation'])} with a ref from "
            f"{_command_name(row['ref_origin'])} "
            f"{_counted(row['ref_age'], 'command')} back: "
            f"{_outcome_phrase(row['outcome'], row['error_code'])}"
        ),
    ),
    "sites": (
        "failures by site (local only)",
        lambda row: (
            f"{row['site']}: {_command_name(row['operation'])} "
            f"{_outcome_phrase(row['outcome'], row['error_code'])}"
        ),
    ),
    "gaps": (
        "time since the previous command",
        lambda row: (
            f"{row['gap']}, {_STDERR_PHRASES.get(row['stderr_discarded'], '-')}"
        ),
    ),
    "skills": (
        "commands by betake version and skill",
        lambda row: f"betake {row['betake_version']}, skill {row['skill_hash']}",
    ),
}


def _render_usage_report(result: Mapping[str, object], out: TextIO) -> None:
    sections = result.get("sections")
    days = result.get("days")
    if not isinstance(sections, list) or not isinstance(days, int):
        raise RuntimeError("broker returned an invalid usage report result")  # noqa: TRY004
    shown = False
    for section in sections:
        rows = section.get("rows") if isinstance(section, Mapping) else None
        if not isinstance(section, Mapping) or not isinstance(rows, list):
            raise RuntimeError("broker returned an invalid usage report result")  # noqa: TRY004
        name = section.get("name")
        known = _USAGE_SECTIONS.get(name) if isinstance(name, str) else None
        if known is None or not rows:
            continue
        title, describe = known
        out.write(f"{title}\n")
        for row in rows:
            if not isinstance(row, Mapping) or not isinstance(row.get("count"), int):
                raise RuntimeError("broker returned an invalid usage report result")  # noqa: TRY004
            try:
                line = describe(row)
            except KeyError as error:
                raise RuntimeError(
                    "broker returned an invalid usage report result"
                ) from error
            out.write(f"  {line}: {row['count']}\n")
        shown = True
    if not shown:
        out.write(f"no commands recorded in the last {days} days\n")


def _quoted(value: object) -> str:
    return "" if value is None else " " + json.dumps(value, ensure_ascii=False)


def _mappings(result: Mapping[str, object], key: str) -> list[Mapping[str, object]]:
    rows = result.get(key, [])
    if not isinstance(rows, list) or not all(isinstance(row, Mapping) for row in rows):
        raise RuntimeError("broker returned an invalid action result")
    return rows


_UNTOLD_CHANGES: Final = MappingProxyType({"appeared": "new", "disappeared": "gone"})


def _render_element_changes(
    result: Mapping[str, object], key: str, marker: str, out: TextIO
) -> None:
    for row in _mappings(result, key):
        public_ref = row.get("ref")
        role = row.get("role")
        name = row.get("name")
        among = row.get("among", 1)
        if (
            not isinstance(role, str)
            or (public_ref is not None and not isinstance(public_ref, str))
            or (name is not None and not isinstance(name, str))
            or type(among) is not int
        ):
            raise RuntimeError("broker returned an invalid action result")
        prefix = f"{public_ref} " if public_ref else ""
        untold = (
            f" (cannot tell which of {among} is {_UNTOLD_CHANGES[key]})"
            if among > 1
            else ""
        )
        out.write(f"{marker} {prefix}{role}{_quoted(name)}{untold}\n")
    more = result.get(f"more_{key}")
    if more is not None:
        if not isinstance(more, int) or isinstance(more, bool):
            raise RuntimeError("broker returned an invalid action result")
        out.write(f"{marker} {more} more {key}\n")


def _integer_pair(value: object) -> tuple[int, int]:
    if (
        not isinstance(value, list)
        or len(value) != 2
        or not all(type(item) is int for item in value)
    ):
        raise RuntimeError("broker returned an invalid action result")
    return value[0], value[1]


def _scroll_steps(value: object) -> str:
    dx, dy = _integer_pair(value)
    return " and ".join(
        f"{direction} {abs(distance)} px"
        for distance, direction in (
            (dy, "down" if dy > 0 else "up"),
            (dx, "right" if dx > 0 else "left"),
        )
        if distance
    )


def _more(result: Mapping[str, object], key: str) -> int | None:
    more = result.get(f"more_{key}")
    if more is not None and (not isinstance(more, int) or isinstance(more, bool)):
        raise RuntimeError("broker returned an invalid action result")
    return more


_SCROLL_EDGES: Final = MappingProxyType(
    {"up": "top", "down": "bottom", "left": "left edge", "right": "right edge"}
)


def _scroll_outcome(scroll: object, reported: bool) -> str | None:
    if not isinstance(scroll, Mapping):
        raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
    direction, moved = scroll.get("direction"), scroll.get("moved")
    asked, stop = scroll.get("asked"), scroll.get("stop")
    if (
        direction not in _SCROLL_EDGES
        or type(moved) is not int
        or (stop is not None and type(asked) is not int)
        or stop not in (None, *ScrollStop)
    ):
        raise RuntimeError("broker returned an invalid action result")
    if stop is None:
        return None if reported else f"scrolled {direction} {moved} px"
    edge = _SCROLL_EDGES[cast("str", direction)]
    if stop == ScrollStop.UNSCROLLABLE:
        reason = "nothing there can scroll"
    elif stop == ScrollStop.EDGE:
        reason = f"{'reached' if moved else 'already at'} the {edge}"
    else:
        reason = "it stopped scrolling" if moved else "the wheel moved nothing"
    if not moved:
        return f"did not scroll {direction}: {reason}"
    return f"scrolled {direction} {moved} of {asked} px: {reason}"


def _out_of_step_lines(result: Mapping[str, object], unit: str) -> dict[str, list[str]]:
    lines: dict[str, list[str]] = {}
    for row in _mappings(result, "out_of_step"):
        ref, times = row.get("ref"), row.get("times")
        if not isinstance(ref, str) or type(times) not in (int, float):
            raise RuntimeError("broker returned an invalid action result")
        dx, dy = _integer_pair(row.get("by"))
        px, py = _integer_pair(row.get("pointer"))
        cx, cy = _integer_pair(row.get("correct_by"))
        line = (
            f"moved {dx:+},{dy:+} {unit}, {times:.2f} times the pointer's "
            f"{px:+},{py:+}; drag --by {cx:+},{cy:+} --hold to make that {px:+},{py:+}"
        )
        lines.setdefault(line, []).append(ref)
    return lines


def _render_geometry_changes(result: Mapping[str, object], out: TextIO) -> None:
    scrolled = result.get("scrolled")
    if scrolled is not None:
        out.write(f"page scrolled {_scroll_steps(scrolled)}\n")
    areas = _mappings(result, "scrolled_within")
    for row in areas:
        if not isinstance(row.get("ref"), str):
            raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
        out.write(
            f"scroll area holding {row['ref']} scrolled {_scroll_steps(row.get('by'))}\n"
        )
    scroll = result.get("scroll")
    outcome = (
        None
        if scroll is None
        else _scroll_outcome(scroll, scrolled is not None or bool(areas))
    )
    if outcome is not None:
        out.write(outcome + "\n")
    if (
        scrolled is not None
        or areas
        or (isinstance(scroll, Mapping) and scroll.get("moved"))
    ):
        out.write("points from the previous page image no longer apply\n")
    zoom = result.get("zoom")
    if zoom is not None and type(zoom) not in (int, float):
        raise RuntimeError("broker returned an invalid action result")
    unit = "px" if zoom is None else "image px"
    out_of_step = _out_of_step_lines(result, unit)
    shifts: dict[tuple[int, int], list[str]] = {}
    for row in _mappings(result, "moved"):
        moved_ref = row.get("ref")
        if not isinstance(moved_ref, str):
            raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
        by = _integer_pair(row.get("by"))
        onto = row.get("onto")
        if any(moved_ref in refs for refs in out_of_step.values()):
            continue
        if onto is None:
            shifts.setdefault(by, []).append(moved_ref)
            continue
        role, name = row.get("role"), row.get("name")
        if (
            not isinstance(onto, str)
            or not isinstance(role, str)
            or (name is not None and not isinstance(name, str))
        ):
            raise RuntimeError("broker returned an invalid action result")
        out.write(f"{moved_ref} {role}{_quoted(name)} moved onto {onto}\n")
    out.writelines(
        f"{' '.join(refs)} moved by {dx:+},{dy:+} {unit}\n"
        for (dx, dy), refs in shifts.items()
    )
    out.writelines(f"{' '.join(refs)} {line}\n" for line, refs in out_of_step.items())
    more = _more(result, "moved")
    if more is not None:
        out.write(f"{more} more moved\n")
    for row in _mappings(result, "resized"):
        if not isinstance(row.get("ref"), str):
            raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
        width, height = _integer_pair(row.get("from"))
        new_width, new_height = _integer_pair(row.get("to"))
        out.write(
            f"{row['ref']} resized from {width}x{height} "
            f"to {new_width}x{new_height} {unit}\n"
        )
    more = _more(result, "resized")
    if more is not None:
        out.write(f"{more} more resized\n")


def _render_saved(result: Mapping[str, object], out: TextIO) -> None:
    path, name, kind = result.get("path"), result.get("name"), result.get("type")
    size, media, source = result.get("size"), result.get("kind"), result.get("source")
    loaded, final_url = result.get("loaded"), result.get("final_url")
    if (
        isinstance(path, str)
        and isinstance(name, str)
        and isinstance(kind, str)
        and type(size) is int
        and media == DOCUMENT_KIND
        and isinstance(final_url, str)
    ):
        out.write(f"saved: {path}{_quoted(name)} {kind} {size} bytes\n")
        out.write(f"{media} from {final_url}\n")
        return
    if (
        not isinstance(path, str)
        or not isinstance(name, str)
        or not isinstance(kind, str)
        or type(size) is not int
        or not isinstance(media, str)
        or (source is not None and not isinstance(source, str))
        or not isinstance(loaded, bool)
    ):
        raise RuntimeError("broker returned an invalid saved media result")
    out.write(f"saved: {path}{_quoted(name)} {kind} {size} bytes\n")
    origin = (
        f"from {source}"
        if source is not None
        else "as drawn"
        if media == "canvas"
        else "from the page's markup"
    )
    note = "; loaded for this save" if loaded else ""
    out.write(f"{media} {origin}{note}\n")


def _render_image(result: Mapping[str, object], out: TextIO) -> None:
    path, width, height = result.get("path"), result.get("width"), result.get("height")
    zoom, public_ref = result.get("zoom"), result.get("ref")
    region, enlarged = result.get("region"), result.get("enlarged")
    if (
        not isinstance(path, str)
        or type(width) is not int
        or type(height) is not int
        or type(zoom) not in (int, float)
        or (public_ref is not None and not isinstance(public_ref, str))
        or (region is None) != (enlarged is None)
        or (
            region is not None
            and (
                not isinstance(region, list)
                or len(region) != 4
                or not all(type(item) is int for item in region)
                or type(enlarged) not in (int, float)
            )
        )
    ):
        raise RuntimeError("broker returned an invalid image result")
    points = (
        "points without a ref"
        if public_ref is None
        else f"points and offsets for {public_ref}"
    )
    plain = (
        "the page's plain look" if public_ref is None else f"{public_ref}'s plain look"
    )
    out.write(f"{path}\n")
    if region is None:
        scaled = "" if zoom == 1 else f" at {zoom:g}x the page's size"
        region_syntax = (
            "look --region" if public_ref is None else (f"look {public_ref} --region")
        )
        out.write(
            f"image {width}x{height}: plain look of {public_ref or 'the page'}"
            f"{scaled}; {points} and {region_syntax} use this image's pixels\n"
        )
    else:
        x, y, region_width, region_height = cast("list[int]", region)
        out.write(
            f"image {width}x{height}: region {x},{y},{region_width},{region_height}"
            f" of {plain}, enlarged {enlarged:g}x; {points} use this image's pixels;"
            " --region still uses the plain look's pixels\n"
        )
    for row in _mappings(result, "refs"):
        listed, role, name = row.get("ref"), row.get("role"), row.get("name")
        box = row.get("box")
        if (
            not isinstance(listed, str)
            or not isinstance(role, str)
            or (name is not None and not isinstance(name, str))
            or not isinstance(box, list)
            or len(box) != 4
            or not all(type(item) is int for item in box)
        ):
            raise RuntimeError("broker returned an invalid image result")
        x, y, box_width, box_height = box
        out.write(
            f"{listed} {role}{_quoted(name)} at {x},{y} size {box_width}x{box_height}\n"
        )


def _pixel_box(value: object) -> tuple[int, int, int, int]:
    if (
        not isinstance(value, list)
        or len(value) != 4
        or not all(type(item) is int for item in value)
    ):
        raise RuntimeError("broker returned an invalid pixel box")
    x, y, width, height = cast("list[int]", value)
    return x, y, width, height


def _render_image_matches(result: Mapping[str, object], out: TextIO) -> None:
    templates = _mappings(result, "templates")
    several = len(templates) > 1
    if several:
        out.write("in pixels of the latest look:\n")
    centres: list[list[str]] = []
    for number, template in enumerate(templates, start=1):
        x, y, width, height = _pixel_box(template.get("box"))
        out.write(
            f"box {number} at {x},{y} size {width}x{height}\n"
            if several
            else f"in pixels of the latest look: box at {x},{y} size {width}x{height}\n"
        )
        matches = _mappings(template, "matches")
        if not matches:
            out.write("nothing else matches the box\n")
        centres.append([])
        for rank, match in enumerate(matches, start=1):
            found_x, found_y, found_width, found_height = _pixel_box(match.get("box"))
            centre = f"{found_x + found_width // 2},{found_y + found_height // 2}"
            centres[-1].append(centre)
            out.write(f"{rank}. {_match_text(match, centre, x, y)}\n")
    picks = result.get("picks")
    if picks is None:
        return
    if not isinstance(picks, list) or len(picks) != len(centres):
        raise RuntimeError("broker returned an invalid match result")
    chosen = []
    for index, places in zip(cast("list[object]", picks), centres, strict=True):
        if type(index) is not int or not 0 <= index < len(places):
            raise RuntimeError("broker returned an invalid match result")
        chosen.append(places[index])
    out.write(f"best distinct places, in box order: {'; '.join(chosen)}\n")


def _match_text(match: Mapping[str, object], centre: str, x: int, y: int) -> str:
    found_x, found_y, _width, _height = _pixel_box(match.get("box"))
    score = match.get("score")
    if type(score) not in (int, float):
        raise RuntimeError("broker returned an invalid match result")
    if "turned" not in match:
        return (
            f"at {found_x},{found_y}, centre {centre}, offset {found_x - x},"
            f"{found_y - y} from the box, score {score:g}"
        )
    turned, scale, standout = (
        match.get("turned"),
        match.get("scale"),
        match.get("standout"),
    )
    if not all(type(value) in (int, float) for value in (turned, scale, standout)):
        raise RuntimeError("broker returned an invalid match result")
    degrees = cast("float", turned)
    direction = "clockwise" if degrees >= 0 else "anticlockwise"
    return (
        f"centre {centre}, turned {abs(degrees):g}° {direction}, {scale:g}x the "
        f"box's size, score {score:g}, stands out {standout:g}"
    )


def _render_round_turns(result: Mapping[str, object], out: TextIO) -> None:
    centre, radius = result.get("centre"), result.get("radius")
    if (
        not isinstance(centre, list)
        or len(centre) != 2
        or not all(type(value) in (int, float) for value in centre)
        or type(radius) not in (int, float)
    ):
        raise RuntimeError("broker returned an invalid orient result")
    x, y = cast("list[float]", centre)
    out.write(
        f"in pixels of the latest look, round part centred {x:g},{y:g} "
        f"radius {radius:g}\n"
    )
    turns = _mappings(result, "turns")
    if not turns:
        out.write(
            "no picture around the part to compare; box the round part snugly "
            "where picture surrounds it\n"
        )
        return
    stands_out = result.get("stands_out")
    if not isinstance(stands_out, bool):
        raise RuntimeError("broker returned an invalid orient result")  # noqa: TRY004
    for rank, turn in enumerate(turns, start=1):
        degrees = turn.get("turned")
        if type(degrees) not in (int, float):
            raise RuntimeError("broker returned an invalid orient result")
        turned = cast("float", degrees)
        direction = "clockwise" if turned >= 0 else "anticlockwise"
        verdict = "" if rank > 1 else ", stands out" if stands_out else ", close call"
        out.write(f"{rank}. turn {abs(turned):g}° {direction}{verdict}\n")


def _change_text(result: Mapping[str, object]) -> str:
    moved, turned = result.get("moved"), result.get("turned")
    move_score, turn_score = result.get("move_score"), result.get("turn_score")
    if (
        not isinstance(moved, list)
        or len(moved) != 2
        or not all(type(item) in (int, float) for item in moved)
        or type(turned) not in (int, float)
        or type(move_score) not in (int, float)
        or type(turn_score) not in (int, float)
    ):
        raise RuntimeError("broker returned an invalid change result")
    degrees = cast("float", turned)
    direction = "clockwise" if degrees >= 0 else "anticlockwise"
    dx, dy = cast("list[float]", moved)
    return (
        f"shifted {dx:g},{dy:g} (score {move_score:g}) and turned "
        f"{abs(degrees):g}° {direction} (score {turn_score:g})"
    )


def _render_image_change(result: Mapping[str, object], out: TextIO) -> None:
    x, y, width, height = _pixel_box(result.get("box"))
    out.write(
        f"in pixels of the latest look, since the previous look showing it, box "
        f"at {x},{y} size {width}x{height} {_change_text(result)}\n"
    )


_MODAL_NOTICE_RESULTS: Final = frozenset(
    {
        PlainResult.CONTENT,
        PlainResult.ACTION_CHANGES,
        PlainResult.IMAGE,
        PlainResult.MATCH_LIST,
    }
)


def _render_dismissed_dialogs(result: Mapping[str, object], out: TextIO) -> None:
    for dialog in _mappings(result, "dialogs_dismissed"):
        if not isinstance(dialog.get("kind"), str) or not isinstance(
            dialog.get("message"), str
        ):
            raise RuntimeError("broker returned an invalid dialog notice")  # noqa: TRY004
        out.write(unanswered_dialog_notice(dialog) + "\n")


def _told_apart(match: Mapping[str, object]) -> str:
    within, box = match.get("within"), match.get("box")
    if within is not None:
        if not isinstance(within, str):
            raise RuntimeError("broker returned an invalid match list result")
        return f"\tin {json.dumps(within, ensure_ascii=False)}"
    if box is None:
        return ""
    if (
        not isinstance(box, list)
        or len(box) != 4
        or not all(type(item) is int for item in box)
    ):
        raise RuntimeError("broker returned an invalid match list result")
    x, y, width, height = box
    return f"\tat {x},{y} size {width}x{height}"


def _render_modals(result: Mapping[str, object], out: TextIO) -> None:
    _render_dismissed_dialogs(result, out)
    for row in _mappings(result, "modal_dismissed"):
        if not isinstance(row.get("role"), str):
            raise RuntimeError("broker returned an invalid modal notice")  # noqa: TRY004
        out.write(dismissed_notice(row) + "\n")
    closed = result.get("modal_closed")
    if closed is not None:
        if not isinstance(closed, Mapping) or not isinstance(closed.get("role"), str):
            raise RuntimeError("broker returned an invalid modal notice")
        out.write(f"{_dialog_label(closed)} closed{_active_again(closed)}\n")
    modal = result.get("modal")
    if modal is None:
        return
    if (
        not isinstance(modal, Mapping)
        or not isinstance(modal.get("role"), str)
        or type(modal.get("inert")) is not int
    ):
        raise RuntimeError("broker returned an invalid modal notice")
    out.write(modal_notice(modal) + "\n")


def _dialog_label(row: Mapping[str, object]) -> str:
    name = row.get("name")
    return f"{row['role']}{_quoted(name if isinstance(name, str) else None)}"


def _active_again(closed: Mapping[str, object]) -> str:
    onto = closed.get("onto")
    if onto is None:
        return ""
    if not isinstance(onto, Mapping) or not isinstance(onto.get("role"), str):
        raise RuntimeError("broker returned an invalid modal notice")  # noqa: TRY004
    return f"; {_dialog_label(onto)} is active again"


def _render_open_dialog(result: Mapping[str, object], out: TextIO) -> None:
    dialog = result.get("dialog")
    if dialog is None:
        return
    if not isinstance(dialog, Mapping):
        raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
    kind, message = dialog.get("kind"), dialog.get("message")
    default = dialog.get("default")
    if (
        not isinstance(kind, str)
        or not isinstance(message, str)
        or not isinstance(default, (str, type(None)))
    ):
        raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
    shown_default = "" if default is None else f" default{_quoted(default)}"
    out.write(f"dialog open: {kind}{_quoted(message)}{shown_default}\n")
    accept = command_for_operation("dialog.accept")
    dismiss = command_for_operation("dialog.dismiss")
    assert accept is not None and dismiss is not None
    accept_usage = (
        accept.syntax if default is not None else "betake " + " ".join(accept.path)
    )
    out.write(
        f"answer with {accept_usage} or {dismiss.syntax}; "
        "any other command that uses the browser dismisses it\n"
    )


def _render_file_chooser(result: Mapping[str, object], out: TextIO) -> None:
    file_chooser = result.get("file_chooser")
    if file_chooser is None:
        return
    if file_chooser != "unanswered":
        raise RuntimeError("broker returned an invalid action result")
    upload = command_for_operation("page.upload")
    assert upload is not None
    out.write(
        "file chooser opened with nothing chosen; give the control that opened "
        f"it a file with {upload.syntax}\n"
    )


def _render_outside_requests(result: Mapping[str, object], out: TextIO) -> None:
    for request in _mappings(result, "external_apps"):
        scheme = request.get("scheme")
        if not isinstance(scheme, str) or request.get("opened") is not False:
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            f"the page asked another application to open a {scheme}: link; "
            "betake did not open it\n"
        )
    printed = result.get("print")
    if printed is None:
        return
    if printed != "cancelled":
        raise RuntimeError("broker returned an invalid action result")
    out.write(
        "the page asked to print; betake closed the print preview without printing\n"
    )


_DOWNLOAD_FAILURES = MappingProxyType(
    {
        DownloadFailure.TOO_LARGE: (
            f"larger than {DOWNLOAD_MAX_BYTES // (1024 * 1024)} MiB; cancelled"
        ),
        DownloadFailure.FAILED: "the browser could not finish it",
        DownloadFailure.UNFINISHED: "still running when the command ended; cancelled",
        DownloadFailure.UNSTORED: "download storage is unavailable",
    }
)


def _download_line(download: Mapping[str, object], kept: str, failed: str) -> str:
    name, kind = download.get("name"), download.get("type")
    if not isinstance(name, str) or not isinstance(kind, str):
        raise RuntimeError("broker returned an invalid download result")  # noqa: TRY004
    error = download.get("error")
    if error is not None:
        if error not in _DOWNLOAD_FAILURES:
            raise RuntimeError("broker returned an invalid download result")
        reason = _DOWNLOAD_FAILURES[DownloadFailure(error)]
        return f"{failed}:{_quoted(name)} {kind}: {reason}\n"
    path, size = download.get("path"), download.get("size")
    if not isinstance(path, str) or type(size) is not int:
        raise RuntimeError("broker returned an invalid download result")
    return f"{kept}: {path}{_quoted(name)} {kind} {size} bytes\n"


def _render_downloads(result: Mapping[str, object], out: TextIO) -> None:
    out.writelines(
        _download_line(download, "downloaded", "download failed")
        for download in _mappings(result, "downloads")
    )


def _shown_file(result: Mapping[str, object]) -> str | None:
    shown = result.get("file")
    if shown is None:
        return None
    if not isinstance(shown, Mapping):
        raise RuntimeError("broker returned an invalid shown file")  # noqa: TRY004
    name, kind, size = shown.get("name"), shown.get("type"), shown.get("size")
    if (
        not isinstance(name, str)
        or not isinstance(kind, str)
        or (size is not None and type(size) is not int)
    ):
        raise RuntimeError("broker returned an invalid shown file")
    described = f"{json.dumps(name, ensure_ascii=False)} {kind}"
    return described if size is None else f"{described} {size} bytes"


def _render_shown_file(result: Mapping[str, object], out: TextIO) -> None:
    shown = _shown_file(result)
    if shown is not None:
        out.write(f"file: {shown}\n")


def _render_late_downloads(result: Mapping[str, object], stream: TextIO) -> None:
    for download in _mappings(result, LATE_DOWNLOADS_KEY):
        tab_id, after = download.get("tab_id"), download.get("after", "command")
        if not isinstance(tab_id, str) or not isinstance(after, str):
            raise RuntimeError("broker returned an invalid late download result")  # noqa: TRY004
        arrival = f"late download on {tab_id}, started after an earlier {after}"
        stream.write(_download_line(download, arrival, f"{arrival}, failed"))


def _render_action_changes(result: Mapping[str, object], out: TextIO) -> None:
    changed = result.get("changed")
    if not isinstance(changed, bool):
        raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
    _render_modals(result, out)
    value = result.get("value")
    if value is not None:
        if not isinstance(value, str):
            raise RuntimeError("broker returned an invalid action result")
        out.write(f"value: {value}\n")
    typed_into = result.get("typed_into")
    if typed_into is not None and not isinstance(typed_into, str):
        raise RuntimeError("broker returned an invalid action result")
    if result.get("replaced") is True:
        out.write(
            "typed into the field the page gave focus to in place of the ref; "
            "it has no ref, run look to find it\n"
            if typed_into is None
            else f"typed into {typed_into}, the field the page gave focus to "
            "in place of the ref\n"
        )
    if result.get("no_effect") is True:
        out.write("the gesture had no effect: nothing moved\n")
    partly_in_view = result.get("partly_in_view")
    if partly_in_view is not None:
        if not isinstance(partly_in_view, str):
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            f"it started on {partly_in_view}, which is only partly in view; "
            f"drag {partly_in_view} to scroll it into view first\n"
        )
    navigated = result.get("navigated")
    if navigated is not None:
        if not isinstance(navigated, Mapping):
            raise RuntimeError("broker returned an invalid action result")
        url, title = navigated.get("url"), navigated.get("title")
        if not isinstance(url, str) or not isinstance(title, str):
            raise RuntimeError("broker returned an invalid action result")
        out.write(f"navigated: {url}{_quoted(title or None)}\n")
    loading = result.get(LOADING_KEY)
    if loading is not None:
        url = loading.get("url") if isinstance(loading, Mapping) else None
        if not isinstance(url, str):
            raise RuntimeError("broker returned an invalid action result")
        out.write(f"loading: {url} (the page has not answered yet)\n")
    for dialog in _mappings(result, "dialogs"):
        kind, message = dialog.get("kind"), dialog.get("message")
        if not isinstance(kind, str) or not isinstance(message, str):
            raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
        out.write(f"dialog: {kind}{_quoted(message)} (dismissed)\n")
    _render_open_dialog(result, out)
    _render_file_chooser(result, out)
    _render_outside_requests(result, out)
    _render_downloads(result, out)
    for tab in _mappings(result, "new_tabs"):
        tab_id, url, title = tab.get("tab_id"), tab.get("url"), tab.get("title")
        if (
            not isinstance(tab_id, str)
            or not isinstance(url, str)
            or not isinstance(title, str)
        ):
            raise RuntimeError("broker returned an invalid action result")  # noqa: TRY004
        out.write(f"new tab: {tab_id} {url}{_quoted(title or None)}\n")
    _render_geometry_changes(result, out)
    _render_element_changes(result, "appeared", "+", out)
    _render_element_changes(result, "disappeared", "-", out)
    for row in _mappings(result, "replaced"):
        frame, count = row.get("frame"), row.get("controls")
        if type(frame) is not int or type(count) is not int:
            raise RuntimeError("broker returned an invalid action result")
        replacement = (
            "1 control with a new one of the same name"
            if count == 1
            else f"{count} controls with new ones of the same names"
        )
        out.write(f"frame {frame} replaced {replacement}\n")
    unobserved_near = result.get("unobserved_near")
    if unobserved_near is not None:
        if not isinstance(unobserved_near, str):
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            f"cannot tell what appeared over or beside {unobserved_near}; "
            "look to see it\n"
        )
    if result.get("observed") is False:
        out.write("page changes not observed\n")
    elif (
        not changed
        and result.get("no_effect") is not True
        and unobserved_near is None
        and True not in (result.get("drawn_at_point"), result.get("redrawn_on_release"))
    ):
        out.write("no interactive changes\n")
    drawn = result.get("drawn_at_point")
    if drawn is not None:
        if not isinstance(drawn, bool):
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            "the page's pixels around the point changed\n"
            if drawn is True
            else "the page's pixels around the point did not change\n"
        )
    measured = result.get("measured")
    if measured is not None:
        if not isinstance(measured, Mapping):
            raise RuntimeError("broker returned an invalid action result")
        x, y, width, height = _pixel_box(measured.get("box"))
        out.write(
            f"in pixels of the latest look, box at {x},{y} size {width}x{height} "
            f"{_change_text(measured)}\n"
        )
    redrawn = result.get("redrawn_on_release")
    if redrawn is not None:
        if not isinstance(redrawn, bool):
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            "let go; the page's pixels changed, so look to see what the drop did\n"
            if redrawn is True
            else "let go; the page's pixels did not change in the "
            f"{RELEASE_WATCH_SECONDS:g} s after\n"
        )
    released = result.get("released_out_of_step")
    if released is not None:
        if not isinstance(released, list) or not all(
            isinstance(ref, str) for ref in cast("list[object]", released)
        ):
            raise RuntimeError("broker returned an invalid action result")
        out.write(
            "let go with no look or correction since "
            f"{' '.join(cast('list[str]', released))} moved out of step with the "
            "pointer\n"
        )
    if result.get("nudged") is True:
        out.write(
            "part of the offset was under one page pixel, the smallest step the "
            "pointer makes, so that part moved one page pixel\n"
        )
    if result.get("holding") is True:
        out.write(
            "the button is still down; look, then drag --to X,Y or --by DX,DY "
            "to move on, or drag --release to let go\n"
        )


def _render_search_results(result: Mapping[str, object], out: TextIO) -> None:
    engine = result.get("engine")
    skipped = _mappings(result, "skipped")
    results = _mappings(result, "results")
    if not isinstance(engine, str):
        raise RuntimeError("broker returned an invalid search result")  # noqa: TRY004
    reasons = []
    for item in skipped:
        name, reason = item.get("engine"), item.get("reason")
        if not isinstance(name, str) or not isinstance(reason, str):
            raise RuntimeError("broker returned an invalid search result")  # noqa: TRY004
        reasons.append(f"{name} {reason}")
    note = f" (skipped: {', '.join(reasons)})" if reasons else ""
    out.write(f"engine: {engine}{note}\n")
    if not results:
        out.write("no results\n")
    for index, item in enumerate(results, start=1):
        title, url, snippet = item.get("title"), item.get("url"), item.get("snippet")
        if (
            not isinstance(title, str)
            or not isinstance(url, str)
            or not isinstance(snippet, str)
        ):
            raise RuntimeError("broker returned an invalid search result")  # noqa: TRY004
        out.write(f"{index}. {title}\n   {url}\n")
        if snippet:
            out.write(f"   {snippet}\n")


def _json_or_null(value: str | None) -> str:
    return "null" if value is None else json.dumps(value, ensure_ascii=False)


def _line_terminated(content: str) -> str:
    return content if content.endswith("\n") or not content else content + "\n"


def _page_text(result: Mapping[str, object]) -> PageText | None:
    value = result.get("page_text")
    if value is None:
        return None
    try:
        return PageText(cast("str", value))
    except ValueError:
        raise RuntimeError("broker returned an invalid page text notice") from None


def _render_fetch_pages(result: Mapping[str, object], out: TextIO) -> None:
    for page in _mappings(result, "pages"):
        url = page.get("url")
        if not isinstance(url, str):
            raise RuntimeError("broker returned an invalid fetch result")  # noqa: TRY004
        error = page.get("error")
        if error is not None:
            if not isinstance(error, Mapping):
                raise RuntimeError("broker returned an invalid fetch result")
            out.write(f"== {url} failed: {error.get('code')}: {error.get('detail')}\n")
            continue
        if "content" not in page and "downloads" in page:
            out.write(f"== {url}\n")
            _render_downloads(page, out)
            continue
        final_url, title = page.get("final_url"), page.get("title")
        content = page.get("content")
        total_bytes = page.get("total_bytes")
        start = page.get("from")
        returned = page.get("returned_bytes")
        if (
            not isinstance(final_url, str)
            or not isinstance(title, str)
            or not isinstance(content, str)
            or not isinstance(total_bytes, int)
            or not isinstance(start, int)
            or not isinstance(returned, int)
        ):
            raise RuntimeError("broker returned an invalid fetch result")  # noqa: TRY004
        matches = page.get("matches")
        if matches is not None and (
            isinstance(matches, bool) or not isinstance(matches, int)
        ):
            raise RuntimeError("broker returned an invalid fetch result")
        loaded_seconds_ago = page.get("loaded_seconds_ago")
        if loaded_seconds_ago is not None and (
            isinstance(loaded_seconds_ago, bool)
            or not isinstance(loaded_seconds_ago, int)
        ):
            raise RuntimeError("broker returned an invalid fetch result")
        notes = []
        if loaded_seconds_ago is not None:
            notes.append(f"loaded {loaded_seconds_ago} s ago")
        if matches == 0:
            notes.append("no line matches, so this is the page itself")
        elif matches is not None:
            notes.append(f"{matches} {'match' if matches == 1 else 'matches'}")
        if start > 0 or start + returned < total_bytes:
            notes.append(f"bytes {start}-{start + returned} of {total_bytes}")
        redirect = f" => {final_url}" if final_url != url else ""
        summary = f" ({'; '.join(notes)})" if notes else ""
        out.write(f"== {url}{redirect}{_quoted(title or None)}{summary}\n")
        out.write(_line_terminated(content))
        shown = _page_text(page)
        if shown is not None:
            out.write(page_text_notice(shown) + "\n")
        elif not content:
            out.write(f"nothing at byte {start}; the page has {total_bytes} bytes\n")
        if page.get("truncated") is True:
            continuation = page.get("continue")
            if not isinstance(continuation, str):
                raise RuntimeError("broker returned an invalid fetch result")
            out.write(
                f"truncated at byte {start + returned} of {total_bytes}; "
                f"continue: {continuation}\n"
            )
        _render_downloads(page, out)


def _render_security_status(result: Mapping[str, object], out: TextIO) -> None:
    if result.get("applies") is False:
        out.write("the security warning applies only to the patched Firefox engine\n")
        return
    for field in SECURITY_STATUS_FIELDS:
        if field not in result:
            raise RuntimeError("broker returned an invalid security status")
        value = result[field]
        if isinstance(value, list):
            shown = ", ".join(str(item) for item in value) or "-"
        elif isinstance(value, bool):
            shown = "yes" if value else "no"
        else:
            shown = "unknown" if value is None else str(value)
        out.write(f"{field}: {shown}\n")


def _render_success(
    parsed: ParsedCommand, response: ClientResult, out: TextIO, err: TextIO
) -> None:
    if parsed.json:
        document: dict[str, object] = {
            "request_id": response.request_id,
            "status": "succeeded",
            "result": dict(response.result),
        }
        if response.warnings:
            document["warnings"] = [dict(warning) for warning in response.warnings]
        if parsed.debug and response.debug is not None:
            document["debug"] = response.debug.to_message()
        out.write(json.dumps(document, separators=(",", ":")) + "\n")
        return
    err.writelines(_warning_message(warning) for warning in response.warnings)
    late_downloads_shown = parsed.command.plain_result is PlainResult.LATE_DOWNLOADS
    _render_late_downloads(response.result, out if late_downloads_shown else err)
    _render_truncation(response.result, err)
    if parsed.debug and response.debug is not None:
        _render_debug(response.debug, err)
    if parsed.command.plain_result not in _MODAL_NOTICE_RESULTS:
        _render_dismissed_dialogs(response.result, err)
    if parsed.command.plain_result is PlainResult.CONTENT:
        field = parsed.command.plain_result_field
        content = response.result.get(field) if field is not None else None
        truncated = response.result.get("truncated", False)
        if not isinstance(content, str) or not isinstance(truncated, bool):
            raise RuntimeError("broker returned an invalid bounded content result")
        _render_modals(response.result, err)
        out.write(_line_terminated(content))
        shown = _page_text(response.result)
        if shown is not None:
            out.write(page_text_notice(shown) + "\n")
        return
    if parsed.command.plain_result is PlainResult.NAVIGATION:
        fields = ("tab_id", "final_url", "title")
        values = [response.result.get(field) for field in fields]
        if not all(isinstance(value, str) for value in values):
            raise RuntimeError("broker returned an invalid navigation result")
        for field, value in zip(fields, values, strict=True):
            out.write(f"{field}: {value}\n")
        _render_shown_file(response.result, out)
        _render_downloads(response.result, out)
        return
    if late_downloads_shown:
        return
    if parsed.command.plain_result is PlainResult.HANDOFF_STARTED:
        _render_handoff_started(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.HANDOFF:
        closed = response.result.get("outcome") == "closed"
        fields = ("outcome", "tab_id", "detail") if closed else _RETURNED_TAB_FIELDS
        values = [response.result.get(field) for field in fields]
        if not all(isinstance(value, str) for value in values):
            raise RuntimeError("broker returned an invalid handoff result")
        for field, value in zip(fields, values, strict=True):
            out.write(f"{field}: {value}\n")
        _render_view_fallback(response.result, out)
        _render_next_steps(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.ACTION_CHANGES:
        _render_action_changes(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.SAVED:
        _render_saved(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.IMAGE:
        _render_image(response.result, out)
        _render_modals(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.IMAGE_MATCHES:
        _render_image_matches(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.ROUND_TURNS:
        _render_round_turns(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.IMAGE_CHANGE:
        _render_image_change(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.SEARCH_RESULTS:
        _render_search_results(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.FETCH_PAGES:
        _render_fetch_pages(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.MATCH_LIST:
        matches = response.result.get("matches")
        has_more = response.result.get("has_more", False)
        if not isinstance(matches, list) or not isinstance(has_more, bool):
            raise RuntimeError("broker returned an invalid match list result")
        _render_modals(response.result, err)
        with_url = parsed.arguments.get("with_url") is True
        with_text = parsed.operation == "page.find_text"
        for match in matches:
            if not isinstance(match, Mapping):
                raise RuntimeError(  # noqa: TRY004
                    "broker returned an invalid match list result"
                )
            public_ref = match.get("ref")
            role = match.get("role")
            name = match.get("name")
            if (
                not isinstance(public_ref, str)
                or not isinstance(role, str)
                or (name is not None and not isinstance(name, str))
            ):
                raise RuntimeError("broker returned an invalid match list result")
            projected = "url" if with_url else "text" if with_text else None
            apart = _told_apart(match)
            if projected is not None:
                if projected not in match:
                    raise RuntimeError("broker returned an invalid match list result")
                value = match.get(projected)
                if value is not None and not isinstance(value, str):
                    raise RuntimeError("broker returned an invalid match list result")
                out.write(
                    f"{public_ref}\t{role}\t{_json_or_null(name)}"
                    f"\t{_json_or_null(value)}{apart}\n"
                )
            else:
                suffix = (
                    "" if name is None else f"\t{json.dumps(name, ensure_ascii=False)}"
                )
                out.write(f"{public_ref}\t{role}{suffix}{apart}\n")
        if has_more:
            err.write("more matches available\n")
        return
    if parsed.command.plain_result is PlainResult.LOG_LIST:
        records = response.result.get("records")
        if not isinstance(records, list):
            raise RuntimeError("broker returned an invalid log list result")
        for record in records:
            if not isinstance(record, Mapping):
                raise RuntimeError(  # noqa: TRY004
                    "broker returned an invalid log list result"
                )
            sequence = record.get("sequence")
            timestamp = record.get("timestamp")
            event_type = record.get("event_type")
            operation = record.get("operation")
            outcome = record.get("outcome")
            error_code = record.get("error_code")
            if (
                not isinstance(sequence, int)
                or isinstance(sequence, bool)
                or not isinstance(timestamp, str)
                or not isinstance(event_type, str)
                or (operation is not None and not isinstance(operation, str))
                or (outcome is not None and not isinstance(outcome, str))
                or (error_code is not None and not isinstance(error_code, str))
            ):
                raise RuntimeError("broker returned an invalid log list result")
            out.write(
                f"{sequence}\t{timestamp}\t{event_type}"
                f"\t{operation or '-'}\t{outcome or '-'}\t{error_code or '-'}\n"
            )
        if response.result.get("pruned") is True:
            err.write("older records were pruned\n")
        _render_log_continuation(response.result, err)
        return
    if parsed.command.plain_result is PlainResult.LOG_EXPORT:
        field = parsed.command.plain_result_field
        content = response.result.get(field) if field is not None else None
        if not isinstance(content, str):
            raise RuntimeError("broker returned an invalid log export result")
        out.write(content)
        _render_log_continuation(response.result, err)
        return
    if parsed.command.plain_result is PlainResult.TAB_LIST:
        tabs = response.result.get("tabs")
        count = response.result.get("count")
        limit = response.result.get("limit")
        if (
            not isinstance(tabs, list)
            or not isinstance(count, int)
            or not isinstance(limit, int)
        ):
            raise RuntimeError("broker returned an invalid tab list result")
        out.write(f"tabs: {count}/{limit}\n")
        for tab in tabs:
            if not isinstance(tab, Mapping):
                raise RuntimeError("broker returned an invalid tab list result")  # noqa: TRY004
            tab_id = tab.get("tab_id")
            url = tab.get("url")
            title = tab.get("title")
            current = tab.get("current")
            loaded = tab.get("loaded", True)
            private = tab.get("private", False)
            if (
                not isinstance(tab_id, str)
                or not isinstance(url, str)
                or not isinstance(title, str)
                or not isinstance(current, bool)
                or not isinstance(loaded, bool)
                or not isinstance(private, bool)
            ):
                raise RuntimeError("broker returned an invalid tab list result")  # noqa: TRY004
            marker = "* " if current else "  "
            suffix = f"\t{title}" if title else ""
            unloaded = "" if loaded else "\t(not loaded)"
            privacy = "\t(private)" if private else ""
            shown = _shown_file(tab)
            listed = "" if shown is None else f"\tfile: {shown}"
            out.write(f"{marker}{tab_id}\t{url}{suffix}{listed}{privacy}{unloaded}\n")
        return
    if parsed.command.plain_result is PlainResult.USAGE_REPORT:
        _render_usage_report(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.DETECTION_REPORT:
        _render_detection_report(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.SECURITY_STATUS:
        _render_security_status(response.result, out)
        return
    if parsed.command.plain_result is PlainResult.CAPTURE_STATUS:
        active = response.result.get("active")
        operation = response.result.get("operation")
        if not isinstance(active, bool) or (active and not isinstance(operation, str)):
            raise RuntimeError("broker returned an invalid capture status")
        out.write(f"active {operation}\n" if active else "inactive\n")
        return
    field = parsed.command.plain_result_field
    if parsed.command.plain_result is PlainResult.FIELD and field is not None:
        value = response.result.get(field)
        if not isinstance(value, str):
            raise RuntimeError(f"broker returned an invalid {field.upper()} result")
        out.write(value + "\n")
    _render_shown_file(response.result, out)
    _render_downloads(response.result, out)


def _render_failure(
    parsed: ParsedCommand, error: OperationError, out: TextIO, err: TextIO
) -> None:
    if parsed.json:
        document: dict[str, object] = {
            "request_id": error.request_id,
            "status": "failed",
            "error": {"code": error.code, "detail": error.failure},
        }
        if error.warnings:
            document["warnings"] = [dict(warning) for warning in error.warnings]
        if parsed.debug and error.debug is not None:
            document["debug"] = error.debug.to_message()
        out.write(json.dumps(document, separators=(",", ":")) + "\n")
        return
    err.writelines(_warning_message(warning) for warning in error.warnings)
    err.write(format_recovery(error.code, error.failure, parsed.operation))
    if parsed.debug and error.debug is not None:
        _render_debug(error.debug, err)


def _view_setup(environ: Mapping[str, str], err: TextIO) -> int:
    settings = tailnet_helper(environ)
    if settings is None:
        err.write(f"betake: error: {NO_HELPER}\n")
        return 1
    try:
        return run_tailnet_setup(settings)
    except OSError as error:
        err.write(f"betake: error: {unrunnable_helper(settings.helper, error)}\n")
        return 1


STANDARD_STREAMS: Final = ((0, "stdin", "r"), (1, "stdout", "w"), (2, "stderr", "w"))


def _behave_as_a_unix_program() -> None:
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    for descriptor, name, mode in STANDARD_STREAMS:
        try:
            os.fstat(descriptor)
        except OSError:
            null = os.open(os.devnull, os.O_RDWR)
            if null != descriptor:
                os.dup2(null, descriptor)
                os.close(null)
            os.set_inheritable(descriptor, True)
        if getattr(sys, name) is None:
            setattr(
                sys,
                name,
                io.TextIOWrapper(
                    io.FileIO(descriptor, mode, closefd=False),
                    encoding="utf-8",
                    errors="surrogateescape",
                ),
            )


def _discard_output(*streams: TextIO) -> None:
    null = os.open(os.devnull, os.O_WRONLY)
    for stream in streams:
        with contextlib.suppress(OSError, ValueError):
            os.dup2(null, stream.fileno())
    os.close(null)


def main(
    argv: Sequence[str] | None = None,
    *,
    dispatch: Callable[[ParsedCommand], int | ClientResult | None] | None = None,
    stdin: TextIO | None = None,
    stdout: TextIO | None = None,
    stderr: TextIO | None = None,
    environ: Mapping[str, str] | None = None,
) -> int:
    if argv is None:
        _behave_as_a_unix_program()
    out = sys.stdout if stdout is None else stdout
    err = sys.stderr if stderr is None else stderr
    try:
        status = _main(
            [os.fsencode(arg) for arg in sys.argv[1:]]
            if argv is None
            else [arg.encode("utf-8", "surrogatepass") for arg in argv],
            dispatch=_default_dispatch if dispatch is None else dispatch,
            source=sys.stdin if stdin is None else stdin,
            out=out,
            err=err,
            env=os.environ if environ is None else environ,
        )
        out.flush()
        err.flush()
    except BrokenPipeError:
        if argv is None:
            _discard_output(out, err)
        return 1
    return status


def _main(
    raw_args: list[bytes],
    *,
    dispatch: Callable[[ParsedCommand], int | ClientResult | None],
    source: TextIO,
    out: TextIO,
    err: TextIO,
    env: Mapping[str, str],
) -> int:
    args: list[str] = []
    for number, raw in enumerate(raw_args, 1):
        try:
            args.append(raw.decode("utf-8"))
        except UnicodeDecodeError:
            err.write(f"betake: error: argument {number} must be valid UTF-8\n")
            return 2

    help_topic = _help_topic(args)
    if help_topic is not None:
        try:
            out.write(render_help(help_topic))
        except ValueError as error:
            err.write(f"betake: error: {error}\n")
            return 2
        return 0

    try:
        parsed = parse_command(args)
    except ValueError as error:
        err.write(f"betake: error: {error}\n")
        return 2
    if parsed.operation == VIEW_SETUP_OPERATION:
        refusal = interactive_refusal(source.isatty(), out.isatty(), env)
        if refusal is not None:
            err.write(f"betake: error: {refusal}\n")
            return 2
        return _view_setup(env, err)

    try:
        response = dispatch(parsed)
    except OperationError as error:
        _render_failure(parsed, error, out, err)
        return 1
    except (OSError, RuntimeError) as error:
        err.write(f"betake: {error}\n")
        return 1
    if isinstance(response, ClientResult):
        try:
            _render_success(parsed, response, out, err)
        except RuntimeError as error:
            err.write(f"betake: {error}\n")
            return 1
        return 0
    return 0 if response is None else response


def former_name_notice(today: date) -> str:
    if today >= FORMER_NAME_ENDS:
        return (
            f"{FORMER_NAME} is now betake and this name stopped working on "
            f"{FORMER_NAME_ENDS.isoformat()}; run the same command with betake\n"
        )
    return (
        f"{FORMER_NAME} is now betake; run betake instead. "
        f"{FORMER_NAME} stops working on {FORMER_NAME_ENDS.isoformat()}\n"
    )


def former_name_main(
    argv: Sequence[str] | None = None,
    *,
    today: date | None = None,
    dispatch: Callable[[ParsedCommand], int | ClientResult | None] | None = None,
    stdout: TextIO | None = None,
    stderr: TextIO | None = None,
) -> int:
    if argv is None:
        _behave_as_a_unix_program()
    err = sys.stderr if stderr is None else stderr
    day = datetime.now().astimezone().date() if today is None else today
    err.write(former_name_notice(day))
    if day >= FORMER_NAME_ENDS:
        return 2
    return main(argv, dispatch=dispatch, stdout=stdout, stderr=err)


if __name__ == "__main__":
    raise SystemExit(main())
