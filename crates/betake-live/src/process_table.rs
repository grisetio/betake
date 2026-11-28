use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};

use crate::run::{Completed, RunError, run_captured};

pub const PROCESS_COLUMNS: &str = "pid=,ppid=,lstart=,command=";
pub const RECORD_COLUMNS: &str = "pid=,ppid=,command=";
pub const STATE_COLUMNS: &str = "pid=,stat=";
const START_FIELDS: usize = 5;
const PS_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: i32,
    pub parent_pid: i32,
    pub started: String,
    pub command: String,
    pub defunct: bool,
}

impl ProcessRecord {
    pub fn new(pid: i32, parent_pid: i32, command: impl Into<String>) -> Self {
        Self {
            pid,
            parent_pid,
            started: String::new(),
            command: command.into(),
            defunct: false,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProcessTableError {
    #[error("ps did not list processes: {0}")]
    Run(#[from] RunError),
    #[error("ps exited {status:?}: {stderr}")]
    Failed { status: Option<i32>, stderr: String },
}

pub fn split_fields(line: &str, max_splits: usize) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        if fields.len() == max_splits {
            fields.push(rest);
            break;
        }
        match rest.split_once(char::is_whitespace) {
            Some((head, tail)) => {
                fields.push(head);
                rest = tail.trim_start();
            }
            None => {
                fields.push(rest);
                break;
            }
        }
    }
    fields
}

pub fn start_time_stable_environment(
    environment: impl IntoIterator<Item = (String, String)>,
) -> BTreeMap<String, String> {
    let mut stable: BTreeMap<String, String> = environment.into_iter().collect();
    let every_category = stable.remove("LC_ALL").unwrap_or_default();
    if !every_category.is_empty() {
        stable.insert("LC_CTYPE".into(), every_category);
    }
    stable.insert("LC_TIME".into(), "C".into());
    stable
}

pub fn parse_process_states(listing: &str) -> HashMap<i32, String> {
    let mut states = HashMap::new();
    for line in listing.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [pid, state] = fields.as_slice() else {
            continue;
        };
        if let Ok(pid) = pid.parse() {
            states.insert(pid, (*state).to_owned());
        }
    }
    states
}

pub fn parse_process_table(listing: &str, states: &str) -> Vec<ProcessRecord> {
    let state_by_pid = parse_process_states(states);
    let mut records = Vec::new();
    for line in listing.lines() {
        let fields = split_fields(line, 2 + START_FIELDS);
        if fields.len() < 3 + START_FIELDS {
            continue;
        }
        let (Some(pid), Some(parent_pid)) = (
            fields.first().and_then(|pid| pid.parse().ok()),
            fields.get(1).and_then(|pid| pid.parse().ok()),
        ) else {
            continue;
        };
        records.push(ProcessRecord {
            pid,
            parent_pid,
            started: fields
                .get(2..2 + START_FIELDS)
                .unwrap_or_default()
                .join(" "),
            command: fields
                .get(2 + START_FIELDS)
                .copied()
                .unwrap_or_default()
                .to_owned(),
            defunct: state_by_pid
                .get(&pid)
                .is_some_and(|state| state.starts_with('Z')),
        });
    }
    records
}

pub fn parse_process_list(output: &str) -> Vec<ProcessRecord> {
    output
        .lines()
        .filter_map(|line| {
            let fields = split_fields(line, 2);
            let [pid, parent_pid, command] = fields.as_slice() else {
                return None;
            };
            Some(ProcessRecord::new(
                pid.parse().ok()?,
                parent_pid.parse().ok()?,
                *command,
            ))
        })
        .collect()
}

fn ps(columns: &str) -> Result<String, ProcessTableError> {
    let mut command = Command::new("ps");
    command
        .args(["-axwwo", columns])
        .env_clear()
        .envs(start_time_stable_environment(std::env::vars()))
        .stdin(Stdio::null());
    let Completed {
        status,
        stdout,
        stderr,
    } = run_captured(command, PS_TIMEOUT)?;
    if status != Some(0) {
        return Err(ProcessTableError::Failed { status, stderr });
    }
    Ok(stdout)
}

pub fn process_snapshot() -> Result<Vec<ProcessRecord>, ProcessTableError> {
    let listing = ps(PROCESS_COLUMNS)?;
    Ok(parse_process_table(&listing, &ps(STATE_COLUMNS)?))
}

pub fn process_records() -> Result<Vec<ProcessRecord>, ProcessTableError> {
    Ok(parse_process_list(&ps(RECORD_COLUMNS)?))
}

pub fn descendants(records: &[ProcessRecord], root_pid: i32) -> BTreeSet<i32> {
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();
    for record in records {
        children
            .entry(record.parent_pid)
            .or_default()
            .push(record.pid);
    }
    let mut found = BTreeSet::new();
    let mut pending = vec![root_pid];
    while let Some(parent) = pending.pop() {
        for child in children.get(&parent).into_iter().flatten() {
            if found.insert(*child) {
                pending.push(*child);
            }
        }
    }
    found
}

pub fn profile_follows(command: &str, accepted: impl Fn(&str) -> bool) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    tokens.windows(2).any(
        |pair| matches!(pair, [token, following] if *token == "-profile" && accepted(following)),
    )
}

fn root_prefixes(root: &Path) -> Vec<String> {
    let mut prefixes = vec![format!("{}/", root.display())];
    if let Ok(real) = std::fs::canonicalize(root) {
        let real = format!("{}/", real.display());
        if !prefixes.contains(&real) {
            prefixes.push(real);
        }
    }
    prefixes
}

