from __future__ import annotations

import posixpath
import unittest
from functools import cache

from tests.instruction_claims import (
    DECISIONS_INDEX,
    INSTRUCTIONS_NAME,
    REPOSITORY_ROOT,
    Repository,
    claims,
    decision_areas,
    link_problems,
    linked_paths,
    load_repository,
    span_problem,
    span_problems,
    undated_decisions,
)

SAMPLE = Repository(
    tracked=frozenset(
        {
            "AGENTS.md",
            "ci/tier1",
            "crates/demo/src/lib.rs",
            "helper/go.mod",
            "pkg/tool.py",
            "pkg/sub/__main__.py",
            "scripts/check",
            "tests/test_alpha.py",
            "tests/test_gamma.py",
            "tests/support.py",
        }
    ),
    executables=frozenset({"ci/tier1", "scripts/check"}),
    ignored=frozenset({".work/"}),
    devenv_scripts=frozenset({"lint"}),
    devenv_test=True,
    console_scripts=frozenset({"tool"}),
    cargo_binaries=frozenset({"demo-cli"}),
    extras=frozenset({"browser"}),
    crates=frozenset({"demo", "serde_json"}),
    workspace_crates=frozenset({"demo"}),
    code=(
        'SAMPLE_VARIABLE = "x"\nclass AlphaTests: ...\nadd_argument("--report")\nfast\n'
        "class GammaTests:\n    def test_two(self): ...\n"
    ),
    sources={
        "tests/test_alpha.py": (
            "class AlphaBase:\n    def test_inherited(self): ...\n"
            "class AlphaTests(AlphaBase):\n    def test_one(self): ...\n"
        ),
        "tests/test_gamma.py": "class GammaTests:\n    def test_two(self): ...\n",
    },
)

ACCEPTED_SPANS = (
    "pkg/tool.py",
    "pkg/",
    "crates/demo/src/lib.rs",
    "demo",
    "serde_json",
    "devenv shell -- cargo nextest run --locked",
    "devenv shell -- cargo clippy --all-targets -p demo -- -D warnings",
    "devenv shell -- cargo test --package demo",
    "devenv shell -- cargo run --locked -p demo -- --help",
    "tests/test_*.py",
    ".work/<task>/",
    "AGENTS.md",
    "SAMPLE_VARIABLE",
    "--report",
    "lint",
    "tool",
    "demo-cli",
    "demo-cli tab list",
    "gh",
    "scripts/check",
    "scripts/check fast --report",
    "devenv test",
    "devenv shell -- lint",
    "devenv shell -- uv lock",
    "devenv shell -- uv run <command>",
    "devenv shell -- uv run --extra browser python -m pkg.tool fast",
    "devenv shell -- uv run python -m pkg.sub",
    "devenv shell -- uv run python -m unittest tests.test_alpha",
    "devenv shell -- uv run python -m unittest tests.test_alpha.AlphaTests",
    "devenv shell -- uv run python -m unittest discover -s tests",
    "devenv shell -- uv run python -m unittest discover -s tests -p 'test_al*.py'",
    "devenv shell -- ci/tier1 unit -p 'test_al*.py'",
    "devenv shell -- go -C helper test -race ./...",
    "devenv shell -- gofmt -l helper",
    "devenv shell -- ruff format --check pkg tests",
    "SAMPLE_VARIABLE=1 scripts/check",
    "tests.test_alpha",
    "tests.test_alpha.AlphaTests",
    "tests.test_alpha.AlphaTests.test_one",
    "tests.test_alpha.AlphaTests.test_inherited",
    "devenv shell -- uv run python -m unittest tests.test_gamma.GammaTests.test_two",
)

REFUSED_SPANS = (
    "pkg/missing.py",
    "missing/",
    "crates/demo/src/missing.rs",
    "lib.rs",
    "missing-crate",
    "devenv shell -- cargo bench",
    "devenv shell -- cargo test -p serde_json",
    "devenv shell -- cargo nextest run -p missing-crate",
    "tests/test_beta_*.py",
    "MISSING_VARIABLE",
    "--missing",
    "missing",
    "scripts/check missing",
    "scripts/check --missing",
    "devenv shell -- format",
    "devenv up",
    "devenv shell -- uv sync",
    "devenv shell -- uv run --extra missing python -m pkg.tool",
    "devenv shell -- uv run python pkg/tool.py",
    "devenv shell -- uv run python -m pkg.missing",
    "devenv shell -- uv run python -m unittest tests.test_beta",
    "devenv shell -- uv run python -m unittest tests.test_alpha.BetaTests",
    "devenv shell -- uv run python -m unittest discover -s missing",
    "devenv shell -- uv run python -m unittest discover -s tests -p 'test_beta*.py'",
    "devenv shell -- ci/tier1 unit -p 'test_beta*.py'",
    "devenv shell -- ci/tier1 unit -k alpha",
    "devenv shell -- go test ./...",
    "devenv shell -- go -C pkg test ./...",
    "devenv shell -- gofmt -l missing",
    "devenv shell -- ruff check missing",
    "MISSING_VARIABLE=1 scripts/check",
    "make check",
    "tests.test_beta",
    "tests.test_alpha.BetaTests",
    "tests.test_alpha.GammaTests",
    "tests.test_alpha.AlphaTests.test_two",
    "tests.test_gamma.GammaTests.test_one",
    "tests.test_gamma.AlphaTests.test_one",
    "devenv shell -- uv run python -m unittest tests.test_alpha.GammaTests.test_two",
)


