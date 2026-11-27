use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use betake_webkit::protocol::network::{FrameId, LoaderId, RequestId};
use tokio::sync::watch;
use tokio::time::Instant;

const DOCUMENT_TYPES: usize = 16;
const PENDING_LOADS: usize = 64;
const RETARGET_GRACE: Duration = Duration::from_secs(10);

struct DocumentLoad {
    at: Instant,
    top: bool,
    url: String,
    frame: Option<FrameId>,
    loader: LoaderId,
    retargeted: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waited {
    Started,
    Idle,
    Pending,
}

#[derive(Default)]
pub(crate) struct Loads {
    pending: HashMap<RequestId, DocumentLoad>,
    pending_downloads: HashSet<String>,
    unconsumed_downloads: HashMap<String, Instant>,
    types: VecDeque<(String, String)>,
    frames: HashSet<FrameId>,
    changed: watch::Sender<u64>,
}

impl Loads {
    pub(crate) fn wake(&self) {
        self.touch();
    }

    fn touch(&self) {
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.pending.retain(|_, load| {
            load.retargeted
                .is_none_or(|at| now.saturating_duration_since(at) < RETARGET_GRACE)
        });
    }

    fn since(at: Instant, floor: Option<Instant>) -> bool {
        floor.is_none_or(|floor| at >= floor)
    }

    pub(crate) fn requested(
        &mut self,
        request: RequestId,
        loader: LoaderId,
        url: String,
        top: bool,
        frame: Option<FrameId>,
    ) {
        let at = Instant::now();
        self.prune();
        if !self.pending.contains_key(&request) && self.pending.len() >= PENDING_LOADS {
            let oldest = self
                .pending
                .iter()
                .min_by_key(|(_, load)| load.at)
                .map(|(request, _)| request.clone());
            if let Some(oldest) = oldest {
                self.pending.remove(&oldest);
            }
        }
        let load = self.pending.entry(request).or_insert(DocumentLoad {
            at,
            top,
            url: String::new(),
            frame: None,
            loader: loader.clone(),
            retargeted: None,
        });
        load.url = url;
        load.loader = loader;
        load.frame = frame;
        self.touch();
    }

    pub(crate) fn answered(&mut self, url: String, mime_type: String) {
        while self.types.len() >= DOCUMENT_TYPES {
            self.types.pop_front();
        }
        self.types.push_back((url, mime_type));
    }

    pub(crate) fn committed(&mut self, frame: FrameId, loader: &LoaderId, main: bool) {
        if main {
            self.frames.clear();
        }
        self.frames.insert(frame);
        self.pending.retain(|_, load| load.loader != *loader);
        self.prune();
        self.touch();
    }

    pub(crate) fn finished(&mut self, request: &RequestId) {
        if let Some(load) = self.pending.get_mut(request) {
            load.retargeted.get_or_insert_with(Instant::now);
        }
    }

    pub(crate) fn failed(&mut self, request: &RequestId, canceled: bool) {
        if canceled {
            self.finished(request);
        } else if self.pending.remove(request).is_some() {
            self.touch();
        }
    }

    pub(crate) fn download_created(&mut self, uuid: String, url: &str) -> Option<String> {
        self.pending_downloads.insert(uuid);
        self.touch();
        self.download_mime_type(url)
    }

    pub(crate) fn download_mime_type(&self, url: &str) -> Option<String> {
        self.types
            .iter()
            .rev()
            .find(|(answered, _)| answered == url)
            .map(|(_, mime_type)| mime_type.clone())
    }

    pub(crate) fn download_started(&mut self, uuid: &str) {
        self.pending_downloads.remove(uuid);
        self.unconsumed_downloads
            .insert(uuid.to_owned(), Instant::now());
        self.pending.retain(|_, load| load.retargeted.is_none());
        self.touch();
    }

    pub(crate) fn download_discarded(&mut self, uuid: &str) {
        let removed_pending = self.pending_downloads.remove(uuid);
        let removed_unconsumed = self.unconsumed_downloads.remove(uuid).is_some();
        if removed_pending || removed_unconsumed {
            self.touch();
        }
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn waited(&self, floor: Option<Instant>) -> Waited {
        let loading = !self.pending_downloads.is_empty()
            || self
                .pending
                .values()
                .any(|load| Self::since(load.at, floor));
        let started = self
            .unconsumed_downloads
            .values()
            .any(|at| Self::since(*at, floor));
        if started {
            Waited::Started
        } else if loading {
            Waited::Pending
        } else {
            Waited::Idle
        }
    }

    pub(crate) fn loading(&self, floor: Option<Instant>) -> Option<String> {
        self.pending
            .values()
            .filter(|load| load.top && load.retargeted.is_none() && Self::since(load.at, floor))
            .min_by_key(|load| load.at)
            .map(|load| load.url.clone())
    }
}

#[cfg(test)]
mod tests {
    use betake_webkit::protocol::network::{FrameId, LoaderId, RequestId};
    use tokio::time::Instant;

    use super::{Loads, Waited};

    #[test]
    fn a_retargeted_document_load_waits_for_its_download_and_lends_its_mime_type() {
        let mut loads = Loads::default();
        let floor = Some(Instant::now());
        assert_eq!(loads.waited(floor), Waited::Idle);
        let request = RequestId("R1".to_owned());
        let loader = LoaderId("L1".to_owned());
        loads.requested(
            request.clone(),
            loader,
            "http://127.0.0.1/report.pdf".to_owned(),
            true,
            Some(FrameId("F1".to_owned())),
        );
        loads.answered(
            "http://127.0.0.1/report.pdf".to_owned(),
            "application/pdf".to_owned(),
        );
        loads.failed(&request, true);
        assert_eq!(loads.waited(floor), Waited::Pending);
        assert_eq!(
            loads
                .download_created("D1".to_owned(), "http://127.0.0.1/report.pdf")
                .as_deref(),
            Some("application/pdf")
        );
        assert_eq!(loads.waited(floor), Waited::Pending);
        loads.download_started("D1");
        assert_eq!(loads.waited(floor), Waited::Started);
        loads.download_discarded("D1");
        assert_eq!(loads.waited(floor), Waited::Idle);
        loads.download_created("D2".to_owned(), "http://127.0.0.1/big.bin");
        assert_eq!(loads.waited(floor), Waited::Pending);
        loads.download_started("D2");
        assert_eq!(loads.waited(floor), Waited::Started);
    }
}
