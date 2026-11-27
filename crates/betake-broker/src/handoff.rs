pub mod driver;
pub mod loopback;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use betake_adapter_protocol::{TabId as EngineTabId, ops};
use betake_classifier::{LOOPBACK_SITE, PRIVATE_SITE, PageClassifier};
use betake_core::handoff_machine::{
    Arrival, Custody, Ending, EndsAt, Farewell, HandoffOutcome, HandoffPhase, Start, TakeBack,
    ViewEntry, ViewFallback, ViewerId, ViewerIdentity, refuse_start, take_back_target,
};
use betake_core::tab_slot::Page;
use betake_core::tabs::ShownTab;
use betake_core::{Deadline, Monotonic, SessionId, Span, TabId};
use betake_journal::{Context, HandoffPhase as JournalHandoffPhase, Kind};
use betake_protocol::{JsonString, NonEmptyText, Object, Value, Warning, WarningCode};
use betake_registry::{AfterHandoff, Audience, CommonOption, Operation};
use thiserror::Error;
use tokio::sync::Notify;

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
#[cfg(test)]
use crate::clock::Clock;
use crate::engine::call;
use crate::failure::RequestFailure;
use crate::handoff::driver::BoxFuture;
use crate::json::text;
use crate::race::{First, first};
use crate::tasks::Tasks;

const TOKEN_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ViewError {
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Io(String),
}

pub trait HandoffView {
    fn start(&self);
    fn refusal(&self) -> Option<&'static str>;
    fn admit(&self, handoff: Rc<ActiveHandoff>)
    -> BoxFuture<'_, Result<Option<String>, ViewError>>;
    fn entry(&self, handoff: &ActiveHandoff) -> ViewEntry;
    fn status(&self) -> Object;
    fn revoke(&self, handoff: &ActiveHandoff) -> BoxFuture<'_, ()>;
    fn close(&self) -> BoxFuture<'_, ()>;
}

pub struct ActiveHandoff {
    token: String,
    session: SessionId,
    tab_id: TabId,
    site: String,
    reason: String,
    custody: Rc<RefCell<Custody>>,
    ending_notify: Notify,
    returned_notify: Notify,
    returned: Cell<bool>,
    ending_result: RefCell<Option<Ending>>,
    context: RefCell<Option<Context>>,
}

impl ActiveHandoff {
    pub fn token(&self) -> &str {
        &self.token
    }

    pub const fn session(&self) -> SessionId {
        self.session
    }

    pub const fn tab_id(&self) -> TabId {
        self.tab_id
    }

