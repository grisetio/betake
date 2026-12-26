use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;

use betake_adapter_protocol::ops::Call;
use betake_adapter_protocol::{Bytes, RequestId, ops, types};
use betake_core::actions::{ImageOffset, Input, NamedInput, ScrollWay};
use betake_core::cover::{CoverRefs, blind_cover_notice, cover_notice, offered};
use betake_core::modal::{Modal, describe_dismissed, describe_modal};
use betake_core::modal_notices::{dismissed_holder_notice, modal_notice};
use betake_core::refs::{ElementSearch, RefRefusal, Replacement, StaleReplay, Unresolved};
use betake_core::{Capability, Deadline, ErrorCode, SessionId, Span, TabId};
use betake_journal::SanitizedCause;
use betake_observation::{ElementTarget, Escape, FoundRow, Ref, json_quoted};
use betake_protocol::{JsonString, Object, Value};
use betake_registry::Operation;
use betake_values::{WireUpload, is_within};
use thiserror::Error;
use tokio::sync::{Notify, Semaphore, SemaphorePermit};

use crate::action_changes::{Baseline, Begun, PagePoint, clip_text, page_point, without};
use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::clock::Clock;
use crate::convert::{engine_tab, engine_target, observed_target};
use crate::dialogs::{PAGE_LEFT_KEYS, has_any};
use crate::engine::EngineFailure;
use crate::failure::RequestFailure;
use crate::json::{integer, text};
use crate::look::{LookFrame, bounds, engine_point, image_point, page_offset, whole};
use crate::modals::{Dismissal, ModalCheck, Spot, expired};
use crate::observation::At;
use crate::race::{First, first};
use crate::workspace::TabLoad;

pub const HELD_BUTTON: &str = "the mouse button is still down from drag --hold; move on with drag --to X,Y or --by DX,DY, or let go with drag --release";

const COVER_NAME_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InputRefusal {
    #[error("{HELD_BUTTON}")]
    HeldButton,
    #[error("no drag holds the button; start one with --from X,Y or a @REF")]
    NoDragHeld,
    #[error("{reference} is covered by the modal: {notice}")]
    Covered { reference: String, notice: String },
    #[error("{}", several_match(.role, .name, .candidates, *.has_more))]
    SeveralMatch {
        role: String,
        name: String,
        candidates: Vec<String>,
        has_more: bool,
    },
    #[error("{0}")]
    Obstructed(String),
    #[error("{0}")]
    HeldByDismissed(String),
    #[error("no dialog is open")]
    NoDialog,
    #[error(
        "answer the open dialog first: betake dialog accept --tab {0} or betake dialog dismiss --tab {0}"
    )]
    OpenDialog(TabId),
    #[error("only a prompt dialog takes text")]
    PromptOnly,
    #[error(
        "no input was sent because the page could not be read; try again, and reload if it fails again"
    )]
    BeforeVisibleInput,
    #[error("the browser stopped answering before any input was sent")]
    CrashedBeforeVisibleInput,
    #[error("action outcome is unknown; inspect page state before continuing")]
    UnknownOutcome,
    #[error("files holding betake's own state cannot be uploaded")]
    OwnState,
    #[error("{0}")]
    Look(String),
    #[error("image storage is unavailable")]
    ImageStorage,
}

fn several_match(role: &str, name: &str, candidates: &[String], has_more: bool) -> String {
    let more = if has_more { "more than " } else { "" };
    format!(
        "{more}{} {role} elements match --name {}; act on one ref: {}",
        candidates.len(),
        json_quoted(name, Escape::Controls),
        candidates.join("; ")
    )
}

impl InputRefusal {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::HeldButton
            | Self::NoDragHeld
            | Self::Obstructed(_)
            | Self::PromptOnly
            | Self::SeveralMatch { .. }
            | Self::Look(_) => ErrorCode::InvalidTarget,
            Self::Covered { .. } | Self::OpenDialog(_) => ErrorCode::CoveredByModal,
            Self::HeldByDismissed(_) => ErrorCode::StaleRef,
            Self::NoDialog => ErrorCode::NotFound,
            Self::BeforeVisibleInput => ErrorCode::ObservationFailed,
            Self::CrashedBeforeVisibleInput => ErrorCode::BrowserCrashed,
            Self::UnknownOutcome => ErrorCode::UnknownOutcome,
            Self::OwnState => ErrorCode::SensitiveInput,
            Self::ImageStorage => ErrorCode::UnsupportedOperation,
        }
    }

    pub const fn recovers(&self) -> bool {
        matches!(self, Self::BeforeVisibleInput | Self::UnknownOutcome)
    }

    pub fn in_a_crashed_browser(self) -> Self {
        match self {
            Self::BeforeVisibleInput => Self::CrashedBeforeVisibleInput,
            Self::HeldButton
            | Self::NoDragHeld
            | Self::Covered { .. }
            | Self::SeveralMatch { .. }
            | Self::Obstructed(_)
            | Self::HeldByDismissed(_)
            | Self::NoDialog
            | Self::OpenDialog(_)
            | Self::PromptOnly
            | Self::CrashedBeforeVisibleInput
            | Self::UnknownOutcome
            | Self::OwnState
            | Self::Look(_)
            | Self::ImageStorage => self,
        }
    }
}

pub struct Acting {
    deadline: Cell<Option<Deadline>>,
    changed: Notify,
    started: Cell<bool>,
    watched: RefCell<Vec<(EngineLink, RequestId)>>,
    pub collects: bool,
    pub operation: Option<Operation>,
    pub windows: RefCell<Vec<TabId>>,
    pub dismissed: RefCell<Vec<Object>>,
}

