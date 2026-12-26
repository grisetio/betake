use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use betake_adapter_protocol::types::{Dialog, Point, Tab};
use betake_adapter_protocol::{HoldId, StreamId, TabId};
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;

use crate::backend::{DialogKey, DownloadEnd, DownloadKey, FrameInfo, FrameKey, PageKey};
use crate::refusal::Refusal;
use crate::target::TOP_FRAME;
use crate::values::SETTLE_REQUEST_HOLD;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameRow {
    pub(crate) index: u32,
    pub(crate) key: FrameKey,
    pub(crate) parent: Option<u32>,
    pub(crate) url: String,
}

#[derive(Debug, Default)]
pub(crate) struct FrameTable {
    minted: u32,
    indices: HashMap<FrameKey, u32>,
    installs: HashMap<FrameKey, Arc<Mutex<()>>>,
}

impl FrameTable {
    pub(crate) fn sync(&mut self, listing: &[FrameInfo]) -> Vec<FrameRow> {
        let mut indices = HashMap::new();
        for info in listing {
            let index = match (&info.parent, self.indices.get(&info.frame)) {
                (None, _) => TOP_FRAME,
                (Some(_), Some(known)) if *known != TOP_FRAME => *known,
                (Some(_), Some(_) | None) => {
                    self.minted += 1;
                    self.minted
                }
            };
            indices.insert(info.frame.clone(), index);
        }
        let rows = listing
            .iter()
            .filter_map(|info| {
                let parent = match &info.parent {
                    None => None,
                    Some(parent) => Some(*indices.get(parent)?),
                };
                Some(FrameRow {
                    index: *indices.get(&info.frame)?,
                    key: info.frame.clone(),
                    parent,
                    url: info.url.clone(),
                })
            })
            .collect();
        self.indices = indices;
        self.installs
            .retain(|frame, _| self.indices.contains_key(frame));
        rows
    }

    pub(crate) fn install(&mut self, frame: &FrameKey) -> Arc<Mutex<()>> {
        Arc::clone(self.installs.entry(frame.clone()).or_default())
    }
}

#[derive(Debug)]
pub(crate) struct Requested {
    pub(crate) at: Instant,
    pub(crate) reported: bool,
}

#[derive(Debug)]
pub(crate) struct TabState {
    pub(crate) page: PageKey,
    pub(crate) url: String,
    pub(crate) title: String,
    pub(crate) frames: FrameTable,
    pub(crate) requests: HashMap<String, Requested>,
    pub(crate) dialog: Option<(DialogKey, Dialog)>,
    pub(crate) holds: BTreeSet<HoldId>,
    pub(crate) streams: BTreeSet<StreamId>,
    pub(crate) pointer: Option<(f64, f64)>,
    pub(crate) held: Option<Point>,
    pub(crate) downloads: Vec<DownloadKey>,
    pub(crate) closing: usize,
    pub(crate) paused: bool,
    pub(crate) framing: bool,
    changed: watch::Sender<u64>,
}

impl TabState {
    fn new(page: PageKey, url: String, title: String) -> Self {
        Self {
            page,
            url,
            title,
            frames: FrameTable::default(),
            requests: HashMap::new(),
            dialog: None,
            holds: BTreeSet::new(),
            streams: BTreeSet::new(),
            pointer: None,
            held: None,
            downloads: Vec::new(),
            closing: 0,
            paused: false,
            framing: false,
            changed: watch::Sender::new(0),
        }
    }

