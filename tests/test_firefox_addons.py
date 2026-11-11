from __future__ import annotations

import dataclasses
import json
import tempfile
import unittest
from pathlib import Path

from betake.firefox_addons import addon_id, addon_policy_arguments
from betake.firefox_driver import (
    EXECUTABLE_IN_APP,
    EXTENSION_ID,
    FORMER_EXTENSION_IDS,
    POLICY_ARGUMENTS,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    experiment_path,
    plan_launch,
    prepare_profile,
)
from betake.firefox_install import policies_document
from betake.protocol import ProtocolError
from betake.ublock_policy import (
    ASSETS_IN_ADDON,
    PHISHING_FILTER_LIST,
    SHIPPED_PHISHING_LIST,
    USER_FILTERS,
)

RELEASE = FirefoxRelease("159.0", "20261027000000")
UBLOCK_ID = "uBlock0@raymondhill.net"
CONSENT_ID = "gdpr@cavi.au.dk"


def write_addon(directory: Path, manifest: dict[str, object]) -> Path:
    directory.mkdir(parents=True)
    (directory / "manifest.json").write_text(json.dumps(manifest), "utf-8")
    return directory


def gecko(identifier: str, key: str = "browser_specific_settings") -> dict[str, object]:
    return {"manifest_version": 2, key: {"gecko": {"id": identifier}}}


class FirefoxAddonTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        app = self.root / "browser" / "Firefox.app"
        (app / EXECUTABLE_IN_APP).parent.mkdir(parents=True)
        (app / EXECUTABLE_IN_APP).touch()
        self.ublock = write_addon(self.root / "ublock", gecko(UBLOCK_ID))
        (self.ublock / ASSETS_IN_ADDON).parent.mkdir()
        (self.ublock / ASSETS_IN_ADDON).write_text(
            json.dumps(
                {
                    "easylist": {"content": "filters"},
                    PHISHING_FILTER_LIST: {"content": "filters", "off": True},
                }
            ),
            "utf-8",
        )
        self.consent = write_addon(
            self.root / "consent", gecko(CONSENT_ID, "applications")
        )

    def config(self, **changes: object) -> FirefoxDriverConfig:
        config = FirefoxDriverConfig(
            profile_dir=self.root / "profile",
            browser_dir=self.root / "browser",
            build=FirefoxBuild.PATCHED,
            release=RELEASE,
            profile_authority_path=self.root / "authority.json",
            addon_paths=(self.ublock, self.consent),
        )
        return dataclasses.replace(config, **changes)

    def prepared(self, config: FirefoxDriverConfig) -> Path:
        prepare_profile(config, plan_launch(config, self.root / "channel", {}))
        return config.profile_dir / "extensions"

    def test_each_addon_is_a_pointer_beside_the_experiment(self) -> None:
        extensions = self.prepared(self.config())

        self.assertEqual(
            {f"{EXTENSION_ID}.xpi", UBLOCK_ID, CONSENT_ID},
            {entry.name for entry in extensions.iterdir()},
        )
        self.assertEqual(str(self.ublock), (extensions / UBLOCK_ID).read_text("utf-8"))
        self.assertEqual(
            str(self.consent), (extensions / CONSENT_ID).read_text("utf-8")
        )
        self.assertEqual(0o600, (extensions / UBLOCK_ID).stat().st_mode & 0o777)

    def test_a_given_phishing_list_points_uBO_at_a_copy_that_ships_it(self) -> None:
        phishing_list = self.root / "phishing-filter.txt"
        phishing_list.write_text("||phishing.invalid^\n", "utf-8")
        config = self.config(phishing_list=phishing_list)

        extensions = self.prepared(config)

        shipped = Path((extensions / UBLOCK_ID).read_text("utf-8"))
        self.assertEqual(config.browser_home / "addons" / UBLOCK_ID, shipped)
        self.assertEqual(
            phishing_list.read_bytes(), (shipped / SHIPPED_PHISHING_LIST).read_bytes()
        )
        self.assertEqual(
            str(self.consent), (extensions / CONSENT_ID).read_text("utf-8")
        )
        self.assertEqual(
            plan_launch(self.config(), self.root / "channel", {}).arguments,
            plan_launch(config, self.root / "channel", {}).arguments,
        )

    def test_a_driver_left_under_a_former_name_is_removed(self) -> None:
        config = self.config()
        extensions = config.profile_dir / "extensions"
        extensions.mkdir(parents=True)
        for former in FORMER_EXTENSION_IDS:
            (extensions / f"{former}.xpi").write_bytes(b"former driver")

        self.prepared(config)

        self.assertEqual(
            {f"{EXTENSION_ID}.xpi", UBLOCK_ID, CONSENT_ID},
            {entry.name for entry in extensions.iterdir()},
        )

    def test_an_unchanged_pointer_is_left_alone(self) -> None:
        config = self.config()
        pointer = self.prepared(config) / UBLOCK_ID
        first = pointer.stat().st_mtime_ns

        self.prepared(config)

        self.assertEqual(first, pointer.stat().st_mtime_ns)

    def test_disabled_or_dropped_addons_leave_only_the_experiment(self) -> None:
        extensions = self.prepared(self.config())

        self.prepared(self.config(addon_paths=(self.consent,)))
        self.assertEqual(
            {f"{EXTENSION_ID}.xpi", CONSENT_ID},
            {entry.name for entry in extensions.iterdir()},
        )

        self.prepared(self.config(disable_addons=True))
        self.assertEqual(
            [f"{EXTENSION_ID}.xpi"], [entry.name for entry in extensions.iterdir()]
        )
        self.assertTrue(experiment_path(self.config().profile_dir).is_file())

    def test_each_addon_has_its_update_check_disabled_by_policy(self) -> None:
        launch = plan_launch(self.config(), self.root / "channel", {})

        expected_policies = (
            *POLICY_ARGUMENTS,
            f"-ExtensionSettings__{UBLOCK_ID}__updates_disabled",
            "true",
            f"-ExtensionSettings__{CONSENT_ID}__updates_disabled",
            "true",
            *(
                argument
                for index, filter_list in enumerate(
                    (USER_FILTERS, "easylist", PHISHING_FILTER_LIST)
                )
                for argument in (
                    f"-3rdparty__Extensions__{UBLOCK_ID}__toOverwrite__filterLists__{index}",
                    filter_list,
                )
            ),
        )
        self.assertEqual(policies_document(expected_policies), launch.policies)
        self.assertEqual((), addon_policy_arguments(()))

    def test_the_launch_names_only_enabled_addons(self) -> None:
        enabled = FirefoxDriver(self.config()).launch_configuration()
        disabled = FirefoxDriver(
            self.config(disable_addons=True)
        ).launch_configuration()

        assert enabled is not None and disabled is not None
        self.assertEqual((UBLOCK_ID, CONSENT_ID), enabled.addons)
        self.assertEqual((), disabled.addons)

    def test_an_addon_without_a_gecko_id_or_with_a_shared_one_is_refused(
        self,
    ) -> None:
        anonymous = write_addon(self.root / "anonymous", {"manifest_version": 3})
        twin = write_addon(self.root / "twin", gecko(UBLOCK_ID))

        with self.assertRaises(ProtocolError):
            addon_id(anonymous)
        with self.assertRaises(ProtocolError):
            addon_id(self.root / "missing")
        with self.assertRaises(ProtocolError):
            self.prepared(self.config(addon_paths=(self.ublock, twin)))


if __name__ == "__main__":
    unittest.main()
