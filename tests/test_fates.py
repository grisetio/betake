from __future__ import annotations

import unittest

from tests.fates import (
    HEADER,
    fate_problems,
    load_fates,
    modules_under_tests,
    parse_fates,
    read_module,
)


class FateCheckTests(unittest.TestCase):
    def test_a_missing_entry_a_gone_module_and_an_unexplained_drop_fail(
        self,
    ) -> None:
        fates, problems = parse_fates(
            "\n".join(
                [
                    "\t".join(HEADER),
                    "tests.test_cli\tcli\tdropped\topen\t",
                    "tests.test_gone\tcli\trust-unit\topen\t",
                    "tests.test_kept\tcli\trust-unit\tdone\t",
                ]
            )
        )
        modules = {
            "tests.test_cli": read_module("from betake.cli import main\n"),
            "tests.test_new": read_module("def load():\n    import betake.registry\n"),
        }

        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli has the fate dropped but no note; "
                    "say why it is dropped"
                ),
                (
                    "tests/fates.tsv:3: tests.test_gone no longer exists; "
                    "mark tests.test_gone done"
                ),
                (
                    "tests.test_new imports betake and has no fate; "
                    "add it to tests/fates.tsv"
                ),
            ],
            problems + fate_problems(fates, modules),
        )

    def test_only_a_boundary_fate_is_covered_and_a_covered_gone_module_is_done(
        self,
    ) -> None:
        fates, problems = parse_fates(
            "\n".join(
                [
                    "\t".join(HEADER),
                    "tests.test_cli\tcli\tcli-boundary\tcovered\t",
                    "tests.test_gone\tcli\tcli-boundary\tcovered\t",
                    "tests.test_unit\tcli\trust-unit\tcovered\t",
                ]
            )
        )
        modules = {
            "tests.test_cli": read_module("from betake.cli import main\n"),
            "tests.test_unit": read_module("from betake.cli import main\n"),
        }

        self.assertEqual(
            [
                (
                    "tests/fates.tsv:3: tests.test_gone no longer exists; "
                    "mark tests.test_gone done"
                ),
                (
                    "tests/fates.tsv:4: only a boundary case covers a test, and "
                    "tests.test_unit has the fate rust-unit; set its state to open"
                ),
            ],
            problems + fate_problems(fates, modules),
        )



class RepositoryFateTests(unittest.TestCase):
    def test_every_module_importing_betake_has_a_valid_fate(self) -> None:
        fates, problems = load_fates()

        self.assertEqual([], problems + fate_problems(fates, modules_under_tests()))


if __name__ == "__main__":
    unittest.main()
