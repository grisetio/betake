use std::rc::Rc;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{HistoryDirection, LoadState, Tab as AdapterTab};
use betake_core::{Command, Deadline, SessionId, TabError, TabId, TabSpace};
use betake_protocol::{Object, Value};
use betake_registry::{Engine, Operation, TabUse};
use betake_values::CanonicalUrl;

use super::{LAB_TAB_OPERATIONS, Lab, LabFailure, Running, gate};
use crate::adapter_client::{EngineError, InFlight};
use crate::broker::Broker;
use crate::engine::EngineFailure;
use crate::failure::RequestFailure;
use crate::json::{integer, text};
use crate::tabs::commands::LabOpen;
use crate::tabs::{Aimed, OnEngine, get_title, get_url};

const CALL_MS: u64 = 60_000;
const ADDRESS_KEY: &str = "final_url";

fn engine_failure(error: EngineError) -> RequestFailure {
    EngineFailure::from(error).into()
}

fn blocked_notice(hosts: &[String]) -> Vec<String> {
    if hosts.is_empty() {
        return Vec::new();
    }
    vec![format!("the lab proxy refused {}", hosts.join(", "))]
}

fn engine_value(running: &Running) -> Value {
    let mut engine = Object::new();
    engine.insert("name", text(running.info().name.as_str()));
    engine.insert("version", text(running.info().version.as_str()));
    Value::Object(engine)
}

fn shown(tab: TabId, url: &str, title: &str) -> Object {
    let mut result = Object::new();
    result.insert("tab_id", text(tab.to_string()));
    result.insert(ADDRESS_KEY, text(url));
    result.insert("title", text(title));
    result
}

impl Lab {
    fn deadline(&self, deadline: Option<&Deadline>) -> Deadline {
        deadline
            .copied()
            .unwrap_or_else(|| Deadline::new(self.clock.monotonic(), CALL_MS))
    }

    fn gate(&self, url: &CanonicalUrl) -> Result<(), LabFailure> {
        let targets = self.targets()?;
        match gate::admit(targets, url) {
            Some(_) => Ok(()),
            None => Err(LabFailure::NotATarget {
                url: url.to_string(),
                targets: targets.to_string(),
            }),
        }
    }

    pub fn aims_at(
        &self,
        session: SessionId,
        operation: Operation,
        requested: Option<&str>,
    ) -> bool {
        if !matches!(operation.runs_on().tab, TabUse::Existing(_)) {
            return false;
        }
        match requested {
            Some(requested) => {
                TabId::parse(requested).is_some_and(|tab| tab.space() == TabSpace::Lab)
            }
            None => self.current.borrow().contains(&session),
        }
    }

    pub fn left_for_a_signed_in_tab(&self, session: SessionId) {
        self.current.borrow_mut().remove(&session);
    }

    pub fn current_is_lab(&self, session: SessionId) -> bool {
        self.current.borrow().contains(&session)
    }