pub fn launched_under(root: &Path, snapshot: &[ProcessRecord]) -> Vec<ProcessRecord> {
    let prefixes = root_prefixes(root);
    let records: Vec<&ProcessRecord> = snapshot.iter().filter(|record| !record.defunct).collect();
    let mut children: HashMap<i32, Vec<&ProcessRecord>> = HashMap::new();
    for record in &records {
        children.entry(record.parent_pid).or_default().push(record);
    }
    let mut pending: Vec<&ProcessRecord> = records
        .iter()
        .copied()
        .filter(|record| {
            profile_follows(&record.command, |following| {
                prefixes
                    .iter()
                    .any(|prefix| following.starts_with(prefix.as_str()))
            })
        })
        .collect();
    let mut found: Vec<ProcessRecord> = Vec::new();
    let mut seen = BTreeSet::new();
    while let Some(record) = pending.pop() {
        if seen.insert(record.pid) {
            found.push(record.clone());
            pending.extend(children.get(&record.pid).into_iter().flatten().copied());
        }
    }
    found
}

pub fn kill(pid: i32, signal: Signal) {
    if let Some(pid) = Pid::from_raw(pid) {
        let _ = kill_process(pid, signal);
    }
}

pub fn kill_launched_under(root: &Path, snapshot: &[ProcessRecord]) -> Vec<ProcessRecord> {
    let found = launched_under(root, snapshot);
    for record in &found {
        kill(record.pid, Signal::KILL);
    }
    found
}

pub fn kill_browsers_launched_under(root: &Path) -> Result<Vec<ProcessRecord>, ProcessTableError> {
    Ok(kill_launched_under(root, &process_records()?))
}

pub fn release_tree_acls(root: &Path) {
    if cfg!(target_os = "macos") {
        let _ = Command::new("/bin/chmod")
            .arg("-RN")
            .arg(root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::{
        ProcessRecord, descendants, launched_under, parse_process_list, parse_process_table,
        split_fields, start_time_stable_environment,
    };

    #[test]
    fn fields_split_like_python_with_a_kept_remainder() {
        assert_eq!(vec!["1", "2", "a  b "], split_fields("  1 2   a  b ", 2));
        assert_eq!(vec!["1"], split_fields("1", 2));
        assert!(split_fields("   ", 2).is_empty());
    }

    #[test]
    fn descendants_cover_the_whole_subtree_and_nothing_else() {
        let records = [
            ProcessRecord::new(10, 1, "root"),
            ProcessRecord::new(11, 10, "child"),
            ProcessRecord::new(12, 11, "grandchild"),
            ProcessRecord::new(13, 10, "child"),
            ProcessRecord::new(20, 1, "other"),
            ProcessRecord::new(21, 20, "other child"),
        ];
        assert_eq!(BTreeSet::from([11, 12, 13]), descendants(&records, 10));
        assert!(descendants(&records, 12).is_empty());
    }

    #[test]
    fn only_browsers_whose_profile_lies_under_the_root_and_their_children_are_found() {
        let root = Path::new("/nonexistent-live-root");
        let records = [
            ProcessRecord::new(
                30,
                1,
                "/app/firefox -profile /nonexistent-live-root/profile -no-remote",
            ),
            ProcessRecord::new(31, 30, "/app/plugin-container -childID 1"),
            ProcessRecord::new(32, 31, "/app/plugin-container -childID 2"),
            ProcessRecord {
                defunct: true,
                ..ProcessRecord::new(33, 30, "/app/plugin-container zombie")
            },
            ProcessRecord::new(
                40,
                1,
                "/app/firefox -profile /nonexistent-live-rootless/profile",
            ),
            ProcessRecord::new(41, 1, "/app/firefox /nonexistent-live-root/profile"),
            ProcessRecord::new(42, 1, "/app/firefox -profile"),
        ];
        let found: BTreeSet<i32> = launched_under(root, &records)
            .into_iter()
            .map(|record| record.pid)
            .collect();
        assert_eq!(BTreeSet::from([30, 31, 32]), found);
    }

    #[test]
    fn the_process_table_reads_start_times_and_zombies() {
        let listing = "  101     1 Mon Jan  1 00:00:00 2024 /bin/firefox -profile /p\n\
                       garbage\n\
                       102   101 Mon Jan  1 00:00:01 2024 /bin/child\n";
        let states = "101 S\n102 Z+\nnot a pid\n";
        assert_eq!(
            vec![
                ProcessRecord {
                    pid: 101,
                    parent_pid: 1,
                    started: "Mon Jan 1 00:00:00 2024".into(),
                    command: "/bin/firefox -profile /p".into(),
                    defunct: false,
                },
                ProcessRecord {
                    pid: 102,
                    parent_pid: 101,
                    started: "Mon Jan 1 00:00:01 2024".into(),
                    command: "/bin/child".into(),
                    defunct: true,
                },
            ],
            parse_process_table(listing, states)
        );
    }

    #[test]
    fn the_process_list_skips_lines_without_a_command() {
        assert_eq!(
            vec![ProcessRecord::new(5, 1, "/bin/sh -c x")],
            parse_process_list("5 1 /bin/sh -c x\n6 1\nx y z\n")
        );
    }

    #[test]
    fn start_times_read_in_the_c_locale() {
        let stable = start_time_stable_environment([
            ("LC_ALL".to_owned(), "de_DE.UTF-8".to_owned()),
            ("PATH".to_owned(), "/bin".to_owned()),
        ]);
        assert_eq!(None, stable.get("LC_ALL"));
        assert_eq!(Some(&"de_DE.UTF-8".to_owned()), stable.get("LC_CTYPE"));
        assert_eq!(Some(&"C".to_owned()), stable.get("LC_TIME"));
        assert_eq!(Some(&"/bin".to_owned()), stable.get("PATH"));
    }
}
