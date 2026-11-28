#[cfg(test)]
mod wiring {
    use std::fs::{self, DirBuilder};
    use std::io::{ErrorKind, Read};
    use std::net::Shutdown;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Output, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use rustix::process::{Pid, Signal, kill_process};

    const BROKER: &str = env!("CARGO_BIN_EXE_betake-broker");
    const SEARCH_PATH: &str = "/usr/bin:/bin";
    const ROOT: &str = "<root>";
    const STUB_RELEASE: &str = "[App]\nVersion=1.0\nBuildID=1\n";
    const LEFTOVERS: [&str; 2] = ["admin.credential", "administrator-authority.json"];
    const ARGUMENT_REFUSAL: &str = "betake-broker: the only argument is --controllable-clock; \
                                    every setting is read from the environment\n";
    const POLL: Duration = Duration::from_millis(50);
    const ATTEMPTS: u32 = 1200;

    type Changes<'a> = &'a [(&'a str, Option<&'a str>)];

    static ROOTS: AtomicUsize = AtomicUsize::new(0);

    struct Root(PathBuf);

    impl Root {
        fn new() -> Self {
            let number = ROOTS.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("bbw-{}-{number}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn place_browser(&self) {
            let browser = self.path("browser");
            for (executable, resources) in [
                ("Contents/MacOS/firefox", "Contents/Resources"),
                ("firefox", ""),
            ] {
                let executable = browser.join(executable);
                fs::create_dir_all(executable.parent().unwrap()).unwrap();
                fs::write(executable, "").unwrap();
                fs::create_dir_all(browser.join(resources)).unwrap();
                fs::write(
                    browser.join(resources).join("application.ini"),
                    STUB_RELEASE,
                )
                .unwrap();
            }
        }

        fn command(&self, arguments: &[&str], changes: Changes<'_>) -> Command {
            let mut variables: Vec<(String, String)> = vec![
                ("PATH".into(), SEARCH_PATH.into()),
                ("HOME".into(), self.text("home")),
                ("BETAKE_SOCKET_PATH".into(), self.text("run/broker.sock")),
                ("BETAKE_DATA_DIR".into(), self.text("data")),
                ("BETAKE_RUNTIME_DIR".into(), self.text("runtime")),
                (
                    "BETAKE_FIREFOX_PATCHED_BROWSER_DIR".into(),
                    self.text("browser"),
                ),
            ];
            for (name, value) in changes {
                variables.retain(|(kept, _)| kept != name);
                if let Some(value) = value {
                    variables.push(((*name).into(), (*value).into()));
                }
            }
            let mut command = Command::new(BROKER);
            command
                .args(arguments)
                .env_clear()
                .envs(variables)
                .current_dir(&self.0)
                .stdin(Stdio::null());
            command
        }

        fn text(&self, name: &str) -> String {
            self.path(name).to_str().unwrap().to_owned()
        }

        fn refusal(&self, arguments: &[&str], changes: Changes<'_>) -> (i32, String) {
            let Output {
                status,
                stdout,
                stderr,
            } = self.command(arguments, changes).output().unwrap();
            assert_eq!("", String::from_utf8(stdout).unwrap());
            let shown = String::from_utf8(stderr)
                .unwrap()
                .replace(self.0.to_str().unwrap(), ROOT);
            (status.code().unwrap(), shown)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the test waits on another process, which the broker's clock does not drive"
    )]
    fn pause() {
        std::thread::sleep(POLL);
    }

    fn is_socket(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
    }

    struct Running(Child);

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn ended_probe(socket: &Path) -> Option<UnixStream> {
        let connection = UnixStream::connect(socket).ok()?;
        connection.shutdown(Shutdown::Write).ok()?;
        connection.set_read_timeout(Some(POLL)).ok()?;
        Some(connection)
    }

    fn wait_until_ready(child: &mut Child, socket: &Path) {
        let mut probe: Option<UnixStream> = None;
        for _ in 0..ATTEMPTS {
            assert!(
                child.try_wait().unwrap().is_none(),
                "the broker exited before it was ready"
            );
            let Some(mut connection) = probe.take() else {
                probe = ended_probe(socket);
                if probe.is_none() {
                    pause();
                }
                continue;
            };
            let mut byte = [0_u8; 1];
            match connection.read(&mut byte) {
                Ok(0) => return,
                Ok(_) => panic!("the broker answered a connection that sent no hello"),
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    probe = Some(connection);
                }
                Err(_) => pause(),
            }
        }
        panic!("the broker never closed a connection that sent no hello");
    }

