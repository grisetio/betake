use std::rc::Rc;

use betake_adapter_protocol::types::{PageOpened, Tab};
use betake_adapter_protocol::{TabId as EngineTabId, ops};
use betake_core::browser::Browser;
use betake_core::credentials::WebOrigin;
use betake_core::navigation::Route;
use betake_core::tab_slot::Page;
use betake_core::tabs::{
    Assignment, Load, LocateError, Located, Opened, Reconciled, Reservation, ShownTab, TabClosed,
};
use betake_core::{Deadline, ErrorCode, SessionId, TabError, TabId, TabKind, TabLimit, Wall};
use betake_journal::{Context, Kind, OwnershipKind, Scope, WarningKind};
use betake_protocol::{Integer, JsonString, NonEmptyText, Object, Value, Warning, WarningCode};
use betake_values::CanonicalUrl;

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::credentials::BLIND_TITLE;
use crate::engine::{EngineFailure, PageEvent, call};
use crate::failure::RequestFailure;
use crate::json::text;
use crate::race::{First, first};

pub const BROWSER_RESTARTED: &str = "browser_restarted";
pub const TABS_RECLAIMED: &str = "tabs_reclaimed";
pub const POPUP_CLOSED_TAB_LIMIT: &str = "popup_closed_tab_limit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabLoad {
    Deferred,
    Blank,
    Restored,
}

fn engine_tab(id: TabId) -> EngineTabId {
    EngineTabId::new(id.to_string())
}

fn shown(tab: Tab) -> Result<ShownTab, EngineFailure> {
    Ok(ShownTab {
        id: TabId::parse(tab.tab_id.as_str()).ok_or(EngineFailure::Unexpected)?,
        page: Page {
            url: tab.url,
            title: tab.title,
        },
    })
}

fn count(number: usize) -> Value {
    Value::Integer(Integer::from(u64::try_from(number).unwrap_or(u64::MAX)))
}

pub fn utc_second(wall: Wall) -> String {
    let seconds = wall.as_micros().div_euclid(1_000_000);
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3_600,
        of_day % 3_600 / 60,
        of_day % 60
    )
}

const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

pub fn warning(code: &str, detail: String, fields: Vec<(&str, Value)>) -> Option<Warning> {
    let code_text = JsonString::from(code);
    let mut object = Object::new();
    object.insert("code", Value::String(code_text.clone()));
    object.insert("detail", text(detail.clone()));
    for (name, value) in fields {
        object.insert(name, value);
    }
    Some(Warning {
        code: WarningCode::parse(&code_text)?,
        detail: NonEmptyText::new(detail)?,
        fields: object,
    })
}

fn tab_ids(ids: &[TabId]) -> Value {
    Value::Array(ids.iter().map(|id| text(id.to_string())).collect())
}

fn joined(ids: &[TabId]) -> String {
    ids.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

struct Reserved<'broker> {
    broker: &'broker Broker,
    reservation: Option<Reservation>,
}

impl Reserved<'_> {
    fn take(&mut self) -> Option<Reservation> {
        self.reservation.take()
    }
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            self.broker.tabs.borrow_mut().creation_failed(reservation);
        }
    }
}

struct Expected<'broker> {
    broker: &'broker Broker,
    tab: TabId,
}

impl<'broker> Expected<'broker> {
    fn close(broker: &'broker Broker, tab: TabId) -> Self {
        broker.tabs.borrow_mut().expect_close(tab);
        Self { broker, tab }
    }
}

impl Drop for Expected<'_> {
    fn drop(&mut self) {
        self.broker.tabs.borrow_mut().close_settled(self.tab);
    }
}

struct Restoring {
    broker: Rc<Broker>,
    tab: TabId,
    link: EngineLink,
    armed: bool,
}

impl Drop for Restoring {
    fn drop(&mut self) {
        if !self.armed || !self.broker.tabs.borrow_mut().abandon(self.tab) {
            return;
        }
        self.broker.tabs.borrow_mut().expect_close(self.tab);
        let broker = Rc::clone(&self.broker);
        let link = self.link.clone();
        let tab = self.tab;
        self.broker.lifecycle_tasks.spawn(async move {
            let _ = broker.close_page(&link, tab).await;
            broker.tabs.borrow_mut().close_settled(tab);
        });
    }
}