    pub(crate) fn touch(&self) {
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn watch(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn requests_holding(&self, now: Instant) -> usize {
        self.requests
            .values()
            .filter(|requested| now.saturating_duration_since(requested.at) < SETTLE_REQUEST_HOLD)
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Download {
    pub(crate) suggested: String,
    pub(crate) declared: Option<String>,
    pub(crate) end: Option<DownloadEnd>,
}

#[derive(Debug, Default)]
pub(crate) struct Tabs {
    tabs: HashMap<TabId, TabState>,
    pages: HashMap<PageKey, TabId>,
    withheld: HashMap<PageKey, (TabId, usize)>,
    downloads: HashMap<DownloadKey, Download>,
    ended: watch::Sender<u64>,
    minted: u64,
}

impl Tabs {
    pub(crate) fn open(
        &mut self,
        wanted: Option<TabId>,
        page: PageKey,
        url: String,
        title: String,
    ) -> Result<TabId, Refusal> {
        let tab = match wanted {
            Some(tab) if self.tabs.contains_key(&tab) => {
                return Err(Refusal::TabIdTaken(tab.as_str().to_owned()));
            }
            Some(tab) => tab,
            None => loop {
                self.minted += 1;
                let minted = TabId::new(format!("tab-{}", self.minted));
                if !self.tabs.contains_key(&minted) {
                    break minted;
                }
            },
        };
        self.pages.insert(page, tab.clone());
        self.tabs
            .insert(tab.clone(), TabState::new(page, url, title));
        Ok(tab)
    }

    pub(crate) fn close(&mut self, tab: &TabId) -> Option<TabState> {
        let state = self.tabs.remove(tab)?;
        self.pages.remove(&state.page);
        for download in &state.downloads {
            self.downloads.remove(download);
        }
        state.touch();
        Some(state)
    }

    pub(crate) fn close_page(&mut self, page: PageKey) -> Option<(TabId, TabState)> {
        let tab = self.pages.get(&page)?.clone();
        let state = self.close(&tab)?;
        Some((tab, state))
    }

    pub(crate) fn withhold_close(&mut self, page: PageKey, tab: TabId, closing: usize) {
        self.withheld.insert(page, (tab, closing));
    }

    pub(crate) fn end_withheld_close(&mut self, page: PageKey) -> Option<TabId> {
        let (_, closing) = self.withheld.get_mut(&page)?;
        *closing -= 1;
        if *closing > 0 {
            return None;
        }
        self.withheld.remove(&page).map(|(tab, _)| tab)
    }

    pub(crate) fn forget_withheld_close(&mut self, page: PageKey) {
        self.withheld.remove(&page);
    }

    pub(crate) fn drain(&mut self) -> Vec<(TabId, BTreeSet<StreamId>)> {
        self.pages.clear();
        self.downloads.clear();
        self.ended
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        let mut closed: Vec<_> = self
            .tabs
            .drain()
            .map(|(tab, state)| {
                state.touch();
                (tab, state.streams)
            })
            .collect();
        closed.extend(
            self.withheld
                .drain()
                .map(|(_, (tab, _))| (tab, BTreeSet::new())),
        );
        closed.sort_by(|(left, _), (right, _)| left.cmp(right));
        closed
    }

    pub(crate) fn get(&self, tab: &TabId) -> Result<&TabState, Refusal> {
        self.tabs.get(tab).ok_or(Refusal::TabNotFound)
    }

    pub(crate) fn get_mut(&mut self, tab: &TabId) -> Result<&mut TabState, Refusal> {
        self.tabs.get_mut(tab).ok_or(Refusal::TabNotFound)
    }

    pub(crate) fn of_page(&self, page: PageKey) -> Option<&TabId> {
        self.pages.get(&page)
    }

    pub(crate) fn on_page(&mut self, page: PageKey) -> Option<(TabId, &mut TabState)> {
        let tab = self.pages.get(&page)?.clone();
        let state = self.tabs.get_mut(&tab)?;
        Some((tab, state))
    }

    pub(crate) fn describe(&self, tab: &TabId) -> Result<Tab, Refusal> {
        let state = self.get(tab)?;
        Ok(Tab {
            tab_id: tab.clone(),
            url: state.url.clone(),
            title: state.title.clone(),
        })
    }

    pub(crate) fn release(&mut self, hold: HoldId) {
        for state in self.tabs.values_mut() {
            state.holds.remove(&hold);
        }
    }

    pub(crate) fn start_download(
        &mut self,
        page: PageKey,
        key: DownloadKey,
        download: Download,
    ) -> Option<TabId> {
        let tab = self.pages.get(&page)?.clone();
        let state = self.tabs.get_mut(&tab)?;
        if state.downloads.len() >= betake_core::downloads::MAX_PENDING_DOWNLOADS_PER_TAB
            || self.downloads.contains_key(&key)
        {
            return None;
        }
        state.downloads.push(key.clone());
        state.touch();
        self.downloads.insert(key, download);
        Some(tab)
    }

    pub(crate) fn end_download(&mut self, key: &DownloadKey, end: DownloadEnd) {
        if let Some(download) = self.downloads.get_mut(key)
            && download.end.is_none()
        {
            download.end = Some(end);
            self.ended
                .send_modify(|revision| *revision = revision.wrapping_add(1));
        }
    }

    pub(crate) fn download_ends(&self) -> watch::Receiver<u64> {
        self.ended.subscribe()
    }

    pub(crate) fn ended(&self, keys: &[DownloadKey]) -> bool {
        keys.iter().all(|key| {
            self.downloads
                .get(key)
                .is_none_or(|download| download.end.is_some())
        })
    }

    pub(crate) fn download(&self, key: &DownloadKey) -> Option<&Download> {
        self.downloads.get(key)
    }

    pub(crate) fn take_download(&mut self, key: &DownloadKey) -> Option<Download> {
        self.downloads.remove(key)
    }

    pub(crate) fn end_stream(&mut self, stream: StreamId) -> Option<PageKey> {
        self.tabs.values_mut().find_map(|state| {
            let idle = state.streams.remove(&stream) && state.streams.is_empty();
            if idle {
                state.framing = false;
            }
            idle.then_some(state.page)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(frame: &str, parent: Option<&str>) -> FrameInfo {
        FrameInfo {
            frame: FrameKey::new(frame),
            parent: parent.map(FrameKey::new),
            url: format!("https://lab.test/{frame}"),
        }
    }

    fn indices(rows: &[FrameRow]) -> Vec<(&str, u32, Option<u32>)> {
        rows.iter()
            .map(|row| (row.key.as_str(), row.index, row.parent))
            .collect()
    }

    #[test]
    fn a_frame_keeps_its_index_while_listed_and_a_gone_index_is_never_reused() {
        let mut table = FrameTable::default();

        let first = table.sync(&[
            info("top", None),
            info("a", Some("top")),
            info("b", Some("a")),
        ]);
        assert_eq!(
            indices(&first),
            [("top", 0, None), ("a", 1, Some(0)), ("b", 2, Some(1))]
        );

        let second = table.sync(&[info("top", None), info("b", Some("top"))]);
        assert_eq!(indices(&second), [("top", 0, None), ("b", 2, Some(0))]);

        let third = table.sync(&[info("top2", None), info("a", Some("top2"))]);
        assert_eq!(indices(&third), [("top2", 0, None), ("a", 3, Some(0))]);
    }

    #[test]
    fn a_frame_whose_parent_is_not_listed_is_left_out() {
        let mut table = FrameTable::default();

        let rows = table.sync(&[info("top", None), info("orphan", Some("gone"))]);

        assert_eq!(indices(&rows), [("top", 0, None)]);
    }

    #[test]
    fn a_minted_tab_id_skips_one_the_broker_chose() {
        let mut tabs = Tabs::default();
        let pages = crate::backend::PageKeys::default();
        let blank = || ("about:blank".to_owned(), String::new());

        let (url, title) = blank();
        tabs.open(Some(TabId::new("tab-1")), pages.next(), url, title)
            .unwrap();
        let (url, title) = blank();
        let minted = tabs.open(None, pages.next(), url, title).unwrap();
        let (url, title) = blank();
        let taken = tabs.open(Some(TabId::new("tab-1")), pages.next(), url, title);

        assert_eq!(minted.as_str(), "tab-2");
        assert_eq!(taken, Err(Refusal::TabIdTaken("tab-1".into())));
    }
}
