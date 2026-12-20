#[cfg(test)]
mod repository_suite {
    use std::collections::BTreeSet;
    use std::fmt::Write as _;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use betake_done::runtime_data::{RUNTIME_DATA_CASES, holds_runtime_signature, is_runtime_data};
    use sha2::{Digest, Sha256};

    const READABILITY_SHA256: &str =
        "34dcab3d0832d0019f02990eed6b6124e029e8c32b9f0c6f2550544ff8dff174";
    const SHARED_VIEWER_FILES: [(&str, &str); 2] = [
        (
            "src/betake/handoff_input.js",
            "tailnet/internal/view/page/input.js",
        ),
        (
            "src/betake/handoff_viewer.css",
            "tailnet/internal/view/page/view.css",
        ),
    ];

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    fn read(name: &str) -> Vec<u8> {
        std::fs::read(root().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn text(name: &str) -> String {
        String::from_utf8(read(name)).unwrap()
    }

    #[test]
    fn git_excludes_journal_runtime_data() {
        let listing = Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(root())
            .output()
            .unwrap();
        assert!(listing.status.success());
        let tracked: Vec<String> = String::from_utf8(listing.stdout)
            .unwrap()
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        let named: Vec<&String> = tracked
            .iter()
            .filter(|name| is_runtime_data(name))
            .collect();
        assert_eq!(Vec::<&String>::new(), named);
        let signed: Vec<&String> = tracked
            .iter()
            .filter(|name| holds_runtime_signature(&read(name)))
            .collect();
        assert_eq!(Vec::<&String>::new(), signed);

        let gitignore = text(".gitignore");
        let ignore_patterns: BTreeSet<&str> = gitignore
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        let patterns: BTreeSet<&str> = RUNTIME_DATA_CASES
            .iter()
            .map(|(pattern, _)| *pattern)
            .collect();
        assert!(patterns.is_subset(&ignore_patterns), "{patterns:?}");

        let mut child = Command::new("git")
            .args(["check-ignore", "--stdin"])
            .current_dir(root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let candidates: Vec<&str> = RUNTIME_DATA_CASES
            .iter()
            .map(|(_, candidate)| *candidate)
            .collect();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{}\n", candidates.join("\n")).as_bytes())
            .unwrap();
        let ignored = child.wait_with_output().unwrap();
        assert!(ignored.status.success());
        let stdout = String::from_utf8(ignored.stdout).unwrap();
        assert_eq!(
            candidates.into_iter().collect::<BTreeSet<_>>(),
            stdout.lines().collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn the_webkit_crate_pin_matches_engine_webkit_pin() {
        assert_eq!(
            text("crates/betake-webkit/data/pin.json"),
            text("engine/webkit/pin.json")
        );
    }

    #[test]
    fn the_tailnet_page_carries_exact_copies_of_the_shared_viewer_files() {
        for (source, copy) in SHARED_VIEWER_FILES {
            assert!(read(source) == read(copy), "copy {source} to {copy}");
        }
    }

    #[test]
    fn the_vendored_readability_is_the_pinned_upstream_release() {
        let digest = Sha256::digest(read("src/betake/readability.js"));
        let hex = digest.iter().fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
        assert_eq!(READABILITY_SHA256, hex);
    }

    #[test]
    fn the_readability_license_and_provenance_are_recorded() {
        assert!(
            text("licenses/readability-Apache-2.0.txt").contains("Apache License, Version 2.0")
        );
        assert!(text("UPSTREAM.md").contains(READABILITY_SHA256));
    }

    #[test]
    fn the_provenance_of_each_generated_table_names_its_generator_revision() {
        let upstream = text("UPSTREAM.md");
        for (table, tag) in [
            (
                "crates/betake-core/src/python/tables.rs",
                "pre-python-removal",
            ),
            (
                "crates/betake-observation/src/unicode_tables.rs",
                "pre-python-removal",
            ),
            (
                "crates/betake-page-data/src/unicode_tables.rs",
                "pre-python-tooling-removal",
            ),
            (
                "crates/betake-security-watch/src/python_tables.rs",
                "pre-python-removal",
            ),
        ] {
            assert!(root().join(table).is_file(), "{table} is missing");
            assert!(
                upstream
                    .split("\n- ")
                    .any(|entry| entry.contains(table) && entry.contains(tag)),
                "UPSTREAM.md: record the generator revision {tag} alongside {table}"
            );
        }
    }
}
