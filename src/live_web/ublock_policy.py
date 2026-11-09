from __future__ import annotations

import hashlib
import json
import shutil
from collections.abc import Mapping
from pathlib import Path
from typing import Final

from .protected_fs import ensure_private_directory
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
SHIPPED_PHISHING_LIST: Final = (
    Path("assets") / "thirdparties" / "phishing-filter" / "phishing-filter.txt"
)
SHIPPED_STAMP: Final = Path("live-web-shipped.json")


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


def _phishing_list_bytes(phishing_list: Path) -> bytes:
    try:
        content = phishing_list.read_bytes()
    except OSError as error:
        raise ProtocolError(
            BROWSER_CRASHED, f"the phishing list at {phishing_list} is unreadable"
        ) from error
    if not content.strip():
        raise ProtocolError(
            BROWSER_CRASHED, f"the phishing list at {phishing_list} is empty"
        )
    return content


def _content_urls(asset: dict[str, object]) -> list[str]:
    urls = asset.get("contentURL", [])
    listed = [urls] if isinstance(urls, str) else urls
    if not isinstance(listed, list) or not all(isinstance(url, str) for url in listed):
        raise ProtocolError(
            BROWSER_CRASHED, "uBlock Origin lists the phishing list without sources"
        )
    return [url for url in listed if url != SHIPPED_PHISHING_LIST.as_posix()]


def _ship(ublock: Path, content: bytes, stamp: str, staged: Path) -> None:
    shutil.copytree(ublock, staged, copy_function=shutil.copyfile)
    for directory in (staged, *(path for path in staged.rglob("*") if path.is_dir())):
        directory.chmod(0o700)
    assets_path = staged / ASSETS_IN_ADDON
    assets = json.loads(assets_path.read_text("utf-8"))
    asset = assets.get(PHISHING_FILTER_LIST) if isinstance(assets, dict) else None
    if not isinstance(asset, dict):
        raise ProtocolError(
            BROWSER_CRASHED, f"uBlock Origin at {ublock} lists no phishing list"
        )
    asset["contentURL"] = [*_content_urls(asset), SHIPPED_PHISHING_LIST.as_posix()]
    assets_path.write_text(json.dumps(assets), "utf-8")
    (staged / SHIPPED_PHISHING_LIST).parent.mkdir(parents=True, exist_ok=True)
    (staged / SHIPPED_PHISHING_LIST).write_bytes(content)
    (staged / SHIPPED_STAMP).write_text(stamp, "utf-8")


def ublock_shipping_phishing_list(
    ublock: Path, phishing_list: Path, destination: Path
) -> Path:
    content = _phishing_list_bytes(phishing_list)
    stamp = json.dumps(
        {
            "ublock": str(ublock.resolve()),
            "phishing_list": hashlib.sha256(content).hexdigest(),
        }
    )
    try:
        if (destination / SHIPPED_STAMP).read_text("utf-8") == stamp:
            return destination
    except (OSError, UnicodeError):
        pass
    ensure_private_directory(destination.parent)
    staged = destination.with_name(f".{destination.name}.staged")
    shutil.rmtree(staged, ignore_errors=True)
    try:
        _ship(ublock, content, stamp, staged)
    except (OSError, UnicodeError, ValueError) as error:
        shutil.rmtree(staged, ignore_errors=True)
        raise ProtocolError(
            BROWSER_CRASHED,
            f"uBlock Origin at {ublock} could not take the phishing list",
        ) from error
    except ProtocolError:
        shutil.rmtree(staged, ignore_errors=True)
        raise
    shutil.rmtree(destination, ignore_errors=True)
    staged.replace(destination)
    return destination


def installed_addons(
    addons: Mapping[str, Path], phishing_list: Path | None, directory: Path
) -> dict[str, Path]:
    ublock = addons.get(UBLOCK_ID)
    if ublock is None or phishing_list is None:
        return dict(addons)
    return {
        **addons,
        UBLOCK_ID: ublock_shipping_phishing_list(
            ublock, phishing_list, directory / UBLOCK_ID
        ),
    }
