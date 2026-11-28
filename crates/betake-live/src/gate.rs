use std::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::adapter::ADAPTER_BIN_ENV;
use crate::broker::CLI_ENV;
use crate::clock::{self, round3};
use crate::engine::{
    ADAPTER_COMMAND_ENV, APP_COPY_HOME_ENV, BROKER_BIN_ENV, BROWSER_OUTPUT_ENV, ENGINE_ENV, Environ,
};
use crate::process_table::{kill_browsers_launched_under, release_tree_acls};
use crate::registry::{Engine, LiveSuiteSpec, Platform};
use crate::report::{EngineResult, GateOutcome, IssueState, QuarantineCheck};
use crate::run::{exit_code, run_captured};
use crate::tempdir::TempDir;

pub const LIVE_PATTERN: &str = "test_live_*.py";
pub const LIVE_WORKERS_ENV: &str = "BETAKE_LIVE_WORKERS";
pub const ISSUE_REPOSITORY: &str = "grisetio/betake";
pub const GH_TIMEOUT: Duration = Duration::from_secs(30);
pub const SHORT_TMPDIR_THRESHOLD: usize = 40;
pub const BETAKE_PREFIX: &str = "BETAKE_";
pub const UBLOCK_PATH_ENV: &str = "BETAKE_UBLOCK_ORIGIN_PATH";
pub const CONSENT_O_MATIC_PATH_ENV: &str = "BETAKE_CONSENT_O_MATIC_PATH";
pub const MOZILLA_APP_ENV: &str = "BETAKE_FIREFOX_MOZILLA_APP";

pub fn caller_variables() -> Vec<&'static str> {
    let mut variables: Vec<&'static str> = Engine::ALL
        .iter()
        .map(|engine| engine.browser_dir_env())
        .collect();
    variables.extend([
        UBLOCK_PATH_ENV,
        CONSENT_O_MATIC_PATH_ENV,
        MOZILLA_APP_ENV,
        BROWSER_OUTPUT_ENV,
        LIVE_WORKERS_ENV,
    ]);
    variables
}

pub const BINARY_VARIABLES: [&str; 4] = [
    CLI_ENV,
    BROKER_BIN_ENV,
    ADAPTER_BIN_ENV,
    ADAPTER_COMMAND_ENV,
];

