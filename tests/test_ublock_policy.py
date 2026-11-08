from __future__ import annotations

import dataclasses
import itertools
import json
import sys
import tempfile
import unittest
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from live_web.firefox_driver import (
    EXECUTABLE_IN_APP,
    FirefoxBuild,
    FirefoxDriverConfig,
    FirefoxRelease,
    plan_launch,
)
from live_web.protocol import ProtocolError
from live_web.ublock_policy import (
    ASSETS_IN_ADDON,
    MAX_POLICY_INDEX,
    UBLOCK_ID,
    shipped_filter_lists,
    ublock_policy_arguments,
)

UBLOCK_1_75_DEFAULTS = (
    "user-filters",
    "ublock-filters",
    "ublock-badware",
    "ublock-privacy",
    "ublock-unbreak",
    "ublock-quick-fixes",
    "easylist",
    "easyprivacy",
    "urlhaus-1",
    "plowe-0",
)
UBLOCK_1_75_ASSETS: dict[str, dict[str, object]] = {
    "assets.json": {"content": "internal"},
    "public_suffix_list.dat": {"content": "internal"},
    **{key: {"content": "filters"} for key in UBLOCK_1_75_DEFAULTS[1:]},
    "adguard-mobile": {"content": "filters", "off": True, "ua": "mobile"},
    "curben-phishing": {"content": "filters", "off": True},
    "fra-0": {"content": "filters", "off": True, "lang": "ar fr"},
}
SELECTED = [*UBLOCK_1_75_DEFAULTS, "curben-phishing"]
RELEASE = FirefoxRelease("159.0", "20261102114232")


def _slot(node: Any, subkey: str, following: str | None) -> Any:
    if isinstance(node, list):
        index = int(subkey)
        while len(node) <= index:
            node.append(None)
        if following is None:
            return node
        if node[index] is None:
            node[index] = [] if following.isdigit() else {}
        return node[index]
    if following is None:
        return node
    return node.setdefault(subkey, [] if following.isdigit() else {})


def unflatten(arguments: Sequence[str]) -> dict[str, Any]:
    tree: dict[str, Any] = {}
    for flag, value in zip(arguments[::2], arguments[1::2], strict=True):
        subkeys = flag.removeprefix("-").split("__")
        node: Any = tree
        for subkey, following in itertools.pairwise(subkeys):
            node = _slot(node, subkey, following)
        last = subkeys[-1]
        _slot(node, last, None)[int(last) if isinstance(node, list) else last] = value
    return tree


def write_ublock(root: Path, assets: dict[str, dict[str, object]]) -> Path:
    ublock = root / "ublock"
    (ublock / ASSETS_IN_ADDON).parent.mkdir(parents=True)
    (ublock / "manifest.json").write_text(
        json.dumps({"browser_specific_settings": {"gecko": {"id": UBLOCK_ID}}}),
        "utf-8",
    )
    (ublock / ASSETS_IN_ADDON).write_text(json.dumps(assets), "utf-8")
    return ublock


def write_consent(root: Path) -> Path:
    consent = root / "consent"
    consent.mkdir()
    (consent / "manifest.json").write_text(
        json.dumps({"applications": {"gecko": {"id": "gdpr@cavi.au.dk"}}}), "utf-8"
    )
    return consent


class FilterListPolicyTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_the_shipped_selection_is_user_filters_and_every_list_uBO_ships_on(
        self,
    ) -> None:
        ublock = write_ublock(self.root, UBLOCK_1_75_ASSETS)

        self.assertEqual(UBLOCK_1_75_DEFAULTS, shipped_filter_lists(ublock))

    def test_the_policy_adds_the_phishing_list_once(self) -> None:
        ublock = write_ublock(
            self.root,
            {**UBLOCK_1_75_ASSETS, "curben-phishing": {"content": "filters"}},
        )

        self.assertEqual(
            SELECTED,
            unflatten(ublock_policy_arguments({UBLOCK_ID: ublock}))["3rdparty"][
                "Extensions"
            ][UBLOCK_ID]["toOverwrite"]["filterLists"],
        )

    def test_an_unreadable_or_oversized_asset_list_refuses_the_launch(self) -> None:
        with self.assertRaises(ProtocolError):
            shipped_filter_lists(self.root)
        ublock = write_ublock(
            self.root,
            {
                f"list-{index}": {"content": "filters"}
                for index in range(MAX_POLICY_INDEX)
            },
        )
        with self.assertRaises(ProtocolError):
            ublock_policy_arguments({UBLOCK_ID: ublock})


@unittest.skipUnless(sys.platform == "darwin", "macOS takes policies as arguments")
class FirefoxDriverPolicyTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        app = self.root / "browser" / "Nightly.app"
        (app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
        (app / EXECUTABLE_IN_APP).touch()
        self.ublock = write_ublock(self.root, UBLOCK_1_75_ASSETS)
        self.consent = write_consent(self.root)

    def policies(self, **changes: object) -> dict[str, Any]:
        config = dataclasses.replace(
            FirefoxDriverConfig(
                profile_dir=self.root / "profile",
                browser_dir=self.root / "browser",
                build=FirefoxBuild.PATCHED,
                release=RELEASE,
                profile_authority_path=self.root / "authority.json",
                addon_paths=(self.ublock, self.consent),
            ),
            **changes,
        )
        arguments = plan_launch(config, self.root / "channel", {}).arguments
        return unflatten(arguments[arguments.index("-EnterprisePoliciesEnabled") :])

    def test_uBO_selects_its_shipped_lists_and_the_phishing_list(self) -> None:
        self.assertEqual(
            {"Extensions": {UBLOCK_ID: {"toOverwrite": {"filterLists": SELECTED}}}},
            self.policies()["3rdparty"],
        )

    def test_no_list_policy_without_uBO_or_with_addons_disabled(self) -> None:
        self.assertNotIn("3rdparty", self.policies(addon_paths=(self.consent,)))
        self.assertNotIn("3rdparty", self.policies(disable_addons=True))


if __name__ == "__main__":
    unittest.main()
