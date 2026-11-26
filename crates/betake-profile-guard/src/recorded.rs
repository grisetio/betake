use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::table::sealed::Sealed;
use crate::table::{ProcessKey, ProcessRecord, ProcessTable, ProcessTableError, Signal};

type Observer = Box<dyn Fn() + Send>;

#[derive(Debug, Default)]
struct Recording {
    records: BTreeMap<i64, ProcessRecord>,
    sent: Vec<(i64, Signal)>,
    immune: BTreeSet<(i64, Signal)>,
    exits_at_snapshot: BTreeMap<i64, u64>,
    snapshots: u64,
    failing: bool,
}

#[derive(Default)]
pub struct RecordedTable {
    recording: Mutex<Recording>,
    observers: Mutex<Vec<Observer>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RecordedTable {
    fn recording(&self) -> MutexGuard<'_, Recording> {
        lock(&self.recording)
    }

    pub fn put(&self, records: impl IntoIterator<Item = ProcessRecord>) {
        let mut recording = self.recording();
        for record in records {
            recording.records.insert(record.pid, record);
        }
    }

    pub fn exit(&self, pids: impl IntoIterator<Item = i64>) {
        let mut recording = self.recording();
        for pid in pids {
            recording.records.remove(&pid);
        }
    }

    pub fn exit_after_snapshots(&self, pid: i64, snapshots: u64) {
        let mut recording = self.recording();
        let due = recording.snapshots + snapshots;
        recording.exits_at_snapshot.insert(pid, due);
    }

    pub fn make_immune(&self, immune: impl IntoIterator<Item = (i64, Signal)>) {
        self.recording().immune = immune.into_iter().collect();
    }

    pub fn fail(&self, failing: bool) {
        self.recording().failing = failing;
    }

    pub fn observe(&self, observer: impl Fn() + Send + 'static) {
        lock(&self.observers).push(Box::new(observer));
    }

    #[must_use]
    pub fn pids(&self) -> BTreeSet<i64> {
        self.recording().records.keys().copied().collect()
    }

    #[must_use]
    pub fn sent(&self) -> Vec<(i64, Signal)> {
        self.recording().sent.clone()
    }
}

impl Sealed for RecordedTable {}

impl ProcessTable for RecordedTable {
    fn snapshot(&self) -> Result<Vec<ProcessRecord>, ProcessTableError> {
        let records = {
            let mut recording = self.recording();
            if recording.failing {
                return Err(ProcessTableError);
            }
            recording.snapshots += 1;
            let taken = recording.snapshots;
            let due: Vec<i64> = recording
                .exits_at_snapshot
                .iter()
                .filter(|(_, at)| taken >= **at)
                .map(|(pid, _)| *pid)
                .collect();
            for pid in due {
                recording.exits_at_snapshot.remove(&pid);
                recording.records.remove(&pid);
            }
            recording.records.values().cloned().collect()
        };
        for observer in lock(&self.observers).iter() {
            observer();
        }
        Ok(records)
    }

    fn send(&self, process: &ProcessKey, signal: Signal) {
        let mut recording = self.recording();
        recording.sent.push((process.pid(), signal));
        if !recording.immune.contains(&(process.pid(), signal)) {
            recording.records.remove(&process.pid());
        }
    }
}
