use std::collections::BTreeMap;
use std::num::NonZeroU64;

use betake_core::{SessionId, TabError, TabId, TabLimit};
use betake_protocol::{Object, Value};
use betake_registry::{Installed, Operation};
use thiserror::Error;

use super::adapter::Opened;
use super::admission::Refusal;
use super::commands::{Aimed, aimed};
use super::kind::{AnyTab, Kind, OnEngine};
use crate::json::{integer, text};

#[derive(Debug, PartialEq, Eq)]
pub struct Minted(TabId);

impl Minted {
    pub const fn id(&self) -> TabId {
        self.0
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
    pub fn code(&self) -> betake_core::ErrorCode {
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

pub struct TabTable {
    installed: Installed,
    limit: TabLimit,
    issued: u64,
    entries: Vec<Entry>,
    current: BTreeMap<SessionId, TabId>,
}

impl TabTable {
    pub const fn new(installed: Installed) -> Self {
        Self {
            installed,
            limit: TabLimit::WORKSPACE,
            issued: 0,
            entries: Vec::new(),
            current: BTreeMap::new(),
        }
    }

    pub fn mint(&mut self, owner: SessionId) -> Result<Minted, TabError> {
        let owned = self
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .count();
        if !self.limit.admits(owned) {
            return Err(TabError::LimitReached { limit: self.limit });
        }
        self.issued = self.issued.saturating_add(1);
        let number = NonZeroU64::new(self.issued).unwrap_or(NonZeroU64::MAX);
        Ok(Minted(TabId::numbered(number)))
    }

    pub fn insert<K: Kind>(&mut self, owner: SessionId, opened: Opened<K>) -> TabId {
        let id = opened.tab.id();
        self.entries.push(Entry {
            owner,
            tab: K::wrap(opened.tab),
            url: opened.url,
            title: opened.title,
        });
        self.current.insert(owner, id);
        id
    }

    pub fn find(&self, owner: SessionId, requested: Option<TabId>) -> Result<&AnyTab, TabError> {
        let id = requested
            .or_else(|| self.current.get(&owner).copied())
            .ok_or(TabError::NotFound)?;
        self.entries
            .iter()
            .find(|entry| entry.owner == owner && entry.tab.id() == id)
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
            betake_registry::TabUse::Existing(_) => {
                let tab = self.find(owner, requested)?;
                Ok(aimed(operation, tab, self.installed)?)
            }
            betake_registry::TabUse::NoTab
            | betake_registry::TabUse::OwnTabs(_)
            | betake_registry::TabUse::Opens(_) => Ok(None),
        }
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
            .position(|entry| entry.owner == owner && entry.tab.id() == id)
            .ok_or(TabError::NotFound)?;
        let entry = self.entries.remove(index);
        if self.current.get(&owner) == Some(&id) {
            match self.entries.iter().rev().find(|entry| entry.owner == owner) {
                Some(next) => self.current.insert(owner, next.tab.id()),
                None => self.current.remove(&owner),
            };
        }
        Ok(entry.tab)
    }

    pub fn list(&self, owner: SessionId) -> Object {
        let current = self.current.get(&owner).copied();
        let tabs: Vec<Value> = self
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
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
