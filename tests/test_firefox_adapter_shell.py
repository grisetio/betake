from __future__ import annotations

import functools
import json
import os
import subprocess
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from betake.firefox_driver import PLATFORM, plan_launch
from betake.firefox_install import MACOS
from betake.installation import InstallationPaths, firefox_driver_config

ROOT: Final = Path(__file__).resolve().parents[1]
CRATE: Final = "betake-firefox-adapter"
ADAPTER: Final = "betake-firefox-adapter"
ACCEPTED_DATE: Final = "termsofuse.acceptedDate"
UBLOCK_ID: Final = "uBlock0@raymondhill.net"


@functools.cache
def executables() -> Mapping[str, Path]:
    built = subprocess.run(
        (
            "cargo",
            "build",
            "--locked",
            "--quiet",
            "--package",
            CRATE,
            "--bins",
            "--message-format=json",
        ),
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    )
    found: dict[str, Path] = {}
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("executable"):
            found[message["target"]["name"]] = Path(message["executable"])
    return found


def make_app(browser_dir: Path, patch_gates: tuple[str, ...] = ()) -> None:
    app = browser_dir / "Firefox.app" if PLATFORM == MACOS else browser_dir
    (app / PLATFORM.executable).parent.mkdir(parents=True, exist_ok=True)
    (app / PLATFORM.executable).touch()
    resources = app / PLATFORM.resources
    resources.mkdir(parents=True, exist_ok=True)
    (resources / "application.ini").write_text(
        "[App]\nVersion=153.6.0\nBuildID=20261022211647\n"
    )
    if patch_gates:
        manifest = {"format": 1, "patches": [{"name": "0007", "gates": patch_gates}]}
        (resources / "betake-patches.json").write_text(json.dumps(manifest))


def make_addon(directory: Path, identifier: str, assets: str | None = None) -> Path:
    directory.mkdir(parents=True)
    manifest = {"browser_specific_settings": {"gecko": {"id": identifier}}}
    (directory / "manifest.json").write_text(json.dumps(manifest))
    if assets is not None:
        (directory / "assets").mkdir()
        (directory / "assets" / "assets.json").write_text(assets)
    return directory


def adapter_config(root: Path, addon_paths: tuple[Path, ...] = ()) -> Path:
    config = root / "adapter-firefox.json"
    written = {
        "data_dir": str(root / "data"),
        "runtime_dir": str(root / "runtime"),
        "browser_dir": str(root / "browser"),
        "addon_paths": [str(path) for path in addon_paths],
        "disable_addons": False,
        "phishing_list": None,
        "engine": "firefox-patched",
        "release_line": "esr",
    }
    config.write_text(json.dumps(written))
    return config


def without_date(plan: dict[str, Any], case: unittest.TestCase) -> dict[str, Any]:
    prefs = dict(plan["prefs"])
    case.assertRegex(prefs.pop(ACCEPTED_DATE), r"^\d+$")
    return {**plan, "prefs": prefs}


class LaunchPlanParityTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.channel = self.root / "channel"
        self.environment = {
            **os.environ,
            "MOZ_LEFTOVER": "1",
            "XRE_LEFTOVER": "1",
            "BETAKE_FIREFOX_CHANNEL": "/elsewhere",
        }

    def assert_plans_agree(self, addon_paths: tuple[Path, ...] = ()) -> dict[str, Any]:
        printed = subprocess.run(
            (
                str(executables()[ADAPTER]),
                "plan",
                "--config",
                str(adapter_config(self.root, addon_paths)),
                "--channel",
                str(self.channel),
            ),
            env=self.environment,
            check=True,
            capture_output=True,
        )
        config = firefox_driver_config(
            InstallationPaths(
                data_dir=self.root / "data",
                runtime_dir=self.root / "runtime",
                browser_dir=self.root / "browser",
                addon_paths=addon_paths,
            )
        )
        launch = plan_launch(config, self.channel, self.environment)
        python = {
            "arguments": list(launch.arguments),
            "environment": dict(launch.environment),
            "prefs": dict(launch.prefs),
            "web_serial": launch.web_serial,
            "policies": launch.policies,
        }
        rust = without_date(json.loads(printed.stdout), self)
        python = without_date(json.loads(json.dumps(python)), self)
        self.assertEqual(python, rust)
        return rust

    def test_the_default_configuration_plans_as_python_does(self) -> None:
        make_app(self.root / "browser")

        plan = self.assert_plans_agree()

        self.assertFalse(plan["web_serial"])
        self.assertNotIn("MOZ_LEFTOVER", plan["environment"])

    def test_the_serial_gate_and_addons_plan_as_python_does(self) -> None:
        make_app(self.root / "browser", ("MOZ_HEADLESS_SERIAL_BLOCKED",))
        assets = json.dumps(
            {
                "zeta": {"content": "filters"},
                "alpha": {"content": "filters", "off": True},
                "easylist": {"content": "filters"},
                "notes": {"content": "internal"},
            }
        )
        addons = (
            make_addon(self.root / "consent", "gdpr@cavi.au.dk"),
            make_addon(self.root / "ublock", UBLOCK_ID, assets),
        )

        plan = self.assert_plans_agree(addons)

        self.assertTrue(plan["web_serial"])
        lists = plan["policies"]["policies"]["3rdparty"]["Extensions"][UBLOCK_ID]
        self.assertEqual(
            ["user-filters", "zeta", "easylist", "curben-phishing"],
            lists["toOverwrite"]["filterLists"],
        )


if __name__ == "__main__":
    unittest.main()