pub fn gate_environment(environ: &Environ) -> Environ {
    let callers = caller_variables();
    environ
        .iter()
        .filter(|(name, _)| {
            !name.starts_with(BETAKE_PREFIX)
                || callers.contains(&name.as_str())
                || BINARY_VARIABLES.contains(&name.as_str())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn class_matches(pattern: &[char], name: &[char]) -> Option<(bool, usize)> {
    let mut index = 1;
    let negated = matches!(pattern.get(index), Some('!'));
    if negated {
        index += 1;
    }
    let start = index;
    let mut matched = false;
    let character = name.first()?;
    loop {
        let current = *pattern.get(index)?;
        if current == ']' && index > start {
            return Some((matched != negated, index + 1));
        }
        if matches!(pattern.get(index + 1), Some('-'))
            && pattern.get(index + 2).is_some_and(|end| *end != ']')
        {
            let end = *pattern.get(index + 2)?;
            if current <= *character && *character <= end {
                matched = true;
            }
            index += 3;
        } else {
            if current == *character {
                matched = true;
            }
            index += 1;
        }
    }
}

fn glob_chars(pattern: &[char], name: &[char]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some('*') => {
            let rest = pattern.get(1..).unwrap_or_default();
            (0..=name.len()).any(|skip| glob_chars(rest, name.get(skip..).unwrap_or_default()))
        }
        Some('?') => {
            !name.is_empty()
                && glob_chars(
                    pattern.get(1..).unwrap_or_default(),
                    name.get(1..).unwrap_or_default(),
                )
        }
        Some('[') => match class_matches(pattern, name) {
            Some((true, next)) => glob_chars(
                pattern.get(next..).unwrap_or_default(),
                name.get(1..).unwrap_or_default(),
            ),
            Some((false, _)) => false,
            None => {
                name.first() == Some(&'[')
                    && glob_chars(
                        pattern.get(1..).unwrap_or_default(),
                        name.get(1..).unwrap_or_default(),
                    )
            }
        },
        Some(literal) => {
            name.first() == Some(literal)
                && glob_chars(
                    pattern.get(1..).unwrap_or_default(),
                    name.get(1..).unwrap_or_default(),
                )
        }
    }
}

pub fn fnmatch(name: &str, pattern: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    glob_chars(&pattern, &name)
}

pub fn gate_suites(
    all: &[&'static LiveSuiteSpec],
    pattern: &str,
    classes: Option<&[String]>,
) -> Vec<&'static LiveSuiteSpec> {
    let mut suites: Vec<&'static LiveSuiteSpec> = all
        .iter()
        .copied()
        .filter(|suite| {
            fnmatch(&suite.file_name(), LIVE_PATTERN) && fnmatch(&suite.file_name(), pattern)
        })
        .filter(|suite| !suite.is_public_target())
        .filter(|suite| classes.is_none_or(|classes| classes.contains(&suite.class_id())))
        .collect();
    suites.sort_by(|left, right| {
        (left.file_name(), left.class).cmp(&(right.file_name(), right.class))
    });
    let (clipboard, regular): (Vec<_>, Vec<_>) =
        suites.into_iter().partition(|suite| suite.clipboard);
    clipboard.into_iter().chain(regular).collect()
}

pub fn discover_live_classes(
    all: &[&'static LiveSuiteSpec],
    pattern: &str,
    classes: Option<&[String]>,
) -> Vec<&'static LiveSuiteSpec> {
    let mut plans = gate_suites(all, pattern, classes);
    plans.sort_by_key(|plan| (!plan.clipboard, plan.class_id()));
    plans
}

pub fn heaviest_first(plans: &[&'static LiveSuiteSpec]) -> Vec<&'static LiveSuiteSpec> {
    let mut ordered = plans.to_vec();
    ordered.sort_by(|left, right| {
        right
            .effective_weight()
            .partial_cmp(&left.effective_weight())
            .unwrap_or(Ordering::Equal)
            .then_with(|| right.cases.len().cmp(&left.cases.len()))
            .then_with(|| left.class_id().cmp(&right.class_id()))
    });
    ordered
}

#[derive(Debug, Clone)]
pub struct Lanes {
    pub serial: Vec<&'static LiveSuiteSpec>,
    pub parallel: Vec<&'static LiveSuiteSpec>,
    pub threads: usize,
}

pub fn split_lanes(plans: &[&'static LiveSuiteSpec], workers: usize) -> Lanes {
    let workers = workers.max(1);
    let (mut serial, mut parallel): (Vec<_>, Vec<_>) = if workers == 1 {
        (plans.to_vec(), Vec::new())
    } else {
        plans.iter().copied().partition(|plan| !plan.parallel())
    };
    if parallel.len() <= 1 {
        serial.append(&mut parallel);
    }
    let parallel = heaviest_first(&parallel);
    Lanes {
        threads: workers.min(parallel.len()),
        serial,
        parallel,
    }
}

pub fn default_live_workers(platform: Platform, environ: &Environ) -> usize {
    if let Some(value) = environ
        .get(LIVE_WORKERS_ENV)
        .and_then(|configured| configured.trim().parse::<usize>().ok())
        .filter(|value| *value >= 1)
    {
        return value;
    }
    match platform {
        Platform::Darwin => 4,
        Platform::Linux => 2,
    }
}

pub fn merge_exit_codes(codes: &[i32]) -> i32 {
    if let Some(code) = codes.iter().find(|code| !matches!(code, 0 | 1)) {
        return *code;
    }
    i32::from(codes.iter().any(|code| *code != 0))
}

pub fn short_tmp_base(environ: &Environ, platform: Platform) -> Option<PathBuf> {
    let current = environ
        .get("TMPDIR")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| crate::tempdir::SYSTEM_TEMPORARY_DIR.into());
    if platform == Platform::Darwin && current.chars().count() > SHORT_TMPDIR_THRESHOLD {
        return Some(PathBuf::from(crate::tempdir::SYSTEM_TEMPORARY_DIR));
    }
    let current = PathBuf::from(current);
    current.is_dir().then_some(current)
}

pub struct WorkerSpec<'a> {
    pub program: &'a Path,
    pub engine: &'a str,
    pub pattern: &'a str,
    pub classes: Vec<String>,
    pub report: PathBuf,
    pub root: PathBuf,
    pub base_env: &'a Environ,
}

fn forward_lines(source: impl io::Read, lock: &Mutex<()>) {
    let mut reader = BufReader::new(source);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
                let mut stderr = io::stderr().lock();
                let _ = stderr.write_all(&line);
                let _ = stderr.flush();
            }
        }
    }
}

