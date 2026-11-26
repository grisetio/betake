from __future__ import annotations

import json
import sys
from collections.abc import Mapping, Sequence
from datetime import date
from pathlib import Path

from .cases import (
    CASE_FILE,
    STREAMS,
    Case,
    CaseError,
    canonical,
    case_names,
    comparable,
    frame_text,
    load,
    today_in_dated_zone,
)
from .run import BinaryMissing, Outcome, binary, recorded, run


def _write_stream(case: Case, stream: str, data: bytes) -> bool:
    path = case.stream_path(stream)
    if path.exists() and path.read_bytes() == data:
        return False
    if not data and path.name == stream:
        if not path.exists():
            return False
        path.unlink()
        return True
    path.write_bytes(data)
    return True


def _recorded(
    case: Case, index: int, number: int, text: str, values: Mapping[str, str]
) -> dict[str, object]:
    where = f"{case.name}: frame {number + 1} on connection {index + 1}"
    try:
        message = json.loads(text)
    except ValueError:
        raise CaseError(f"{where} cannot be recorded: {text}") from None
    if not isinstance(message, dict) or frame_text(message) != text:
        raise CaseError(
            f"{where} is not compact ASCII JSON, so no receive object reproduces it: {text}"
        )
    return json.loads(comparable(recorded(text, values)))


def _recorded_connections(
    case: Case,
    data: dict[str, object],
    actual: Sequence[Sequence[str]],
    values: Mapping[str, str],
) -> list[list[dict[str, object]]]:
    scripted = data.get("connections", [])
    assert isinstance(scripted, list)
    rewritten: list[list[dict[str, object]]] = []
    for index, messages in enumerate(actual):
        steps = list(scripted[index]) if index < len(scripted) else []
        for number, text in enumerate(messages):
            if number == len(steps):
                steps.append({"send": []})
            step = {
                key: value for key, value in steps[number].items() if key != "receive"
            }
            steps[number] = {
                "receive": _recorded(case, index, number, text, values),
                **step,
            }
        rewritten.append(steps)
    rewritten.extend(scripted[len(actual) :])
    return rewritten


def record(name: str, executable: Path) -> list[str] | date:
    case = load(name)
    waiting = case.waits_until(today_in_dated_zone())
    if waiting is not None:
        return waiting
    outcome: Outcome = run(case, executable)
    changed = [
        stream
        for stream in STREAMS
        if case.streams[stream] == "pipe"
        and _write_stream(
            case,
            stream,
            recorded(getattr(outcome, stream).decode("latin-1"), outcome.values).encode(
                "latin-1"
            ),
        )
    ]
    where = case.directory / CASE_FILE
    data = json.loads(where.read_text(encoding="utf-8"))
    data["exit"] = outcome.exit
    if outcome.connections or "connections" in data:
        data["connections"] = _recorded_connections(
            case, data, outcome.connections, outcome.values
        )
    text = canonical(data)
    if text != where.read_text(encoding="utf-8"):
        where.write_text(text, encoding="utf-8")
        changed.append(CASE_FILE)
    return changed


def main(arguments: Sequence[str]) -> int:
    try:
        executable = binary()
    except BinaryMissing as error:
        print(error, file=sys.stderr)
        return 2
    names = list(arguments) or case_names()
    unknown = sorted(set(names) - set(case_names()))
    if unknown:
        print(f"no such cases: {', '.join(unknown)}", file=sys.stderr)
        return 2
    ran = 0
    rewritten = 0
    waiting = 0
    failed = 0
    for name in names:
        try:
            changed = record(name, executable)
        except CaseError as error:
            print(error, file=sys.stderr)
            failed += 1
            continue
        if isinstance(changed, date):
            print(f"{name}: runs from {changed.isoformat()}, so it was not recorded")
            waiting += 1
            continue
        ran += 1
        if changed:
            rewritten += 1
            print(f"{name}: rewrote {', '.join(changed)}")
    print(
        "; ".join(
            [
                f"recorded {ran} cases from {executable}",
                f"{rewritten} changed",
                *([f"{waiting} not yet due"] if waiting else []),
                *([f"{failed} failed"] if failed else []),
                "review with git diff",
            ]
        )
    )
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
