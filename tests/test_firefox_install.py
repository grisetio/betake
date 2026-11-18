from __future__ import annotations

import errno
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from betake import firefox_install
from betake.firefox_driver import (
    POLICY_ARGUMENTS,
    SERIAL_POLICY_ARGUMENTS,
)
from betake.firefox_install import (
    LINUX,
    MACOS,
    app_copy,
    firefox_platform,
    policies_document,
    prepare_launch_install,
)
from betake.ublock_policy import FILTER_LIST_POLICY


class PlatformTests(unittest.TestCase):
    def test_only_macos_copies_the_app_and_takes_user_defaults_as_arguments(
        self,
    ) -> None:
        self.assertIs(MACOS, firefox_platform("darwin"))
        self.assertIs(LINUX, firefox_platform("linux"))
        self.assertTrue(MACOS.copies_app)
        self.assertTrue(MACOS.user_defaults_in_arguments)
        self.assertFalse(LINUX.copies_app)
        self.assertFalse(LINUX.user_defaults_in_arguments)

    def test_policies_sit_in_the_distribution_directory_firefox_reads(self) -> None:
        self.assertEqual(
            Path("Contents") / "Resources" / "distribution", MACOS.distribution
        )
        self.assertEqual(Path("distribution"), LINUX.distribution)


class PoliciesDocumentTests(unittest.TestCase):
    def test_the_macos_policy_arguments_become_the_same_policies_document(
        self,
    ) -> None:
        document = policies_document(
            (
                *POLICY_ARGUMENTS,
                *SERIAL_POLICY_ARGUMENTS,
                f"{FILTER_LIST_POLICY}__0",
                "user-filters",
                f"{FILTER_LIST_POLICY}__1",
                "curben-phishing",
            )
        )

        self.assertEqual(
            {
                "policies": {
                    "DisableAppUpdate": True,
                    "DefaultSerialGuardSetting": 3,
                    "ExtensionSettings": {
                        "driver@betake.invalid": {"updates_disabled": True},
                    },
                    "3rdparty": {
                        "Extensions": {
                            "uBlock0@raymondhill.net": {
                                "toOverwrite": {
                                    "filterLists": ["user-filters", "curben-phishing"]
                                }
                            }
                        }
                    },
                }
            },
            document,
        )

    def test_arguments_that_are_not_policies_are_refused(self) -> None:
        with self.assertRaisesRegex(ValueError, "pairs"):
            policies_document(("-DisableAppUpdate",))
        with self.assertRaisesRegex(ValueError, "not a policy"):
            policies_document(("DisableAppUpdate", "true"))


class LaunchInstallTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "app"
        (self.app / "browser").mkdir(parents=True)
        (self.app / "distribution" / "extensions").mkdir(parents=True)
        (self.app / "distribution" / "policies.json").write_text("{}")
        (self.app / "firefox").write_bytes(b"launcher")
        (self.app / "libxul.so").write_bytes(b"xul")
        self.install = self.root / "home" / "install"

    def prepare(self, policies: dict[str, object]) -> Path:
        return prepare_launch_install(self.app, self.install, policies, LINUX)

    def test_only_the_launcher_and_the_policies_are_private_copies(self) -> None:
        executable = self.prepare({"policies": {"DisableAppUpdate": True}})

        self.assertEqual(self.install / "firefox", executable)
        self.assertFalse(executable.is_symlink())
        self.assertEqual(0o700, stat.S_IMODE(executable.stat().st_mode))
        for name in ("browser", "libxul.so"):
            self.assertEqual(self.app / name, (self.install / name).readlink())
        distribution = self.install / "distribution"
        self.assertFalse(distribution.is_symlink())
        self.assertEqual(
            self.app / "distribution" / "extensions",
            (distribution / "extensions").readlink(),
        )
        policies = distribution / "policies.json"
        self.assertEqual(0o600, stat.S_IMODE(policies.stat().st_mode))
        self.assertEqual(
            {"policies": {"DisableAppUpdate": True}}, json.loads(policies.read_text())
        )

    def test_a_new_build_and_new_policies_replace_the_previous_install(self) -> None:
        self.prepare({"policies": {"DisableAppUpdate": True}})
        (self.install / "scratch").write_text("left over")
        (self.app / "libxul.so").unlink()
        (self.app / "libmozgtk.so").write_bytes(b"gtk")
        (self.app / "firefox").write_bytes(b"newer launcher")

        self.prepare({"policies": {}})

        self.assertFalse((self.install / "scratch").exists())
        self.assertFalse((self.install / "libxul.so").is_symlink())
        self.assertEqual(
            self.app / "libmozgtk.so", (self.install / "libmozgtk.so").readlink()
        )
        self.assertEqual(b"newer launcher", (self.install / "firefox").read_bytes())
        self.assertEqual(
            {"policies": {}},
            json.loads((self.install / "distribution" / "policies.json").read_text()),
        )


