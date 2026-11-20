from __future__ import annotations

import json
import re
from collections.abc import Sequence
from typing import Final

_IDENTIFIER: Final = re.compile(r"[A-Za-z_$][\w$]*")
_PATH_STEP: Final = re.compile(
    r"\.(?P<key>[A-Za-z_$][\w$]*)|\[(?P<index>[0-9]+)\]|\[(?P<quoted>\"(?:[^\"\\]|\\.)*\")\]"
)


def parse_path(text: str) -> tuple[str | int, ...]:
    rest = text.strip()
    if rest.startswith("$"):
        rest = rest[1:]
    elif rest and not rest.startswith((".", "[")):
        rest = "." + rest
    steps: list[str | int] = []
    position = 0
    while position < len(rest):
        match = _PATH_STEP.match(rest, position)
        if match is None:
            raise ValueError(
                f'PATH must look like $.items[0].name or $["a key"], not {text!r}'
            )
        if match["key"] is not None:
            steps.append(match["key"])
        elif match["index"] is not None:
            steps.append(int(match["index"]))
        else:
            steps.append(json.loads(match["quoted"]))
        position = match.end()
    return tuple(steps)


def format_path(steps: Sequence[str | int]) -> str:
    parts = ["$"]
    for step in steps:
        if isinstance(step, int):
            parts.append(f"[{step}]")
        elif _IDENTIFIER.fullmatch(step):
            parts.append(f".{step}")
        else:
            parts.append(f"[{json.dumps(step, ensure_ascii=False)}]")
    return "".join(parts)