impl From<LocateError<EngineFailure>> for RequestFailure {
    fn from(error: LocateError<EngineFailure>) -> Self {
        match error {
            LocateError::Tab(error) => Self::Tab(error),
            LocateError::Replacement(error) => Self::Engine(error),
        }
    }
}

impl Broker {
    pub fn record_ownership(&self, kind: OwnershipKind, owner: SessionId, base: Option<&Context>) {
        if let Some(context) = self.workspace_context(owner, base, None) {
            self.append(context, Kind::Ownership(kind));
        }
    }

    pub fn queue_warning(&self, owner: SessionId, warning: Warning) {
        self.warnings
            .borrow_mut()
            .entry(owner)
            .or_default()
            .push(warning);
    }

    pub fn announce_restart(&self) {
        if !self.restart_pending.replace(false) {
            return;
        }
        let restarted_at = utc_second(self.clock.wall());
        let remembered = self.tabs.borrow().remembered();
        for (owner, ids) in remembered {
            let detail = format!(
                "the browser restarted at {restarted_at}; this session's earlier refs are gone; \
                 its tabs reopen at their last URL when used: {}",
                joined(&ids)
            );
            let Some(restarted) = warning(
                BROWSER_RESTARTED,
                detail,
                vec![
                    ("restarted_at", text(restarted_at.clone())),
                    ("tab_ids", tab_ids(&ids)),
                ],
            ) else {
                continue;
            };
            let mut warnings = self.warnings.borrow_mut();
            let queue = warnings.entry(owner).or_default();
            queue.retain(|earlier| {
                ![BROWSER_RESTARTED, TABS_RECLAIMED]
                    .iter()
                    .any(|code| earlier.code.text() == JsonString::from(*code))
            });
            queue.push(restarted);
        }
    }

    fn announce_reclaim(&self, owner: SessionId) {
        let ids = self.tabs.borrow().workspace_tab_ids(owner).to_vec();
        let reclaimed_at = utc_second(self.clock.wall());
        let detail = format!(
            "this session was idle and its tabs were closed at {reclaimed_at} to free browser \
             memory; its earlier refs are gone; its tabs reopen at their last URL when used: {}",
            joined(&ids)
        );
        let Some(reclaimed) = warning(
            TABS_RECLAIMED,
            detail,
            vec![
                ("reclaimed_at", text(reclaimed_at)),
                ("tab_ids", tab_ids(&ids)),
            ],
        ) else {
            return;
        };
        let mut warnings = self.warnings.borrow_mut();
        let queue = warnings.entry(owner).or_default();
        if queue.iter().any(|earlier| {
            [BROWSER_RESTARTED, TABS_RECLAIMED]
                .iter()
                .any(|code| earlier.code.text() == JsonString::from(*code))
        }) {
            return;
        }
        queue.push(reclaimed);
    }

    async fn await_close(&self, tab: TabId) {
        while self.tabs.borrow().pending_close(tab) {
            self.closes_finished.notified().await;
        }
    }

