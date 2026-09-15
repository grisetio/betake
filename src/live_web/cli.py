"""Command-line parsing, broker dispatch, and result rendering."""

from __future__ import annotations

import json
import os
import re
import sys
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from types import MappingProxyType
from typing import TextIO
from urllib.parse import urlsplit

from .client import ClientOperationError, ClientResult
from .client import dispatch as dispatch_client
from .reference import format_recovery
from .registry import (
    COMMON_ARGUMENTS,
    REGISTRY,
    Argument,
    ArgumentType,
    Audience,
    Command,
    Gate,
)

_DURATION = re.compile(r"(?P<number>(?:\d+(?:\.\d*)?|\.\d+))(?P<unit>ms|s|m|h)")
_REF = re.compile(r"@e[1-9]\d*")
_IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:-]*")


class OperationError(Exception):
    """Typed terminal operation failure returned by a dispatcher."""

    def __init__(self, code: str, failure: str, request_id: str | None = None) -> None:
        super().__init__(failure)
        self.code = code
        self.failure = failure
        self.request_id = request_id


@dataclass(frozen=True)
class ParsedCommand:
    command: Command
    arguments: Mapping[str, object]
    json: bool = False

    @property
    def operation(self) -> str:
        return self.command.operation


def _typed_value(argument: Argument, value: str) -> object:
    if argument.kind is ArgumentType.TEXT:
        return value
    if argument.kind is ArgumentType.REF:
        if not _REF.fullmatch(value):
            raise ValueError(f"{argument.metavar} must be a broker ref such as @e1")
        return value
    if argument.kind in {ArgumentType.URL, ArgumentType.HTTPS_URL}:
        allowed = (
            {"https"} if argument.kind is ArgumentType.HTTPS_URL else {"http", "https"}
        )
        schemes = (
            "HTTPS" if argument.kind is ArgumentType.HTTPS_URL else "HTTP or HTTPS"
        )
        try:
            parsed = urlsplit(value)
            hostname = parsed.hostname
            _port = parsed.port
        except ValueError as error:
            raise ValueError(
                f"{argument.metavar} must be an absolute {schemes} URL"
            ) from error
        if (
            parsed.scheme.lower() not in allowed
            or not parsed.netloc
            or hostname is None
            or any(character.isspace() for character in value)
        ):
            raise ValueError(f"{argument.metavar} must be an absolute {schemes} URL")
        return value
    if argument.kind is ArgumentType.IDENTIFIER:
        if not _IDENTIFIER.fullmatch(value):
            raise ValueError(f"{argument.metavar} is not a valid identifier")
        return value
    if argument.kind is ArgumentType.POSITIVE_INTEGER:
        try:
            number = int(value, 10)
        except ValueError as error:
            raise ValueError(
                f"{argument.metavar} must be a positive integer"
            ) from error
        if number <= 0:
            raise ValueError(f"{argument.metavar} must be a positive integer")
        return number
    if argument.kind is ArgumentType.DURATION:
        match = _DURATION.fullmatch(value)
        if not match:
            raise ValueError(
                f"{argument.metavar} must be a positive duration with ms, s, m, or h units"
            )
        number = float(match.group("number"))
        multiplier = {"ms": 1, "s": 1_000, "m": 60_000, "h": 3_600_000}[
            match.group("unit")
        ]
        milliseconds = number * multiplier
        if milliseconds < 1 or not milliseconds.is_integer():
            raise ValueError(
                f"{argument.metavar} must resolve to whole positive milliseconds"
            )
        return int(milliseconds)
    if argument.kind is ArgumentType.CHOICE:
        if value not in argument.choices:
            raise ValueError(
                f"{argument.metavar} must be one of: {', '.join(argument.choices)}"
            )
        return value
    raise ValueError(f"unsupported argument type: {argument.kind.value}")


def _parse_positionals(
    arguments: Sequence[Argument], raw_values: Sequence[str]
) -> dict[str, object]:
    matches: list[dict[str, object]] = []

    def visit(argument_index: int, value_index: int, parsed: dict[str, object]) -> None:
        if argument_index == len(arguments):
            if value_index == len(raw_values):
                matches.append(parsed.copy())
            return
        argument = arguments[argument_index]
        if value_index < len(raw_values):
            try:
                value = _typed_value(argument, raw_values[value_index])
            except ValueError:
                pass
            else:
                parsed[argument.name] = value
                visit(argument_index + 1, value_index + 1, parsed)
                parsed.pop(argument.name)
        if not argument.required:
            visit(argument_index + 1, value_index, parsed)

    visit(0, 0, {})
    if len(matches) != 1:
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
            if tokens[index + 1].startswith("-") and tokens[index + 1] != "-":
                raise ValueError(f"option requires a value: {token}")
            raw_options[argument.name] = tokens[index + 1]
            index += 2
            continue
        raw_positionals.append(token)
        index += 1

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
                else _typed_value(argument, str(raw))
            )
        elif argument.required:
            raise ValueError(f"required option missing: {argument.flags[0]}")
        elif argument.default is not None:
            values[argument.name] = argument.default

    if command.timeout_default_ms is not None and "timeout_ms" not in values:
        values["timeout_ms"] = command.timeout_default_ms

    json_mode = bool(values.pop("json", False))
    return ParsedCommand(command, MappingProxyType(values), json_mode)


