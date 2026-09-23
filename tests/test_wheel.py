from __future__ import annotations

import ast
import configparser
import os
import unittest
import zipfile
from email.parser import BytesParser
from pathlib import Path

PROJECT_ROOT = Path(__file__).resolve().parents[1]
WHEEL_PATH = os.environ.get("LIVE_WEB_WHEEL")


@unittest.skipUnless(WHEEL_PATH, "LIVE_WEB_WHEEL is not set")
class WheelContractTests(unittest.TestCase):
    def setUp(self) -> None:
        assert WHEEL_PATH is not None
        self.wheel = zipfile.ZipFile(Path(WHEEL_PATH))
        self.addCleanup(self.wheel.close)

    def test_wheel_exposes_client_and_broker_entry_points(self) -> None:
        metadata_name = next(
            name
            for name in self.wheel.namelist()
            if name.endswith(".dist-info/METADATA")
        )
        metadata = BytesParser().parsebytes(self.wheel.read(metadata_name))
        self.assertEqual("live-web", metadata["Name"])

        entry_points_name = next(
            name
            for name in self.wheel.namelist()
            if name.endswith(".dist-info/entry_points.txt")
        )
        entry_points = configparser.ConfigParser()
        entry_points.read_string(self.wheel.read(entry_points_name).decode())

        self.assertEqual(
            {
                "live-web": "live_web.cli:main",
                "live-web-broker": "live_web.installation:serve_installation_from_environment",
            },
            dict(entry_points["console_scripts"]),
        )

    def test_wheel_carries_the_adapted_upstream_license(self) -> None:
        license_name = next(
            name
            for name in self.wheel.namelist()
            if name.endswith(".dist-info/licenses/licenses/camoufox-cli-MIT.txt")
        )

        self.assertEqual(
            (PROJECT_ROOT / "licenses/camoufox-cli-MIT.txt").read_bytes(),
            self.wheel.read(license_name),
        )

    def test_wheel_records_the_tested_camoufox_set(self) -> None:
        metadata_name = next(
            name
            for name in self.wheel.namelist()
            if name.endswith(".dist-info/METADATA")
        )
        metadata = BytesParser().parsebytes(self.wheel.read(metadata_name))
        self.assertEqual(
            {
                "camoufox==0.5.6 ; extra == 'camoufox'",
                "playwright==1.62.0 ; extra == 'camoufox'",
            },
            set(metadata.get_all("Requires-Dist") or ()),
        )

        module = ast.parse(self.wheel.read("live_web/camoufox_driver.py"))
        browser_build = next(
            node.value.value
            for node in module.body
            if isinstance(node, ast.Assign)
            and len(node.targets) == 1
            and isinstance(node.targets[0], ast.Name)
            and node.targets[0].id == "PINNED_BROWSER_BUILD"
            and isinstance(node.value, ast.Constant)
        )
        self.assertEqual("152.0.4-beta.30", browser_build)

    def test_wheel_contains_only_source_distribution_metadata_and_attribution(
        self,
    ) -> None:
        package_files = {
            source.relative_to(PROJECT_ROOT / "src").as_posix(): source
            for source in (PROJECT_ROOT / "src/live_web").rglob("*.py")
        }
        metadata_name = next(
            name
            for name in self.wheel.namelist()
            if name.endswith(".dist-info/METADATA")
        )
        dist_info = metadata_name.rsplit("/", 1)[0]
        expected_files = set(package_files)
        expected_files.update(
            {
                f"{dist_info}/METADATA",
                f"{dist_info}/RECORD",
                f"{dist_info}/WHEEL",
                f"{dist_info}/entry_points.txt",
                f"{dist_info}/licenses/licenses/camoufox-cli-MIT.txt",
            }
        )
        packaged_files = {
            member.filename for member in self.wheel.infolist() if not member.is_dir()
        }

        self.assertEqual(expected_files, packaged_files)
        for packaged_name, source in package_files.items():
            self.assertEqual(source.read_bytes(), self.wheel.read(packaged_name))


if __name__ == "__main__":
    unittest.main()
