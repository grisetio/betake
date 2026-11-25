from __future__ import annotations

from typing import Final

BROWSER_RESTARTED: Final[str] = "browser_restarted"
HANDOFF_VIEW_FELL_BACK: Final[str] = "handoff_view_fell_back"
MACHINE_IDENTITY_CHANGED: Final[str] = "machine_identity_changed"
MACHINE_IDENTITY_SET_UP: Final[str] = "machine_identity_set_up"
POPUP_CLOSED_TAB_LIMIT: Final[str] = "popup_closed_tab_limit"
SECURITY_UPDATE_PENDING: Final[str] = "security_update_pending"
TABS_RECLAIMED: Final[str] = "tabs_reclaimed"

STABLE_WARNING_CODES: Final[frozenset[str]] = frozenset(
    {
        BROWSER_RESTARTED,
        HANDOFF_VIEW_FELL_BACK,
        MACHINE_IDENTITY_CHANGED,
        MACHINE_IDENTITY_SET_UP,
        POPUP_CLOSED_TAB_LIMIT,
        SECURITY_UPDATE_PENDING,
        TABS_RECLAIMED,
    }
)
