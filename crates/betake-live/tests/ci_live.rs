#[cfg(test)]
mod ci_live {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use betake_live::registry::Engine;
    use betake_live::tempdir::TempDir;

    const BROKER_VARIABLES: &[(&str, &str)] = &[
        ("BETAKE_DATA_DIR", "/home/user/.local/share/betake"),
        ("BETAKE_RUNTIME_DIR", "/run/betake"),
        ("BETAKE_SOCKET_PATH", "/run/betake/broker.sock"),
        ("BETAKE_SESSION", "session"),
        ("BETAKE_ADDON_PATHS", "/addons/ublock"),
        ("BETAKE_UBLOCK_PHISHING_LIST", "/lists/phishing.txt"),
        ("BETAKE_TAILNET_HELPER", "/bin/betake-tailnet"),
        ("BETAKE_ENGINE", "firefox-signed"),
        ("BETAKE_LIVE_SUITE", "1"),
    ];
    const BINARY_VARIABLES: &[&str] = &[
        "BETAKE_BIN",
        "BETAKE_BROKER_BIN",
        "BETAKE_FIREFOX_ADAPTER_BIN",
        "BETAKE_LIVE_BIN",
    ];

    fn ci_live() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../ci/live")
    }

    fn bash() -> Command {
        let mut command = Command::new("bash");
        command.arg(ci_live());
        for engine in Engine::ALL {
            command.env_remove(engine.browser_dir_env());
        }
        for name in BINARY_VARIABLES {
            command.env_remove(name);
        }
        command
    }

    fn write_program(path: &Path, script: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn a_run_without_its_browser_fails_by_status_and_last_line() {
        let completed = bash()
            .args(["--pattern", "test_live_smoke.py"])
            .envs(BROKER_VARIABLES.iter().copied())
            .env("BETAKE_BIN", "/nonexistent/betake")
            .env("BETAKE_BROKER_BIN", "/nonexistent/betake-broker")
            .env(
                "BETAKE_FIREFOX_ADAPTER_BIN",
                "/nonexistent/betake-firefox-adapter",
            )
            .env("BETAKE_LIVE_BIN", env!("CARGO_BIN_EXE_betake-live"))
            .output()
            .unwrap();
        let stdout = String::from_utf8(completed.stdout).unwrap();
        let stderr = String::from_utf8(completed.stderr).unwrap();
        assert_eq!(
            (
                Some(1),
                Some(format!("live gate failed: {}", Engine::DEFAULT.as_str()).as_str())
            ),
            (completed.status.code(), stdout.lines().last()),
            "{stdout}"
        );
        assert!(
            stderr.contains(&format!(
                "set {} to the {} browser directory",
                Engine::DEFAULT.browser_dir_env(),
                Engine::DEFAULT.as_str()
            )),
            "{stderr}"
        );
    }

    struct FakeTools {
        directory: TempDir,
        calls: PathBuf,
        debug: PathBuf,
    }

    impl FakeTools {
        fn new() -> Self {
            let directory = TempDir::new("betake-ci-live-", None).unwrap();
            let root = directory.resolved();
            let calls = root.join("calls");
            let debug = root.join("target").join("debug");
            let live = format!(
                "echo \"betake-live $BETAKE_BIN $BETAKE_BROKER_BIN $BETAKE_FIREFOX_ADAPTER_BIN $*\" >> {}",
                calls.display()
            );
            write_program(
                &root.join("cargo"),
                &format!(
                    "echo \"cargo $*\" >> {calls}\nmkdir -p {debug}\nprintf '#!/bin/sh\\n%s\\n' '{live}' > {debug}/betake-live\nchmod 755 {debug}/betake-live",
                    calls = calls.display(),
                    debug = debug.display(),
                ),
            );
            Self {
                directory,
                calls,
                debug,
            }
        }

        fn command(&self) -> Command {
            let root = self.directory.resolved();
            let mut command = bash();
            command
                .env(
                    "PATH",
                    format!(
                        "{}:{}",
                        root.display(),
                        std::env::var("PATH").unwrap_or_default()
                    ),
                )
                .env("CARGO_TARGET_DIR", root.join("target"));
            command
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(&self.calls)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    #[test]
    fn one_cargo_build_makes_the_unset_binaries_the_broker_adapter_and_the_gate() {
        let fake = FakeTools::new();
        let status = fake
            .command()
            .args(["--pattern", "test_live_smoke.py"])
            .env("BETAKE_FIREFOX_ADAPTER_BIN", "/bin/adapter")
            .status()
            .unwrap();
        assert!(status.success());
        let debug = fake.debug.display();
        assert_eq!(
            vec![
                "cargo build --quiet --locked --bin betake --bin betake-broker --bin betake-firefox-adapter --bin betake-live".to_owned(),
                format!(
                    "betake-live {debug}/betake {debug}/betake-broker /bin/adapter --pattern test_live_smoke.py"
                ),
            ],
            fake.calls()
        );
    }

    #[test]
    fn a_named_gate_binary_runs_without_a_build_when_every_binary_is_named() {
        let fake = FakeTools::new();
        let live = fake.directory.resolved().join("named-live");
        write_program(
            &live,
            &format!(
                "echo \"named $BETAKE_BIN $BETAKE_BROKER_BIN $BETAKE_FIREFOX_ADAPTER_BIN $*\" >> {}",
                fake.calls.display()
            ),
        );
        let status = fake
            .command()
            .arg("firefox-signed")
            .env("BETAKE_BIN", "/bin/betake")
            .env("BETAKE_BROKER_BIN", "/bin/broker")
            .env("BETAKE_FIREFOX_ADAPTER_BIN", "/bin/adapter")
            .env("BETAKE_LIVE_BIN", &live)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            vec!["named /bin/betake /bin/broker /bin/adapter firefox-signed".to_owned()],
            fake.calls()
        );
    }
    #[test]
    fn a_named_broker_without_its_adapter_builds_only_the_adapter_and_the_gate() {
        let fake = FakeTools::new();
        let status = fake
            .command()
            .env("BETAKE_BIN", "/bin/betake")
            .env("BETAKE_BROKER_BIN", "/bin/broker")
            .status()
            .unwrap();
        assert!(status.success());
        let debug = fake.debug.display();
        assert_eq!(
            vec![
                "cargo build --quiet --locked --bin betake-firefox-adapter --bin betake-live"
                    .to_owned(),
                format!("betake-live /bin/betake /bin/broker {debug}/betake-firefox-adapter "),
            ],
            fake.calls()
        );
    }

    #[test]
    fn the_gate_status_is_the_status_of_ci_live() {
        let fake = FakeTools::new();
        let live = fake.directory.resolved().join("failing-live");
        write_program(&live, "exit 3");
        let status = fake
            .command()
            .env("BETAKE_BIN", "/bin/betake")
            .env("BETAKE_BROKER_BIN", "/bin/broker")
            .env("BETAKE_FIREFOX_ADAPTER_BIN", "/bin/adapter")
            .env("BETAKE_LIVE_BIN", &live)
            .status()
            .unwrap();
        assert_eq!(Some(3), status.code());
        assert!(fake.calls().is_empty());
    }
}