    pub fn site(&self) -> &str {
        &self.site
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn ending(&self) -> Option<HandoffOutcome> {
        self.custody
            .borrow()
            .handed_over()
            .and_then(betake_core::handoff_machine::Handoff::ending)
    }

    pub fn is_ending(&self) -> bool {
        self.ending().is_some() || self.returned.get()
    }

    pub async fn wait_ending(&self) {
        while !self.is_ending() {
            self.ending_notify.notified().await;
        }
    }

    pub async fn wait_returned(&self) {
        while !self.returned.get() {
            self.returned_notify.notified().await;
        }
    }

    pub fn note_input(&self, now: Monotonic) {
        if let Some(handoff) = self.custody.borrow_mut().handed_over_mut() {
            handoff.activity_mut().note_input(now);
        }
    }

    pub fn forwarding_began(&self, now: Monotonic) {
        if let Some(handoff) = self.custody.borrow_mut().handed_over_mut() {
            handoff.activity_mut().forwarding_began(now);
        }
    }

    pub fn forwarding_ended(&self, now: Monotonic) {
        if let Some(handoff) = self.custody.borrow_mut().handed_over_mut() {
            handoff.activity_mut().forwarding_ended(now);
        }
    }

    #[cfg(test)]
    pub fn take_back_now(
        &self,
        now: Monotonic,
    ) -> Result<TakeBack, betake_core::handoff_machine::TakeBackRefusal> {
        self.custody.borrow_mut().take_back(self.tab_id, now)
    }

    pub fn view_fell_back(&self, fallback: ViewFallback) {
        if let Some(handoff) = self.custody.borrow_mut().handed_over_mut() {
            handoff.view_fell_back(fallback);
        }
    }

    pub fn viewer_arrives(&self, viewer: ViewerId, identity: Option<ViewerIdentity>) -> Arrival {
        self.custody
            .borrow_mut()
            .handed_over_mut()
            .map_or(Arrival::Ending, |handoff| {
                handoff.viewer_arrives(viewer, identity)
            })
    }

    pub fn farewell(&self, viewer: ViewerId) -> Farewell {
        self.custody
            .borrow()
            .handed_over()
            .map_or(Farewell::Quiet, |handoff| handoff.farewell(viewer))
    }

    pub fn viewer_closed(&self, viewer: ViewerId) {
        if let Some(handoff) = self.custody.borrow_mut().handed_over_mut() {
            handoff.viewer_closed(viewer);
        }
    }

    pub fn greeting(&self) -> Option<Object> {
        self.custody
            .borrow()
            .handed_over()
            .map(betake_core::handoff_machine::Handoff::greeting)
    }

    pub fn finish_closed(&self) {
        if !self.custody.borrow_mut().close().is_empty() {
            self.ending_notify.notify_waiters();
        }
    }

    fn finish_timeout(&self, now: Monotonic) {
        if !self.custody.borrow_mut().timeout(now).is_empty() {
            self.ending_notify.notify_waiters();
        }
    }

    fn mark_returned(&self, ending: Ending) {
        *self.ending_result.borrow_mut() = Some(ending);
        self.returned.set(true);
        self.ending_notify.notify_waiters();
        self.returned_notify.notify_waiters();
    }

    fn take_ending_result(&self) -> Option<Ending> {
        self.ending_result.borrow().as_ref().copied()
    }

    #[cfg(test)]
    pub fn for_test(tab_id: TabId, site: &str, reason: &str, clock: &Clock) -> Rc<Self> {
        let mut custody = Custody::default();
        let timeout = Span::from_secs(3_600);
        let ends_at = EndsAt::after(clock.wall(), timeout).expect("ends_at");
        custody.hand_over(Start {
            site: site.to_owned(),
            reason: reason.to_owned(),
            now: clock.monotonic(),
            ends_at,
            timeout,
        });
        Rc::new(Self {
            token: random_token().expect("handoff token"),
            session: SessionId::DEFAULT,
            tab_id,
            site: site.to_owned(),
            reason: reason.to_owned(),
            custody: Rc::new(RefCell::new(custody)),
            ending_notify: Notify::new(),
            returned_notify: Notify::new(),
            returned: Cell::new(false),
            ending_result: RefCell::new(None),
            context: RefCell::new(None),
        })
    }
}

type CustodyMap = BTreeMap<(SessionId, TabId), Rc<RefCell<Custody>>>;

pub struct HandoffRequest<'a> {
    pub reason: &'a str,
    pub timeout_ms: u64,
}

pub struct HandoffManager {
    view: Rc<dyn HandoffView>,
    classifier: Option<PageClassifier>,
    custodies: RefCell<CustodyMap>,
    active: RefCell<BTreeMap<(SessionId, TabId), Rc<ActiveHandoff>>>,
    returns: Tasks,
}

impl HandoffManager {
    pub fn new(view: Rc<dyn HandoffView>) -> Self {
        Self {
            view,
            classifier: PageClassifier::load().ok(),
            custodies: RefCell::new(BTreeMap::new()),
            active: RefCell::new(BTreeMap::new()),
            returns: Tasks::default(),
        }
    }

    pub fn start(&self) {
        self.view.start();
    }

    pub fn any_open(&self) -> bool {
        !self.active.borrow().is_empty()
    }

    pub fn with_person_in(&self, session: SessionId) -> bool {
        self.active
            .borrow()
            .keys()
            .any(|(owner, _)| *owner == session)
    }

