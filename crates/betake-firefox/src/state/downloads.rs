use std::collections::BTreeMap;

use super::standin::{
    Command, DownloadFailure, DownloadHandle, DownloadWait, Event, Finished, TabId,
};

pub const MAX_PENDING_DOWNLOADS_PER_TAB: usize = 8;
const REPORTED_TOO_LARGE: &str = "too_large";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    Announced(Event),
    Discarded(Command),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwaitPlan {
    Started,
    Ask { since_ms: u64, wait_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Slot(u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Session(u64);

#[derive(Debug)]
pub struct Pending {
    handle: DownloadHandle,
    filename: String,
    declared: String,
    slot: Slot,
    session: Session,
}

impl Pending {
    pub fn handle(&self) -> &DownloadHandle {
        &self.handle
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Failed(DownloadFailure),
    Stored { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    pub filename: String,
    pub declared: String,
    pub outcome: Outcome,
    pub discard: Option<Command>,
}

#[derive(Debug, Default)]
pub struct Downloads {
    pending: BTreeMap<TabId, Vec<Pending>>,
    awaited: BTreeMap<DownloadHandle, Slot>,
    finished: BTreeMap<Slot, Option<Finished>>,
    slots: u64,
    session: Session,
}

impl Downloads {
    pub fn started(
        &mut self,
        tab: &TabId,
        handle: DownloadHandle,
        filename: String,
        declared: String,
    ) -> Started {
        let pending = self.pending.entry(tab.clone()).or_default();
        if pending.len() >= MAX_PENDING_DOWNLOADS_PER_TAB {
            return Started::Discarded(Command::DownloadDiscard { download: handle });
        }
        self.slots += 1;
        let slot = Slot(self.slots);
        self.finished.insert(slot, None);
        self.awaited.insert(handle.clone(), slot);
        let download = Pending {
            handle,
            filename,
            declared,
            slot,
            session: self.session,
        };
        match pending
            .iter_mut()
            .find(|known| known.handle == download.handle)
        {
            Some(known) => {
                self.finished.remove(&known.slot);
                *known = download;
            }
            None => pending.push(download),
        }
        Started::Announced(Event::DownloadStarted {
            tab_id: tab.clone(),
        })
    }

    pub fn finished(&mut self, handle: &DownloadHandle, outcome: Finished) {
        let waiting = self
            .awaited
            .get(handle)
            .and_then(|slot| self.finished.get_mut(slot))
            .filter(|known| known.is_none());
        if let Some(waiting) = waiting {
            *waiting = Some(outcome);
        }
    }

    pub fn pending(&self, tab: &TabId) -> bool {
        self.pending.get(tab).is_some_and(|known| !known.is_empty())
    }

    pub fn await_plan(&self, tab: &TabId, since_ms: i64, timeout_ms: i64) -> AwaitPlan {
        if self.pending(tab) {
            return AwaitPlan::Started;
        }
        AwaitPlan::Ask {
            since_ms: since_ms.max(0).unsigned_abs(),
            wait_ms: timeout_ms.max(0).unsigned_abs(),
        }
    }

    pub fn awaited(&self, tab: &TabId, loading: Option<String>) -> DownloadWait {
        if self.pending(tab) {
            return DownloadWait {
                started: true,
                loading: None,
            };
        }
        DownloadWait {
            started: false,
            loading,
        }
    }

    pub fn take(&mut self, tab: &TabId) -> Vec<Pending> {
        self.pending.remove(tab).unwrap_or_default()
    }

    pub fn all_finished(&self, taken: &[Pending]) -> bool {
        taken
            .iter()
            .all(|download| matches!(self.finished.get(&download.slot), Some(Some(_))))
    }

    pub fn collect(&mut self, taken: Pending) -> Collected {
        if self.awaited.get(&taken.handle) == Some(&taken.slot) {
            self.awaited.remove(&taken.handle);
        }
        let current = taken.session == self.session;
        let outcome = match self.finished.remove(&taken.slot).flatten() {
            None => Outcome::Failed(DownloadFailure::Unfinished),
            Some(_) if !current => Outcome::Failed(DownloadFailure::Failed),
            Some(Finished {
                failure: Some(failure),
                ..
            }) if failure == REPORTED_TOO_LARGE => Outcome::Failed(DownloadFailure::TooLarge),
            Some(Finished {
                failure: Some(_), ..
            })
            | Some(Finished {
                failure: None,
                path: None,
            }) => Outcome::Failed(DownloadFailure::Failed),
            Some(Finished {
                failure: None,
                path: Some(path),
            }) => Outcome::Stored { path },
        };
        Collected {
            filename: taken.filename,
            declared: taken.declared,
            outcome,
            discard: current.then_some(Command::DownloadDiscard {
                download: taken.handle,
            }),
        }
    }

    pub fn reset(&mut self) {
        for download in self.pending.values().flatten() {
            self.finished.remove(&download.slot);
        }
        self.pending.clear();
        self.awaited.clear();
        self.session = Session(self.session.0 + 1);
    }
}
