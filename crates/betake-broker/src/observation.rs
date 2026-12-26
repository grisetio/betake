use std::future::Future;
use std::num::NonZeroUsize;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{
    ElementInspection, ElementInspectionKind, ElementWaitState, LookupKind as EngineLookup,
};
use betake_core::actions::NamedElement;
use betake_core::browser::Refusal;
use betake_core::modal::describe_modal;
use betake_core::modal_notices::modal_notice;
use betake_core::refs::{
    Document, ElementSearch, HeldAnswer, ListedControl, ObservationRefusal, RefRefusal,
    TabHeldRefs, TabSurvey, Unpublished, UnpublishedFind, Unresolved, WorkspaceRefs,
};
use betake_core::told_apart::{
    boxes, repeated, targets, told_apart_suffix, told_rows, unplaced, within,
};
use betake_core::{
    BrowserGeneration, Deadline, ErrorCode, GateError, Inspection, Lookup, PageError, SessionId,
    TabId, WaitState,
};
use betake_journal::WarningKind;
use betake_observation::{
    AriaRole, CheckedMatches, DEFAULT_CONTENT_BYTES, ElementTarget, Escape, Extent, FindExtent,
    FindRequest, Found, FoundRow, HARD_OUTPUT_BYTES, Lines, LookupKind, Mode, ObservationError,
    ObservedPage, Ref, Scope, Snapshot, SnapshotRequest, bound_text, json_quoted,
    normalize_rendered_text, render_page_text,
};
use betake_page_data::redaction::safe_url;
use betake_protocol::{Integer, JsonString, Object, Value};
use betake_registry::{ArgumentName, Need, Operation, Shape};

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::{
    element_match, engine_tab, engine_target, engine_targets, geometry, rendered, snapshot,
};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::input::{Acting, InputRefusal};
use crate::json::text;
use crate::modals::{Dismissal, ModalCheck, Spot};
use crate::trace::{Running, Trace};
use crate::workspace::TabLoad;

const NO_MATCHES: &str = "no matches";
const NAME_MATCHES: &str = "matches a whole name or part of one, ignoring case";
const NAMED_CANDIDATES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(19);
const HIDDEN_INPUT: &str = "hidden";
const PASSWORD_INPUT: &str = "password";

#[derive(Clone, Copy)]
pub struct At<'a> {
    pub session: SessionId,
    pub generation: BrowserGeneration,
    pub link: &'a EngineLink,
    pub acting: Option<&'a Acting>,
    pub vault_session: Option<&'a str>,
}