    pub fn active_sessions(&self) -> std::collections::BTreeSet<SessionId> {
        self.active
            .borrow()
            .keys()
            .map(|(owner, _)| *owner)
            .collect()
    }

    pub fn clear_looks(&self) {
        for custody in self.custodies.borrow().values() {
            custody.borrow_mut().page_shown();
        }
        self.prune_settled();
    }

    pub fn forget_session(&self, session: SessionId) {
        self.custodies.borrow_mut().retain(|&(owner, _), custody| {
            owner != session || custody.borrow().handed_over().is_some()
        });
    }

    pub fn end_matching(&self, matches: impl Fn(SessionId, TabId) -> bool) {
        let matching_active: Vec<Rc<ActiveHandoff>> = self
            .active
            .borrow()
            .iter()
            .filter(|&(&(owner, tab), _)| matches(owner, tab))
            .map(|(_, active)| Rc::clone(active))
            .collect();
        for active in matching_active {
            active.finish_closed();
        }
        for (&(owner, tab), custody) in self.custodies.borrow().iter() {
            if matches(owner, tab) && custody.borrow().handed_over().is_none() {
                let _ = custody.borrow_mut().close();
            }
        }
    }

    pub async fn settle(&self) {
        let active: Vec<Rc<ActiveHandoff>> = self.active.borrow().values().cloned().collect();
        for handoff in active {
            handoff.wait_returned().await;
        }
        self.returns.drain().await;
    }

    pub async fn close(&self) {
        self.end_matching(|_, _| true);
        self.settle().await;
        self.view.close().await;
    }

    pub fn queue_fallback_warnings(&self, session: SessionId) -> Vec<Warning> {
        let mut warnings = Vec::new();
        for (&(owner, tab), custody) in self.custodies.borrow().iter() {
            if owner != session {
                continue;
            }
            if let Some(object) = custody.borrow_mut().fallback_warning(tab)
                && let Some(warning) = warning_from_object(object)
            {
                warnings.push(warning);
            }
        }
        warnings
    }

