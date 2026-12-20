#[cfg(test)]
mod done_suite {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use betake_done::done::{
        BASE_REF, BINARY_VARIABLES, DONE_COMMAND, DoneError, LIVE_COMMAND, LIVE_GATE_PATHS,
        Outcome, PACKAGE_COMMAND, PACKAGE_PATHS, STEP_LANES, STEPS, Worktree, binary_build, check,
        check_with_stage, live_gate_paths, runtime_problems, scratch_problems, stage_binaries,
    };
    use betake_done::{glob, shell};

    const STEP_NOISE: &str = "noise that a passing step prints\n";

    fn repository_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }

    fn words(command: &[&str]) -> Vec<String> {
        command.iter().map(|word| (*word).to_owned()).collect()
    }

    fn set(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    struct FakeRunner {
        failing: String,
        output: String,
        ran: Mutex<Vec<Vec<String>>>,
    }

    impl FakeRunner {
        fn passing() -> Self {
            Self::failing("", "")
        }

        fn failing(failing: &str, output: &str) -> Self {
            Self {
                failing: failing.to_owned(),
                output: output.to_owned(),
                ran: Mutex::new(Vec::new()),
            }
        }

        fn run(&self, command: &[String]) -> Outcome {
            self.ran.lock().unwrap().push(command.to_vec());
            if shell::join(command) == self.failing {
                return (1, self.output.clone());
            }
            (0, STEP_NOISE.to_owned())
        }

        fn ran(&self) -> Vec<Vec<String>> {
            self.ran.lock().unwrap().clone()
        }
    }

    fn clean(changed: &[&str]) -> Worktree {
        Worktree {
            changed: Some(set(changed)),
            ..Worktree::tracking(["crates/betake-done/src/done.rs"])
        }
    }

    fn run(
        worktree: &Worktree,
        runner: &FakeRunner,
        workers: Option<usize>,
        build: Option<&[String]>,
    ) -> (i32, Vec<String>) {
        check(
            worktree,
            &|command: &[String]| runner.run(command),
            workers,
            build,
        )
    }

    mod runtime_data {
        use super::*;

        #[test]
        fn runtime_names_are_refused_with_the_command_that_untracks_them() {
            let worktree = Worktree::tracking(["profile/cookies.sqlite", "src/a.py"]);
            assert_eq!(
                vec![
                    "profile/cookies.sqlite: runtime data; untrack it with git rm --cached -- profile/cookies.sqlite"
                ],
                runtime_problems(&worktree)
            );
        }

        #[test]
        fn runtime_data_committed_on_the_branch_must_leave_its_commit() {
            let worktree = Worktree {
                added_on_branch: BTreeMap::from([(
                    "capture/page.html".to_owned(),
                    "abc1234".to_owned(),
                )]),
                ..Worktree::default()
            };
            assert_eq!(
                vec![format!(
                    "capture/page.html: runtime data added in commit abc1234; \
                 remove it from that commit with git rebase -i {BASE_REF}"
                )],
                runtime_problems(&worktree)
            );
        }

        #[test]
        fn signed_paths_are_refused() {
            let worktree = Worktree {
                signed: set(&["store.bin"]),
                ..Worktree::tracking(["store.bin", "a.py"])
            };
            assert_eq!(
                vec!["store.bin: runtime data; untrack it with git rm --cached -- store.bin"],
                runtime_problems(&worktree)
            );
        }

        #[test]
        fn a_path_that_needs_quoting_is_quoted_in_the_command() {
            let worktree = Worktree::tracking(["my profile/cookies.sqlite"]);
            assert_eq!(
                vec![
                    "my profile/cookies.sqlite: runtime data; untrack it with git rm --cached -- 'my profile/cookies.sqlite'"
                ],
                runtime_problems(&worktree)
            );
        }
    }

    mod scratch {
        use super::*;

        #[test]
        fn tracked_scratch_is_refused() {
            let worktree = Worktree::tracking([".work/task/notes.md", "work/x.py"]);
            assert_eq!(
                vec![
                    ".work/task/notes.md: scratch; untrack it with git rm --cached -- .work/task/notes.md"
                ],
                scratch_problems(&worktree)
            );
        }
    }

    mod live_gate {
        use super::*;

        #[test]
        fn browser_code_needs_the_live_gate() {
            let changed = set(&[
                "crates/betake-observation/src/find.rs",
                "src/betake/firefox_experiment/page.js",
                "engine/firefox/patches/0001-x.patch",
                "boundary/frames.py",
                "docs/decisions/testing.md",
            ]);
            assert_eq!(
                vec![
                    "crates/betake-observation/src/find.rs",
                    "engine/firefox/patches/0001-x.patch",
                    "src/betake/firefox_experiment/page.js",
                ],
                live_gate_paths(&changed)
            );
        }

        #[test]
        fn every_live_gate_and_package_pattern_matches_a_tracked_path() {
            let listing = Command::new("git")
                .arg("ls-files")
                .current_dir(repository_root())
                .output()
                .unwrap();
            assert!(listing.status.success());
            let tracked = String::from_utf8(listing.stdout).unwrap();
            for pattern in LIVE_GATE_PATHS.iter().chain(&PACKAGE_PATHS) {
                assert!(
                    tracked.lines().any(|path| glob::matches(path, pattern)),
                    "{pattern} matches no tracked path"
                );
            }
        }
    }

    mod checks {
        use super::*;

        fn bash() -> PathBuf {
            std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .map(|directory| directory.join("bash"))
                .find(|candidate| candidate.is_file())
                .unwrap()
        }

        #[test]
        fn outside_the_dev_shell_one_line_names_the_command() {
            let empty =
                std::env::temp_dir().join(format!("betake-done-empty-{}", std::process::id()));
            std::fs::create_dir_all(&empty).unwrap();
            let completed = Command::new(bash())
                .arg(repository_root().join("ci/done"))
                .env_clear()
                .env("PATH", &empty)
                .output()
                .unwrap();
            std::fs::remove_dir_all(&empty).unwrap();
            assert_eq!(
                (
                    Some(2),
                    String::new(),
                    format!("ci/done needs the dev shell; run {DONE_COMMAND}\n")
                ),
                (
                    completed.status.code(),
                    String::from_utf8(completed.stdout).unwrap(),
                    String::from_utf8(completed.stderr).unwrap()
                )
            );
        }

        #[test]
        fn git_problems_stop_before_any_step_runs() {
            let runner = FakeRunner::passing();
            let worktree = Worktree::tracking(["a.db", ".work/t/x"]);
            let (status, lines) = run(&worktree, &runner, None, None);
            assert_eq!(1, status);
            assert_eq!(
                vec!["a.db: runtime data; untrack it with git rm --cached -- a.db"],
                lines
            );
            assert!(runner.ran().is_empty());
        }

        #[test]
        fn a_failing_step_shows_its_output_and_stops() {
            let runner = FakeRunner::failing("ci/tier1 rust-test", "test crates/a.rs failed\n");
            let (status, lines) = run(&clean(&[]), &runner, Some(1), None);
            assert_eq!(1, status);
            assert_eq!(
                vec![
                    "test crates/a.rs failed".to_owned(),
                    format!(
                        "rust-test failed; rerun it alone with devenv shell -- ci/tier1 rust-test, then {DONE_COMMAND}"
                    ),
                ],
                lines
            );
            assert_eq!(
                vec![
                    words(&["ci/tier1", "comments"]),
                    words(&["ci/tier1", "scripts"]),
                    words(&["ci/tier1", "go"]),
                    words(&["ci/tier1", "rust-lint"]),
                    words(&["ci/tier1", "rust-test"])
                ],
                runner.ran()
            );
        }

        #[test]
        fn fast_checks_stop_the_lane_and_name_the_failed_command() {
            for name in ["comments", "scripts"] {
                let command = format!("ci/tier1 {name}");
                let runner = FakeRunner::failing(&command, "problem\n");
                let (status, lines) = run(&clean(&[]), &runner, Some(1), None);
                assert_eq!(1, status);
                assert_eq!(
                    vec![
                        "problem".to_owned(),
                        format!(
                            "{name} failed; rerun it alone with devenv shell -- {command}, then {DONE_COMMAND}"
                        ),
                    ],
                    lines
                );
                assert_eq!(Some(&words(&["ci/tier1", name])), runner.ran().last());
            }
        }

        struct Meeting {
            arrived: Mutex<usize>,
            all: Condvar,
        }

        impl Meeting {
            fn wait(&self) {
                let mut arrived = self.arrived.lock().unwrap();
                *arrived += 1;
                self.all.notify_all();
                let (arrived, waited) = self
                    .all
                    .wait_timeout_while(arrived, Duration::from_secs(5), |arrived| *arrived < 2)
                    .unwrap();
                assert!(
                    !waited.timed_out(),
                    "only {} steps started together",
                    *arrived
                );
            }
        }

        #[test]
        fn concurrent_lanes_serialize_rust_and_report_first_step_in_order() {
            assert_eq!(
                STEPS.iter().map(|step| step.name).collect::<Vec<_>>(),
                STEP_LANES
                    .iter()
                    .flat_map(|lane| lane.iter().copied())
                    .collect::<Vec<_>>()
            );
            let ran_rust_test = AtomicBool::new(false);
            let meeting = Meeting {
                arrived: Mutex::new(0),
                all: Condvar::new(),
            };
            let runner = FakeRunner::failing("ci/tier1 rust-lint", "clippy error\n");
            let tracked = |command: &[String]| -> Outcome {
                let command_line = shell::join(command);
                match command_line.as_str() {
                    "ci/tier1 rust-test" => {
                        ran_rust_test.store(true, Ordering::SeqCst);
                        runner.run(command)
                    }
                    "ci/tier1 rust-lint" => {
                        meeting.wait();
                        runner.run(command)
                    }
                    "ci/tier1 boundary" => {
                        meeting.wait();
                        (1, "boundary error\n".to_owned())
                    }
                    _ => runner.run(command),
                }
            };
            let (status, lines) = check(&clean(&[]), &tracked, Some(STEP_LANES.len()), None);
            assert_eq!(1, status);
            assert!(!ran_rust_test.load(Ordering::SeqCst));
            assert_eq!("clippy error", lines[0]);
            assert!(lines.last().unwrap().contains("rust-lint failed"));
        }

        fn build() -> Vec<String> {
            words(&["cargo", "build", "--quiet", "--locked", "--bin", "betake"])
        }

        #[test]
        fn the_build_runs_once_before_every_step() {
            let runner = FakeRunner::passing();
            let build = build();
            let (status, _) = run(&clean(&[]), &runner, Some(STEP_LANES.len()), Some(&build));
            assert_eq!(0, status);
            let ran = runner.ran();
            assert_eq!(build, ran[0]);
            assert_eq!(1, ran.iter().filter(|command| **command == build).count());
            assert_eq!(STEPS.len() + 1, ran.len());
        }

        #[test]
        fn a_failing_build_stops_before_any_step_and_names_it() {
            let build = build();
            let runner =
                FakeRunner::failing(&shell::join(&build), "error[E0308]: mismatched types\n");
            let (status, lines) = run(&clean(&[]), &runner, None, Some(&build));
            assert_eq!(1, status);
            assert_eq!(
                vec![
                    "error[E0308]: mismatched types".to_owned(),
                    format!(
                        "build failed; rerun it alone with devenv shell -- {}, then {DONE_COMMAND}",
                        shell::join(&build)
                    ),
                ],
                lines
            );
            assert_eq!(vec![build], runner.ran());
        }

        #[test]
        fn git_problems_stop_before_the_build() {
            let runner = FakeRunner::passing();
            run(
                &Worktree::tracking(["a.db"]),
                &runner,
                None,
                Some(&words(&["cargo", "build"])),
            );
            assert!(runner.ran().is_empty());
        }

        #[test]
        fn the_build_names_only_the_unset_binaries_and_where_they_land() {
            let environment = BTreeMap::from([
                ("BETAKE_BIN".to_owned(), "/bin/betake".to_owned()),
                ("BETAKE_BROKER_BIN".to_owned(), String::new()),
                ("CARGO_TARGET_DIR".to_owned(), "/cargo".to_owned()),
            ]);
            assert_eq!(
                (
                    Some(words(&[
                        "cargo",
                        "build",
                        "--quiet",
                        "--locked",
                        "--bin",
                        "betake-broker",
                        "--bin",
                        "betake-boundary",
                        "--bin",
                        "betake-fake-adapter",
                    ])),
                    BTreeMap::from([
                        (
                            "BETAKE_BROKER_BIN".to_owned(),
                            "/cargo/debug/betake-broker".to_owned()
                        ),
                        (
                            "BETAKE_BOUNDARY_BIN".to_owned(),
                            "/cargo/debug/betake-boundary".to_owned()
                        ),
                        (
                            "BETAKE_FAKE_ADAPTER_BIN".to_owned(),
                            "/cargo/debug/betake-fake-adapter".to_owned()
                        ),
                    ])
                ),
                binary_build(&environment, Path::new("/repo"))
            );
            assert_eq!(
                "/repo/target/debug/betake",
                binary_build(&BTreeMap::new(), Path::new("/repo")).1["BETAKE_BIN"]
            );
            let every = BINARY_VARIABLES
                .iter()
                .map(|(variable, name)| ((*variable).to_owned(), format!("/bin/{name}")))
                .collect();
            assert_eq!(
                (None, BTreeMap::new()),
                binary_build(&every, Path::new("/repo"))
            );
        }

        struct Removed(PathBuf);

        impl Drop for Removed {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        #[test]
        fn staging_built_binaries_isolates_them_from_relinking_and_cleans_up_on_drop() {
            let root = Removed(
                std::env::temp_dir().join(format!("betake-done-stage-src-{}", std::process::id())),
            );
            let source_dir = root.0.join("debug");
            std::fs::create_dir_all(&source_dir).unwrap();
            let source_bin = source_dir.join("betake");
            std::fs::write(&source_bin, "#!/bin/sh\necho staged-ok\n").unwrap();
            std::fs::set_permissions(&source_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

            let built =
                BTreeMap::from([("BETAKE_BIN".to_owned(), source_bin.display().to_string())]);
            let (guard, staged) = stage_binaries(&built, &root.0).unwrap();
            let guard = guard.unwrap();
            let staged_dir = guard.path().to_path_buf();
            let staged_bin = PathBuf::from(&staged["BETAKE_BIN"]);
            assert_ne!(source_bin, staged_bin);
            assert!(staged_dir.starts_with(&root.0));
            assert!(staged_bin.starts_with(&staged_dir));

            std::fs::remove_dir_all(&source_dir).unwrap();

            let output = Command::new(&staged_bin).output().unwrap();
            assert!(output.status.success());
            assert_eq!("staged-ok\n", String::from_utf8_lossy(&output.stdout));

            drop(guard);
            assert!(!staged_dir.exists());
        }

        #[test]
        fn stage_binaries_is_a_noop_when_nothing_was_built() {
            let parent =
                std::env::temp_dir().join(format!("betake-done-stage-noop-{}", std::process::id()));
            let (guard, staged) = stage_binaries(&BTreeMap::new(), &parent).unwrap();
            assert!(guard.is_none());
            assert!(staged.is_empty());
            assert!(!parent.exists());
        }

        #[test]
        fn a_staging_failure_stops_before_any_step_runs_and_names_the_directory_and_remedy() {
            let build = build();
            let runner = FakeRunner::passing();
            let expected = DoneError::Stage {
                directory: PathBuf::from("/target"),
                source: io::Error::other("disk full"),
            }
            .to_string();
            let (status, lines) = check_with_stage(
                &clean(&[]),
                &|command| runner.run(command),
                Some(1),
                Some(&build),
                || {
                    Err(DoneError::Stage {
                        directory: PathBuf::from("/target"),
                        source: io::Error::other("disk full"),
                    })
                },
            );
            assert_eq!(1, status);
            assert_eq!(vec![expected.clone()], lines);
            assert!(expected.contains("/target"));
            assert!(expected.ends_with(&format!("then {DONE_COMMAND}")));
            assert_eq!(vec![build], runner.ran());

            let root = Removed(
                std::env::temp_dir().join(format!("betake-done-stage-err-{}", std::process::id())),
            );
            let missing = BTreeMap::from([(
                "BETAKE_BIN".to_owned(),
                root.0.join("missing-betake").display().to_string(),
            )]);
            let error = stage_binaries(&missing, &root.0).err().unwrap();
            let message = error.to_string();
            assert!(message.contains(&root.0.display().to_string()));
            assert!(message.ends_with(&format!("then {DONE_COMMAND}")));
        }

        #[test]
        fn a_rust_lint_failure_names_the_command_that_formats() {
            let (status, lines) = run(
                &clean(&[]),
                &FakeRunner::failing("ci/tier1 rust-lint", "Diff in crates/a.rs\n"),
                None,
                None,
            );
            assert_eq!(
                (
                    1,
                    format!(
                        "rust-lint failed; devenv shell -- cargo fmt fixes the format lines; fix the rest, then {DONE_COMMAND}"
                    )
                ),
                (status, lines.last().unwrap().clone())
            );
        }

        #[test]
        fn passing_hides_step_output() {
            let (status, lines) = run(&clean(&[]), &FakeRunner::passing(), None, None);
            assert_eq!(0, status);
            assert_eq!(2, lines.len());
            assert!(!lines.join("\n").contains("noise"));
        }

        #[test]
        fn passing_with_browser_changes_names_the_live_gate_it_cannot_verify() {
            let (status, lines) = run(
                &clean(&["crates/betake-live/src/harness.rs"]),
                &FakeRunner::passing(),
                None,
                None,
            );
            assert_eq!(0, status);
            assert!(lines[1].contains(&format!("run {LIVE_COMMAND} on each engine")));
            assert_eq!("ci/done cannot tell whether the live gate ran.", lines[2]);
        }

        #[test]
        fn passing_with_a_change_to_what_ships_names_the_package_step() {
            let changed = [
                "crates/betake-protocol/src/lib.rs",
                "Cargo.lock",
                "nix/package.nix",
                "flake.nix",
                "devenv.lock",
                "boundary/frames.py",
                "ci/live",
            ];
            let (status, lines) = run(&clean(&changed), &FakeRunner::passing(), None, None);
            assert_eq!(0, status);
            assert_eq!(
                "package: Cargo.lock, crates/betake-protocol/src/lib.rs, devenv.lock \
             and 2 more change the packaged binaries; \
             run devenv shell -- ci/tier1 package, which needs the network.",
                lines[1]
            );
            assert_eq!(3, lines.len());
        }

        #[test]
        fn a_change_to_embedded_data_names_the_package_step() {
            let (_, lines) = run(
                &clean(&["fixtures/firefox/scripts/SCROLL_SCRIPT.js"]),
                &FakeRunner::passing(),
                None,
                None,
            );
            assert_eq!(
                "package: fixtures/firefox/scripts/SCROLL_SCRIPT.js change the packaged binaries; \
             run devenv shell -- ci/tier1 package, which needs the network.",
                lines[1]
            );
        }

        #[test]
        fn a_change_to_the_go_dependencies_names_the_package_step() {
            let (_, lines) = run(
                &clean(&["tailnet/go.sum"]),
                &FakeRunner::passing(),
                None,
                None,
            );
            assert_eq!(
                "package: tailnet/go.sum change the packaged binaries; \
             run devenv shell -- ci/tier1 package, which needs the network.",
                lines[1]
            );
        }

        #[test]
        fn the_local_instructions_do_not_name_the_package_step() {
            for changed in [
                "src/betake/firefox_experiment/AGENTS.md",
                "tailnet/AGENTS.md",
            ] {
                let (_, lines) = run(&clean(&[changed]), &FakeRunner::passing(), None, None);
                assert!(
                    !lines.iter().any(|line| line.starts_with("package:")),
                    "{changed}"
                );
            }
        }

        #[test]
        fn passing_without_a_base_says_the_live_gate_is_unknown() {
            let unknown = Worktree {
                changed: None,
                ..clean(&[])
            };
            let (_, lines) = run(&unknown, &FakeRunner::passing(), None, None);
            assert!(lines[1].contains(&format!("{BASE_REF} is missing")));
        }

        #[test]
        fn every_lane_runs_when_each_step_passes() {
            let runner = FakeRunner::passing();
            let started = AtomicUsize::new(0);
            let counted = |command: &[String]| {
                started.fetch_add(1, Ordering::SeqCst);
                runner.run(command)
            };
            let (status, _) = check(&clean(&[]), &counted, Some(3), None);
            assert_eq!((0, STEPS.len()), (status, started.load(Ordering::SeqCst)));
        }
    }

    mod steps {
        use super::*;

        #[test]
        fn the_steps_are_the_checks_devenv_test_runs() {
            let devenv = std::fs::read_to_string(repository_root().join("devenv.nix")).unwrap();
            let (_, rest) = devenv.split_once("enterTest = ''\n").unwrap();
            let block = rest
                .split('\n')
                .take_while(|line| line.trim() != "'';")
                .collect::<Vec<_>>();
            let checks: BTreeSet<Vec<String>> = block
                .iter()
                .filter(|line| !line.trim().is_empty() && !line.trim().ends_with("--version"))
                .map(|line| shell::split(line).unwrap())
                .collect();
            let mut expected: BTreeSet<Vec<String>> =
                STEPS.iter().map(|step| words(step.command)).collect();
            expected.insert(words(&PACKAGE_COMMAND));
            assert_eq!(expected, checks);
        }
    }
}
