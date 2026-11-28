use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write as _};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use thiserror::Error;

use crate::runtime_data::{holds_runtime_signature, is_runtime_data};
use crate::{glob, shell, text};

pub const BASE_REF: &str = "origin/main";
pub const SCRATCH_DIRECTORY: &str = ".work/";
pub const DONE_COMMAND: &str = "devenv shell -- ci/done";
pub const LIVE_COMMAND: &str = "devenv shell -- ci/live";
pub const REQUIRED_CHECK: &str = "tier1";
pub const LIVE_GATE_PATHS: [&str; 18] = [
    "crates/betake-cdp/*",
    "crates/betake-chrome-adapter/*",
    "crates/betake-firefox/*",
    "crates/betake-firefox-adapter/*",
    "crates/betake-image/*",
    "crates/betake-lab-adapter/*",
    "crates/betake-observation/*",
    "crates/betake-page/*",
    "crates/betake-page-data/*",
    "crates/betake-webkit/*",
    "crates/betake-webkit-adapter/*",
    "src/betake/firefox_experiment/*",
    "src/betake/readability.js",
    "engine/firefox/patches/*",
    "engine/firefox/series",
    "engine/playwright/*",
    "tests/live_*.py",
    "tests/test_live_*.py",
];
pub const PACKAGE_COMMAND: [&str; 2] = ["ci/tier1", "package"];
pub const PACKAGE_PATHS: [&str; 10] = [
    "flake.nix",
    "nix/*",
    "devenv.lock",
    "Cargo.toml",
    "Cargo.lock",
    "crates/*",
    "fixtures/firefox/scripts/*",
    "src/betake/firefox_experiment/*",
    "src/betake/readability.js",
    "tailnet/*",
];
const UNPACKAGED_PATHS: [&str; 2] = [
    "src/betake/firefox_experiment/AGENTS.md",
    "tailnet/AGENTS.md",
];
const LISTED_PATHS: usize = 3;
pub const BINARY_VARIABLES: [(&str, &str); 5] = [
    ("BETAKE_BIN", "betake"),
    ("BETAKE_BROKER_BIN", "betake-broker"),
    ("BETAKE_FIREFOX_ADAPTER_BIN", "betake-firefox-adapter"),
    ("BETAKE_BOUNDARY_BIN", "betake-boundary"),
    ("BETAKE_FAKE_ADAPTER_BIN", "betake-fake-adapter"),
];
const FAILED_IMPORT: &str = "unittest.loader._FailedTest";
const UNIT_COMMAND: &[&str] = &["ci/tier1", "unit"];
const RUST_TEST_COMMAND: &[&str] = &["ci/tier1", "rust-test"];
const BOUNDARY_COMMANDS: [&[&str]; 2] =
    [&["ci/tier1", "boundary"], &["ci/tier1", "broker-boundary"]];

pub type Outcome = (i32, String);
pub type Runner<'a> = &'a (dyn Fn(&[String]) -> Outcome + Sync);

#[derive(Debug, Error)]
pub enum DoneError {
    #[error("{command} could not start: {source}")]
    Start { command: String, source: io::Error },
    #[error("{command} failed: {stderr}")]
    Failed { command: String, stderr: String },
    #[error("{command} printed text that is not UTF-8")]
    Text { command: String },
    #[error("git cat-file --batch replied with an unreadable header")]
    Batch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub name: &'static str,
    pub command: &'static [&'static str],
    remedy: &'static str,
}

pub const STEPS: [Step; 9] = [
    Step {
        name: "lint",
        command: &["ci/tier1", "lint"],
        remedy: "devenv shell -- ruff format tests fixes the format lines; fix the rest",
    },
    Step {
        name: "lock",
        command: &["uv", "lock", "--check"],
        remedy: "run devenv shell -- uv lock",
    },
    Step {
        name: "typecheck",
        command: &["typecheck"],
        remedy: "",
    },
    Step {
        name: "go",
        command: &["ci/tier1", "go"],
        remedy: "",
    },
    Step {
        name: "rust-lint",
        command: &["ci/tier1", "rust-lint"],
        remedy: "devenv shell -- cargo fmt fixes the format lines; fix the rest",
    },
    Step {
        name: "rust-test",
        command: RUST_TEST_COMMAND,
        remedy: "",
    },
    Step {
        name: "unit",
        command: UNIT_COMMAND,
        remedy: "",
    },
    Step {
        name: "boundary",
        command: &["ci/tier1", "boundary"],
        remedy: "",
    },
    Step {
        name: "broker-boundary",
        command: &["ci/tier1", "broker-boundary"],
        remedy: "",
    },
];