    pub fn view_status(&self) -> Object {
        let mut status = self.view.status();
        let report = status
            .iter()
            .map(|(name, value)| {
                let name = name.to_utf8().unwrap_or_default();
                let formatted = match value {
                    Value::Bool(true) => "yes".to_owned(),
                    Value::Bool(false) => "no".to_owned(),
                    Value::String(text) => text.to_utf8().unwrap_or_default(),
                    Value::Integer(number) => number.as_str().to_owned(),
                    Value::Float(number) => number.to_string(),
                    Value::Null => "None".to_owned(),
                    Value::Array(_) | Value::Object(_) => String::new(),
                };
                format!("{name}: {formatted}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        status.insert("report", text(report));
        status
    }

    fn custody_for(&self, session: SessionId, tab: TabId) -> Rc<RefCell<Custody>> {
        self.custodies
            .borrow_mut()
            .entry((session, tab))
            .or_insert_with(|| Rc::new(RefCell::new(Custody::default())))
            .clone()
    }

    fn prune_settled(&self) {
        self.custodies.borrow_mut().retain(|_, custody| {
            let guard = custody.borrow();
            guard.held() || guard.refuse_blind_action().is_err()
        });
    }
}

fn warning_from_object(object: Object) -> Option<Warning> {
    let Value::String(code) = object.get("code")? else {
        return None;
    };
    let Value::String(detail) = object.get("detail")? else {
        return None;
    };
    Some(Warning {
        code: WarningCode::parse(code)?,
        detail: NonEmptyText::new(detail.to_utf8()?)?,
        fields: object,
    })
}

fn random_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn handoff_site(classifier: Option<&PageClassifier>, url: &str) -> String {
    if let Some(classifier) = classifier
        && let Some(site) = classifier.registrable_site(url)
        && site.as_str() != LOOPBACK_SITE
        && site.as_str() != PRIVATE_SITE
    {
        return site.as_str().to_owned();
    }
    url_hostname(url).unwrap_or_else(|| "a blank page".to_owned())
}

fn url_hostname(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest)?;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let hostport = match authority.rsplit_once('@') {
        Some((_, hostport)) => hostport,
        None => authority,
    };
    if hostport.is_empty() {
        return None;
    }
    let host = if let Some(bracketed) = hostport.strip_prefix('[') {
        bracketed.split_once(']')?.0
    } else {
        match hostport.rsplit_once(':') {
            Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => host,
            _ => hostport,
        }
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

const fn journal_phase(phase: HandoffPhase) -> JournalHandoffPhase {
    match phase {
        HandoffPhase::Started => JournalHandoffPhase::Started,
        HandoffPhase::Ended(HandoffOutcome::TakenBack) => JournalHandoffPhase::TakenBack,
        HandoffPhase::Ended(HandoffOutcome::TimedOut) => JournalHandoffPhase::TimedOut,
        HandoffPhase::Ended(HandoffOutcome::Closed) => JournalHandoffPhase::Closed,
    }
}

impl Broker {
    pub fn record_handoff(&self, phase: HandoffPhase, base: Option<&Context>, session: SessionId) {
        if let Some(context) = self.workspace_context(session, base, None) {
            self.append(context, Kind::Handoff(journal_phase(phase)));
        }
    }

    pub fn handoff_target_tab(
        &self,
        session: SessionId,
        operation: Operation,
        requested: Option<&JsonString>,
    ) -> Option<TabId> {
        let tab = match requested {
            Some(text) => text.to_utf8().as_deref().and_then(TabId::parse),
            None if operation.command().accepts(CommonOption::Tab) => {
                self.tabs.borrow().current_tab(session)
            }
            None => None,
        }?;
        self.tabs
            .borrow()
            .workspace_tab_ids(session)
            .contains(&tab)
            .then_some(tab)
    }

    pub fn check_handed_over(
        &self,
        session: SessionId,
        operation: Operation,
        requested: Option<&JsonString>,
    ) -> Result<(), RequestFailure> {
        if !self.handoffs.any_open()
            || matches!(operation, Operation::TabHandoff | Operation::TabTakeBack)
        {
            return Ok(());
        }
        let Some(tab) = self.handoff_target_tab(session, operation, requested) else {
            return Ok(());
        };
        let custody = self
            .handoffs
            .custodies
            .borrow()
            .get(&(session, tab))
            .cloned();
        let Some(custody) = custody else {
            return Ok(());
        };
        let current = self.tabs.borrow().current_tab(session) == Some(tab);
        custody
            .borrow_mut()
            .refuse_while_with_person(tab, current, self.clock.wall())?;
        Ok(())
    }

    pub fn handed_back(&self, session: SessionId, tab: TabId) -> bool {
        self.handoffs
            .custodies
            .borrow()
            .get(&(session, tab))
            .is_some_and(|custody| custody.borrow().refuse_blind_action().is_err())
    }

    pub fn check_after_handoff(
        &self,
        session: SessionId,
        tab: TabId,
        operation: Operation,
        has_fresh_ref: bool,
    ) -> Result<(), RequestFailure> {
        let Audience::Model(spec) = operation.command().audience else {
            return Ok(());
        };
        if spec.after_handoff != AfterHandoff::NeedsRefOrView || has_fresh_ref {
            return Ok(());
        }
        let custody = self
            .handoffs
            .custodies
            .borrow()
            .get(&(session, tab))
            .cloned();
        if let Some(custody) = custody {
            custody.borrow().refuse_blind_action()?;
        }
        Ok(())
    }

    pub fn note_page_seen(
        &self,
        session: SessionId,
        tab: TabId,
        operation: Operation,
        partial_view: bool,
    ) {
        let Audience::Model(spec) = operation.command().audience else {
            return;
        };
        let lifts = match spec.after_handoff {
            AfterHandoff::ReplacesPage => true,
            AfterHandoff::ShowsPage => !partial_view,
            AfterHandoff::NoTab | AfterHandoff::Unguarded | AfterHandoff::NeedsRefOrView => false,
        };
        if !lifts {
            return;
        }
        let custody = self
            .handoffs
            .custodies
            .borrow()
            .get(&(session, tab))
            .cloned();
        if let Some(custody) = custody {
            custody.borrow_mut().page_shown();
            self.handoffs.prune_settled();
        }
    }

    pub async fn hand_off(
        self: &Rc<Self>,
        session: SessionId,
        tab: TabId,
        request: HandoffRequest<'_>,
        link: &EngineLink,
        base: &Context,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        let HandoffRequest { reason, timeout_ms } = request;
        let current = self.tabs.borrow().current_tab(session) == Some(tab);
        if let Some(existing) = self.handoffs.active.borrow().get(&(session, tab)).cloned() {
            let entry = self.handoffs.view.entry(&existing);
            let mut custody = existing.custody.borrow_mut();
            let Some(handoff) = custody.handed_over_mut() else {
                return Err(crate::engine::EngineFailure::Unexpected.into());
            };
            return Ok(handoff
                .report(tab, current, self.clock.wall(), true, &entry)
                .to_object());
        }
        let pointer_held = link.with_mirrors(|mirrors| {
            mirrors
                .held_pointer(&EngineTabId::new(tab.to_string()))
                .is_some()
        });
        refuse_start(self.handoffs.view.refusal(), pointer_held)?;

        let url = call(
            link,
            ops::GetUrl {
                tab_id: EngineTabId::new(tab.to_string()),
            },
            deadline,
        )
        .await?;
        let site = handoff_site(self.handoffs.classifier.as_ref(), &url);
        let timeout = Span::from_millis(timeout_ms);
        let now_mono = self.clock.monotonic();
        let now_wall = self.clock.wall();
        let ends_at =
            EndsAt::after(now_wall, timeout).ok_or(crate::engine::EngineFailure::Unexpected)?;
        let token = random_token().map_err(|_| crate::engine::EngineFailure::Unexpected)?;

        let custody = self.handoffs.custody_for(session, tab);
        let started = custody.borrow_mut().hand_over(Start {
            site: site.clone(),
            reason: reason.to_owned(),
            now: now_mono,
            ends_at,
            timeout,
        });
        if started.is_none() {
            if let Some(existing) = self.handoffs.active.borrow().get(&(session, tab)).cloned() {
                let entry = self.handoffs.view.entry(&existing);
                let mut guard = existing.custody.borrow_mut();
                if let Some(handoff) = guard.handed_over_mut() {
                    return Ok(handoff
                        .report(tab, current, self.clock.wall(), true, &entry)
                        .to_object());
                }
            }
            return Err(crate::engine::EngineFailure::Unexpected.into());
        }

        self.record_handoff(HandoffPhase::Started, Some(base), session);
        let active = Rc::new(ActiveHandoff {
            token,
            session,
            tab_id: tab,
            site,
            reason: reason.to_owned(),
            custody: Rc::clone(&custody),
            ending_notify: Notify::new(),
            returned_notify: Notify::new(),
            returned: Cell::new(false),
            ending_result: RefCell::new(None),
            context: RefCell::new(Some(base.clone())),
        });
        self.handoffs
            .active
            .borrow_mut()
            .insert((session, tab), Rc::clone(&active));
        self.browser_changed();

        let return_deadline = now_mono.saturating_add(timeout);
        let broker = Rc::clone(self);
        let active_for_return = Rc::clone(&active);
        self.handoffs.returns.spawn(async move {
            broker
                .return_after_handoff(active_for_return, return_deadline)
                .await;
        });

        if let Err(error) = self.handoffs.view.admit(Rc::clone(&active)).await {
            active.finish_closed();
            active.wait_returned().await;
            custody.borrow_mut().forget_ended();
            self.handoffs.prune_settled();
            return Err(RequestFailure::ViewRefused(error.to_string()));
        }

        let entry = self.handoffs.view.entry(&active);
        let mut guard = custody.borrow_mut();
        let Some(handoff) = guard.handed_over_mut() else {
            return Err(crate::engine::EngineFailure::Unexpected.into());
        };
        Ok(handoff
            .report(tab, current, self.clock.wall(), false, &entry)
            .to_object())
    }

    async fn return_after_handoff(&self, active: Rc<ActiveHandoff>, deadline: Monotonic) {
        if let First::Right(()) =
            first(active.wait_ending(), self.clock.sleep_until(deadline)).await
        {
            active.finish_timeout(self.clock.monotonic());
        }
        active.finish_closed();
        self.handoffs.view.revoke(&active).await;
        let key = (active.session(), active.tab_id());
        self.handoffs.active.borrow_mut().remove(&key);
        self.lifecycle
            .borrow_mut()
            .note_activity(self.clock.monotonic());
        self.browser_changed();
        self.invalidate_refs(key.1);
        self.dialog_baselines
            .borrow_mut()
            .forget(|baseline| baseline.1 == key.1);
        self.web_reader.borrow_mut().forget(key.0);
        let returned = active.custody.borrow_mut().returned();
        if let Some(returned) = returned {
            let context = active.context.borrow().clone();
            self.record_handoff(
                HandoffPhase::Ended(returned.ending.outcome()),
                context.as_ref(),
                key.0,
            );
            active.mark_returned(returned.ending);
        } else {
            active.mark_returned(Ending::Closed);
        }
        self.handoffs.prune_settled();
    }

    pub async fn take_back(
        self: &Rc<Self>,
        session: SessionId,
        requested: Option<&JsonString>,
        base: &Context,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        let requested_text = requested.and_then(JsonString::to_utf8);
        let current = self.tabs.borrow().current_tab(session);
        let held: Vec<TabId> = self
            .handoffs
            .custodies
            .borrow()
            .iter()
            .filter(|&(&(owner, _), custody)| owner == session && custody.borrow().held())
            .map(|(&(_, tab), _)| tab)
            .collect();
        let tab = take_back_target(requested_text.as_deref(), current, &held)?;
        let custody = self
            .handoffs
            .custodies
            .borrow()
            .get(&(session, tab))
            .cloned()
            .ok_or(
                betake_core::handoff_machine::TakeBackRefusal::NothingToTakeBack {
                    tab: Some(betake_core::RequestedTab::Tab(tab)),
                },
            )?;
        let active = self.handoffs.active.borrow().get(&(session, tab)).cloned();
        let decision = custody
            .borrow_mut()
            .take_back(tab, self.clock.monotonic())?;
        let ending = match decision {
            TakeBack::Waits { .. } => {
                if let Some(active) = active {
                    *active.context.borrow_mut() = Some(base.clone());
                    active.ending_notify.notify_waiters();
                    active.wait_returned().await;
                    let _ = custody.borrow_mut().forget_ended();
                    active.take_ending_result().unwrap_or(Ending::Closed)
                } else {
                    custody
                        .borrow_mut()
                        .forget_ended()
                        .map_or(Ending::Closed, Ending::from)
                }
            }
            TakeBack::Reports(ending) => ending,
        };
        self.handoffs.prune_settled();

        let Some((still_open, view_fallback)) = ending.still_open() else {
            return Ok(betake_core::handoff_machine::HandedBack::Closed { tab }.to_object());
        };
        let (link, _in_use) = self.use_browser().await?;
        let engine_tab = EngineTabId::new(tab.to_string());
        let url = call(
            &link,
            ops::GetUrl {
                tab_id: engine_tab.clone(),
            },
            deadline,
        )
        .await?;
        let title = call(&link, ops::GetTitle { tab_id: engine_tab }, deadline).await?;
        let _ = self.tabs.borrow_mut().record_navigation(
            session,
            ShownTab {
                id: tab,
                page: Page {
                    url: url.clone(),
                    title: title.clone(),
                },
            },
        );
        let current = self.tabs.borrow().current_tab(session) == Some(tab);
        Ok(betake_core::handoff_machine::HandedBack::Returned {
            tab,
            current,
            outcome: still_open,
            url: &url,
            title: &title,
            view_fallback,
        }
        .to_object())
    }
}
