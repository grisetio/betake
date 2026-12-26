use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;

use betake_adapter_protocol::{Bytes, ops, types};
use betake_artifacts::{ArtifactName, Downloads, Layout, StoreError, Wall as StoreWall};
use betake_core::downloads::{
    DOWNLOAD_FALLBACK_NAME, DOWNLOAD_FALLBACK_TYPE, DOWNLOAD_MAX_BYTES, DOWNLOADS_PER_TAKE,
    MAX_PENDING_DOWNLOADS_PER_TAB,
};
use betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS;
use betake_core::{BrowserGeneration, Deadline, SessionId, TabId};
use betake_protocol::{Object, Outcome, Value};

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::capture::store_wall;
use crate::convert::engine_tab;
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::InputRefusal;
use crate::json::{integer, text};

pub const LATE_DOWNLOADS_KEY: &str = "late_downloads";
const _: () = assert!(Downloads::MAX_BYTES == DOWNLOAD_MAX_BYTES as u64);
const LATE_DOWNLOAD_FINISH_MS: u64 = 10 * 60_000;

#[derive(Debug, Default)]
struct Window {
    depth: usize,
    unclaimed: Option<BrowserGeneration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unclaimed {
    tab: TabId,
    owner: Option<SessionId>,
    after: Option<String>,
    generation: BrowserGeneration,
}

#[derive(Debug, Default)]
pub struct DownloadClaims {
    windows: HashMap<TabId, Window>,
    actions: HashMap<(SessionId, TabId), String>,
    arrivals: HashMap<SessionId, Vec<(TabId, Object)>>,
    saved: HashMap<SessionId, Vec<Value>>,
    released: Vec<Unclaimed>,
}

impl DownloadClaims {
    pub fn remember_saved(&mut self, session: SessionId, outcome: &Outcome) {
        self.saved.remove(&session);
        let Outcome::Succeeded(result) = outcome else {
            return;
        };
        let mut saved = Vec::new();
        let mut collect = |result: &Object| {
            if let Some(Value::Array(downloads)) = result.get("downloads") {
                saved.extend(downloads.iter().filter(|entry| {
                    matches!(entry, Value::Object(file) if file.get("path").is_some())
                }).cloned());
            }
        };
        collect(result);
        if let Some(Value::Array(pages)) = result.get("pages") {
            for page in pages {
                if let Value::Object(page) = page {
                    collect(page);
                }
            }
        }
        if !saved.is_empty() {
            self.saved.insert(session, saved);
        }
    }

    pub fn acted(&mut self, session: SessionId, tab: TabId, command: String) {
        self.actions.insert((session, tab), command);
    }

    fn started(&mut self, tab: TabId, owner: Option<SessionId>, generation: BrowserGeneration) {
        if let Some(window) = self.windows.get_mut(&tab) {
            window.unclaimed.get_or_insert(generation);
            return;
        }
        self.release(tab, owner, generation);
    }

    fn release(&mut self, tab: TabId, owner: Option<SessionId>, generation: BrowserGeneration) {
        if self
            .released
            .iter()
            .any(|kept| kept.tab == tab && kept.generation == generation)
        {
            return;
        }
        let after = owner.and_then(|owner| self.actions.get(&(owner, tab)).cloned());
        self.released.push(Unclaimed {
            tab,
            owner,
            after,
            generation,
        });
    }

    fn enter(&mut self, tab: TabId) {
        self.windows.entry(tab).or_default().depth += 1;
    }

    fn leave(&mut self, tab: TabId, owner: Option<SessionId>) {
        let Some(window) = self.windows.get_mut(&tab) else {
            return;
        };
        window.depth = window.depth.saturating_sub(1);
        if window.depth == 0 {
            let unclaimed = window.unclaimed;
            self.windows.remove(&tab);
            if let Some(generation) = unclaimed {
                self.release(tab, owner, generation);
            }
        }
    }

    fn claim(&mut self, tab: TabId) {
        if let Some(window) = self.windows.get_mut(&tab) {
            window.unclaimed = None;
        }
    }

    fn has_room(&self, session: SessionId, tab: TabId) -> bool {
        self.arrivals.get(&session).map_or(0, |held| {
            held.iter().filter(|(kept, _)| *kept == tab).count()
        }) < MAX_PENDING_DOWNLOADS_PER_TAB
    }