pub const STEP_LANES: [&[&str]; 8] = [
    &["lint"],
    &["lock"],
    &["typecheck"],
    &["go"],
    &["rust-lint", "rust-test"],
    &["unit"],
    &["boundary"],
    &["broker-boundary"],
];

fn owned(command: &[&str]) -> Vec<String> {
    command.iter().map(|word| (*word).to_owned()).collect()
}

fn rerun<S: AsRef<str>>(command: &[S]) -> String {
    format!(
        "rerun it alone with devenv shell -- {}",
        shell::join(command)
    )
}

fn unittest_failure(line: &str) -> Option<(&str, &str)> {
    let rest = line
        .strip_prefix("FAIL: ")
        .or_else(|| line.strip_prefix("ERROR: "))?;
    let test_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (test, rest) = rest.split_at(test_end);
    let rest = rest.strip_prefix(" (")?;
    let where_end = rest
        .find(|character: char| character == ')' || character.is_whitespace())
        .unwrap_or(rest.len());
    let (place, rest) = rest.split_at(where_end);
    (!test.is_empty() && !place.is_empty() && rest.starts_with(')')).then_some((test, place))
}

pub fn failing_modules(output: &str) -> Vec<String> {
    let mut modules: Vec<String> = Vec::new();
    for (test, place) in output.split('\n').filter_map(unittest_failure) {
        let module = if place.starts_with(FAILED_IMPORT) {
            test
        } else {
            let place = place.strip_prefix("tests.").unwrap_or(place);
            place.split('.').next().unwrap_or(place)
        };
        let module = format!("tests.{module}");
        if !modules.contains(&module) {
            modules.push(module);
        }
    }
    modules
}

fn next_step<S: AsRef<str>>(command: &[S], output: &str) -> String {
    let is_unit = command
        .iter()
        .map(AsRef::as_ref)
        .eq(UNIT_COMMAND.iter().copied());
    if !is_unit {
        return rerun(command);
    }
    let modules = failing_modules(output);
    let every_suite = modules.iter().all(|module| {
        module
            .strip_prefix("tests.")
            .unwrap_or(module)
            .starts_with("test_")
    });
    if modules.is_empty() || !every_suite {
        return rerun(command);
    }
    format!(
        "rerun them with devenv shell -- uv run python -m unittest {}",
        modules.join(" ")
    )
}

fn failure<S: AsRef<str>>(name: &str, command: &[S], remedy: &str, output: &str) -> String {
    let remedy = if remedy.is_empty() {
        next_step(command, output)
    } else {
        remedy.to_owned()
    };
    format!("{name} failed; {remedy}, then {DONE_COMMAND}")
}

fn failure_lines<S: AsRef<str>>(
    name: &str,
    command: &[S],
    remedy: &str,
    output: &str,
) -> Vec<String> {
    let mut lines: Vec<String> = text::lines(output.trim_end())
        .into_iter()
        .map(str::to_owned)
        .collect();
    lines.push(failure(name, command, remedy, output));
    lines
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub tracked: BTreeSet<String>,
    pub added_on_branch: BTreeMap<String, String>,
    pub changed: Option<BTreeSet<String>>,
    pub signed: BTreeSet<String>,
    pub signed_on_branch: BTreeMap<String, String>,
    pub clean_in_head: BTreeSet<String>,
}

impl Default for Worktree {
    fn default() -> Self {
        Self {
            tracked: BTreeSet::new(),
            added_on_branch: BTreeMap::new(),
            changed: Some(BTreeSet::new()),
            signed: BTreeSet::new(),
            signed_on_branch: BTreeMap::new(),
            clean_in_head: BTreeSet::new(),
        }
    }
}

