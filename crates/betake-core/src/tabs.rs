use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use crate::error_code::{Coded, ErrorCode};
use crate::ids::TabId;
use crate::session::SessionId;
use crate::tab::{TabError, TabKind, TabLimit};
use crate::tab_slot::{Page, TabSlot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownTab {
    pub id: TabId,
    pub page: Page,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Owned,
    Temporary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabRecord {
    pub id: TabId,
    pub owner: SessionId,
    pub kind: TabKind,
    pub role: Role,
    pub slot: TabSlot,
}

impl TabRecord {
    pub fn shown(&self) -> ShownTab {
        ShownTab {
            id: self.id,
            page: Page {
                url: self.slot.url().to_owned(),
                title: self.slot.title().to_owned(),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupLimitWarning {
    pub owner: SessionId,
    pub tab: TabId,
    pub opener: TabId,
    pub limit: TabLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    Ignored,
    Adopted,
    Close { warning: Option<PopupLimitWarning> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    Found(ShownTab),
    AwaitClose(TabId),
    Create,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LocateError<E> {
    #[error(transparent)]
    Tab(TabError),
    #[error(transparent)]
    Replacement(E),
}

impl<E: Coded> LocateError<E> {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Tab(error) => error.code(),
            Self::Replacement(error) => error.code(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TableId(u64);

impl TableId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reservation {
    table: TableId,
    owner: SessionId,
    number: NonZeroU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignment {
    Assigned,
    ClosedFirst,
    Reset { close_page: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    Ready(ShownTab),
    Reopen { url: String, kind: TabKind },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub tab: ShownTab,
    pub current: bool,
    pub loaded: bool,
    pub kind: TabKind,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    pub owner: SessionId,
    pub tab: ShownTab,
    pub current: bool,
    pub kind: TabKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshots {
    AwaitCloses,
    Ready(Vec<TabSnapshot>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconciled {
    Temporary,
    Closed {
        owner: SessionId,
        current: TabId,
        current_changed: bool,
    },
    NeedsReplacement {
        owner: SessionId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabClosed<E> {
    pub tab: TabId,
    pub owner: Option<SessionId>,
    pub current: Option<TabId>,
    pub replacement_created: bool,
    pub current_changed: bool,
    pub replacement_error: Option<E>,
}

impl<E> TabClosed<E> {
    pub fn reconciled(tab: TabId, reconciled: Reconciled) -> Option<Self> {
        match reconciled {
            Reconciled::Temporary => Some(Self {
                tab,
                owner: None,
                current: None,
                replacement_created: false,
                current_changed: false,
                replacement_error: None,
            }),
            Reconciled::Closed {
                owner,
                current,
                current_changed,
            } => Some(Self {
                tab,
                owner: Some(owner),
                current: Some(current),
                replacement_created: false,
                current_changed,
                replacement_error: None,
            }),
            Reconciled::NeedsReplacement { .. } => None,
        }
    }

    pub const fn replaced(tab: TabId, owner: SessionId, replacement: TabId) -> Self {
        Self {
            tab,
            owner: Some(owner),
            current: Some(replacement),
            replacement_created: true,
            current_changed: false,
            replacement_error: None,
        }
    }

    pub const fn unreplaced(tab: TabId, owner: SessionId, error: E) -> Self {
        Self {
            tab,
            owner: Some(owner),
            current: None,
            replacement_created: false,
            current_changed: false,
            replacement_error: Some(error),
        }
    }
}

#[derive(Debug)]
pub struct Tabs<E> {
    id: TableId,
    limit: TabLimit,
    accepting: bool,
    records: Vec<TabRecord>,
    owned: Vec<(SessionId, Vec<TabId>)>,
    current: BTreeMap<SessionId, TabId>,
    pending: BTreeMap<NonZeroU64, (SessionId, Role)>,
    next_reservation: NonZeroU64,
    expected_closes: BTreeSet<TabId>,
    closed_before_recording: BTreeSet<TabId>,
    external_closes: BTreeSet<TabId>,
    replacement_failures: Vec<(SessionId, E)>,
    close_failures: BTreeMap<TabId, (SessionId, E)>,
}

impl<E: Clone> Tabs<E> {
    pub fn new(limit: TabLimit) -> Self {
        Self {
            id: TableId::next(),
            limit,
            accepting: false,
            records: Vec::new(),
            owned: Vec::new(),
            current: BTreeMap::new(),
            pending: BTreeMap::new(),
            next_reservation: NonZeroU64::MIN,
            expected_closes: BTreeSet::new(),
            closed_before_recording: BTreeSet::new(),
            external_closes: BTreeSet::new(),
            replacement_failures: Vec::new(),
            close_failures: BTreeMap::new(),
        }
    }

    pub const fn limit(&self) -> TabLimit {
        self.limit
    }

    pub const fn accepting(&self) -> bool {
        self.accepting
    }

    pub fn records(&self) -> &[TabRecord] {
        &self.records
    }

    pub fn owned(&self) -> &[(SessionId, Vec<TabId>)] {
        &self.owned
    }

    pub const fn current_tabs(&self) -> &BTreeMap<SessionId, TabId> {
        &self.current
    }

    pub fn reservations(&self) -> BTreeMap<SessionId, NonZeroUsize> {
        let mut counts = BTreeMap::new();
        for &(owner, role) in self.pending.values() {
            if role == Role::Owned {
                counts
                    .entry(owner)
                    .and_modify(|count: &mut NonZeroUsize| *count = count.saturating_add(1))
                    .or_insert(NonZeroUsize::MIN);
            }
        }
        counts
    }

    pub fn reserved(&self, owner: SessionId) -> usize {
        self.pending
            .values()
            .filter(|&&entry| entry == (owner, Role::Owned))
            .count()
    }

    pub const fn expected_closes(&self) -> &BTreeSet<TabId> {
        &self.expected_closes
    }

    pub const fn closed_before_recording(&self) -> &BTreeSet<TabId> {
        &self.closed_before_recording
    }

    pub const fn external_closes(&self) -> &BTreeSet<TabId> {
        &self.external_closes
    }

    pub fn replacement_failures(&self) -> &[(SessionId, E)] {
        &self.replacement_failures
    }

    pub const fn close_failures(&self) -> &BTreeMap<TabId, (SessionId, E)> {
        &self.close_failures
    }

    pub fn open(&mut self) {
        self.accepting = true;
    }

    pub fn page_opened(&mut self, tab: ShownTab, opener: Option<TabId>, kind: TabKind) -> Opened {
        if !self.accepting || self.closed_before_recording.remove(&tab.id) {
            return Opened::Ignored;
        }
        let parent = opener.and_then(|opener| self.record(opener).map(|record| (opener, record)));
        let Some((opener, parent)) = parent else {
            self.expected_closes.insert(tab.id);
            return Opened::Close { warning: None };
        };
        let owner = parent.owner;
        if parent.role == Role::Temporary || parent.kind != kind {
            self.expected_closes.insert(tab.id);
            return Opened::Close { warning: None };
        }
        if !self.limit.admits(self.owned_count(owner)) {
            self.expected_closes.insert(tab.id);
            return Opened::Close {
                warning: Some(PopupLimitWarning {
                    owner,
                    tab: tab.id,
                    opener,
                    limit: self.limit,
                }),
            };
        }
        self.insert_owned(owner, tab, kind);
        Opened::Adopted
    }

    pub fn locate(
        &mut self,
        owner: SessionId,
        requested: Option<TabId>,
    ) -> Result<Located, LocateError<E>> {
        if let Some(requested) = requested {
            return self.locate_requested(owner, requested);
        }
        let mut current = self.current.get(&owner).copied();
        if let Some(id) = current {
            let pending = self.external_closes.contains(&id);
            match self.record(id) {
                Some(record) if record.owner == owner => {
                    if !pending {
                        return Ok(Located::Found(record.shown()));
                    }
                }
                Some(_) | None if !pending => current = None,
                Some(_) | None => {}
            }
        }
        if let Some(id) = current {
            return Ok(Located::AwaitClose(id));
        }
        match self.owned_ids(owner).last().copied() {
            Some(last) => Ok(self.found_or_await(owner, last)),
            None => match self.replacement_failure(owner) {
                Some(error) => Err(LocateError::Replacement(error)),
                None => Ok(Located::Create),
            },
        }
    }

    pub fn locate_to_create(&mut self, owner: SessionId) -> Result<Located, LocateError<E>> {
        if let Some(id) = self.current.get(&owner).copied()
            && let Some(record) = self.record(id).filter(|record| record.owner == owner)
        {
            return Ok(if self.external_closes.contains(&id) {
                Located::AwaitClose(id)
            } else {
                Located::Found(record.shown())
            });
        }
        match self.owned_ids(owner).last().copied() {
            Some(last) => Ok(self.found_or_await(owner, last)),
            None => match self.replacement_failure(owner) {
                Some(error) => Err(LocateError::Replacement(error)),
                None => Ok(Located::Create),
            },
        }
    }

    pub fn reserve(&mut self, owner: SessionId) -> Result<Reservation, TabError> {
        if !self.accepting {
            return Err(TabError::ContextChanged);
        }
        if !self.limit.admits(self.owned_count(owner)) {
            return Err(TabError::LimitReached { limit: self.limit });
        }
        Ok(self.hold(owner, Role::Owned))
    }

    pub fn admit_temporary(&mut self, owner: SessionId) -> Result<Reservation, TabError> {
        if !self.accepting {
            return Err(TabError::ContextChanged);
        }
        Ok(self.hold(owner, Role::Temporary))
    }

    pub fn creation_failed(&mut self, reservation: Reservation) {
        self.release(&reservation);
    }

    pub fn assign(&mut self, reservation: Reservation, tab: ShownTab, kind: TabKind) -> Assignment {
        if reservation.table != self.id {
            return Assignment::Reset { close_page: true };
        }
        let closed = self.closed_before_recording.remove(&tab.id);
        let Some((owner, role)) = self.release(&reservation) else {
            return Assignment::Reset {
                close_page: !closed,
            };
        };
        if closed {
            return Assignment::ClosedFirst;
        }
        match role {
            Role::Owned => {
                let id = tab.id;
                self.insert_owned(owner, tab, kind);
                self.current.insert(owner, id);
            }
            Role::Temporary => self.records.push(TabRecord {
                id: tab.id,
                owner,
                kind,
                role,
                slot: TabSlot::opened(tab.page),
            }),
        }
        Assignment::Assigned
    }

    pub fn assignment_failed(&mut self, reservation: Reservation, tab: TabId) -> bool {
        if reservation.table != self.id {
            return true;
        }
        let closed = self.closed_before_recording.remove(&tab);
        self.release(&reservation);
        !closed
    }

    pub fn release_temporary(&mut self, tab: TabId) -> bool {
        let temporary = self
            .record(tab)
            .is_some_and(|record| record.role == Role::Temporary);
        if temporary {
            self.expected_closes.insert(tab);
        }
        temporary
    }

    pub fn temporary_closed(&mut self, tab: TabId) {
        self.remove_record(tab);
        self.expected_closes.remove(&tab);
    }

    pub fn expect_close(&mut self, tab: TabId) {
        self.expected_closes.insert(tab);
    }

    pub fn close_settled(&mut self, tab: TabId) {
        self.expected_closes.remove(&tab);
    }

    pub fn page_close_is_expected(&self, tab: TabId) -> bool {
        self.expected_closes.contains(&tab)
    }

    pub fn load(&self, owner: SessionId, tab: TabId) -> Result<Load, TabError> {
        let record = self
            .record(tab)
            .filter(|record| record.owner == owner)
            .ok_or(TabError::NotFound)?;
        if record.slot.has_page() {
            return Ok(Load::Ready(record.shown()));
        }
        if !self.accepting {
            return Err(TabError::ContextChanged);
        }
        Ok(Load::Reopen {
            url: record.slot.last_url().to_owned(),
            kind: record.kind,
        })
    }

    pub fn reopened(&mut self, tab: TabId, opened: Page) {
        if let Some(record) = self.record_mut(tab) {
            record.slot.reopen(opened);
        }
    }

    pub fn settle(&mut self, tab: TabId) {
        if let Some(record) = self.record_mut(tab) {
            record.slot.settle();
        }
    }

    pub fn abandon(&mut self, tab: TabId) -> bool {
        self.record_mut(tab)
            .is_some_and(|record| record.slot.abandon())
    }

    pub fn record_navigation(&mut self, owner: SessionId, tab: ShownTab) -> Result<(), TabError> {
        let record = self
            .record_mut(tab.id)
            .filter(|record| record.owner == owner)
            .ok_or(TabError::NotFound)?;
        record.slot.record_navigation(tab.page);
        Ok(())
    }

    pub fn navigated(&mut self, tab: TabId, url: &str) {
        if let Some(record) = self.record_mut(tab) {
            record.slot.navigated(url);
        }
    }

    pub fn is_public(&self, owner: SessionId, tab: TabId) -> bool {
        self.record(tab)
            .is_some_and(|record| record.owner == owner && record.kind == TabKind::SignedIn)
    }

    pub fn current_tab(&self, owner: SessionId) -> Option<TabId> {
        self.current.get(&owner).copied()
    }

    pub fn owner_of(&self, tab: TabId) -> Option<SessionId> {
        self.record(tab).map(|record| record.owner)
    }

    pub fn make_current(&mut self, owner: SessionId, tab: TabId) {
        self.current.insert(owner, tab);
    }

    pub fn listed(&self, owner: SessionId) -> Vec<Listed> {
        let current = self.current_tab(owner);
        self.owned_ids(owner)
            .iter()
            .filter_map(|&id| self.record(id))
            .map(|record| Listed {
                tab: record.shown(),
                current: Some(record.id) == current,
                loaded: record.slot.has_page(),
                kind: record.kind,
                stale: record.slot.is_stale(),
            })
            .collect()
    }

    pub fn refreshed(&mut self, tab: TabId, shown: Page) {
        if let Some(record) = self.record_mut(tab) {
            record.slot.refreshed(shown);
        }
    }

    pub fn snapshots(&self) -> Result<Snapshots, E> {
        if !self.external_closes.is_empty() {
            return Ok(Snapshots::AwaitCloses);
        }
        if let Some((_, error)) = self.replacement_failures.first() {
            return Err(error.clone());
        }
        Ok(Snapshots::Ready(
            self.records
                .iter()
                .filter(|record| record.slot.has_page() && record.role == Role::Owned)
                .map(|record| TabSnapshot {
                    owner: record.owner,
                    tab: record.shown(),
                    current: self.current.get(&record.owner) == Some(&record.id),
                    kind: record.kind,
                })
                .collect(),
        ))
    }

    pub fn clear(&mut self) -> Vec<(SessionId, Vec<TabId>)> {
        self.accepting = false;
        self.records.clear();
        self.current.clear();
        self.clear_pending();
        std::mem::take(&mut self.owned)
    }

    pub fn suspend(&mut self) {
        self.accepting = false;
        self.records.retain(|record| record.role == Role::Owned);
        for record in &mut self.records {
            record.slot.unload();
        }
        self.clear_pending();
    }

    pub fn remembered(&self) -> Vec<(SessionId, Vec<TabId>)> {
        self.owned
            .iter()
            .filter(|(_, ids)| !ids.is_empty())
            .cloned()
            .collect()
    }

    pub fn loaded_workspaces(&self) -> BTreeSet<SessionId> {
        self.records
            .iter()
            .filter(|record| record.slot.has_page() && record.role == Role::Owned)
            .map(|record| record.owner)
            .collect()
    }

    pub fn workspace_tab_ids(&self, owner: SessionId) -> &[TabId] {
        self.owned_ids(owner)
    }

    pub fn session_tab_ids(&self, owner: SessionId) -> Vec<TabId> {
        self.records
            .iter()
            .filter(|record| record.owner == owner && record.slot.has_page())
            .map(|record| record.id)
            .collect()
    }

    pub fn reclaimable(&self, owner: SessionId) -> Vec<TabId> {
        self.owned_ids(owner)
            .iter()
            .copied()
            .filter(|id| {
                self.record(*id)
                    .is_some_and(|record| record.slot.has_page())
                    && !self.external_closes.contains(id)
            })
            .collect()
    }

    pub fn unloaded(&mut self, tab: TabId) {
        if let Some(record) = self.record_mut(tab) {
            record.slot.unload();
        }
    }

    pub fn forget(&mut self, owner: SessionId) {
        if let Some(index) = self.owned.iter().position(|(id, _)| *id == owner) {
            let (_, ids) = self.owned.remove(index);
            self.records.retain(|record| !ids.contains(&record.id));
        }
        self.records.retain(|record| record.owner != owner);
        self.current.remove(&owner);
        self.pending.retain(|_, (entry, _)| *entry != owner);
        self.replacement_failures.retain(|(id, _)| *id != owner);
        self.close_failures.retain(|_, (id, _)| *id != owner);
    }

    pub fn begin_external_close(&mut self, tab: TabId) -> bool {
        if !self.accepting
            || self.expected_closes.contains(&tab)
            || self.external_closes.contains(&tab)
        {
            return false;
        }
        let Some(record) = self.record(tab) else {
            self.closed_before_recording.insert(tab);
            return false;
        };
        if !record.slot.has_page() {
            return false;
        }
        self.external_closes.insert(tab);
        true
    }

    pub fn pending_close(&self, tab: TabId) -> bool {
        self.external_closes.contains(&tab)
    }

    pub fn external_close_finished(&mut self, tab: TabId) {
        self.external_closes.remove(&tab);
    }

    pub fn replacement_failed(&mut self, owner: SessionId, tab: TabId, error: E) {
        match self
            .replacement_failures
            .iter_mut()
            .find(|(id, _)| *id == owner)
        {
            Some((_, kept)) => *kept = error.clone(),
            None => self.replacement_failures.push((owner, error.clone())),
        }
        self.close_failures.insert(tab, (owner, error));
    }

    pub fn begin_close(&mut self, owner: SessionId, tab: TabId) -> Result<bool, TabError> {
        let record = self
            .record(tab)
            .filter(|record| record.role == Role::Owned && record.owner == owner)
            .ok_or(TabError::NotFound)?;
        let loaded = record.slot.has_page();
        self.expected_closes.insert(tab);
        Ok(loaded)
    }

    pub fn reconcile_closed(
        &mut self,
        tab: TabId,
        expected_owner: Option<SessionId>,
    ) -> Option<Reconciled> {
        let record = self
            .record(tab)
            .filter(|record| expected_owner.is_none_or(|owner| record.owner == owner))?;
        let (owner, role) = (record.owner, record.role);
        self.remove_record(tab);
        if role == Role::Temporary {
            return Some(Reconciled::Temporary);
        }
        let previous = self.current_tab(owner);
        self.remove_owned_id(owner, tab);
        Some(match self.current_tab(owner) {
            Some(current) if !self.owned_ids(owner).is_empty() => Reconciled::Closed {
                owner,
                current,
                current_changed: Some(current) != previous,
            },
            Some(_) | None => Reconciled::NeedsReplacement { owner },
        })
    }

    fn locate_requested(
        &self,
        owner: SessionId,
        requested: TabId,
    ) -> Result<Located, LocateError<E>> {
        let pending = self.external_closes.contains(&requested);
        match self.record(requested) {
            None if pending => Ok(Located::AwaitClose(requested)),
            None => match self.close_failures.get(&requested) {
                Some((failed_owner, error)) if *failed_owner == owner => {
                    Err(LocateError::Replacement(error.clone()))
                }
                Some(_) | None => Err(LocateError::Tab(TabError::NotFound)),
            },
            Some(record) if record.owner != owner || record.role == Role::Temporary => {
                Err(LocateError::Tab(TabError::NotFound))
            }
            Some(_) if pending => Ok(Located::AwaitClose(requested)),
            Some(record) => Ok(Located::Found(record.shown())),
        }
    }

    fn found_or_await(&mut self, owner: SessionId, last: TabId) -> Located {
        if self.external_closes.contains(&last) {
            return Located::AwaitClose(last);
        }
        self.current.insert(owner, last);
        self.record(last)
            .map_or(Located::AwaitClose(last), |record| {
                Located::Found(record.shown())
            })
    }

    fn replacement_failure(&self, owner: SessionId) -> Option<E> {
        self.replacement_failures
            .iter()
            .find(|(id, _)| *id == owner)
            .map(|(_, error)| error.clone())
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.expected_closes.clear();
        self.closed_before_recording.clear();
        self.external_closes.clear();
        self.replacement_failures.clear();
        self.close_failures.clear();
    }

    fn record(&self, tab: TabId) -> Option<&TabRecord> {
        self.records.iter().find(|record| record.id == tab)
    }

    fn record_mut(&mut self, tab: TabId) -> Option<&mut TabRecord> {
        self.records.iter_mut().find(|record| record.id == tab)
    }

    fn remove_record(&mut self, tab: TabId) {
        self.records.retain(|record| record.id != tab);
    }

    fn owned_ids(&self, owner: SessionId) -> &[TabId] {
        self.owned
            .iter()
            .find(|(id, _)| *id == owner)
            .map_or(&[], |(_, ids)| ids.as_slice())
    }

    fn owned_count(&self, owner: SessionId) -> usize {
        self.owned_ids(owner)
            .len()
            .saturating_add(self.reserved(owner))
    }

    fn insert_owned(&mut self, owner: SessionId, tab: ShownTab, kind: TabKind) {
        let id = tab.id;
        self.records.push(TabRecord {
            id,
            owner,
            kind,
            role: Role::Owned,
            slot: TabSlot::opened(tab.page),
        });
        match self.owned.iter_mut().find(|(entry, _)| *entry == owner) {
            Some((_, ids)) => ids.push(id),
            None => self.owned.push((owner, vec![id])),
        }
    }

    fn hold(&mut self, owner: SessionId, role: Role) -> Reservation {
        let number = self.next_reservation;
        self.next_reservation = number.saturating_add(1);
        self.pending.insert(number, (owner, role));
        Reservation {
            table: self.id,
            owner,
            number,
        }
    }

    fn release(&mut self, reservation: &Reservation) -> Option<(SessionId, Role)> {
        if reservation.table != self.id {
            return None;
        }
        self.pending.remove(&reservation.number)
    }

    fn remove_owned_id(&mut self, owner: SessionId, tab: TabId) {
        let Some((_, ids)) = self.owned.iter_mut().find(|(entry, _)| *entry == owner) else {
            return;
        };
        ids.retain(|id| *id != tab);
        let current = self.current.get(&owner).copied();
        if current == Some(tab) || current.is_none_or(|id| !ids.contains(&id)) {
            match ids.last() {
                Some(&last) => {
                    self.current.insert(owner, last);
                }
                None => {
                    self.current.remove(&owner);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU64, NonZeroUsize};

    use super::{
        Assignment, Load, LocateError, Located, Opened, PopupLimitWarning, Reconciled, Reservation,
        ShownTab, Snapshots, Tabs,
    };
    use crate::error_code::{Coded, ErrorCode};
    use crate::ids::TabId;
    use crate::session::{SessionId, SessionValue};
    use crate::tab::{TabError, TabKind, TabLimit};
    use crate::tab_slot::Page;

    const ONE: SessionId = SessionId::DEFAULT;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    #[error("the replacement crashed")]
    struct Crashed;

    impl Coded for Crashed {
        fn code(&self) -> ErrorCode {
            ErrorCode::BrowserCrashed
        }
    }

    fn two() -> SessionId {
        SessionId::for_session(SessionValue::new("two").ok().as_ref())
    }

    fn tab(number: u64) -> TabId {
        TabId::numbered(NonZeroU64::new(number).unwrap_or(NonZeroU64::MIN))
    }

    fn blank(number: u64) -> ShownTab {
        ShownTab {
            id: tab(number),
            page: Page {
                url: "about:blank".to_owned(),
                title: String::new(),
            },
        }
    }

    fn opened(limit: usize) -> Tabs<&'static str> {
        let mut tabs = Tabs::new(TabLimit::new(
            NonZeroUsize::new(limit).unwrap_or(NonZeroUsize::MIN),
        ));
        tabs.open();
        tabs
    }

    fn reserved(tabs: &mut Tabs<&'static str>, owner: SessionId) -> Reservation {
        let reservation = tabs.reserve(owner);
        assert!(reservation.is_ok());
        reservation.unwrap_or_else(|_| unreachable!())
    }

    fn temporary(tabs: &mut Tabs<&'static str>, owner: SessionId) -> Reservation {
        let admitted = tabs.admit_temporary(owner);
        assert!(admitted.is_ok());
        admitted.unwrap_or_else(|_| unreachable!())
    }

    fn created(tabs: &mut Tabs<&'static str>, owner: SessionId, number: u64) {
        let reservation = reserved(tabs, owner);
        assert_eq!(
            Assignment::Assigned,
            tabs.assign(reservation, blank(number), TabKind::SignedIn)
        );
    }

    #[test]
    fn a_pending_close_holds_back_the_tab_it_closes() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        created(&mut tabs, ONE, 2);
        assert!(tabs.begin_external_close(tab(2)));
        assert!(!tabs.begin_external_close(tab(2)));
        assert_eq!(Ok(Located::AwaitClose(tab(2))), tabs.locate(ONE, None));
        assert_eq!(Ok(Located::AwaitClose(tab(2))), tabs.locate_to_create(ONE));
        assert_eq!(
            Ok(Located::AwaitClose(tab(2))),
            tabs.locate(ONE, Some(tab(2)))
        );
        assert_eq!(Ok(Located::Found(blank(1))), tabs.locate(ONE, Some(tab(1))));
        assert_eq!(Ok(Snapshots::AwaitCloses), tabs.snapshots());
        assert_eq!(vec![tab(1)], tabs.reclaimable(ONE));

        assert_eq!(
            Some(Reconciled::Closed {
                owner: ONE,
                current: tab(1),
                current_changed: true,
            }),
            tabs.reconcile_closed(tab(2), None)
        );
        assert_eq!(
            Ok(Located::AwaitClose(tab(2))),
            tabs.locate(ONE, Some(tab(2)))
        );
        tabs.external_close_finished(tab(2));
        assert_eq!(
            Err(LocateError::Tab(TabError::NotFound)),
            tabs.locate(ONE, Some(tab(2)))
        );
        assert_eq!(Ok(Located::Found(blank(1))), tabs.locate(ONE, None));
    }

    #[test]
    fn the_newest_tab_waits_on_its_close_before_it_becomes_current() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        assert_eq!(
            Opened::Adopted,
            tabs.page_opened(blank(2), Some(tab(1)), TabKind::SignedIn)
        );
        assert!(tabs.begin_close(ONE, tab(1)).is_ok_and(|loaded| loaded));
        assert_eq!(
            Some(Reconciled::Closed {
                owner: ONE,
                current: tab(2),
                current_changed: true,
            }),
            tabs.reconcile_closed(tab(1), Some(ONE))
        );
        assert!(tabs.begin_external_close(tab(2)));
        assert_eq!(Ok(Located::AwaitClose(tab(2))), tabs.locate(ONE, None));
    }

    #[test]
    fn a_failed_replacement_is_raised_only_to_its_owner() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        created(&mut tabs, two(), 2);
        assert!(tabs.begin_external_close(tab(1)));
        assert_eq!(
            Some(Reconciled::NeedsReplacement { owner: ONE }),
            tabs.reconcile_closed(tab(1), None)
        );
        tabs.replacement_failed(ONE, tab(1), "first");
        tabs.external_close_finished(tab(1));
        assert!(tabs.begin_external_close(tab(2)));
        tabs.reconcile_closed(tab(2), None);
        tabs.replacement_failed(two(), tab(2), "second");
        tabs.external_close_finished(tab(2));
        tabs.replacement_failed(ONE, tab(1), "again");

        assert_eq!(
            Err(LocateError::Replacement("again")),
            tabs.locate(ONE, Some(tab(1)))
        );
        assert_eq!(
            Err(LocateError::Tab(TabError::NotFound)),
            tabs.locate(two(), Some(tab(1)))
        );
        assert_eq!(
            Err(LocateError::Replacement("again")),
            tabs.locate(ONE, None)
        );
        assert_eq!(Err("again"), tabs.snapshots());

        tabs.forget(ONE);
        assert_eq!(Err("second"), tabs.snapshots());
        assert_eq!(
            Err(LocateError::Tab(TabError::NotFound)),
            tabs.locate(ONE, Some(tab(1)))
        );
    }

    #[test]
    fn creations_in_flight_count_against_the_limit() {
        let mut tabs = opened(2);
        created(&mut tabs, ONE, 1);
        let reservation = reserved(&mut tabs, ONE);
        assert_eq!(1, tabs.reserved(ONE));
        let limit = tabs.limit();
        assert_eq!(Err(TabError::LimitReached { limit }), tabs.reserve(ONE));
        assert_eq!(
            Opened::Close {
                warning: Some(PopupLimitWarning {
                    owner: ONE,
                    tab: tab(9),
                    opener: tab(1),
                    limit,
                }),
            },
            tabs.page_opened(blank(9), Some(tab(1)), TabKind::SignedIn)
        );
        assert!(tabs.page_close_is_expected(tab(9)));
        tabs.creation_failed(reservation);
        assert_eq!(0, tabs.reserved(ONE));
        assert_eq!(
            Opened::Adopted,
            tabs.page_opened(blank(8), Some(tab(1)), TabKind::SignedIn)
        );
    }

    #[test]
    fn a_page_closed_before_it_is_recorded_is_never_recorded() {
        let mut tabs = opened(3);
        assert!(!tabs.begin_external_close(tab(1)));
        let reservation = reserved(&mut tabs, ONE);
        assert_eq!(
            Assignment::ClosedFirst,
            tabs.assign(reservation, blank(1), TabKind::SignedIn)
        );
        assert_eq!(0, tabs.reserved(ONE));
        assert!(tabs.records().is_empty());

        assert!(!tabs.begin_external_close(tab(2)));
        let admitted = temporary(&mut tabs, ONE);
        assert_eq!(
            Assignment::ClosedFirst,
            tabs.assign(admitted, blank(2), TabKind::SignedIn)
        );

        assert!(!tabs.begin_external_close(tab(3)));
        let reservation = reserved(&mut tabs, ONE);
        assert!(!tabs.assignment_failed(reservation, tab(3)));
        let reservation = reserved(&mut tabs, ONE);
        assert!(tabs.assignment_failed(reservation, tab(4)));
        assert!(tabs.closed_before_recording().is_empty());
    }

    #[test]
    fn suspending_keeps_owned_ids_and_drops_temporary_tabs() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        let admitted = temporary(&mut tabs, ONE);
        assert_eq!(
            Assignment::Assigned,
            tabs.assign(admitted, blank(2), TabKind::Private)
        );
        tabs.suspend();
        assert!(!tabs.accepting());
        assert_eq!(1, tabs.records().len());
        assert_eq!(Err(TabError::ContextChanged), tabs.load(ONE, tab(1)));
        assert_eq!(vec![(ONE, vec![tab(1)])], tabs.remembered());
        tabs.open();
        assert_eq!(
            Ok(Load::Reopen {
                url: "about:blank".to_owned(),
                kind: TabKind::SignedIn,
            }),
            tabs.load(ONE, tab(1))
        );
    }

    #[test]
    fn clearing_reports_a_session_whose_tabs_all_closed() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        assert!(tabs.begin_close(ONE, tab(1)).is_ok());
        assert_eq!(
            Some(Reconciled::NeedsReplacement { owner: ONE }),
            tabs.reconcile_closed(tab(1), Some(ONE))
        );
        assert!(tabs.remembered().is_empty());
        assert_eq!(vec![(ONE, Vec::new())], tabs.clear());
        assert!(tabs.clear().is_empty());
    }

    #[test]
    fn a_restoring_tab_ignores_page_events_until_it_settles() {
        let mut tabs = opened(3);
        created(&mut tabs, ONE, 1);
        tabs.suspend();
        tabs.open();
        tabs.reopened(tab(1), blank(1).page);
        tabs.navigated(tab(1), "https://one.example/");
        assert_eq!(Ok(Load::Ready(blank(1))), tabs.load(ONE, tab(1)));
        assert!(!tabs.listed(ONE).iter().any(|listed| listed.stale));
        assert!(tabs.abandon(tab(1)));
        assert!(!tabs.abandon(tab(1)));
        assert_eq!(Vec::<TabId>::new(), tabs.reclaimable(ONE));
    }

    #[test]
    fn a_locate_error_carries_the_code_and_text_of_its_cause() {
        let missing = LocateError::<Crashed>::Tab(TabError::NotFound);
        assert_eq!(ErrorCode::NotFound, missing.code());
        assert_eq!("tab was not found", missing.to_string());
        let unreplaced = LocateError::Replacement(Crashed);
        assert_eq!(ErrorCode::BrowserCrashed, unreplaced.code());
        assert_eq!("the replacement crashed", unreplaced.to_string());
    }

    #[test]
    fn a_creation_that_outlives_a_reset_leaves_the_new_context_alone() {
        let resets: [fn(&mut Tabs<&'static str>); 2] = [
            |tabs| {
                tabs.clear();
            },
            Tabs::suspend,
        ];
        for reset in resets {
            let mut tabs = opened(3);
            let stale = reserved(&mut tabs, ONE);
            let stale_temporary = temporary(&mut tabs, ONE);
            reset(&mut tabs);
            tabs.open();
            let fresh = reserved(&mut tabs, ONE);
            assert!(!tabs.begin_external_close(tab(2)));

            assert_eq!(
                Assignment::Reset { close_page: true },
                tabs.assign(stale, blank(1), TabKind::SignedIn)
            );
            assert_eq!(
                Assignment::Reset { close_page: false },
                tabs.assign(stale_temporary, blank(2), TabKind::SignedIn)
            );
            assert!(tabs.records().is_empty());
            assert!(tabs.owned().is_empty());
            assert_eq!(None, tabs.current_tab(ONE));
            assert!(tabs.closed_before_recording().is_empty());
            assert_eq!(1, tabs.reserved(ONE));

            assert_eq!(
                Assignment::Assigned,
                tabs.assign(fresh, blank(3), TabKind::SignedIn)
            );
            assert_eq!(0, tabs.reserved(ONE));
            assert_eq!(vec![(ONE, vec![tab(3)])], tabs.remembered());
        }
    }

    #[test]
    fn a_creation_failing_after_a_reset_keeps_the_newer_reservation() {
        let mut tabs = opened(3);
        let stale = reserved(&mut tabs, ONE);
        let stale_assignment = reserved(&mut tabs, ONE);
        tabs.suspend();
        tabs.open();
        let fresh = reserved(&mut tabs, ONE);
        tabs.creation_failed(stale);
        assert!(tabs.assignment_failed(stale_assignment, tab(1)));
        assert_eq!(1, tabs.reserved(ONE));
        tabs.creation_failed(fresh);
        assert_eq!(0, tabs.reserved(ONE));
    }

    #[test]
    fn a_creation_for_a_forgotten_session_is_not_recorded() {
        let mut tabs = opened(3);
        let stale = reserved(&mut tabs, ONE);
        let other = reserved(&mut tabs, two());
        tabs.forget(ONE);
        let fresh = reserved(&mut tabs, ONE);
        assert_eq!(
            Assignment::Reset { close_page: true },
            tabs.assign(stale, blank(1), TabKind::SignedIn)
        );
        assert_eq!(1, tabs.reserved(ONE));
        assert_eq!(
            Assignment::Assigned,
            tabs.assign(other, blank(2), TabKind::SignedIn)
        );
        assert_eq!(
            Assignment::Assigned,
            tabs.assign(fresh, blank(3), TabKind::SignedIn)
        );
        assert_eq!(
            vec![(two(), vec![tab(2)]), (ONE, vec![tab(3)])],
            tabs.remembered()
        );
    }

    #[test]
    fn a_reservation_from_another_table_takes_no_slot() {
        let mut first = opened(3);
        let mut second = opened(3);
        let foreign = reserved(&mut first, ONE);
        let foreign_failure = reserved(&mut first, ONE);
        let foreign_assignment = reserved(&mut first, ONE);
        let own = reserved(&mut second, two());
        let own_failure = reserved(&mut second, two());
        let own_assignment = reserved(&mut second, two());

        assert_eq!(
            Assignment::Reset { close_page: true },
            second.assign(foreign, blank(1), TabKind::SignedIn)
        );
        second.creation_failed(foreign_failure);
        assert!(second.assignment_failed(foreign_assignment, tab(2)));
        assert_eq!(3, second.reserved(two()));
        assert_eq!(0, second.reserved(ONE));
        assert!(second.records().is_empty());

        assert_eq!(
            Assignment::Assigned,
            second.assign(own, blank(3), TabKind::SignedIn)
        );
        second.creation_failed(own_failure);
        assert!(second.assignment_failed(own_assignment, tab(4)));
        assert_eq!(0, second.reserved(two()));
        assert_eq!(vec![(two(), vec![tab(3)])], second.remembered());
        assert_eq!(3, first.reserved(ONE));
    }

    #[test]
    fn a_foreign_reservation_leaves_close_before_recording_markers_intact() {
        let mut first = opened(3);
        let mut second = opened(3);
        let foreign_assign = reserved(&mut first, ONE);
        let foreign_fail = reserved(&mut first, ONE);
        let own_assign = reserved(&mut second, two());
        let own_fail = reserved(&mut second, two());

        assert!(!second.begin_external_close(tab(1)));
        assert!(!second.begin_external_close(tab(2)));

        assert_eq!(
            Assignment::Reset { close_page: true },
            second.assign(foreign_assign, blank(1), TabKind::SignedIn)
        );
        assert!(second.assignment_failed(foreign_fail, tab(2)));

        assert_eq!(
            Assignment::ClosedFirst,
            second.assign(own_assign, blank(1), TabKind::SignedIn)
        );
        assert!(!second.assignment_failed(own_fail, tab(2)));
        assert!(second.records().is_empty());
    }
}
