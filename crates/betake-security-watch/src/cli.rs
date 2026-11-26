use std::ffi::OsString;
use std::path::PathBuf;

use crate::crash::Crash;
use crate::fetch::Fetch;
use crate::pydate::Instant;
use crate::version::{RELEASE_LINE_ENV, ReleaseLine, UnknownReleaseLine};
use crate::watch::{RunError, release_summary, run_watch};

const DATA_DIR_ENV: &str = "BETAKE_DATA_DIR";

pub struct Outcome {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
    pub crash: Option<Crash>,
}

fn outcome(code: u8, stdout: String, stderr: String) -> Outcome {
    Outcome {
        code,
        stdout,
        stderr,
        crash: None,
    }
}

pub fn run(
    arguments: &[OsString],
    variable: &dyn Fn(&str) -> Option<OsString>,
    fetch: &mut dyn Fetch,
    now: impl FnOnce() -> Instant,
) -> Outcome {
    if !arguments.is_empty() {
        return outcome(
            2,
            String::new(),
            "usage: betake-security-watch\n".to_owned(),
        );
    }
    let Some(data_dir) = variable(DATA_DIR_ENV).filter(|value| !value.is_empty()) else {
        return outcome(
            2,
            String::new(),
            format!("betake-security-watch: {DATA_DIR_ENV} is not configured\n"),
        );
    };
    let line_value = variable(RELEASE_LINE_ENV);
    let line = match line_value.as_ref().map(|value| value.to_str()) {
        Some(None) => Err(UnknownReleaseLine),
        Some(Some(text)) => ReleaseLine::from_environment(Some(text)),
        None => ReleaseLine::from_environment(None),
    };
    let line = match line {
        Ok(line) => line,
        Err(error) => {
            return outcome(
                2,
                String::new(),
                format!("betake-security-watch: {error}\n"),
            );
        }
    };
    let state = match run_watch(&PathBuf::from(data_dir), line, fetch, now) {
        Ok(state) => state,
        Err(RunError::Write(error)) => {
            return outcome(
                1,
                String::new(),
                format!("betake-security-watch: cannot write the watch state: {error}\n"),
            );
        }
        Err(RunError::Crash(crash)) => {
            return Outcome {
                crash: Some(crash),
                ..outcome(
                    1,
                    String::new(),
                    format!(
                        "betake-security-watch: stopped with {crash}, where the Python watch raises it\n"
                    ),
                )
            };
        }
    };
    let failures: Vec<&str> = [
        ("product details", state.releases_failed_at.is_some()),
        ("security advisories", state.advisories_failed_at.is_some()),
    ]
    .into_iter()
    .filter_map(|(source, failed)| failed.then_some(source))
    .collect();
    let stdout = format!("{}\n", release_summary(&state));
    if failures.is_empty() {
        return outcome(0, stdout, String::new());
    }
    outcome(
        1,
        stdout,
        format!(
            "betake-security-watch: {} unavailable\n",
            failures.join(" and ")
        ),
    )
}
