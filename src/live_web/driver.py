"""Private semantic browser-driver interface."""

from __future__ import annotations

from typing import Protocol


class SemanticDriver(Protocol):
    """Browser operations used by broker policy."""

    async def get_url(self, tab_id: str | None) -> str:
        """Return the current URL for the selected fake or real tab."""
        ...

    async def dispose_workspace_tabs(
        self, workspace_id: str, disposition: str
    ) -> None:
        """Close or release every tab owned by a closed workspace."""
        ...
