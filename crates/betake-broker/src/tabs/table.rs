use std::cell::RefCell;
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::rc::Rc;

use betake_core::{ErrorCode, SessionId, TabError, TabId, TabLimit, TabSpace};
use betake_protocol::{Object, Value};
use betake_registry::{Installed, Operation, TabUse};
use thiserror::Error;

use super::adapter::{Adapter, Opened};
use super::admission::Refusal;
use super::commands::{Aimed, aimed};
use super::kind::{AnyTab, Kind, Linked, OnEngine};
use crate::json::{integer, text};

type Pending = Rc<RefCell<BTreeMap<SessionId, usize>>>;

#[derive(Debug)]
pub struct Reservation {
    owner: SessionId,
    id: TabId,
    pending: Pending,
}

impl Reservation {
    pub const fn owner(&self) -> SessionId {
        self.owner
    }

    pub const fn id(&self) -> TabId {
        self.id
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut pending = self.pending.borrow_mut();
        let held = pending.get(&self.owner).copied().unwrap_or(0);
        match held.checked_sub(1).filter(|left| *left > 0) {
            Some(left) => pending.insert(self.owner, left),
            None => pending.remove(&self.owner),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ReserveError {
    #[error(transparent)]
    Tab(#[from] TabError),
    #[error("the broker has issued every tab id it can; restart it")]
    IdsExhausted,
}

impl ReserveError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Tab(error) => error.code(),
            Self::IdsExhausted => ErrorCode::TabLimitReached,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Gated {
    #[error(transparent)]
    Tab(#[from] TabError),
    #[error(transparent)]
    Refused(#[from] Refusal),
}

impl Gated {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Tab(error) => error.code(),
            Self::Refused(refusal) => refusal.code(),
        }
    }
}

struct Entry {
    owner: SessionId,
    tab: AnyTab,
    url: String,
    title: String,
}

impl Entry {
    fn live(&self) -> bool {
        self.tab.link().ended().is_none()
    }
}

pub struct TabTable {
    installed: Installed,
    space: TabSpace,
    limit: TabLimit,
    issued: u64,
    entries: Vec<Entry>,
    current: BTreeMap<SessionId, TabId>,
    pending: Pending,
}

impl TabTable {
    pub fn new(installed: Installed) -> Self {
        Self::limited(installed, TabLimit::WORKSPACE)
    }

    pub fn limited(installed: Installed, limit: TabLimit) -> Self {
        Self::issuing(installed, TabSpace::Browser, limit)
    }

    pub fn issuing(installed: Installed, space: TabSpace, limit: TabLimit) -> Self {
        Self {
            installed,
            space,
            limit,
            issued: 0,
            entries: Vec::new(),
            current: BTreeMap::new(),
            pending: Rc::default(),
        }
    }

    fn live(&self, owner: SessionId) -> impl DoubleEndedIterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.owner == owner && entry.live())
    }

    fn current_of(&self, owner: SessionId) -> Option<TabId> {
        let stored = self.current.get(&owner).copied();
        stored
            .filter(|id| self.live(owner).any(|entry| entry.tab.id() == *id))
            .or_else(|| self.live(owner).next_back().map(|entry| entry.tab.id()))
    }

    pub fn reserve(&mut self, owner: SessionId) -> Result<Reservation, ReserveError> {
        self.prune_ended();
        let pending = self.pending.borrow().get(&owner).copied().unwrap_or(0);
        let held = self.live(owner).count().saturating_add(pending);
        if !self.limit.admits(held) {
            return Err(TabError::LimitReached { limit: self.limit }.into());
        }
        let issued = self
            .issued
            .checked_add(1)
            .ok_or(ReserveError::IdsExhausted)?;
        let number = NonZeroU64::new(issued).ok_or(ReserveError::IdsExhausted)?;
        self.issued = issued;
        self.pending
            .borrow_mut()
            .insert(owner, pending.saturating_add(1));
        Ok(Reservation {
            owner,
            id: TabId::in_space(self.space, number),
            pending: Rc::clone(&self.pending),
        })
    }

    pub fn insert<K: Kind>(&mut self, opened: Opened<K>) -> Result<TabId, TabError> {
        let (reservation, tab, url, title) = opened.into_parts();
        if !Rc::ptr_eq(&reservation.pending, &self.pending) {
            return Err(TabError::ContextChanged);
        }
        let owner = reservation.owner();
        let id = tab.id();
        self.entries.push(Entry {
            owner,
            tab: K::wrap(tab),
            url,
            title,
        });
        self.current.insert(owner, id);
        drop(reservation);
        Ok(id)
    }

    pub fn current(&self, owner: SessionId) -> Option<TabId> {
        self.current_of(owner)
    }

    pub fn shown_of(&self, id: TabId) -> Option<(String, String)> {
        self.entries
            .iter()
            .find(|entry| entry.live() && entry.tab.id() == id)
            .map(|entry| (entry.url.clone(), entry.title.clone()))
    }

    pub fn find(&self, owner: SessionId, requested: Option<TabId>) -> Result<&AnyTab, TabError> {
        let id = requested
            .or_else(|| self.current_of(owner))
            .ok_or(TabError::NotFound)?;
        self.live(owner)
            .find(|entry| entry.tab.id() == id)
            .map(|entry| &entry.tab)
            .ok_or(TabError::NotFound)
    }

    pub fn gate(
        &self,
        owner: SessionId,
        operation: Operation,
        requested: Option<TabId>,
    ) -> Result<Option<Aimed>, Gated> {
        match operation.runs_on().tab {
            TabUse::Existing(_) => {
                let tab = self.find(owner, requested)?;
                Ok(aimed(operation, tab, self.installed)?)
            }
            TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Opens(_) => Ok(None),
        }
    }

    pub fn select(&mut self, owner: SessionId, id: TabId) -> Result<(), TabError> {
        self.find(owner, Some(id))?;
        self.current.insert(owner, id);
        Ok(())
    }

    pub fn shown(&mut self, id: TabId, url: String, title: String) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.tab.id() == id) {
            entry.url = url;
            entry.title = title;
        }
    }