impl At<'_> {
    pub fn deadline(&self) -> Option<Deadline> {
        self.acting.and_then(Acting::deadline)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Wait<'a> {
    Idle,
    Url {
        glob: &'a str,
        timeout_ms: u64,
    },
    Text {
        text: &'a str,
        timeout_ms: u64,
    },
    Ref {
        reference: &'a JsonString,
        state: WaitState,
        timeout_ms: u64,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct SnapshotAsk<'a> {
    pub tab: Option<&'a JsonString>,
    pub scope: Option<&'a JsonString>,
    pub interactive: bool,
    pub full: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FindAsk<'a> {
    pub tab: Option<&'a JsonString>,
    pub lookup: &'a Lookup,
    pub extent: FindExtent,
    pub with_url: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct InspectAsk<'a> {
    pub tab: Option<&'a JsonString>,
    pub reference: &'a JsonString,
    pub inspection: &'a Inspection,
    pub full: bool,
}

#[derive(Debug)]
enum Prepared {
    Snapshot(Unpublished<Snapshot>),
    Find(Unpublished<Found>),
}

#[derive(Debug)]
pub struct Pending {
    session: SessionId,
    generation: BrowserGeneration,
    tab: TabId,
    prepared: Prepared,
}

impl Pending {
    fn of(at: At<'_>, tab: TabId, prepared: Prepared) -> Self {
        Self {
            session: at.session,
            generation: at.generation,
            tab,
            prepared,
        }
    }

    pub fn snapshot_capture_bytes(
        &self,
        tabs: &betake_core::tabs::Tabs<EngineFailure>,
    ) -> Option<Vec<u8>> {
        if !tabs.is_public(self.session, self.tab) {
            return None;
        }
        match &self.prepared {
            Prepared::Snapshot(prepared) => Some(prepared.view().content.as_bytes().to_vec()),
            Prepared::Find(_) => None,
        }
    }
}

pub(crate) fn observed(error: ObservationError) -> RequestFailure {
    RequestFailure::Observation(ObservationRefusal::from(error))
}

fn adapter_observation(failure: EngineFailure) -> RequestFailure {
    match failure {
        EngineFailure::DeadlineExpired => failure.into(),
        EngineFailure::Observation(failure) => observed(ObservationError::from(
            betake_observation::ObservationFailure::ALL
                .into_iter()
                .find(|known| known.as_str() == failure.as_str())
                .unwrap_or(betake_observation::ObservationFailure::MalformedCapture),
        )),
        EngineFailure::NotRunning
        | EngineFailure::Lost
        | EngineFailure::Failed { .. }
        | EngineFailure::Driver { .. }
        | EngineFailure::Covered(_)
        | EngineFailure::ViewerShown
        | EngineFailure::Unexpected => observed(ObservationError::AdapterFailed),
    }
}

fn inspection_failure(failure: EngineFailure) -> RequestFailure {
    match failure {
        EngineFailure::Unexpected | EngineFailure::Observation(_) => {
            RequestFailure::InspectionFailed
        }
        EngineFailure::ViewerShown => observed(ObservationError::FileViewer),
        EngineFailure::NotRunning
        | EngineFailure::Lost
        | EngineFailure::Failed { .. }
        | EngineFailure::Driver { .. }
        | EngineFailure::Covered(_)
        | EngineFailure::DeadlineExpired => failure.into(),
    }
}

fn kept(failure: EngineFailure) -> Option<EngineFailure> {
    match failure {
        EngineFailure::DeadlineExpired => Some(failure),
        EngineFailure::NotRunning
        | EngineFailure::Lost
        | EngineFailure::Failed { .. }
        | EngineFailure::Driver { .. }
        | EngineFailure::Covered(_)
        | EngineFailure::Observation(_)
        | EngineFailure::ViewerShown
        | EngineFailure::Unexpected => None,
    }
}

pub(crate) fn integer(value: usize) -> Value {
    Value::Integer(Integer::from(u64::try_from(value).unwrap_or(u64::MAX)))
}

fn engine_lookup(kind: LookupKind) -> EngineLookup {
    match kind {
        LookupKind::Role => EngineLookup::Role,
        LookupKind::Label => EngineLookup::Label,
        LookupKind::Text => EngineLookup::Text,
    }
}

pub(crate) fn milliseconds(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn name_flag() -> &'static str {
    Operation::PageFindRole
        .command()
        .arguments
        .iter()
        .find(|argument| argument.name == ArgumentName::Name)
        .and_then(betake_registry::Argument::flag)
        .unwrap_or("--name")
}

fn no_matches_notice(named: bool, near_names: &[String], modal: Option<&Object>) -> String {
    let mut notes = Vec::new();
    if named {
        let mut name = format!("{} {NAME_MATCHES}", name_flag());
        if !near_names.is_empty() {
            let closest: Vec<String> = near_names
                .iter()
                .map(|name| json_quoted(name, Escape::Controls))
                .collect();
            name.push_str("; closest names: ");
            name.push_str(&closest.join(", "));
        }
        notes.push(name);
    }
    if let Some(modal) = modal {
        notes.push(modal_notice(modal).to_string_lossy());
    }
    if notes.is_empty() {
        return NO_MATCHES.to_owned();
    }
    format!("{NO_MATCHES}: {}", notes.join("; "))
}

pub(crate) fn invocation(operation: Operation, selected: &[ArgumentName]) -> String {
    let command = operation.command();
    let mut parts: Vec<&str> = vec!["betake"];
    parts.extend(command.path.iter().copied());
    for argument in command.arguments {
        if argument.need() == Need::Optional && !selected.contains(&argument.name) {
            continue;
        }
        match argument.shape {
            Shape::Positional { metavar, .. } | Shape::Repeated { metavar, .. } => {
                parts.push(metavar);
            }
            Shape::Named { flag, metavar, .. } => {
                parts.push(flag);
                parts.push(metavar);
            }
            Shape::Switch { flag, .. } => parts.push(flag),
        }
    }
    parts.join(" ")
}

pub fn bounded_output_recovery(operation: Operation, selected: &[ArgumentName]) -> Vec<Value> {
    let command = operation.command();
    let excluded: Vec<ArgumentName> = command
        .exclusive
        .iter()
        .filter(|group| group.contains(&ArgumentName::Full))
        .flat_map(|group| group.iter().copied())
        .filter(|name| *name != ArgumentName::Full)
        .collect();
    let full_selection: Vec<ArgumentName> = selected
        .iter()
        .copied()
        .filter(|name| !excluded.contains(name))
        .collect();
    let mut invocations = vec![format!("{} --full", invocation(operation, &full_selection))];
    let mut tags: Vec<betake_registry::RecoveryTag> = command
        .session()
        .map(|session| session.recovery_tags.to_vec())
        .unwrap_or_default();
    tags.sort_by_key(|tag| tag.name());
    for tag in tags {
        let arguments = tag.arguments();
        if arguments.is_empty() || arguments.iter().all(|name| selected.contains(name)) {
            continue;
        }
        let mut chosen = selected.to_vec();
        chosen.extend(
            arguments
                .iter()
                .copied()
                .filter(|name| !selected.contains(name)),
        );
        let shown = invocation(operation, &chosen);
        if !invocations.contains(&shown) {
            invocations.push(shown);
        }
    }
    invocations.into_iter().map(text).collect()
}

fn image_url(url: Option<String>) -> Option<String> {
    url.map(|url| safe_url(&url)).filter(|url| !url.is_empty())
}

fn candidate(told: &Object, row: &FoundRow) -> Result<String, RequestFailure> {
    let suffix =
        told_apart_suffix(told).map_err(|_| observed(ObservationError::MalformedMatches))?;
    Ok(format!(
        "{}{}",
        ListedControl {
            reference: Some(row.reference),
            role: row.role.clone(),
            name: row.name.clone(),
        },
        suffix.to_string_lossy().replace('\t', " ")
    ))
}

fn found_rows(found: &Found) -> Vec<Object> {
    found
        .rows
        .iter()
        .map(|row| {
            let mut object = Object::new();
            for (key, value) in row.columns() {
                object.insert(key, value.map_or(Value::Null, text));
            }
            object
        })
        .collect()
}

fn sensitive(input_type: Option<&str>, kind: ElementInspectionKind) -> bool {
    let lowered = input_type.map(str::to_lowercase);
    match lowered.as_deref() {
        Some(HIDDEN_INPUT) => true,
        Some(PASSWORD_INPUT) => kind == ElementInspectionKind::Value,
        Some(_) | None => false,
    }
}

fn input_type(inspection: &ElementInspection) -> Option<&str> {
    match inspection {
        ElementInspection::Text(found) => found.input_type.as_deref(),
        ElementInspection::Value(found) => found.input_type.as_deref(),
        ElementInspection::Attribute(found) => found.input_type.as_deref(),
        ElementInspection::AttributeMissing(found) => found.input_type.as_deref(),
    }
}

impl Broker {
    pub(crate) async fn capture(
        &self,
        at: At<'_>,
        tab: TabId,
        target: Option<&ElementTarget>,
    ) -> Result<(Document, ObservedPage), RequestFailure> {
        let document = self.with_refs(at.session, |refs| refs.document(tab));
        let target = match target {
            Some(target) => Some(
                engine_target(target)
                    .ok_or_else(|| observed(ObservationError::MalformedCapture))?,
            ),
            None => None,
        };
        let captured = call(
            at.link,
            ops::Capture {
                tab_id: engine_tab(tab),
                target,
            },
            at.deadline().as_ref(),
        )
        .await
        .map_err(adapter_observation)?;
        let page = ObservedPage::check(snapshot(captured)).map_err(observed)?;
        Ok((document, page))
    }

    pub(crate) async fn same(
        &self,
        at: At<'_>,
        tab: TabId,
        known: &[ElementTarget],
        found: &[ElementTarget],
    ) -> Result<Option<Vec<Option<i64>>>, RequestFailure> {
        let (Some(known), Some(found)) = (engine_targets(known), engine_targets(found)) else {
            return Ok(None);
        };
        match call(
            at.link,
            ops::SameElements {
                tab_id: engine_tab(tab),
                known,
                found,
            },
            at.deadline().as_ref(),
        )
        .await
        {
            Ok(same) => Ok(Some(same)),
            Err(failure) => match kept(failure) {
                Some(failure) => Err(failure.into()),
                None => Ok(None),
            },
        }
    }

    pub(crate) async fn held(
        &self,
        at: At<'_>,
        document: Document,
        listed: &[ElementTarget],
    ) -> Result<TabHeldRefs, RequestFailure> {
        let query = self.with_refs(at.session, |refs| refs.held_query(&document, listed));
        let Some(query) = query else {
            return Ok(TabHeldRefs::none(document));
        };
        let same = self.same(at, document.tab(), query.known(), listed).await?;
        Ok(match same {
            Some(same) => query.answer(&same),
            None => TabHeldRefs::none(document),
        })
    }

    pub(crate) async fn survey(
        &self,
        at: At<'_>,
        tab: TabId,
        target: Option<&ElementTarget>,
    ) -> Result<TabSurvey, RequestFailure> {
        let (document, page) = self.capture(at, tab, target).await?;
        let scope = if target.is_some() {
            Scope::Element
        } else {
            Scope::Page
        };
        Ok(document.survey(&page, scope))
    }

    pub(crate) async fn prepare_snapshot(
        &self,
        at: At<'_>,
        tab: TabId,
        target: Option<&ElementTarget>,
        request: SnapshotRequest,
    ) -> Result<Unpublished<Snapshot>, RequestFailure> {
        let (document, page) = self.capture(at, tab, target).await?;
        let listed = page.listed();
        let held = self.held(at, document, &listed).await?;
        self.with_refs(at.session, |refs| {
            refs.snapshot(&document, &page, &held, request)
        })
        .map_err(observed)
    }

    pub(crate) async fn current_ref_of(
        &self,
        at: At<'_>,
        search: &ElementSearch,
    ) -> Result<Option<Ref>, RequestFailure> {
        let tab = search.tab();
        let wanted = std::slice::from_ref(search.target());
        if let Some(query) = self.with_refs(at.session, |refs| refs.search_held(search)) {
            let Some(same) = self.same(at, tab, query.known(), wanted).await? else {
                return Ok(None);
            };
            match WorkspaceRefs::held_answer(query, &same) {
                HeldAnswer::Held(reference) => return Ok(Some(reference)),
                HeldAnswer::Unusable => return Ok(None),
                HeldAnswer::NotHeld => {}
            }
        }
        let (document, page) = match self.capture(at, tab, None).await {
            Ok(captured) => captured,
            Err(RequestFailure::Engine(EngineFailure::DeadlineExpired)) => {
                return Err(EngineFailure::DeadlineExpired.into());
            }
            Err(_) => return Ok(None),
        };
        let survey = document.survey(&page, Scope::Page);
        let present = survey.present();
        if present.is_empty() {
            return Ok(None);
        }
        let Some(same) = self.same(at, tab, &present, wanted).await? else {
            return Ok(None);
        };
        Ok(self.with_refs(at.session, |refs| refs.adopt(search, &survey, &same)))
    }

    pub(crate) async fn run_scoped_ref<T, Drive, Driven>(
        &self,
        at: At<'_>,
        tab: TabId,
        reference: &JsonString,
        drive: Drive,
    ) -> Result<T, RequestFailure>
    where
        Drive: FnOnce(ElementTarget) -> Driven,
        Driven: Future<Output = Result<T, RequestFailure>>,
    {
        let parsed = reference
            .to_utf8()
            .and_then(|reference| Ref::parse(&reference).ok());
        let Some(reference) = parsed else {
            return Err(RefRefusal::Unknown.into());
        };
        let resolved = self.with_refs(at.session, |refs| refs.resolve(tab, reference));
        let scoped = match resolved {
            Ok(scoped) => scoped,
            Err(Unresolved::Refused(refusal)) => return Err(refusal.into()),
            Err(Unresolved::Superseded(superseded)) => {
                let now = self.current_ref_of(at, &superseded.search()).await?;
                return Err(superseded.refusal(now).into());
            }
        };
        let driven = drive(scoped.target().clone()).await;
        if let Err(failure) = &driven
            && failure.code() == ErrorCode::StaleRef
        {
            self.with_refs(at.session, |refs| refs.expire(tab, reference));
        }
        driven
    }

    async fn inspect(
        &self,
        at: At<'_>,
        tab: TabId,
        reference: &JsonString,
        kind: ElementInspectionKind,
        attribute_name: Option<String>,
    ) -> Result<ElementInspection, RequestFailure> {
        let (target, inspection) = self
            .run_scoped_ref(at, tab, reference, |target| async move {
                let target = engine_target(&target).ok_or(RequestFailure::InspectionFailed)?;
                let inspection = call(
                    at.link,
                    ops::InspectElement {
                        tab_id: engine_tab(tab),
                        target: target.clone(),
                        kind,
                        attribute_name,
                    },
                    at.deadline().as_ref(),
                )
                .await
                .map_err(inspection_failure)?;
                Ok((target, inspection))
            })
            .await?;
        let masked = self.secrets.borrow().is_masked_target(tab, target.as_str());
        let inspection = self
            .secrets
            .borrow()
            .redact_inspection(tab, &target, inspection);
        if !masked && sensitive(input_type(&inspection), kind) {
            return Err(PageError::SensitiveInspection.into());
        }
        Ok(inspection)
    }

    fn snapshot_result(
        &self,
        trace: &mut Trace<Running>,
        snapshot: &Snapshot,
        selected: &[ArgumentName],
        notice: &Object,
    ) -> Object {
        let mut result = Object::new();
        result.insert("content", text(snapshot.content.as_str()));
        if snapshot.truncated() {
            result.insert("truncated", Value::Bool(true));
            result.insert("returned_bytes", integer(snapshot.returned_bytes));
            result.insert("total_bytes", integer(snapshot.total_bytes));
        }
        for (key, value) in notice.iter() {
            result.insert(key.clone(), value.clone());
        }
        if snapshot.truncated() {
            trace.warn(
                &mut self.recorder.borrow_mut(),
                WarningKind::OutputTruncated,
                self.clock.wall(),
            );
            result.insert(
                "recovery",
                Value::Array(bounded_output_recovery(Operation::PageSnapshot, selected)),
            );
        }
        result
    }

    fn output_bounded(
        &self,
        trace: &mut Trace<Running>,
        failure: RequestFailure,
    ) -> RequestFailure {
        if matches!(
            failure,
            RequestFailure::Observation(ObservationRefusal::FullOutputTooLarge)
        ) {
            let mut recorder = self.recorder.borrow_mut();
            trace.output_limit_exceeded(&mut recorder, self.clock.wall());
            trace.warn(&mut recorder, WarningKind::OutputBound, self.clock.wall());
        }
        failure
    }

    pub async fn page_snapshot(
        self: &std::rc::Rc<Self>,
        at: At<'_>,
        ask: SnapshotAsk<'_>,
        trace: &mut Trace<Running>,
        pending: &mut Option<Pending>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                ask.tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let spot = Spot {
            session: at.session,
            tab: shown.id,
            link: at.link,
        };
        let modals = self.check_modals(spot, Dismissal::Dismiss, None).await?;
        let request = |scope| SnapshotRequest {
            mode: if ask.interactive {
                Mode::Interactive
            } else {
                Mode::All
            },
            scope,
            extent: if ask.full {
                Extent::Full
            } else {
                Extent::Bounded(
                    NonZeroUsize::new(DEFAULT_CONTENT_BYTES).unwrap_or(NonZeroUsize::MIN),
                )
            },
        };
        let mut prepared = match ask.scope {
            None => {
                self.prepare_snapshot(at, shown.id, None, request(Scope::Page))
                    .await
            }
            Some(reference) => {
                self.run_scoped_ref(at, shown.id, reference, |target| async move {
                    self.prepare_snapshot(at, shown.id, Some(&target), request(Scope::Element))
                        .await
                })
                .await
            }
        }
        .map_err(|failure| self.output_bounded(trace, failure))?;
        let mut selected = Vec::new();
        if ask.interactive {
            selected.push(ArgumentName::Interactive);
        }
        if ask.scope.is_some() {
            selected.push(ArgumentName::Ref);
        }
        let notice = self
            .prepared_modal_notice(spot, &mut prepared, &modals)
            .await?;
        let result = self.snapshot_result(trace, prepared.view(), &selected, &notice);
        *pending = Some(Pending::of(at, shown.id, Prepared::Snapshot(prepared)));
        Ok(result)
    }

    async fn resolve_urls(
        &self,
        at: At<'_>,
        tab: TabId,
        targets: Vec<&ElementTarget>,
    ) -> Result<Vec<Option<String>>, RequestFailure> {
        let mut urls = Vec::with_capacity(targets.len());
        for target in targets {
            let target = engine_target(target)
                .ok_or_else(|| observed(ObservationError::MalformedMatches))?;
            let url = call(
                at.link,
                ops::ResolveUrl {
                    tab_id: engine_tab(tab),
                    target,
                },
                at.deadline().as_ref(),
            )
            .await
            .map_err(adapter_observation)?;
            urls.push(url);
        }
        Ok(urls)
    }

    async fn matched(
        &self,
        at: At<'_>,
        tab: TabId,
        request: &FindRequest,
    ) -> Result<UnpublishedFind, RequestFailure> {
        let document = self.with_refs(at.session, |refs| refs.document(tab));
        let found = call(
            at.link,
            ops::Find {
                tab_id: engine_tab(tab),
                kind: engine_lookup(request.kind),
                query: request.query.clone(),
                name: request.name.clone(),
                limit: request
                    .adapter_limit()
                    .map(|limit| i64::try_from(limit).unwrap_or(i64::MAX)),
            },
            at.deadline().as_ref(),
        )
        .await
        .map_err(adapter_observation)?;
        let found = {
            let secrets = self.secrets.borrow();
            found
                .into_iter()
                .map(|mut found| {
                    secrets.mask_match(tab, &mut found);
                    element_match(found)
                })
                .collect()
        };
        let matches = CheckedMatches::check(found).map_err(observed)?;
        let listed = matches.listed();
        let held = self.held(at, document, &listed).await?;
        self.with_refs(at.session, |refs| {
            refs.find(&document, &matches, &held, request)
        })
        .map_err(observed)
    }

    async fn no_matches(
        &self,
        spot: Spot<'_>,
        named: bool,
        found: &Found,
        modals: &ModalCheck,
    ) -> Result<RequestFailure, RequestFailure> {
        let modal = match &modals.open {
            Some(open) => Some(describe_modal(
                open,
                self.modal_close_ref(spot, open).await?,
            )),
            None => None,
        };
        Ok(RequestFailure::NoMatches(no_matches_notice(
            named,
            &found.near_names,
            modal.as_ref(),
        )))
    }

    pub(crate) async fn named_element(
        &self,
        at: At<'_>,
        spot: Spot<'_>,
        element: &NamedElement,
        modals: &ModalCheck,
    ) -> Result<FoundRow, RequestFailure> {
        let request = FindRequest {
            kind: LookupKind::Role,
            query: element.role.clone(),
            name: Some(element.name.clone()),
            extent: FindExtent::Limit(NAMED_CANDIDATES),
            with_url: false,
        };
        let prepared = self
            .matched(at, spot.tab, &request)
            .await?
            .finish(Vec::new())
            .map_err(observed)?;
        let found = prepared.view();
        if found.rows.is_empty() {
            return Err(self.no_matches(spot, true, found, modals).await?);
        }
        let has_more = found.has_more;
        let only = match found.rows.as_slice() {
            [only] if !has_more => Some(only.clone()),
            _ => None,
        };
        let candidates = match only {
            Some(_) => Vec::new(),
            None => self
                .tell_apart(at, spot.tab, &prepared)
                .await?
                .iter()
                .zip(&found.rows)
                .map(|(told, row)| candidate(told, row))
                .collect::<Result<Vec<_>, _>>()?,
        };
        self.with_refs(at.session, |refs| refs.add(prepared).map(drop))
            .map_err(observed)?;
        only.ok_or_else(|| {
            InputRefusal::SeveralMatch {
                role: element.role.clone(),
                name: element.name.clone(),
                candidates,
                has_more,
            }
            .into()
        })
    }

    pub async fn page_find(
        self: &std::rc::Rc<Self>,
        at: At<'_>,
        ask: FindAsk<'_>,
        trace: &mut Trace<Running>,
        pending: &mut Option<Pending>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                ask.tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let spot = Spot {
            session: at.session,
            tab: shown.id,
            link: at.link,
        };
        let modals = self.check_modals(spot, Dismissal::Dismiss, None).await?;
        let lookup = ask.lookup;
        let request = FindRequest {
            kind: lookup.kind,
            query: lookup.query.clone(),
            name: lookup.name.clone(),
            extent: ask.extent,
            with_url: ask.with_url,
        };
        let unfinished = self.matched(at, shown.id, &request).await?;
        let urls = self
            .resolve_urls(at, shown.id, unfinished.url_targets())
            .await?;
        let urls = if AriaRole::parse(&lookup.query) == Some(AriaRole::Img) {
            urls.into_iter().map(image_url).collect()
        } else {
            urls
        };
        let mut prepared = unfinished
            .finish(urls)
            .map_err(observed)
            .map_err(|failure| self.output_bounded(trace, failure))?;
        let rows = self.tell_apart(at, shown.id, &prepared).await?;
        if rows.is_empty() {
            return Err(self
                .no_matches(spot, lookup.name.is_some(), prepared.view(), &modals)
                .await?);
        }
        let mut result = Object::new();
        result.insert(
            "matches",
            Value::Array(rows.into_iter().map(Value::Object).collect()),
        );
        if prepared.view().has_more {
            result.insert("has_more", Value::Bool(true));
        }
        let notice = self
            .prepared_modal_notice(spot, &mut prepared, &modals)
            .await?;
        for (key, value) in notice.iter() {
            result.insert(key.clone(), value.clone());
        }
        *pending = Some(Pending::of(at, shown.id, Prepared::Find(prepared)));
        Ok(result)
    }

    async fn row_texts(
        &self,
        at: At<'_>,
        tab: TabId,
        chosen: &[ElementTarget],
    ) -> Result<Option<Vec<Option<String>>>, RequestFailure> {
        let Some(chosen) = engine_targets(chosen) else {
            return Ok(None);
        };
        match call(
            at.link,
            ops::RowTexts {
                tab_id: engine_tab(tab),
                targets: chosen,
            },
            at.deadline().as_ref(),
        )
        .await
        {
            Ok(texts) => Ok(Some(texts)),
            Err(failure) => kept(failure).map_or(Ok(None), |failure| Err(failure.into())),
        }
    }

    async fn placements(
        &self,
        at: At<'_>,
        tab: TabId,
        chosen: &[ElementTarget],
    ) -> Result<Option<betake_core::inputs::Geometry>, RequestFailure> {
        let Some(chosen) = engine_targets(chosen) else {
            return Ok(None);
        };
        match call(
            at.link,
            ops::Geometry {
                tab_id: engine_tab(tab),
                targets: chosen,
                shown: false,
            },
            at.deadline().as_ref(),
        )
        .await
        {
            Ok(found) => Ok(Some(geometry(&found))),
            Err(failure) => kept(failure).map_or(Ok(None), |failure| Err(failure.into())),
        }
    }

    async fn tell_apart(
        &self,
        at: At<'_>,
        tab: TabId,
        prepared: &Unpublished<Found>,
    ) -> Result<Vec<Object>, RequestFailure> {
        let malformed = || observed(ObservationError::MalformedMatches);
        let rows = found_rows(prepared.view());
        let refs = prepared.refs();
        let target_of = |key: &str| {
            refs.iter()
                .find(|(reference, _)| reference.to_string() == key)
                .map(|(_, target)| target.clone())
        };
        let indexes = repeated(&rows, |key| target_of(key).is_some()).map_err(|_| malformed())?;
        if indexes.is_empty() {
            return Ok(rows);
        }
        let chosen = |indexes: &[usize]| -> Result<Vec<ElementTarget>, RequestFailure> {
            Ok(targets(&rows, indexes)
                .map_err(|_| malformed())?
                .iter()
                .filter_map(|key| target_of(key))
                .collect())
        };
        let texts = self.row_texts(at, tab, &chosen(&indexes)?).await?;
        let placed = within(&rows, &indexes, texts.as_deref());
        let left = unplaced(&indexes, &placed);
        let shown = if left.is_empty() {
            None
        } else {
            self.placements(at, tab, &chosen(&left)?).await?
        };
        let (scale, origin) = self.page_look_place((at.session, tab));
        let placed_boxes = boxes(&left, shown.as_ref(), scale, origin).map_err(|_| malformed())?;
        Ok(told_rows(&rows, &placed, &placed_boxes))
    }

    pub async fn page_inspect(
        self: &std::rc::Rc<Self>,
        at: At<'_>,
        ask: InspectAsk<'_>,
        trace: &mut Trace<Running>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                ask.tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let (kind, attribute_name) = match ask.inspection {
            Inspection::Text => (ElementInspectionKind::Text, None),
            Inspection::Value => (ElementInspectionKind::Value, None),
            Inspection::Attribute { name } => {
                (ElementInspectionKind::Attribute, Some(name.clone()))
            }
        };
        let inspected = self
            .inspect(at, shown.id, ask.reference, kind, attribute_name)
            .await?;
        let mut result = Object::new();
        match (ask.inspection, inspected) {
            (Inspection::Text, ElementInspection::Text(found)) => {
                let rendered = rendered(found.rendered_text).ok_or(PageError::InvalidInspection)?;
                let content = normalize_rendered_text(&render_page_text(&rendered, |_, _, _| None));
                return self.bounded_content(
                    trace,
                    Operation::PageGetText,
                    &[],
                    &content,
                    Object::new(),
                    ask.full,
                );
            }
            (Inspection::Attribute { .. }, ElementInspection::AttributeMissing(_)) => {
                return Err(RequestFailure::AttributeMissing);
            }
            (Inspection::Value, ElementInspection::Value(found)) => {
                result.insert("value", text(found.value));
            }
            (Inspection::Attribute { .. }, ElementInspection::Attribute(found)) => {
                result.insert("value", text(found.value));
            }
            (Inspection::Text | Inspection::Value | Inspection::Attribute { .. }, _) => {
                return Err(PageError::InvalidInspection.into());
            }
        }
        Ok(result)
    }

    pub(crate) fn bounded_content(
        &self,
        trace: &mut Trace<Running>,
        operation: Operation,
        selected: &[ArgumentName],
        content: &str,
        extra: Object,
        full: bool,
    ) -> Result<Object, RequestFailure> {
        let bounded = bound_text(
            content,
            if full {
                HARD_OUTPUT_BYTES
            } else {
                DEFAULT_CONTENT_BYTES
            },
            Lines::Preferred,
        );
        if full && bounded.truncated() {
            let mut recorder = self.recorder.borrow_mut();
            trace.output_limit_exceeded(&mut recorder, self.clock.wall());
            trace.warn(&mut recorder, WarningKind::OutputBound, self.clock.wall());
            return Err(RequestFailure::OutputCeiling);
        }
        let mut result = Object::new();
        result.insert("content", text(bounded.content));
        for (key, value) in extra.iter() {
            result.insert(key.clone(), value.clone());
        }
        if bounded.truncated() {
            result.insert("truncated", Value::Bool(true));
            result.insert("returned_bytes", integer(bounded.returned_bytes));
            result.insert("total_bytes", integer(bounded.total_bytes));
            trace.warn(
                &mut self.recorder.borrow_mut(),
                WarningKind::OutputTruncated,
                self.clock.wall(),
            );
            result.insert(
                "recovery",
                Value::Array(bounded_output_recovery(operation, selected)),
            );
        }
        Ok(result)
    }

    pub async fn page_wait(
        self: &std::rc::Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        wait: Wait<'_>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(
                at.session,
                tab,
                TabLoad::Restored,
                at.link,
                at.deadline().as_ref(),
            )
            .await?;
        let spot = Spot {
            session: at.session,
            tab: shown.id,
            link: at.link,
        };
        self.check_modals(spot, Dismissal::Keep, None).await?;
        let tab_id = engine_tab(shown.id);
        match wait {
            Wait::Idle => return self.wait_idle(at, &tab_id).await,
            Wait::Url { glob, timeout_ms } => {
                call(
                    at.link,
                    ops::WaitForUrl {
                        tab_id,
                        url_glob: glob.to_owned(),
                        timeout_ms: milliseconds(timeout_ms),
                    },
                    at.deadline().as_ref(),
                )
                .await?;
            }
            Wait::Text { text, timeout_ms } => {
                call(
                    at.link,
                    ops::WaitForText {
                        tab_id,
                        text: text.to_owned(),
                        timeout_ms: milliseconds(timeout_ms),
                    },
                    at.deadline().as_ref(),
                )
                .await?;
            }
            Wait::Ref {
                reference,
                state,
                timeout_ms,
            } => {
                let state = match state {
                    WaitState::Visible => ElementWaitState::Visible,
                    WaitState::Hidden => ElementWaitState::Hidden,
                };
                self.run_scoped_ref(at, shown.id, reference, |target| async move {
                    let target = engine_target(&target).ok_or(EngineFailure::Unexpected)?;
                    call(
                        at.link,
                        ops::WaitForElement {
                            tab_id,
                            target,
                            state,
                            timeout_ms: milliseconds(timeout_ms),
                        },
                        at.deadline().as_ref(),
                    )
                    .await
                    .map_err(RequestFailure::from)
                })
                .await?;
            }
        }
        Ok(Object::new())
    }

    pub fn publish(&self, pending: Pending) -> Result<(), RequestFailure> {
        let Pending {
            session,
            generation,
            tab: _,
            prepared,
        } = pending;
        if self.lifecycle.borrow().generation() != generation {
            return Err(Refusal::Gate(GateError::ChangedDuringRequest).into());
        }
        match prepared {
            Prepared::Snapshot(prepared) => self
                .with_refs(session, |refs| refs.publish(prepared).map(drop))
                .map_err(observed),
            Prepared::Find(prepared) => self
                .with_refs(session, |refs| refs.publish(prepared).map(drop))
                .map_err(observed),
        }
    }
}

#[cfg(test)]
mod tests;
