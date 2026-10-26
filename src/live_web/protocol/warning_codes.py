from __future__ import annotations

from typing import Final

BROWSER_RESTARTED: Final[str] = "browser_restarted"
POPUP_CLOSED_TAB_LIMIT: Final[str] = "popup_closed_tab_limit"
TABS_RECLAIMED: Final[str] = "tabs_reclaimed"

STABLE_WARNING_CODES: Final[frozenset[str]] = frozenset(
    {BROWSER_RESTARTED, POPUP_CLOSED_TAB_LIMIT, TABS_RECLAIMED}
)