@unittest.skipUnless(sys.platform == "darwin", "clonefile is APFS-only")
class CopiedLaunchInstallTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "Nightly.app"
        macos = self.app / "Contents" / "MacOS"
        resources = self.app / "Contents" / "Resources"
        (macos / "plugin-container.app" / "Contents").mkdir(parents=True)
        (resources / "distribution").mkdir(parents=True)
        (resources / "distribution" / "policies.json").write_text("{}")
        (resources / "omni.ja").write_bytes(b"omni")
        (macos / "firefox").write_bytes(b"launcher")
        (macos / "XUL").write_bytes(b"xul")
        for path in (macos / "firefox", macos / "XUL", resources / "omni.ja"):
            path.chmod(0o555)
        for path in sorted(self.app.rglob("*"), reverse=True):
            if path.is_dir():
                path.chmod(0o555)
        self.home = self.root / "home"
        self.copy = app_copy(self.home)
        self.install = self.home / "install"

    def prepare(self, policies: dict[str, object], install: Path | None = None) -> Path:
        return prepare_launch_install(
            self.app, install or self.install, policies, MACOS, self.copy
        )

    def xul(self, app: Path) -> Path:
        return app / "Contents" / "MacOS" / "XUL"

    def test_the_app_is_copied_so_its_sandbox_covers_every_file(self) -> None:
        executable = self.prepare({"policies": {"DisableAppUpdate": True}})

        self.assertEqual(self.install / MACOS.executable, executable)
        self.assertEqual(
            [], [path for path in self.install.rglob("*") if path.is_symlink()]
        )
        self.assertEqual(b"xul", self.xul(self.install).read_bytes())
        self.assertEqual(0o700, stat.S_IMODE(self.install.stat().st_mode))
        policies = self.install / MACOS.distribution / "policies.json"
        self.assertEqual(0o600, stat.S_IMODE(policies.stat().st_mode))
        self.assertEqual(
            {"policies": {"DisableAppUpdate": True}}, json.loads(policies.read_text())
        )
        self.assertEqual(
            "{}", (self.copy / MACOS.distribution / "policies.json").read_text()
        )

    def test_one_copy_per_build_serves_every_install(self) -> None:
        self.prepare({"policies": {}})
        copied = self.xul(self.copy).stat().st_ino
        kept = self.xul(self.install).stat().st_ino
        private = self.root / "scratch" / "home" / "install"

        self.prepare({"policies": {"DisableAppUpdate": True}})
        self.prepare({"policies": {"DisableAppUpdate": True}}, private)

        self.assertEqual(copied, self.xul(self.copy).stat().st_ino)
        self.assertEqual(kept, self.xul(self.install).stat().st_ino)
        self.assertEqual(b"xul", self.xul(private).read_bytes())
        self.assertEqual(
            {"policies": {"DisableAppUpdate": True}},
            json.loads((private / MACOS.distribution / "policies.json").read_text()),
        )

    def test_a_new_build_replaces_the_copy_and_the_installs(self) -> None:
        self.prepare({"policies": {}})
        newer = self.root / "Newer.app"
        (newer / "Contents" / "MacOS").mkdir(parents=True)
        (newer / MACOS.executable).write_bytes(b"newer launcher")

        self.app = newer
        self.prepare({"policies": {}})

        for app in (self.copy, self.install):
            self.assertEqual(b"newer launcher", (app / MACOS.executable).read_bytes())
            self.assertFalse(self.xul(app).exists())

    @unittest.skipUnless(sys.platform == "darwin", "clonefile is APFS-only")
    def test_on_one_volume_the_copy_and_every_install_are_clones(self) -> None:
        with mock.patch.object(firefox_install.shutil, "copytree") as copied:
            self.prepare({"policies": {}})
            self.prepare({"policies": {}}, self.root / "scratch" / "install")

        copied.assert_not_called()
        self.assertEqual(
            b"xul", self.xul(self.root / "scratch" / "install").read_bytes()
        )

    def test_a_volume_without_clones_gets_a_plain_copy(self) -> None:
        unsupported = OSError(errno.EXDEV, os.strerror(errno.EXDEV))
        with mock.patch.object(
            firefox_install, "_clonefile", side_effect=unsupported
        ) as clone:
            self.prepare({"policies": {}})

        self.assertEqual(2, clone.call_count)
        self.assertEqual(b"xul", self.xul(self.install).read_bytes())
        self.assertFalse(self.xul(self.install).is_symlink())

    def test_other_clone_failures_are_not_hidden_by_a_copy(self) -> None:
        refused = OSError(errno.EACCES, os.strerror(errno.EACCES))
        with (
            mock.patch.object(firefox_install, "_clonefile", side_effect=refused),
            self.assertRaises(PermissionError),
        ):
            self.prepare({"policies": {}})

    def test_the_install_is_removable_with_its_scratch(self) -> None:
        scratch = self.root / "scratch"
        self.prepare({"policies": {}}, scratch / "home" / "install")

        shutil.rmtree(scratch)

        self.assertFalse(scratch.exists())


if __name__ == "__main__":
    unittest.main()
