"""Broker-owned accessibility snapshot formatting and observation refs."""

from __future__ import annotations

import json
from dataclasses import dataclass

from .driver import (
    DriverAccessibilityNode,
    DriverChildFrameSnapshot,
    DriverPageSnapshot,
)


def _json_string(value: str) -> str:
    if any(0xD800 <= ord(character) <= 0xDFFF for character in value):
        value = "".join(
            "\ufffd" if 0xD800 <= ord(character) <= 0xDFFF else character
            for character in value
        )
    return json.dumps(value, ensure_ascii=False)


_NAMED_REF_ROLES = frozenset(
    {
        "article",
        "cell",
        "heading",
        "listitem",
        "navigation",
        "region",
    }
)


@dataclass(frozen=True)
class _FrameEnd:
    number: int


@dataclass(frozen=True)
class PreparedSnapshot:
    """Rendered observation whose refs become active only after success."""

    workspace_id: str
    tab_id: str
    content: str
    refs: dict[str, object]


class SnapshotState:
    """Mint, format, and atomically activate observation-bound refs."""

    def __init__(self) -> None:
        self._next_ref: dict[str, int] = {}
        self._active: dict[tuple[str, str], dict[str, object]] = {}

    def prepare(
        self,
        workspace_id: str,
        tab_id: str,
        snapshot: DriverPageSnapshot,
        *,
        interactive_only: bool,
    ) -> PreparedSnapshot:
        refs: dict[str, object] = {}
        lines = [f"[tab={tab_id} url={_json_string(snapshot.url)}]"]
        next_frame = 1

        def mint(target: object) -> str:
            number = self._next_ref.get(workspace_id, 1)
            self._next_ref[workspace_id] = number + 1
            public_ref = f"@e{number}"
            refs[public_ref] = target
            return public_ref.removeprefix("@")

        stack: list[
            tuple[
                DriverAccessibilityNode | DriverChildFrameSnapshot | _FrameEnd,
                int,
            ]
        ] = [(part, 0) for part in reversed(snapshot.document.parts)]
        while stack:
            part, depth = stack.pop()
            indent = "  " * depth
            if isinstance(part, _FrameEnd):
                lines.append(f"{indent}[/frame {part.number}]")
                continue
            if isinstance(part, DriverAccessibilityNode):
                child_depth = depth
                if not interactive_only or part.interactive:
                    metadata: list[str] = []
                    if part.target is not None and (
                        part.interactive
                        or (
                            not interactive_only
                            and bool(part.name)
                            and part.role in _NAMED_REF_ROLES
                        )
                    ):
                        metadata.append(f"ref={mint(part.target)}")
                    metadata.extend(part.states)
                    name = "" if not part.name else f" {_json_string(part.name)}"
                    suffix = "".join(f" [{item}]" for item in metadata)
                    lines.append(f"{indent}- {part.role}{name}{suffix}")
                    child_depth += 1
                stack.extend((child, child_depth) for child in reversed(part.children))
                continue
            if not isinstance(part, DriverChildFrameSnapshot):
                raise TypeError("driver returned an unknown snapshot part")
            frame_number = next_frame
            next_frame += 1
            if part.document is None:
                lines.append(f"{indent}[frame {frame_number} unavailable]")
                continue
            lines.append(f"{indent}[frame {frame_number}]")
            stack.append((_FrameEnd(frame_number), depth))
            stack.extend((child, depth + 1) for child in reversed(part.document.parts))
        return PreparedSnapshot(
            workspace_id=workspace_id,
            tab_id=tab_id,
            content="\n".join(lines),
            refs=refs,
        )

    def commit(self, prepared: PreparedSnapshot) -> None:
        self._active[(prepared.workspace_id, prepared.tab_id)] = dict(prepared.refs)

    def resolve(self, workspace_id: str, tab_id: str, public_ref: str) -> object | None:
        """Return the exact target in a tab's active observation, if present."""

        return self._active.get((workspace_id, tab_id), {}).get(public_ref)