impl Acting {
    pub fn new(deadline: Option<Deadline>, collects: bool, operation: Option<Operation>) -> Self {
        Self {
            operation,
            deadline: Cell::new(deadline),
            changed: Notify::new(),
            started: Cell::new(false),
            watched: RefCell::new(Vec::new()),
            collects,
            windows: RefCell::new(Vec::new()),
            dismissed: RefCell::new(Vec::new()),
        }
    }

    pub fn deadline(&self) -> Option<Deadline> {
        self.deadline.get()
    }

    fn shift(&self, change: impl FnOnce(&mut Deadline)) {
        if let Some(mut deadline) = self.deadline.get() {
            change(&mut deadline);
            self.deadline.set(Some(deadline));
            self.changed.notify_waiters();
        }
    }

    pub fn mark_started(&self) {
        self.started.set(true);
    }

    pub fn started(&self) -> bool {
        self.started.get()
            || self
                .watched
                .borrow()
                .iter()
                .any(|(link, id)| link.with_mirrors(|mirrors| mirrors.input_visible(*id)))
    }

    fn watch(&self, link: &EngineLink, id: RequestId) {
        link.with_mirrors(|mirrors| mirrors.watch_input(id));
        self.watched.borrow_mut().push((link.clone(), id));
    }

    pub async fn expired(&self, clock: &Clock) {
        loop {
            let changed = self.changed.notified();
            let Some(deadline) = self.deadline.get() else {
                return std::future::pending().await;
            };
            let Some(at) = deadline.wake_at() else {
                changed.await;
                continue;
            };
            if let First::Left(()) = first(clock.sleep_until(at), changed).await
                && self.deadline.get().and_then(|current| current.wake_at()) == Some(at)
            {
                return;
            }
        }
    }
}

impl Drop for Acting {
    fn drop(&mut self) {
        for (link, id) in self.watched.get_mut().drain(..) {
            link.with_mirrors(|mirrors| mirrors.unwatch_input(id));
        }
    }
}

struct PausedDeadline<'a> {
    acting: &'a Acting,
    clock: &'a Clock,
}

impl<'a> PausedDeadline<'a> {
    fn hold(acting: &'a Acting, clock: &'a Clock) -> Self {
        acting.shift(|deadline| deadline.hold(clock));
        Self { acting, clock }
    }
}

impl Drop for PausedDeadline<'_> {
    fn drop(&mut self) {
        self.acting.shift(|deadline| deadline.resume(self.clock));
    }
}

pub struct Registered<'a> {
    broker: &'a Broker,
    session: SessionId,
    pub acting: Rc<Acting>,
    replaced: Option<Rc<Acting>>,
}

impl<'a> Registered<'a> {
    pub fn new(broker: &'a Broker, session: SessionId, acting: Acting) -> Self {
        let acting = Rc::new(acting);
        let replaced = broker
            .acting
            .borrow_mut()
            .insert(session, Rc::clone(&acting));
        Self {
            broker,
            session,
            acting,
            replaced,
        }
    }
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        let mut registered = self.broker.acting.borrow_mut();
        match self.replaced.take() {
            Some(replaced) => {
                registered.insert(self.session, replaced);
            }
            None => {
                registered.remove(&self.session);
            }
        }
    }
}

#[derive(Debug)]
pub struct InputLocks {
    signed_in: Semaphore,
    private: Semaphore,
}