class ClaimCheckTests(unittest.TestCase):
    def test_spans_that_name_something_real_are_accepted(self) -> None:
        for span in ACCEPTED_SPANS:
            with self.subTest(span=span):
                self.assertIsNone(span_problem(span, SAMPLE))

    def test_spans_that_name_nothing_are_refused(self) -> None:
        for span in REFUSED_SPANS:
            with self.subTest(span=span):
                self.assertIsNotNone(span_problem(span, SAMPLE))

    def test_fenced_lines_are_read_as_commands(self) -> None:
        text = "Run:\n\n```sh\ndevenv shell -- lint\ndevenv shell -- format\n```\n"
        self.assertEqual(
            ["`devenv shell -- format`: format is no command this repository defines"],
            span_problems(text, SAMPLE),
        )

    def test_links_resolve_from_their_own_document(self) -> None:
        text = (
            "[up](../AGENTS.md) [file](tool.py) [part](tool.py#top) [web](https://x.test/a) "
            "[here](#top) [gone](gone.md) [out](../../outside.md) `[span](ignored.md)`"
        )
        self.assertEqual(
            [
                "(gone.md): pkg/gone.md is not tracked",
                "(../../outside.md): the link leaves the repository",
            ],
            link_problems("pkg/AGENTS.md", text, SAMPLE),
        )

    def test_decisions_without_a_date_are_found(self) -> None:
        text = (
            "# Area\n\n## Kept (2026-11-18, user)\n\nWhy.\n\n"
            "## Spread (2026-10-26, 2026-10-30)\n\n## Undated\n\n## Late (user)\n"
        )
        self.assertEqual(["## Undated", "## Late (user)"], undated_decisions(text))

    def test_decision_areas_are_the_markdown_files_beside_the_index(self) -> None:
        tracked = frozenset(
            {
                "docs/decisions.md",
                "docs/decisions/goal.md",
                "docs/decisions/old/goal.md",
                "docs/decisions/notes.txt",
            }
        )
        self.assertEqual(frozenset({"docs/decisions/goal.md"}), decision_areas(tracked))

    def test_claims_separate_spans_from_links(self) -> None:
        found = claims("Use `lint`, then read [the map](AGENTS.md).")
        self.assertEqual((("lint",), ("AGENTS.md",)), (found.spans, found.links))


@cache
def repository() -> Repository:
    return load_repository()


def read(name: str) -> str:
    return (REPOSITORY_ROOT / name).read_text(encoding="utf-8")


def instruction_files() -> list[str]:
    return sorted(
        name
        for name in repository().tracked
        if posixpath.basename(name) == INSTRUCTIONS_NAME
    )


class TrackedInstructionTests(unittest.TestCase):
    def test_every_code_span_in_agent_instructions_names_something_real(self) -> None:
        for name in instruction_files():
            with self.subTest(document=name):
                self.assertEqual([], span_problems(read(name), repository()))

    def test_every_relative_link_in_tracked_markdown_resolves(self) -> None:
        for name in sorted(repository().tracked):
            if not name.endswith(".md"):
                continue
            with self.subTest(document=name):
                self.assertEqual([], link_problems(name, read(name), repository()))

    def test_root_instructions_link_every_local_instructions_file(self) -> None:
        local = set(instruction_files()) - {INSTRUCTIONS_NAME}
        self.assertTrue(local)
        linked = linked_paths(INSTRUCTIONS_NAME, read(INSTRUCTIONS_NAME))
        self.assertEqual(set(), local - linked)

    def test_the_workspace_binaries_are_commands(self) -> None:
        self.assertLessEqual(
            {"betake", "betake-broker", "betake-skill"}, repository().cargo_binaries
        )

    def test_root_instructions_map_every_top_level_directory(self) -> None:
        root = claims(read(INSTRUCTIONS_NAME))
        mapped = {span.split("/", 1)[0] for span in root.spans if span.endswith("/")}
        self.assertEqual(set(), repository().top_level_directories() - mapped)


class TrackedDecisionTests(unittest.TestCase):
    def documents(self) -> list[str]:
        return [DECISIONS_INDEX, *sorted(decision_areas(repository().tracked))]

    def test_every_code_span_in_a_decision_names_something_real(self) -> None:
        for name in self.documents():
            with self.subTest(document=name):
                self.assertEqual([], span_problems(read(name), repository()))

    def test_the_index_links_every_decision_area(self) -> None:
        areas = decision_areas(repository().tracked)
        self.assertTrue(areas)
        linked = linked_paths(DECISIONS_INDEX, read(DECISIONS_INDEX))
        self.assertEqual(set(), areas - linked)

    def test_every_decision_carries_its_date(self) -> None:
        for name in sorted(decision_areas(repository().tracked)):
            with self.subTest(document=name):
                self.assertEqual([], undated_decisions(read(name)))


if __name__ == "__main__":
    unittest.main()
