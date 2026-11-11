from __future__ import annotations

import os
import plistlib
import tempfile
import unittest
from pathlib import Path

from tests.outside_state_support import (
    Snapshot,
    changes,
    outside_state,
    update_directories,
)

BUNDLE_ID = "org.mozilla.nightlyunofficial"


class OutsideStateTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.home = self.root / "home"
        self.library = self.home / "Library"
        self.app = self.root / "build" / "dist" / "Nightly.app"
        (self.app / "Contents").mkdir(parents=True)
        with (self.app / "Contents" / "Info.plist").open("wb") as info:
            plistlib.dump({"CFBundleIdentifier": BUNDLE_ID}, info)
        self.updates = self.library / "Caches" / "Mozilla" / "updates"
        (self.updates / "Applications" / "Zen").mkdir(parents=True)
        (self.library / "Preferences").mkdir(parents=True)
        self.defaults: dict[str, dict[str, object]] = {}

    def snapshot(self) -> Snapshot:
        return outside_state(
            self.home, self.app, lambda domain: dict(self.defaults.get(domain, {}))
        )

    def changed_by(self, path: Path, payload: bytes = b"x") -> list[str]:
        before = self.snapshot()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(payload)
        return changes(before, self.snapshot())

    def test_the_launched_bundles_update_directory_drops_the_app_suffix(self) -> None:
        self.assertIn(
            self.updates / str(self.app).removesuffix(".app").lstrip("/"),
            update_directories(self.library / "Caches", self.app),
        )

    def test_an_update_directory_for_the_launched_bundle_is_a_change(self) -> None:
        (ours,) = update_directories(
            self.library / "Caches", Path(os.path.realpath(self.app))
        )
        changed = "\n".join(self.changed_by(ours / ".parentlock"))
        self.assertIn(f"{ours / '.parentlock'}: None", changed)
        self.assertIn(f"{self.updates}: Entry", changed)

    def test_the_update_directory_of_the_install_firefox_runs_from_is_a_change(
        self,
    ) -> None:
        install = Path(os.path.realpath(self.root)) / "profile-home" / "install"
        (ours,) = update_directories(self.library / "Caches", install)
        before = outside_state(
            self.home, self.app, lambda domain: {}, installs=(install,)
        )
        (ours / ".parentlock").parent.mkdir(parents=True)
        (ours / ".parentlock").write_bytes(b"x")
        after = outside_state(
            self.home, self.app, lambda domain: {}, installs=(install,)
        )
        self.assertIn(
            f"{ours / '.parentlock'}: None", "\n".join(changes(before, after))
        )

    def test_another_apps_update_directory_is_not_a_change(self) -> None:
        zen = self.updates / "Applications" / "Zen"
        self.assertEqual([], self.changed_by(zen / "active-update.xml"))

    def test_firefox_named_folders_and_the_bundle_are_watched_in_full(self) -> None:
        for path in (
            self.library / "Application Support" / "Firefox" / "Crash Reports" / "a",
            self.library / "Application Support" / "Mozilla" / "b",
            self.library / "Caches" / "Firefox" / "c",
            self.app / "Contents" / "Resources" / "d",
        ):
            with self.subTest(path=path):
                self.assertTrue(self.changed_by(path))

    def test_only_the_users_firefox_and_the_bundles_defaults_are_watched(
        self,
    ) -> None:
        preferences = self.library / "Preferences"
        for domain, watched in (
            ("org.mozilla.firefox", True),
            (BUNDLE_ID, True),
            ("org.mozilla.camoufox", False),
        ):
            with self.subTest(domain=domain):
                changed = self.changed_by(preferences / f"{domain}.plist")
                self.assertEqual(watched, bool(changed))

    def test_a_rewritten_file_of_the_same_size_is_a_change(self) -> None:
        log = self.library / "Application Support" / "Firefox" / "log"
        log.parent.mkdir(parents=True)
        log.write_bytes(b"x")
        before = self.snapshot()
        os.utime(log, ns=(0, 1))
        self.assertTrue(changes(before, self.snapshot()))

    def test_a_defaults_write_not_yet_on_disk_is_a_change(self) -> None:
        for domain, watched in (
            ("org.mozilla.firefox", True),
            (BUNDLE_ID, True),
            ("org.mozilla.camoufox", False),
        ):
            with self.subTest(domain=domain):
                before = self.snapshot()
                self.defaults[domain] = {"NSTreatUnknownArgumentsAsOpen": "NO"}
                self.assertEqual(watched, bool(changes(before, self.snapshot())))

    def test_a_changed_defaults_domain_names_only_the_keys_that_changed(
        self,
    ) -> None:
        self.defaults["org.mozilla.firefox"] = {
            "NSTreatUnknownArgumentsAsOpen": "NO",
            "NSWindow Frame NSColorPanel": "1 2 3 4",
        }
        before = self.snapshot()
        self.defaults["org.mozilla.firefox"] = {
            "NSTreatUnknownArgumentsAsOpen": "NO",
            "NSWindow Frame NSColorPanel": "5 6 7 8",
            "ASWebAuthSessionBrokerRefreshed": True,
        }
        self.assertEqual(
            [
                (
                    "defaults org.mozilla.firefox: keys changed: "
                    "ASWebAuthSessionBrokerRefreshed, NSWindow Frame NSColorPanel"
                )
            ],
            changes(before, self.snapshot()),
        )


if __name__ == "__main__":
    unittest.main()
