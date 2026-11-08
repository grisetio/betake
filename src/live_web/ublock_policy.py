from __future__ import annotations

import json
from collections.abc import Mapping
from pathlib import Path
from typing import Final

from .protocol import ProtocolError
from .protocol.errors import BROWSER_CRASHED

UBLOCK_ID: Final = "uBlock0@raymondhill.net"
PHISHING_FILTER_LIST: Final = "curben-phishing"
USER_FILTERS: Final = "user-filters"
ASSETS_IN_ADDON: Final = Path("assets") / "assets.json"
FILTER_LIST_POLICY: Final = (
    f"-3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists"
)
MAX_POLICY_INDEX: Final = 50


def shipped_filter_lists(ublock: Path) -> tuple[str, ...]:
    path = ublock / ASSETS_IN_ADDON
    try:
        assets = json.loads(path.read_text("utf-8"))
    except (OSError, UnicodeError, ValueError) as error:
        raise ProtocolError(
            BROWSER_CRASHED, f"uBlock Origin's asset list at {path} is unreadable"
        ) from error
    if not isinstance(assets, dict):
        raise ProtocolError(
            BROWSER_CRASHED, f"uBlock Origin at {ublock} lists no assets"
        )
    return (
        USER_FILTERS,
        *(
            key
            for key, asset in assets.items()
            if isinstance(asset, dict)
            and asset.get("content") == "filters"
            and asset.get("off") is not True
        ),
    )


def selected_filter_lists(ublock: Path) -> tuple[str, ...]:
    shipped = shipped_filter_lists(ublock)
    if PHISHING_FILTER_LIST in shipped:
        return shipped
    return (*shipped, PHISHING_FILTER_LIST)


def ublock_policy_arguments(addons: Mapping[str, Path]) -> tuple[str, ...]:
    ublock = addons.get(UBLOCK_ID)
    if ublock is None:
        return ()
    selected = selected_filter_lists(ublock)
    if len(selected) > MAX_POLICY_INDEX + 1:
        raise ProtocolError(
            BROWSER_CRASHED, "uBlock Origin selects more lists than a policy can carry"
        )
    return tuple(
        argument
        for index, filter_list in enumerate(selected)
        for argument in (f"{FILTER_LIST_POLICY}__{index}", filter_list)
    )
