from __future__ import annotations

import json
import sys
from collections.abc import Sequence
from pathlib import Path

from .broker import Received
from .cases import (
    CASE_FILE,
    STREAMS,
    Case,
    CaseError,
    canonical,
    case_names,
    load,
)
from .run import BinaryMissing, Outcome, binary, run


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


def _recorded_connections(
    data: dict[str, object], actual: Sequence[Sequence[Received]]
) -> list[list[dict[str, object]]]:
    scripted = data.get("connections", [])
    assert isinstance(scripted, list)
    recorded: list[list[dict[str, object]]] = []
    for index, messages in enumerate(actual):
        steps = list(scripted[index]) if index < len(scripted) else []
        for number, message in enumerate(messages):
            if number == len(steps):
                steps.append({"send": []})
            step = dict(steps[number])
            step["receive"] = message
            steps[number] = {"receive": step.pop("receive"), **step}
        recorded.append(steps)
    recorded.extend(scripted[len(actual) :])
    return recorded


def record(name: str, executable: Path) -> list[str]:
    case = load(name)
    outcome: Outcome = run(case, executable)
    changed = [
        stream
        for stream in STREAMS
        if _write_stream(case, stream, getattr(outcome, stream))
    ]
    where = case.directory / CASE_FILE
    data = json.loads(where.read_text(encoding="utf-8"))
    data["exit"] = outcome.exit
    if outcome.connections or "connections" in data:
        data["connections"] = _recorded_connections(data, outcome.connections)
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
    rewritten = 0
    for name in names:
        try:
            changed = record(name, executable)
        except CaseError as error:
            print(error, file=sys.stderr)
            return 1
        if changed:
            rewritten += 1
            print(f"{name}: rewrote {', '.join(changed)}")
    print(
        f"recorded {len(names)} cases from {executable}; {rewritten} changed; review with git diff"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