impl Default for InputLocks {
    fn default() -> Self {
        Self {
            signed_in: Semaphore::new(1),
            private: Semaphore::new(1),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marked {
    Visible,
    Unmarked,
}

impl Broker {
    pub fn acting(&self, session: SessionId) -> Option<Rc<Acting>> {
        self.acting.borrow().get(&session).cloned()
    }

    pub fn current_deadline(&self, session: SessionId) -> Option<Deadline> {
        self.acting(session).and_then(|acting| acting.deadline())
    }

    pub async fn exclusive(
        &self,
        session: Option<SessionId>,
        link: &EngineLink,
        tab: TabId,
    ) -> Option<SemaphorePermit<'_>> {
        if !link.capabilities().contains(Capability::SerialInput) {
            return None;
        }
        let private = {
            let tabs = self.tabs.borrow();
            tabs.owner_of(tab)
                .is_some_and(|owner| !tabs.is_public(owner, tab))
        };
        let lock = if private {
            &self.input_locks.private
        } else {
            &self.input_locks.signed_in
        };
        let acting = session.and_then(|session| self.acting(session));
        let _paused = acting
            .as_deref()
            .filter(|acting| {
                acting
                    .deadline()
                    .is_some_and(|deadline| !deadline.is_paused())
            })
            .map(|acting| PausedDeadline::hold(acting, &self.clock));
        lock.acquire().await.ok()
    }

    pub async fn send_input<C: Call>(
        &self,
        session: SessionId,
        link: &EngineLink,
        tab: TabId,
        call: C,
        marked: Marked,
    ) -> Result<C::Output, EngineFailure> {
        let _turn = self.exclusive(Some(session), link, tab).await;
        let acting = self.acting(session);
        let deadline = acting.as_ref().and_then(|acting| acting.deadline());
        let sent = link.request(call, deadline.as_ref())?;
        if let (Marked::Visible, Some(acting)) = (marked, &acting) {
            acting.watch(link, sent.id());
        }
        Ok(sent.await?)
    }

    pub async fn within_acting<T>(
        &self,
        acting: &Acting,
        work: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        match first(work, acting.expired(&self.clock)).await {
            First::Left(done) => Some(done),
            First::Right(()) => None,
        }
    }
}

const CLICK_WATCH_PX: f64 = 24.0;
const POINTER_COORDINATE_LIMIT: f64 = 100_000.0;
const RELEASE_WATCH_MS: u64 = 1_500;
const SETTLE_POLL_MS: u64 = 100;
const REPLACEMENT_LISTING_LIMIT: usize = 20;
const VALUE_REPORTED_TYPES: [&str; 5] = ["date", "time", "datetime-local", "month", "week"];

#[derive(Default)]
struct Driven {
    frame: Option<Rc<LookFrame>>,
    start: Option<PagePoint>,
    scroll: Option<types::Scroll>,
    watched: Option<types::Bounds>,
    pixels: Option<Bytes>,
    nudged: bool,
    travel: Option<PagePoint>,
    replacement: Option<ElementTarget>,
}

#[derive(Default)]
struct Drove {
    baseline: Option<Baseline>,
    scrolled: Option<types::Scroll>,
    watched: Option<(types::Bounds, Bytes)>,
    nudged: bool,
    typed_value: Option<String>,
    typed_into_replacement: bool,
    typed_into: Option<Ref>,
}

struct Acted<'a> {
    spot: Spot<'a>,
    input: &'a Input,
    open: Option<Modal>,
    covering: Option<Object>,
    drove: RefCell<Drove>,
}

fn page_failed(failure: &RequestFailure) -> bool {
    matches!(
        failure,
        RequestFailure::Engine(
            EngineFailure::Unexpected
                | EngineFailure::Observation(_)
                | EngineFailure::Driver {
                    code: ErrorCode::BrowserCrashed,
                    cause: SanitizedCause::EnginePageFailure,
                    ..
                }
        )
    )
}

pub(crate) fn without_page_text(reference: &JsonString, failure: RequestFailure) -> RequestFailure {
    let RequestFailure::Engine(EngineFailure::Covered(cover)) = failure else {
        return failure;
    };
    InputRefusal::Obstructed(blind_cover_notice(&reference.to_string(), &cover)).into()
}

fn parsed_ref(reference: &JsonString) -> Option<Ref> {
    reference
        .to_utf8()
        .and_then(|reference| Ref::parse(&reference).ok())
}

fn viewport_watch() -> Result<types::Bounds, RequestFailure> {
    bounds(0.0, 0.0, POINTER_COORDINATE_LIMIT, POINTER_COORDINATE_LIMIT)
}

fn engine_target_of(
    target: &ElementTarget,
) -> Result<betake_adapter_protocol::ElementTarget, RequestFailure> {
    engine_target(target).ok_or_else(|| EngineFailure::Unexpected.into())
}

fn scroll_direction(way: ScrollWay) -> types::ScrollDirection {
    match way {
        ScrollWay::Up => types::ScrollDirection::Up,
        ScrollWay::Down => types::ScrollDirection::Down,
        ScrollWay::Left => types::ScrollDirection::Left,
        ScrollWay::Right => types::ScrollDirection::Right,
    }
}

fn matched(row: &FoundRow) -> Object {
    let mut shown = Object::new();
    for (key, value) in row.columns() {
        shown.insert(key, value.map_or(Value::Null, text));
    }
    shown
}

fn led_by(name: &str, value: Value, report: &Object) -> Object {
    let mut led = Object::new();
    led.insert(name, value);
    for (key, value) in report.iter() {
        led.insert(key.clone(), value.clone());
    }
    led
}

fn with_scroll(
    report: Object,
    scrolled: &types::Scroll,
    direction: ScrollWay,
    pixels: u64,
) -> (Object, bool) {
    let mut entry = Object::new();
    entry.insert("direction", text(direction.name()));
    entry.insert("moved", integer(scrolled.moved));
    if let Some(stop) = scrolled.stop {
        entry.insert("asked", integer(i64::try_from(pixels).unwrap_or(i64::MAX)));
        entry.insert("stop", text(stop.as_str()));
    }
    let mut shown = without(&report, &["no_effect"]);
    let moved = scrolled.moved > 0;
    if moved {
        shown.insert("changed", Value::Bool(true));
    }
    shown.insert("scroll", Value::Object(entry));
    (shown, moved)
}

impl Broker {
    pub async fn run_action<Drive, Driving>(
        &self,
        spot: Spot<'_>,
        reference: Option<&JsonString>,
        drive: Drive,
    ) -> Result<(), RequestFailure>
    where
        Drive: Fn(Option<ElementTarget>) -> Driving,
        Driving: Future<Output = Result<(), RequestFailure>>,
    {
        let driven = match reference {
            None => drive(None).await,
            Some(reference) => self.run_input_ref(spot, reference, &drive).await,
        };
        match driven {
            Err(failure) if page_failed(&failure) => {
                let started = self
                    .acting(spot.session)
                    .is_some_and(|acting| acting.started());
                Err(if started {
                    InputRefusal::UnknownOutcome.into()
                } else {
                    InputRefusal::BeforeVisibleInput.into()
                })
            }
            driven => driven,
        }
    }