    fn arrived(&mut self, session: SessionId, tab: TabId, entry: Object) {
        self.arrivals.entry(session).or_default().push((tab, entry));
    }

    pub fn deliver(&mut self, session: SessionId) -> Vec<(TabId, Object)> {
        self.arrivals.remove(&session).unwrap_or_default()
    }

    pub fn undeliver(&mut self, session: SessionId, entries: Vec<(TabId, Object)>) -> bool {
        if entries.is_empty() {
            return false;
        }
        let held = self.arrivals.entry(session).or_default();
        held.splice(0..0, entries);
        true
    }

    fn holds(&self, session: SessionId) -> bool {
        self.arrivals
            .get(&session)
            .is_some_and(|held| !held.is_empty())
    }

    pub fn forget_session(&mut self, session: SessionId) {
        self.arrivals.remove(&session);
        self.saved.remove(&session);
        self.actions.retain(|(owner, _), _| *owner != session);
    }

    pub fn forget_actions(&mut self) {
        self.actions.clear();
    }

    fn take_released(&mut self) -> Vec<Unclaimed> {
        std::mem::take(&mut self.released)
    }
}

fn lost_download() -> types::DownloadedFile {
    types::DownloadedFile {
        name: DOWNLOAD_FALLBACK_NAME.to_owned(),
        mime_type: DOWNLOAD_FALLBACK_TYPE.to_owned(),
        content: Bytes::new(),
        failure: Some(types::DownloadFailure::Failed),
    }
}

fn kept_downloads(
    taken: Option<Vec<types::DownloadedFile>>,
    same_browser: bool,
    closing: bool,
) -> Vec<types::DownloadedFile> {
    match taken {
        Some(downloads) if !downloads.is_empty() || same_browser => downloads,
        _ if closing => Vec::new(),
        _ => vec![lost_download()],
    }
}

pub fn late_downloads_value(entries: &[(TabId, Object)]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|(_, entry)| Value::Object(entry.clone()))
            .collect(),
    )
}

#[must_use]
pub struct CollectingDownloads {
    broker: Rc<Broker>,
    tab: TabId,
}

impl Drop for CollectingDownloads {
    fn drop(&mut self) {
        self.broker.close_download_windows(vec![self.tab]);
    }
}

impl Broker {
    pub fn store_wall(&self) -> StoreWall {
        store_wall(self.clock.wall())
    }

    pub fn write_artifact(
        &self,
        session: SessionId,
        content: &[u8],
        name: &str,
    ) -> Result<String, StoreError> {
        let name = ArtifactName::from_str(name).map_err(|_| StoreError::UnsafeArtifact)?;
        let path =
            self.stores
                .borrow_mut()
                .write_download(session, content, name, self.clock.wall())?;
        self.artifacts_stored();
        Ok(path.display().to_string())
    }

    pub fn store_download(&self, session: SessionId, download: types::DownloadedFile) -> Object {
        let mut entry = Object::new();
        let size = download.content.len();
        let failure = download
            .failure
            .or_else(|| (size > DOWNLOAD_MAX_BYTES).then_some(types::DownloadFailure::TooLarge));
        if failure.is_none()
            && let Ok(path) = self.write_artifact(session, &download.content, &download.name)
        {
            entry.insert("path", text(path));
            entry.insert("name", text(download.name));
            entry.insert("type", text(download.mime_type));
            entry.insert("size", integer(i64::try_from(size).unwrap_or(i64::MAX)));
            return entry;
        }
        entry.insert("name", text(download.name));
        entry.insert("type", text(download.mime_type));
        entry.insert(
            "error",
            text(failure.unwrap_or(types::DownloadFailure::Unstored).as_str()),
        );
        entry
    }

    pub fn absorb_downloads(&self) {
        let started = self.engine.inbox.take_downloads();
        if started.is_empty() {
            return;
        }
        let generation = self.lifecycle.borrow().generation();
        let tabs = self.tabs.borrow();
        let mut claims = self.claims.borrow_mut();
        for tab in started {
            if let Some(tab) = TabId::parse(tab.as_str()) {
                claims.started(tab, tabs.owner_of(tab), generation);
            }
        }
        if !claims.released.is_empty() {
            self.engine.inbox.wake();
        }
    }

