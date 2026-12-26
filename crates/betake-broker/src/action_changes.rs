use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;

use betake_adapter_protocol::{ops, types};
use betake_core::action_changes::{Identity, changed_identities, diff_elements};
use betake_core::modal::{Modal, describe_modal, is_dialog_role};
use betake_core::refs::{Document, TabHeldRefs, TabSurvey};
use betake_core::{SessionId, Span, TabId};
use betake_observation::{DescribedElement, ElementTarget, Ref};
use betake_protocol::{FiniteF64, Integer, Object, Value};

use crate::broker::Broker;
use crate::convert::{engine_tab, engine_target, engine_targets};
use crate::credentials::Secrets;
use crate::engine::EngineFailure;
use crate::failure::RequestFailure;
use crate::json::{integer, rounded, text};
use crate::modals::Spot;
use crate::race::{First, first};

const MIN_BUDGET_MS: u64 = 100;
const ELLIPSIS: char = '…';
const GEOMETRY_TOLERANCE_PX: f64 = 2.0;
const VALUE_ROLES: [&str; 1] = ["slider"];
const FOLLOWING_TIMES: (f64, f64) = (0.5, 2.0);
const OUT_OF_STEP_IMAGE_PX: f64 = 1.5;
const OUT_OF_STEP_PAGE_PX: f64 = 1.0;
const RUN_WITHIN_SLACK_MS: u64 = 500;

pub const MAX_ELEMENTS: usize = 20;
pub const MAX_TEXT_CHARS: usize = 120;
const MAX_DIALOGS: usize = 3;
const MAX_NEW_TABS: usize = 3;
const MAX_TRACKED_REFS: usize = 200;
const MAX_GEOMETRY_ROWS: usize = 10;
const QUIET_MS: u64 = 150;
const SETTLE_MS: u64 = 2_000;
const OBSERVE_MS: u64 = 3_000;
const NEAR_PX: f64 = 48.0;
const ANIMATION_MS: u64 = 1_000;

pub use betake_core::inputs::Point as PagePoint;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub view: PagePoint,
    pub within: PagePoint,
    pub shown: bool,
}

pub fn page_point(point: &types::Point) -> PagePoint {
    PagePoint {
        x: point.x.get(),
        y: point.y.get(),
    }
}

fn place(placement: &types::Placement) -> Place {
    Place {
        x: placement.r#box.x.get(),
        y: placement.r#box.y.get(),
        width: placement.r#box.width.get(),
        height: placement.r#box.height.get(),
        view: page_point(&placement.view),
        within: page_point(&placement.scrolled_within),
        shown: placement.shown,
    }
}

#[derive(Debug, Clone)]
struct Tracked {
    reference: Ref,
    target: ElementTarget,
    placement: Place,
}

#[derive(Debug, Clone)]
struct Sighting {
    element: DescribedElement,
    placement: Place,
    near: bool,
}

