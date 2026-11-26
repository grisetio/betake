mod vectors;

use std::collections::{BTreeMap, VecDeque};
use std::num::{NonZeroU64, NonZeroUsize};

use betake_core::tab_slot::{Page, TabSlot};
use betake_core::tabs::{
    Assignment, Load, LocateError, Located, Opened, Reconciled, Role, ShownTab, Snapshots,
    TabClosed, Tabs,
};
use betake_core::{Coded, ErrorCode, SessionId, TabError, TabId, TabKind, TabLimit};
use serde_json::{Value, json};

const BLANK: &str = "about:blank";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
struct Failure {
    code: ErrorCode,
    detail: String,
}

impl Failure {
    fn new(code: ErrorCode, detail: &str) -> Self {
        Self {
            code,
            detail: detail.to_owned(),
        }
    }

    fn shown(&self) -> Value {
        json!({"code": self.code.as_str(), "detail": self.detail})
    }

    fn is_not_found(&self) -> bool {
        self.code == ErrorCode::NotFound
    }
}

impl Coded for Failure {
    fn code(&self) -> ErrorCode {
        self.code
    }
}

impl From<TabError> for Failure {
    fn from(error: TabError) -> Self {
        Self::new(error.code(), &error.to_string())
    }
}

impl From<LocateError<Self>> for Failure {
    fn from(error: LocateError<Self>) -> Self {
        Self::new(error.code(), &error.to_string())
    }
}

#[derive(Debug)]
enum Fault {
    Failed(Failure),
    Malformed,
}

impl<T: Into<Failure>> From<T> for Fault {
    fn from(failure: T) -> Self {
        Self::Failed(failure.into())
    }
}