    async fn run_input_ref<Drive, Driving>(
        &self,
        spot: Spot<'_>,
        reference: &JsonString,
        drive: &Drive,
    ) -> Result<(), RequestFailure>
    where
        Drive: Fn(Option<ElementTarget>) -> Driving,
        Driving: Future<Output = Result<(), RequestFailure>>,
    {
        let acting = self.acting(spot.session);
        let at = self.at_now(spot.session, spot.link, &acting);
        let Some(parsed) = parsed_ref(reference) else {
            return Err(RefRefusal::Unknown.into());
        };
        let resolved = self.with_refs(spot.session, |refs| refs.resolve(spot.tab, parsed));
        let scoped = match resolved {
            Ok(scoped) => scoped,
            Err(Unresolved::Refused(refusal)) => return Err(refusal.into()),
            Err(Unresolved::Superseded(superseded)) => {
                let now = self.current_ref_of(at, &superseded.search()).await?;
                return Err(superseded.refusal(now).into());
            }
        };
        let first = drive(Some(scoped.target().clone())).await;
        let stale = matches!(&first, Err(failure) if failure.code() == ErrorCode::StaleRef);
        let started = self
            .acting(spot.session)
            .is_some_and(|acting| acting.started());
        if !stale {
            return first;
        }
        if started {
            self.with_refs(spot.session, |refs| refs.expire(spot.tab, parsed));
            return first;
        }
        let replacing = self.with_refs(spot.session, |refs| {
            refs.stale_drive(scoped, StaleReplay::BeforeVisibleInput)
        });
        let Some(replacing) = replacing else {
            return Err(RefRefusal::Detached.into());
        };
        let survey = match self.spot_survey(spot, None).await {
            Ok(survey) => survey,
            Err(RequestFailure::Observation(_)) => {
                return Err(self
                    .with_refs(spot.session, |refs| refs.unobserved(replacing))
                    .into());
            }
            Err(failure) => {
                if failure.code() == ErrorCode::StaleRef {
                    self.with_refs(spot.session, |refs| refs.expire(spot.tab, parsed));
                }
                return Err(failure);
            }
        };
        let replaced = self.with_refs(spot.session, |refs| {
            refs.replace(replacing, survey, REPLACEMENT_LISTING_LIMIT)
        });
        match replaced {
            Ok(Replacement::Retry(retry)) => {
                let second = drive(Some(retry.target().clone())).await;
                if matches!(&second, Err(failure) if failure.code() == ErrorCode::StaleRef) {
                    self.with_refs(spot.session, |refs| refs.retry_stale(retry));
                }
                second
            }
            Ok(Replacement::Listing(listing)) => {
                let held = self
                    .held(at, listing.document(), &listing.targets())
                    .await?;
                Err(self
                    .with_refs(spot.session, |refs| refs.replacement_listed(listing, &held))
                    .into())
            }
            Err(refusal) => Err(refusal.into()),
        }
    }

    async fn uncovered(
        &self,
        acted: &Acted<'_>,
        reference: &JsonString,
        target: &ElementTarget,
    ) -> Result<(), RequestFailure> {
        let (Some(open), Some(covering)) = (&acted.open, &acted.covering) else {
            return Ok(());
        };
        if !self.modal_hides(acted.spot, open, target).await? {
            return Ok(());
        }
        Err(InputRefusal::Covered {
            reference: reference.to_string(),
            notice: modal_notice(covering).to_string_lossy(),
        }
        .into())
    }

    async fn typed_value(&self, spot: Spot<'_>, target: &ElementTarget) -> Option<String> {
        let inspected = self
            .spot_call(
                spot,
                ops::InspectElement {
                    tab_id: engine_tab(spot.tab),
                    target: engine_target(target)?,
                    kind: types::ElementInspectionKind::Value,
                    attribute_name: None,
                },
            )
            .await
            .ok()?;
        match inspected {
            types::ElementInspection::Value(found)
                if found
                    .input_type
                    .as_deref()
                    .is_some_and(|kind| VALUE_REPORTED_TYPES.contains(&kind)) =>
            {
                Some(found.value)
            }
            types::ElementInspection::Value(_)
            | types::ElementInspection::Text(_)
            | types::ElementInspection::Attribute(_)
            | types::ElementInspection::AttributeMissing(_) => None,
        }
    }

    async fn ref_now(
        &self,
        spot: Spot<'_>,
        target: &ElementTarget,
    ) -> Result<Option<Ref>, RequestFailure> {
        let acting = self.acting(spot.session);
        let at = self.at_now(spot.session, spot.link, &acting);
        match self
            .current_ref_of(at, &ElementSearch::of(spot.tab, target.clone()))
            .await
        {
            Ok(reference) => Ok(reference),
            Err(failure) if expired(&failure) => Err(failure),
            Err(_) => Ok(None),
        }
    }

    fn held_travel(&self, spot: Spot<'_>, driven: &Driven) -> Option<PagePoint> {
        let engine = engine_tab(spot.tab);
        let held = spot
            .link
            .with_mirrors(|mirrors| mirrors.held_pointer(&engine).map(page_point))?;
        if driven.travel.is_some() {
            return driven.travel;
        }
        let start = driven.start?;
        Some(PagePoint {
            x: held.x - start.x,
            y: held.y - start.y,
        })
    }

    async fn pixels_changed(
        &self,
        spot: Spot<'_>,
        area: types::Bounds,
        before: &Bytes,
        settle_ms: u64,
    ) -> Result<Option<bool>, RequestFailure> {
        let until = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(settle_ms));
        loop {
            let after = self.capture_pixels(spot, area.clone()).await?;
            let Some(after) = after else {
                return Ok(None);
            };
            if after != *before {
                return Ok(Some(true));
            }
            let now = self.clock.monotonic();
            if now >= until {
                return Ok(Some(false));
            }
            self.clock
                .sleep_until(now.saturating_add(Span::from_millis(SETTLE_POLL_MS)))
                .await;
        }
    }

