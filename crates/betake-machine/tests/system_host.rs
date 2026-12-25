use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use betake_machine::{Host, LinkFailure, RunFailure, SystemHost, TextEncoding};

const SHELL: &str = "/bin/sh";
const SOON: Duration = Duration::from_millis(200);
const AFTER_FORK: Duration = Duration::from_secs(1);
const LONG: Duration = Duration::from_secs(20);
const PROMPT: Duration = Duration::from_secs(5);
const LOCALE_TEST: &str = "the_locale_names_the_encoding_python_reads";
const EXPECTED_ENCODING: &str = "BETAKE_TEST_EXPECTED_ENCODING";
const ONE_PASSED: &str = "1 passed";
const LOCALE_TEXT: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];
#[cfg(target_os = "macos")]
const LOCALES: [(&str, TextEncoding); 7] = [
    ("fr_FR.ISO8859-15", TextEncoding::Latin9),
    ("fr_FR.ISO8859-1", TextEncoding::Latin1),
    ("en_US.UTF-8", TextEncoding::Utf8),
    ("en_US.US-ASCII", TextEncoding::Ascii),
    ("fr_FR", TextEncoding::Utf8),
    ("fr_FR.iso885915", TextEncoding::Utf8),
    ("C", TextEncoding::Utf8),
];
#[cfg(not(target_os = "macos"))]
const LOCALES: [(&str, TextEncoding); 5] = [
    ("C.UTF-8", TextEncoding::Utf8),
    ("en_US.utf8", TextEncoding::Utf8),
    ("fr_FR.ISO-8859-15@euro", TextEncoding::Ascii),
    ("en_US", TextEncoding::Ascii),
    ("POSIX", TextEncoding::Utf8),
];

#[expect(
    clippy::disallowed_methods,
    reason = "the test times the run it judges"
)]
fn started() -> Instant {
    Instant::now()
}

struct LeftRunning {
    pid_file: PathBuf,
}

impl LeftRunning {
    fn recording_to(pid_file: PathBuf) -> Self {
        let _ = std::fs::remove_file(&pid_file);
        assert!(!pid_file.exists(), "an earlier run left {pid_file:?}");
        Self { pid_file }
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a child still starting records its process id on real time"
    )]
    fn pid(&self) -> Result<NonZeroU32, String> {
        let waiting = started();
        loop {
            let recorded = std::fs::read_to_string(&self.pid_file);
            if let Ok(line) = &recorded
                && let Some(pid) = line.strip_suffix('\n')
            {
                return pid
                    .parse()
                    .map_err(|error| format!("the child recorded {pid:?}: {error}"));
            }
            if waiting.elapsed() > PROMPT {
                return Err(format!("no child recorded its process id: {recorded:?}"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn stop(&self) -> Result<(), String> {
        let pid = self.pid()?.to_string();
        let killed = Command::new(SHELL)
            .args(["-c", "kill -9 \"$0\"", &pid])
            .status()
            .map_err(|error| format!("kill could not start: {error}"))?;
        if !killed.success() {
            return Err(format!("the child {pid} was not stopped: {killed}"));
        }
        std::fs::remove_file(&self.pid_file).map_err(|error| error.to_string())
    }
}

impl Drop for LeftRunning {
    fn drop(&mut self) {
        let stopped = self.stop();
        assert!(
            std::thread::panicking() || stopped.is_ok(),
            "{}",
            stopped.err().unwrap_or_default()
        );
    }
}

#[test]
fn a_program_that_fails_still_gives_what_it_printed() {
    let printed = SystemHost.run(
        Path::new(SHELL),
        &["-c", "printf 'one\\r\\ntwo\\n'; exit 3"],
        LONG,
    );

    assert_eq!(printed, Ok(b"one\r\ntwo\n".to_vec()));
}

#[test]
fn a_program_past_the_limit_is_stopped() {
    let printed = SystemHost.run(Path::new(SHELL), &["-c", "exec sleep 30"], SOON);

    assert_eq!(printed, Err(RunFailure::TimedOut));
}

#[test]
fn a_program_that_closes_its_output_and_keeps_running_is_stopped() {
    let started = started();
    let printed = SystemHost.run(
        Path::new(SHELL),
        &["-c", "printf early; exec 1>&- 2>&-; exec sleep 30"],
        SOON,
    );

    assert_eq!(printed, Err(RunFailure::TimedOut));
    assert!(started.elapsed() < PROMPT);
}

#[test]
fn a_program_whose_child_keeps_its_output_open_is_stopped() {
    let child = LeftRunning::recording_to(
        Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("system-host-child-{}", std::process::id())),
    );
    let started = started();
    let printed = SystemHost.run(
        Path::new(SHELL),
        &[
            "-c",
            "/bin/sh -c 'echo $$ > \"$0\"; exec sleep 10' \"$0\" & printf early",
            child.pid_file.to_str().unwrap(),
        ],
        AFTER_FORK,
    );

    assert_eq!(printed, Err(RunFailure::TimedOut));
    assert!(started.elapsed() < PROMPT);
}

#[test]
fn a_program_that_is_not_there_cannot_start() {
    let printed = SystemHost.run(Path::new("/nowhere/betake-no-such-program"), &[], LONG);

    assert_eq!(printed, Err(RunFailure::Unstartable));
}

#[test]
fn the_search_path_finds_only_programs() {
    assert!(
        SystemHost
            .find("sh")
            .is_some_and(|found| found.is_absolute())
    );
    assert_eq!(SystemHost.find("betake-no-such-program"), None);
}

#[test]
fn a_missing_link_and_a_plain_file_are_told_apart() {
    let plain = std::env::current_exe().unwrap();
    assert_eq!(
        SystemHost.local_time_link(Path::new("/nowhere/localtime")),
        Err(LinkFailure::Missing)
    );
    assert_eq!(
        SystemHost.local_time_link(&plain),
        Err(LinkFailure::Unreadable)
    );
    assert_eq!(SystemHost.connectors(Path::new("/nowhere/drm")), []);
}

#[test]
fn the_locale_names_the_encoding_python_reads() {
    if let Some(expected) = std::env::var_os(EXPECTED_ENCODING) {
        assert_eq!(
            format!("{:?}", SystemHost.text_encoding()),
            expected.to_string_lossy()
        );
        return;
    }
    let test = std::env::current_exe().unwrap();
    for (locale, encoding) in LOCALES {
        let mut run = Command::new(&test);
        for name in LOCALE_TEXT {
            run.env_remove(name);
        }
        let ran = run
            .args([LOCALE_TEST, "--exact"])
            .env("LC_ALL", locale)
            .env(EXPECTED_ENCODING, format!("{encoding:?}"))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{locale}");
        assert!(
            String::from_utf8_lossy(&ran.stdout).contains(ONE_PASSED),
            "{locale}"
        );
    }
}