impl Worktree {
    pub fn tracking<I: IntoIterator<Item = S>, S: Into<String>>(paths: I) -> Self {
        Self {
            tracked: paths.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    fn holds_runtime_data(&self, path: &str) -> bool {
        is_runtime_data(path)
            || self.signed.contains(path)
            || self.signed_on_branch.contains_key(path)
    }

    fn runtime_commit(&self, path: &str) -> Option<&str> {
        if let Some(commit) = self.signed_on_branch.get(path) {
            return Some(commit);
        }
        if is_runtime_data(path) {
            return self.added_on_branch.get(path).map(String::as_str);
        }
        None
    }

    fn unstages(&self, path: &str) -> bool {
        self.clean_in_head.contains(path) && !is_runtime_data(path)
    }

    fn every_path(&self) -> BTreeSet<&str> {
        self.tracked
            .iter()
            .chain(self.added_on_branch.keys())
            .chain(self.signed_on_branch.keys())
            .map(String::as_str)
            .collect()
    }
}

fn spawned(root: &Path, program: &str, arguments: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(arguments).current_dir(root);
    command
}

fn described(program: &str, arguments: &[&str]) -> String {
    shell::join(&[&[program], arguments].concat())
}

fn git(root: &Path, arguments: &[&str]) -> Result<String, DoneError> {
    let arguments = [&["-c", "core.quotePath=false"], arguments].concat();
    let command = described("git", &arguments);
    let output = spawned(root, "git", &arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|source| DoneError::Start {
            command: command.clone(),
            source,
        })?;
    if !output.status.success() {
        return Err(DoneError::Failed {
            command,
            stderr: String::from_utf8_lossy(&output.stderr)
                .trim_end()
                .to_owned(),
        });
    }
    String::from_utf8(output.stdout).map_err(|_| DoneError::Text { command })
}

fn entries(output: &str) -> BTreeSet<String> {
    output
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

fn blobs(output: &str) -> BTreeMap<String, String> {
    entries(output)
        .iter()
        .filter_map(|entry| entry.split_once('\t'))
        .map(|(blob, path)| (path.to_owned(), blob.to_owned()))
        .collect()
}

fn merge_base(root: &Path) -> Option<String> {
    let found = spawned(root, "git", &["merge-base", "HEAD", BASE_REF])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    found
        .status
        .success()
        .then(|| String::from_utf8_lossy(&found.stdout).trim().to_owned())
}

struct Write {
    commit: String,
    status: String,
    blob: String,
    path: String,
}

fn branch_writes(log: &str) -> Vec<Write> {
    let mut writes = Vec::new();
    let mut commit = "";
    for line in text::lines(log) {
        if let Some(named) = line.strip_prefix('\0') {
            commit = named;
        } else if line.starts_with(':')
            && let Some((change, path)) = line.split_once('\t')
        {
            let mut fields = change.split(' ').rev();
            let (Some(status), Some(blob)) = (fields.next(), fields.next()) else {
                continue;
            };
            if status != "D" {
                writes.push(Write {
                    commit: commit.to_owned(),
                    status: status.to_owned(),
                    blob: blob.to_owned(),
                    path: path.to_owned(),
                });
            }
        }
    }
    writes
}

fn signed_blobs<'a>(
    root: &Path,
    stored: impl IntoIterator<Item = &'a String>,
) -> Result<BTreeSet<String>, DoneError> {
    let names: BTreeSet<&String> = stored.into_iter().collect();
    let arguments = ["cat-file", "--batch", "-Z"];
    let command = described("git", &arguments);
    let start = |source| DoneError::Start {
        command: command.clone(),
        source,
    };
    let mut child = spawned(root, "git", &arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(start)?;
    let request: Vec<u8> = names
        .iter()
        .flat_map(|name| name.bytes().chain([0]))
        .collect();
    let mut input = child.stdin.take();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || input.as_mut().map(|stdin| stdin.write_all(&request)));
        child.wait_with_output()
    })
    .map_err(start)?;
    if !output.status.success() {
        return Err(DoneError::Failed {
            command,
            stderr: String::from_utf8_lossy(&output.stderr)
                .trim_end()
                .to_owned(),
        });
    }
    let reply = output.stdout;
    let mut signed = BTreeSet::new();
    let mut offset = 0;
    for name in names {
        let rest = reply.get(offset..).ok_or(DoneError::Batch)?;
        let end = offset
            + rest
                .iter()
                .position(|byte| *byte == 0)
                .ok_or(DoneError::Batch)?;
        let header: Vec<&[u8]> = reply
            .get(offset..end)
            .ok_or(DoneError::Batch)?
            .split(|byte| *byte == b' ')
            .collect();
        offset = end + 1;
        if matches!(header.last(), Some(&(b"missing" | b"ambiguous"))) {
            continue;
        }
        let size: usize = header
            .get(2)
            .and_then(|size| std::str::from_utf8(size).ok())
            .and_then(|size| size.parse().ok())
            .ok_or(DoneError::Batch)?;
        let content = reply.get(offset..offset + size).ok_or(DoneError::Batch)?;
        if header.get(1) == Some(&b"blob".as_slice()) && holds_runtime_signature(content) {
            signed.insert(name.clone());
        }
        offset += size + 1;
    }
    Ok(signed)
}

