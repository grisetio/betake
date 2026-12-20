#[cfg(test)]
mod worktree_suite {
    use std::collections::BTreeSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use betake_done::done::{BASE_REF, read_worktree, runtime_problems};
    use betake_done::runtime_data::SQLITE_MAGIC;

    const UNTRACK_STORE: &str =
        "store.bin: runtime data; untrack it with git rm --cached -- store.bin";
    const UNSTAGE_BASE: &str =
        "base.py: runtime data; unstage it with git restore --staged -- base.py";

    static REPOSITORIES: AtomicUsize = AtomicUsize::new(0);

    struct Repository(PathBuf);

    impl Repository {
        fn empty() -> Self {
            let number = REPOSITORIES.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("betake-done-git-{}-{number}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            let repository = Self(path);
            repository.git(&["init", "-q", "-b", "main"]);
            repository
        }

        fn based() -> Self {
            let repository = Self::empty();
            repository.write("base.py", b"x = 1\n");
            repository.write("old.bin", &[SQLITE_MAGIC, b"rows"].concat());
            repository.git(&["add", "base.py", "old.bin"]);
            repository.git(&["commit", "-q", "-m", "base"]);
            repository.git(&["update-ref", &format!("refs/remotes/{BASE_REF}"), "HEAD"]);
            repository
        }

        fn root(&self) -> &Path {
            &self.0
        }

        fn git(&self, arguments: &[&str]) -> String {
            let output = Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(arguments)
                .current_dir(&self.0)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {arguments:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        }

        fn write(&self, path: &str, content: &[u8]) {
            fs::write(self.0.join(path), content).unwrap();
        }

        fn commit_signature(&self, path: &str) -> String {
            self.write(path, &[SQLITE_MAGIC, b"rows"].concat());
            self.git(&["add", path]);
            self.git(&["commit", "-q", "-m", "sign"]);
            self.git(&["rev-parse", "HEAD"]).trim().to_owned()
        }

        fn problems(&self) -> Vec<String> {
            runtime_problems(&read_worktree(self.root()).unwrap())
        }
    }

    impl Drop for Repository {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn rewrite(path: &str, commit: &str) -> String {
        format!(
            "{path}: runtime data added in commit {commit}; remove it from that commit with git rebase -i {BASE_REF}"
        )
    }

    fn full(repository: &Repository, commit: &str) -> String {
        repository.git(&["rev-parse", commit]).trim().to_owned()
    }

    #[test]
    fn comments_checks_tracked_scripts_and_new_sources_but_only_exempts_pinned_paths() {
        let repository = Repository::empty();
        for path in [
            "fixtures/a.rs",
            "boundary/b.go",
            "licenses/c.js",
            "engine/firefox/patches/d.js",
            "src/betake/readability.js",
            "src/betake/firefox_experiment/aria.js",
            "src/betake/aria.js",
            "engine/playwright/entry.ts",
        ] {
            fs::create_dir_all(repository.root().join(path).parent().unwrap()).unwrap();
            repository.write(path, b"// comment\n");
        }
        repository.write("check", b"#!/usr/bin/env bash\n# comment\n");
        fs::set_permissions(
            repository.root().join("check"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        repository.write(".gitignore", b"ignored.rs\n");
        repository.git(&["add", "."]);
        repository.write("ignored.rs", b"// comment\n");
        repository.write("added.rs", b"const N: u8 = 0;\n// comment\n");
        let result = Command::new(env!("CARGO_BIN_EXE_betake-done"))
            .arg("comments")
            .current_dir(repository.root())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let expected = ["added.rs:2", "check:2", "engine/playwright/entry.ts:1", "src/betake/aria.js:1"]
            .map(|location| format!("{location}: comment is disallowed; express intent in code, names, types, or tests (see commit messages for history)\n"))
            .concat();
        assert_eq!(result.stderr, expected.as_bytes());
    }

    mod stored_content {
        use super::*;

        #[test]
        fn only_changed_paths_are_read_for_sqlite_content() {
            let repository = Repository::based();
            repository.write("store.bin", &[SQLITE_MAGIC, b"rows"].concat());
            repository.git(&["add", "store.bin"]);
            assert_eq!(vec![UNTRACK_STORE], repository.problems());
        }

        #[test]
        fn without_a_base_every_tracked_file_is_read() {
            let repository = Repository::based();
            repository.git(&["update-ref", "-d", &format!("refs/remotes/{BASE_REF}")]);
            assert_eq!(
                vec!["old.bin: runtime data; untrack it with git rm --cached -- old.bin"],
                repository.problems()
            );
        }

        #[test]
        fn a_staged_blob_hidden_by_a_clean_file_is_refused() {
            let repository = Repository::based();
            repository.write("store.bin", &[SQLITE_MAGIC, b"rows"].concat());
            repository.git(&["add", "store.bin"]);
            repository.write("store.bin", b"clean\n");
            repository.write("base.py", SQLITE_MAGIC);
            repository.git(&["add", "base.py"]);
            repository.write("base.py", b"x = 1\n");
            assert_eq!(vec![UNSTAGE_BASE, UNTRACK_STORE], repository.problems());
        }

        #[test]
        fn a_staged_blob_over_clean_content_in_head_is_unstaged() {
            let repository = Repository::based();
            repository.write("base.py", SQLITE_MAGIC);
            repository.git(&["add", "base.py"]);
            repository.write("base.py", b"x = 2\n");
            assert_eq!(vec![UNSTAGE_BASE], repository.problems());
        }

        #[test]
        fn a_blob_added_then_deleted_on_the_branch_is_refused() {
            let repository = Repository::based();
            repository.write("store.bin", &[SQLITE_MAGIC, b"rows"].concat());
            repository.git(&["add", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "add"]);
            repository.git(&["rm", "-q", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "delete"]);
            let worktree = read_worktree(repository.root()).unwrap();
            let commit = worktree.added_on_branch["store.bin"].clone();
            assert_eq!(full(&repository, "HEAD~1"), commit);
            assert_eq!(
                vec![rewrite("store.bin", &commit)],
                runtime_problems(&worktree)
            );
        }

        #[test]
        fn a_signature_in_head_hidden_by_a_clean_index_is_refused() {
            let repository = Repository::based();
            let commit = repository.commit_signature("store.bin");
            repository.write("store.bin", b"clean\n");
            repository.git(&["add", "store.bin"]);
            assert_eq!(vec![rewrite("store.bin", &commit)], repository.problems());
        }

        #[test]
        fn a_signature_written_by_a_later_commit_then_deleted_is_refused() {
            let repository = Repository::based();
            repository.write("store.bin", b"clean\n");
            repository.git(&["add", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "add"]);
            let commit = repository.commit_signature("store.bin");
            repository.git(&["rm", "-q", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "delete"]);
            assert_eq!(vec![rewrite("store.bin", &commit)], repository.problems());
        }

        #[test]
        fn a_signature_written_by_a_merge_then_deleted_is_refused() {
            let repository = Repository::based();
            repository.git(&["checkout", "-q", "-b", "side"]);
            repository.write("store.bin", b"clean\n");
            repository.git(&["add", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "side"]);
            repository.git(&["checkout", "-q", "main"]);
            repository.git(&["merge", "-q", "--no-ff", "--no-commit", "side"]);
            let commit = repository.commit_signature("store.bin");
            repository.git(&["rm", "-q", "store.bin"]);
            repository.git(&["commit", "-q", "-m", "delete"]);
            assert_eq!(vec![rewrite("store.bin", &commit)], repository.problems());
        }

        #[test]
        fn a_committed_signature_untracked_from_the_index_needs_a_rewrite() {
            let repository = Repository::based();
            let commit = repository.commit_signature("base.py");
            repository.git(&["rm", "-q", "--cached", "base.py"]);
            assert_eq!(vec![rewrite("base.py", &commit)], repository.problems());
        }
    }

    mod read_worktree {
        use super::*;

        fn set(paths: &[&str]) -> BTreeSet<String> {
            paths.iter().map(|path| (*path).to_owned()).collect()
        }

        #[test]
        fn reads_tracked_paths_branch_additions_and_changes() {
            let repository = Repository::empty();
            repository.write("base.py", b"x = 1\n");
            repository.git(&["add", "base.py"]);
            repository.git(&["commit", "-q", "-m", "base"]);
            repository.git(&["update-ref", &format!("refs/remotes/{BASE_REF}"), "HEAD"]);
            repository.write("kept.db", b"rows");
            repository.git(&["add", "-f", "kept.db"]);
            repository.git(&["commit", "-q", "-m", "add"]);
            repository.git(&["rm", "-q", "--cached", "kept.db"]);
            repository.write("staged.py", b"y = 1\n");
            repository.git(&["add", "staged.py"]);
            repository.write("loose.py", b"z = 1\n");
            let worktree = read_worktree(repository.root()).unwrap();
            assert_eq!(set(&["base.py", "kept.db", "staged.py"]), worktree.tracked);
            assert_eq!(
                vec!["kept.db"],
                worktree.added_on_branch.keys().collect::<Vec<_>>()
            );
            assert_eq!(
                Some(set(&["kept.db", "staged.py", "loose.py"])),
                worktree.changed
            );
        }

        #[test]
        fn a_missing_base_leaves_the_changes_unknown() {
            let repository = Repository::empty();
            repository.write("base.py", b"x = 1\n");
            repository.git(&["add", "base.py"]);
            repository.git(&["commit", "-q", "-m", "base"]);
            assert_eq!(None, read_worktree(repository.root()).unwrap().changed);
        }
    }
}
