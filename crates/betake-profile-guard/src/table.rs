use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use rustix::process::{Pid, kill_process};

use crate::probe::{run_ps, start_time_stable_environment, trusted_ps};
use crate::python::{parse_int, split_fields, split_lines};

pub const PROCESS_COLUMNS: &str = "pid=,ppid=,lstart=,command=";
pub const STATE_COLUMNS: &str = "pid=,stat=";
const EVERY_PROCESS: &str = "-axwwo";
const START_FIELDS: usize = 5;
const FIELDS_BEFORE_START: usize = 2;
const DEFUNCT_STATE: char = 'Z';
const LISTING_LIMIT: Duration = Duration::from_secs(10);
const START_LIMIT: Duration = Duration::from_secs(2);
const ONE_PROCESS: &str = "-p";
const COLUMNS: &str = "-o";
const START_COLUMN: &str = "lstart=";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the process table is unavailable")]
pub struct ProcessTableError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRecord {
    pub pid: i64,
    pub parent_pid: i64,
    pub started: String,
    pub command: String,
    pub defunct: bool,
}

impl ProcessRecord {
    #[must_use]
    pub fn key(&self) -> ProcessKey {
        ProcessKey {
            pid: self.pid,
            started: self.started.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProcessKey {
    pid: i64,
    started: String,
}

impl ProcessKey {
    #[must_use]
    pub const fn pid(&self) -> i64 {
        self.pid
    }

    #[must_use]
    pub fn started(&self) -> &str {
        &self.started
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Signal {
    Terminate,
    Kill,
}

pub(crate) mod sealed {
    pub trait Sealed {}
}

pub trait ProcessTable: sealed::Sealed {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError>;
    fn send(&self, process: &ProcessKey, signal: Signal);
}

#[must_use]
pub fn parse_process_states(listing: &str) -> HashMap<i64, String> {
    let mut states = HashMap::new();
    for line in split_lines(listing) {
        if let [pid, state] = split_fields(line, usize::MAX).as_slice()
            && let Some(pid) = parse_int(pid)
        {
            states.insert(pid, (*state).to_owned());
        }
    }
    states
}

#[must_use]
pub fn parse_process_table(listing: &str, states: &str) -> Vec<ProcessRecord> {
    let state_by_pid = parse_process_states(states);
    let mut records = Vec::new();
    for line in split_lines(listing) {
        let fields = split_fields(line, FIELDS_BEFORE_START + START_FIELDS);
        let [pid, parent_pid, started @ .., command] = fields.as_slice() else {
            continue;
        };
        if started.len() != START_FIELDS {
            continue;
        }
        let (Some(pid), Some(parent_pid)) = (parse_int(pid), parse_int(parent_pid)) else {
            continue;
        };
        records.push(ProcessRecord {
            pid,
            parent_pid,
            started: started.join(" "),
            command: (*command).to_owned(),
            defunct: state_by_pid
                .get(&pid)
                .is_some_and(|state| state.starts_with(DEFUNCT_STATE)),
        });
    }
    records
}

#[derive(Debug, Clone)]
pub struct PsProcessTable {
    ps: Option<PathBuf>,
    environment: Vec<(OsString, OsString)>,
}

impl PsProcessTable {
    pub(crate) fn new(environment: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        Self {
            ps: trusted_ps(),
            environment: start_time_stable_environment(environment),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_ps(
        ps: PathBuf,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Self {
        Self {
            ps: Some(ps),
            environment: start_time_stable_environment(environment),
        }
    }

    #[must_use]
    pub fn from_process_environment() -> Self {
        Self::new(std::env::vars_os())
    }

    fn list(&self, columns: &str) -> Result<String, ProcessTableError> {
        let ps = self.ps.as_deref().ok_or(ProcessTableError)?;
        run_ps(
            ps,
            &[EVERY_PROCESS, columns],
            &self.environment,
            LISTING_LIMIT,
        )
        .ok_or(ProcessTableError)
    }

    fn started(&self, pid: Pid) -> Option<String> {
        let pid = pid.as_raw_nonzero().to_string();
        let listing = run_ps(
            self.ps.as_deref()?,
            &[ONE_PROCESS, &pid, COLUMNS, START_COLUMN],
            &self.environment,
            START_LIMIT,
        )?;
        let fields = split_fields(&listing, usize::MAX);
        (fields.len() == START_FIELDS).then(|| fields.join(" "))
    }
}

impl sealed::Sealed for PsProcessTable {}

impl ProcessTable for PsProcessTable {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
        let listing = self.list(PROCESS_COLUMNS)?;
        Ok(parse_process_table(&listing, &self.list(STATE_COLUMNS)?))
    }

    fn send(&self, process: &ProcessKey, signal: Signal) {
        let signal = match signal {
            Signal::Terminate => rustix::process::Signal::TERM,
            Signal::Kill => rustix::process::Signal::KILL,
        };
        let pid = i32::try_from(process.pid())
            .ok()
            .filter(|pid| *pid > 0)
            .and_then(Pid::from_raw);
        if let Some(pid) = pid
            && self.started(pid).as_deref() == Some(process.started())
        {
            let _ = kill_process(pid, signal);
        }
    }
}
