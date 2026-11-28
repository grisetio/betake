#[cfg(test)]
mod claims_suite {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::LazyLock;

    use betake_done::claims::{
        DECISIONS_INDEX, INSTRUCTIONS_NAME, Repository, claims, decision_areas, link_problems,
        linked_paths, load_repository, span_problem, span_problems, undated_decisions,
    };

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn sample() -> Repository {
        Repository {
            tracked: set(&[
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
            ]),
            executables: set(&["ci/tier1", "scripts/check"]),
            ignored: set(&[".work/"]),
            devenv_scripts: set(&["lint"]),
            devenv_test: true,
            console_scripts: set(&["tool"]),
            cargo_binaries: set(&["demo-cli"]),
            extras: set(&["browser"]),
            crates: set(&["demo", "serde_json"]),
            workspace_crates: set(&["demo"]),
            code:
                "SAMPLE_VARIABLE = \"x\"\nclass AlphaTests: ...\nadd_argument(\"--report\")\nfast\n\
               class GammaTests:\n    def test_two(self): ...\n"
                    .to_owned(),
            sources: [
                (
                    "tests/test_alpha.py",
                    "class AlphaBase:\n    def test_inherited(self): ...\n\
                 class AlphaTests(AlphaBase):\n    def test_one(self): ...\n",
                ),
                (
                    "tests/test_gamma.py",
                    "class GammaTests:\n    def test_two(self): ...\n",
                ),
            ]
            .into_iter()
            .map(|(name, source)| (name.to_owned(), source.to_owned()))
            .collect(),
        }
    }

    const ACCEPTED_SPANS: [&str; 41] = [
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
    ];

    const REFUSED_SPANS: [&str; 39] = [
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
    ];

    mod claim_check {
        use super::*;

        #[test]
        fn spans_that_name_something_real_are_accepted() {
            let repository = sample();
            for span in ACCEPTED_SPANS {
                assert_eq!(None, span_problem(span, &repository), "{span}");
            }
        }

        #[test]
        fn spans_that_name_nothing_are_refused() {
            let repository = sample();
            for span in REFUSED_SPANS {
                assert!(span_problem(span, &repository).is_some(), "{span}");
            }
        }

        #[test]
        fn a_span_that_does_not_parse_names_the_shell_error() {
            assert_eq!(
                Some("the span does not parse as a command: No closing quotation".to_owned()),
                span_problem("devenv shell -- 'open", &sample())
            );
        }

        #[test]
        fn fenced_lines_are_read_as_commands() {
            let text = "Run:\n\n```sh\ndevenv shell -- lint\ndevenv shell -- format\n```\n";
            assert_eq!(
                vec!["`devenv shell -- format`: format is no command this repository defines"],
                span_problems(text, &sample())
            );
        }

        #[test]
        fn links_resolve_from_their_own_document() {
            let text = "[up](../AGENTS.md) [file](tool.py) [part](tool.py#top) [web](https://x.test/a) \
                    [here](#top) [gone](gone.md) [out](../../outside.md) `[span](ignored.md)`";
            assert_eq!(
                vec![
                    "(gone.md): pkg/gone.md is not tracked",
                    "(../../outside.md): the link leaves the repository",
                ],
                link_problems("pkg/AGENTS.md", text, &sample())
            );
        }

        #[test]
        fn decisions_without_a_date_are_found() {
            let text = "# Area\n\n## Kept (2026-11-18, user)\n\nWhy.\n\n\
                    ## Spread (2026-10-26, 2026-10-30)\n\n## Undated\n\n## Late (user)\n";
            assert_eq!(
                vec!["## Undated", "## Late (user)"],
                undated_decisions(text)
            );
        }

        #[test]
        fn decision_areas_are_the_markdown_files_beside_the_index() {
            let tracked = set(&[
                "docs/decisions.md",
                "docs/decisions/goal.md",
                "docs/decisions/old/goal.md",
                "docs/decisions/notes.txt",
            ]);
            assert_eq!(set(&["docs/decisions/goal.md"]), decision_areas(&tracked));
        }