    async fn close_page(&self, link: &EngineLink, tab: TabId) -> Result<(), EngineFailure> {
        let engine = engine_tab(tab);
        let _turn = if link.with_mirrors(|mirrors| mirrors.held_pointer(&engine).is_some()) {
            let owner = self.tabs.borrow().owner_of(tab);
            self.exclusive(owner, link, tab).await
        } else {
            None
        };
        match call(
            link,
            ops::CloseTab {
                tab_id: engine_tab(tab),
            },
            None,
        )
        .await
        {
            Ok(()) => Ok(()),
            Err(EngineFailure::Failed {
                code: ErrorCode::NotFound,
                ..
            }) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn create_locked(
        &self,
        owner: SessionId,
        kind: TabKind,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        loop {
            let reservation = self.tabs.borrow_mut().reserve(owner)?;
            let mut reserved = Reserved {
                broker: self,
                reservation: Some(reservation),
            };
            let jar = (kind == TabKind::Private).then(|| owner.to_string());
            let created = call(
                link,
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar,
                },
                deadline,
            )
            .await?;
            let tab = shown(created)?;
            let Some(reservation) = reserved.take() else {
                return Err(TabError::ContextChanged.into());
            };
            let assigned = self
                .tabs
                .borrow_mut()
                .assign(reservation, tab.clone(), kind);
            match assigned {
                Assignment::Assigned => {
                    self.collect_downloads_of(owner, tab.id);
                    return Ok(tab);
                }
                Assignment::ClosedFirst => {}
                Assignment::Reset { close_page } => {
                    if close_page {
                        let _expected = Expected::close(self, tab.id);
                        let _ = self.close_page(link, tab.id).await;
                    }
                    return Err(TabError::ContextChanged.into());
                }
            }
        }
    }

    pub async fn create_tab(
        &self,
        owner: SessionId,
        kind: TabKind,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        let _turn = self.creating.acquire().await;
        self.create_locked(owner, kind, link, deadline).await
    }

    pub(crate) async fn open_temporary_tab(
        &self,
        owner: SessionId,
        kind: TabKind,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        let _turn = self.creating.acquire().await;
        loop {
            let reservation = self.tabs.borrow_mut().admit_temporary(owner)?;
            let mut reserved = Reserved {
                broker: self,
                reservation: Some(reservation),
            };
            let jar = (kind == TabKind::Private).then(|| owner.to_string());
            let created = call(
                link,
                ops::CreateTab {
                    url: None,
                    tab_id: None,
                    jar,
                },
                deadline,
            )
            .await?;
            let tab = shown(created)?;
            let Some(reservation) = reserved.take() else {
                return Err(TabError::ContextChanged.into());
            };
            let assigned = self
                .tabs
                .borrow_mut()
                .assign(reservation, tab.clone(), kind);
            match assigned {
                Assignment::Assigned => return Ok(tab),
                Assignment::ClosedFirst => {}
                Assignment::Reset { close_page } => {
                    if close_page {
                        let _expected = Expected::close(self, tab.id);
                        let _ = self.close_page(link, tab.id).await;
                    }
                    return Err(TabError::ContextChanged.into());
                }
            }
        }
    }

    pub(crate) async fn close_temporary_tab(&self, tab: TabId, link: &EngineLink) {
        let should_close = {
            let mut tabs = self.tabs.borrow_mut();
            tabs.release_temporary(tab) || tabs.pending_close(tab)
        };
        if !should_close {
            return;
        }
        let _expected = Expected::close(self, tab);
        let _ = self.close_page(link, tab).await;
        self.tabs.borrow_mut().temporary_closed(tab);
        self.pacing.borrow_mut().tab_closed(tab);
    }

    pub(crate) async fn close_abandoned_temporary_tabs(&self) {
        struct Requeue<'a> {
            broker: &'a Broker,
            entry: Option<(TabId, EngineLink)>,
        }
        impl Drop for Requeue<'_> {
            fn drop(&mut self) {
                if let Some(entry) = self.entry.take() {
                    self.broker
                        .abandoned_temporary_tabs
                        .borrow_mut()
                        .push(entry);
                }
            }
        }
        loop {
            let next = self.abandoned_temporary_tabs.borrow_mut().pop();
            let Some((tab, link)) = next else {
                return;
            };
            let mut requeue = Requeue {
                broker: self,
                entry: Some((tab, link.clone())),
            };
            self.close_temporary_tab(tab, &link).await;
            requeue.entry = None;
        }
    }

    async fn locate(
        &self,
        owner: SessionId,
        requested: Option<TabId>,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        loop {
            let located = self.tabs.borrow_mut().locate(owner, requested)?;
            match located {
                Located::Found(tab) => return Ok(tab),
                Located::AwaitClose(tab) => {
                    self.await_close(tab).await;
                    continue;
                }
                Located::Create => {}
            }
            let turn = self.creating.acquire().await;
            let located = self.tabs.borrow_mut().locate_to_create(owner)?;
            match located {
                Located::Found(tab) => return Ok(tab),
                Located::AwaitClose(tab) => {
                    drop(turn);
                    self.await_close(tab).await;
                }
                Located::Create => {
                    let created = self
                        .create_locked(owner, TabKind::SignedIn, link, deadline)
                        .await?;
                    drop(turn);
                    self.record_ownership(OwnershipKind::TabOpened, owner, None);
                    return Ok(created);
                }
            }
        }
    }

    fn note_reopened(&self, owner: SessionId, tab: TabId) {
        if self
            .tabs
            .borrow()
            .listed(owner)
            .iter()
            .any(|listed| listed.tab.id == tab && listed.loaded)
        {
            self.record_ownership(OwnershipKind::TabOpened, owner, None);
        }
    }

    async fn load(
        self: &Rc<Self>,
        owner: SessionId,
        tab: TabId,
        restore: bool,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        if let Load::Ready(shown) = self.tabs.borrow().load(owner, tab)? {
            return Ok(shown);
        }
        let turn = self.creating.acquire().await;
        let (url, kind) = match self.tabs.borrow().load(owner, tab)? {
            Load::Ready(shown) => return Ok(shown),
            Load::Reopen { url, kind } => (url, kind),
        };
        let jar = (kind == TabKind::Private).then(|| owner.to_string());
        let opened = call(
            link,
            ops::CreateTab {
                url: None,
                tab_id: Some(engine_tab(tab)),
                jar,
            },
            deadline,
        )
        .await?;
        let opened = shown(opened)?;
        self.tabs.borrow_mut().reopened(tab, opened.page.clone());
        drop(turn);
        let target = CanonicalUrl::parse(&url).ok().filter(|_| restore);
        let Some(target) = target else {
            self.tabs.borrow_mut().settle(tab);
            self.note_reopened(owner, tab);
            return Ok(opened);
        };
        let mut restoring = Restoring {
            broker: Rc::clone(self),
            tab,
            link: link.clone(),
            armed: true,
        };
        let navigated = self
            .navigate(
                owner,
                Route::Restore { tab, url: target },
                kind,
                link,
                deadline,
                None,
            )
            .await;
        restoring.armed = false;
        let restored = match navigated {
            Ok(reached) => Ok(ShownTab {
                id: reached.tab,
                page: Page {
                    url: reached.page.url,
                    title: reached.page.title,
                },
            }),
            Err(failure) => {
                if self.tabs.borrow_mut().abandon(tab) {
                    let _expected = Expected::close(self, tab);
                    let _ = self.close_page(link, tab).await;
                }
                Err(failure)
            }
        };
        self.note_reopened(owner, tab);
        restored
    }

    pub async fn resolve(
        self: &Rc<Self>,
        owner: SessionId,
        requested: Option<&JsonString>,
        load: TabLoad,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<ShownTab, RequestFailure> {
        let requested = match requested {
            Some(text) => Some(
                text.to_utf8()
                    .as_deref()
                    .and_then(TabId::parse)
                    .ok_or(TabError::NotFound)?,
            ),
            None => None,
        };
        let tab = self.locate(owner, requested, link, deadline).await?;
        self.collect_downloads_of(owner, tab.id);
        match load {
            TabLoad::Deferred => Ok(tab),
            TabLoad::Blank => self.load(owner, tab.id, false, link, deadline).await,
            TabLoad::Restored => self.load(owner, tab.id, true, link, deadline).await,
        }
    }

    pub async fn list_tabs(
        self: &Rc<Self>,
        owner: SessionId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        self.resolve(owner, None, TabLoad::Deferred, link, deadline)
            .await?;
        let listed = self.tabs.borrow().listed(owner);
        let mut tabs = Vec::with_capacity(listed.len());
        for entry in &listed {
            let mut tab = entry.tab.clone();
            if entry.loaded && entry.stale {
                let refreshed = async {
                    let url = call(
                        link,
                        ops::GetUrl {
                            tab_id: engine_tab(tab.id),
                        },
                        deadline,
                    )
                    .await?;
                    let title = call(
                        link,
                        ops::GetTitle {
                            tab_id: engine_tab(tab.id),
                        },
                        deadline,
                    )
                    .await?;
                    Ok::<Page, EngineFailure>(Page { url, title })
                };
                if let Ok(page) = refreshed.await {
                    self.tabs.borrow_mut().refreshed(tab.id, page.clone());
                    tab.page = page;
                }
            }
            if self.secrets.borrow().is_blind(tab.id) {
                tab.page = Page {
                    url: WebOrigin::of_url(&tab.page.url)
                        .map(|origin| origin.to_string())
                        .unwrap_or_default(),
                    title: BLIND_TITLE.to_owned(),
                };
            }
            let mut shown = Object::new();
            shown.insert("tab_id", text(tab.id.to_string()));
            shown.insert("url", text(tab.page.url));
            shown.insert("title", text(tab.page.title));
            shown.insert("current", Value::Bool(entry.current));
            if !entry.loaded {
                shown.insert("loaded", Value::Bool(false));
            }
            if entry.kind == TabKind::Private {
                shown.insert("private", Value::Bool(true));
            }
            if entry.loaded {
                match call(
                    link,
                    ops::ShownFile {
                        tab_id: engine_tab(tab.id),
                    },
                    deadline,
                )
                .await
                {
                    Ok(Some(file)) => {
                        if let Ok(listed_file) = betake_core::shown_documents::shown_file_entry(
                            &crate::convert::shown_file(file),
                        ) {
                            shown.insert("file", Value::Object(listed_file.to_object()));
                        }
                    }
                    Ok(None) => {}
                    Err(EngineFailure::DeadlineExpired) => {
                        return Err(EngineFailure::DeadlineExpired.into());
                    }
                    Err(_) => {}
                }
            }
            tabs.push(Value::Object(shown));
        }
        let count = count(tabs.len());
        let mut result = Object::new();
        result.insert("tabs", Value::Array(tabs));
        result.insert("count", count);
        result.insert("limit", self::count(TabLimit::WORKSPACE.get()));
        Ok(result)
    }

    fn record_closed(&self, base: Option<&Context>, closed: &TabClosed<EngineFailure>) {
        self.handoffs.end_matching(|_, tab| tab == closed.tab);
        let Some(owner) = closed.owner else {
            return;
        };
        self.record_ownership(OwnershipKind::TabClosed, owner, base);
        if closed.replacement_created {
            self.record_ownership(OwnershipKind::TabOpened, owner, base);
        } else if closed.current_changed {
            self.record_ownership(OwnershipKind::TabSelected, owner, base);
        }
    }

    async fn reconcile(
        &self,
        tab: TabId,
        owner: Option<SessionId>,
        link: &EngineLink,
    ) -> Option<TabClosed<EngineFailure>> {
        let reconciled = self.tabs.borrow_mut().reconcile_closed(tab, owner)?;
        if let Some(closed) = TabClosed::reconciled(tab, reconciled) {
            return Some(closed);
        }
        let Reconciled::NeedsReplacement { owner } = reconciled else {
            return None;
        };
        Some(
            match self
                .create_locked(owner, TabKind::SignedIn, link, None)
                .await
            {
                Ok(replacement) => TabClosed::replaced(tab, owner, replacement.id),
                Err(failure) => TabClosed::unreplaced(tab, owner, failure.into_engine()),
            },
        )
    }

    pub async fn close_tab(
        &self,
        owner: SessionId,
        tab: TabId,
        link: &EngineLink,
        base: Option<&Context>,
    ) -> Result<Object, RequestFailure> {
        let turn = loop {
            let turn = self.creating.acquire().await;
            if !self.tabs.borrow().pending_close(tab) {
                break turn;
            }
            drop(turn);
            self.await_close(tab).await;
        };
        let loaded = self.tabs.borrow_mut().begin_close(owner, tab)?;
        let expected = Expected { broker: self, tab };
        let closed = async {
            if loaded {
                self.close_page(link, tab).await?;
            }
            self.reconcile(tab, Some(owner), link)
                .await
                .ok_or(RequestFailure::Tab(TabError::NotFound))
        }
        .await;
        drop(expected);
        drop(turn);
        let closed = closed?;
        self.invalidate_refs(tab);
        self.secrets.borrow_mut().forget_closed_tab(tab);
        self.record_closed(base, &closed);
        if let Some(error) = closed.replacement_error {
            return Err(error.into());
        }
        let mut result = Object::new();
        result.insert("closed_tab_id", text(closed.tab.to_string()));
        result.insert(
            "current_tab_id",
            closed
                .current
                .map_or(Value::Null, |current| text(current.to_string())),
        );
        Ok(result)
    }

    pub fn select_tab(&self, owner: SessionId, tab: TabId, base: Option<&Context>) -> Object {
        self.tabs.borrow_mut().make_current(owner, tab);
        self.record_ownership(OwnershipKind::TabSelected, owner, base);
        let mut result = Object::new();
        result.insert("tab_id", text(tab.to_string()));
        result
    }

    async fn page_opened(&self, opened: PageOpened) {
        let kind = if opened.private {
            TabKind::Private
        } else {
            TabKind::SignedIn
        };
        let Ok(tab) = shown(opened.tab) else {
            return;
        };
        let opener = opened
            .opener_tab_id
            .as_ref()
            .and_then(|opener| TabId::parse(opener.as_str()));
        if let Some(opener) = opener {
            self.secrets.borrow_mut().inherit_blind(opener, tab.id);
        }
        let decided = self
            .tabs
            .borrow_mut()
            .page_opened(tab.clone(), opener, kind);
        match decided {
            Opened::Ignored => {}
            Opened::Adopted => {
                if let Some(owner) = self.tabs.borrow().owner_of(tab.id) {
                    self.record_ownership(OwnershipKind::TabOpened, owner, None);
                }
            }
            Opened::Close { warning: overflow } => {
                let link = self.lifecycle.borrow().engine().cloned();
                if let Some(link) = link {
                    let _ = self.close_page(&link, tab.id).await;
                }
                self.tabs.borrow_mut().close_settled(tab.id);
                let Some(overflow) = overflow else {
                    return;
                };
                let detail = format!(
                    "popup {} from {} was closed because the session already owns {} tabs",
                    overflow.tab, overflow.opener, overflow.limit
                );
                if let Some(popup) = warning(
                    POPUP_CLOSED_TAB_LIMIT,
                    detail,
                    vec![
                        ("tab_id", text(overflow.tab.to_string())),
                        ("opener_tab_id", text(overflow.opener.to_string())),
                        ("limit", count(overflow.limit.get())),
                    ],
                ) {
                    self.queue_warning(overflow.owner, popup);
                }
                if let Some(context) = self.workspace_context(overflow.owner, None, None) {
                    self.append(context, Kind::Warning(WarningKind::PopupLimit));
                }
            }
        }
    }

    async fn close_is_confirmed(&self) -> bool {
        let generation = self.lifecycle.borrow().generation();
        let running = match self.lifecycle.borrow().browser() {
            Browser::Running { .. } => true,
            Browser::Starting { .. } | Browser::Recovering { .. } => return true,
            Browser::Stopped { .. } | Browser::Stopping { .. } | Browser::Failed { .. } => {
                return false;
            }
        };
        if running && self.healthy().await {
            return true;
        }
        let effects = self.mark_unhealthy(generation, ErrorCode::BrowserCrashed);
        self.apply(effects, None).await;
        false
    }

    async fn external_close(&self, tab: TabId) {
        let turn = self.creating.acquire().await;
        if self.close_is_confirmed().await {
            let link = self.lifecycle.borrow().engine().cloned();
            if let Some(link) = link
                && let Some(closed) = self.reconcile(tab, None, &link).await
            {
                if let (Some(owner), Some(error)) = (closed.owner, &closed.replacement_error) {
                    self.tabs
                        .borrow_mut()
                        .replacement_failed(owner, tab, error.clone());
                }
                self.record_closed(None, &closed);
            }
        }
        drop(turn);
        self.tabs.borrow_mut().external_close_finished(tab);
        self.closes_finished.notify_waiters();
    }

    fn page_closed(self: &Rc<Self>, tab: &EngineTabId) {
        let Some(tab) = TabId::parse(tab.as_str()) else {
            return;
        };
        self.pacing.borrow_mut().tab_closed(tab);
        let live = matches!(
            self.lifecycle.borrow().browser(),
            Browser::Starting { .. } | Browser::Running { .. } | Browser::Recovering { .. }
        );
        if *self.closing.borrow() || !live || self.tabs.borrow().page_close_is_expected(tab) {
            return;
        }
        if !self.tabs.borrow_mut().begin_external_close(tab) {
            return;
        }
        self.invalidate_refs(tab);
        self.secrets.borrow_mut().forget_closed_tab(tab);
        self.dialog_baselines
            .borrow_mut()
            .forget(|key| key.1 == tab);
        let broker = Rc::clone(self);
        self.lifecycle_tasks
            .spawn(async move { broker.external_close(tab).await });
    }

    pub async fn watch_pages(self: Rc<Self>) {
        let mut closing = self.closing.subscribe();
        loop {
            self.spawn_late_downloads();
            while let Some(event) = self.engine.inbox.take() {
                match event {
                    PageEvent::Opened(opened) => self.page_opened(opened).await,
                    PageEvent::Closed(tab) => self.page_closed(&tab),
                    PageEvent::Navigated { tab, url } => {
                        if let Some(tab) = TabId::parse(tab.as_str()) {
                            self.tabs.borrow_mut().navigated(tab, &url);
                        }
                    }
                    PageEvent::MachineReport(report) => {
                        self.machine.adopt(&report);
                    }
                }
            }
            if let First::Right(_) = first(
                self.engine.inbox.arrived(),
                closing.wait_for(|closing| *closing),
            )
            .await
            {
                return;
            }
        }
    }

    async fn unload(
        &self,
        link: &EngineLink,
        owner: SessionId,
    ) -> Result<Vec<TabId>, EngineFailure> {
        let loaded = self.tabs.borrow().reclaimable(owner);
        for tab in &loaded {
            let expected = Expected::close(self, *tab);
            let closed = self.close_page(link, *tab).await;
            drop(expected);
            closed?;
            self.tabs.borrow_mut().unloaded(*tab);
            self.invalidate_refs(*tab);
            self.secrets.borrow_mut().forget_closed_tab(*tab);
        }
        Ok(loaded)
    }

    pub async fn reclaim(&self, owner: SessionId) {
        let Some((link, generation, maintained)) = self.maintain() else {
            return;
        };
        let turn = self.creating.acquire().await;
        let unloaded = self.unload(&link, owner).await;
        drop(turn);
        drop(maintained);
        match unloaded {
            Ok(reclaimed) if !reclaimed.is_empty() => self.announce_reclaim(owner),
            Ok(_) => {}
            Err(_) => {
                let effects = self.mark_unhealthy(generation, ErrorCode::BrowserCrashed);
                self.apply(effects, None).await;
            }
        }
    }

    pub async fn forget_tabs(
        &self,
        owner: SessionId,
        has_loaded: bool,
    ) -> Result<(), RequestFailure> {
        if has_loaded {
            let Some((link, generation, maintained)) = self.maintain() else {
                return Err(betake_core::browser::Refusal::Gate(
                    betake_core::GateError::NotRunning,
                )
                .into());
            };
            let turn = self.creating.acquire().await;
            let unloaded = self.unload(&link, owner).await;
            drop(turn);
            drop(maintained);
            if let Err(error) = unloaded {
                let effects = self.mark_unhealthy(generation, ErrorCode::BrowserCrashed);
                self.apply(effects, None).await;
                return Err(error.into());
            }
        }
        self.tabs.borrow_mut().forget(owner);
        self.modal_checked.borrow_mut().remove(&owner);
        Ok(())
    }

    pub fn workspace_scope(owner: SessionId) -> Option<Scope> {
        betake_journal::WorkspaceId::new(&owner.to_string())
            .ok()
            .map(Scope::Workspace)
    }

    pub async fn within<T>(
        &self,
        deadline: Option<&Deadline>,
        work: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        match deadline.and_then(Deadline::wake_at) {
            Some(at) => match first(work, self.clock.sleep_until(at)).await {
                First::Left(done) => Some(done),
                First::Right(()) => None,
            },
            None => Some(work.await),
        }
    }
}

#[cfg(test)]
pub mod tests;