    fn upload_file(&self, file: &WireUpload) -> Result<types::UploadFile, RequestFailure> {
        let path = std::path::PathBuf::from(String::from_utf16_lossy(file.path()));
        let protected = self
            .protected_paths
            .iter()
            .any(|root| is_within(&path, std::slice::from_ref(root)).unwrap_or(false));
        if protected {
            return Err(InputRefusal::OwnState.into());
        }
        Ok(types::UploadFile {
            name: String::from_utf16_lossy(file.name()),
            content: Bytes::copy_from_slice(file.content()),
        })
    }

    async fn send<C: Call>(&self, spot: Spot<'_>, call: C) -> Result<C::Output, RequestFailure> {
        Ok(self
            .send_input(spot.session, spot.link, spot.tab, call, Marked::Visible)
            .await?)
    }

    async fn drive_input(
        &self,
        acted: &Acted<'_>,
        target: Option<&ElementTarget>,
    ) -> Result<Driven, RequestFailure> {
        let spot = acted.spot;
        let key = (spot.session, spot.tab);
        let tab_id = || engine_tab(spot.tab);
        let engine = engine_tab(spot.tab);
        let held = spot
            .link
            .with_mirrors(|mirrors| mirrors.held_pointer(&engine).map(page_point));
        let public_ref = acted.input.reference().and_then(parsed_ref);
        let continuing = matches!(acted.input, Input::Drag(drag) if drag.reference.is_none() && drag.from_point.is_none());
        if held.is_some() && !continuing {
            return Err(InputRefusal::HeldButton.into());
        }
        if continuing && held.is_none() {
            return Err(InputRefusal::NoDragHeld.into());
        }
        let target_of = || target.map(engine_target_of).transpose();
        let required = || target_of()?.ok_or(RequestFailure::from(EngineFailure::Unexpected));
        match acted.input {
            Input::Drag(drag) if continuing => {
                let Some(held) = held else {
                    return Err(InputRefusal::NoDragHeld.into());
                };
                if drag.release {
                    let watch = viewport_watch()?;
                    let pixels = self
                        .send(
                            spot,
                            ops::ReleaseDrag {
                                tab_id: tab_id(),
                                watch: Some(watch.clone()),
                            },
                        )
                        .await?;
                    return Ok(Driven {
                        watched: Some(watch),
                        pixels,
                        ..Driven::default()
                    });
                }
                let Some(to_point) = drag.to_point else {
                    let by = drag.by.unwrap_or(ImageOffset { x: 0, y: 0 });
                    let (offset, nudged) = page_offset(self.latest_look_scale(key), by);
                    let start = whole(held);
                    self.send(
                        spot,
                        ops::DragHeld {
                            tab_id: tab_id(),
                            end: engine_point(PagePoint {
                                x: start.x + offset.x,
                                y: start.y + offset.y,
                            })?,
                            scroll: None,
                            hold: drag.hold,
                        },
                    )
                    .await?;
                    return Ok(Driven {
                        start: Some(held),
                        nudged,
                        ..Driven::default()
                    });
                };
                let page_look = self.look_frame(key, None, None)?;
                self.send(
                    spot,
                    ops::DragHeld {
                        tab_id: tab_id(),
                        end: engine_point(whole(image_point(&page_look, to_point)?))?,
                        scroll: Some(engine_point(page_look.scroll)?),
                        hold: drag.hold,
                    },
                )
                .await?;
                Ok(Driven {
                    frame: Some(page_look),
                    start: Some(held),
                    ..Driven::default()
                })
            }
            Input::Click { at, .. } => {
                let Some(target) = target else {
                    let page_look = self.look_frame(key, None, None)?;
                    let point = image_point(&page_look, at.ok_or(EngineFailure::Unexpected)?)?;
                    let watched = bounds(
                        point.x - CLICK_WATCH_PX,
                        point.y - CLICK_WATCH_PX,
                        2.0 * CLICK_WATCH_PX,
                        2.0 * CLICK_WATCH_PX,
                    )?;
                    let pixels = self
                        .send(
                            spot,
                            ops::ClickAt {
                                tab_id: tab_id(),
                                point: engine_point(point)?,
                                scroll: engine_point(page_look.scroll)?,
                                watch: Some(watched.clone()),
                            },
                        )
                        .await?;
                    return Ok(Driven {
                        frame: Some(page_look),
                        watched: Some(watched),
                        pixels,
                        ..Driven::default()
                    });
                };
                let Some(at) = at else {
                    self.send(
                        spot,
                        ops::Click {
                            tab_id: tab_id(),
                            target: engine_target_of(target)?,
                            point: None,
                        },
                    )
                    .await?;
                    return Ok(Driven::default());
                };
                let frame = self.look_frame(key, public_ref, Some(target))?;
                self.send(
                    spot,
                    ops::Click {
                        tab_id: tab_id(),
                        target: engine_target_of(target)?,
                        point: Some(engine_point(image_point(&frame, *at)?)?),
                    },
                )
                .await?;
                Ok(Driven {
                    frame: Some(frame),
                    ..Driven::default()
                })
            }
            Input::Drag(drag) => match target {
                None => {
                    let page_look = self.look_frame(key, None, None)?;
                    let from = drag.from_point.ok_or(EngineFailure::Unexpected)?;
                    let start = whole(image_point(&page_look, from)?);
                    let (end, nudged) = match drag.to_point {
                        None => {
                            let by = drag.by.unwrap_or(ImageOffset { x: 0, y: 0 });
                            let (offset, nudged) = page_offset(page_look.scale, by);
                            (
                                PagePoint {
                                    x: start.x + offset.x,
                                    y: start.y + offset.y,
                                },
                                nudged,
                            )
                        }
                        Some(to_point) => (whole(image_point(&page_look, to_point)?), false),
                    };
                    self.send(
                        spot,
                        ops::DragAt {
                            tab_id: tab_id(),
                            start: engine_point(start)?,
                            end: engine_point(end)?,
                            scroll: engine_point(page_look.scroll)?,
                            hold: drag.hold,
                        },
                    )
                    .await?;
                    Ok(Driven {
                        frame: Some(page_look),
                        start: Some(start),
                        nudged,
                        ..Driven::default()
                    })
                }
                Some(target) => {
                    let reference = public_ref.ok_or(RefRefusal::Unknown)?;
                    let source_frame = match drag.from_point {
                        None => None,
                        Some(_) => Some(self.look_frame(key, Some(reference), Some(target))?),
                    };
                    let source_point = match (&source_frame, drag.from_point) {
                        (Some(frame), Some(from)) => Some(engine_point(image_point(frame, from)?)?),
                        (Some(_) | None, None) | (None, Some(_)) => None,
                    };
                    let Some(destination_ref) = &drag.to_ref else {
                        let offset_frame = match source_frame {
                            Some(frame) => frame,
                            None => self.offset_frame(key, reference, target)?,
                        };
                        let by = drag.by.unwrap_or(ImageOffset { x: 0, y: 0 });
                        let (offset, nudged) = page_offset(offset_frame.scale, by);
                        self.send(
                            spot,
                            ops::Drag {
                                tab_id: tab_id(),
                                target: engine_target_of(target)?,
                                source_point,
                                destination: None,
                                destination_point: None,
                                offset: Some(engine_point(offset)?),
                                hold: drag.hold,
                            },
                        )
                        .await?;
                        return Ok(Driven {
                            frame: Some(offset_frame),
                            nudged,
                            travel: Some(offset),
                            ..Driven::default()
                        });
                    };
                    let destination_frame: RefCell<Option<Rc<LookFrame>>> = RefCell::new(None);
                    let acting = self.acting(spot.session);
                    let at = self.at_now(spot.session, spot.link, &acting);
                    let source = engine_target_of(target)?;
                    self.run_scoped_ref(at, spot.tab, destination_ref, |destination| {
                        let destination_frame = &destination_frame;
                        let source = source.clone();
                        let source_point = source_point.clone();
                        async move {
                            self.uncovered(acted, destination_ref, &destination).await?;
                            let destination_point = match drag.to_point {
                                None => None,
                                Some(to_point) => {
                                    let frame = self.look_frame(
                                        key,
                                        parsed_ref(destination_ref),
                                        Some(&destination),
                                    )?;
                                    let point = engine_point(image_point(&frame, to_point)?)?;
                                    *destination_frame.borrow_mut() = Some(frame);
                                    Some(point)
                                }
                            };
                            self.send(
                                spot,
                                ops::Drag {
                                    tab_id: engine_tab(spot.tab),
                                    target: source,
                                    source_point,
                                    destination: Some(engine_target_of(&destination)?),
                                    destination_point,
                                    offset: None,
                                    hold: drag.hold,
                                },
                            )
                            .await?;
                            Ok(())
                        }
                    })
                    .await?;
                    Ok(Driven {
                        frame: source_frame.or_else(|| destination_frame.into_inner()),
                        ..Driven::default()
                    })
                }
            },
            Input::Hover { .. } => {
                self.send(
                    spot,
                    ops::Hover {
                        tab_id: tab_id(),
                        target: required()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Check { .. } => {
                self.send(
                    spot,
                    ops::Check {
                        tab_id: tab_id(),
                        target: required()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Uncheck { .. } => {
                self.send(
                    spot,
                    ops::Uncheck {
                        tab_id: tab_id(),
                        target: required()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Fill { text, .. } => {
                let replacement = self
                    .send(
                        spot,
                        ops::Fill {
                            tab_id: tab_id(),
                            text: text.clone(),
                            target: required()?,
                        },
                    )
                    .await?;
                Ok(Driven {
                    replacement: replacement.and_then(observed_target),
                    ..Driven::default()
                })
            }
            Input::Type { text, .. } => {
                let replacement = self
                    .send(
                        spot,
                        ops::TypeText {
                            tab_id: tab_id(),
                            text: text.clone(),
                            target: required()?,
                        },
                    )
                    .await?;
                Ok(Driven {
                    replacement: replacement.and_then(observed_target),
                    ..Driven::default()
                })
            }
            Input::Press { key: pressed, .. } => {
                self.send(
                    spot,
                    ops::Press {
                        tab_id: tab_id(),
                        key: pressed.clone(),
                        target: target_of()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Select { value, .. } => {
                self.send(
                    spot,
                    ops::Select {
                        tab_id: tab_id(),
                        value: value.clone(),
                        target: required()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Upload { file, .. } => {
                let file = self.upload_file(file)?;
                self.send(
                    spot,
                    ops::Upload {
                        tab_id: tab_id(),
                        file,
                        target: required()?,
                    },
                )
                .await?;
                Ok(Driven::default())
            }
            Input::Scroll {
                direction, pixels, ..
            } => {
                let scroll = self
                    .send(
                        spot,
                        ops::Scroll {
                            tab_id: tab_id(),
                            direction: scroll_direction(*direction),
                            pixels: i64::try_from(*pixels).unwrap_or(i64::MAX),
                            target: target_of()?,
                        },
                    )
                    .await?;
                Ok(Driven {
                    scroll,
                    ..Driven::default()
                })
            }
        }
    }

    async fn obstructed(
        &self,
        spot: Spot<'_>,
        reference: &JsonString,
        cover: &types::Cover,
    ) -> InputRefusal {
        let shown = async {
            Ok(CoverRefs {
                cover: self.cover_ref(spot, Some(&cover.target)).await?,
                offered: self
                    .cover_ref(spot, offered(cover).map(|offer| offer.target))
                    .await?,
            })
        };
        let refs = self
            .bounded(spot.session, 2, shown)
            .await
            .unwrap_or_default();
        let secrets = self.secrets.borrow();
        InputRefusal::Obstructed(cover_notice(&reference.to_string(), cover, refs, |name| {
            clip_text(&secrets, name, COVER_NAME_CHARS)
        }))
    }

    async fn cover_ref(
        &self,
        spot: Spot<'_>,
        target: Option<&betake_adapter_protocol::ElementTarget>,
    ) -> Result<Option<Ref>, RequestFailure> {
        match target.cloned().and_then(observed_target) {
            Some(target) => self.ref_now(spot, &target).await,
            None => Ok(None),
        }
    }

    async fn drive(
        &self,
        acted: &Acted<'_>,
        target: Option<ElementTarget>,
    ) -> Result<(), RequestFailure> {
        let spot = acted.spot;
        let key = (spot.session, spot.tab);
        let public = acted.input.reference();
        if let (Some(target), Some(reference)) = (&target, public) {
            self.uncovered(acted, reference, target).await?;
            let taken = acted.drove.borrow_mut().baseline.take();
            if let (Some(baseline), Some(parsed)) = (taken.clone(), parsed_ref(reference)) {
                let measured = self.measure_changes(spot, baseline, parsed, target).await;
                acted.drove.borrow_mut().baseline = Some(measured);
            } else {
                acted.drove.borrow_mut().baseline = taken;
            }
        }
        let driven = match (self.drive_input(acted, target.as_ref()).await, public) {
            (Err(RequestFailure::Engine(EngineFailure::Covered(cover))), Some(reference)) => {
                return Err(self.obstructed(spot, reference, &cover).await.into());
            }
            (driven, _) => driven?,
        };
        let scale = driven
            .frame
            .as_ref()
            .map_or_else(|| self.latest_look_scale(key), |frame| frame.scale);
        let travel = self.held_travel(spot, &driven);
        {
            let mut drove = acted.drove.borrow_mut();
            if let Some(baseline) = drove.baseline.as_mut() {
                baseline.scale = scale;
                baseline.start = driven.start;
                baseline.travel = travel;
            }
            drove.scrolled = driven.scroll.clone();
            if let (Some(watched), Some(pixels)) = (&driven.watched, &driven.pixels) {
                drove.watched = Some((watched.clone(), pixels.clone()));
            }
            drove.nudged = driven.nudged;
        }
        let typed = driven.replacement.clone().or(target);
        if acted.input.reports_value()
            && let Some(typed) = &typed
        {
            let value = self.typed_value(spot, typed).await;
            acted.drove.borrow_mut().typed_value = value;
        }
        if let Some(replacement) = &driven.replacement {
            let now = self.ref_now(spot, replacement).await?;
            let mut drove = acted.drove.borrow_mut();
            drove.typed_into_replacement = true;
            drove.typed_into = now;
        }
        Ok(())
    }

    pub(crate) async fn drive_blind(
        &self,
        at: At<'_>,
        tab: TabId,
        input: &Input,
    ) -> Result<(), RequestFailure> {
        let spot = Spot {
            session: at.session,
            tab,
            link: at.link,
        };
        let acted = Acted {
            spot,
            input,
            open: None,
            covering: None,
            drove: RefCell::new(Drove::default()),
        };
        let acted = &acted;
        self.run_action(spot, None, |_| async move {
            match input.reference() {
                None => self.drive_input(acted, None).await.map(|_| ()),
                Some(reference) => self
                    .run_scoped_ref(at, tab, reference, |target| async move {
                        self.drive_input(acted, Some(&target)).await.map(|_| ())
                    })
                    .await
                    .map_err(|failure| without_page_text(reference, failure)),
            }
        })
        .await
    }

    pub async fn page_input(
        self: &Rc<Self>,
        session: SessionId,
        tab: Option<&JsonString>,
        input: &Input,
        link: &EngineLink,
    ) -> Result<Object, RequestFailure> {
        let deadline = self.current_deadline(session);
        let shown = self
            .resolve(session, tab, TabLoad::Restored, link, deadline.as_ref())
            .await?;
        let spot = Spot {
            session,
            tab: shown.id,
            link,
        };
        let public_ref = input.reference();
        let ref_target = public_ref.and_then(parsed_ref).and_then(|parsed| {
            self.with_refs(session, |refs| {
                refs.resolve(shown.id, parsed)
                    .ok()
                    .map(|scoped| scoped.target().clone())
            })
        });
        let modals = self
            .check_modals(spot, Dismissal::Dismiss, ref_target.as_ref())
            .await?;
        if let (Some(holding), Some(reference)) = (&modals.holding, public_ref) {
            if let Some(parsed) = parsed_ref(reference) {
                self.with_refs(session, |refs| refs.expire(shown.id, parsed));
            }
            return Err(InputRefusal::HeldByDismissed(
                dismissed_holder_notice(&describe_dismissed(holding)).to_string_lossy(),
            )
            .into());
        }
        self.act_on(spot, input, modals).await
    }

    pub async fn page_named_input(
        self: &Rc<Self>,
        at: At<'_>,
        tab: Option<&JsonString>,
        named: &NamedInput,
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
        let inspected = self.check_modals(spot, Dismissal::Keep, None).await?;
        let row = self
            .named_element(at, spot, &named.element, &inspected)
            .await?;
        let modals = if inspected.open.is_some() {
            let ref_target = self.with_refs(at.session, |refs| {
                refs.resolve(shown.id, row.reference)
                    .ok()
                    .map(|scoped| scoped.target().clone())
            });
            let modals = self
                .check_modals(spot, Dismissal::Dismiss, ref_target.as_ref())
                .await?;
            if let Some(holding) = &modals.holding {
                self.with_refs(at.session, |refs| refs.expire(shown.id, row.reference));
                return Err(InputRefusal::HeldByDismissed(
                    dismissed_holder_notice(&describe_dismissed(holding)).to_string_lossy(),
                )
                .into());
            }
            modals
        } else {
            inspected
        };
        let report = self.act_on(spot, &named.on(row.reference), modals).await?;
        Ok(led_by("matched", Value::Object(matched(&row)), &report))
    }

    async fn act_on(
        self: &Rc<Self>,
        spot: Spot<'_>,
        input: &Input,
        modals: ModalCheck,
    ) -> Result<Object, RequestFailure> {
        let key = (spot.session, spot.tab);
        let link = spot.link;
        let public_ref = input.reference();
        let covering = match &modals.open {
            None => None,
            Some(open) => {
                let close = self.modal_close_ref(spot, open).await?;
                Some(describe_modal(open, close))
            }
        };
        let releasing = matches!(input, Input::Drag(drag) if drag.release);
        let measure = match input {
            Input::Drag(drag) => drag.measure,
            Input::Click { .. }
            | Input::Hover { .. }
            | Input::Check { .. }
            | Input::Uncheck { .. }
            | Input::Fill { .. }
            | Input::Type { .. }
            | Input::Press { .. }
            | Input::Select { .. }
            | Input::Scroll { .. }
            | Input::Upload { .. } => None,
        };
        let measuring = self.measuring(spot, measure).await?;
        let baseline = self
            .begin_changes(
                spot,
                modals.open.clone(),
                Begun {
                    gesture: input.is_gesture() && !releasing,
                    drag: matches!(input, Input::Drag(_)) && !releasing,
                    hover: matches!(input, Input::Hover { .. }),
                },
            )
            .await;
        let acted = Acted {
            spot,
            input,
            open: modals.open.clone(),
            covering: covering.clone(),
            drove: RefCell::new(Drove {
                baseline: Some(baseline.clone()),
                ..Drove::default()
            }),
        };
        let act = self.run_action(spot, public_ref, |target| self.drive(&acted, target));
        let mut report = self
            .report_holding_dialogs(spot, act, || {
                acted.drove.borrow().baseline.clone().unwrap_or(baseline)
            })
            .await?;
        let drove = acted.drove.into_inner();
        if let (
            Some(scrolled),
            Input::Scroll {
                direction, pixels, ..
            },
        ) = (&drove.scrolled, input)
        {
            let (shown, moved) = with_scroll(report, scrolled, *direction, *pixels);
            if moved {
                self.page_look_scrolled(key);
            }
            report = shown;
        }
        if drove.nudged {
            report.insert("nudged", Value::Bool(true));
        }
        let engine = engine_tab(spot.tab);
        let held = link.with_mirrors(|mirrors| mirrors.held_pointer(&engine).is_some());
        if held {
            report.insert("holding", Value::Bool(true));
        }
        if matches!(input, Input::Drag(_)) {
            report = self.with_unchecked_release(key, held, report, releasing);
        }
        if let (Some(measuring), Some(measure)) = (measuring, measure)
            && !has_any(&report, &PAGE_LEFT_KEYS)
            && let Some(measured) = self.measured(spot, measure, measuring).await?
        {
            report.insert("measured", Value::Object(measured));
        }
        if let Some((watched, pixels)) = &drove.watched
            && !has_any(&report, &PAGE_LEFT_KEYS)
        {
            let settle = if releasing { RELEASE_WATCH_MS } else { 0 };
            if let Some(changed) = self
                .pixels_changed(spot, watched.clone(), pixels, settle)
                .await?
            {
                let name = if releasing {
                    "redrawn_on_release"
                } else {
                    "drawn_at_point"
                };
                report.insert(name, Value::Bool(changed));
            }
        }
        if let Some(value) = drove.typed_value {
            report.insert("value", text(value));
        }
        if drove.typed_into_replacement {
            report.insert("typed_into_replacement", Value::Bool(true));
        }
        if let Some(typed_into) = drove.typed_into {
            report.insert("typed_into", text(typed_into.to_string()));
        }
        if report.get("dialog").is_some()
            && let Some(covering) = covering
        {
            report.insert("modal", Value::Object(covering));
        }
        let Some(dismissed) = modals.dismissed_rows() else {
            return Ok(report);
        };
        Ok(led_by("modal_dismissed", dismissed, &report))
    }
}

#[cfg(test)]
mod tests;
