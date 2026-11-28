from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from typing import cast

from tests.addon_support import (
    REMOTE_SCHEMES,
    UBLOCK_REMOTE_KEYS,
    offline_ublock,
)

ASSETS_IN_ADDON = Path("assets/assets.json")
PHISHING_FILTER_LIST = "curben-phishing"
USER_FILTERS = "user-filters"

PHISHING_URL = "http://127.0.0.1:9/phishing-filter.txt"
UBLOCK_ASSETS: dict[str, dict[str, object]] = {
    "assets.json": {
        "content": "internal",
        "contentURL": [
            "https://raw.githubusercontent.com/gorhill/uBlock/master/assets/assets.json",
            "assets/assets.json",
        ],
        "cdnURLs": ["https://ublockorigin.github.io/uAssetsCDN/filters/assets.json"],
    },
    "ublock-filters": {
        "content": "filters",
        "contentURL": [
            "https://ublockorigin.github.io/uAssets/filters/filters.txt",
            "assets/ublock/filters.min.txt",
        ],
        "cdnURLs": ["https://ublockorigin.pages.dev/filters/filters.min.txt"],
        "patchURLs": ["https://ublockorigin.pages.dev/filters/"],
    },
    "plowe-0": {
        "content": "filters",
        "updateAfter": 13,
        "contentURL": [
            "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=hosts",
            "assets/thirdparties/pgl.yoyo.org/as/serverlist.txt",
        ],
    },
    PHISHING_FILTER_LIST: {
        "content": "filters",
        "off": True,
        "contentURL": "https://malware-filter.gitlab.io/phishing-filter/phishing-filter.txt",
        "cdnURLs": ["https://curbengh.github.io/phishing-filter/phishing-filter.txt"],
    },
    "dpollock-0": {
        "content": "filters",
        "off": True,
        "contentURL": "https://someonewhocares.org/hosts/hosts",
    },
}


def shipped_filter_lists(ublock: Path) -> tuple[str, ...]:
    assets = json.loads((ublock / ASSETS_IN_ADDON).read_text("utf-8"))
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


def sources(asset: dict[str, object]) -> list[str]:
    urls = asset.get("contentURL", [])
    return [urls] if isinstance(urls, str) else list(cast("list[str]", urls))


class OfflineUBlockTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.source = Path(directory.name) / "source"
        (self.source / ASSETS_IN_ADDON).parent.mkdir(parents=True)
        (self.source / ASSETS_IN_ADDON).write_text(json.dumps(UBLOCK_ASSETS), "utf-8")
        self.copy = offline_ublock(
            self.source, Path(directory.name) / "copy", PHISHING_URL
        )
        self.assets: dict[str, dict[str, object]] = json.loads(
            (self.copy / ASSETS_IN_ADDON).read_text("utf-8")
        )

    def test_uBO_can_update_only_the_phishing_list_and_only_from_its_given_url(
        self,
    ) -> None:
        updatable = {
            key: [url for url in sources(asset) if url.startswith(REMOTE_SCHEMES)]
            for key, asset in self.assets.items()
            if asset.get("off") is not True or key == PHISHING_FILTER_LIST
        }

        self.assertEqual(
            {
                key: [PHISHING_URL] if key == PHISHING_FILTER_LIST else []
                for key in updatable
            },
            updatable,
        )
        self.assertEqual(
            [],
            [
                (key, name)
                for key, asset in self.assets.items()
                for name in UBLOCK_REMOTE_KEYS
                if name in asset
            ],
        )

    def test_the_offline_copy_selects_the_lists_uBO_ships_on(self) -> None:
        self.assertEqual(
            shipped_filter_lists(self.source), shipped_filter_lists(self.copy)
        )


if __name__ == "__main__":
    unittest.main()
