from __future__ import annotations

import json
from collections.abc import Iterable

from benchmark.pi_stream import READ_PREFIX, BashCall, PiRun, classify_bypass

SKILL_PREFIX = "skill "


def parse_claude_events(lines: Iterable[str]) -> PiRun:
    run = PiRun()
    commands: dict[str, str] = {}
    order: list[str] = []
    results: dict[str, tuple[int | None, int]] = {}
    messages: set[str] = set()
    for line in lines:
        text = line.strip()
        if not text:
            continue
        try:
            event = json.loads(text)
        except json.JSONDecodeError:
            continue
        if not isinstance(event, dict):
            continue
        kind = event.get("type")
        if kind == "system" and event.get("subtype") == "init":
            model = event.get("model")
            if isinstance(model, str):
                run.reported_model = f"anthropic/{model}"
        elif kind == "assistant":
            _record_assistant(event.get("message"), commands, order, messages)
        elif kind == "user":
            _record_results(event.get("message"), results)
        elif kind == "result":
            _record_result(run, event)
    run.model_calls = len(messages)
    for call_id in order:
        exit_code, output_chars = results.get(call_id, (None, 0))
        command = commands[call_id]
        run.calls.append(
            BashCall(command, exit_code, output_chars, classify_bypass(command))
        )
    return run


def _record_assistant(
    message: object, commands: dict[str, str], order: list[str], messages: set[str]
) -> None:
    if not isinstance(message, dict):
        return
    message_id = message.get("id")
    if isinstance(message_id, str):
        messages.add(message_id)
    content = message.get("content")
    if not isinstance(content, list):
        return
    for block in content:
        if not isinstance(block, dict) or block.get("type") != "tool_use":
            continue
        call_id, arguments = block.get("id"), block.get("input")
        if not isinstance(call_id, str) or not isinstance(arguments, dict):
            continue
        if block.get("name") == "Bash":
            command = arguments.get("command")
            commands[call_id] = command if isinstance(command, str) else ""
        elif block.get("name") == "Read":
            path = arguments.get("file_path")
            commands[call_id] = READ_PREFIX + (path if isinstance(path, str) else "")
        elif block.get("name") == "Skill":
            skill = arguments.get("skill")
            commands[call_id] = SKILL_PREFIX + (skill if isinstance(skill, str) else "")
        else:
            continue
        order.append(call_id)


def _record_results(
    message: object, results: dict[str, tuple[int | None, int]]
) -> None:
    if not isinstance(message, dict):
        return
    content = message.get("content")
    if not isinstance(content, list):
        return
    for block in content:
        if not isinstance(block, dict) or block.get("type") != "tool_result":
            continue
        call_id = block.get("tool_use_id")
        if not isinstance(call_id, str):
            continue
        output = block.get("content")
        if isinstance(output, list):
            output_chars = sum(
                len(part["text"])
                for part in output
                if isinstance(part, dict) and isinstance(part.get("text"), str)
            )
        else:
            output_chars = len(output) if isinstance(output, str) else 0
        results[call_id] = (1 if block.get("is_error") is True else None, output_chars)


def _record_result(run: PiRun, event: dict[str, object]) -> None:
    answer = event.get("result")
    if isinstance(answer, str):
        run.final_answer = answer
    run.aborted = event.get("is_error") is True
    usage = event.get("usage")
    if isinstance(usage, dict):
        run.saw_usage = True
        run.input_tokens = _count(usage.get("input_tokens"))
        run.cache_read_tokens = _count(usage.get("cache_read_input_tokens"))
        run.cache_write_tokens = _count(usage.get("cache_creation_input_tokens"))
        run.output_tokens = _count(usage.get("output_tokens"))


def _count(value: object) -> int:
    return value if isinstance(value, int) and not isinstance(value, bool) else 0