#[derive(Debug, Clone)]
pub struct Baseline {
    pub session: SessionId,
    pub tab: TabId,
    document: Document,
    tab_ids: Vec<TabId>,
    survey: Option<TabSurvey>,
    scroll: Option<PagePoint>,
    tracked: Vec<Tracked>,
    pub modal: Option<Modal>,
    gesture: bool,
    pub scale: f64,
    drag: bool,
    subject: Option<Ref>,
    pub start: Option<PagePoint>,
    pub travel: Option<PagePoint>,
    viewport: Option<PagePoint>,
    hover: bool,
    surroundings: Option<Vec<Sighting>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Begun {
    pub gesture: bool,
    pub drag: bool,
    pub hover: bool,
}

#[derive(Debug, Clone, Copy)]
struct Appeared {
    index: usize,
    among: usize,
    restored: bool,
}

#[derive(Debug, Clone, Copy)]
struct Disappeared {
    index: usize,
    among: usize,
}

struct Arrival {
    index: usize,
    by: [i64; 2],
}

struct Surroundings {
    revealed: Vec<usize>,
    created: BTreeSet<usize>,
    arrived: Vec<Arrival>,
}

struct GeometryChanges {
    changes: Object,
    still: bool,
}

pub fn clip_text(secrets: &Secrets, value: &str, limit: usize) -> String {
    let scrubbed = secrets.scrub_text(value);
    let value = scrubbed.as_deref().unwrap_or(value);
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut clipped: String = value.chars().take(limit.saturating_sub(1)).collect();
    clipped.push(ELLIPSIS);
    clipped
}

pub fn python_round(value: f64) -> i64 {
    value.round_ties_even() as i64
}

pub fn float(value: f64) -> Value {
    FiniteF64::new(value).map_or(Value::Null, Value::Float)
}

fn pair(values: [i64; 2]) -> Value {
    Value::Array(values.into_iter().map(integer).collect())
}

fn moved(before: PagePoint, after: PagePoint) -> bool {
    (after.x - before.x).abs() >= GEOMETRY_TOLERANCE_PX
        || (after.y - before.y).abs() >= GEOMETRY_TOLERANCE_PX
}

fn shift(before: PagePoint, after: PagePoint, scale: f64) -> [i64; 2] {
    [
        python_round((after.x - before.x) / scale),
        python_round((after.y - before.y) / scale),
    ]
}

fn out_of_step(shift: PagePoint, travel: PagePoint, scale: f64) -> Option<Object> {
    let reach = travel.x.powi(2) + travel.y.powi(2);
    if reach < 1.0 {
        return None;
    }
    let times = (shift.x * travel.x + shift.y * travel.y) / reach;
    let drift = (shift.x - times * travel.x).hypot(shift.y - times * travel.y);
    let gap = (shift.x - travel.x).hypot(shift.y - travel.y);
    if !(FOLLOWING_TIMES.0..=FOLLOWING_TIMES.1).contains(&times)
        || drift > GEOMETRY_TOLERANCE_PX
        || gap < OUT_OF_STEP_PAGE_PX
        || gap / scale < OUT_OF_STEP_IMAGE_PX
        || rounded(times, 2) == 1.0
    {
        return None;
    }
    let correction = [travel.x, travel.y].map(|step| python_round((step / times - step) / scale));
    if correction == [0, 0] {
        return None;
    }
    let mut lagged = Object::new();
    lagged.insert(
        "pointer",
        pair([
            python_round(travel.x / scale),
            python_round(travel.y / scale),
        ]),
    );
    lagged.insert("times", float(rounded(times, 2)));
    lagged.insert("correct_by", pair(correction));
    Some(lagged)
}

fn image_size(placement: &Place, scale: f64) -> [i64; 2] {
    [
        python_round(placement.width / scale),
        python_round(placement.height / scale),
    ]
}

fn shown_move(before: PagePoint, after: PagePoint, scale: f64) -> bool {
    shift(before, after, scale) != [0, 0]
}

fn origin(placement: &Place) -> PagePoint {
    PagePoint {
        x: placement.x,
        y: placement.y,
    }
}

fn size(placement: &Place) -> PagePoint {
    PagePoint {
        x: placement.width,
        y: placement.height,
    }
}

fn holds(placement: &Place, point: PagePoint) -> bool {
    placement.view.x <= point.x
        && point.x <= placement.view.x + placement.width
        && placement.view.y <= point.y
        && point.y <= placement.view.y + placement.height
}

fn in_view(placement: &Place, viewport: PagePoint) -> bool {
    let tolerance = GEOMETRY_TOLERANCE_PX;
    placement.view.x >= -tolerance
        && placement.view.y >= -tolerance
        && placement.view.x + placement.width <= viewport.x + tolerance
        && placement.view.y + placement.height <= viewport.y + tolerance
}

fn near(placement: &Place, around: &Place, margin: f64) -> bool {
    placement.view.x + placement.width >= around.view.x - margin
        && placement.view.x <= around.view.x + around.width + margin
        && placement.view.y + placement.height >= around.view.y - margin
        && placement.view.y <= around.view.y + around.height + margin
}

fn in_place(before: &Place, after: &Place) -> bool {
    !moved(origin(before), origin(after)) && !moved(size(before), size(after))
}

fn named_or_addressable(element: &DescribedElement) -> bool {
    element.descriptor.name.is_some() || element.target.is_some()
}

fn frame_of(element: &DescribedElement) -> Option<i64> {
    element
        .descriptor
        .path
        .as_ref()?
        .iter()
        .filter(|step| step.role.as_str() == "iframe")
        .map(|step| step.name.as_str())
        .filter(|name| !name.is_empty() && name.chars().all(|digit| digit.is_ascii_digit()))
        .filter_map(|name| name.parse::<i64>().ok())
        .next_back()
}

fn name_value(secrets: &Secrets, element: &DescribedElement) -> Value {
    element
        .descriptor
        .name
        .as_deref()
        .map_or(Value::Null, |name| {
            text(clip_text(secrets, name, MAX_TEXT_CHARS))
        })
}

fn row(
    secrets: &Secrets,
    element: &DescribedElement,
    among: usize,
    reference: Option<Ref>,
) -> Object {
    let mut row = Object::new();
    if let Some(reference) = reference {
        row.insert("ref", text(reference.to_string()));
    }
    row.insert("role", text(element.descriptor.role.as_str()));
    row.insert("name", name_value(secrets, element));
    if among > 1 {
        row.insert("among", integer(i64::try_from(among).unwrap_or(i64::MAX)));
    }
    row
}

fn rows(rows: Vec<Object>) -> Value {
    Value::Array(rows.into_iter().map(Value::Object).collect())
}

fn count(value: usize) -> Value {
    Value::Integer(Integer::from(u64::try_from(value).unwrap_or(u64::MAX)))
}

pub fn without(object: &Object, keys: &[&str]) -> Object {
    let mut kept = Object::new();
    for (key, value) in object.iter() {
        if !keys.iter().any(|name| key.to_string() == *name) {
            kept.insert(key.clone(), value.clone());
        }
    }
    kept
}

fn started_on(baseline: &Baseline) -> Option<&Tracked> {
    if let Some(subject) = baseline.subject {
        return baseline
            .tracked
            .iter()
            .find(|tracked| tracked.reference == subject);
    }
    let start = baseline.start?;
    let mut best: Option<&Tracked> = None;
    for tracked in &baseline.tracked {
        if !holds(&tracked.placement, start) {
            continue;
        }
        let area = tracked.placement.width * tracked.placement.height;
        if best.is_none_or(|kept| area < kept.placement.width * kept.placement.height) {
            best = Some(tracked);
        }
    }
    best
}

fn dialog_value(secrets: &Secrets, dialog: &types::Dialog, with_default: bool) -> Object {
    let mut shown = Object::new();
    shown.insert("kind", text(dialog.kind.as_str()));
    shown.insert(
        "message",
        text(clip_text(secrets, &dialog.message, MAX_TEXT_CHARS)),
    );
    if with_default && dialog.kind == types::DialogKind::Prompt {
        shown.insert(
            "default",
            text(clip_text(secrets, &dialog.default_value, MAX_TEXT_CHARS)),
        );
    }
    shown
}

fn dialog_identity(modal: &Modal) -> Object {
    let mut shown = Object::new();
    shown.insert("role", text(modal.dialog.descriptor.role.as_str()));
    shown.insert("name", modal.name.as_deref().map_or(Value::Null, text));
    shown
}

impl Broker {
    pub(crate) async fn bounded<T>(
        &self,
        session: SessionId,
        share: u64,
        work: impl Future<Output = Result<T, RequestFailure>>,
    ) -> Result<T, RequestFailure> {
        let budget = OBSERVE_MS.min(self.engine_timeout_ms(session) / share);
        if budget < MIN_BUDGET_MS {
            return Err(EngineFailure::Unexpected.into());
        }
        let until = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget));
        match first(work, self.clock.sleep_until(until)).await {
            First::Left(done) => done,
            First::Right(()) => Err(EngineFailure::Unexpected.into()),
        }
    }

    async fn run_within<T>(
        &self,
        budget_ms: u64,
        work: impl Future<Output = Result<T, EngineFailure>>,
    ) -> Result<T, RequestFailure> {
        let until = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget_ms + RUN_WITHIN_SLACK_MS));
        match first(work, self.clock.sleep_until(until)).await {
            First::Left(done) => Ok(done?),
            First::Right(()) => Err(EngineFailure::Unexpected.into()),
        }
    }

    async fn geometry_of(
        &self,
        spot: Spot<'_>,
        targets: &[ElementTarget],
        shown: bool,
    ) -> Result<types::Geometry, RequestFailure> {
        let targets = engine_targets(targets).ok_or(EngineFailure::Unexpected)?;
        self.bounded(spot.session, 8, async {
            Ok(self
                .spot_call(
                    spot,
                    ops::Geometry {
                        tab_id: engine_tab(spot.tab),
                        targets,
                        shown,
                    },
                )
                .await?)
        })
        .await
    }

    async fn bounded_same(
        &self,
        spot: Spot<'_>,
        known: &[ElementTarget],
        found: &[ElementTarget],
    ) -> Result<Vec<Option<i64>>, RequestFailure> {
        self.bounded(spot.session, 8, self.spot_same(spot, known, found))
            .await
    }

    fn workspace_tabs(&self, session: SessionId) -> Vec<TabId> {
        self.tabs.borrow().workspace_tab_ids(session).to_vec()
    }

    fn document_of(&self, session: SessionId, tab: TabId) -> Document {
        self.with_refs(session, |refs| refs.document(tab))
    }

    pub async fn begin_changes(
        &self,
        spot: Spot<'_>,
        modal: Option<Modal>,
        begun: Begun,
    ) -> Baseline {
        let engine = engine_tab(spot.tab);
        spot.link.with_mirrors(|mirrors| {
            mirrors.take_dialogs(&engine);
            mirrors.take_unanswered_file_chooser(&engine);
            mirrors.take_external_app_requests(&engine);
            mirrors.take_print_request(&engine);
        });
        let tab_ids = self.workspace_tabs(spot.session);
        let survey = self
            .bounded(spot.session, 4, self.spot_survey(spot, None))
            .await
            .ok();
        let current: Vec<(Ref, ElementTarget)> = self.with_refs(spot.session, |refs| {
            refs.current(spot.tab)
                .take(MAX_TRACKED_REFS)
                .map(|(reference, target)| (reference, target.clone()))
                .collect()
        });
        let targets: Vec<ElementTarget> =
            current.iter().map(|(_, target)| target.clone()).collect();
        let (mut scroll, mut viewport, mut tracked) = (None, None, Vec::new());
        if let Ok(geometry) = self.geometry_of(spot, &targets, false).await
            && geometry.placements.len() == current.len()
        {
            scroll = Some(page_point(&geometry.scroll));
            viewport = geometry.viewport.as_ref().map(page_point);
            tracked = current
                .into_iter()
                .zip(&geometry.placements)
                .filter_map(|((reference, target), placement)| {
                    placement.as_ref().map(|placement| Tracked {
                        reference,
                        target,
                        placement: place(placement),
                    })
                })
                .collect();
        }
        Baseline {
            session: spot.session,
            tab: spot.tab,
            document: self.document_of(spot.session, spot.tab),
            tab_ids,
            survey,
            scroll,
            tracked,
            modal,
            gesture: begun.gesture,
            scale: 1.0,
            drag: begun.drag,
            subject: None,
            start: None,
            travel: None,
            viewport,
            hover: begun.hover,
            surroundings: None,
        }
    }

    pub async fn measure_changes(
        &self,
        spot: Spot<'_>,
        mut baseline: Baseline,
        reference: Ref,
        target: &ElementTarget,
    ) -> Baseline {
        let others: Vec<Tracked> = baseline
            .tracked
            .iter()
            .filter(|tracked| tracked.reference != reference)
            .cloned()
            .collect();
        let known = baseline
            .tracked
            .iter()
            .find(|tracked| tracked.reference == reference && tracked.target == *target)
            .cloned();
        let subject = match known {
            Some(subject) => subject,
            None => {
                let placed = self
                    .geometry_of(spot, std::slice::from_ref(target), false)
                    .await
                    .ok()
                    .and_then(|geometry| geometry.placements.into_iter().next().flatten());
                let Some(placement) = placed else {
                    baseline.tracked = others;
                    return baseline;
                };
                Tracked {
                    reference,
                    target: target.clone(),
                    placement: place(&placement),
                }
            }
        };
        baseline.tracked = std::iter::once(subject).chain(others).collect();
        baseline.subject = Some(reference);
        baseline.surroundings = if baseline.hover {
            self.sightings(spot, &baseline, target).await
        } else {
            None
        };
        baseline
    }

    async fn sightings(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        around: &ElementTarget,
    ) -> Option<Vec<Sighting>> {
        let survey = baseline.survey.as_ref()?;
        let candidates: Vec<&DescribedElement> = survey
            .elements()
            .iter()
            .filter(|element| element.reportable && element.target.is_some())
            .collect();
        let targets: Vec<ElementTarget> = std::iter::once(around.clone())
            .chain(
                candidates
                    .iter()
                    .filter_map(|element| element.target.clone()),
            )
            .collect();
        let geometry = self.geometry_of(spot, &targets, true).await.ok()?;
        let mut placements = geometry.placements.iter();
        let area = place(placements.next()?.as_ref()?);
        if placements.len() != candidates.len() {
            return None;
        }
        Some(
            candidates
                .into_iter()
                .zip(placements)
                .filter_map(|(element, placement)| {
                    placement.as_ref().map(|placement| {
                        let placement = place(placement);
                        Sighting {
                            element: element.clone(),
                            near: near(&placement, &area, NEAR_PX),
                            placement,
                        }
                    })
                })
                .collect(),
        )
    }

    pub fn resume_changes(&self, session: SessionId, tab: TabId) -> Baseline {
        Baseline {
            session,
            tab,
            document: self.document_of(session, tab),
            tab_ids: self.workspace_tabs(session),
            survey: None,
            scroll: None,
            tracked: Vec::new(),
            modal: None,
            gesture: false,
            scale: 1.0,
            drag: false,
            subject: None,
            start: None,
            travel: None,
            viewport: None,
            hover: false,
            surroundings: None,
        }
    }

    pub async fn finish_changes(&self, spot: Spot<'_>, baseline: &Baseline) -> Object {
        let _ = self.settle_after(spot).await;
        let animated = self.finish_animations(spot, baseline).await;
        if let Some(held) = self.held_dialog(spot) {
            return held;
        }
        let report = match self.report(spot, baseline, animated).await {
            Ok(report) => report,
            Err(_) => {
                let mut report = Object::new();
                report.insert("changed", Value::Bool(false));
                report.insert("observed", Value::Bool(false));
                report
            }
        };
        self.held_dialog(spot).unwrap_or(report)
    }

    pub(crate) async fn settle_after(&self, spot: Spot<'_>) -> Result<(), RequestFailure> {
        let budget = SETTLE_MS.min(self.engine_timeout_ms(spot.session) / 2);
        if budget < MIN_BUDGET_MS {
            return Ok(());
        }
        self.run_within(
            budget,
            self.spot_call(
                spot,
                ops::Settle {
                    tab_id: engine_tab(spot.tab),
                    include_frames: false,
                    quiet_ms: i64::try_from(QUIET_MS).unwrap_or(i64::MAX),
                    timeout_ms: i64::try_from(budget).unwrap_or(i64::MAX),
                },
            ),
        )
        .await
    }

    async fn finish_animations(&self, spot: Spot<'_>, baseline: &Baseline) -> bool {
        let Some(around) = started_on(baseline) else {
            return true;
        };
        if baseline.surroundings.is_none() {
            return true;
        }
        let budget = ANIMATION_MS.min(self.engine_timeout_ms(spot.session) / 4);
        if budget < MIN_BUDGET_MS {
            return false;
        }
        let Some(target) = engine_target(&around.target) else {
            return false;
        };
        self.run_within(
            budget,
            self.spot_call(
                spot,
                ops::FinishAnimations {
                    tab_id: engine_tab(spot.tab),
                    around: target,
                    margin_px: 48,
                    timeout_ms: i64::try_from(budget).unwrap_or(i64::MAX),
                },
            ),
        )
        .await
        .unwrap_or(false)
    }

    pub fn held_dialog(&self, spot: Spot<'_>) -> Option<Object> {
        let engine = engine_tab(spot.tab);
        let dialog = spot
            .link
            .with_mirrors(|mirrors| mirrors.open_dialog(&engine).cloned())?;
        let mut report = Object::new();
        report.insert("changed", Value::Bool(true));
        let shown = dialog_value(&self.secrets.borrow(), &dialog, true);
        report.insert("dialog", Value::Object(shown));
        Some(report)
    }

    async fn report(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        animated: bool,
    ) -> Result<Object, RequestFailure> {
        let mut changes = Object::new();
        let engine = engine_tab(spot.tab);
        let (dialogs, chooser, external, print) = spot.link.with_mirrors(|mirrors| {
            (
                mirrors.take_dialogs(&engine),
                mirrors.take_unanswered_file_chooser(&engine),
                mirrors.take_external_app_requests(&engine),
                mirrors.take_print_request(&engine),
            )
        });
        if !dialogs.is_empty() {
            changes.insert(
                "dialogs",
                Value::Array(
                    dialogs
                        .iter()
                        .take(MAX_DIALOGS)
                        .map(|dialog| {
                            Value::Object(dialog_value(&self.secrets.borrow(), dialog, false))
                        })
                        .collect(),
                ),
            );
        }
        if chooser {
            changes.insert("file_chooser", text("unanswered"));
        }
        if !external.is_empty() {
            changes.insert(
                "external_apps",
                Value::Array(
                    external
                        .into_iter()
                        .map(|scheme| {
                            let mut app = Object::new();
                            app.insert("scheme", text(scheme));
                            app.insert("opened", Value::Bool(false));
                            Value::Object(app)
                        })
                        .collect(),
                ),
            );
        }
        if print {
            changes.insert("print", text("cancelled"));
        }
        let opened_tabs = self.opened_tabs(spot, baseline).await;
        if !opened_tabs.is_empty() {
            changes.insert("new_tabs", rows(opened_tabs));
        }
        let modal = self
            .bounded(spot.session, 4, self.inspect_modal(spot))
            .await
            .ok()
            .flatten();
        let mut after = self.survey_after(spot).await;
        let mut set_aside = false;
        if let (Some(before), None) = (&baseline.modal, &modal) {
            set_aside = match &after {
                Some(after) => self.listed(spot, after, &before.dialog).await,
                None => false,
            };
            if set_aside {
                self.modal_guard
                    .borrow_mut()
                    .set_aside((spot.session, spot.tab));
            } else if self.release_modal(spot).await.unwrap_or(false) {
                after = self.survey_after(spot).await;
            }
        }
        let navigated = self.document_of(spot.session, spot.tab) != baseline.document
            || matches!(
                (&after, &baseline.survey),
                (Some(after), Some(before)) if after.url() != before.url()
            );
        let mut observed = navigated;
        let mut no_effect = false;
        let mut partly_in_view = None;
        let mut unobserved_near = None;
        if navigated {
            changes.insert(
                "navigated",
                Value::Object(self.navigation(spot, after.as_ref()).await),
            );
        } else {
            let geometry = self.geometry_changes(spot, baseline).await;
            if let Some(geometry) = &geometry {
                for (key, value) in geometry.changes.iter() {
                    changes.insert(key.clone(), value.clone());
                }
            }
            let shown = modal.as_ref().is_some_and(|modal| {
                baseline
                    .modal
                    .as_ref()
                    .is_none_or(|before| before.identity() != modal.identity())
            });
            let returned = shown
                && self
                    .returned(spot, baseline, modal.as_ref(), after.as_ref())
                    .await;
            let opened = shown
                && !returned
                && !match (&modal, &baseline.survey) {
                    (Some(modal), Some(before)) => self.listed(spot, before, &modal.dialog).await,
                    _ => false,
                };
            let closed = returned || (baseline.modal.is_some() && modal.is_none() && !set_aside);
            let still = baseline.gesture
                && geometry.as_ref().is_some_and(|geometry| geometry.still)
                && !baseline.tracked.is_empty();
            let started = started_on(baseline);
            no_effect = still && (opened || (baseline.drag && !self.sets_value(baseline, started)));
            if no_effect
                && baseline.start.is_some()
                && let (Some(viewport), Some(started)) = (baseline.viewport, started)
                && !in_view(&started.placement, viewport)
            {
                partly_in_view = Some(started.reference);
            }
            if shown && let Some(modal) = &modal {
                let key = (spot.session, spot.tab);
                if !(opened && no_effect && modal.dismissible()) {
                    self.modal_guard.borrow_mut().keep(key, modal);
                }
                if opened && baseline.modal.is_some() {
                    let held: Vec<Ref> = self.with_refs(spot.session, |refs| {
                        refs.active(spot.tab)
                            .map(|(reference, _)| reference)
                            .collect()
                    });
                    self.modal_guard.borrow_mut().opened_over(key, modal, held);
                }
            }
            if closed && let Some(before) = &baseline.modal {
                let mut closing = dialog_identity(before);
                if returned && let Some(modal) = &modal {
                    closing.insert("onto", Value::Object(dialog_identity(modal)));
                }
                changes.insert("modal_closed", Value::Object(closing));
            }
            if let (Some(after), Some(before)) = (&after, &baseline.survey) {
                observed = true;
                let surroundings = self.surroundings(spot, baseline, after).await;
                if baseline.hover
                    && let Some(subject) = baseline.subject
                    && (surroundings.is_none() || !animated)
                {
                    unobserved_near = Some(subject);
                }
                let element_changes = self
                    .element_changes(
                        spot,
                        baseline,
                        before,
                        after,
                        Within {
                            covered: opened,
                            churned: opened || closed,
                            revealed: surroundings.as_ref(),
                            opened: if opened { modal.as_ref() } else { None },
                            returned: if returned { modal.as_ref() } else { None },
                        },
                    )
                    .await?;
                for (key, value) in element_changes.iter() {
                    changes.insert(key.clone(), value.clone());
                }
                if let Some(surroundings) = &surroundings
                    && !surroundings.arrived.is_empty()
                {
                    changes = self
                        .arrivals(spot, baseline, after, surroundings, changes)
                        .await?;
                }
            }
        }
        let mut report = Object::new();
        report.insert("changed", Value::Bool(!changes.is_empty()));
        for (key, value) in changes.iter() {
            report.insert(key.clone(), value.clone());
        }
        if no_effect {
            report.insert("no_effect", Value::Bool(true));
        }
        if let Some(reference) = partly_in_view {
            report.insert("partly_in_view", text(reference.to_string()));
        }
        if let Some(reference) = unobserved_near {
            report.insert("unobserved_near", text(reference.to_string()));
        }
        if let Some(modal) = &modal
            && !navigated
        {
            let close = self.modal_close_ref(spot, modal).await?;
            report.insert("modal", Value::Object(describe_modal(modal, close)));
        }
        if !observed {
            report.insert("observed", Value::Bool(false));
        }
        Ok(report)
    }

    fn sets_value(&self, baseline: &Baseline, started: Option<&Tracked>) -> bool {
        let Some(started) = started else {
            return false;
        };
        self.with_refs(baseline.session, |refs| {
            refs.descriptor(baseline.tab, started.reference)
                .is_some_and(|descriptor| VALUE_ROLES.contains(&descriptor.role.as_str()))
        })
    }

    async fn survey_after(&self, spot: Spot<'_>) -> Option<TabSurvey> {
        self.bounded(spot.session, 2, self.spot_survey(spot, None))
            .await
            .ok()
    }

    async fn returned(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        modal: Option<&Modal>,
        after: Option<&TabSurvey>,
    ) -> bool {
        let (Some(closed), Some(modal), Some(after)) = (&baseline.modal, modal, after) else {
            return false;
        };
        if self.listed(spot, after, &closed.dialog).await {
            return false;
        }
        if let Some(before) = &baseline.survey
            && self.listed(spot, before, &modal.dialog).await
        {
            return true;
        }
        let targets: Vec<(usize, ElementTarget)> = std::iter::once(&modal.dialog)
            .chain(&modal.inside)
            .enumerate()
            .filter_map(|(index, element)| element.target.clone().map(|target| (index, target)))
            .collect();
        !self.held_refs(spot, &targets).await.is_empty()
    }

    async fn listed(&self, spot: Spot<'_>, survey: &TabSurvey, dialog: &DescribedElement) -> bool {
        let listed: Vec<ElementTarget> = survey
            .elements()
            .iter()
            .filter(|element| is_dialog_role(&element.descriptor.role))
            .filter_map(|element| element.target.clone())
            .collect();
        let Some(target) = &dialog.target else {
            return false;
        };
        if listed.is_empty() {
            return false;
        }
        self.bounded_same(spot, &listed, std::slice::from_ref(target))
            .await
            .is_ok_and(|matches| matches.first().copied().flatten().is_some())
    }

    async fn geometry_changes(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
    ) -> Option<GeometryChanges> {
        let before_scroll = baseline.scroll?;
        let targets: Vec<ElementTarget> = baseline
            .tracked
            .iter()
            .map(|tracked| tracked.target.clone())
            .collect();
        let geometry = self.geometry_of(spot, &targets, false).await.ok()?;
        if geometry.placements.len() != baseline.tracked.len() {
            return None;
        }
        let scale = baseline.scale;
        let mut changes = Object::new();
        let after_scroll = page_point(&geometry.scroll);
        let page_scrolled = moved(before_scroll, after_scroll);
        if page_scrolled {
            changes.insert("scrolled", pair(shift(before_scroll, after_scroll, 1.0)));
        }
        let mut areas: Vec<([i64; 2], Ref)> = Vec::new();
        let mut moved_rows = Vec::new();
        let mut out_of_step_rows = Vec::new();
        let mut resized = Vec::new();
        let mut vanished = false;
        for (tracked, after) in baseline.tracked.iter().zip(&geometry.placements) {
            let Some(after) = after.as_ref().map(place) else {
                vanished = true;
                continue;
            };
            let before = &tracked.placement;
            let area_scrolled = moved(before.within, after.within);
            if area_scrolled {
                let by = shift(before.within, after.within, 1.0);
                if !areas.iter().any(|(known, _)| *known == by) {
                    areas.push((by, tracked.reference));
                }
            }
            let pinned = (page_scrolled || area_scrolled) && !moved(before.view, after.view);
            let shifted = if baseline.drag {
                shown_move(origin(before), origin(&after), scale)
            } else {
                moved(origin(before), origin(&after))
            };
            if !pinned && shifted {
                let by = shift(origin(before), origin(&after), scale);
                let mut entry = Object::new();
                entry.insert("ref", text(tracked.reference.to_string()));
                entry.insert("by", pair(by));
                moved_rows.push(entry);
                let lagged = baseline.travel.and_then(|travel| {
                    out_of_step(
                        PagePoint {
                            x: after.x - before.x,
                            y: after.y - before.y,
                        },
                        travel,
                        scale,
                    )
                });
                if let Some(lagged) = lagged {
                    let mut entry = Object::new();
                    entry.insert("ref", text(tracked.reference.to_string()));
                    entry.insert("by", pair(by));
                    for (key, value) in lagged.iter() {
                        entry.insert(key.clone(), value.clone());
                    }
                    out_of_step_rows.push(entry);
                }
            }
            let resized_now = if baseline.drag {
                image_size(before, scale) != image_size(&after, scale)
            } else {
                moved(size(before), size(&after))
            };
            if resized_now {
                let mut entry = Object::new();
                entry.insert("ref", text(tracked.reference.to_string()));
                entry.insert("from", pair(image_size(before, scale)));
                entry.insert("to", pair(image_size(&after, scale)));
                resized.push(entry);
            }
        }
        if !areas.is_empty() {
            changes.insert(
                "scrolled_within",
                rows(
                    areas
                        .iter()
                        .take(MAX_GEOMETRY_ROWS)
                        .map(|(by, reference)| {
                            let mut entry = Object::new();
                            entry.insert("ref", text(reference.to_string()));
                            entry.insert("by", pair(*by));
                            entry
                        })
                        .collect(),
                ),
            );
        }
        if !out_of_step_rows.is_empty() {
            out_of_step_rows.truncate(MAX_GEOMETRY_ROWS);
            changes.insert("out_of_step", rows(out_of_step_rows));
        }
        let any_moved = !moved_rows.is_empty() || !resized.is_empty();
        for (key, listed) in [("moved", moved_rows), ("resized", resized)] {
            let total = listed.len();
            if total > 0 {
                changes.insert(
                    key,
                    rows(listed.into_iter().take(MAX_GEOMETRY_ROWS).collect()),
                );
            }
            if total > MAX_GEOMETRY_ROWS {
                changes.insert(format!("more_{key}"), count(total - MAX_GEOMETRY_ROWS));
            }
        }
        if any_moved && scale != 1.0 {
            changes.insert("zoom", float(rounded(1.0 / scale, 2)));
        }
        let still = changes.is_empty() && !vanished;
        Some(GeometryChanges { changes, still })
    }

    async fn element_changes(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        before: &TabSurvey,
        after: &TabSurvey,
        within: Within<'_>,
    ) -> Result<Object, RequestFailure> {
        let after_elements = after.elements();
        let before_elements = before.elements();
        let modal_within = within.opened.or(within.returned);
        let inside = match modal_within {
            Some(modal) => self.inside(spot, modal, after).await,
            None => BTreeMap::new(),
        };
        let outside: Vec<usize> = (0..after_elements.len())
            .filter(|index| !inside.contains_key(index))
            .collect();
        let mut earlier: Vec<usize> = (0..before_elements.len()).collect();
        let mut back: Vec<usize> = Vec::new();
        if within.returned.is_some() && !inside.is_empty() {
            let inside_indexes: Vec<usize> = inside.keys().copied().collect();
            let dialog: Vec<bool> = inside.values().map(|matched| *matched == 0).collect();
            (earlier, back) = self
                .back(
                    spot,
                    baseline,
                    before_elements,
                    after_elements,
                    &inside_indexes,
                    &dialog,
                )
                .await;
        }
        let earlier_elements: Vec<DescribedElement> = earlier
            .iter()
            .map(|index| before_elements[*index].clone())
            .collect();
        let outside_elements: Vec<DescribedElement> = outside
            .iter()
            .map(|index| after_elements[*index].clone())
            .collect();
        let same = self
            .same_elements(spot, &earlier_elements, &outside_elements)
            .await;
        let diff = diff_elements(&earlier_elements, &outside_elements, &same)
            .map_err(|_| EngineFailure::Unexpected)?;
        let position = |elements: &[DescribedElement], element: &DescribedElement| {
            elements
                .iter()
                .position(|candidate| std::ptr::eq(candidate, element))
        };
        let mut appeared: Vec<Appeared> = diff
            .appeared
            .iter()
            .filter_map(|change| {
                position(&outside_elements, change.element).map(|at| Appeared {
                    index: outside[at],
                    among: change.among.get(),
                    restored: change.restored,
                })
            })
            .collect();
        let mut disappeared: Vec<Disappeared> = diff
            .disappeared
            .iter()
            .filter_map(|change| {
                position(&earlier_elements, change.element).map(|at| Disappeared {
                    index: earlier[at],
                    among: change.among.get(),
                })
            })
            .collect();
        let plain = |index: usize| Appeared {
            index,
            among: 1,
            restored: false,
        };
        if !back.is_empty() {
            appeared = back
                .iter()
                .map(|index| plain(*index))
                .chain(appeared)
                .collect();
        }
        if within.opened.is_some() && !inside.is_empty() {
            let inside_indexes: Vec<usize> = inside.keys().copied().collect();
            let fresh = self
                .fresh(spot, before_elements, after_elements, &inside_indexes)
                .await;
            appeared = fresh.into_iter().map(plain).chain(appeared).collect();
        }
        if within.churned {
            appeared.retain(|change| named_or_addressable(&after_elements[change.index]));
            if within.covered {
                disappeared.clear();
            } else {
                disappeared.retain(|change| named_or_addressable(&before_elements[change.index]));
            }
        }
        if let Some(revealed) = within.revealed
            && !revealed.revealed.is_empty()
        {
            appeared = with_revealed(appeared, revealed, after_elements);
        }
        let mut changes = Object::new();
        let single: Vec<(usize, ElementTarget)> = appeared
            .iter()
            .enumerate()
            .filter(|(_, change)| change.among == 1)
            .filter_map(|(id, change)| {
                after_elements[change.index]
                    .target
                    .clone()
                    .map(|target| (id, target))
            })
            .collect();
        let held = self.held_refs(spot, &single).await;
        let kept_appeared: Vec<(usize, Appeared)> = appeared
            .iter()
            .copied()
            .enumerate()
            .filter(|(id, change)| !(change.restored && held.contains_key(id)))
            .collect();
        if !kept_appeared.is_empty() {
            let shown: Vec<(usize, Appeared)> =
                kept_appeared.iter().copied().take(MAX_ELEMENTS).collect();
            let elements: Vec<DescribedElement> = shown
                .iter()
                .map(|(_, change)| {
                    let mut element = after_elements[change.index].clone();
                    if change.among != 1 {
                        element.target = None;
                    }
                    element
                })
                .collect();
            let known: Vec<(usize, Ref)> = shown
                .iter()
                .enumerate()
                .filter_map(|(position, (id, _))| {
                    held.get(id).map(|reference| (position, *reference))
                })
                .collect();
            let refs = self.attach_with(spot, after, &elements, known)?;
            changes.insert(
                "appeared",
                rows(
                    shown
                        .iter()
                        .zip(refs)
                        .map(|((_, change), reference)| {
                            row(
                                &self.secrets.borrow(),
                                &after_elements[change.index],
                                change.among,
                                reference,
                            )
                        })
                        .collect(),
                ),
            );
            if kept_appeared.len() > shown.len() {
                changes.insert("more_appeared", count(kept_appeared.len() - shown.len()));
            }
        }
        if !disappeared.is_empty() {
            let kept: Vec<Ref> = held.values().copied().collect();
            let single: Vec<(usize, ElementTarget)> = disappeared
                .iter()
                .enumerate()
                .filter(|(_, change)| change.among == 1)
                .filter_map(|(id, change)| {
                    before_elements[change.index]
                        .target
                        .clone()
                        .map(|target| (id, target))
                })
                .collect();
            let claimed: HashMap<usize, Ref> = self
                .claim_refs(spot, &single)
                .await
                .into_iter()
                .filter(|(_, reference)| !kept.contains(reference))
                .collect();
            let listed: Vec<Object> = disappeared
                .iter()
                .enumerate()
                .map(|(id, change)| {
                    row(
                        &self.secrets.borrow(),
                        &before_elements[change.index],
                        change.among,
                        claimed.get(&id).copied(),
                    )
                })
                .collect();
            let mut expired: Vec<Ref> = claimed.values().copied().collect();
            expired.sort_by_key(|reference| {
                disappeared
                    .iter()
                    .enumerate()
                    .position(|(id, _)| claimed.get(&id) == Some(reference))
            });
            self.with_refs(spot.session, |refs| {
                for reference in expired {
                    refs.expire(spot.tab, reference);
                }
            });
            let total = listed.len();
            changes.insert(
                "disappeared",
                rows(listed.into_iter().take(MAX_ELEMENTS).collect()),
            );
            if total > MAX_ELEMENTS {
                changes.insert("more_disappeared", count(total - MAX_ELEMENTS));
            }
        }
        let replaced = self.replaced(spot, before_elements, after_elements).await;
        if !replaced.is_empty() {
            changes.insert(
                "replaced",
                rows(
                    replaced
                        .into_iter()
                        .take(MAX_ELEMENTS)
                        .map(|(frame, controls)| {
                            let mut entry = Object::new();
                            entry.insert("frame", integer(frame + 1));
                            entry.insert("controls", count(controls));
                            entry
                        })
                        .collect(),
                ),
            );
        }
        let _ = baseline;
        Ok(changes)
    }

    fn attach_with(
        &self,
        spot: Spot<'_>,
        survey: &TabSurvey,
        elements: &[DescribedElement],
        known: Vec<(usize, Ref)>,
    ) -> Result<Vec<Option<Ref>>, RequestFailure> {
        self.with_refs(spot.session, |refs| {
            let held = TabHeldRefs::listed(survey, known);
            refs.attach(survey, elements, &held, false)
        })
        .map_err(|_| EngineFailure::Unexpected.into())
    }

    async fn replaced(
        &self,
        spot: Spot<'_>,
        before: &[DescribedElement],
        after: &[DescribedElement],
    ) -> BTreeMap<i64, usize> {
        let framed = |elements: &[DescribedElement]| -> Vec<usize> {
            elements
                .iter()
                .enumerate()
                .filter(|(_, element)| {
                    element.reportable && element.target.is_some() && frame_of(element).is_some()
                })
                .map(|(index, _)| index)
                .collect()
        };
        let (known, found) = (framed(before), framed(after));
        let mut replaced = BTreeMap::new();
        if known.is_empty() || found.is_empty() {
            return replaced;
        }
        let targets = |elements: &[DescribedElement], indexes: &[usize]| -> Vec<ElementTarget> {
            indexes
                .iter()
                .filter_map(|index| elements[*index].target.clone())
                .collect()
        };
        let Ok(matches) = self
            .bounded_same(spot, &targets(before, &known), &targets(after, &found))
            .await
        else {
            return replaced;
        };
        if matches.len() != found.len() {
            return replaced;
        }
        let kept: BTreeSet<i64> = matches.iter().flatten().copied().collect();
        let mut gone: HashMap<(Option<i64>, Identity<'_>), usize> = HashMap::new();
        for (position, index) in known.iter().enumerate() {
            if !kept.contains(&i64::try_from(position).unwrap_or(i64::MAX)) {
                *gone
                    .entry((frame_of(&before[*index]), Identity::of(&before[*index])))
                    .or_default() += 1;
            }
        }
        for (index, matched) in found.iter().zip(&matches) {
            let frame = frame_of(&after[*index]);
            let key = (frame, Identity::of(&after[*index]));
            if matched.is_none()
                && let Some(frame) = frame
                && let Some(left) = gone.get_mut(&key)
                && *left > 0
            {
                *left -= 1;
                *replaced.entry(frame).or_default() += 1;
            }
        }
        replaced
    }

    async fn inside(
        &self,
        spot: Spot<'_>,
        modal: &Modal,
        after: &TabSurvey,
    ) -> BTreeMap<usize, i64> {
        let held = modal.held_targets();
        let targeted: Vec<usize> = after
            .elements()
            .iter()
            .enumerate()
            .filter(|(_, element)| element.target.is_some())
            .map(|(index, _)| index)
            .collect();
        if held.is_empty() || targeted.is_empty() {
            return BTreeMap::new();
        }
        let found: Vec<ElementTarget> = targeted
            .iter()
            .filter_map(|index| after.elements()[*index].target.clone())
            .collect();
        let Ok(matches) = self.bounded_same(spot, &held, &found).await else {
            return BTreeMap::new();
        };
        targeted
            .into_iter()
            .zip(matches)
            .filter_map(|(index, matched)| matched.map(|matched| (index, matched)))
            .collect()
    }

    async fn back(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        before: &[DescribedElement],
        after: &[DescribedElement],
        inside: &[usize],
        dialog: &[bool],
    ) -> (Vec<usize>, Vec<usize>) {
        let known: Vec<usize> = before
            .iter()
            .enumerate()
            .filter(|(_, element)| element.target.is_some())
            .map(|(index, _)| index)
            .collect();
        let mut matches: Vec<Option<i64>> = vec![None; inside.len()];
        if !known.is_empty() {
            let known_targets: Vec<ElementTarget> = known
                .iter()
                .filter_map(|index| before[*index].target.clone())
                .collect();
            let inside_targets: Vec<ElementTarget> = inside
                .iter()
                .filter_map(|index| after[*index].target.clone())
                .collect();
            let found = self
                .bounded_same(spot, &known_targets, &inside_targets)
                .await
                .unwrap_or_default();
            if found.len() == inside.len() {
                matches = found;
            }
        }
        let known_at = |matched: i64| -> Option<usize> {
            usize::try_from(matched)
                .ok()
                .and_then(|matched| known.get(matched).copied())
        };
        let candidates: Vec<usize> = inside
            .iter()
            .zip(&matches)
            .zip(dialog)
            .filter(|((index, matched), is_dialog)| {
                let element = &after[**index];
                element.reportable
                    && !**is_dialog
                    && matched.and_then(known_at).is_none_or(|earlier| {
                        before[earlier].descriptor.name != element.descriptor.name
                    })
            })
            .map(|((index, _), _)| *index)
            .collect();
        let targets: Vec<(usize, ElementTarget)> = candidates
            .iter()
            .enumerate()
            .filter_map(|(id, index)| after[*index].target.clone().map(|target| (id, target)))
            .collect();
        let held = self.held_refs(spot, &targets).await;
        let held_before = baseline.modal.as_ref().and_then(|modal| {
            self.modal_guard
                .borrow()
                .held_under((spot.session, spot.tab), modal)
        });
        let matched: BTreeSet<usize> = matches
            .iter()
            .flatten()
            .filter_map(|matched| known_at(*matched))
            .collect();
        (
            (0..before.len())
                .filter(|index| !matched.contains(index))
                .collect(),
            candidates
                .iter()
                .enumerate()
                .filter(|(id, _)| match held.get(id) {
                    None => true,
                    Some(reference) => held_before
                        .as_ref()
                        .is_some_and(|earlier| !earlier.contains(reference)),
                })
                .map(|(_, index)| *index)
                .collect(),
        )
    }

    async fn fresh(
        &self,
        spot: Spot<'_>,
        before: &[DescribedElement],
        after: &[DescribedElement],
        inside: &[usize],
    ) -> Vec<usize> {
        let shown: Vec<usize> = inside
            .iter()
            .copied()
            .filter(|index| after[*index].reportable)
            .collect();
        let known: Vec<ElementTarget> = before
            .iter()
            .filter_map(|element| element.target.clone())
            .collect();
        if known.is_empty() {
            return shown;
        }
        let Some(found) = shown
            .iter()
            .map(|index| after[*index].target.clone())
            .collect::<Option<Vec<ElementTarget>>>()
        else {
            return shown;
        };
        let Ok(matches) = self.bounded_same(spot, &known, &found).await else {
            return shown;
        };
        if matches.len() != shown.len() {
            return shown;
        }
        shown
            .into_iter()
            .zip(matches)
            .filter(|(_, matched)| matched.is_none())
            .map(|(index, _)| index)
            .collect()
    }

    async fn surroundings(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        after: &TabSurvey,
    ) -> Option<Surroundings> {
        let sightings = baseline.surroundings.as_ref()?;
        let around = started_on(baseline)?;
        let elements = after.elements();
        let candidates: Vec<usize> = elements
            .iter()
            .enumerate()
            .filter(|(_, element)| element.reportable && element.target.is_some())
            .map(|(index, _)| index)
            .collect();
        let targets: Vec<ElementTarget> = std::iter::once(around.target.clone())
            .chain(
                candidates
                    .iter()
                    .filter_map(|index| elements[*index].target.clone()),
            )
            .collect();
        let geometry = self.geometry_of(spot, &targets, true).await.ok()?;
        let mut placements = geometry.placements.iter();
        let first_placement = placements.next()?;
        if placements.len() != candidates.len() {
            return None;
        }
        let area = match first_placement {
            Some(area) => place(area),
            None => {
                let before_scroll = baseline.scroll?;
                let after_scroll = page_point(&geometry.scroll);
                Place {
                    view: PagePoint {
                        x: around.placement.view.x - after_scroll.x + before_scroll.x,
                        y: around.placement.view.y - after_scroll.y + before_scroll.y,
                    },
                    ..around.placement
                }
            }
        };
        let close: Vec<(usize, Place)> = candidates
            .iter()
            .zip(placements)
            .filter_map(|(index, placement)| {
                let placement = place(placement.as_ref()?);
                (placement.shown && near(&placement, &area, NEAR_PX)).then_some((*index, placement))
            })
            .collect();
        if close.is_empty() {
            return Some(Surroundings {
                revealed: Vec::new(),
                created: BTreeSet::new(),
                arrived: Vec::new(),
            });
        }
        let seen: Vec<ElementTarget> = sightings
            .iter()
            .filter_map(|sighting| sighting.element.target.clone())
            .collect();
        let found: Vec<ElementTarget> = close
            .iter()
            .filter_map(|(index, _)| elements[*index].target.clone())
            .collect();
        let matches = self.bounded_same(spot, &seen, &found).await.ok()?;
        if matches.len() != close.len() {
            return None;
        }
        let matched: BTreeSet<i64> = matches.iter().flatten().copied().collect();
        let left: Vec<&Sighting> = sightings
            .iter()
            .enumerate()
            .filter(|(index, sighting)| {
                !matched.contains(&i64::try_from(*index).unwrap_or(i64::MAX))
                    && sighting.near
                    && sighting.placement.shown
            })
            .map(|(_, sighting)| sighting)
            .collect();
        let mut surroundings = Surroundings {
            revealed: Vec::new(),
            created: BTreeSet::new(),
            arrived: Vec::new(),
        };
        for ((index, placement), matched) in close.iter().zip(&matches) {
            let element = &elements[*index];
            let Some(matched) = matched else {
                if !left.iter().any(|sighting| {
                    Identity::of(&sighting.element) == Identity::of(element)
                        && in_place(&sighting.placement, placement)
                }) {
                    surroundings.revealed.push(*index);
                    surroundings.created.insert(*index);
                }
                continue;
            };
            let sighting = usize::try_from(*matched)
                .ok()
                .and_then(|matched| sightings.get(matched))?;
            if !sighting.placement.shown {
                surroundings.revealed.push(*index);
            } else if !sighting.near {
                surroundings.arrived.push(Arrival {
                    index: *index,
                    by: shift(
                        origin(&sighting.placement),
                        origin(placement),
                        baseline.scale,
                    ),
                });
            }
        }
        Some(surroundings)
    }

    async fn arrivals(
        &self,
        spot: Spot<'_>,
        baseline: &Baseline,
        after: &TabSurvey,
        surroundings: &Surroundings,
        changes: Object,
    ) -> Result<Object, RequestFailure> {
        let elements = after.elements();
        let targets: Vec<(usize, ElementTarget)> = surroundings
            .arrived
            .iter()
            .enumerate()
            .filter_map(|(id, arrival)| {
                elements[arrival.index]
                    .target
                    .clone()
                    .map(|target| (id, target))
            })
            .collect();
        let held = self.held_refs(spot, &targets).await;
        let arriving: Vec<DescribedElement> = surroundings
            .arrived
            .iter()
            .map(|arrival| elements[arrival.index].clone())
            .collect();
        let known: Vec<(usize, Ref)> = held
            .iter()
            .map(|(id, reference)| (*id, *reference))
            .collect();
        let refs = self.attach_with(spot, after, &arriving, known)?;
        let listed_rows: Vec<(Ref, Object)> = surroundings
            .arrived
            .iter()
            .zip(refs)
            .filter_map(|(arrival, reference)| {
                let reference = reference?;
                let element = &elements[arrival.index];
                let mut entry = Object::new();
                entry.insert("ref", text(reference.to_string()));
                entry.insert("by", pair(arrival.by));
                entry.insert("role", text(element.descriptor.role.as_str()));
                entry.insert("name", name_value(&self.secrets.borrow(), element));
                entry.insert(
                    "onto",
                    baseline
                        .subject
                        .map_or(Value::Null, |subject| text(subject.to_string())),
                );
                Some((reference, entry))
            })
            .collect();
        let arriving_refs: Vec<String> = listed_rows
            .iter()
            .map(|(reference, _)| reference.to_string())
            .collect();
        let tracked: Vec<Object> = match changes.get("moved") {
            Some(Value::Array(moved)) => moved
                .iter()
                .filter_map(|entry| match entry {
                    Value::Object(entry) => Some(entry.clone()),
                    Value::Null
                    | Value::Bool(_)
                    | Value::Integer(_)
                    | Value::Float(_)
                    | Value::String(_)
                    | Value::Array(_) => None,
                })
                .filter(|entry| {
                    !matches!(entry.get("ref"), Some(Value::String(reference))
                        if arriving_refs.contains(&reference.to_string()))
                })
                .collect(),
            Some(_) | None => Vec::new(),
        };
        let listed: Vec<Object> = listed_rows
            .into_iter()
            .map(|(_, entry)| entry)
            .chain(tracked)
            .collect();
        let earlier_more = match changes.get("more_moved") {
            Some(Value::Integer(more)) => more
                .as_i64()
                .and_then(|more| usize::try_from(more).ok())
                .unwrap_or(0),
            Some(_) | None => 0,
        };
        let more = earlier_more + listed.len().saturating_sub(MAX_GEOMETRY_ROWS);
        let mut changes = without(&changes, &["more_moved"]);
        changes.insert(
            "moved",
            rows(listed.into_iter().take(MAX_GEOMETRY_ROWS).collect()),
        );
        if more > 0 {
            changes.insert("more_moved", count(more));
        }
        if baseline.scale != 1.0 {
            changes.insert("zoom", float(rounded(1.0 / baseline.scale, 2)));
        }
        Ok(changes)
    }

    async fn same_elements(
        &self,
        spot: Spot<'_>,
        before: &[DescribedElement],
        after: &[DescribedElement],
    ) -> BTreeMap<usize, usize> {
        let changed = changed_identities(before, after);
        let compared = |elements: &[DescribedElement]| -> Vec<usize> {
            elements
                .iter()
                .enumerate()
                .filter(|(_, element)| {
                    element.reportable
                        && element.target.is_some()
                        && changed.contains(&Identity::of(element))
                })
                .map(|(index, _)| index)
                .collect()
        };
        let (known, found) = (compared(before), compared(after));
        if known.is_empty() || found.is_empty() {
            return BTreeMap::new();
        }
        let targets = |elements: &[DescribedElement], indexes: &[usize]| -> Vec<ElementTarget> {
            indexes
                .iter()
                .filter_map(|index| elements[*index].target.clone())
                .collect()
        };
        let Ok(matches) = self
            .bounded_same(spot, &targets(before, &known), &targets(after, &found))
            .await
        else {
            return BTreeMap::new();
        };
        matches
            .iter()
            .enumerate()
            .filter_map(|(position, matched)| {
                let matched = usize::try_from((*matched)?).ok()?;
                Some((*found.get(position)?, *known.get(matched)?))
            })
            .collect()
    }

    async fn held_refs(
        &self,
        spot: Spot<'_>,
        targets: &[(usize, ElementTarget)],
    ) -> HashMap<usize, Ref> {
        let refs: Vec<(Ref, ElementTarget)> = self.with_refs(spot.session, |refs| {
            refs.active(spot.tab)
                .map(|(reference, target)| (reference, target.clone()))
                .collect()
        });
        self.refs_of(spot, &refs, targets).await
    }

    async fn claim_refs(
        &self,
        spot: Spot<'_>,
        targets: &[(usize, ElementTarget)],
    ) -> HashMap<usize, Ref> {
        let refs: Vec<(Ref, ElementTarget)> = self.with_refs(spot.session, |refs| {
            refs.current(spot.tab)
                .map(|(reference, target)| (reference, target.clone()))
                .collect()
        });
        self.refs_of(spot, &refs, targets).await
    }

    async fn refs_of(
        &self,
        spot: Spot<'_>,
        refs: &[(Ref, ElementTarget)],
        targets: &[(usize, ElementTarget)],
    ) -> HashMap<usize, Ref> {
        if refs.is_empty() || targets.is_empty() {
            return HashMap::new();
        }
        let known: Vec<ElementTarget> = refs.iter().map(|(_, target)| target.clone()).collect();
        let found: Vec<ElementTarget> = targets.iter().map(|(_, target)| target.clone()).collect();
        let Ok(matches) = self.bounded_same(spot, &known, &found).await else {
            return HashMap::new();
        };
        if matches.len() != targets.len() {
            return HashMap::new();
        }
        targets
            .iter()
            .zip(matches)
            .filter_map(|((id, _), matched)| {
                let matched = usize::try_from(matched?).ok()?;
                Some((*id, refs.get(matched)?.0))
            })
            .collect()
    }

    async fn navigation(&self, spot: Spot<'_>, after: Option<&TabSurvey>) -> Object {
        let mut url = after.map_or_else(String::new, |after| after.url().to_owned());
        let mut title = String::new();
        if let Ok(found) = self
            .spot_call(
                spot,
                ops::GetUrl {
                    tab_id: engine_tab(spot.tab),
                },
            )
            .await
        {
            url = found;
            if let Ok(found) = self
                .spot_call(
                    spot,
                    ops::GetTitle {
                        tab_id: engine_tab(spot.tab),
                    },
                )
                .await
            {
                title = found;
            }
        }
        let mut navigated = Object::new();
        navigated.insert("url", text(url));
        navigated.insert(
            "title",
            text(clip_text(&self.secrets.borrow(), &title, MAX_TEXT_CHARS)),
        );
        navigated
    }

    async fn opened_tabs(&self, spot: Spot<'_>, baseline: &Baseline) -> Vec<Object> {
        let listed = self.tabs.borrow().listed(spot.session);
        let mut opened = Vec::new();
        for tab in listed {
            let tab = tab.tab;
            if baseline.tab_ids.contains(&tab.id) || opened.len() >= MAX_NEW_TABS {
                continue;
            }
            let (mut url, mut title) = (tab.page.url.clone(), tab.page.title.clone());
            let here = Spot {
                tab: tab.id,
                ..spot
            };
            if let Ok(found) = self
                .spot_call(
                    here,
                    ops::GetUrl {
                        tab_id: engine_tab(tab.id),
                    },
                )
                .await
            {
                url = found;
                if let Ok(found) = self
                    .spot_call(
                        here,
                        ops::GetTitle {
                            tab_id: engine_tab(tab.id),
                        },
                    )
                    .await
                {
                    title = found;
                }
            }
            let mut entry = Object::new();
            entry.insert("tab_id", text(tab.id.to_string()));
            entry.insert("url", text(url));
            entry.insert(
                "title",
                text(clip_text(&self.secrets.borrow(), &title, MAX_TEXT_CHARS)),
            );
            opened.push(entry);
        }
        opened
    }
}