fn text(value: &Value) -> Result<&str, Fault> {
    value.as_str().ok_or(Fault::Malformed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restore {
    Deferred,
    Blank,
    Restored,
}

#[derive(Default)]
struct Driver {
    pages: BTreeMap<TabId, Page>,
    next_tab: u64,
    create_failures: VecDeque<Failure>,
    navigate_failures: VecDeque<Failure>,
    close_failures: VecDeque<Failure>,
}

impl Driver {
    fn shown(&self, tab: TabId) -> Result<&Page, Failure> {
        self.pages
            .get(&tab)
            .ok_or_else(|| Failure::from(TabError::NotFound))
    }
}

struct Replay {
    tabs: Tabs<Failure>,
    driver: Driver,
    effects: Vec<Value>,
    before_assignment: VecDeque<String>,
    confirmations: VecDeque<bool>,
    held: Option<TabId>,
}

fn tab_id(value: &Value) -> Result<TabId, Fault> {
    TabId::parse(text(value)?).ok_or(Fault::Malformed)
}

fn owner(value: &Value) -> Result<SessionId, Fault> {
    SessionId::parse(text(value)?).ok_or(Fault::Malformed)
}

fn kind(private: &Value) -> Result<TabKind, Fault> {
    Ok(if private.as_bool().ok_or(Fault::Malformed)? {
        TabKind::Private
    } else {
        TabKind::SignedIn
    })
}

fn unreplayed(tab: TabId) -> Failure {
    Failure::new(
        ErrorCode::UnsupportedOperation,
        &format!("the replay never waits on the close of {tab}"),
    )
}

fn restorable(url: &str) -> Option<String> {
    url.starts_with("https://").then(|| url.to_owned())
}

fn shown_tab(tab: &ShownTab) -> Value {
    json!({"tab": tab.id.to_string(), "url": tab.page.url, "title": tab.page.title})
}

fn shown_close(closed: &TabClosed<Failure>) -> Value {
    json!({
        "tab": closed.tab.to_string(),
        "owner": closed.owner.map(|owner| owner.to_string()),
        "current": closed.current.map(|tab| tab.to_string()),
        "replacement_created": closed.replacement_created,
        "current_changed": closed.current_changed,
        "replacement_error": closed.replacement_error.as_ref().map(Failure::shown),
    })
}

fn shown_owned(owned: &[(SessionId, Vec<TabId>)]) -> Value {
    owned
        .iter()
        .map(|(owner, ids)| {
            json!([
                owner.to_string(),
                ids.iter().map(ToString::to_string).collect::<Vec<_>>()
            ])
        })
        .collect()
}

fn page(tab: TabId, url: &str, title: &str) -> ShownTab {
    ShownTab {
        id: tab,
        page: Page {
            url: url.to_owned(),
            title: title.to_owned(),
        },
    }
}

impl Replay {
    fn new(limit: TabLimit) -> Self {
        Self {
            tabs: Tabs::new(limit),
            driver: Driver {
                next_tab: 1,
                ..Driver::default()
            },
            effects: Vec::new(),
            before_assignment: VecDeque::new(),
            confirmations: VecDeque::new(),
            held: None,
        }
    }

    fn jar(owner: SessionId, kind: TabKind) -> Value {
        match kind {
            TabKind::Private => json!(owner.to_string()),
            TabKind::SignedIn => Value::Null,
        }
    }

    fn create_tab(
        &mut self,
        tab: Option<TabId>,
        owner: SessionId,
        kind: TabKind,
    ) -> Result<ShownTab, Failure> {
        self.effects.push(json!({"create": {
            "tab": tab.map(|tab| tab.to_string()),
            "jar": Self::jar(owner, kind),
        }}));
        if let Some(failure) = self.driver.create_failures.pop_front() {
            return Err(failure);
        }
        let id = tab.unwrap_or_else(|| {
            let id =
                TabId::numbered(NonZeroU64::new(self.driver.next_tab).unwrap_or(NonZeroU64::MIN));
            self.driver.next_tab += 1;
            id
        });
        let opened = page(id, BLANK, "");
        self.driver.pages.insert(id, opened.page.clone());
        Ok(opened)
    }

    fn navigate(&mut self, tab: TabId, url: &str) -> Result<ShownTab, Failure> {
        self.effects
            .push(json!({"navigate": {"tab": tab.to_string(), "url": url}}));
        if let Some(failure) = self.driver.navigate_failures.pop_front() {
            return Err(failure);
        }
        self.driver.shown(tab)?;
        let shown = page(tab, url, &format!("Page at {url}"));
        self.driver.pages.insert(tab, shown.page.clone());
        Ok(shown)
    }

    fn close_tab(&mut self, tab: TabId) -> Result<(), Failure> {
        self.effects.push(json!({"close": tab.to_string()}));
        if let Some(failure) = self.driver.close_failures.pop_front() {
            return Err(failure);
        }
        self.driver.shown(tab)?;
        self.driver.pages.remove(&tab);
        Ok(())
    }

    fn close_gone_or_not(&mut self, tab: TabId) -> Result<(), Failure> {
        match self.close_tab(tab) {
            Err(failure) if !failure.is_not_found() => Err(failure),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    fn invalidated(&mut self, owner: SessionId, tab: TabId) {
        self.effects
            .push(json!({"invalidated": {"owner": owner.to_string(), "tab": tab.to_string()}}));
    }

    fn opened(&mut self, owner: SessionId) {
        self.effects.push(json!({"opened": owner.to_string()}));
    }

    fn close_unassigned(&mut self, tab: TabId) -> Result<(), Failure> {
        self.tabs.expect_close(tab);
        let closed = self.close_gone_or_not(tab);
        self.tabs.close_settled(tab);
        closed
    }

    fn create_locked(&mut self, owner: SessionId, kind: TabKind) -> Result<ShownTab, Failure> {
        loop {
            let reservation = self.tabs.reserve(owner)?;
            let tab = match self.create_tab(None, owner, kind) {
                Ok(tab) => tab,
                Err(failure) => {
                    self.tabs.creation_failed(reservation);
                    return Err(failure);
                }
            };
            if let Some(action) = self.before_assignment.pop_front() {
                self.effects.push(json!({"before_assignment": {
                    "owner": owner.to_string(),
                    "tab": tab.id.to_string(),
                }}));
                if action == "fail" {
                    if self.tabs.assignment_failed(reservation, tab.id) {
                        self.close_unassigned(tab.id)?;
                    }
                    return Err(Failure::new(
                        ErrorCode::BrowserCrashed,
                        "the browser crashed",
                    ));
                }
                self.driver.pages.remove(&tab.id);
                assert!(!self.tabs.begin_external_close(tab.id));
            }
            match self.tabs.assign(reservation, tab.clone(), kind) {
                Assignment::Assigned => return Ok(tab),
                Assignment::ClosedFirst => {}
                Assignment::Reset { close_page } => {
                    if close_page {
                        self.close_unassigned(tab.id)?;
                    }
                    return Err(TabError::ContextChanged.into());
                }
            }
        }
    }

    fn locate(&mut self, owner: SessionId, requested: Option<TabId>) -> Result<ShownTab, Failure> {
        match self.tabs.locate(owner, requested)? {
            Located::Found(tab) => Ok(tab),
            Located::AwaitClose(tab) => Err(unreplayed(tab)),
            Located::Create => match self.tabs.locate_to_create(owner)? {
                Located::Found(tab) => Ok(tab),
                Located::AwaitClose(tab) => Err(unreplayed(tab)),
                Located::Create => {
                    let created = self.create_locked(owner, TabKind::SignedIn)?;
                    self.opened(owner);
                    Ok(created)
                }
            },
        }
    }

    fn resolve(
        &mut self,
        owner: SessionId,
        requested: Option<TabId>,
        restore: Restore,
    ) -> Result<ShownTab, Failure> {
        let tab = self.locate(owner, requested)?;
        if restore == Restore::Deferred {
            return Ok(tab);
        }
        let (url, kind) = match self.tabs.load(owner, tab.id)? {
            Load::Ready(tab) => return Ok(tab),
            Load::Reopen { url, kind } => (url, kind),
        };
        let opened = self.create_tab(Some(tab.id), owner, kind)?;
        self.tabs.reopened(tab.id, opened.page.clone());
        let target = match restore {
            Restore::Blank => None,
            Restore::Deferred | Restore::Restored => restorable(&url),
        };
        let restored = match target {
            None => {
                self.tabs.settle(tab.id);
                Ok(opened)
            }
            Some(target) => self.navigate(tab.id, &target).and_then(|navigated| {
                self.tabs.record_navigation(owner, navigated.clone())?;
                self.invalidated(owner, tab.id);
                Ok(navigated)
            }),
        };
        if restored.is_err() && self.tabs.abandon(tab.id) {
            self.close_unassigned(tab.id).ok();
        }
        if self
            .tabs
            .records()
            .iter()
            .any(|record| record.id == tab.id && record.slot.has_page())
        {
            self.opened(owner);
        }
        restored
    }

    fn list(&mut self, owner: SessionId) -> Result<Value, Failure> {
        self.resolve(owner, None, Restore::Deferred)?;
        let mut shown = Vec::new();
        for entry in self.tabs.listed(owner) {
            let mut tab = entry.tab.clone();
            if entry.stale
                && let Some(fresh) = self.fetched(tab.id)
            {
                self.tabs.refreshed(tab.id, fresh.clone());
                tab.page = fresh;
            }
            let mut listed = shown_tab(&tab);
            listed["current"] = json!(entry.current);
            listed["loaded"] = json!(entry.loaded);
            listed["private"] = json!(entry.kind == TabKind::Private);
            shown.push(listed);
        }
        Ok(Value::Array(shown))
    }

    fn fetched(&mut self, tab: TabId) -> Option<Page> {
        self.effects.push(json!({"get_url": tab.to_string()}));
        let url = self.driver.shown(tab).ok()?.url.clone();
        self.effects.push(json!({"get_title": tab.to_string()}));
        let title = self.driver.shown(tab).ok()?.title.clone();
        Some(Page { url, title })
    }

    fn replaced(&mut self, tab: TabId, reconciled: Reconciled) -> TabClosed<Failure> {
        if let Some(closed) = TabClosed::reconciled(tab, reconciled) {
            return closed;
        }
        let Reconciled::NeedsReplacement { owner } = reconciled else {
            unreachable!()
        };
        match self.create_locked(owner, TabKind::SignedIn) {
            Ok(replacement) => TabClosed::replaced(tab, owner, replacement.id),
            Err(failure) => TabClosed::unreplaced(tab, owner, failure),
        }
    }

    fn close(&mut self, owner: SessionId, requested: TabId) -> Result<Value, Failure> {
        let tab = self.resolve(owner, Some(requested), Restore::Deferred)?.id;
        let loaded = self.tabs.begin_close(owner, tab)?;
        let closed = self.closed(owner, tab, loaded);
        self.tabs.close_settled(tab);
        let closed = closed?;
        match &closed.replacement_error {
            Some(failure) => Err(failure.clone()),
            None => Ok(shown_close(&closed)),
        }
    }

    fn closed(
        &mut self,
        owner: SessionId,
        tab: TabId,
        loaded: bool,
    ) -> Result<TabClosed<Failure>, Failure> {
        if loaded {
            self.close_tab(tab)?;
        }
        let reconciled = self
            .tabs
            .reconcile_closed(tab, Some(owner))
            .ok_or_else(|| Failure::from(TabError::NotFound))?;
        if !matches!(reconciled, Reconciled::Temporary) {
            self.invalidated(owner, tab);
        }
        Ok(self.replaced(tab, reconciled))
    }

    fn external_close(&mut self, tab: TabId) -> Value {
        let confirmed = self.confirmations.pop_front().unwrap_or(true);
        let closed = if confirmed {
            self.tabs
                .reconcile_closed(tab, None)
                .map(|reconciled| self.replaced(tab, reconciled))
        } else {
            None
        };
        if let Some(TabClosed {
            owner: Some(owner),
            replacement_error: Some(failure),
            ..
        }) = &closed
        {
            self.tabs.replacement_failed(*owner, tab, failure.clone());
        }
        self.tabs.external_close_finished(tab);
        closed.as_ref().map_or(Value::Null, shown_close)
    }

    fn page_opened(
        &mut self,
        tab: TabId,
        opener: Option<TabId>,
        kind: TabKind,
    ) -> Result<Value, Failure> {
        let popup = page(tab, "https://popup.example/", "Popup");
        self.driver.pages.insert(tab, popup.page.clone());
        let Opened::Close { warning } = self.tabs.page_opened(popup, opener, kind) else {
            return Ok(Value::Null);
        };
        let closed = self.close_gone_or_not(tab);
        self.tabs.close_settled(tab);
        closed?;
        Ok(warning.map_or(Value::Null, |warning| {
            json!({
                "owner": warning.owner.to_string(),
                "tab": warning.tab.to_string(),
                "opener": warning.opener.to_string(),
                "limit": warning.limit.get(),
            })
        }))
    }

    fn temporary(&mut self, owner: SessionId, kind: TabKind) -> Result<Value, Failure> {
        let tab = loop {
            let admitted = self.tabs.admit_temporary(owner)?;
            let tab = match self.create_tab(None, owner, kind) {
                Ok(tab) => tab,
                Err(failure) => {
                    self.tabs.creation_failed(admitted);
                    return Err(failure);
                }
            };
            match self.tabs.assign(admitted, tab.clone(), kind) {
                Assignment::Assigned => break tab,
                Assignment::ClosedFirst => {}
                Assignment::Reset { close_page } => {
                    if close_page {
                        self.close_unassigned(tab.id)?;
                    }
                    return Err(TabError::ContextChanged.into());
                }
            }
        };
        let inside = self.state();
        self.effects.push(json!({ "inside": inside }));
        if self.tabs.release_temporary(tab.id) {
            let closed = self.close_gone_or_not(tab.id);
            self.tabs.temporary_closed(tab.id);
            closed?;
        }
        Ok(shown_tab(&tab))
    }

    fn reclaim(&mut self, owner: SessionId) -> Result<Vec<TabId>, Failure> {
        let reclaimed = self.tabs.reclaimable(owner);
        for &tab in &reclaimed {
            self.tabs.expect_close(tab);
            if let Err(failure) = self.close_gone_or_not(tab) {
                self.tabs.close_settled(tab);
                return Err(failure);
            }
            self.tabs.unloaded(tab);
            self.tabs.close_settled(tab);
            self.invalidated(owner, tab);
        }
        Ok(reclaimed)
    }

    fn state(&self) -> Value {
        let tabs = &self.tabs;
        let ids = |set: &std::collections::BTreeSet<TabId>| {
            let mut ids: Vec<String> = set.iter().map(ToString::to_string).collect();
            ids.sort();
            ids
        };
        json!({
            "accepting": tabs.accepting(),
            "records": tabs.records().iter().map(|record| {
                let mut shown = shown_tab(&record.shown());
                shown["owner"] = json!(record.owner.to_string());
                shown["slot"] = json!(match record.slot {
                    TabSlot::Loaded { .. } => "loaded",
                    TabSlot::Restoring { .. } => "restoring",
                    TabSlot::Unloaded { .. } => "unloaded",
                });
                shown["last_url"] = json!(record.slot.last_url());
                shown["private"] = json!(record.kind == TabKind::Private);
                shown["temporary"] = json!(record.role == Role::Temporary);
                shown
            }).collect::<Vec<_>>(),
            "owned": shown_owned(tabs.owned()),
            "current": tabs.current_tabs().iter()
                .map(|(owner, tab)| (owner.to_string(), json!(tab.to_string())))
                .collect::<serde_json::Map<_, _>>(),
            "reserved": tabs.reservations().iter()
                .map(|(owner, count)| (owner.to_string(), json!(NonZeroUsize::get(*count))))
                .collect::<serde_json::Map<_, _>>(),
            "expected_closes": ids(tabs.expected_closes()),
            "closed_before_recording": ids(tabs.closed_before_recording()),
            "external_closes": ids(tabs.external_closes()),
            "replacement_failures": tabs.replacement_failures().iter()
                .map(|(owner, failure)| json!([owner.to_string(), failure.shown()]))
                .collect::<Vec<_>>(),
            "close_failures": tabs.close_failures().iter()
                .map(|(tab, (owner, failure))| {
                    (tab.to_string(), json!([owner.to_string(), failure.shown()]))
                })
                .collect::<serde_json::Map<_, _>>(),
        })
    }

    fn perform(&mut self, step: &[Value]) -> Result<Value, Fault> {
        let name = text(&step[0])?;
        let requested = |index: usize| {
            if step[index].is_null() {
                Ok(None)
            } else {
                tab_id(&step[index]).map(Some)
            }
        };
        Ok(match name {
            "open" => {
                self.tabs.open();
                Value::Null
            }
            "create" => shown_tab(&self.create_locked(owner(&step[1])?, kind(&step[2])?)?),
            "resolve" => {
                let restore = match text(&step[3])? {
                    "deferred" => Restore::Deferred,
                    "blank" => Restore::Blank,
                    _ => Restore::Restored,
                };
                shown_tab(&self.resolve(owner(&step[1])?, requested(2)?, restore)?)
            }
            "select" => {
                let owner = owner(&step[1])?;
                let tab = self.resolve(owner, requested(2)?, Restore::Deferred)?;
                self.tabs.make_current(owner, tab.id);
                shown_tab(&tab)
            }
            "list" => self.list(owner(&step[1])?)?,
            "record_navigation" => {
                let (owner, tab) = (owner(&step[1])?, tab_id(&step[2])?);
                let shown = page(tab, text(&step[3])?, text(&step[4])?);
                self.driver.pages.insert(tab, shown.page.clone());
                self.tabs.record_navigation(owner, shown)?;
                self.invalidated(owner, tab);
                Value::Null
            }
            "navigated" => {
                self.tabs.navigated(tab_id(&step[1])?, text(&step[2])?);
                Value::Null
            }
            "browser_shows" => {
                let shown = page(tab_id(&step[1])?, text(&step[2])?, text(&step[3])?);
                self.driver.pages.insert(shown.id, shown.page);
                Value::Null
            }
            "vanish" => {
                self.driver.pages.remove(&tab_id(&step[1])?);
                Value::Null
            }
            "fail_next" => {
                let code = ErrorCode::ALL
                    .into_iter()
                    .find(|code| step[2].as_str() == Some(code.as_str()))
                    .ok_or(Fault::Malformed)?;
                let call = text(&step[1])?;
                let failure = Failure::new(code, &format!("the {call} failed"));
                match call {
                    "create" => self.driver.create_failures.push_back(failure),
                    "navigate" => self.driver.navigate_failures.push_back(failure),
                    _ => self.driver.close_failures.push_back(failure),
                }
                Value::Null
            }
            "before_assignment" => {
                self.before_assignment.push_back(text(&step[1])?.to_owned());
                Value::Null
            }
            "confirm" => {
                self.confirmations
                    .push_back(step[1].as_bool().ok_or(Fault::Malformed)?);
                Value::Null
            }
            "page_opened" => self.page_opened(tab_id(&step[1])?, requested(2)?, kind(&step[3])?)?,
            "external_close" => {
                let tab = tab_id(&step[1])?;
                self.driver.pages.remove(&tab);
                if self.tabs.begin_external_close(tab) {
                    self.external_close(tab)
                } else {
                    json!("ignored")
                }
            }
            "hold_external_close" => {
                let tab = tab_id(&step[1])?;
                self.driver.pages.remove(&tab);
                if self.tabs.begin_external_close(tab) {
                    self.held = Some(tab);
                    json!("held")
                } else {
                    json!("ignored")
                }
            }
            "release_close" => {
                let tab = self.held.take().ok_or(Fault::Malformed)?;
                self.external_close(tab)
            }
            "close" => self.close(owner(&step[1])?, tab_id(&step[2])?)?,
            "temporary" => self.temporary(owner(&step[1])?, kind(&step[2])?)?,
            "snapshots" => match self.tabs.snapshots()? {
                Snapshots::AwaitCloses => return Err(Fault::Malformed),
                Snapshots::Ready(snapshots) => snapshots
                    .iter()
                    .map(|snapshot| {
                        let mut shown = shown_tab(&snapshot.tab);
                        shown["owner"] = json!(snapshot.owner.to_string());
                        shown["current"] = json!(snapshot.current);
                        shown["private"] = json!(snapshot.kind == TabKind::Private);
                        shown
                    })
                    .collect(),
            },
            "clear" => shown_owned(&self.tabs.clear()),
            "suspend" => {
                self.tabs.suspend();
                Value::Null
            }
            "reclaim" => self
                .reclaim(owner(&step[1])?)?
                .iter()
                .map(ToString::to_string)
                .collect(),
            "forget" => {
                let owner = owner(&step[1])?;
                self.reclaim(owner)?;
                self.tabs.forget(owner);
                Value::Null
            }
            "remembered" => shown_owned(&self.tabs.remembered()),
            "loaded_workspaces" => {
                let mut owners: Vec<String> = self
                    .tabs
                    .loaded_workspaces()
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                owners.sort();
                json!(owners)
            }
            "is_public" => json!(self.tabs.is_public(owner(&step[1])?, tab_id(&step[2])?)),
            "owner_of" => json!(
                self.tabs
                    .owner_of(tab_id(&step[1])?)
                    .map(|owner| owner.to_string())
            ),
            "current_tab" => json!(
                self.tabs
                    .current_tab(owner(&step[1])?)
                    .map(|tab| tab.to_string())
            ),
            _ => return Err(Fault::Malformed),
        })
    }

    fn step(&mut self, step: &[Value]) -> Value {
        self.effects.clear();
        let mut shown = json!({"step": step, "effects": []});
        match self.perform(step) {
            Ok(result) => shown["result"] = result,
            Err(Fault::Failed(failure)) => shown["error"] = failure.shown(),
            Err(Fault::Malformed) => shown["malformed"] = json!(true),
        }
        shown["effects"] = Value::Array(std::mem::take(&mut self.effects));
        shown["after"] = self.state();
        shown
    }
}

#[test]
fn the_tab_table_decides_what_python_tab_state_decides() {
    let recorded = vectors::load("tabs.json").unwrap();
    let scenarios = vectors::entries(&recorded, "scenarios");
    assert!(!scenarios.is_empty());
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        let limit =
            NonZeroUsize::new(usize::try_from(scenario["limit"].as_u64().unwrap()).unwrap())
                .unwrap();
        let mut replay = Replay::new(TabLimit::new(limit));
        for (index, recorded) in vectors::entries(scenario, "steps").iter().enumerate() {
            let step = recorded["step"].as_array().unwrap();
            assert_eq!(recorded, &replay.step(step), "{name}, step {index}");
        }
    }
}