    fn wait_for_exit(child: &mut Child) -> ExitStatus {
        for _ in 0..ATTEMPTS {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            pause();
        }
        panic!("the broker did not stop after SIGTERM");
    }

    fn mode(path: &Path) -> String {
        let metadata = fs::symlink_metadata(path).unwrap();
        let kind = if metadata.is_dir() {
            "directory"
        } else if metadata.file_type().is_socket() {
            "socket"
        } else {
            "file"
        };
        format!("{kind} {:04o}", metadata.permissions().mode() & 0o7777)
    }

    #[test]
    fn any_argument_is_refused_in_one_line_and_leaves_nothing_behind() {
        for arguments in [
            &["--help"][..],
            &["serve"],
            &["--controllable-clock", "serve"],
        ] {
            let root = Root::new();
            assert_eq!(
                (1, ARGUMENT_REFUSAL.to_owned()),
                root.refusal(arguments, &[]),
                "{arguments:?}"
            );
            assert_eq!(Vec::<String>::new(), root.entries());
        }
    }

    #[test]
    fn a_bad_environment_is_named_in_one_line_and_leaves_nothing_behind() {
        let cases: [(Changes<'_>, &str); 5] = [
            (
                &[("BETAKE_SOCKET_PATH", None)],
                "betake-broker: BETAKE_SOCKET_PATH is not configured\n",
            ),
            (
                &[("BETAKE_SOCKET_PATH", Some(""))],
                "betake-broker: BETAKE_SOCKET_PATH is not configured\n",
            ),
            (
                &[("BETAKE_BROKER_ENGINE", Some("chrome"))],
                "betake-broker: BETAKE_BROKER_ENGINE must be unset or one of 'firefox-patched'\n",
            ),
            (
                &[("BETAKE_RUNTIME_DIR", None), ("BETAKE_DATA_DIR", Some(""))],
                "betake-broker: installation paths are not configured: \
                 BETAKE_DATA_DIR, BETAKE_RUNTIME_DIR\n",
            ),
            (
                &[("BETAKE_DISABLE_ADDONS", Some("yes"))],
                "betake-broker: BETAKE_DISABLE_ADDONS must be unset, '0', or '1'\n",
            ),
        ];
        for (changes, line) in cases {
            let root = Root::new();
            assert_eq!(
                (1, line.to_owned()),
                root.refusal(&[], changes),
                "{changes:?}"
            );
            assert_eq!(Vec::<String>::new(), root.entries());
        }
    }

    #[test]
    fn a_browser_directory_without_a_firefox_app_is_refused_in_one_line() {
        let root = Root::new();
        assert_eq!(
            (
                1,
                "betake-broker: BETAKE_FIREFOX_PATCHED_BROWSER_DIR must hold a patched Firefox \
                 build: expected one Firefox app in <root>/browser\n"
                    .to_owned()
            ),
            root.refusal(&[], &[])
        );
        assert_eq!(Vec::<String>::new(), root.entries());
    }

    #[test]
    fn a_socket_path_holding_an_ordinary_file_is_refused_in_one_line() {
        let root = Root::new();
        root.place_browser();
        DirBuilder::new()
            .mode(0o700)
            .create(root.path("run"))
            .unwrap();
        fs::write(root.path("run/broker.sock"), "not a socket").unwrap();
        assert_eq!(
            (
                1,
                "betake-broker: BETAKE_SOCKET_PATH must hold a path where the broker can create \
                 its socket: <root>/run/broker.sock\n"
                    .to_owned()
            ),
            root.refusal(&[], &[])
        );
        assert_eq!(
            "not a socket",
            fs::read_to_string(root.path("run/broker.sock")).unwrap()
        );
    }

    #[test]
    fn a_data_directory_that_is_a_file_is_refused_in_one_line() {
        let root = Root::new();
        root.place_browser();
        fs::write(root.path("data"), "").unwrap();
        assert_eq!(
            (
                1,
                "betake-broker: BETAKE_DATA_DIR must hold a directory the broker can write: \
                 <root>/data\n"
                    .to_owned()
            ),
            root.refusal(&[], &[])
        );
        assert!(!root.path("run/broker.sock").exists());
    }

    fn foreign_owned_directory() -> Option<&'static str> {
        let me = rustix::process::geteuid().as_raw();
        ["/", "/etc", "/bin", "/nix"].into_iter().find(|path| {
            fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && meta.uid() != me)
        })
    }

    #[test]
    fn a_data_directory_another_user_owns_is_refused_in_one_line() {
        let Some(foreign) = foreign_owned_directory() else {
            return;
        };
        let root = Root::new();
        root.place_browser();
        assert_eq!(
            (
                1,
                format!(
                    "betake-broker: BETAKE_DATA_DIR must hold a directory the broker can write: \
                     {foreign}\n"
                )
            ),
            root.refusal(&[], &[("BETAKE_DATA_DIR", Some(foreign))])
        );
        assert_eq!(vec!["browser"], root.entries());
    }

    #[test]
    fn a_journal_that_cannot_open_is_refused_in_one_line_where_python_shows_a_traceback() {
        let root = Root::new();
        root.place_browser();
        DirBuilder::new()
            .mode(0o700)
            .create(root.path("data"))
            .unwrap();
        fs::write(root.path("data/journal"), "").unwrap();
        assert_eq!(
            (
                1,
                "betake-broker: journal directory has unsafe type, ownership, or permissions\n"
                    .to_owned()
            ),
            root.refusal(&[], &[])
        );
        assert!(!is_socket(&root.path("run/broker.sock")));
    }

    #[test]
    fn a_linked_data_directory_is_refused_before_its_target_is_touched() {
        let root = Root::new();
        root.place_browser();
        let target = root.path("elsewhere");
        DirBuilder::new().mode(0o700).create(&target).unwrap();
        for name in LEFTOVERS {
            fs::write(target.join(name), "leftover\n").unwrap();
        }
        symlink(&target, root.path("data")).unwrap();
        assert_eq!(
            (
                1,
                "betake-broker: BETAKE_DATA_DIR must hold a directory the broker can write: \
                 <root>/data\n"
                    .to_owned()
            ),
            root.refusal(&[], &[])
        );
        let mut kept: Vec<String> = fs::read_dir(&target)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        kept.sort();
        assert_eq!(LEFTOVERS.to_vec(), kept);
        assert_eq!(vec!["browser", "data", "elsewhere"], root.entries());
    }

    #[test]
    fn a_started_broker_makes_private_directories_drops_leftover_credentials_and_stops_on_sigterm()
    {
        let root = Root::new();
        root.place_browser();
        let data = root.path("data");
        DirBuilder::new().mode(0o755).create(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        for name in LEFTOVERS.into_iter().chain(["kept.json"]) {
            fs::write(data.join(name), "leftover\n").unwrap();
        }
        let socket = root.path("run/broker.sock");
        let mut running = root
            .command(&[], &[])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Running)
            .unwrap();
        wait_until_ready(&mut running.0, &socket);

        let modes: Vec<(&str, String)> = [
            "data",
            "data/capture",
            "data/downloads",
            "data/journal",
            "data/looks",
            "run",
            "run/broker.sock",
        ]
        .into_iter()
        .map(|name| (name, mode(&root.path(name))))
        .collect();
        let leftovers: Vec<&str> = LEFTOVERS
            .into_iter()
            .filter(|name| data.join(name).exists())
            .collect();
        let kept = fs::read_to_string(data.join("kept.json"));
        let runtime_made = root.path("runtime").exists();
        let pid = Pid::from_raw(i32::try_from(running.0.id()).unwrap()).unwrap();
        kill_process(pid, Signal::TERM).unwrap();
        let status = wait_for_exit(&mut running.0);

        assert_eq!(
            vec![
                ("data", "directory 0700".to_owned()),
                ("data/capture", "directory 0700".to_owned()),
                ("data/downloads", "directory 0700".to_owned()),
                ("data/journal", "directory 0700".to_owned()),
                ("data/looks", "directory 0700".to_owned()),
                ("run", "directory 0700".to_owned()),
                ("run/broker.sock", "socket 0600".to_owned()),
            ],
            modes
        );
        assert_eq!(Vec::<&str>::new(), leftovers);
        assert_eq!("leftover\n", kept.unwrap());
        assert!(!runtime_made);
        assert_eq!(Some(0), status.code());
        assert!(!socket.exists() && !is_socket(&socket));
    }
}
