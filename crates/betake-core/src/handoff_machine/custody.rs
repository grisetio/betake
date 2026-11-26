use std::fmt;

use betake_protocol::{Integer, JsonString, Object, Value};
use thiserror::Error;

use super::report::{
    FallbackNote, HandoffStarted, Invocation, StillOpen, ViewEntry, ViewFallback, fallback_warning,
};
use super::viewers::{Arrival, Farewell, ViewerId, ViewerIdentity, Viewers};
use crate::error_code::ErrorCode;
use crate::handoff::message::{MAX_PATH_POINTS, NAMED_KEYS};
use crate::handoff_refusal::{HandoffError, RequestedTab};
use crate::ids::TabId;
use crate::time::{Monotonic, Span, UtcSecond, Wall};

pub const PERSON_ACTIVE: Span = Span::from_secs(5);

const PERSON_ACTIVE_SECONDS: u16 = 5;
const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
const HELD_BUTTON: &str = "the mouse button is still down from drag --hold; move on with drag \
                           --to X,Y or --by DX,DY, or let go with drag --release";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSeen {
    Seen,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffOutcome {
    TakenBack,
    TimedOut,
    Closed,
}

impl HandoffOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TakenBack => "taken_back",
            Self::TimedOut => "timed_out",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffPhase {
    Started,
    Ended(HandoffOutcome),
}

impl HandoffPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Ended(outcome) => outcome.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Journal(HandoffPhase),
    ArmTimer { at: Monotonic },
    OpenView,
    RevokeView,
    NoteSessionActivity,
    ForgetObservations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndedHandoff {
    TimedOut { view_fallback: Option<ViewFallback> },
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    TakenBack { view_fallback: Option<ViewFallback> },
    TimedOut { view_fallback: Option<ViewFallback> },
    Closed,
}

impl Ending {
    pub const fn outcome(self) -> HandoffOutcome {
        match self {
            Self::TakenBack { .. } => HandoffOutcome::TakenBack,
            Self::TimedOut { .. } => HandoffOutcome::TimedOut,
            Self::Closed => HandoffOutcome::Closed,
        }
    }

    pub const fn still_open(self) -> Option<(StillOpen, Option<ViewFallback>)> {
        match self {
            Self::TakenBack { view_fallback } => Some((StillOpen::TakenBack, view_fallback)),
            Self::TimedOut { view_fallback } => Some((StillOpen::TimedOut, view_fallback)),
            Self::Closed => None,
        }
    }

    const fn left_to_report(self) -> Option<EndedHandoff> {
        match self {
            Self::TakenBack { .. } => None,
            Self::TimedOut { view_fallback } => Some(EndedHandoff::TimedOut { view_fallback }),
            Self::Closed => Some(EndedHandoff::Closed),
        }
    }
}

impl From<EndedHandoff> for Ending {
    fn from(ended: EndedHandoff) -> Self {
        match ended {
            EndedHandoff::TimedOut { view_fallback } => Self::TimedOut { view_fallback },
            EndedHandoff::Closed => Self::Closed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndsAt {
    at: Wall,
    stamp: UtcSecond,
}

impl EndsAt {
    pub fn after(now: Wall, timeout: Span) -> Option<Self> {
        let timeout = i64::try_from(timeout.as_micros()).ok()?;
        let at = now.as_micros().checked_add(timeout)?;
        let stamp = UtcSecond::new(at.div_euclid(MICROS_PER_SECOND))?;
        Some(Self {
            at: Wall::from_micros(at),
            stamp,
        })
    }

    pub const fn stamp(self) -> UtcSecond {
        self.stamp
    }

    pub const fn from(self, now: Wall) -> EndingTime {
        let left = self.at.as_micros().saturating_sub(now.as_micros());
        let left = if left < 0 { 0 } else { left };
        EndingTime {
            stamp: self.stamp,
            minutes: left / MICROS_PER_MINUTE + (left % MICROS_PER_MINUTE != 0) as i64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndingTime {
    stamp: UtcSecond,
    minutes: i64,
}

impl fmt::Display for EndingTime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "at {}, in {} minute{}",
            self.stamp,
            self.minutes,
            if self.minutes == 1 { "" } else { "s" }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Activity {
    last_input: Option<Monotonic>,
    forwarding: bool,
}

impl Activity {
    pub const fn note_input(&mut self, now: Monotonic) {
        self.last_input = Some(now);
    }

    pub const fn forwarding_began(&mut self, now: Monotonic) {
        self.note_input(now);
        self.forwarding = true;
    }

    pub const fn forwarding_ended(&mut self, now: Monotonic) {
        self.forwarding = false;
        self.note_input(now);
    }

    pub fn active(&self, now: Monotonic) -> bool {
        self.forwarding
            || self
                .last_input
                .is_some_and(|at| now.saturating_since(at) < PERSON_ACTIVE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Open,
    Returning(HandoffOutcome),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub site: String,
    pub reason: String,
    pub now: Monotonic,
    pub ends_at: EndsAt,
    pub timeout: Span,
}

#[derive(Debug)]
pub struct Handoff {
    site: String,
    reason: String,
    ends_at: EndsAt,
    deadline: Monotonic,
    phase: Phase,
    viewers: Viewers,
    activity: Activity,
    fallback: Option<ViewFallback>,
    told_fallback: Option<ViewFallback>,
}

impl Handoff {
    pub const fn ends_at(&self) -> EndsAt {
        self.ends_at
    }

    pub const fn deadline(&self) -> Option<Monotonic> {
        match self.phase {
            Phase::Open => Some(self.deadline),
            Phase::Returning(_) => None,
        }
    }

    pub const fn ending(&self) -> Option<HandoffOutcome> {
        match self.phase {
            Phase::Open => None,
            Phase::Returning(outcome) => Some(outcome),
        }
    }

    pub const fn viewing(&self) -> bool {
        self.viewers.viewing()
    }

    pub fn viewer(&self) -> Option<ViewerId> {
        self.viewers.current()
    }

    pub const fn activity_mut(&mut self) -> &mut Activity {
        &mut self.activity
    }

    pub const fn view_fell_back(&mut self, fallback: ViewFallback) {
        self.fallback = Some(fallback);
    }

    pub fn viewer_arrives(
        &mut self,
        viewer: ViewerId,
        identity: Option<ViewerIdentity>,
    ) -> Arrival {
        match self.phase {
            Phase::Open => self.viewers.arrives(viewer, identity),
            Phase::Returning(_) => Arrival::Ending,
        }
    }

    pub fn farewell(&self, viewer: ViewerId) -> Farewell {
        self.ending()
            .map_or_else(|| self.viewers.farewell(viewer), Farewell::Ended)
    }

    pub fn viewer_closed(&mut self, viewer: ViewerId) {
        self.viewers.closed(viewer);
    }

    pub fn greeting(&self) -> Object {
        let mut keys = NAMED_KEYS;
        keys.sort_unstable();
        let mut greeting = Object::new();
        greeting.insert("type", text("handoff"));
        greeting.insert("site", text(&self.site));
        greeting.insert("reason", text(&self.reason));
        greeting.insert(
            "named_keys",
            Value::Array(keys.into_iter().map(text).collect()),
        );
        greeting.insert(
            "path_points",
            Value::Integer(Integer::from(MAX_PATH_POINTS as i64)),
        );
        greeting
    }

    pub fn report<'a>(
        &mut self,
        tab: TabId,
        current: bool,
        now: Wall,
        repeated: bool,
        entry: &'a ViewEntry,
    ) -> HandoffStarted<'a> {
        self.told_fallback = self.fallback.or(self.told_fallback);
        HandoffStarted {
            tab,
            current,
            ends_at: self.ends_at,
            now,
            viewing: self.viewing(),
            repeated,
            entry,
            fallback: self.fallback,
        }
    }

    const fn fallback_note(&mut self) -> FallbackNote {
        if self.fallback.is_some() {
            self.told_fallback = self.fallback;
        }
        FallbackNote(self.fallback)
    }

    fn end(&mut self, outcome: HandoffOutcome) -> Vec<Effect> {
        match self.phase {
            Phase::Open => {
                self.phase = Phase::Returning(outcome);
                vec![Effect::RevokeView]
            }
            Phase::Returning(_) => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StartRefusal {
    #[error("{0}")]
    ViewRefused(String),
    #[error("{HELD_BUTTON}")]
    PointerHeld,
}

impl StartRefusal {
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::ViewRefused(_) => ErrorCode::UnsupportedOperation,
            Self::PointerHeld => ErrorCode::InvalidTarget,
        }
    }
}

pub fn refuse_start(view_refusal: Option<&str>, pointer_held: bool) -> Result<(), StartRefusal> {
    match (view_refusal, pointer_held) {
        (Some(refusal), _) => Err(StartRefusal::ViewRefused(refusal.to_owned())),
        (None, true) => Err(StartRefusal::PointerHeld),
        (None, false) => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CommandRefusal {
    #[error(
        "tab {tab} is with the person until you take it back, or until its timeout ends the \
         handoff {ending}; if you have not yet given them its link, run handoff again for it, \
         then end your turn and wait for their reply in chat; take the tab back with \
         {take_back} only after they reply, and work in another tab meanwhile{note}"
    )]
    WithPerson {
        tab: TabId,
        ending: EndingTime,
        take_back: Invocation,
        note: FallbackNote,
    },
    #[error("{}", HandoffError::HandedBack)]
    HandedBack,
}

impl CommandRefusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::WithPerson { .. } => ErrorCode::TabHandedOver,
            Self::HandedBack => HandoffError::HandedBack.code(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TakeBackRefusal {
    #[error("{}{note}", HandoffError::PersonStillActive { tab: *tab, active_seconds: PERSON_ACTIVE_SECONDS })]
    PersonActive { tab: TabId, note: FallbackNote },
    #[error("{}", HandoffError::NothingToTakeBack { tab: tab.clone() })]
    NothingToTakeBack { tab: Option<RequestedTab> },
}

impl TakeBackRefusal {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::PersonActive { tab, .. } => HandoffError::PersonStillActive {
                tab: *tab,
                active_seconds: PERSON_ACTIVE_SECONDS,
            }
            .code(),
            Self::NothingToTakeBack { tab } => {
                HandoffError::NothingToTakeBack { tab: tab.clone() }.code()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeBack {
    Waits { effects: Vec<Effect> },
    Reports(Ending),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Returned {
    pub ending: Ending,
    pub effects: [Effect; 3],
}

#[derive(Debug)]
pub enum Custody {
    Agent {
        seen: PageSeen,
        ended: Option<EndedHandoff>,
    },
    Person(Box<Handoff>),
}

impl Default for Custody {
    fn default() -> Self {
        Self::Agent {
            seen: PageSeen::Seen,
            ended: None,
        }
    }
}

impl Custody {
    pub const fn handed_over(&self) -> Option<&Handoff> {
        match self {
            Self::Person(handoff) => Some(handoff),
            Self::Agent { .. } => None,
        }
    }

    pub const fn handed_over_mut(&mut self) -> Option<&mut Handoff> {
        match self {
            Self::Person(handoff) => Some(handoff),
            Self::Agent { .. } => None,
        }
    }

    pub const fn held(&self) -> bool {
        match self {
            Self::Person(_) | Self::Agent { ended: Some(_), .. } => true,
            Self::Agent { ended: None, .. } => false,
        }
    }

    pub fn hand_over(&mut self, start: Start) -> Option<[Effect; 3]> {
        match self {
            Self::Person(_) => None,
            Self::Agent { .. } => {
                let deadline = start.now.saturating_add(start.timeout);
                *self = Self::Person(Box::new(Handoff {
                    site: start.site,
                    reason: start.reason,
                    ends_at: start.ends_at,
                    deadline,
                    phase: Phase::Open,
                    viewers: Viewers::default(),
                    activity: Activity::default(),
                    fallback: None,
                    told_fallback: None,
                }));
                Some([
                    Effect::Journal(HandoffPhase::Started),
                    Effect::ArmTimer { at: deadline },
                    Effect::OpenView,
                ])
            }
        }
    }

    pub fn timeout(&mut self, now: Monotonic) -> Vec<Effect> {
        match self {
            Self::Person(handoff) if now >= handoff.deadline => {
                handoff.end(HandoffOutcome::TimedOut)
            }
            Self::Person(_) | Self::Agent { .. } => Vec::new(),
        }
    }

    pub fn close(&mut self) -> Vec<Effect> {
        match self {
            Self::Person(handoff) => handoff.end(HandoffOutcome::Closed),
            Self::Agent { ended, .. } => {
                if ended.is_some() {
                    *ended = Some(EndedHandoff::Closed);
                }
                Vec::new()
            }
        }
    }

    pub fn take_back(&mut self, tab: TabId, now: Monotonic) -> Result<TakeBack, TakeBackRefusal> {
        match self {
            Self::Person(handoff) => {
                if handoff.ending().is_none() && handoff.activity.active(now) {
                    return Err(TakeBackRefusal::PersonActive {
                        tab,
                        note: handoff.fallback_note(),
                    });
                }
                Ok(TakeBack::Waits {
                    effects: handoff.end(HandoffOutcome::TakenBack),
                })
            }
            Self::Agent { ended, .. } => ended
                .take()
                .map(|ended| TakeBack::Reports(ended.into()))
                .ok_or(TakeBackRefusal::NothingToTakeBack {
                    tab: Some(RequestedTab::Tab(tab)),
                }),
        }
    }

    pub fn returned(&mut self) -> Option<Returned> {
        let Self::Person(handoff) = self else {
            return None;
        };
        let view_fallback = handoff.fallback;
        let ending = match handoff.ending()? {
            HandoffOutcome::TakenBack => Ending::TakenBack { view_fallback },
            HandoffOutcome::TimedOut => Ending::TimedOut { view_fallback },
            HandoffOutcome::Closed => Ending::Closed,
        };
        *self = Self::Agent {
            seen: PageSeen::Changed,
            ended: ending.left_to_report(),
        };
        Some(Returned {
            ending,
            effects: [
                Effect::NoteSessionActivity,
                Effect::ForgetObservations,
                Effect::Journal(HandoffPhase::Ended(ending.outcome())),
            ],
        })
    }

    pub const fn forget_ended(&mut self) -> Option<EndedHandoff> {
        match self {
            Self::Agent { ended, .. } => ended.take(),
            Self::Person(_) => None,
        }
    }

    pub fn refuse_while_with_person(
        &mut self,
        tab: TabId,
        current: bool,
        now: Wall,
    ) -> Result<(), CommandRefusal> {
        match self {
            Self::Person(handoff) => Err(CommandRefusal::WithPerson {
                tab,
                ending: handoff.ends_at.from(now),
                take_back: Invocation::take_back(tab, current),
                note: handoff.fallback_note(),
            }),
            Self::Agent { .. } => Ok(()),
        }
    }

    pub const fn refuse_blind_action(&self) -> Result<(), CommandRefusal> {
        match self {
            Self::Agent {
                seen: PageSeen::Changed,
                ..
            } => Err(CommandRefusal::HandedBack),
            Self::Agent {
                seen: PageSeen::Seen,
                ..
            }
            | Self::Person(_) => Ok(()),
        }
    }

    pub const fn page_shown(&mut self) {
        match self {
            Self::Agent { seen, .. } => *seen = PageSeen::Seen,
            Self::Person(_) => {}
        }
    }

    pub fn fallback_warning(&mut self, tab: TabId) -> Option<Object> {
        let handoff = self.handed_over_mut()?;
        let fallback = handoff.fallback?;
        if handoff.ending().is_some() || handoff.told_fallback == Some(fallback) {
            return None;
        }
        handoff.told_fallback = Some(fallback);
        Some(fallback_warning(tab, fallback))
    }
}

pub fn take_back_target(
    requested: Option<&str>,
    current: Option<TabId>,
    held: &[TabId],
) -> Result<TabId, TakeBackRefusal> {
    match (requested.map(RequestedTab::parse), current, held) {
        (Some(RequestedTab::Tab(requested)), _, _) => Ok(requested),
        (Some(unparsed @ RequestedTab::Unparsed(_)), _, _) => {
            Err(TakeBackRefusal::NothingToTakeBack {
                tab: Some(unparsed),
            })
        }
        (None, Some(current), held) if held.contains(&current) => Ok(current),
        (None, _, [only]) => Ok(*only),
        (None, Some(current), _) => Ok(current),
        (None, None, _) => Err(TakeBackRefusal::NothingToTakeBack { tab: None }),
    }
}

fn text(value: &str) -> Value {
    Value::String(JsonString::from(value))
}
