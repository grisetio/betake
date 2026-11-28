#[cfg(test)]
mod research_index_suite {
    use std::collections::BTreeSet;
    use std::path::Path;

    use betake_done::claims::load_repository;
    use betake_done::research::{INDEX_PATH, index_problems, research_reports};

    const SAMPLE_INDEX: &str = "# Research index

| Date | Report | Status | Finding |
| --- | --- | --- | --- |
| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | superseded by [beta-2026-11.md](beta-2026-11.md) | Alpha held. |
| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | current | Beta holds. |
| 2026-10-30 | [set/gamma.md](set/gamma.md) | historical | Gamma's subject is gone. |
";

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn reports() -> BTreeSet<String> {
        set(&["alpha-2026-10.md", "beta-2026-11.md", "set/gamma.md"])
    }

    fn with_row(replaced: &str, row: &str) -> String {
        SAMPLE_INDEX
            .lines()
            .map(|line| if line.contains(replaced) { row } else { line })
            .collect::<Vec<_>>()
            .join("\n")
    }

    mod index_check {
        use super::*;

        #[test]
        fn an_index_with_every_report_and_valid_entries_is_accepted() {
            assert_eq!(
                Vec::<String>::new(),
                index_problems(SAMPLE_INDEX, &reports())
            );
        }

        #[test]
        fn a_report_missing_from_the_index_is_refused() {
            let mut more = reports();
            more.insert("delta.md".to_owned());
            assert_eq!(
                vec!["delta.md is missing from the index"],
                index_problems(SAMPLE_INDEX, &more)
            );
        }

        #[test]
        fn an_entry_for_a_report_that_does_not_exist_is_refused() {
            let text =
                format!("{SAMPLE_INDEX}| 2026-11-03 | [gone.md](gone.md) | current | Gone. |\n");
            assert_eq!(
                vec!["line 8: gone.md does not exist"],
                index_problems(&text, &reports())
            );
        }

        #[test]
        fn entries_without_a_valid_status_are_refused() {
            for status in [
                "",
                "obsolete",
                "superseded",
                "superseded by beta-2026-11.md",
            ] {
                let text = with_row(
                    "beta-2026-11.md](beta-2026-11.md) | current",
                    &format!(
                        "| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | {status} | Beta. |"
                    ),
                );
                let problems = index_problems(&text, &reports());
                assert_eq!(1, problems.len(), "{status}: {problems:?}");
                assert!(
                    problems[0].starts_with("line 6: "),
                    "{status}: {problems:?}"
                );
            }
        }

        #[test]
        fn statuses_are_named_with_their_text() {
            let text = with_row(
                "beta-2026-11.md](beta-2026-11.md) | current",
                "| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | obsolete | Beta. |",
            );
            assert_eq!(
                vec!["line 6: 'obsolete' is not current, historical, or superseded by <report>"],
                index_problems(&text, &reports())
            );
        }

        #[test]
        fn superseded_by_a_report_that_does_not_exist_is_refused() {
            let text = with_row(
                "superseded by",
                "| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | superseded by [omega.md](omega.md) | Alpha held. |",
            );
            assert_eq!(
                vec!["line 5: alpha-2026-10.md is superseded by omega.md, which does not exist"],
                index_problems(&text, &reports())
            );
        }

        #[test]
        fn a_report_superseded_by_itself_is_refused() {
            let text = with_row(
                "superseded by",
                "| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | \
             superseded by [alpha-2026-10.md](alpha-2026-10.md) | Alpha held. |",
            );
            assert_eq!(
                vec!["line 5: alpha-2026-10.md supersedes itself"],
                index_problems(&text, &reports())
            );
        }

        #[test]
        fn entries_without_a_date_or_finding_are_refused() {
            for (when, finding) in [
                ("2026-13-01", "Beta."),
                ("October", "Beta."),
                ("2026-02-29", "Beta."),
                ("2026-11-02", ""),
            ] {
                let text = with_row(
                    "| current |",
                    &format!(
                        "| {when} | [beta-2026-11.md](beta-2026-11.md) | current | {finding} |"
                    ),
                );
                assert_eq!(
                    1,
                    index_problems(&text, &reports()).len(),
                    "{when} {finding}"
                );
            }
            let leap = with_row(
                "| current |",
                "| 2028-02-29 | [beta-2026-11.md](beta-2026-11.md) | current | Beta. |",
            );
            assert_eq!(Vec::<String>::new(), index_problems(&leap, &reports()));
        }

        #[test]
        fn a_report_indexed_twice_is_refused() {
            let text = format!(
                "{SAMPLE_INDEX}| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | current | Beta. |\n"
            );
            assert_eq!(
                vec!["beta-2026-11.md is indexed 2 times"],
                index_problems(&text, &reports())
            );
        }

        #[test]
        fn reports_are_tracked_markdown_under_research_except_the_index() {
            let tracked = set(&[
                "docs/research/README.md",
                "docs/research/alpha-2026-10.md",
                "docs/research/set/gamma.md",
                "docs/research/data.csv",
                "docs/decisions.md",
            ]);
            assert_eq!(
                set(&["alpha-2026-10.md", "set/gamma.md"]),
                research_reports(&tracked)
            );
        }
    }

    #[test]
    fn the_index_lists_every_research_report_with_a_valid_status() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let text = std::fs::read_to_string(root.join(INDEX_PATH)).unwrap();
        let reports = research_reports(&load_repository(&root).unwrap().tracked);
        assert!(!reports.is_empty());
        assert_eq!(Vec::<String>::new(), index_problems(&text, &reports));
    }
}
