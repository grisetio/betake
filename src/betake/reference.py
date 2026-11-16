from __future__ import annotations

import json
import shlex
from collections.abc import Iterable, Mapping, Sequence
from typing import Final

from .page_text import PageText
from .registry import (
    COMMON_ARGUMENTS,
    RECOVERY_ARGUMENTS,
    ArgumentType,
    Command,
    CommonOption,
    command_for_operation,
    commands_for_recovery_tags,
    error_recovery_tags,
    warning_recovery_tags,
)


def _invocation(command: Command, optional_arguments: Iterable[str] = ()) -> str:
    selected = frozenset(optional_arguments)
    parts = ["betake", *command.path]
    for argument in command.arguments:
        if not argument.required and argument.name not in selected:
            continue
        if argument.is_option:
            parts.append(argument.flags[0])
            if argument.kind is not ArgumentType.BOOLEAN:
                parts.append(argument.metavar or argument.name.upper())
        else:
            parts.append(argument.metavar or argument.name.upper())
    return " ".join(parts)


def command_invocation(operation: str, optional_arguments: Iterable[str] = ()) -> str:
    command = command_for_operation(operation)
    if command is None:
        raise KeyError(operation)
    return _invocation(command, optional_arguments)


def tab_invocation(operation: str, tab_id: str | None) -> str:
    invocation = command_invocation(operation)
    if tab_id is None:
        return invocation
    return f"{invocation} {COMMON_ARGUMENTS[CommonOption.TAB].flags[0]} {tab_id}"


def _recovery_commands(error_code: str, operation: str | None) -> tuple[str, ...]:
    return _commands_for_tags(error_recovery_tags(error_code, operation))


def _commands_for_tags(tags: Iterable[str]) -> tuple[str, ...]:
    invocations: list[str] = []
    for tag in tags:
        for command in commands_for_recovery_tags((tag,)):
            invocation = _invocation(command, RECOVERY_ARGUMENTS[tag])
            if invocation not in invocations:
                invocations.append(invocation)
    return tuple(invocations)


def bounded_output_recovery(
    operation: str, request_arguments: Mapping[str, object] | None = None
) -> tuple[str, ...]:

    command = command_for_operation(operation)
    if command is None:
        return ()
    supplied = request_arguments or {}
    selected = frozenset(
        argument.name
        for argument in command.arguments
        if not argument.required
        and (
            supplied.get(argument.name) is True
            if argument.kind is ArgumentType.BOOLEAN
            else supplied.get(argument.name) is not None
        )
    )
    full_selection = selected - {
        name
        for group in command.mutually_exclusive_arguments
        if "full" in group
        for name in group
        if name != "full"
    }
    invocations = [f"{_invocation(command, full_selection)} --full"]
    for tag in sorted(command.recovery_tags):
        arguments = RECOVERY_ARGUMENTS.get(tag)
        if not arguments or arguments <= selected:
            continue
        invocation = _invocation(command, selected | arguments)
        if invocation not in invocations:
            invocations.append(invocation)
    return tuple(invocations)


def format_recovery(error_code: str, failure: str, operation: str | None = None) -> str:

    concrete_failure = " ".join(failure.split())
    lines = [f"{error_code}: {concrete_failure}"]
    commands = _recovery_commands(error_code, operation)
    if commands:
        lines.append("Try:")
        lines.extend(f"  {command}" for command in commands)
    return "\n".join(lines) + "\n"


def format_warning(code: str, detail: str) -> str:
    lines = [f"{code}: {' '.join(detail.split())}"]
    commands = _commands_for_tags(warning_recovery_tags(code))
    if commands:
        lines.append("Try:")
        lines.extend(f"  {command}" for command in commands)
    return "\n".join(lines) + "\n"


def fetch_continuation(
    url: str, from_byte: int, *, full: bool, find: str | None = None
) -> str:
    command = command_for_operation("web.fetch")
    assert command is not None
    flags = {
        argument.name: argument.flags[0]
        for argument in command.arguments
        if argument.flags
    }
    parts = [
        "betake",
        *command.path,
        shlex.quote(url),
        flags["from_byte"],
        str(from_byte),
    ]
    if find:
        parts.extend((flags["find"], shlex.quote(find)))
    if full:
        parts.append(COMMON_ARGUMENTS[CommonOption.FULL].flags[0])
    return " ".join(parts)


def modal_notice(row: Mapping[str, object]) -> str:
    role, name, inert, close = (
        row.get("role"),
        row.get("name"),
        row.get("inert"),
        row.get("close"),
    )
    named = (
        "" if not isinstance(name, str) else " " + json.dumps(name, ensure_ascii=False)
    )
    controls = (
        "1 control behind it is" if inert == 1 else f"{inert} controls behind it are"
    )
    click = command_for_operation("page.click")
    assert click is not None
    reject = row.get("reject")
    dismissal = (
        f"refuse consent with: {' '.join(('betake', *click.path, reject))}"
        if isinstance(reject, str)
        else f"close it with: {' '.join(('betake', *click.path, close))}"
        if isinstance(close, str)
        else "it has no close control"
    )
    return f"{role}{named} is open and {controls} inert; {dismissal}"


def no_matches_notice(
    named: bool, near_names: Sequence[str], modal: Mapping[str, object] | None
) -> str:
    notes = []
    if named:
        find_role = command_for_operation("page.find_role")
        assert find_role is not None
        flag = next(
            argument.flags[0]
            for argument in find_role.arguments
            if argument.name == "name"
        )
        exact = f"{flag} must match the whole name, ignoring case"
        if near_names:
            closest = ", ".join(
                json.dumps(name, ensure_ascii=False) for name in near_names
            )
            exact += f"; closest names: {closest}"
        notes.append(exact)
    if modal is not None:
        notes.append(modal_notice(modal))
    return ": ".join(("no matches", "; ".join(notes))) if notes else "no matches"


def dismissed_notice(row: Mapping[str, object]) -> str:
    role, name = row.get("role"), row.get("name")
    named = (
        "" if not isinstance(name, str) else " " + json.dumps(name, ensure_ascii=False)
    )
    done = "refused consent in" if row.get("consent") == "refused" else "dismissed"
    return f"{done} {role}{named}, which covered the page, before running the command"


PAGE_TEXT_NOTICES: Final[Mapping[PageText, str]] = {
    PageText.EMPTY: "no text: the page shows no text",
    PageText.CHROME_ONLY: (
        "no main text: the page shows only its header, navigation, footer or dialogs"
    ),
}


def page_text_notice(kind: PageText) -> str:
    return PAGE_TEXT_NOTICES[kind]


def dismissed_holder_notice(row: Mapping[str, object]) -> str:
    role, name = row.get("role"), row.get("name")
    named = (
        "" if not isinstance(name, str) else " " + json.dumps(name, ensure_ascii=False)
    )
    return f"ref is stale: betake dismissed {role}{named}, which held it"


def unanswered_dialog_notice(dialog: Mapping[str, object]) -> str:
    kind, message = dialog.get("kind"), dialog.get("message")
    return (
        f"dismissed {kind} {json.dumps(message, ensure_ascii=False)}, "
        "which was left unanswered, before running the command"
    )