    pub fn spawn_late_downloads(self: &Rc<Self>) {
        self.absorb_downloads();
        let released = self.claims.borrow_mut().take_released();
        for unclaimed in released {
            let broker = Rc::clone(self);
            self.late_downloads
                .spawn(async move { broker.store_late_downloads(unclaimed).await });
        }
    }

    async fn store_late_downloads(&self, unclaimed: Unclaimed) {
        let link = {
            let lifecycle = self.lifecycle.borrow();
            (lifecycle.generation() == unclaimed.generation)
                .then(|| lifecycle.engine().cloned())
                .flatten()
        };
        let Some(link) = link else {
            self.record_late_batch(&unclaimed, None);
            return;
        };
        let drained = self
            .drain_downloads(
                unclaimed.tab,
                &link,
                None,
                LATE_DOWNLOAD_FINISH_MS,
                |taken| {
                    self.record_late_batch(&unclaimed, Some(taken));
                },
            )
            .await;
        if drained.is_err() {
            self.record_late_batch(&unclaimed, None);
        }
    }

    fn record_late_batch(&self, unclaimed: &Unclaimed, taken: Option<Vec<types::DownloadedFile>>) {
        let Some(session) = unclaimed.owner else {
            return;
        };
        let same_browser = self.lifecycle.borrow().generation() == unclaimed.generation;
        let downloads = kept_downloads(taken, same_browser, *self.closing.borrow());
        for download in downloads {
            if !self.claims.borrow().has_room(session, unclaimed.tab) {
                return;
            }
            let mut entry = self.store_download(session, download);
            entry.insert("tab_id", text(unclaimed.tab.to_string()));
            if let Some(after) = &unclaimed.after {
                entry.insert("after", text(after.as_str()));
            }
            self.claims
                .borrow_mut()
                .arrived(session, unclaimed.tab, entry);
            self.engine.inbox.download_wait_changed.notify_waiters();
        }
    }

    pub fn collect_downloads_of(&self, session: SessionId, tab: TabId) {
        let Some(acting) = self.acting(session) else {
            return;
        };
        if !acting.collects || acting.windows.borrow().contains(&tab) {
            return;
        }
        self.absorb_downloads();
        acting.windows.borrow_mut().push(tab);
        self.claims.borrow_mut().enter(tab);
    }

    pub fn close_download_windows(self: &Rc<Self>, windows: Vec<TabId>) {
        self.absorb_downloads();
        {
            let tabs = self.tabs.borrow();
            let mut claims = self.claims.borrow_mut();
            for tab in windows {
                claims.leave(tab, tabs.owner_of(tab));
            }
        }
        self.spawn_late_downloads();
    }

    pub fn collect_tab_downloads(self: &Rc<Self>, tab: TabId) -> CollectingDownloads {
        self.absorb_downloads();
        self.claims.borrow_mut().enter(tab);
        CollectingDownloads {
            broker: Rc::clone(self),
            tab,
        }
    }

    async fn drain_downloads(
        &self,
        tab: TabId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        mut wait_ms: u64,
        mut receive: impl FnMut(Vec<types::DownloadedFile>),
    ) -> Result<(), EngineFailure> {
        let budget = Deadline::new(self.clock.monotonic(), wait_ms);
        for _ in 0..MAX_PENDING_DOWNLOADS_PER_TAB / DOWNLOADS_PER_TAKE {
            let batch = call(
                link,
                ops::TakeDownloads {
                    tab_id: engine_tab(tab),
                    timeout_ms: i64::try_from(wait_ms).unwrap_or(i64::MAX),
                },
                deadline,
            )
            .await?;
            let full = batch.len() == DOWNLOADS_PER_TAKE;
            receive(batch);
            if !full {
                break;
            }
            wait_ms = budget.remaining_ms(self.clock.monotonic());
        }
        Ok(())
    }