    pub fn listed(&self, session: SessionId, mut listed: Object) -> Object {
        let lab = self.tabs.borrow().list(session);
        let Some(Value::Array(lab_tabs)) = lab.get("tabs") else {
            return listed;
        };
        if lab_tabs.is_empty() {
            return listed;
        }
        let lab_current = self.current_is_lab(session);
        let mut tabs: Vec<Value> = match listed.get("tabs") {
            Some(Value::Array(tabs)) => tabs.clone(),
            Some(_) | None => Vec::new(),
        };
        if lab_current {
            for tab in &mut tabs {
                if let Value::Object(tab) = tab {
                    tab.insert("current", Value::Bool(false));
                }
            }
        }
        tabs.extend(lab_tabs.iter().cloned().map(|tab| match tab {
            Value::Object(mut tab) if !lab_current => {
                tab.insert("current", Value::Bool(false));
                Value::Object(tab)
            }
            tab @ (Value::Object(_)
            | Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)) => tab,
        }));
        listed.insert(
            "count",
            integer(i64::try_from(tabs.len()).unwrap_or(i64::MAX)),
        );
        listed.insert("tabs", Value::Array(tabs));
        listed
    }

    async fn concluded(
        &self,
        running: &Rc<Running>,
        outcome: Result<Object, RequestFailure>,
    ) -> Result<Object, RequestFailure> {
        let blocked = running.proxy().refused().await;
        if running.ended() {
            self.retire(running);
            return Err(RequestFailure::from(LabFailure::Stopped).noted(blocked_notice(&blocked)));
        }
        match outcome {
            Ok(mut result) => {
                result.insert("engine", engine_value(running));
                if !blocked.is_empty() {
                    result.insert(
                        "blocked",
                        Value::Array(blocked.into_iter().map(text).collect()),
                    );
                }
                Ok(result)
            }
            Err(failure) => Err(failure.noted(blocked_notice(&blocked))),
        }
    }

    pub async fn open(
        &self,
        session: SessionId,
        url: &CanonicalUrl,
        engine: Option<Engine>,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        let _in_use = self.begin();
        self.gate(url)?;
        let deadline = self.deadline(deadline);
        let running = self.engine(engine, &deadline).await?;
        let _turn = self.commands.acquire().await;
        running.proxy().flush().await;
        let outcome = async {
            let reservation = self.tabs.borrow_mut().reserve(session)?;
            let opened = running
                .adapter()
                .open::<LabOpen>(reservation, Some(url.to_string()), &deadline)
                .await
                .map_err(engine_failure)?;
            let tab = self.tabs.borrow_mut().insert(opened)?;
            self.current.borrow_mut().insert(session);
            let (url, title) = self.tabs.borrow().shown_of(tab).ok_or(TabError::NotFound)?;
            Ok(shown(tab, &url, &title))
        }
        .await;
        self.concluded(&running, outcome).await
    }

    async fn navigated(
        &self,
        tab: TabId,
        sent: Result<
            InFlight<impl betake_adapter_protocol::Call<Output = AdapterTab>>,
            EngineError,
        >,
    ) -> Result<Object, RequestFailure> {
        let reached = sent
            .map_err(engine_failure)?
            .await
            .map_err(engine_failure)?;
        self.tabs
            .borrow_mut()
            .shown(tab, reached.url.clone(), reached.title.clone());
        Ok(shown(tab, &reached.url, &reached.title))
    }

    pub async fn on_tab(
        &self,
        session: SessionId,
        operation: Operation,
        command: &Command,
        requested: Option<&str>,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        let _in_use = self.begin();
        if let Command::PageOpen { url, .. } = command {
            self.gate(url)?;
        }
        let requested = requested.and_then(TabId::parse);
        let running = self.running_tab_engine()?;
        let aimed = self.tabs.borrow().gate(session, operation, requested)?;
        let Some(aimed) = aimed.filter(|aimed| LAB_TAB_OPERATIONS.contains(&aimed.operation()))
        else {
            return Err(LabFailure::NotBuilt(operation).into());
        };
        let deadline = self.deadline(deadline);
        let _turn = self.commands.acquire().await;
        running.proxy().flush().await;
        let wait_until = LoadState::Domcontentloaded;
        let outcome = match aimed {
            Aimed::PageGetUrl(admitted) => {
                get_url(&admitted, &deadline).await.map_err(engine_failure)
            }
            Aimed::PageGetTitle(admitted) => get_title(&admitted, &deadline)
                .await
                .map_err(engine_failure),
            Aimed::PageOpen(admitted) => match command {
                Command::PageOpen { url, .. } => {
                    let tab = admitted.tab();
                    let call = ops::Navigate {
                        tab_id: tab.in_adapter().clone(),
                        url: url.to_string(),
                        wait_until,
                    };
                    self.navigated(tab.id(), admitted.send(call, &deadline))
                        .await
                }
                Command::RequestStatus { .. }
                | Command::LogsList(_)
                | Command::LogsExport(_)
                | Command::UsageReport(_)
                | Command::DetectionReport { .. }
                | Command::ViewStatus
                | Command::ViewSetup
                | Command::CaptureStart { .. }
                | Command::CaptureStatus
                | Command::CaptureStop
                | Command::CapturePurge
                | Command::SecurityStatus
                | Command::MachineSetup
                | Command::PageGetUrl { .. }
                | Command::PageGetTitle { .. }
                | Command::PageSnapshot { .. }
                | Command::PageRead { .. }
                | Command::PageData { .. }
                | Command::PageSave { .. }
                | Command::PageReload { .. }
                | Command::PageTraverse { .. }
                | Command::PageFind { .. }
                | Command::PageInspect { .. }
                | Command::PageWaitUrl { .. }
                | Command::PageWaitText { .. }
                | Command::PageWaitIdle { .. }
                | Command::PageWaitRef { .. }
                | Command::PageWaitDownload
                | Command::TabList
                | Command::TabNew { .. }
                | Command::LabOpen { .. }
                | Command::TabSelect { .. }
                | Command::TabClose { .. }
                | Command::TabHandoff { .. }
                | Command::TabTakeBack { .. }
                | Command::PageInput { .. }
                | Command::PageNamedInput { .. }
                | Command::PageFillSecret { .. }
                | Command::PageCaptureSecret { .. }
                | Command::PageCaptureReveal { .. }
                | Command::PageCaptureEnd { .. }
                | Command::DialogAnswer { .. }
                | Command::PageImage { .. }
                | Command::WebSearch { .. }
                | Command::WebFetch { .. } => Err(EngineFailure::Unexpected.into()),
            },
            Aimed::PageReload(admitted) => {
                let tab = admitted.tab();
                let call = ops::Reload {
                    tab_id: tab.in_adapter().clone(),
                    wait_until,
                };
                self.navigated(tab.id(), admitted.send(call, &deadline))
                    .await
            }
            Aimed::PageBack(admitted) => {
                let tab = admitted.tab();
                let call = ops::TraverseHistory {
                    tab_id: tab.in_adapter().clone(),
                    direction: HistoryDirection::Back,
                    wait_until,
                };
                self.navigated(tab.id(), admitted.send(call, &deadline))
                    .await
            }
            Aimed::PageForward(admitted) => {
                let tab = admitted.tab();
                let call = ops::TraverseHistory {
                    tab_id: tab.in_adapter().clone(),
                    direction: HistoryDirection::Forward,
                    wait_until,
                };
                self.navigated(tab.id(), admitted.send(call, &deadline))
                    .await
            }
            Aimed::TabSelect(admitted) => {
                let tab = admitted.tab().id();
                self.tabs.borrow_mut().select(session, tab)?;
                self.current.borrow_mut().insert(session);
                let mut result = Object::new();
                result.insert("tab_id", text(tab.to_string()));
                Ok(result)
            }
            Aimed::TabClose(admitted) => {
                let tab = admitted.tab();
                let call = ops::CloseTab {
                    tab_id: tab.in_adapter().clone(),
                };
                let closed = match admitted.send(call, &deadline) {
                    Ok(closing) => closing.await.map_err(engine_failure),
                    Err(error) => Err(engine_failure(error)),
                };
                closed.and_then(|()| {
                    let mut tabs = self.tabs.borrow_mut();
                    tabs.close(session, tab.id())?;
                    let current = tabs.current(session);
                    if current.is_none() {
                        self.current.borrow_mut().remove(&session);
                    }
                    let mut result = Object::new();
                    result.insert("closed_tab_id", text(tab.id().to_string()));
                    result.insert(
                        "current_tab_id",
                        current.map_or(Value::Null, |current| text(current.to_string())),
                    );
                    Ok(result)
                })
            }
            unbuilt @ (Aimed::PageRead(_)
            | Aimed::PageSnapshot(_)
            | Aimed::PageLook(_)
            | Aimed::PageMatch(_)
            | Aimed::PageMeasure(_)
            | Aimed::PageOrient(_)
            | Aimed::PageSave(_)
            | Aimed::PageData(_)
            | Aimed::PageFindRole(_)
            | Aimed::PageFindLabel(_)
            | Aimed::PageFindText(_)
            | Aimed::PageClick(_)
            | Aimed::PageHover(_)
            | Aimed::PageCheck(_)
            | Aimed::PageUncheck(_)
            | Aimed::PageFill(_)
            | Aimed::PageType(_)
            | Aimed::PagePress(_)
            | Aimed::PageDrag(_)
            | Aimed::PageSelect(_)
            | Aimed::PageScroll(_)
            | Aimed::PageUpload(_)
            | Aimed::PageFillSecret(_)
            | Aimed::PageCaptureSecret(_)
            | Aimed::PageCaptureReveal(_)
            | Aimed::PageCaptureEnd(_)
            | Aimed::DialogAccept(_)
            | Aimed::DialogDismiss(_)
            | Aimed::PageWaitRef(_)
            | Aimed::PageWaitUrl(_)
            | Aimed::PageWaitText(_)
            | Aimed::PageWaitIdle(_)
            | Aimed::PageWaitDownload(_)
            | Aimed::PageGetText(_)
            | Aimed::PageGetValue(_)
            | Aimed::PageGetAttribute(_)
            | Aimed::TabHandoff(_)
            | Aimed::TabTakeBack(_)) => Err(LabFailure::NotBuilt(unbuilt.operation()).into()),
        };
        self.concluded(&running, outcome).await
    }
}

impl Broker {
    pub(crate) async fn lab_open(
        &self,
        session: SessionId,
        url: &CanonicalUrl,
        engine: Option<Engine>,
        deadline: Option<&Deadline>,
    ) -> Result<Object, RequestFailure> {
        self.lab.open(session, url, engine, deadline).await
    }
}
