use std::path::Path;
use std::time::{Duration, Instant};

use betake_machine::{Host, LinkFailure, RunFailure, SystemHost};

const SHELL: &str = "/bin/sh";
const SOON: Duration = Duration::from_millis(200);
const LONG: Duration = Duration::from_secs(20);
const PROMPT: Duration = Duration::from_secs(5);

#[expect(
    clippy::disallowed_methods,
    reason = "the test times the run it judges"
)]
fn started() -> Instant {
    Instant::now()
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
    let started = started();
    let printed = SystemHost.run(Path::new(SHELL), &["-c", "sleep 10 & printf early"], SOON);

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
    assert_eq!(
        SystemHost.local_time_link(Path::new("/nowhere/localtime")),
        Err(LinkFailure::Missing)
    );
    assert_eq!(
        SystemHost.local_time_link(Path::new(SHELL)),
        Err(LinkFailure::Unreadable)
    );
    assert_eq!(SystemHost.connectors(Path::new("/nowhere/drm")), []);
}
