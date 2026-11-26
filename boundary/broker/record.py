from __future__ import annotations

import json
import sys
from collections.abc import Sequence
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import cast

from .cases import (
    CASE_FILE,
    Adapter,
    Case,
    CaseError,
    Closed,
    Exit,
    Files,
    Journal,
    Output,
    Receive,
    canonical,
    case_names,
    frame_text,
    load,
)
from .journal import stored_row
from .placeholders import Template, Unpinned
from .run import BinaryMissing, Outcome, Seen, binary, differences, recorded, run

RUNS = 2


def _frame(where: str, seen: Seen) -> object:
    message = json.loads(seen.text)
    if not isinstance(message, dict) or frame_text(message) != seen.text:
        raise CaseError(
            f"{where} is not compact ASCII JSON, so no frame object reproduces it: "
            f"{seen.text}"
        )
    return message


def _expectation(
    template: Template,
    where: str,
    step: object,
    raw: dict[str, object],
    first: Outcome,
    second: Outcome,
    seen: tuple[object, object],
) -> dict[str, object]:
    a, b = seen
    match step:
        case Receive(connection=name) | Closed(connection=name):
            left, right = cast("Seen", a), cast("Seen", b)
            if left.kind != right.kind:
                raise CaseError(f"{where} saw {left.kind} once and {right.kind} once")
            if left.kind == "closed":
                return {"closed": name}
            if left.kind != "frame":
                raise CaseError(f"{where} saw {left.kind} {left.text}".rstrip())
            return {
                "receive": name,
                "frame": template.value(
                    recorded(_frame(where, left), first.root),
                    recorded(_frame(where, right), second.root),
                    "frame",
                    where,
                ),
            }
        case Journal(query=query):
            if not isinstance(a, list) or not isinstance(b, list):
                raise CaseError(f"{where}: {a if not isinstance(a, list) else b}")
            rows = cast(
                "list[dict[str, object]]",
                template.value(
                    recorded(a, first.root), recorded(b, second.root), "rows", where
                ),
            )
            return {"journal": query, "rows": [stored_row(query, row) for row in rows]}
        case Files():
            if a != b:
                raise CaseError(f"{where} saw {a} once and {b} once")
            return {"files": a}
        case Adapter():
            for observed in seen:
                if not isinstance(observed, list):
                    raise CaseError(f"{where}: {observed}")
            return {
                "adapter": template.value(
                    recorded(a, first.root), recorded(b, second.root), "adapter", where
                )
            }
        case Exit():
            if a != b:
                raise CaseError(f"{where} saw {a} once and {b} once")
            return {"exit": a}
        case Output():
            if a != b:
                raise CaseError(f"{where} saw {a!r} once and {b!r} once")
            return {"output": a}
        case _:
            for observed in seen:
                if observed is not None:
                    raise CaseError(f"{where}: {observed}")
            return raw


def record(name: str, executable: Path) -> bool:
    case = load(name)
    with ThreadPoolExecutor(max_workers=RUNS) as pool:
        first, second = pool.map(lambda _: run(case, executable), range(RUNS))
    for outcome in (first, second):
        if outcome.problem is not None:
            raise CaseError(f"{name}: {outcome.problem}\n{outcome.log}")
    where = case.directory / CASE_FILE
    data = json.loads(where.read_text(encoding="utf-8"))
    template = Template(timed=not case.clock)
    try:
        data["steps"] = [
            _expectation(
                template,
                f"{name}: steps[{number}]",
                step,
                raw,
                first,
                second,
                (a, b),
            )
            for number, (step, raw, a, b) in enumerate(
                zip(
                    case.steps,
                    data["steps"],
                    first.observations,
                    second.observations,
                    strict=True,
                )
            )
        ]
    except Unpinned as error:
        raise CaseError(
            f"{error}; the case must pin it before it can be recorded"
        ) from None
    text = canonical(data)
    changed = text != where.read_text(encoding="utf-8")
    if changed:
        where.write_text(text, encoding="utf-8")
    rerecorded: Case = load(name)
    for outcome in (first, second):
        left = differences(rerecorded, outcome)
        if left:
            raise CaseError(
                "\n".join([f"{name}: the recording does not match its own run:", *left])
            )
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
    failed = 0
    for name in names:
        try:
            changed = record(name, executable)
        except CaseError as error:
            print(error, file=sys.stderr)
            failed += 1
            continue
        if changed:
            rewritten += 1
            print(f"{name}: rewrote {CASE_FILE}")
    print(
        f"recorded {len(names)} cases from {executable}, each run {RUNS} times; "
        f"{rewritten} changed; review with git diff"
    )
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
