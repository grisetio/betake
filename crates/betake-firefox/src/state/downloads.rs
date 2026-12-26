use std::collections::BTreeMap;

use super::standin::{
    Command, DownloadFailure, DownloadHandle, DownloadWait, Event, Finished, TabId,
};

pub use betake_core::downloads::MAX_PENDING_DOWNLOADS_PER_TAB;
use betake_core::downloads::{DOWNLOADS_PER_TAKE, take_download_batch};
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

    pub fn take_batch(&mut self, tab: &TabId) -> Vec<Pending> {
        if let Some(pending) = self.pending.get_mut(tab)
            && pending.len() > DOWNLOADS_PER_TAKE
        {
            return take_download_batch(pending);
        }
        self.take(tab)
    }

    pub fn all_finished(&self, taken: &[Pending]) -> bool {
        taken
            .iter()
            .all(|download| matches!(self.finished.get(&download.slot), Some(Some(_))))
    }

    pub fn ended(&self, taken: &[Pending]) -> bool {
        taken
            .iter()
            .any(|download| download.session != self.session)
    }

    pub fn collect(&mut self, taken: Pending) -> Collected {
        self.collected(taken, false)
    }

    pub fn collect_lost(&mut self, taken: Pending) -> Collected {
        self.collected(taken, true)
    }

    fn collected(&mut self, taken: Pending, lost: bool) -> Collected {
        if self.awaited.get(&taken.handle) == Some(&taken.slot) {
            self.awaited.remove(&taken.handle);
        }
        let current = taken.session == self.session;
        let alive = current && !lost;
        let outcome = match self.finished.remove(&taken.slot).flatten() {
            None if !alive => Outcome::Failed(DownloadFailure::Failed),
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
            discard: alive.then_some(Command::DownloadDiscard {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn started(downloads: &mut Downloads, tab: &TabId, handle: &str) {
        let announced = downloads.started(
            tab,
            DownloadHandle::new(handle),
            "report.csv".to_owned(),
            "text/csv".to_owned(),
        );
        assert!(matches!(announced, Started::Announced(_)));
    }

    #[test]
    fn a_full_tab_hands_over_every_pending_file_in_two_batches() {
        let tab = TabId::new("tab-1");
        let mut downloads = Downloads::default();
        for index in 0..8 {
            started(&mut downloads, &tab, &index.to_string());
        }
        for start in [0, 4] {
            let batch = downloads.take_batch(&tab);
            assert_eq!(4, batch.len());
            for (offset, item) in batch.into_iter().enumerate() {
                assert_eq!((start + offset).to_string(), item.handle().as_str());
                downloads.collect(item);
            }
        }
        assert!(!downloads.pending(&tab));
        assert!(downloads.finished.is_empty());
    }

    #[test]
    fn a_download_the_browser_lost_before_it_finished_failed_and_is_not_discarded() {
        let tab = TabId::new("tab-1");
        let mut downloads = Downloads::default();
        started(&mut downloads, &tab, "1");
        started(&mut downloads, &tab, "2");
        downloads.finished(
            &DownloadHandle::new("1"),
            Finished {
                path: Some("/d/download-1".to_owned()),
                failure: None,
            },
        );
        let mut taken = downloads.take(&tab).into_iter();

        let stored = downloads.collect_lost(taken.next().unwrap());
        let unfinished = downloads.collect_lost(taken.next().unwrap());

        assert_eq!(
            Outcome::Stored {
                path: "/d/download-1".to_owned()
            },
            stored.outcome
        );
        assert_eq!(None, stored.discard);
        assert_eq!(
            Collected {
                filename: "report.csv".to_owned(),
                declared: "text/csv".to_owned(),
                outcome: Outcome::Failed(DownloadFailure::Failed),
                discard: None,
            },
            unfinished
        );
    }

    #[test]
    fn a_take_from_an_ended_session_is_known_before_its_downloads_finish() {
        let tab = TabId::new("tab-1");
        let mut downloads = Downloads::default();
        started(&mut downloads, &tab, "1");
        let taken = downloads.take(&tab);
        assert!(!downloads.ended(&taken));

        downloads.reset();

        assert!(downloads.ended(&taken));
        assert!(!downloads.all_finished(&taken));
        let collected = downloads.collect(taken.into_iter().next().unwrap());
        assert_eq!(Outcome::Failed(DownloadFailure::Failed), collected.outcome);
        assert_eq!(None, collected.discard);
    }
}