#[derive(Clone, Copy)]
struct Within<'a> {
    covered: bool,
    churned: bool,
    revealed: Option<&'a Surroundings>,
    opened: Option<&'a Modal>,
    returned: Option<&'a Modal>,
}

fn with_revealed(
    appeared: Vec<Appeared>,
    surroundings: &Surroundings,
    elements: &[DescribedElement],
) -> Vec<Appeared> {
    let listed: BTreeSet<usize> = appeared
        .iter()
        .filter(|change| change.among == 1)
        .map(|change| change.index)
        .collect();
    let mut explained: HashMap<Identity<'_>, usize> = HashMap::new();
    for index in &surroundings.revealed {
        if surroundings.created.contains(index) {
            *explained
                .entry(Identity::of(&elements[*index]))
                .or_default() += 1;
        }
    }
    let mut kept = Vec::new();
    for change in appeared {
        let identity = Identity::of(&elements[change.index]);
        if change.among > 1
            && let Some(left) = explained.get_mut(&identity)
            && *left > 0
        {
            *left -= 1;
            continue;
        }
        kept.push(change);
    }
    kept.extend(
        surroundings
            .revealed
            .iter()
            .filter(|index| !listed.contains(index))
            .map(|index| Appeared {
                index: *index,
                among: 1,
                restored: false,
            }),
    );
    kept.sort_by_key(|change| change.index);
    kept
}
