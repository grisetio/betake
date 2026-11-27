use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

use betake_cdp::protocol::network::{LoaderId, RequestId};
use betake_cdp::protocol::page::FrameId;
use tokio::sync::watch;
use tokio::time::Instant;

const DOCUMENT_TYPES: usize = 16;
const PENDING_LOADS: usize = 64;
const RETARGET_GRACE: Duration = Duration::from_secs(10);
const RETARGETED: &str = "net::ERR_ABORTED";

struct DocumentLoad {
    at: Instant,
    top: bool,
    url: String,
    frame: Option<FrameId>,
    loader: LoaderId,
    retargeted: Option<Instant>,
}

struct Requested {
    at: Instant,
    top: bool,
    url: String,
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
    navigations: HashMap<FrameId, Requested>,
    types: VecDeque<(String, String)>,
    frames: HashSet<FrameId>,
    began: Option<Instant>,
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

    pub(crate) fn navigation_requested(&mut self, frame: FrameId, url: String, top: bool) {
        if self
            .pending
            .values()
            .any(|load| load.frame.as_ref() == Some(&frame))
        {
            return;
        }
        self.navigations.entry(frame).or_insert(Requested {
            at: Instant::now(),
            top,
            url,
        });
        self.touch();
    }

    pub(crate) fn settled(&mut self, frame: &FrameId) {
        self.prune();
        if self.navigations.remove(frame).is_some() {
            self.touch();
        }
    }

    pub(crate) fn requested(
        &mut self,
        request: RequestId,
        loader: LoaderId,
        url: String,
        top: bool,
        frame: Option<FrameId>,
    ) {
        let asked = frame
            .as_ref()
            .and_then(|frame| self.navigations.remove(frame))
            .map(|requested| requested.at);
        let at = asked.unwrap_or_else(Instant::now);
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
        self.navigations.remove(&frame);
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

    pub(crate) fn failed(&mut self, request: &RequestId, error_text: &str) {
        if error_text == RETARGETED {
            self.finished(request);
        } else if self.pending.remove(request).is_some() {
            self.touch();
        }
    }

    pub(crate) fn forget(&mut self, request: &RequestId) {
        if self.pending.remove(request).is_some() {
            self.touch();
        }
    }

    pub(crate) fn download_began(&mut self, url: &str) -> Option<String> {
        self.began = Some(Instant::now());
        self.pending.retain(|_, load| load.retargeted.is_none());
        self.navigations.clear();
        self.touch();
        self.types
            .iter()
            .rev()
            .find(|(answered, _)| answered == url)
            .map(|(_, mime_type)| mime_type.clone())
    }

    pub(crate) fn owns(&self, frame: &FrameId) -> bool {
        self.frames.contains(frame)
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn waited(&self, floor: Option<Instant>) -> Waited {
        let loading = self
            .pending
            .values()
            .map(|load| load.at)
            .chain(self.navigations.values().map(|requested| requested.at))
            .any(|at| Self::since(at, floor));
        if self.began.is_some_and(|at| Self::since(at, floor)) {
            Waited::Started
        } else if loading {
            Waited::Pending
        } else {
            Waited::Idle
        }
    }

    pub(crate) fn loading(&self, floor: Option<Instant>) -> Option<String> {
        let loads = self
            .pending
            .values()
            .filter(|load| load.top && load.retargeted.is_none())
            .map(|load| (load.at, &load.url));
        let requested = self
            .navigations
            .values()
            .filter(|requested| requested.top)
            .map(|requested| (requested.at, &requested.url));
        loads
            .chain(requested)
            .filter(|(at, _)| Self::since(*at, floor))
            .min_by_key(|(at, _)| *at)
            .map(|(_, url)| url.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use betake_cdp::protocol::network::{LoaderId, RequestId};
    use betake_cdp::protocol::page::FrameId;
    use tokio::time::Instant;

    use super::{Loads, PENDING_LOADS, RETARGET_GRACE, Waited};

    fn ids(index: usize) -> (RequestId, LoaderId) {
        let id = format!("L{index}");
        (
            serde_json::from_value(serde_json::json!(id)).unwrap(),
            serde_json::from_value(serde_json::json!(id)).unwrap(),
        )
    }

    fn main() -> FrameId {
        FrameId::new("main")
    }

    #[test]
    fn a_requested_navigation_is_pending_until_its_document_commits() {
        let mut loads = Loads::default();
        let floor = Some(Instant::now());
        assert_eq!(loads.waited(floor), Waited::Idle);
        loads.navigation_requested(main(), "https://a.test/".to_owned(), true);
        assert_eq!(
            (loads.waited(floor), loads.loading(floor).as_deref()),
            (Waited::Pending, Some("https://a.test/"))
        );
        let (request, loader) = ids(1);
        loads.requested(
            request,
            loader.clone(),
            "https://a.test/".to_owned(),
            true,
            Some(main()),
        );
        loads.navigation_requested(main(), "https://a.test/".to_owned(), true);
        assert_eq!(loads.waited(floor), Waited::Pending);
        loads.committed(main(), &loader, true);
        assert_eq!(loads.waited(floor), Waited::Idle);
        assert!(loads.owns(&main()));

        loads.navigation_requested(main(), "https://a.test/#part".to_owned(), true);
        loads.settled(&main());
        assert_eq!(loads.waited(floor), Waited::Idle);
    }

    #[test]
    fn a_retargeted_load_is_pending_until_a_download_begins_and_lends_it_its_type() {
        let mut loads = Loads::default();
        let floor = Some(Instant::now());
        let (request, loader) = ids(2);
        loads.requested(
            request.clone(),
            loader,
            "https://a.test/r.pdf".to_owned(),
            true,
            Some(main()),
        );
        loads.answered(
            "https://a.test/r.pdf".to_owned(),
            "application/pdf".to_owned(),
        );
        loads.failed(&request, "net::ERR_ABORTED");
        assert_eq!(
            (loads.waited(floor), loads.loading(floor)),
            (Waited::Pending, None)
        );
        assert_eq!(
            loads.download_began("https://a.test/r.pdf").as_deref(),
            Some("application/pdf")
        );
        assert_eq!(loads.waited(floor), Waited::Started);
        assert_eq!(
            loads.waited(Some(Instant::now() + Duration::from_secs(1))),
            Waited::Idle
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_retargeted_load_no_download_claims_is_dropped_after_its_grace() {
        let mut loads = Loads::default();
        let (request, loader) = ids(3);
        loads.requested(
            request.clone(),
            loader,
            "https://a.test/empty".to_owned(),
            true,
            Some(main()),
        );
        loads.failed(&request, "net::ERR_ABORTED");
        loads.settled(&main());
        assert_eq!(loads.pending.len(), 1);
        tokio::time::advance(RETARGET_GRACE).await;
        loads.settled(&main());
        assert!(loads.pending.is_empty());
    }

    #[test]
    fn pending_loads_keep_only_the_newest() {
        let mut loads = Loads::default();
        for index in 0..PENDING_LOADS + 2 {
            let (request, loader) = ids(index);
            loads.requested(
                request,
                loader,
                format!("https://a.test/{index}"),
                false,
                None,
            );
        }
        assert_eq!(loads.pending.len(), PENDING_LOADS);
        assert!(!loads.pending.contains_key(&ids(0).0));
        assert!(loads.pending.contains_key(&ids(PENDING_LOADS + 1).0));
    }
}
