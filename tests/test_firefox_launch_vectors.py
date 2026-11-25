from __future__ import annotations

import json
import unittest
from typing import cast

from betake.launch_failures import LaunchFailureCause
from tests.firefox_launch_vectors import FIXTURE_ROOT, REGENERATE, fixtures, render


def recorded(name: str) -> dict[str, object]:
    return json.loads((FIXTURE_ROOT / name).read_text(encoding="utf-8"))


def entries(vectors: dict[str, object], section: str) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", vectors[section])


class FirefoxLaunchVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_launch_plan_produces(
        self,
    ) -> None:
        expected = fixtures()

        self.assertEqual(
            set(expected),
            {path.name for path in FIXTURE_ROOT.glob("*.json")},
            f"run {REGENERATE}",
        )
        for name, content in expected.items():
            with self.subTest(file=name):
                self.assertEqual(
                    render(content),
                    (FIXTURE_ROOT / name).read_text(encoding="utf-8"),
                    f"run {REGENERATE}",
                )

    def test_names_are_unique_in_each_section(self) -> None:
        for name, sections in (
            ("plans.json", ("cases",)),
            ("platforms.json", ("apps", "releases")),
            ("startup-reports.json", ("cases",)),
            ("graphics.json", ("cases",)),
            ("launch-configurations.json", ("cases",)),
            ("failure-causes.json", ("chains",)),
            ("policies.json", ("cases",)),
            ("addons.json", ("manifests", "asset_lists", "enabled")),
        ):
            vectors = recorded(name)
            for section in sections:
                names = [entry["name"] for entry in entries(vectors, section)]
                with self.subTest(file=name, section=section):
                    self.assertEqual(len(names), len(set(names)))

    def test_every_cause_a_check_or_a_classification_can_give_is_recorded(
        self,
    ) -> None:
        chains = entries(recorded("failure-causes.json"), "chains")
        reports = entries(recorded("startup-reports.json"), "cases")
        checks = {
            cast("dict[str, str]", entry["error"])["cause"]
            for entry in reports
            if "error" in entry
        }

        self.assertEqual(
            {cause.value for cause in LaunchFailureCause},
            {entry["cause"] for entry in chains},
        )
        self.assertEqual(
            {
                LaunchFailureCause.CHANNEL_REFUSED,
                LaunchFailureCause.EXPERIMENTS_DISABLED,
                LaunchFailureCause.UPDATER_ENABLED,
                LaunchFailureCause.REMOTE_PROTOCOL_ACTIVE,
                LaunchFailureCause.AUTOMATION_FLAGGED,
                LaunchFailureCause.NOT_HEADLESS,
                LaunchFailureCause.BROWSER_VERSION_MISMATCH,
                LaunchFailureCause.PATCH_MANIFEST_MISMATCH,
            },
            checks,
        )

    def test_the_plan_matrix_crosses_every_axis_the_launch_depends_on(self) -> None:
        cases = entries(recorded("plans.json"), "cases")
        crossed = {
            (
                config["platform"],
                config["build"],
                config["identity"] is not None,
                bool(config["addon_paths"]),
                config["patch_gates"] is None,
                config["refuse_nonlocal_connections"],
            )
            for config in (cast("dict[str, object]", case["config"]) for case in cases)
            if not config["disable_addons"]
        }

        for platform in ("darwin", "linux"):
            for build, identity in (
                ("signed", False),
                ("patched", False),
                ("patched", True),
            ):
                for addons in (False, True):
                    for serial in (False, True):
                        for refusing in (False, True):
                            self.assertIn(
                                (platform, build, identity, addons, serial, refusing),
                                crossed,
                            )


if __name__ == "__main__":
    unittest.main()