def parse_command(argv: Sequence[str]) -> ParsedCommand:
    """Parse one CLI argument sequence into a typed semantic command."""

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
    """Render audience-filtered help directly from registry declarations."""

    path = tuple(prefix)
    if path and path[0] == "admin":
        audience = Audience.ADMINISTRATOR
    else:
        audience = Audience.MODEL
    commands = [
        command
        for command in REGISTRY
        if command.audience is audience
        and (not path or command.path[: len(path)] == path)
    ]
    if not commands:
        raise ValueError(f"unknown help topic: {' '.join(path)}")

    heading = (
        "Administrator commands"
        if audience is Audience.ADMINISTRATOR
        else "Workspace commands"
    )
    lines = [
        "Usage:",
        f"  live-web {' '.join(path)} COMMAND [ARGS] [OPTIONS]"
        if path
        else "  live-web COMMAND [ARGS] [OPTIONS]",
        "",
        f"{heading}:",
    ]
    for command in commands:
        lines.append(f"  {command.accepted_syntax()}")
        lines.append(f"      {command.summary}")
    if audience is Audience.MODEL and not path:
        lines.extend(
            [
                "",
                "Durations use ms, s, m, or h units. Element actions accept broker refs only.",
            ]
        )
    return "\n".join(lines) + "\n"


def _help_index(argv: Sequence[str]) -> int | None:
    for index, token in enumerate(argv):
        if token == "--":
            return None
        if token in {"-h", "--help"}:
            return index
    return None


def _help_prefix(argv: Sequence[str], help_index: int) -> tuple[str, ...]:
    before_help = list(argv[:help_index])
    for command in sorted(REGISTRY, key=lambda item: len(item.path), reverse=True):
        if tuple(before_help[: len(command.path)]) == command.path:
            return command.path
    return tuple(before_help)


def _has_controlling_terminal() -> bool:
    try:
        descriptor = os.open("/dev/tty", os.O_RDONLY | os.O_NOCTTY)
    except OSError:
        return False
    try:
        os.tcgetpgrp(descriptor)
    except (AttributeError, OSError, ValueError):
        return False
    finally:
        os.close(descriptor)
    return True


def _default_dispatch(command: ParsedCommand) -> ClientResult:
    try:
        return dispatch_client(command)
    except ClientOperationError as error:
        raise OperationError(error.code, error.detail, error.request_id) from error


def _render_success(parsed: ParsedCommand, response: ClientResult, out: TextIO) -> None:
    if parsed.json:
        out.write(
            json.dumps(
                {
                    "request_id": response.request_id,
                    "status": "succeeded",
                    "result": dict(response.result),
                },
                separators=(",", ":"),
            )
            + "\n"
        )
        return
    if parsed.operation == "page.get_url":
        url = response.result.get("url")
        if not isinstance(url, str):
            raise RuntimeError("broker returned an invalid URL result")
        out.write(url + "\n")


def _render_failure(
    parsed: ParsedCommand, error: OperationError, out: TextIO, err: TextIO
) -> None:
    if parsed.json:
        out.write(
            json.dumps(
                {
                    "request_id": error.request_id,
                    "status": "failed",
                    "error": {"code": error.code, "detail": error.failure},
                },
                separators=(",", ":"),
            )
            + "\n"
        )
        return
    err.write(format_recovery(error.code, error.failure, parsed.operation))


def main(
    argv: Sequence[str] | None = None,
    *,
    dispatch: Callable[[ParsedCommand], int | ClientResult | None] | None = None,
    stdout: TextIO | None = None,
    stderr: TextIO | None = None,
    is_tty: Callable[[], bool] | None = None,
) -> int:
    """Run the local CLI frontend through its broker transport."""

    args = list(sys.argv[1:] if argv is None else argv)
    out = sys.stdout if stdout is None else stdout
    err = sys.stderr if stderr is None else stderr
    send = _default_dispatch if dispatch is None else dispatch
    terminal = _has_controlling_terminal if is_tty is None else is_tty

    help_index = _help_index(args)
    if help_index is not None:
        try:
            out.write(render_help(_help_prefix(args, help_index)))
        except ValueError as error:
            err.write(f"live-web: error: {error}\n")
            return 2
        return 0

    try:
        parsed = parse_command(args)
    except ValueError as error:
        err.write(f"live-web: error: {error}\n")
        return 2

    if Gate.CONTROLLING_TERMINAL in parsed.command.gates and not terminal():
        err.write(
            "live-web: error: administrator commands require a controlling terminal\n"
        )
        return 2

    try:
        response = send(parsed)
    except OperationError as error:
        _render_failure(parsed, error, out, err)
        return 1
    except (OSError, RuntimeError) as error:
        err.write(f"live-web: {error}\n")
        return 1
    if isinstance(response, ClientResult):
        try:
            _render_success(parsed, response, out)
        except RuntimeError as error:
            err.write(f"live-web: {error}\n")
            return 1
        return 0
    return 0 if response is None else response


if __name__ == "__main__":
    raise SystemExit(main())