pub fn run_worker(worker: &WorkerSpec<'_>, stderr_lock: &Mutex<()>) -> (i32, Vec<GateOutcome>) {
    let temporary = worker.root.join("t");
    let home = worker.root.join("h");
    for directory in [&temporary, &home] {
        if crate::broker::private_directory(directory).is_err() {
            return (2, Vec::new());
        }
    }
    let mut command = Command::new(worker.program);
    command
        .arg("--pattern")
        .arg(worker.pattern)
        .arg("--report")
        .arg(&worker.report)
        .arg("--classes")
        .args(&worker.classes)
        .env_clear()
        .envs(worker.base_env)
        .env(ENGINE_ENV, worker.engine)
        .env("TMPDIR", &temporary)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    let mut returncode = match command.spawn() {
        Ok(mut child) => {
            if let Some(stderr) = child.stderr.take() {
                forward_lines(stderr, stderr_lock);
            }
            child.wait().ok().and_then(exit_code).unwrap_or(2)
        }
        Err(error) => {
            eprintln!(
                "live gate: {} did not start: {error}",
                worker.program.display()
            );
            2
        }
    };
    let mut outcomes = Vec::new();
    if worker.report.is_file() {
        let parsed = std::fs::read_to_string(&worker.report)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|payload| {
                EngineResult::from_report_payload(worker.engine, &payload, returncode, &[]).ok()
            });
        match parsed {
            Some(parsed) => outcomes = parsed.outcomes,
            None => {
                if matches!(returncode, 0 | 1) {
                    returncode = 2;
                }
            }
        }
    }
    (returncode, outcomes)
}

fn cleanup_tree(path: &Path) {
    if path.exists() {
        release_tree_acls(path);
        let _ = std::fs::remove_dir_all(path);
    }
}

pub struct GateRun<'a> {
    pub all: &'a [&'static LiveSuiteSpec],
    pub program: PathBuf,
    pub pattern: String,
    pub environ: Environ,
    pub platform: Platform,
    pub workers: Option<usize>,
    pub classes: Option<Vec<String>>,
}