        #[test]
        fn claims_separate_spans_from_links() {
            let found = claims("Use `lint`, then read [the map](AGENTS.md).");
            assert_eq!(
                (vec!["lint".to_owned()], vec!["AGENTS.md".to_owned()]),
                (found.spans, found.links)
            );
        }
    }

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    static REPOSITORY: LazyLock<Repository> = LazyLock::new(|| load_repository(&root()).unwrap());

    fn read(name: &str) -> String {
        std::fs::read_to_string(root().join(name)).unwrap()
    }

    fn instruction_files() -> Vec<String> {
        REPOSITORY
            .tracked
            .iter()
            .filter(|name| name.rsplit('/').next() == Some(INSTRUCTIONS_NAME))
            .cloned()
            .collect()
    }

    mod tracked_instructions {
        use super::*;

        #[test]
        fn every_code_span_in_agent_instructions_names_something_real() {
            for name in instruction_files() {
                assert_eq!(
                    Vec::<String>::new(),
                    span_problems(&read(&name), &REPOSITORY),
                    "{name}"
                );
            }
        }

        #[test]
        fn every_relative_link_in_tracked_markdown_resolves() {
            for name in REPOSITORY
                .tracked
                .iter()
                .filter(|name| name.ends_with(".md"))
            {
                assert_eq!(
                    Vec::<String>::new(),
                    link_problems(name, &read(name), &REPOSITORY),
                    "{name}"
                );
            }
        }

        #[test]
        fn root_instructions_link_every_local_instructions_file() {
            let local: BTreeSet<String> = instruction_files()
                .into_iter()
                .filter(|name| name != INSTRUCTIONS_NAME)
                .collect();
            assert!(!local.is_empty());
            let linked = linked_paths(INSTRUCTIONS_NAME, &read(INSTRUCTIONS_NAME));
            assert_eq!(
                BTreeSet::<&String>::new(),
                local.difference(&linked).collect()
            );
        }

        #[test]
        fn the_workspace_binaries_are_commands() {
            assert!(
                set(&["betake", "betake-broker", "betake-skill", "betake-done"])
                    .is_subset(&REPOSITORY.cargo_binaries)
            );
        }

        #[test]
        fn root_instructions_map_every_top_level_directory() {
            let root = claims(&read(INSTRUCTIONS_NAME));
            let mapped: BTreeSet<String> = root
                .spans
                .iter()
                .filter(|span| span.ends_with('/'))
                .filter_map(|span| span.split('/').next())
                .map(str::to_owned)
                .collect();
            assert_eq!(
                BTreeSet::<&String>::new(),
                REPOSITORY
                    .top_level_directories()
                    .difference(&mapped)
                    .collect()
            );
        }
    }

    mod tracked_decisions {
        use super::*;

        fn documents() -> Vec<String> {
            let mut documents = vec![DECISIONS_INDEX.to_owned()];
            documents.extend(decision_areas(&REPOSITORY.tracked));
            documents
        }

        #[test]
        fn every_code_span_in_a_decision_names_something_real() {
            for name in documents() {
                assert_eq!(
                    Vec::<String>::new(),
                    span_problems(&read(&name), &REPOSITORY),
                    "{name}"
                );
            }
        }

        #[test]
        fn the_index_links_every_decision_area() {
            let areas = decision_areas(&REPOSITORY.tracked);
            assert!(!areas.is_empty());
            let linked = linked_paths(DECISIONS_INDEX, &read(DECISIONS_INDEX));
            assert_eq!(
                BTreeSet::<&String>::new(),
                areas.difference(&linked).collect()
            );
        }

        #[test]
        fn every_decision_carries_its_date() {
            for name in decision_areas(&REPOSITORY.tracked) {
                assert_eq!(
                    Vec::<String>::new(),
                    undated_decisions(&read(&name)),
                    "{name}"
                );
            }
        }
    }
}
