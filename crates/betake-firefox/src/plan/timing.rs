use std::borrow::Borrow;

use super::clock::Clock;
use super::draws::Draws;
use super::geometry::Point;
use super::key::{Key, Keyboard};
use super::pace::{KEY_GAP, PLAN_ADMIT_FACTOR, PLAN_ADMIT_MARGIN_MS};
use super::steps::{Plan, StepKind};

pub const PASTE_SETTLE_MS: f64 = 2000.0;
pub const DOUBLE_CLICK_SECONDS: f64 = 0.5;
pub const DOUBLE_CLICK_JITTER_SECONDS: (f64, f64) = (0.05, 0.3);
pub const DOUBLE_CLICK_RADIUS_PX: f64 = 12.0;
pub const TARGET_READY_GRACE_MS: f64 = 3000.0;
pub const TYPED_BUDGET_SHARE: f64 = 0.5;

pub fn admitted_ms(plan: &Plan) -> f64 {
    let pastes = plan.last(StepKind::Clear).is_some();
    let paste = if pastes { PASTE_SETTLE_MS } else { 0.0 };
    plan.elapsed_ms() * PLAN_ADMIT_FACTOR + PLAN_ADMIT_MARGIN_MS + paste
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LastPress {
    pub at: f64,
    pub point: Point,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PressSpacing {
    last: Option<LastPress>,
}

impl PressSpacing {
    pub const fn last(&self) -> Option<LastPress> {
        self.last
    }

    pub fn space<C: Clock + ?Sized, D: Draws + ?Sized>(
        &self,
        plan: &mut Plan,
        clock: &C,
        draws: &mut D,
    ) {
        let Some((down_at, down)) = plan
            .last(StepKind::Down)
            .and_then(|step| Some((step.at, step.action.point()?)))
        else {
            return;
        };
        let Some(pressed) = self.last else {
            return;
        };
        if (down.x - pressed.point.x).hypot(down.y - pressed.point.y) > DOUBLE_CLICK_RADIUS_PX {
            return;
        }
        let earliest = pressed.at
            + DOUBLE_CLICK_SECONDS
            + draws.uniform(DOUBLE_CLICK_JITTER_SECONDS.0, DOUBLE_CLICK_JITTER_SECONDS.1);
        let delay = earliest - (clock.seconds() + down_at / 1000.0);
        if delay > 0.0 {
            plan.shift(delay);
        }
    }

    pub fn record<C: Clock + ?Sized>(&mut self, plan: &Plan, clock: &C) {
        let Some((up_at, point)) = plan
            .last(StepKind::Up)
            .and_then(|step| Some((step.at, step.action.point()?)))
        else {
            return;
        };
        let trailing = (plan.elapsed_ms() - up_at) / 1000.0;
        self.last = Some(LastPress {
            at: clock.seconds() - trailing.max(0.0),
            point,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraceFailure {
    DeadlineExpired,
    Unready(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReadyGrace {
    ends_at: f64,
    short: bool,
    reason: Option<String>,
    seen: Vec<String>,
}

impl ReadyGrace {
    pub fn begin<C: Clock + ?Sized>(clock: &C, remaining_ms: f64) -> Self {
        let mut grace = Self {
            ends_at: 0.0,
            short: false,
            reason: None,
            seen: Vec::new(),
        };
        grace.restart(clock, remaining_ms);
        grace
    }

    fn restart<C: Clock + ?Sized>(&mut self, clock: &C, remaining_ms: f64) {
        let remaining = remaining_ms / 1000.0;
        let grace = TARGET_READY_GRACE_MS / 1000.0;
        self.short = remaining < grace;
        self.ends_at = clock.seconds() + remaining.min(grace);
    }

    pub const fn ends_at(&self) -> f64 {
        self.ends_at
    }

    pub const fn short(&self) -> bool {
        self.short
    }

    pub fn note<C: Clock + ?Sized>(
        &mut self,
        kind: Option<&str>,
        reason: Option<&str>,
        clock: &C,
        remaining_ms: f64,
    ) {
        self.reason = reason.map(str::to_owned);
        let Some(kind) = kind else {
            return;
        };
        if self.seen.iter().any(|seen| seen == kind) {
            return;
        }
        if !self.seen.is_empty() {
            self.restart(clock, remaining_ms);
        }
        self.seen.push(kind.to_owned());
    }

    pub fn expired<C: Clock + ?Sized>(&self, clock: &C) -> bool {
        clock.seconds() >= self.ends_at
    }

    pub fn failure(&self) -> GraceFailure {
        match &self.reason {
            Some(reason) if !self.short => GraceFailure::Unready(reason.clone()),
            Some(_) | None => GraceFailure::DeadlineExpired,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stroke {
    Character(char),
    Chord(Vec<Key>),
}

pub struct PacedPlans<I> {
    strokes: I,
    plan: Plan,
    budget_ms: f64,
}

impl<I> PacedPlans<I>
where
    I: Iterator,
    I::Item: Borrow<Stroke>,
{
    pub fn new<S>(strokes: S, first: Plan, budget_ms: f64) -> Self
    where
        S: IntoIterator<IntoIter = I>,
    {
        Self {
            strokes: strokes.into_iter(),
            plan: first,
            budget_ms,
        }
    }

    pub fn next_plan<K: Keyboard + ?Sized, D: Draws + ?Sized>(
        &mut self,
        keyboard: &K,
        draws: &mut D,
    ) -> Option<Plan> {
        for stroke in self.strokes.by_ref() {
            if !self.plan.is_empty() {
                self.plan.wait(KEY_GAP.sample(draws));
            }
            match stroke.borrow() {
                Stroke::Character(character) => self.plan.character(*character, keyboard, draws),
                Stroke::Chord(keys) => self.plan.chord(keys, draws),
            }
            if admitted_ms(&self.plan) >= self.budget_ms {
                return Some(std::mem::take(&mut self.plan));
            }
        }
        (!self.plan.is_empty()).then(|| std::mem::take(&mut self.plan))
    }
}
