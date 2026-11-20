from __future__ import annotations

import unittest

from tests.fates import (
    HEADER,
    Module,
    fate_problems,
    load_fates,
    modules_under_tests,
    parse_fates,
    read_module,
    receipt,
)

IMPORTING = """
from betake.cli import main


class ParserTests:
    def test_parses(self):
        pass


class OutputTests:
    def test_prints(self):
        pass

    def test_exits(self):
        pass

    def helper(self):
        pass
"""

PLAIN = """
import json


class JsonTests:
    def test_loads(self):
        pass
"""


def table(*rows: str) -> str:
    return "\n".join(["\t".join(HEADER), *rows]) + "\n"


def problems_for(text: str, modules: dict[str, Module] | None = None) -> list[str]:
    fates, problems = parse_fates(text)
    return problems + fate_problems(
        fates,
        modules if modules is not None else {"tests.test_cli": read_module(IMPORTING)},
    )


class ModuleReadingTests(unittest.TestCase):
    def test_an_import_anywhere_in_the_module_counts(self) -> None:
        nested = "def load():\n    import betake.registry\n"

        self.assertTrue(read_module(nested).imports_package)
        self.assertTrue(read_module("from betake import cli\n").imports_package)

    def test_other_packages_and_relative_imports_do_not_count(self) -> None:
        for source in (
            "import betakers\n",
            "from tests.live_support import LiveHarness\n",
            "from . import betake\n",
            PLAIN,
        ):
            with self.subTest(source=source):
                self.assertFalse(read_module(source).imports_package)

    def test_classes_list_only_their_test_methods(self) -> None:
        self.assertEqual(
            {
                "ParserTests": frozenset({"test_parses"}),
                "OutputTests": frozenset({"test_prints", "test_exits"}),
            },
            read_module(IMPORTING).tests,
        )


