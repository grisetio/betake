#![cfg(test)]

use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_boundary::broker::cases::{Case as BrokerCase, Step};
use betake_boundary::broker::run::{self as broker_run, Launch, Places as BrokerPlaces};
use betake_boundary::cli::cases::{self, CASE_FILE, Stream};
use betake_boundary::cli::record::{Recorded, record_all, record_outcome};
use betake_boundary::cli::run::{self as cli_run, Outcome, Places};
use betake_boundary::cli::{self, skill_hash};
use betake_boundary::clock::Day;
use betake_boundary::json::{self, Value};
use betake_boundary::process::Status;
use betake_boundary::scratch::Scratch;
use betake_boundary::{BinaryMissing, CaseError, Repository, binary};

const BOUNDARY: &str = env!("CARGO_BIN_EXE_betake-boundary");
const HELLO: &str = r#"{"type":"hello"}"#;

fn repository() -> Repository {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    Repository::at(&root)
}

fn scratch() -> Scratch {
    Scratch::new("betake-boundary-test-").unwrap()
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn program(directory: &Path, name: &str, script: &str) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn stand_in(directory: &Path, name: &str, arguments: &[&str]) -> PathBuf {
    let shown: Vec<String> = arguments.iter().map(|argument| quoted(argument)).collect();
    program(
        directory,
        name,
        &format!("exec {} stand-in {}\n", quoted(BOUNDARY), shown.join(" ")),
    )
}

fn case_root(scratch: &Scratch, kind: &str, name: &str, case: &str) -> (Repository, PathBuf) {
    let root = scratch.path().join("repository");
    let directory = root.join("boundary").join(kind).join("cases").join(name);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(CASE_FILE), case).unwrap();
    (Repository::at(&root), directory)
}

fn cli_missing() -> BinaryMissing {
    BinaryMissing {
        variable: cli_run::BINARY_VARIABLE,
        step: "boundary",
        binary: "betake",
    }
}

#[test]
fn the_binary_sees_only_the_case_environment() {
    let places = Places::under(Path::new("/nonexistent/scratch"));
    let built = cli_run::environment(
        &cases::load(&repository(), "session-named").unwrap(),
        &places,
    );
    let mut built: Vec<(String, String)> = built
        .into_iter()
        .map(|(name, value)| (name, value.lossy()))
        .collect();
    built.sort();
    assert_eq!(
        built,
        [
            ("BETAKE_SESSION".to_owned(), "agent-7".to_owned()),
            (
                cli_run::SOCKET_VARIABLE.to_owned(),
                "/nonexistent/scratch/broker.sock".to_owned()
            ),
            ("HOME".to_owned(), "/nonexistent/scratch/home".to_owned()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ]
    );
}

#[test]
fn a_relative_binary_is_taken_from_where_the_runner_started() {
    assert_eq!(
        binary(Some(PathBuf::from("target/debug/betake")), cli_missing()).unwrap(),
        std::env::current_dir().unwrap().join("target/debug/betake")
    );
}

#[test]
fn a_binary_that_sends_the_placeholders_themselves_fails() {
    let repository = repository();
    let case = cases::load(&repository, "success-json").unwrap();
    let directory = scratch();
    let replaying = stand_in(
        directory.path(),
        "betake",
        &[
            "cli",
            &case.directory.join(CASE_FILE).to_string_lossy(),
            &case.directory.join("stdout").to_string_lossy(),
        ],
    );
    let outcome = cli_run::run(&case, &replaying, "0123456789abcdef").unwrap();
    let found = cli_run::differences(&case, &outcome).join("\n");
    assert!(
        found.contains("'<request-id>' is not a canonical UUIDv4"),
        "{found}"
    );
    assert!(
        found.contains("frames sent to the broker differs"),
        "{found}"
    );
    assert!(found.contains("stdout differs"), "{found}");
}

const SCRIPTED: &str = r#"{
  "args": ["get", "title"],
  "connections": [
    [
      {"receive": {"type": "hello", "n": 1}, "send": [{"type": "welcome"}]},
      {"receive": {"type": "request", "operation": "get.title"}, "send": [{"type": "result", "title": "é"}]}
    ]
  ],
  "exit": 0
}
"#;

