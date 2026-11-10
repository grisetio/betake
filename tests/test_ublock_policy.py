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
    PHISHING_FILTER_LIST,
    SHIPPED_PHISHING_LIST,
    UBLOCK_ID,
    installed_addons,
    shipped_filter_lists,
    ublock_policy_arguments,
    ublock_shipping_phishing_list,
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


PHISHING_REMOTE = "https://malware-filter.gitlab.io/phishing-filter/phishing-filter.txt"
PHISHING_CDNS = ["https://curbengh.github.io/phishing-filter/phishing-filter.txt"]
PHISHING_LIST = b"! Title: Phishing fixture\n||phishing.invalid^\n"


class ShippedPhishingListTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.ublock = write_ublock(
            self.root,
            {
                **UBLOCK_1_75_ASSETS,
                PHISHING_FILTER_LIST: {
                    "content": "filters",
                    "off": True,
                    "contentURL": PHISHING_REMOTE,
                    "cdnURLs": PHISHING_CDNS,
                },
            },
        )
        (self.ublock / "js").mkdir()
        (self.ublock / "js" / "start.js").write_text("start", "utf-8")
        self.phishing_list = self.root / "phishing-filter.txt"
        self.phishing_list.write_bytes(PHISHING_LIST)
        self.destination = self.root / "home" / "addons" / UBLOCK_ID

    def shipped(self) -> Path:
        return ublock_shipping_phishing_list(
            self.ublock, self.phishing_list, self.destination
        )

    def test_the_copy_loads_the_phishing_list_locally_after_its_remote_sources(
        self,
    ) -> None:
        shipped = self.shipped()

        assets = json.loads((shipped / ASSETS_IN_ADDON).read_text("utf-8"))
        self.assertEqual(
            {
                "content": "filters",
                "off": True,
                "contentURL": [PHISHING_REMOTE, SHIPPED_PHISHING_LIST.as_posix()],
                "cdnURLs": PHISHING_CDNS,
            },
            assets[PHISHING_FILTER_LIST],
        )
        self.assertEqual(PHISHING_LIST, (shipped / SHIPPED_PHISHING_LIST).read_bytes())
        self.assertEqual("start", (shipped / "js" / "start.js").read_text("utf-8"))
        others = {
            key: value
            for key, value in UBLOCK_1_75_ASSETS.items()
            if key != PHISHING_FILTER_LIST
        }
        self.assertEqual(
            others,
            {
                key: value
                for key, value in assets.items()
                if key != PHISHING_FILTER_LIST
            },
        )
        self.assertEqual(
            shipped_filter_lists(self.ublock), shipped_filter_lists(shipped)
        )

    def test_an_unchanged_copy_is_reused_and_a_new_list_replaces_it(self) -> None:
        stamp = (self.shipped() / ASSETS_IN_ADDON).stat().st_mtime_ns
        self.assertEqual(stamp, (self.shipped() / ASSETS_IN_ADDON).stat().st_mtime_ns)

        self.phishing_list.write_bytes(PHISHING_LIST + b"||other.invalid^\n")

        self.assertEqual(
            self.phishing_list.read_bytes(),
            (self.shipped() / SHIPPED_PHISHING_LIST).read_bytes(),
        )
        self.assertEqual(
            [self.destination.name],
            [entry.name for entry in self.destination.parent.iterdir()],
        )

    def test_a_missing_or_empty_list_or_unlisted_phishing_asset_refuses_the_launch(
        self,
    ) -> None:
        self.phishing_list.write_bytes(b"\n")
        with self.assertRaises(ProtocolError):
            self.shipped()
        self.phishing_list.unlink()
        with self.assertRaises(ProtocolError):
            self.shipped()
        self.phishing_list.write_bytes(PHISHING_LIST)
        (self.ublock / ASSETS_IN_ADDON).write_text(
            json.dumps(UBLOCK_1_75_ASSETS | {PHISHING_FILTER_LIST: None}), "utf-8"
        )
        with self.assertRaises(ProtocolError):
            self.shipped()
        self.assertEqual([], list(self.destination.parent.iterdir()))

    def test_only_uBO_is_replaced_and_only_when_a_list_is_given(self) -> None:
        consent = write_consent(self.root)
        addons = {UBLOCK_ID: self.ublock, "gdpr@cavi.au.dk": consent}
        directory = self.destination.parent

        self.assertEqual(addons, installed_addons(addons, None, directory))
        self.assertEqual(
            {**addons, UBLOCK_ID: self.destination},
            installed_addons(addons, self.phishing_list, directory),
        )
        self.assertEqual(
            {"gdpr@cavi.au.dk": consent},
            installed_addons(
                {"gdpr@cavi.au.dk": consent}, self.phishing_list, directory
            ),
        )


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
