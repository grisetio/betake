from __future__ import annotations

import re
from collections.abc import Iterator, Sequence
from dataclasses import asdict, dataclass
from enum import StrEnum
from typing import Final

from benchmark.pi_stream import BashCall

BROWSER_STATE_CHANGED: Final = "browser_state_changed"
STALE_REF: Final = "stale_ref"
BETAKE_COMMAND: Final = re.compile(
    r"^\s*(?:[({]\s*)*(?:\w+=\S*\s+)*(?:(?:command|exec|time)\s+)*betake(?![\w.-])"
    r"(?P<arguments>.*)$",
    re.DOTALL,
)
DISCARDED_STDERR: Final = re.compile(
    r"(?:2|&)>\s*/dev/null|2>&-|(?<![\d&])>\s*/dev/null\s+2>&1"
)
CUTTERS: Final = frozenset({"head", "tail"})
LISTERS: Final = frozenset({"ls", "find", "stat", "du", "tree"})
DOWNLOADS_WORD: Final = re.compile(r"download", re.IGNORECASE)
POINT_OPTION: Final = "--at"
PIPELINE_BREAKS: Final = (";", "&&", "||", "&", "\n")


class Step(StrEnum):
    BETAKE = "betake"
    SLEEP = "sleep"
    LISTING = "listing"
    OTHER = "other"


@dataclass(frozen=True)
class Stage:
    text: str
    masked: str

    @property
    def program(self) -> str:
        words = self.masked.split()
        return words[0].lstrip("({") if words else ""


def _masked(command: str) -> str:
    masked: list[str] = []
    quote: str | None = None
    escaped = False
    for character in command:
        if escaped:
            masked.append(" ")
            escaped = False
        elif quote is not None:
            if character == quote:
                quote = None
                masked.append(character)
            elif character == "\\" and quote == '"':
                escaped = True
                masked.append(" ")
            else:
                masked.append(" " if character != "\n" else "\n")
        elif character == "\\":
            escaped = True
            masked.append(character)
        elif character in "'\"":
            quote = character
            masked.append(character)
        else:
            masked.append(character)
    return "".join(masked)


def pipelines(command: str) -> list[list[Stage]]:
    masked = _masked(command)
    found: list[list[Stage]] = []
    current: list[Stage] = []
    start = index = 0

    def cut(end: int) -> None:
        if masked[start:end].strip():
            current.append(Stage(command[start:end], masked[start:end]))

    while index < len(masked):
        pair = masked[index : index + 2]
        if (
            pair in ("&&", "||")
            or masked[index] in (";", "\n")
            or (
                masked[index] == "&"
                and masked[index - 1 : index] not in (">", "2")
                and masked[index + 1 : index + 2] != ">"
            )
        ):
            cut(index)
            if current:
                found.append(current)
            current = []
            index += 2 if pair in ("&&", "||") else 1
            start = index
            continue
        if masked[index] == "|":
            cut(index)
            index += 1
            start = index
            continue
        index += 1
    cut(len(masked))
    if current:
        found.append(current)
    return found


def betake_arguments(stage: Stage) -> list[str] | None:
    match = BETAKE_COMMAND.match(stage.masked)
    if match is None:
        return None
    return stage.text[match.start("arguments") :].split()


def subcommand(arguments: Sequence[str]) -> str | None:
    return next((word for word in arguments if not word.startswith("-")), None)


def at_point(arguments: Sequence[str]) -> bool:
    return any(
        word == POINT_OPTION or word.startswith(POINT_OPTION + "=")
        for word in arguments
    )


def step_of(stage: Stage) -> Step:
    if betake_arguments(stage) is not None:
        return Step.BETAKE
    if stage.program == "sleep":
        return Step.SLEEP
    if stage.program in LISTERS and DOWNLOADS_WORD.search(stage.text):
        return Step.LISTING
    return Step.OTHER


def refusals(output: str, code: str) -> int:
    return len(
        re.findall(
            rf"(?m)^\s*{code}:|\"code\"\s*:\s*\"{code}\"",
            output,
        )
    )


@dataclass(frozen=True)
class Friction:
    betake_calls: int = 0
    refused_browser_state_changed: int = 0
    refused_stale_ref: int = 0
    stderr_discarded: int = 0
    output_cut: int = 0
    sleeps_between: int = 0
    download_listings_between: int = 0
    point_clicks: int = 0
    snapshots: int = 0
    waits: int = 0
    log_reads: int = 0

    def to_json(self) -> dict[str, int]:
        return asdict(self)


def _betake_stages(pipeline: Sequence[Stage]) -> Iterator[tuple[int, list[str]]]:
    for index, stage in enumerate(pipeline):
        arguments = betake_arguments(stage)
        if arguments is not None:
            yield index, arguments


def measure_friction(calls: Sequence[BashCall]) -> Friction:
    betake_calls = state_changed = stale = discarded = cut = 0
    point_clicks = snapshots = waits = log_reads = 0
    steps: list[Step] = []
    for call in calls:
        state_changed += refusals(call.output, BROWSER_STATE_CHANGED)
        stale += refusals(call.output, STALE_REF)
        call_discarded = call_cut = False
        for pipeline in pipelines(call.command):
            steps.extend(step_of(stage) for stage in pipeline)
            for index, arguments in _betake_stages(pipeline):
                betake_calls += 1
                name = subcommand(arguments)
                if name == "snapshot":
                    snapshots += 1
                if name == "wait":
                    waits += 1
                if name == "logs":
                    log_reads += 1
                if name == "click" and at_point(arguments):
                    point_clicks += 1
                if DISCARDED_STDERR.search(pipeline[index].masked):
                    call_discarded = True
                if any(stage.program in CUTTERS for stage in pipeline[index + 1 :]):
                    call_cut = True
        discarded += call_discarded
        cut += call_cut
    betake_at = [index for index, step in enumerate(steps) if step is Step.BETAKE]
    between = steps[betake_at[0] + 1 : betake_at[-1]] if len(betake_at) > 1 else []
    return Friction(
        betake_calls=betake_calls,
        refused_browser_state_changed=state_changed,
        refused_stale_ref=stale,
        stderr_discarded=discarded,
        output_cut=cut,
        sleeps_between=sum(1 for step in between if step is Step.SLEEP),
        download_listings_between=sum(1 for step in between if step is Step.LISTING),
        point_clicks=point_clicks,
        snapshots=snapshots,
        waits=waits,
        log_reads=log_reads,
    )