fn clean_in_head(
    signed: &BTreeSet<String>,
    committed: &BTreeMap<String, String>,
    found: &BTreeSet<String>,
) -> BTreeSet<String> {
    signed
        .iter()
        .filter(|path| {
            committed
                .get(*path)
                .is_some_and(|blob| !found.contains(blob))
        })
        .cloned()
        .collect()
}

pub fn read_worktree(root: &Path) -> Result<Worktree, DoneError> {
    let listing = "--format=%(objectname)%x09%(path)";
    let indexed = blobs(&git(root, &["ls-files", "-z", listing])?);
    let committed = blobs(&git(root, &["ls-tree", "-r", "-z", listing, "HEAD"])?);
    let tracked: BTreeSet<String> = indexed.keys().chain(committed.keys()).cloned().collect();
    let Some(base) = merge_base(root) else {
        let stored: Vec<(&String, &String)> = indexed.iter().chain(committed.iter()).collect();
        let found = signed_blobs(root, stored.iter().map(|(_, blob)| *blob))?;
        let signed: BTreeSet<String> = stored
            .iter()
            .filter(|(_, blob)| found.contains(*blob))
            .map(|(path, _)| (*path).clone())
            .collect();
        let clean = clean_in_head(&signed, &committed, &found);
        return Ok(Worktree {
            tracked,
            changed: None,
            signed,
            clean_in_head: clean,
            ..Worktree::default()
        });
    };
    let range = format!("{base}..HEAD");
    let log = git(
        root,
        &[
            "log",
            "--reverse",
            "--no-renames",
            "--raw",
            "--diff-merges=first-parent",
            "--no-abbrev",
            "--format=%x00%h",
            &range,
        ],
    )?;
    let mut changed = BTreeSet::new();
    for compared in [&[base.as_str()][..], &["--cached", &base], &[&base, "HEAD"]] {
        let arguments = [&["diff", "--no-renames", "--name-only", "-z"], compared].concat();
        changed.extend(entries(&git(root, &arguments)?));
    }
    let untracked = entries(&git(
        root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?);
    let writes = branch_writes(&log);
    let staged: BTreeMap<&String, &String> = indexed
        .iter()
        .filter(|(path, _)| changed.contains(*path))
        .collect();
    let found = signed_blobs(
        root,
        staged
            .values()
            .copied()
            .chain(staged.keys().filter_map(|path| committed.get(*path)))
            .chain(writes.iter().map(|write| &write.blob)),
    )?;
    let mut added = BTreeMap::new();
    let mut signed_on_branch = BTreeMap::new();
    for write in &writes {
        if write.status == "A" {
            added
                .entry(write.path.clone())
                .or_insert_with(|| write.commit.clone());
        }
        if found.contains(&write.blob) {
            signed_on_branch
                .entry(write.path.clone())
                .or_insert_with(|| write.commit.clone());
        }
    }
    let signed: BTreeSet<String> = staged
        .iter()
        .filter(|(_, blob)| found.contains(**blob))
        .map(|(path, _)| (*path).clone())
        .collect();
    let clean = clean_in_head(&signed, &committed, &found);
    changed.extend(untracked);
    Ok(Worktree {
        tracked,
        added_on_branch: added,
        changed: Some(changed),
        signed,
        signed_on_branch,
        clean_in_head: clean,
    })
}

fn removal(path: &str, kind: &str, commit: Option<&str>, unstages: bool) -> String {
    if let Some(commit) = commit {
        return format!(
            "{path}: {kind} added in commit {commit}; remove it from that commit with git rebase -i {BASE_REF}"
        );
    }
    let quoted = shell::quote(path);
    if unstages {
        return format!("{path}: {kind}; unstage it with git restore --staged -- {quoted}");
    }
    format!("{path}: {kind}; untrack it with git rm --cached -- {quoted}")
}

pub fn runtime_problems(worktree: &Worktree) -> Vec<String> {
    worktree
        .every_path()
        .into_iter()
        .filter(|path| worktree.holds_runtime_data(path))
        .map(|path| {
            removal(
                path,
                "runtime data",
                worktree.runtime_commit(path),
                worktree.unstages(path),
            )
        })
        .collect()
}

pub fn scratch_problems(worktree: &Worktree) -> Vec<String> {
    worktree
        .every_path()
        .into_iter()
        .filter(|path| path.starts_with(SCRATCH_DIRECTORY))
        .map(|path| {
            removal(
                path,
                "scratch",
                worktree.added_on_branch.get(path).map(String::as_str),
                false,
            )
        })
        .collect()
}

fn matching<'a>(changed: impl IntoIterator<Item = &'a String>, patterns: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = changed
        .into_iter()
        .filter(|path| patterns.iter().any(|pattern| glob::matches(path, pattern)))
        .cloned()
        .collect();
    found.sort();
    found
}

