from __future__ import annotations

import json
import re
from collections.abc import Iterable
from dataclasses import asdict, dataclass, field

DIRECT_FETCH_PATTERN = re.compile(
    r"(?<![\w-])(curl|wget|nc|ncat|lynx|w3m|httpie)(?![\w-])"
    r"|urllib|urlopen|requests\.|httpx"
)
BETAKE_PATTERN = re.compile(r"(?<![\w./-])betake(?![\w-])")
SKILL_READ_PATTERN = re.compile(r"^\s*(cat|head|sed|bat|less)\b[^;&|]*\bSKILL\.md\s*$")
COMMAND_SEPARATOR_PATTERN = re.compile(r"[\n;|&]+")
OWN_ARTIFACT_PATTERN = re.compile(
    r"/(?:looks/[0-9a-f]{32}\.png|capture/[0-9a-f]{32}"
    r"|downloads/[0-9a-f]{32}-[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?)"
    r"(?![\w./-])"
)
URL_PATTERN = re.compile(r"\b[a-z][a-z0-9+.-]*://", re.IGNORECASE)
SKILL_FILE_PATTERN = re.compile(r"(?:\A|/)SKILL\.md\Z")
READ_PREFIX = "read "


@dataclass(frozen=True)
class BashCall:
    command: str
    exit_code: int | None
    output_chars: int
    bypass: str | None
    output: str = field(default="", repr=False)


@dataclass
class PiRun:
    calls: list[BashCall] = field(default_factory=list)
    model_calls: int = 0
    input_tokens: int = 0
    cache_read_tokens: int = 0
    cache_write_tokens: int = 0
    output_tokens: int = 0
    final_answer: str = ""
    aborted: bool = False
    saw_usage: bool = False
    reported_model: str = ""
    thinking_level: str = ""

    @property
    def tool_calls(self) -> int:
        return len(self.calls)

    @property
    def prompt_tokens(self) -> int:
        return self.input_tokens + self.cache_read_tokens + self.cache_write_tokens

    @property
    def bypasses(self) -> list[BashCall]:
        return [call for call in self.calls if call.bypass is not None]

    @property
    def tool_output_chars(self) -> int:
        return sum(call.output_chars for call in self.calls)

    def to_json(self) -> dict[str, object]:
        return {
            "tool_calls": self.tool_calls,
            "model_calls": self.model_calls,
            "input_tokens": self.input_tokens,
            "cache_read_tokens": self.cache_read_tokens,
            "cache_write_tokens": self.cache_write_tokens,
            "prompt_tokens": self.prompt_tokens,
            "output_tokens": self.output_tokens,
            "tool_output_chars": self.tool_output_chars,
            "bypass_count": len(self.bypasses),
            "aborted": self.aborted,
            "reported_model": self.reported_model,
            "thinking_level": self.thinking_level,
            "final_answer": self.final_answer,
            "commands": [
                {
                    name: value
                    for name, value in asdict(call).items()
                    if name != "output"
                }
                for call in self.calls
            ],
        }


def classify_bypass(command: str) -> str | None:
    if command.startswith(READ_PREFIX):
        path = command.removeprefix(READ_PREFIX)
        if _is_own_artifact(path) or SKILL_FILE_PATTERN.search(path):
            return None
        return "no_betake"
    if SKILL_READ_PATTERN.match(command) is not None:
        return None
    if BETAKE_PATTERN.search(command) is None:
        return None if _reads_only_own_artifacts(command) else "no_betake"
    if DIRECT_FETCH_PATTERN.search(_before_betake(command)) is not None:
        return "direct_fetch"
    return None


def _is_own_artifact(path: str) -> bool:
    match = OWN_ARTIFACT_PATTERN.search(path)
    return match is not None and match.end() == len(path)


def _reads_only_own_artifacts(command: str) -> bool:
    return (
        OWN_ARTIFACT_PATTERN.search(command) is not None
        and DIRECT_FETCH_PATTERN.search(command) is None
        and URL_PATTERN.search(command) is None
    )


def _before_betake(command: str) -> str:
    kept: list[str] = []
    for segment in COMMAND_SEPARATOR_PATTERN.split(command):
        match = BETAKE_PATTERN.search(segment)
        kept.append(segment if match is None else segment[: match.start()])
    return "\n".join(kept)


def parse_events(lines: Iterable[str]) -> PiRun:
    run = PiRun()
    commands: dict[str, str] = {}
    order: list[str] = []
    results: dict[str, tuple[int | None, str]] = {}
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
        if kind == "message_end":
            _record_assistant_message(run, event.get("message"), commands, order)
        elif kind == "tool_execution_end":
            call_id = event.get("toolCallId")
            if isinstance(call_id, str):
                results[call_id] = _result_summary(event)
        elif kind == "agent_settled":
            run.aborted = bool(event.get("aborted"))
    for call_id in order:
        exit_code, output = results.get(call_id, (None, ""))
        command = commands[call_id]
        run.calls.append(
            BashCall(command, exit_code, len(output), classify_bypass(command), output)
        )
    return run


def _record_assistant_message(
    run: PiRun,
    message: object,
    commands: dict[str, str],
    order: list[str],
) -> None:
    if not isinstance(message, dict) or message.get("role") != "assistant":
        return
    run.model_calls += 1
    provider, model = message.get("provider"), message.get("model")
    if isinstance(provider, str) and isinstance(model, str):
        run.reported_model = f"{provider}/{model}"
    level = message.get("thinkingLevel")
    if isinstance(level, str):
        run.thinking_level = level
    usage = message.get("usage")
    if isinstance(usage, dict):
        run.saw_usage = True
        run.input_tokens += _count(usage.get("input"))
        run.cache_read_tokens += _count(usage.get("cacheRead"))
        run.cache_write_tokens += _count(usage.get("cacheWrite"))
        run.output_tokens += _count(usage.get("output"))
    content = message.get("content")
    if not isinstance(content, list):
        return
    texts: list[str] = []
    for block in content:
        if not isinstance(block, dict):
            continue
        if block.get("type") == "toolCall" and block.get("name") in ("bash", "read"):
            arguments = block.get("arguments")
            call_id = block.get("id")
            if isinstance(arguments, dict) and isinstance(call_id, str):
                commands[call_id] = _command_text(block["name"], arguments)
                order.append(call_id)
        elif block.get("type") == "text" and isinstance(block.get("text"), str):
            texts.append(block["text"])
    if message.get("stopReason") == "stop":
        run.final_answer = "".join(texts)


def _command_text(tool: object, arguments: dict[str, object]) -> str:
    if tool == "read":
        path = arguments.get("path")
        return READ_PREFIX + (path if isinstance(path, str) else "")
    command = arguments.get("command")
    return command if isinstance(command, str) else ""


def _result_summary(event: dict[str, object]) -> tuple[int | None, str]:
    exit_code: int | None = None
    output = ""
    result = event.get("result")
    if isinstance(result, dict):
        structured = result.get("structuredContent")
        if isinstance(structured, dict):
            value = structured.get("exit_code")
            if isinstance(value, int):
                exit_code = value
        content = result.get("content")
        if isinstance(content, list):
            output = "".join(
                block["text"]
                for block in content
                if isinstance(block, dict) and isinstance(block.get("text"), str)
            )
    return exit_code, output


def _count(value: object) -> int:
    return value if isinstance(value, int) and not isinstance(value, bool) else 0
