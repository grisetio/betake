from __future__ import annotations

import configparser
import os
import subprocess
import sys
import unittest
import zipfile
from email.message import Message
from email.parser import BytesParser
from functools import cached_property
from pathlib import Path

from tests.runtime_artifact_test_support import (
    contains_runtime_artifact_signature,
    is_runtime_artifact,
)

PROJECT_ROOT = Path(__file__).resolve().parents[1]
WHEEL_PATH = os.environ.get("BETAKE_WHEEL")
UPSTREAM_LICENSES = ("camoufox-cli-MIT.txt", "readability-Apache-2.0.txt")


class WheelArtifact:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.archive = zipfile.ZipFile(path)

    def close(self) -> None:
        self.archive.close()

    def read(self, member: str) -> bytes:
        return self.archive.read(member)

    def member_ending_with(self, suffix: str) -> str:
        matches = [name for name in self.archive.namelist() if name.endswith(suffix)]
        if len(matches) != 1:
            raise AssertionError(
                f"expected exactly one wheel member ending with {suffix!r}, "
                f"found {matches!r}"
            )
        return matches[0]

    @cached_property
    def metadata_member(self) -> str:
        return self.member_ending_with(".dist-info/METADATA")

    @cached_property
    def metadata(self) -> Message:
        return BytesParser().parsebytes(self.read(self.metadata_member))

    @property
    def dist_info(self) -> str:
        return self.metadata_member.rsplit("/", 1)[0]

    @property
    def packaged_files(self) -> set[str]:
        return {
            member.filename for member in self.archive.infolist() if not member.is_dir()
        }

    def pinned_browser_build(self) -> str:
        inspection = (
            "import sys; "
            "sys.path.insert(0, sys.argv[1]); "
            "from betake.camoufox_driver import pinned_browser_build; "
            "print(pinned_browser_build())"
        )
        completed = subprocess.run(
            [
                sys.executable,
                "-I",
                "-c",
                inspection,
                str(self.path.resolve()),
            ],
            check=False,
            capture_output=True,
            text=True,
        )
        if completed.returncode != 0:
            raise AssertionError(
                "could not inspect the packaged browser build:\n"
                f"{completed.stderr.strip()}"
            )
        return completed.stdout.strip()


@unittest.skipUnless(WHEEL_PATH, "BETAKE_WHEEL is not set")
class WheelContractTests(unittest.TestCase):
    def setUp(self) -> None:
        assert WHEEL_PATH is not None
        self.wheel = WheelArtifact(Path(WHEEL_PATH))
        self.addCleanup(self.wheel.close)

    def test_wheel_exposes_client_and_broker_entry_points(self) -> None:
        self.assertEqual("betake", self.wheel.metadata["Name"])

        entry_points_name = self.wheel.member_ending_with(".dist-info/entry_points.txt")
        entry_points = configparser.ConfigParser()
        entry_points.read_string(self.wheel.read(entry_points_name).decode())

        self.assertEqual(
            {
                "betake": "betake.cli:main",
                "betake-broker": "betake.installation:serve_installation_from_environment",
                "betake-security-watch": "betake.security_watch:entry",
            },
            dict(entry_points["console_scripts"]),
        )

    def test_wheel_carries_the_upstream_licenses(self) -> None:
        for name in UPSTREAM_LICENSES:
            with self.subTest(license=name):
                license_name = self.wheel.member_ending_with(
                    f".dist-info/licenses/licenses/{name}"
                )

                self.assertEqual(
                    (PROJECT_ROOT / "licenses" / name).read_bytes(),
                    self.wheel.read(license_name),
                )

    def test_wheel_records_the_tested_camoufox_set(self) -> None:
        self.assertEqual(
            {
                "camoufox==0.5.8 ; extra == 'camoufox'",
                "playwright==1.62.0 ; extra == 'camoufox'",
                "publicsuffixlist==1.1.2.20261023",
                "pyyaml==6.0.3",
            },
            set(self.wheel.metadata.get_all("Requires-Dist") or ()),
        )
        self.assertEqual("158.0.1-beta.41", self.wheel.pinned_browser_build())

    def test_wheel_contains_no_journal_runtime_artifacts(self) -> None:
        for member in self.wheel.packaged_files:
            with self.subTest(member=member):
                self.assertFalse(is_runtime_artifact(member))
                self.assertFalse(
                    contains_runtime_artifact_signature(self.wheel.read(member))
                )

    def test_wheel_carries_no_agent_instructions(self) -> None:
        self.assertEqual(
            set(),
            {
                member
                for member in self.wheel.packaged_files
                if member.rsplit("/", 1)[-1] == "AGENTS.md"
            },
        )

    def test_wheel_contains_only_source_distribution_metadata_and_attribution(
        self,
    ) -> None:
        package_files = {
            source.relative_to(PROJECT_ROOT / "src").as_posix(): source
            for source in (PROJECT_ROOT / "src/betake").rglob("*")
            if source.suffix in {".py", ".js", ".json"}
        }
        expected_files = set(package_files)
        expected_files.update(
            {
                f"{self.wheel.dist_info}/METADATA",
                f"{self.wheel.dist_info}/RECORD",
                f"{self.wheel.dist_info}/WHEEL",
                f"{self.wheel.dist_info}/entry_points.txt",
                *(
                    f"{self.wheel.dist_info}/licenses/licenses/{name}"
                    for name in UPSTREAM_LICENSES
                ),
            }
        )

        self.assertEqual(expected_files, self.wheel.packaged_files)
        for packaged_name, source in package_files.items():
            self.assertEqual(source.read_bytes(), self.wheel.read(packaged_name))


if __name__ == "__main__":
    unittest.main()
