from __future__ import annotations

import json
import stat
import tempfile
import unittest
from pathlib import Path

from live_web.firefox_driver import (
    POLICY_ARGUMENTS,
    SERIAL_POLICY_ARGUMENTS,
)
from live_web.firefox_install import (
    LINUX,
    MACOS,
    firefox_platform,
    policies_document,
    prepare_launch_install,
)
from live_web.ublock_policy import FILTER_LIST_POLICY


class PlatformTests(unittest.TestCase):
    def test_only_macos_takes_policies_as_arguments(self) -> None:
        self.assertIs(MACOS, firefox_platform("darwin"))
        self.assertIs(LINUX, firefox_platform("linux"))
        self.assertTrue(MACOS.policies_in_arguments)
        self.assertFalse(LINUX.policies_in_arguments)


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
                        "driver@live-web.invalid": {"updates_disabled": True},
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


if __name__ == "__main__":
    unittest.main()