    pub async fn take_tab_downloads(
        &self,
        session: SessionId,
        tab: TabId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<Vec<Value>, EngineFailure> {
        self.absorb_downloads();
        self.claims.borrow_mut().claim(tab);
        let remaining = deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
            deadline.remaining_ms(self.clock.monotonic())
        });
        let mut entries = Vec::new();
        self.drain_downloads(tab, link, deadline, remaining / 2, |batch| {
            entries.extend(
                batch
                    .into_iter()
                    .map(|download| Value::Object(self.store_download(session, download))),
            );
        })
        .await?;
        Ok(entries)
    }

    pub async fn with_downloads(
        &self,
        session: SessionId,
        tab: TabId,
        link: &EngineLink,
        mut result: Object,
        action: bool,
    ) -> Result<Object, EngineFailure> {
        let downloads = self
            .take_tab_downloads(session, tab, link, self.current_deadline(session).as_ref())
            .await?;
        if downloads.is_empty() {
            return Ok(result);
        }
        result.insert("downloads", Value::Array(downloads));
        if action {
            result.insert("changed", Value::Bool(true));
        }
        Ok(result)
    }

    pub async fn wait_download(&self, session: SessionId) -> Result<Object, RequestFailure> {
        loop {
            let woken = self.engine.inbox.download_wait_changed.notified();
            if let Some(tab) = self.open_dialog_tab(session) {
                return Err(InputRefusal::OpenDialog(tab).into());
            }
            if let Some(saved) = self.claims.borrow_mut().saved.remove(&session) {
                let mut result = Object::new();
                result.insert("downloads", Value::Array(saved));
                return Ok(result);
            }
            if self.claims.borrow().holds(session) {
                return Ok(Object::new());
            }
            woken.await;
        }
    }

    pub fn deliver_downloads(&self, session: SessionId) -> Vec<(TabId, Object)> {
        self.claims.borrow_mut().deliver(session)
    }

    pub fn undeliver_downloads(&self, session: SessionId, entries: Vec<(TabId, Object)>) {
        if self.claims.borrow_mut().undeliver(session, entries) {
            self.engine.inbox.download_wait_changed.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> types::DownloadedFile {
        types::DownloadedFile {
            name: name.to_owned(),
            mime_type: "text/csv".to_owned(),
            content: Bytes::from_static(b"a,b"),
            failure: None,
        }
    }

    #[test]
    fn a_late_take_the_browser_failed_or_emptied_leaves_one_failed_download() {
        assert_eq!(vec![lost_download()], kept_downloads(None, true, false));
        assert_eq!(vec![lost_download()], kept_downloads(None, false, false));
        assert_eq!(
            vec![lost_download()],
            kept_downloads(Some(Vec::new()), false, false)
        );
        assert_eq!(
            Some(types::DownloadFailure::Failed),
            lost_download().failure
        );
        assert_eq!(DOWNLOAD_FALLBACK_NAME, lost_download().name);
        assert_eq!(DOWNLOAD_FALLBACK_TYPE, lost_download().mime_type);
    }

    #[test]
    fn a_late_take_keeps_what_it_got_and_records_nothing_while_the_broker_closes() {
        assert_eq!(
            vec![file("a.csv")],
            kept_downloads(Some(vec![file("a.csv")]), false, false)
        );
        assert!(kept_downloads(Some(Vec::new()), true, false).is_empty());
        assert!(kept_downloads(None, true, true).is_empty());
        assert!(kept_downloads(Some(Vec::new()), false, true).is_empty());
    }

    #[test]
    fn a_released_download_keeps_the_browser_generation_it_started_in() {
        let tab = TabId::parse("tab-1").expect("tab");
        let first = BrowserGeneration::INITIAL;
        let mut claims = DownloadClaims::default();
        claims.enter(tab);
        claims.started(tab, None, first);
        claims.started(tab, None, first.next());
        claims.leave(tab, None);
        claims.started(tab, None, first.next());

        let released: Vec<BrowserGeneration> = claims
            .take_released()
            .into_iter()
            .map(|unclaimed| unclaimed.generation)
            .collect();

        assert_eq!(vec![first, first.next()], released);
    }

    #[test]
    fn repeated_starts_for_the_same_tab_and_generation_release_once() {
        let first_tab = TabId::parse("tab-1").expect("tab");
        let second_tab = TabId::parse("tab-2").expect("tab");
        let first = BrowserGeneration::INITIAL;
        let second = first.next();
        let mut claims = DownloadClaims::default();
        claims.started(first_tab, None, first);
        claims.started(first_tab, None, first);
        claims.started(second_tab, None, first);
        claims.started(first_tab, None, second);

        let released: Vec<(TabId, BrowserGeneration)> = claims
            .take_released()
            .into_iter()
            .map(|unclaimed| (unclaimed.tab, unclaimed.generation))
            .collect();

        assert_eq!(
            vec![(first_tab, first), (second_tab, first), (first_tab, second),],
            released
        );
    }
}