fn named(paths: &[String]) -> String {
    let listed = paths
        .iter()
        .take(LISTED_PATHS)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match paths.len().checked_sub(LISTED_PATHS) {
        Some(more) if more > 0 => format!("{listed} and {more} more"),
        _ => listed,
    }
}

pub fn live_gate_paths<'a>(changed: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    matching(changed, &LIVE_GATE_PATHS)
}

fn package_paths<'a>(changed: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    matching(changed, &PACKAGE_PATHS)
        .into_iter()
        .filter(|path| !UNPACKAGED_PATHS.contains(&path.as_str()))
        .collect()
}

fn package_step() -> String {
    shell::join(&PACKAGE_COMMAND)
}

fn live_gate_lines(changed: Option<&BTreeSet<String>>) -> Vec<String> {
    let Some(changed) = changed else {
        return vec![format!(
            "{BASE_REF} is missing, so ci/done cannot tell whether the live gate or {} applies.",
            package_step()
        )];
    };
    let reached = live_gate_paths(changed);
    if reached.is_empty() {
        return Vec::new();
    }
    vec![
        format!(
            "live gate: {} reach browser code; run {LIVE_COMMAND} on each engine they reach.",
            named(&reached)
        ),
        "ci/done cannot tell whether the live gate ran.".to_owned(),
    ]
}

fn package_lines(changed: Option<&BTreeSet<String>>) -> Vec<String> {
    let packaged = package_paths(changed.into_iter().flatten());
    if packaged.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "package: {} change the packaged binaries; run devenv shell -- {}, which needs the network.",
        named(&packaged),
        package_step()
    )]
}

fn processors() -> usize {
    std::thread::available_parallelism().map_or(4, usize::from)
}

pub fn lane_workers(cpus: Option<usize>) -> usize {
    let budget = cpus.unwrap_or_else(processors).max(1);
    STEP_LANES.len().min(4.min((budget / 2).max(1)))
}

pub fn step_environment(
    command: &[String],
    environment: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut changed = environment.clone();
    let budget = processors().max(1);
    let per_step = (budget / lane_workers(Some(budget))).max(1).to_string();
    let is = |expected: &[&str]| {
        command
            .iter()
            .map(String::as_str)
            .eq(expected.iter().copied())
    };
    let variable = if is(UNIT_COMMAND) {
        Some("BETAKE_UNIT_WORKERS")
    } else if is(RUST_TEST_COMMAND) {
        Some("NEXTEST_TEST_THREADS")
    } else if BOUNDARY_COMMANDS.iter().any(|boundary| is(boundary)) {
        Some("BETAKE_BOUNDARY_WORKERS")
    } else {
        None
    };
    if let Some(variable) = variable {
        changed.entry(variable.to_owned()).or_insert(per_step);
    }
    changed
}

