"""Broker-owned accessibility snapshot formatting and observation refs."""

from __future__ import annotations

import json
from collections.abc import Mapping
from dataclasses import dataclass

from .driver import (
    DriverAccessibilityNode,
    DriverChildFrameSnapshot,
    DriverPageSnapshot,
)
from .frames import FrameMarkers
from .protocol import ProtocolError
from .protocol.errors import NOT_FOUND, STALE_REF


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
    marker: str


@dataclass(frozen=True)
class PreparedSnapshot:
    """Rendered observation whose refs become active only after success."""

    workspace_id: str
    tab_id: str
    content: str
    refs: dict[str, object]


class SnapshotState:
    """Mint, format, and atomically activate observation-bound refs.

    Ref counters and active sets last for the owning broker's lifetime and
    are not preserved across broker restart.
    """

    def __init__(self) -> None:
        self._next_ref: dict[str, int] = {}
        self._active: dict[tuple[str, str], dict[str, object]] = {}
        self._stale: dict[tuple[str, str], set[str]] = {}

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
        frames = FrameMarkers()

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
                lines.append(f"{indent}{part.marker}")
                continue
            if isinstance(part, DriverAccessibilityNode):
                child_depth = depth
                if not interactive_only or part.interactive:
                    metadata: list[str] = []
                    if part.interactive or (
                        not interactive_only
                        and bool(part.name)
                        and part.role in _NAMED_REF_ROLES
                    ):
                        if part.target is None:
                            raise ProtocolError(
                                "browser_crashed",
                                "driver returned a ref-eligible "
                                f"{part.role!r} node without an element target",
                            )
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
            if part.document is None:
                lines.append(f"{indent}{frames.unavailable()}")
                continue
            boundary = frames.attached()
            lines.append(f"{indent}{boundary.opening}")
            stack.append((_FrameEnd(boundary.closing), depth))
            stack.extend((child, depth + 1) for child in reversed(part.document.parts))
        return PreparedSnapshot(
            workspace_id=workspace_id,
            tab_id=tab_id,
            content="\n".join(lines),
            refs=refs,
        )

    def commit(self, prepared: PreparedSnapshot) -> None:
        key = (prepared.workspace_id, prepared.tab_id)
        previous = self._active.get(key, {})
        if previous:
            self._stale.setdefault(key, set()).update(previous)
        self._active[key] = dict(prepared.refs)

    def invalidate_tab(self, workspace_id: str, tab_id: str) -> None:
        """Expire every active ref for one owned tab."""

        key = (workspace_id, tab_id)
        active = self._active.pop(key, {})
        if active:
            self._stale.setdefault(key, set()).update(active)

    def invalidate_workspace(self, workspace_id: str) -> None:
        """Expire active refs for every tab owned by a workspace."""

        for candidate_workspace, tab_id in tuple(self._active):
            if candidate_workspace == workspace_id:
                self.invalidate_tab(workspace_id, tab_id)

    def expire_ref(self, workspace_id: str, tab_id: str, public_ref: str) -> None:
        """Expire one ref after the driver reports its target detached."""

        key = (workspace_id, tab_id)
        target = self._active.get(key, {}).pop(public_ref, None)
        if target is not None:
            self._stale.setdefault(key, set()).add(public_ref)

    def resolve(self, workspace_id: str, tab_id: str, public_ref: str) -> object:
        """Resolve one active ref without searching another tab or workspace."""

        key = (workspace_id, tab_id)
        target = self._active.get(key, {}).get(public_ref)
        if target is not None:
            return target
        if public_ref in self._stale.get(key, set()):
            raise ProtocolError(STALE_REF, "ref is stale")
        raise ProtocolError(NOT_FOUND, "ref was not found")

    def active_refs(self, workspace_id: str, tab_id: str) -> Mapping[str, object]:
        """Return a copy of the tab's active refs for contract diagnostics."""

        return dict(self._active.get((workspace_id, tab_id), {}))