fn scripted_cli(changes: impl FnOnce(&Path)) -> Vec<String> {
    let directory = scratch();
    let (repository, case_directory) = case_root(&directory, "cli", "scripted", SCRIPTED);
    std::fs::write(case_directory.join("stdout"), "Example\n").unwrap();
    let replayed = directory.path().join("replayed.json");
    std::fs::copy(case_directory.join(CASE_FILE), &replayed).unwrap();
    let printed = directory.path().join("printed");
    std::fs::copy(case_directory.join("stdout"), &printed).unwrap();
    changes(&case_directory);
    let replaying = stand_in(
        directory.path(),
        "betake",
        &[
            "cli",
            &replayed.to_string_lossy(),
            &printed.to_string_lossy(),
        ],
    );
    let case = cases::load(&repository, "scripted").unwrap();
    cli_run::differences(
        &case,
        &cli_run::run(&case, &replaying, "0123456789abcdef").unwrap(),
    )
}

fn rewrite(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{from}");
    std::fs::write(path, text.replacen(from, to, 1)).unwrap();
}

#[test]
fn the_cli_runner_passes_a_binary_that_matches_and_fails_each_altered_expectation() {
    assert_eq!(scripted_cli(|_| {}), Vec::<String>::new());
    let stdout = scripted_cli(|case| std::fs::write(case.join("stdout"), "Examplf\n").unwrap());
    assert_eq!(
        stdout,
        ["stdout differs (- expected, + actual):\n@@ -1 +1 @@\n-Examplf\\n\n+Example\\n"]
    );
    let frame = scripted_cli(|case| rewrite(&case.join(CASE_FILE), r#""n": 1"#, r#""n": 2"#));
    assert_eq!(
        frame,
        [
            "frames sent to the broker differs (- expected, + actual):\n@@ -1,2 +1,2 @@\n-connection 1: {\"type\":\"hello\",\"n\":2}\n+connection 1: {\"type\":\"hello\",\"n\":1}\n connection 1: {\"type\":\"request\",\"operation\":\"get.title\"}"
        ]
    );
    let exit = scripted_cli(|case| rewrite(&case.join(CASE_FILE), r#""exit": 0"#, r#""exit": 4"#));
    assert_eq!(exit, ["exit: expected 4, got 0"]);
    let stderr = scripted_cli(|case| std::fs::write(case.join("stderr"), "warning\n").unwrap());
    assert_eq!(
        stderr,
        ["stderr differs (- expected, + actual):\n@@ -1 +0,0 @@\n-warning\\n"]
    );
}

#[test]
fn a_case_waits_for_the_day_it_runs_from() {
    let case = cases::load(&repository(), "name-live-web-after-cutoff").unwrap();
    assert_eq!(
        case.waits_until(Day::new(2026, 11, 24).unwrap()),
        Day::new(2026, 11, 25)
    );
    assert_eq!(case.waits_until(Day::new(2026, 11, 25).unwrap()), None);
    assert_eq!(
        case.env_value("TZ").and_then(|zone| zone.as_str()),
        Some("UTC")
    );
}

#[test]
fn a_case_that_pins_a_bug_names_its_issue_when_it_fails() {
    let mut case = cases::load(&repository(), "success-json").unwrap();
    case.issue = Some(720);
    let outcome = Outcome {
        exit: Status::Code(3),
        stdout: Vec::new(),
        stderr: Vec::new(),
        connections: Vec::new(),
        values: Vec::new(),
    };
    let failure = cli_run::failure(&case, &outcome, Path::new("betake")).unwrap_or_default();
    assert!(
        failure.starts_with("case success-json (it pins the Python bug in #720) fails on betake:"),
        "{failure}"
    );
}

#[test]
fn every_case_file_is_in_canonical_form() {
    let repository = repository();
    for (directory, kind) in [
        (repository.cli_cases(), "cli"),
        (repository.broker_cases(), "broker"),
    ] {
        let drifted: Vec<String> = cases::case_names(&directory)
            .into_iter()
            .filter(|name| {
                let text = std::fs::read_to_string(directory.join(name).join(CASE_FILE)).unwrap();
                text != cases::canonical(&json::parse(&text).unwrap())
            })
            .collect();
        assert!(
            drifted.is_empty(),
            "rewrite them in canonical form with betake-boundary {kind}-record: {drifted:?}"
        );
    }
}

#[test]
fn the_skill_embeds_the_help_index() {
    let repository = repository();
    let index = std::fs::read_to_string(repository.cli_cases().join(cli::HELP_CASE).join("stdout"))
        .unwrap();
    let skill = std::fs::read_to_string(repository.cli_skill()).unwrap();
    assert!(skill.contains(&format!("```text\n{index}```\n")));
}

#[test]
fn a_symlinked_executable_finds_a_sibling_program_beside_its_target() {
    let case = cases::load(&repository(), "name-live-web-after-cutoff").unwrap();
    let directory = scratch();
    let root = directory.path();
    let (real, link, places_root) = (root.join("real"), root.join("link"), root.join("places"));
    for made in [&real, &link, &places_root] {
        std::fs::create_dir(made).unwrap();
    }
    let target = program(&real, "betake", "exit 0\n");
    let linked = link.join("betake");
    std::os::unix::fs::symlink(&target, &linked).unwrap();
    let places = Places {
        root: places_root.clone(),
        home: places_root.join("home"),
        files: places_root.join("work"),
        socket: places_root.join("broker.sock"),
    };
    let fallback = cli_run::command(&case, &linked, &places).unwrap();
    assert_eq!(
        fallback[0],
        places_root.join("bin/live-web").into_os_string()
    );
    assert_eq!(
        Path::new(&fallback[0]).canonicalize().unwrap(),
        target.canonicalize().unwrap()
    );
    let resolved_sibling = program(&real, "live-web", "exit 0\n");
    assert_eq!(
        cli_run::command(&case, &linked, &places).unwrap()[0],
        resolved_sibling.canonicalize().unwrap().into_os_string()
    );
    let direct_sibling = program(&link, "live-web", "exit 0\n");
    assert_eq!(
        cli_run::command(&case, &linked, &places).unwrap()[0],
        direct_sibling.into_os_string()
    );
}

#[test]
fn a_binary_run_alone_has_no_program_of_its_install_beside_it() {
    let directory = scratch();
    let (repository, _) = case_root(
        &directory,
        "cli",
        "alone",
        r#"{"args": [], "alone": true, "exit": 0}"#,
    );
    let install = directory.path().join("install");
    std::fs::create_dir(&install).unwrap();
    program(&install, "betake-broker", "exit 0\n");
    let executable = program(&install, "betake", "cd \"${0%/*}\" && echo *\n");
    let case = cases::load(&repository, "alone").unwrap();

    let outcome = cli_run::run(&case, &executable, "0123456789abcdef").unwrap();

    assert_eq!("betake\n", String::from_utf8(outcome.stdout).unwrap());
}

const TWO_REQUESTS: &str = r#"{
  "args": ["doctor"],
  "connections": [
    [{"receive": {"type": "request", "request_id": "<request-id>"}, "send": []}],
    [{"receive": {"type": "request", "request_id": "<request-id>"}, "send": []}]
  ],
  "exit": 0
}
"#;

#[test]
fn the_request_id_of_each_connection_is_the_one_sent_on_it() {
    let first = "550e8400-e29b-41d4-a716-446655440000";
    let second = "650e8400-e29b-41d4-a716-446655440000";
    let request = |id: &str| vec![format!(r#"{{"type":"request","request_id":"{id}"}}"#)];
    let outcome = |second: &str| Outcome {
        exit: Status::Code(0),
        stdout: Vec::new(),
        stderr: Vec::new(),
        connections: vec![request(first), request(second)],
        values: vec![("<request-id>", first.to_owned())],
    };
    let directory = scratch();
    let (repository, case_directory) = case_root(&directory, "cli", "two", TWO_REQUESTS);
    let case = cases::load(&repository, "two").unwrap();

    assert_eq!(
        cli_run::differences(&case, &outcome(second)),
        Vec::<String>::new()
    );
    let refused = cli_run::differences(&case, &outcome("again")).join("\n");
    assert!(
        refused.contains("request id: 'again' is not a canonical UUIDv4"),
        "{refused}"
    );
    assert!(refused.contains("+connection 2:"), "{refused}");

    record_outcome(&repository, &case, &outcome(second)).unwrap();
    let recorded =
        json::parse(&std::fs::read_to_string(case_directory.join(CASE_FILE)).unwrap()).unwrap();
    assert!(recorded.equals(&json::parse(TWO_REQUESTS).unwrap()));
}

#[test]
fn the_summary_counts_only_the_cases_it_recorded() {
    let names: Vec<String> = [
        "success-json",
        "help",
        "name-live-web-after-cutoff",
        "success-security-status",
    ]
    .map(str::to_owned)
    .to_vec();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = record_all(
        &names,
        Path::new("betake"),
        |name| match name {
            "success-json" => Ok(Recorded::Changed(vec!["stdout"])),
            "help" => Ok(Recorded::Changed(Vec::new())),
            "name-live-web-after-cutoff" => Ok(Recorded::Waiting(Day::new(2026, 11, 25).unwrap())),
            _ => Err(CaseError::Recording("unreadable".to_owned())),
        },
        &mut out,
        &mut err,
    );
    assert_eq!(status, 1);
    assert_eq!(
        String::from_utf8(out).unwrap().lines().last(),
        Some(
            "recorded 2 cases from betake; 1 changed; 1 not yet due; 1 failed; review with git diff"
        )
    );
    assert_eq!(String::from_utf8(err).unwrap(), "unreadable\n");
}

#[test]
fn a_case_error_while_recording_frames_leaves_streams_unchanged() {
    let directory = scratch();
    let case_text =
        cases::canonical(&json::parse(r#"{"args": ["get", "title"], "exit": 0}"#).unwrap());
    let (repository, case_directory) = case_root(&directory, "cli", "broken", &case_text);
    std::fs::write(case_directory.join("stdout"), "original stdout\n").unwrap();
    std::fs::write(case_directory.join("stderr"), "original stderr\n").unwrap();
    let case = cases::load(&repository, "broken").unwrap();
    let outcome = Outcome {
        exit: Status::Code(1),
        stdout: b"new stdout\n".to_vec(),
        stderr: b"new stderr\n".to_vec(),
        connections: vec![vec!["not json".to_owned()]],
        values: Vec::new(),
    };
    let error = record_outcome(&repository, &case, &outcome).unwrap_err();
    assert_eq!(
        error.to_string(),
        "broken: frame 1 on connection 1 cannot be recorded: not json"
    );
    assert_eq!(
        std::fs::read(case_directory.join("stdout")).unwrap(),
        b"original stdout\n"
    );
    assert_eq!(
        std::fs::read(case_directory.join("stderr")).unwrap(),
        b"original stderr\n"
    );
    assert_eq!(
        std::fs::read_to_string(case_directory.join(CASE_FILE)).unwrap(),
        case_text
    );
}

#[test]
fn the_recorder_writes_what_the_binary_did() {
    let directory = scratch();
    let (repository, case_directory) = case_root(&directory, "cli", "scripted", SCRIPTED);
    let mut case = cases::load(&repository, "scripted").unwrap();
    case.directory.clone_from(&case_directory);
    let outcome = Outcome {
        exit: Status::Code(0),
        stdout: b"at /sock\n".to_vec(),
        stderr: Vec::new(),
        connections: vec![vec![r#"{"type":"hello","n":3}"#.to_owned()]],
        values: vec![(cli_run::SOCKET, "/sock".to_owned())],
    };
    assert_eq!(
        record_outcome(&repository, &case, &outcome).unwrap(),
        ["stdout", CASE_FILE]
    );
    assert_eq!(
        std::fs::read(case_directory.join("stdout")).unwrap(),
        b"at <socket>\n"
    );
    let rewritten =
        json::parse(&std::fs::read_to_string(case_directory.join(CASE_FILE)).unwrap()).unwrap();
    let steps = rewritten
        .get("connections")
        .and_then(Value::items)
        .and_then(|all| all.first())
        .unwrap();
    assert_eq!(
        steps.compact(),
        r#"[{"receive":{"type":"hello","n":3},"send":[{"type":"welcome"}]},{"receive":{"type":"request","operation":"get.title"},"send":[{"type":"result","title":"\u00e9"}]}]"#
    );
    assert_eq!(
        record_outcome(&repository, &case, &outcome).unwrap(),
        Vec::<&str>::new()
    );
}

#[test]
fn the_hello_of_a_binary_carries_the_hash_of_its_skill() {
    let skill = repository().cli_skill();
    let expected = cli_run::skill_hash(&skill).unwrap();
    let directory = scratch();
    let greeting = stand_in(directory.path(), "betake", &["hello", &expected]);
    assert_eq!(skill_hash::mismatch(&greeting, &skill).unwrap(), None);
    let other = directory.path().join("SKILL.md");
    let mut changed = std::fs::read(&skill).unwrap();
    changed.push(b'\n');
    std::fs::write(&other, changed).unwrap();
    assert_eq!(
        skill_hash::mismatch(&greeting, &other).unwrap(),
        Some(format!(
            "package: {} sends skill_hash {expected} in its hello, and {} hashes to {}; build both from the one render_skill in crates/betake-cli",
            greeting.display(),
            other.display(),
            cli_run::skill_hash(&other).unwrap()
        ))
    );
    let silent = program(directory.path(), "silent", "exit 0\n");
    assert_eq!(
        skill_hash::mismatch(&silent, &skill).unwrap(),
        Some(format!(
            "package: {} sent no hello with a skill_hash to the broker that BETAKE_SOCKET_PATH named",
            silent.display()
        ))
    );
}

#[test]
fn a_non_hello_first_frame_carries_no_skill_hash() {
    use betake_boundary::cli::broker::Received;
    for frame in [
        r#"{"type":"other","skill_hash":"abc"}"#,
        r#"{"skill_hash":"abc"}"#,
    ] {
        assert_eq!(
            skill_hash::hello_hash(&[vec![Received::Payload(frame.as_bytes().to_vec())]]),
            None
        );
    }
    assert_eq!(
        skill_hash::hello_hash(&[vec![Received::Payload(
            br#"{"type":"hello","skill_hash":"abc"}"#.to_vec()
        )]]),
        Some("abc".to_owned())
    );
}

#[test]
fn the_cli_command_names_the_cases_to_rerun() {
    let missing = std::process::Command::new(BOUNDARY)
        .args(["cli", "--binary", "/nonexistent/betake", "no-such-case"])
        .current_dir(repository().root())
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .starts_with("betake-boundary: no such cases: no-such-case\n")
    );
    let failing = std::process::Command::new(BOUNDARY)
        .args(["cli", "--binary", "/nonexistent/betake", "help"])
        .current_dir(repository().root())
        .output()
        .unwrap();
    assert_eq!(failing.status.code(), Some(1));
    let printed = String::from_utf8_lossy(&failing.stdout);
    assert!(
        printed.ends_with("1 of 1 CLI cases fail on /nonexistent/betake; rerun them with betake-boundary cli --binary /nonexistent/betake help\n"),
        "{printed}"
    );
}

fn stand_in_launch(broker: &Path) -> Launch<'_> {
    Launch {
        executable: broker,
        fake_adapter: None,
        ready: broker_run::READY,
    }
}

fn stand_in_broker(
    directory: &Path,
    pause: f64,
    exit_status: Option<u8>,
    linger: f64,
    greeting: &str,
) -> PathBuf {
    let status = exit_status.map_or_else(|| "none".to_owned(), |status| status.to_string());
    program(
        directory,
        "betake-broker",
        &format!(
            "trap 'kill \"$child\" 2>/dev/null; exit 0' TERM\n{} stand-in broker {pause} {status} {linger} {} &\nchild=$!\nwait \"$child\"\n",
            quoted(BOUNDARY),
            quoted(greeting)
        ),
    )
}

fn hello() -> Value {
    json::parse(HELLO).unwrap()
}

fn started_tree() -> Vec<(String, String)> {
    [
        ("home", "directory 0700"),
        ("run", "directory 0700"),
        ("run/broker.sock", "socket 0600"),
    ]
    .map(|(path, entry)| (path.to_owned(), entry.to_owned()))
    .to_vec()
}

fn talk() -> Vec<Step> {
    vec![
        Step::Send {
            connection: "a".to_owned(),
            frame: hello(),
            line: false,
            socket: None,
        },
        Step::Receive {
            connection: "a".to_owned(),
            frame: Some(hello()),
            line: false,
        },
        Step::Closed {
            connection: "a".to_owned(),
        },
    ]
}

fn stand_in_differences(
    steps: Vec<Step>,
    pause: f64,
    exit_status: Option<u8>,
    linger: f64,
    greeting: &str,
    ready: Duration,
) -> Vec<String> {
    let directory = scratch();
    let broker = stand_in_broker(directory.path(), pause, exit_status, linger, greeting);
    let case = BrokerCase::stand_in("stand-in", steps);
    let launch = Launch {
        ready,
        ..stand_in_launch(&broker)
    };
    broker_run::differences(&case, &broker_run::run(&case, &launch).unwrap())
}

#[test]
fn the_stand_in_passes_when_it_does_what_the_steps_expect() {
    assert_eq!(
        stand_in_differences(talk(), 0.0, None, 0.0, "", broker_run::READY),
        Vec::<String>::new()
    );
}

#[test]
fn the_broker_runner_fails_each_altered_expectation() {
    let mut altered = talk();
    altered[1] = Step::Receive {
        connection: "a".to_owned(),
        frame: Some(json::parse(r#"{"type":"welcome"}"#).unwrap()),
        line: false,
    };
    altered.push(Step::Files {
        tree: Some(
            [
                ("home", "directory 0700"),
                ("run", "directory 0755"),
                ("run/broker.sock", "socket 0600"),
            ]
            .map(|(path, entry)| (path.to_owned(), entry.to_owned()))
            .to_vec(),
        ),
    });
    assert_eq!(
        stand_in_differences(altered, 0.0, None, 0.0, "", broker_run::READY),
        [
            "steps[1] receive differs (- expected, + actual):\n@@ -1,3 +1,3 @@\n {\n- \"type\": \"welcome\"\n+ \"type\": \"hello\"\n }",
            "steps[3] files differs (- expected, + actual):\n@@ -2,3 +2,3 @@\n  \"home\": \"directory 0700\",\n- \"run\": \"directory 0755\",\n+ \"run\": \"directory 0700\",\n  \"run/broker.sock\": \"socket 0600\"",
        ]
    );
    let mut unclosed = talk();
    unclosed.pop();
    assert_eq!(
        stand_in_differences(unclosed, 0.0, None, 0.0, "", broker_run::READY),
        ["connection a was left open; end it with a closed or hang_up step"]
    );
}

#[test]
fn a_broker_that_exits_on_its_own_after_the_last_step_fails() {
    let mut steps = talk();
    steps.push(Step::Files {
        tree: Some(started_tree()),
    });
    assert_eq!(
        stand_in_differences(steps, 0.0, Some(3), 0.0, "", broker_run::READY),
        ["the broker exited with 3 before the runner stopped it, and no exit step expects it"]
    );
}

#[test]
fn a_broker_that_exits_0_on_its_own_fails() {
    assert_eq!(
        stand_in_differences(talk(), 0.0, Some(0), 0.0, "", broker_run::READY),
        ["the broker exited with 0 before the runner stopped it, and no exit step expects it"]
    );
}

#[test]
fn files_are_compared_once_the_broker_answers_not_once_it_listens() {
    assert_eq!(
        stand_in_differences(
            vec![Step::Files {
                tree: Some(started_tree())
            }],
            2.0,
            None,
            0.0,
            "",
            broker_run::READY
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_broker_that_closes_an_ended_connection_late_becomes_ready() {
    assert_eq!(
        stand_in_differences(
            vec![Step::Files {
                tree: Some(started_tree())
            }],
            0.0,
            None,
            1.2,
            "",
            Duration::from_secs(6)
        ),
        Vec::<String>::new()
    );
}

#[test]
fn a_broker_that_answers_an_ended_connection_fails() {
    assert_eq!(
        stand_in_differences(
            vec![Step::Files {
                tree: Some(started_tree())
            }],
            0.0,
            None,
            3600.0,
            "x",
            broker_run::READY
        ),
        ["the broker answered a connection that sent no hello instead of closing it"]
    );
}

#[test]
fn a_broker_that_replaces_the_live_socket_fails_whatever_mode_it_sets() {
    let case = betake_boundary::broker::cases::load(&repository(), "live-socket-kept").unwrap();
    let replaced = |mode: &str| {
        let directory = scratch();
        let broker = stand_in(directory.path(), "betake-broker", &["socket", mode]);
        broker_run::differences(
            &case,
            &broker_run::run(&case, &stand_in_launch(&broker)).unwrap(),
        )
    };
    assert_eq!(replaced("keep"), Vec::<String>::new());
    let found = replaced("replace");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("\n+ \"run/broker.sock\": \"socket 0600\"\n"),
        "{}",
        found[0]
    );
}

#[test]
fn the_output_step_compares_what_the_broker_printed() {
    let refused = |printed: &str| {
        let directory = scratch();
        let broker = program(
            directory.path(),
            "betake-broker",
            "printf '%s\\n' \"$*\" >&2\nexit 1\n",
        );
        let mut case = BrokerCase::stand_in(
            "refuser",
            vec![
                Step::Exit {
                    status: Some(Status::Code(1)),
                },
                Step::Output {
                    text: Some(printed.to_owned()),
                },
            ],
        );
        case.arguments = vec!["--help".to_owned()];
        broker_run::differences(
            &case,
            &broker_run::run(&case, &stand_in_launch(&broker)).unwrap(),
        )
    };
    assert_eq!(refused("--help\n"), Vec::<String>::new());
    assert_eq!(refused("\n").len(), 1);
}

#[test]
fn the_broker_sees_only_the_case_places() {
    let places = BrokerPlaces {
        root: PathBuf::from("/nonexistent/scratch"),
    };
    let mut built = broker_run::environment(&places, None, false, &[]);
    built.sort();
    assert_eq!(
        built,
        [
            ("BETAKE_DATA_DIR", "/nonexistent/scratch/data"),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                "/nonexistent/scratch/browser"
            ),
            ("BETAKE_RUNTIME_DIR", "/nonexistent/scratch/runtime"),
            ("BETAKE_SOCKET_PATH", "/nonexistent/scratch/run/broker.sock"),
            ("HOME", "/nonexistent/scratch/home"),
            ("PATH", "/usr/bin:/bin"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
}

#[test]
fn a_case_sets_and_unsets_betake_variables() {
    let places = BrokerPlaces {
        root: PathBuf::from("/nonexistent/scratch"),
    };
    let built = broker_run::environment(
        &places,
        Some(Path::new("/bin/fake-adapter")),
        true,
        &[
            ("BETAKE_SOCKET_PATH".to_owned(), None),
            (
                "BETAKE_BROKER_ENGINE".to_owned(),
                Some("<root>/engine".to_owned()),
            ),
        ],
    );
    let value = |name: &str| {
        built
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("BETAKE_SOCKET_PATH"), None);
    assert_eq!(
        value("BETAKE_BROKER_ENGINE"),
        Some("/nonexistent/scratch/engine")
    );
    assert_eq!(
        value(broker_run::ADAPTER_VARIABLE),
        Some(r#"["/bin/fake-adapter", "--launch-dir", "/nonexistent/scratch/adapter"]"#)
    );
    assert_eq!(
        value("BETAKE_VAULT_SOCKET"),
        Some("/nonexistent/scratch/vault/browser.sock")
    );
}

#[test]
fn syncs_are_left_out_ids_renumbered_and_repeats_counted() {
    let request = |id: u32, operation: &str| {
        format!(
            r#"{{"type": "request", "request_id": {id}, "operation": "{operation}", "deadline_ms": null, "arguments": {{}}}}"#
        )
    };
    let received = [
        r#"{"type": "hello", "protocol": {"name": "betake-adapter"}}"#.to_owned(),
        request(1, "start"),
        request(2, "sync"),
        request(3, "check_health"),
        request(4, "sync"),
        request(5, "check_health"),
        request(6, "capture"),
        r#"{"type": "cancel", "request_id": 6}"#.to_owned(),
        r#"{"type": "cancel", "request_id": 4}"#.to_owned(),
    ];
    let directory = scratch();
    std::fs::write(directory.path().join("asked-2.jsonl"), "").unwrap();
    let mut first = std::fs::File::create(directory.path().join("asked-1.jsonl")).unwrap();
    for message in &received {
        writeln!(first, r#"{{"received": {message}, "attachments_hex": []}}"#).unwrap();
    }
    let launches = broker_run::asked(directory.path()).unwrap();
    let expected = format!(
        "[[{}, {}, {}, {}, {}, {}], []]",
        received[0],
        request(1, "start"),
        request(2, "check_health").replace("{}}", "{}, \"times\": 2}"),
        request(4, "capture"),
        r#"{"type": "cancel", "request_id": 4}"#,
        r#"{"type": "cancel", "request_id": 0}"#,
    );
    assert_eq!(
        launches.compact(),
        json::parse(&expected).unwrap().compact()
    );
}

#[test]
fn stand_ins_need_no_stream_they_do_not_use() {
    let case = cases::load(&repository(), "success-json").unwrap();
    assert_eq!(case.mode(Stream::Stdout), cases::StreamMode::Pipe);
}