pub fn binary_build(
    environment: &BTreeMap<String, String>,
    root: &Path,
) -> (Option<Vec<String>>, BTreeMap<String, String>) {
    let missing: Vec<(&str, &str)> = BINARY_VARIABLES
        .iter()
        .filter(|(variable, _)| environment.get(*variable).is_none_or(String::is_empty))
        .copied()
        .collect();
    if missing.is_empty() {
        return (None, BTreeMap::new());
    }
    let target = environment
        .get("CARGO_TARGET_DIR")
        .filter(|directory| !directory.is_empty())
        .map_or_else(|| root.join("target"), PathBuf::from)
        .join("debug");
    let mut command = owned(&["cargo", "build", "--quiet", "--locked"]);
    for (_, name) in &missing {
        command.extend(owned(&["--bin", name]));
    }
    let built = missing
        .iter()
        .map(|(variable, name)| {
            (
                (*variable).to_owned(),
                target.join(name).display().to_string(),
            )
        })
        .collect();
    (Some(command), built)
}

pub fn run_quietly(
    root: &Path,
    environment: &BTreeMap<String, String>,
    command: &[String],
) -> Outcome {
    let Some((program, arguments)) = command.split_first() else {
        return (2, "the step names no command\n".to_owned());
    };
    let started = (|| -> io::Result<Outcome> {
        let (mut reader, writer) = io::pipe()?;
        let mut child = {
            let mut spawned = Command::new(program);
            spawned
                .args(arguments)
                .current_dir(root)
                .env_clear()
                .envs(step_environment(command, environment))
                .stdout(writer.try_clone()?)
                .stderr(writer);
            spawned.spawn()?
        };
        let mut output = Vec::new();
        reader.read_to_end(&mut output)?;
        let status = child.wait()?;
        let code = status
            .code()
            .or_else(|| status.signal().map(|signal| -signal))
            .unwrap_or(1);
        Ok((code, String::from_utf8_lossy(&output).into_owned()))
    })();
    started.unwrap_or_else(|error| {
        (
            127,
            format!("{} could not start: {error}\n", shell::join(command)),
        )
    })
}

pub fn check(
    worktree: &Worktree,
    runner: Runner<'_>,
    max_workers: Option<usize>,
    build: Option<&[String]>,
) -> (i32, Vec<String>) {
    for problems in [runtime_problems(worktree), scratch_problems(worktree)] {
        if !problems.is_empty() {
            return (1, problems);
        }
    }
    if let Some(build) = build {
        let (status, output) = runner(build);
        if status != 0 {
            return (1, failure_lines("build", build, "", &output));
        }
    }
    let outcomes: Mutex<BTreeMap<&str, Outcome>> = Mutex::new(BTreeMap::new());
    let failed = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let run_lane = |names: &[&'static str]| {
        for name in names {
            if failed.load(Ordering::SeqCst) {
                return;
            }
            let Some(step) = STEPS.iter().find(|step| step.name == *name) else {
                continue;
            };
            let (status, output) = runner(&owned(step.command));
            outcomes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(step.name, (status, output));
            if status != 0 {
                failed.store(true, Ordering::SeqCst);
                return;
            }
        }
    };
    let workers = max_workers.map_or_else(|| lane_workers(None), |workers| workers.max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(lane) = STEP_LANES.get(next.fetch_add(1, Ordering::SeqCst)) {
                    run_lane(lane);
                }
            });
        }
    });
    let outcomes = outcomes
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    for step in &STEPS {
        if let Some((status, output)) = outcomes.get(step.name)
            && *status != 0
        {
            return (
                1,
                failure_lines(step.name, step.command, step.remedy, output),
            );
        }
    }
    let names = STEPS
        .iter()
        .map(|step| step.name)
        .collect::<Vec<_>>()
        .join(", ");
    let mut lines = vec![format!(
        "done locally: runtime data, scratch, {names} pass."
    )];
    lines.extend(live_gate_lines(worktree.changed.as_ref()));
    lines.extend(package_lines(worktree.changed.as_ref()));
    lines.push(format!(
        "next: open a pull request; it merges once its required {REQUIRED_CHECK} check passes."
    ));
    (0, lines)
}