    pub fn close(&mut self, owner: SessionId, id: TabId) -> Result<AnyTab, TabError> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.live() && entry.owner == owner && entry.tab.id() == id)
            .ok_or(TabError::NotFound)?;
        let entry = self.entries.remove(index);
        self.settle_current(owner);
        Ok(entry.tab)
    }

    pub fn forget(&mut self, owner: SessionId) -> Vec<AnyTab> {
        let (forgotten, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|entry| entry.owner == owner);
        self.entries = kept;
        self.current.remove(&owner);
        forgotten
            .into_iter()
            .filter(Entry::live)
            .map(|entry| entry.tab)
            .collect()
    }

    pub fn drop_adapter<K: Kind>(&mut self, adapter: &Rc<Adapter<K>>) -> Vec<TabId> {
        self.remove_where(|entry| entry.tab.belongs_to(adapter))
    }

    pub fn prune_ended(&mut self) -> Vec<TabId> {
        self.remove_where(|entry| !entry.live())
    }

    fn remove_where(&mut self, gone: impl Fn(&Entry) -> bool) -> Vec<TabId> {
        let (removed, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(gone);
        self.entries = kept;
        let mut owners: Vec<SessionId> = removed.iter().map(|entry| entry.owner).collect();
        owners.sort();
        owners.dedup();
        for owner in owners {
            self.settle_current(owner);
        }
        removed.iter().map(|entry| entry.tab.id()).collect()
    }

    fn settle_current(&mut self, owner: SessionId) {
        match self.current_of(owner) {
            Some(id) => self.current.insert(owner, id),
            None => self.current.remove(&owner),
        };
    }

    pub fn list(&self, owner: SessionId) -> Object {
        let current = self.current_of(owner);
        let tabs: Vec<Value> = self
            .live(owner)
            .map(|entry| {
                let mut tab = Object::new();
                tab.insert("tab_id", text(entry.tab.id().to_string()));
                tab.insert("url", text(entry.url.as_str()));
                tab.insert("title", text(entry.title.as_str()));
                tab.insert("current", Value::Bool(current == Some(entry.tab.id())));
                tab.insert("kind", text(entry.tab.kind().name()));
                tab.insert("engine", text(entry.tab.engine().name()));
                Value::Object(tab)
            })
            .collect();
        let count = i64::try_from(tabs.len()).unwrap_or(i64::MAX);
        let mut result = Object::new();
        result.insert("tabs", Value::Array(tabs));
        result.insert("count", integer(count));
        result.insert(
            "limit",
            integer(i64::try_from(self.limit.get()).unwrap_or(i64::MAX)),
        );
        result
    }
}