pub fn gate_engine(gate: &GateRun<'_>, engine: &str) -> EngineResult {
    let started = clock::now();
    let requested = gate.workers.map_or_else(
        || default_live_workers(gate.platform, &gate.environ),
        |workers| workers.max(1),
    );
    let plans = discover_live_classes(gate.all, &gate.pattern, gate.classes.as_deref());
    let expected_tests: Vec<String> = plans.iter().flat_map(|plan| plan.test_ids()).collect();
    let lanes = split_lanes(&plans, requested);
    let scratch = match TempDir::new(
        "bg-",
        short_tmp_base(&gate.environ, gate.platform).as_deref(),
    ) {
        Ok(scratch) => scratch,
        Err(error) => {
            eprintln!("live gate: no scratch directory: {error}");
            return EngineResult {
                exit_code: 2,
                expected_tests,
                ..EngineResult::new(engine, Vec::new())
            };
        }
    };
    let root = scratch.resolved();
    let mut base_env = gate.environ.clone();
    base_env.insert(ENGINE_ENV.into(), engine.into());
    let mut app_copy_dir = None;
    if gate.platform == Platform::Darwin
        && base_env.get(APP_COPY_HOME_ENV).is_none_or(String::is_empty)
    {
        let directory = root.join("ac");
        if crate::broker::private_directory(&directory).is_ok() {
            base_env.insert(APP_COPY_HOME_ENV.into(), directory.display().to_string());
            app_copy_dir = Some(directory);
        }
    }
    let stderr_lock = Mutex::new(());
    let mut codes = Vec::new();
    let mut outcomes = Vec::new();
    if !lanes.serial.is_empty() {
        let (code, serial) = run_worker(
            &WorkerSpec {
                program: &gate.program,
                engine,
                pattern: &gate.pattern,
                classes: lanes.serial.iter().map(|plan| plan.class_id()).collect(),
                report: root.join("serial.json"),
                root: root.join("s"),
                base_env: &base_env,
            },
            &stderr_lock,
        );
        codes.push(code);
        outcomes.extend(serial);
    }
    if lanes.threads > 0 {
        let queue: Mutex<VecDeque<(usize, &'static LiveSuiteSpec)>> =
            Mutex::new(lanes.parallel.iter().copied().enumerate().collect());
        let finished: Mutex<Vec<(usize, i32, Vec<GateOutcome>)>> = Mutex::new(Vec::new());
        thread::scope(|scope| {
            for _ in 0..lanes.threads {
                scope.spawn(|| {
                    loop {
                        let next = queue
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .pop_front();
                        let Some((index, plan)) = next else {
                            return;
                        };
                        let (code, shard) = run_worker(
                            &WorkerSpec {
                                program: &gate.program,
                                engine,
                                pattern: &gate.pattern,
                                classes: vec![plan.class_id()],
                                report: root.join(format!("w{index}.json")),
                                root: root.join(format!("w{index}")),
                                base_env: &base_env,
                            },
                            &stderr_lock,
                        );
                        finished
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((index, code, shard));
                    }
                });
            }
        });
        let mut finished = finished
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        finished.sort_by_key(|(index, _, _)| *index);
        for (_, code, shard) in finished {
            codes.push(code);
            outcomes.extend(shard);
        }
    }
    let _ = kill_browsers_launched_under(&root);
    if let Some(directory) = app_copy_dir {
        cleanup_tree(&directory);
    }
    drop(scratch);
    EngineResult {
        engine: engine.into(),
        outcomes,
        exit_code: if codes.is_empty() {
            0
        } else {
            merge_exit_codes(&codes)
        },
        workers: lanes.threads.max(1),
        duration_seconds: round3(clock::seconds_since(started).max(0.0)),
        binary: crate::runner::reported_binary(&base_env),
        expected_tests,
    }
}

pub fn declared_quarantines(
    all: &[&'static LiveSuiteSpec],
    pattern: &str,
    classes: Option<&[String]>,
) -> BTreeMap<u32, Vec<String>> {
    let mut declared: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    for suite in gate_suites(all, pattern, classes) {
        for case in suite.ordered_cases() {
            for quarantine in case.quarantines {
                declared
                    .entry(quarantine.issue)
                    .or_default()
                    .push(suite.test_id(case));
            }
        }
    }
    declared
}

pub fn read_issue_state(issue: u32) -> IssueState {
    let mut command = Command::new("gh");
    command
        .args([
            "issue",
            "view",
            &issue.to_string(),
            "--repo",
            ISSUE_REPOSITORY,
            "--json",
            "state",
            "--jq",
            ".state",
        ])
        .stdin(Stdio::null());
    match run_captured(command, GH_TIMEOUT) {
        Ok(completed) if completed.status == Some(0) => {
            IssueState::Read(completed.stdout.trim().to_owned())
        }
        Ok(completed) => IssueState::Unread(
            completed
                .stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map_or_else(
                    || format!("gh exited {}", completed.status.unwrap_or(-1)),
                    str::to_owned,
                ),
        ),
        Err(error) if error.not_found() => IssueState::Unread("gh is not on PATH".into()),
        Err(crate::run::RunError::Timeout { .. }) => {
            IssueState::Unread(format!("gh gave no answer in {} s", GH_TIMEOUT.as_secs()))
        }
        Err(error) => IssueState::Unread(format!("gh did not start: {error}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateOptions {
    pub engines: Vec<String>,
    pub pattern: String,
    pub report: Option<PathBuf>,
    pub json_report: Option<PathBuf>,
    pub workers: Option<usize>,
    pub classes: Option<Vec<String>>,
    pub list: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsageError {
    #[error("{0} expects a value")]
    NoValue(&'static str),
    #[error("--workers expects a whole number, not {0:?}")]
    Workers(String),
    #[error("unrecognized argument {0:?}")]
    Unrecognized(String),
    #[error("arguments must be text")]
    NotText,
}

pub const USAGE: &str = "usage: betake-live [engine ...] [--pattern <glob>] [--workers <N>] [--json-report <path>] [--classes <id> ...] [--list]";

pub fn parse_arguments(
    arguments: impl IntoIterator<Item = OsString>,
) -> Result<GateOptions, UsageError> {
    let arguments: Vec<String> = arguments
        .into_iter()
        .map(|argument| argument.into_string().map_err(|_| UsageError::NotText))
        .collect::<Result<_, _>>()?;
    let mut options = GateOptions {
        engines: Vec::new(),
        pattern: LIVE_PATTERN.into(),
        report: None,
        json_report: None,
        workers: None,
        classes: None,
        list: false,
    };
    let mut index = 0;
    while let Some(argument) = arguments.get(index) {
        index += 1;
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            Some(_) | None => (argument.as_str(), None),
        };
        let mut value = |option: &'static str| -> Result<String, UsageError> {
            if let Some(inline) = inline.clone() {
                return Ok(inline);
            }
            let next = arguments.get(index).ok_or(UsageError::NoValue(option))?;
            index += 1;
            Ok(next.clone())
        };
        match name {
            "--pattern" => options.pattern = value("--pattern")?,
            "--report" => options.report = Some(PathBuf::from(value("--report")?)),
            "--json-report" => options.json_report = Some(PathBuf::from(value("--json-report")?)),
            "--workers" => {
                let text = value("--workers")?;
                options.workers = Some(text.parse().map_err(|_| UsageError::Workers(text))?);
            }
            "--classes" => {
                let mut tokens: Vec<String> = inline.into_iter().collect();
                while let Some(next) = arguments.get(index).filter(|next| !next.starts_with('-')) {
                    tokens.push(next.clone());
                    index += 1;
                }
                let classes: Vec<String> = tokens
                    .iter()
                    .flat_map(|token| token.split(','))
                    .map(str::to_owned)
                    .collect();
                if classes.is_empty() || classes.iter().any(String::is_empty) {
                    return Err(UsageError::NoValue("--classes"));
                }
                options.classes.get_or_insert_with(Vec::new).extend(classes);
            }
            "--list" => options.list = true,
            other if other.starts_with('-') => return Err(UsageError::Unrecognized(other.into())),
            engine => options.engines.push(engine.into()),
        }
    }
    if options.engines.is_empty() {
        options.engines.push(Engine::DEFAULT.as_str().into());
    }
    Ok(options)
}

pub fn quarantine_check(
    all: &[&'static LiveSuiteSpec],
    pattern: &str,
    classes: Option<&[String]>,
) -> (BTreeMap<u32, Vec<String>>, QuarantineCheck) {
    let declared = declared_quarantines(all, pattern, classes);
    let check = QuarantineCheck::check(&declared, read_issue_state);
    (declared, check)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{
        Lanes, caller_variables, default_live_workers, discover_live_classes, fnmatch,
        gate_environment, gate_suites, merge_exit_codes, parse_arguments, short_tmp_base,
        split_lanes,
    };
    use crate::engine::Environ;
    use crate::registry::{
        CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
        Quarantine,
    };

    fn body(_: &mut CaseContext<'_>) -> CaseOutcome {
        Ok(())
    }

    const ONE: &[LiveCaseSpec] = &[LiveCaseSpec::new("test_one", body)];
    const THREE: &[LiveCaseSpec] = &[
        LiveCaseSpec::new("test_c", body),
        LiveCaseSpec::new("test_a", body).quarantined(&[Quarantine {
            issue: 812,
            platforms: &[Platform::Darwin],
        }]),
        LiveCaseSpec::new("test_b", body),
    ];
    const LIGHT: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_light",
        "LightTests",
        EngineScope::Neutral,
        Lane::Parallel,
        ONE,
    );
    const HEAVY: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_heavy",
        "HeavyTests",
        EngineScope::Neutral,
        Lane::Parallel,
        ONE,
    )
    .weight(210.0);
    const MANY: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_many",
        "ManyTests",
        EngineScope::Neutral,
        Lane::Parallel,
        THREE,
    );
    const CLIPBOARD: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_paste",
        "PasteTests",
        EngineScope::Neutral,
        Lane::Serial {
            reason: "it owns the system clipboard",
        },
        ONE,
    )
    .clipboard();
    const SERIAL: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_alone",
        "AloneTests",
        EngineScope::Neutral,
        Lane::Serial {
            reason: "it needs the display to itself",
        },
        ONE,
    );
    const PUBLIC: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_public",
        "PublicTests",
        EngineScope::PublicTarget {
            opt_in_env: "BETAKE_PUBLIC_SEARCH",
        },
        Lane::Parallel,
        ONE,
    );
    const ALL: &[&LiveSuiteSpec] = &[&LIGHT, &HEAVY, &MANY, &CLIPBOARD, &SERIAL, &PUBLIC];

    fn environ(pairs: &[(&str, &str)]) -> Environ {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn ids(suites: &[&LiveSuiteSpec]) -> Vec<String> {
        suites.iter().map(|suite| suite.class_id()).collect()
    }

    #[test]
    fn patterns_match_like_fnmatch() {
        assert!(fnmatch("test_live_smoke.py", "test_live_*.py"));
        assert!(fnmatch("test_live_smoke.py", "test_live_sm?ke.py"));
        assert!(fnmatch("test_live_smoke.py", "test_live_[rs]moke.py"));
        assert!(!fnmatch("test_live_smoke.py", "test_live_[!s]moke.py"));
        assert!(fnmatch("test_live_titles.py", "*titles*"));
        assert!(!fnmatch("test_live_smoke.py", "test_live_titles.py"));
        assert!(fnmatch("a[b", "a[b"));
        assert!(fnmatch("test_live_b.py", "test_live_[a-c].py"));
    }

    #[test]
    fn the_gate_suite_puts_clipboard_first_and_leaves_public_targets_out() {
        assert_eq!(
            vec![
                "tests.test_live_paste.PasteTests",
                "tests.test_live_alone.AloneTests",
                "tests.test_live_heavy.HeavyTests",
                "tests.test_live_light.LightTests",
                "tests.test_live_many.ManyTests",
            ],
            ids(&gate_suites(ALL, "test_live_*.py", None))
        );
        assert_eq!(
            vec!["tests.test_live_many.ManyTests"],
            ids(&gate_suites(
                ALL,
                "test_live_*.py",
                Some(&["tests.test_live_many.ManyTests".to_owned()])
            ))
        );
        assert_eq!(
            vec!["tests.test_live_light.LightTests"],
            ids(&gate_suites(ALL, "test_live_light.py", None))
        );
        assert_eq!(
            vec![
                "tests.test_live_many.ManyTests.test_a",
                "tests.test_live_many.ManyTests.test_b",
                "tests.test_live_many.ManyTests.test_c",
            ],
            MANY.test_ids()
        );
    }

    #[test]
    fn parallel_suites_queue_heaviest_first_and_serial_suites_stay_serial() {
        let plans = discover_live_classes(ALL, "test_live_*.py", None);
        let Lanes {
            serial,
            parallel,
            threads,
        } = split_lanes(&plans, 2);
        assert_eq!(
            vec![
                "tests.test_live_paste.PasteTests",
                "tests.test_live_alone.AloneTests"
            ],
            ids(&serial)
        );
        assert_eq!(
            vec![
                "tests.test_live_heavy.HeavyTests",
                "tests.test_live_many.ManyTests",
                "tests.test_live_light.LightTests",
            ],
            ids(&parallel)
        );
        assert_eq!(2, threads);
        let wide = split_lanes(&plans, 8);
        assert_eq!(3, wide.threads);
        let single = split_lanes(&plans, 1);
        assert_eq!(5, single.serial.len());
        assert_eq!(0, single.threads);
        let lone = split_lanes(&gate_suites(ALL, "test_live_l*.py", None), 4);
        assert_eq!(ids(&[&LIGHT]), ids(&lone.serial));
        assert_eq!(0, lone.threads);
    }

    #[test]
    fn the_gate_keeps_only_the_variables_a_caller_gives_it() {
        let mut given = environ(&[("PATH", "/bin"), ("HOME", "/home/user")]);
        for name in caller_variables() {
            given.insert(name.to_owned(), format!("/given/{name}"));
        }
        let mut overrides = environ(&[
            ("BETAKE_BIN", "/bin/betake"),
            ("BETAKE_BROKER_BIN", "/bin/betake-broker"),
            ("BETAKE_FIREFOX_ADAPTER_BIN", "/bin/betake-firefox-adapter"),
            (
                "BETAKE_ADAPTER_COMMAND",
                "[\"/bin/betake-firefox-adapter\"]",
            ),
        ]);
        let broker = environ(&[
            ("BETAKE_DATA_DIR", "/home/user/.local/share/betake"),
            ("BETAKE_RUNTIME_DIR", "/run/betake"),
            ("BETAKE_SOCKET_PATH", "/run/betake/broker.sock"),
            ("BETAKE_SESSION", "session"),
            ("BETAKE_ADDON_PATHS", "/addons/ublock"),
            ("BETAKE_UBLOCK_PHISHING_LIST", "/lists/phishing.txt"),
            ("BETAKE_TAILNET_HELPER", "/bin/betake-tailnet"),
            ("BETAKE_ENGINE", "firefox-signed"),
            ("BETAKE_LIVE_SUITE", "1"),
        ]);
        let mut everything = given.clone();
        everything.extend(broker.clone());
        assert_eq!(given, gate_environment(&everything));
        let mut both = overrides.clone();
        both.extend(broker);
        assert_eq!(overrides, gate_environment(&both));
        overrides.clear();
        assert_eq!(
            vec![
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
                "BETAKE_UBLOCK_ORIGIN_PATH",
                "BETAKE_CONSENT_O_MATIC_PATH",
                "BETAKE_FIREFOX_MOZILLA_APP",
                "BETAKE_TEST_BROWSER_OUTPUT_DIR",
                "BETAKE_LIVE_WORKERS",
            ],
            caller_variables()
        );
    }

    fn arguments(text: &[&str]) -> Vec<OsString> {
        text.iter().map(OsString::from).collect()
    }

    #[test]
    fn without_an_engine_the_default_engine_runs() {
        let options = parse_arguments(arguments(&["--pattern", "test_live_smoke.py"])).unwrap();
        assert_eq!(vec!["firefox-patched".to_owned()], options.engines);
        assert_eq!("test_live_smoke.py", options.pattern);
        let named =
            parse_arguments(arguments(&["firefox-signed", "--workers=3", "--list"])).unwrap();
        assert_eq!(vec!["firefox-signed".to_owned()], named.engines);
        assert_eq!(Some(3), named.workers);
        assert!(named.list);
        let worker = parse_arguments(arguments(&[
            "--report",
            "/r.json",
            "--classes",
            "a.B",
            "c.D",
            "--pattern",
            "x",
        ]))
        .unwrap();
        assert_eq!(
            Some(vec!["a.B".to_owned(), "c.D".to_owned()]),
            worker.classes
        );
        assert_eq!("x", worker.pattern);
        assert!(parse_arguments(arguments(&["--workers", "many"])).is_err());
        assert!(parse_arguments(arguments(&["--frobnicate"])).is_err());
        assert!(parse_arguments(arguments(&["--json-report"])).is_err());
    }

    #[test]
    fn workers_default_by_platform_unless_configured() {
        assert_eq!(4, default_live_workers(Platform::Darwin, &Environ::new()));
        assert_eq!(2, default_live_workers(Platform::Linux, &Environ::new()));
        assert_eq!(
            6,
            default_live_workers(Platform::Linux, &environ(&[("BETAKE_LIVE_WORKERS", "6")]))
        );
        assert_eq!(
            2,
            default_live_workers(Platform::Linux, &environ(&[("BETAKE_LIVE_WORKERS", "0")]))
        );
        assert_eq!(
            2,
            default_live_workers(Platform::Linux, &environ(&[("BETAKE_LIVE_WORKERS", "x")]))
        );
    }

    #[test]
    fn exit_codes_merge_to_the_first_crash_or_any_failure() {
        assert_eq!(0, merge_exit_codes(&[0, 0]));
        assert_eq!(1, merge_exit_codes(&[0, 1]));
        assert_eq!(-9, merge_exit_codes(&[1, -9, 2]));
    }

    #[test]
    fn a_long_macos_temporary_directory_gives_way_to_tmp() {
        let long = environ(&[(
            "TMPDIR",
            "/var/folders/xx/abcdefghijklmnopqrstuvwxyz0123/T/",
        )]);
        assert_eq!(Some("/tmp".into()), short_tmp_base(&long, Platform::Darwin));
        assert_eq!(None, short_tmp_base(&long, Platform::Linux));
        assert_eq!(
            Some("/tmp".into()),
            short_tmp_base(&environ(&[("TMPDIR", "/tmp")]), Platform::Linux)
        );
    }

    #[test]
    fn quarantines_are_declared_per_issue_in_suite_order() {
        let declared = super::declared_quarantines(ALL, "test_live_*.py", None);
        assert_eq!(
            vec![(
                812,
                vec!["tests.test_live_many.ManyTests.test_a".to_owned()]
            )],
            declared.into_iter().collect::<Vec<_>>()
        );
    }
    #[test]
    fn top_level_classes_narrow_the_gate_to_those_suites() {
        let temporary = std::env::temp_dir().display().to_string();
        let gate = super::GateRun {
            all: ALL,
            program: std::path::PathBuf::from("/nonexistent/betake-live"),
            pattern: "test_live_*.py".into(),
            environ: environ(&[("TMPDIR", &temporary)]),
            platform: Platform::Linux,
            workers: Some(2),
            classes: Some(vec!["tests.test_live_many.ManyTests".to_owned()]),
        };
        let result = super::gate_engine(&gate, "firefox-patched");
        assert_eq!(MANY.test_ids(), result.expected_tests);
        assert_eq!(1, result.workers);
    }
    #[test]
    fn classes_split_on_commas_and_accumulate_across_flags() {
        let options = parse_arguments(arguments(&[
            "--classes",
            "a.B,c.D",
            "e.F",
            "--pattern",
            "x",
            "--classes=g.H",
        ]))
        .unwrap();
        assert_eq!(
            Some(["a.B", "c.D", "e.F", "g.H"].map(str::to_owned).to_vec()),
            options.classes
        );
    }

    #[test]
    fn an_empty_class_is_refused() {
        for given in [
            &["--classes="][..],
            &["--classes", ""],
            &["--classes", "a,,b"],
            &["--classes", "a,"],
            &["--classes"],
        ] {
            assert_eq!(
                Err(super::UsageError::NoValue("--classes")),
                parse_arguments(arguments(given)),
                "{given:?}"
            );
        }
    }

    #[test]
    fn quarantines_follow_the_classes_the_gate_runs() {
        let light = ["tests.test_live_light.LightTests".to_owned()];
        assert!(super::declared_quarantines(ALL, "test_live_*.py", Some(&light)).is_empty());
        let many = ["tests.test_live_many.ManyTests".to_owned()];
        assert_eq!(
            vec![812],
            super::declared_quarantines(ALL, "test_live_*.py", Some(&many))
                .into_keys()
                .collect::<Vec<_>>()
        );
    }
}