class FateCheckTests(unittest.TestCase):
    def test_a_module_with_one_open_fate_passes(self) -> None:
        self.assertEqual(
            [], problems_for(table("tests.test_cli\tcli\tcli-boundary\topen\t"))
        )

    def test_a_module_importing_betake_without_a_fate_fails(self) -> None:
        self.assertEqual(
            [
                (
                    "tests.test_cli imports betake and has no fate; "
                    "add it to tests/fates.tsv"
                )
            ],
            problems_for(table()),
        )

    def test_a_missing_module_fails_until_marked_done(self) -> None:
        row = "tests.test_gone\tcli\trust-unit\t{}\t"

        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_gone no longer exists; "
                    "mark tests.test_gone done"
                )
            ],
            problems_for(table(row.format("open")), {}),
        )
        self.assertEqual([], problems_for(table(row.format("done")), {}))

    def test_a_module_that_stopped_importing_betake_fails_until_marked_done(
        self,
    ) -> None:
        modules = {"tests.test_cli": read_module(PLAIN)}
        row = "tests.test_cli\tstays-python\tstays\t{}\tneeds BETAKE_BIN"

        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli no longer imports betake; "
                    "mark tests.test_cli done"
                )
            ],
            problems_for(table(row.format("open")), modules),
        )
        self.assertEqual([], problems_for(table(row.format("done")), modules))

    def test_a_done_fate_whose_module_still_imports_betake_fails(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli is done but still exists and "
                    "its module imports betake; set its state to open"
                ),
                (
                    "tests.test_cli imports betake and has no fate; "
                    "add it to tests/fates.tsv"
                ),
            ],
            problems_for(table("tests.test_cli\tcli\tcli-boundary\tdone\t")),
        )

    def test_dropped_and_stays_need_a_note(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli has the fate dropped but no note; "
                    "say why it is dropped"
                )
            ],
            problems_for(table("tests.test_cli\tcli\tdropped\topen\t")),
        )
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli has the fate stays but no note; "
                    "say what it needs from the Rust binaries"
                )
            ],
            problems_for(table("tests.test_cli\tstays-python\tstays\topen\t ")),
        )

    def test_unknown_values_name_the_known_ones(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: unknown component 'gui'; use one of cli, "
                    "broker-core, journal, firefox-adapter, install-supervision, "
                    "security-watch, benchmarks, stays-python"
                ),
                (
                    "tests/fates.tsv:2: unknown fate 'ported'; use one of "
                    "cli-boundary, broker-boundary, rust-unit, dropped, stays"
                ),
                "tests/fates.tsv:2: unknown state 'later'; use one of open, done",
                (
                    "tests.test_cli imports betake and has no fate; "
                    "add it to tests/fates.tsv"
                ),
            ],
            problems_for(table("tests.test_cli\tgui\tported\tlater\t")),
        )

    def test_a_malformed_line_or_header_is_named(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: give 5 tab-separated fields: "
                    "target, component, fate, state, note"
                ),
                (
                    "tests.test_cli imports betake and has no fate; "
                    "add it to tests/fates.tsv"
                ),
            ],
            problems_for(table("tests.test_cli\tcli\tcli-boundary")),
        )
        self.assertEqual(
            "tests/fates.tsv:1: the first line must be "
            "'target\\tcomponent\\tfate\\tstate\\tnote'",
            problems_for("tests.test_cli\tcli\tcli-boundary\topen\t\n")[0],
        )
        self.assertEqual(
            "tests/fates.tsv:2: name a module, class or test as "
            "tests.module[.Class[.test]]",
            problems_for(table("test_cli\tcli\tcli-boundary\topen\t"))[0],
        )

    def test_lines_must_be_sorted_and_unique(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:3: tests.test_cli.OutputTests is out of order; "
                    "sort the lines by target"
                ),
                (
                    "tests/fates.tsv:4: tests.test_cli.ParserTests is listed twice; "
                    "keep one"
                ),
            ],
            problems_for(
                table(
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                    "tests.test_cli.OutputTests\tcli\tcli-boundary\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            )[:2],
        )


class SplitModuleTests(unittest.TestCase):
    def test_a_module_split_by_class_and_by_test_passes(self) -> None:
        self.assertEqual(
            [],
            problems_for(
                table(
                    "tests.test_cli.OutputTests.test_exits\tcli\tdropped\topen\t"
                    "exit codes are Python's",
                    "tests.test_cli.OutputTests.test_prints\tcli\tcli-boundary\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            ),
        )

    def test_every_class_of_a_split_module_needs_a_fate(self) -> None:
        self.assertEqual(
            [
                (
                    "tests.test_cli is split, but tests.test_cli.ParserTests.test_parses "
                    "has no fate; add it to tests/fates.tsv"
                )
            ],
            problems_for(table("tests.test_cli.OutputTests\tcli\trust-unit\topen\t")),
        )

    def test_every_test_of_a_split_class_needs_a_fate(self) -> None:
        self.assertEqual(
            [
                (
                    "tests.test_cli is split, but tests.test_cli.OutputTests.test_prints "
                    "has no fate; add it to tests/fates.tsv"
                )
            ],
            problems_for(
                table(
                    "tests.test_cli.OutputTests.test_exits\tcli\trust-unit\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            ),
        )

    def test_a_whole_fate_beside_a_part_fate_fails(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:3: tests.test_cli has a fate for the whole module "
                    "and for tests.test_cli.ParserTests; keep one"
                )
            ],
            problems_for(
                table(
                    "tests.test_cli\tcli\tcli-boundary\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            ),
        )
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli.OutputTests has a fate for the "
                    "whole class and for its tests; keep one"
                )
            ],
            problems_for(
                table(
                    "tests.test_cli.OutputTests\tcli\trust-unit\topen\t",
                    "tests.test_cli.OutputTests.test_exits\tcli\trust-unit\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            ),
        )

    def test_a_removed_class_or_test_fails_until_marked_done(self) -> None:
        self.assertEqual(
            [
                (
                    "tests/fates.tsv:2: tests.test_cli has no class GoneTests; "
                    "mark tests.test_cli.GoneTests done"
                ),
                (
                    "tests/fates.tsv:4: tests.test_cli has no test "
                    "OutputTests.test_gone; mark tests.test_cli.OutputTests.test_gone "
                    "done"
                ),
            ],
            problems_for(
                table(
                    "tests.test_cli.GoneTests\tcli\trust-unit\topen\t",
                    "tests.test_cli.OutputTests.test_exits\tcli\trust-unit\topen\t",
                    "tests.test_cli.OutputTests.test_gone\tcli\trust-unit\topen\t",
                    "tests.test_cli.OutputTests.test_prints\tcli\trust-unit\topen\t",
                    "tests.test_cli.ParserTests\tcli\trust-unit\topen\t",
                )
            )[:2],
        )


class ReceiptTests(unittest.TestCase):
    def test_the_receipt_counts_open_fates_importers_and_python_bytes(self) -> None:
        fates, _ = parse_fates(
            table(
                "tests.broker_test_support\tbroker-core\tdropped\topen\tgoes",
                "tests.test_cli\tcli\tcli-boundary\topen\t",
                "tests.test_journal\tjournal\trust-unit\tdone\t",
                "tests.test_live_smoke\tstays-python\tstays\topen\tneeds BETAKE_BIN",
            )
        )
        modules = {
            "tests.broker_test_support": read_module(IMPORTING),
            "tests.test_cli": read_module(IMPORTING),
            "tests.test_live_smoke": read_module(IMPORTING),
            "tests.test_json": read_module(PLAIN),
        }

        self.assertEqual(
            "Fate entries in tests/fates.tsv, open, by component and fate:\n\n| Component | cli-boundary | broker-boundary | rust-unit | dropped | stays | Open |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: |\n| cli | 1 | 0 | 0 | 0 | 0 | 1 |\n| broker-core | 0 | 0 | 0 | 1 | 0 | 1 |\n| journal | 0 | 0 | 0 | 0 | 0 | 0 |\n| firefox-adapter | 0 | 0 | 0 | 0 | 0 | 0 |\n| install-supervision | 0 | 0 | 0 | 0 | 0 | 0 |\n| security-watch | 0 | 0 | 0 | 0 | 0 | 0 |\n| benchmarks | 0 | 0 | 0 | 0 | 0 | 0 |\n| stays-python | 0 | 0 | 0 | 0 | 1 | 1 |\n| Total | 1 | 0 | 0 | 1 | 1 | 3 |\n\nDone entries: 1.\nModules under tests/ importing betake: 1 browser-free, 1 live, 1 support.\nPython under src/betake/: 1,580,701 bytes.",
            receipt(fates, modules, 1_580_701),
        )


class RepositoryFateTests(unittest.TestCase):
    def test_every_module_importing_betake_has_a_valid_fate(self) -> None:
        fates, problems = load_fates()

        self.assertEqual([], problems + fate_problems(fates, modules_under_tests()))


if __name__ == "__main__":
    unittest.main()
