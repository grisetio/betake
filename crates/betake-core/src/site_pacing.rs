mod breaker;
mod error;
mod page;
mod time;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU64;

pub use breaker::{
    BREAKER_INITIAL_COOLDOWN_SECONDS, BREAKER_MAX_COOLDOWN_SECONDS, BREAKER_RESET_SECONDS,
    BreakerLevel, BreakerPhase, Challenge, SiteBreaker,
};
pub use error::PacingError;
pub use page::{ChallengeOutcome, PageClass, opens_breaker};
use time::{Due, Reached};
pub use time::{Monotonic, Now, UnixSeconds, Wall};

pub const LOOPBACK_SITE: &str = "<loopback>";
pub const PRIVATE_SITE: &str = "<private>";
pub const UNPACED_SITES: [&str; 2] = [LOOPBACK_SITE, PRIVATE_SITE];
pub const PACING_GRACE_MS: u64 = 1;
pub const DEFAULT_SITE_PACING: SitePacing = SitePacing::new(2_000_000, 3);
pub const ACCOUNT_SITE_PACING: SitePacing = SitePacing::new(5_000_000, 2);
pub const ACCOUNT_TIER_SITES: [&str; 13] = [
    "amazon.com",
    "facebook.com",
    "github.com",
    "google.com",
    "instagram.com",
    "linkedin.com",
    "live.com",
    "microsoft.com",
    "microsoftonline.com",
    "reddit.com",
    "twitter.com",
    "x.com",
    "youtube.com",
];

const MILLIS_PER_SECOND_F64: f64 = 1_000.0;
const FIRST_HANDOFF_TURN: usize = 2;
const DUE_DEADLINE_TURN: usize = 3;
const MICROS_PER_SECOND_F64: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SitePacing {
    min_gap_micros: u64,
    burst: u32,
}

impl SitePacing {
    const fn new(min_gap_micros: u64, burst: u32) -> Self {
        Self {
            min_gap_micros,
            burst,
        }
    }

    pub fn min_gap_seconds(self) -> f64 {
        self.min_gap_micros as f64 / MICROS_PER_SECOND_F64
    }

    pub const fn burst(self) -> u32 {
        self.burst
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteAvailability {
    Ready,
    WaitUntil(Monotonic),
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Unpaced,
    Paced(Decision),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub ticket: Ticket,
    pub step: Step,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Go {
        waited_ms: Option<NonZeroU64>,
    },
    WaitUntil {
        start_at: Monotonic,
        give_up_at: Monotonic,
    },
    WaitForTurn {
        give_up_at: Monotonic,
    },
    Refuse {
        error: PacingError,
        waited_ms: Option<NonZeroU64>,
    },
    Withdrawn {
        waited_ms: Option<NonZeroU64>,
    },
}

#[derive(Debug, Clone, Copy)]
struct Arrival {
    ticket: Ticket,
    at: f64,
    held: bool,
    give_up: Due,
}

impl Arrival {
    fn waited_ms(self, time: f64) -> Option<NonZeroU64> {
        if !self.held {
            return None;
        }
        let waited = ((time - self.at) * MILLIS_PER_SECOND_F64).round_ties_even();
        NonZeroU64::new(waited as u64)
    }

    fn queued_before_gap(self, queued_before: Option<Ticket>) -> bool {
        queued_before.is_some_and(|last| self.ticket <= last)
    }

    fn waiting_for_turn(self) -> Step {
        Step::WaitForTurn {
            give_up_at: self.give_up.tick,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    updated: f64,
}

#[derive(Debug, Clone, Copy)]
enum Holder {
    Spacing {
        arrival: Arrival,
        start: Due,
        remaining: f64,
        queued_before: Option<Ticket>,
        handed: bool,
    },
    Navigating(Ticket),
}

impl Holder {
    fn waiting_until(arrival: Arrival, start: Due) -> Step {
        Step::WaitUntil {
            start_at: start.tick,
            give_up_at: arrival.give_up.tick,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Report {
    DeadlineOnHandedTurn,
    GapDeadline,
    DeadlineQueuedBeforeGap,
    DeadlineOnGapHandoff,
    Gap,
    DeadlineQueuedAfterGap,
    Handoff,
}

#[derive(Debug, Clone)]
enum Turn {
    Free,
    Taken {
        holder: Holder,
        queue: VecDeque<Arrival>,
    },
}

#[derive(Debug, Clone, Copy)]
struct Gate<'a> {
    site: &'a str,
    pacing: SitePacing,
    cooling: Option<SiteBreaker>,
    now: Monotonic,
    time: f64,
}

impl Gate<'_> {
    fn refusal(&self, error: PacingError, arrival: Arrival) -> Step {
        Step::Refuse {
            error,
            waited_ms: arrival.waited_ms(self.time),
        }
    }

    fn cooling_refusal(&self, arrival: Arrival) -> Option<Step> {
        self.cooling
            .map(|breaker| self.cooling_down(breaker, arrival))
    }

    fn cooling_down(&self, breaker: SiteBreaker, arrival: Arrival) -> Step {
        self.refusal(
            PacingError::CoolingDown {
                site: self.site.to_owned(),
                reopens_at: breaker.reopens_at(),
            },
            arrival,
        )
    }

    fn deadline_fires_first(
        &self,
        handoff: usize,
        arrival: Arrival,
        queued_before: Option<Ticket>,
    ) -> bool {
        if self.now < arrival.give_up.tick {
            return false;
        }
        let turn = FIRST_HANDOFF_TURN + handoff;
        turn > DUE_DEADLINE_TURN
            || (turn == DUE_DEADLINE_TURN && arrival.queued_before_gap(queued_before))
    }

    fn report(&self, handoff: usize, arrival: Arrival, queued_before: Option<Ticket>) -> Report {
        if self.now < arrival.give_up.tick {
            return Report::Handoff;
        }
        let turn = FIRST_HANDOFF_TURN + handoff;
        match (turn, arrival.queued_before_gap(queued_before)) {
            (DUE_DEADLINE_TURN, true) => Report::DeadlineOnHandedTurn,
            (_, true) => Report::DeadlineQueuedBeforeGap,
            (_, false) if turn == DUE_DEADLINE_TURN + 1 => Report::DeadlineOnGapHandoff,
            (_, false) => Report::DeadlineQueuedAfterGap,
        }
    }

    fn timeout(&self, arrival: Arrival) -> Step {
        self.refusal(
            PacingError::Timeout {
                site: self.site.to_owned(),
            },
            arrival,
        )
    }
}

#[derive(Debug, Clone)]
struct Lane {
    bucket: Bucket,
    turn: Turn,
}

impl Lane {
    fn new(pacing: SitePacing, time: f64) -> Self {
        Self {
            bucket: Bucket {
                tokens: f64::from(pacing.burst),
                updated: time,
            },
            turn: Turn::Free,
        }
    }

    fn acquire(
        &mut self,
        arrival: Arrival,
        queued_before: Option<Ticket>,
        gate: &Gate<'_>,
    ) -> Result<(Holder, Step), Step> {
        if let Some(refusal) = gate.cooling_refusal(arrival) {
            return Err(refusal);
        }
        let gap = gate.pacing.min_gap_seconds();
        let now = gate.time;
        let tokens = f64::from(gate.pacing.burst)
            .min(self.bucket.tokens + (now - self.bucket.updated) / gap);
        let (start_at, remaining) = if tokens >= 1.0 {
            (now, tokens - 1.0)
        } else {
            (now + (1.0 - tokens) * gap, 0.0)
        };
        if start_at > arrival.give_up.seconds {
            return Err(gate.timeout(arrival));
        }
        if start_at > now {
            let handed = arrival.held;
            let arrival = Arrival {
                held: true,
                ..arrival
            };
            let start = Due::after(start_at, gate.now);
            return Ok((
                Holder::Spacing {
                    arrival,
                    start,
                    remaining,
                    queued_before,
                    handed,
                },
                Holder::waiting_until(arrival, start),
            ));
        }
        Ok(self.start(arrival, start_at, remaining, gate.time))
    }

    fn start(
        &mut self,
        arrival: Arrival,
        start_at: f64,
        remaining: f64,
        time: f64,
    ) -> (Holder, Step) {
        self.bucket = Bucket {
            tokens: remaining,
            updated: start_at,
        };
        (
            Holder::Navigating(arrival.ticket),
            Step::Go {
                waited_ms: arrival.waited_ms(time),
            },
        )
    }

    fn pass_turn(&mut self, mut queue: VecDeque<Arrival>, gate: &Gate<'_>) -> Vec<Decision> {
        let mut decisions = Vec::new();
        while let Some(arrival) = queue.pop_front() {
            match self.acquire(arrival, queue.back().map(|queued| queued.ticket), gate) {
                Ok((holder, step)) => {
                    decisions.push(Decision {
                        ticket: arrival.ticket,
                        step,
                    });
                    self.turn = Turn::Taken { holder, queue };
                    return decisions;
                }
                Err(step) => decisions.push(Decision {
                    ticket: arrival.ticket,
                    step,
                }),
            }
        }
        self.turn = Turn::Free;
        decisions
    }

    fn wake(&mut self, ticket: Ticket, gate: &Gate<'_>) -> Vec<Decision> {
        let Turn::Taken {
            holder:
                Holder::Spacing {
                    arrival,
                    start,
                    remaining,
                    queued_before,
                    handed,
                },
            queue,
        } = &mut self.turn
        else {
            return Vec::new();
        };
        let (arrival, start, remaining, queued_before, handed) =
            (*arrival, *start, *remaining, *queued_before, *handed);
        if arrival.ticket != ticket {
            return Vec::new();
        }
        if gate.now < start.tick {
            return vec![Decision {
                ticket,
                step: Holder::waiting_until(arrival, start),
            }];
        }
        if let Some(breaker) = gate.cooling {
            let queue = std::mem::take(queue);
            self.turn = Turn::Free;
            let gap = if handed && gate.now >= arrival.give_up.tick {
                Report::GapDeadline
            } else {
                Report::Gap
            };
            let mut reports: Vec<(Report, Decision)> = std::iter::once((
                gap,
                Decision {
                    ticket,
                    step: gate.cooling_down(breaker, arrival),
                },
            ))
            .chain(queue.into_iter().enumerate().map(|(handoff, queued)| {
                let step = if gate.deadline_fires_first(handoff, queued, queued_before) {
                    gate.timeout(queued)
                } else {
                    gate.cooling_down(breaker, queued)
                };
                (
                    gate.report(handoff, queued, queued_before),
                    Decision {
                        ticket: queued.ticket,
                        step,
                    },
                )
            }))
            .collect();
            reports.sort_by_key(|(report, _)| *report);
            return reports.into_iter().map(|(_, decision)| decision).collect();
        }
        let (holder, step) = self.start(arrival, start.seconds, remaining, gate.time);
        if let Turn::Taken { holder: held, .. } = &mut self.turn {
            *held = holder;
        }
        vec![Decision { ticket, step }]
    }

    fn give_up(&mut self, ticket: Ticket, gate: &Gate<'_>) -> Vec<Decision> {
        let Turn::Taken { holder, queue } = &mut self.turn else {
            return Vec::new();
        };
        match holder {
            Holder::Spacing { arrival, start, .. }
                if arrival.ticket == ticket
                    || (gate.cooling.is_some() && gate.now >= start.tick) =>
            {
                let holding = arrival.ticket;
                self.wake(holding, gate)
            }
            Holder::Spacing { .. } | Holder::Navigating(_) => {
                let Some((index, arrival)) = queue
                    .iter()
                    .copied()
                    .enumerate()
                    .find(|(_, queued)| queued.ticket == ticket)
                else {
                    return Vec::new();
                };
                if gate.now < arrival.give_up.tick {
                    return vec![Decision {
                        ticket,
                        step: arrival.waiting_for_turn(),
                    }];
                }
                queue.remove(index);
                vec![Decision {
                    ticket,
                    step: gate.timeout(arrival),
                }]
            }
        }
    }

    fn pending(&self) -> Vec<Due> {
        let Turn::Taken { holder, queue } = &self.turn else {
            return Vec::new();
        };
        let spacing = match holder {
            Holder::Spacing { arrival, start, .. } => vec![*start, arrival.give_up],
            Holder::Navigating(_) => Vec::new(),
        };
        spacing
            .into_iter()
            .chain(queue.iter().map(|arrival| arrival.give_up))
            .collect()
    }

    fn finish(&mut self, ticket: Ticket, gate: &Gate<'_>) -> Vec<Decision> {
        let Turn::Taken { holder, queue } = &mut self.turn else {
            return Vec::new();
        };
        let left = match *holder {
            Holder::Navigating(holding) if holding == ticket => None,
            Holder::Spacing { arrival, .. } if arrival.ticket == ticket => Some(Decision {
                ticket,
                step: Step::Withdrawn {
                    waited_ms: arrival.waited_ms(gate.time),
                },
            }),
            Holder::Navigating(_) | Holder::Spacing { .. } => {
                let Some(index) = queue.iter().position(|queued| queued.ticket == ticket) else {
                    return Vec::new();
                };
                return queue
                    .remove(index)
                    .map(|arrival| Decision {
                        ticket,
                        step: Step::Withdrawn {
                            waited_ms: arrival.waited_ms(gate.time),
                        },
                    })
                    .into_iter()
                    .collect();
            }
        };
        let queue = std::mem::take(queue);
        left.into_iter()
            .chain(self.pass_turn(queue, gate))
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct SitePacer {
    account_sites: BTreeSet<String>,
    breakers: BTreeMap<String, SiteBreaker>,
    lanes: BTreeMap<String, Lane>,
    tickets: BTreeMap<Ticket, String>,
    issued: u64,
    reached: Reached,
}

impl SitePacer {
    pub fn new<I, S>(account_sites: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            account_sites: ACCOUNT_TIER_SITES
                .iter()
                .map(|site| (*site).to_owned())
                .chain(account_sites.into_iter().map(Into::into))
                .collect(),
            breakers: BTreeMap::new(),
            lanes: BTreeMap::new(),
            tickets: BTreeMap::new(),
            issued: 0,
            reached: Reached::default(),
        }
    }

    pub fn pacing_for(&self, site: &str) -> SitePacing {
        if self.account_sites.contains(site) {
            ACCOUNT_SITE_PACING
        } else {
            DEFAULT_SITE_PACING
        }
    }

    pub fn restore<I>(&mut self, breakers: I)
    where
        I: IntoIterator<Item = (String, SiteBreaker)>,
    {
        self.breakers = breakers.into_iter().collect();
    }

    fn fire_due(&mut self, now: Monotonic) {
        for due in self.lanes.values().flat_map(Lane::pending) {
            self.reached.reach(due, now);
        }
    }

    pub fn phase(&self, site: &str, wall: Wall) -> BreakerPhase {
        BreakerPhase::of(self.breakers.get(site).copied(), wall.ceil_seconds())
    }

    pub fn challenged(&mut self, site: &str, wall: Wall) -> Challenge {
        let challenge = self.phase(site, wall).challenged(wall.ceil_seconds());
        if let Challenge::Opened(breaker) = challenge {
            self.breakers.insert(site.to_owned(), breaker);
        }
        challenge
    }

    pub fn ensure_open(&self, site: &str, wall: Wall) -> Result<(), PacingError> {
        match self.phase(site, wall).cooling() {
            Some(breaker) => Err(PacingError::CoolingDown {
                site: site.to_owned(),
                reopens_at: breaker.reopens_at(),
            }),
            None => Ok(()),
        }
    }

    pub fn open_cooldowns(&self, wall: Wall) -> Vec<(&str, SiteBreaker)> {
        let now = wall.ceil_seconds();
        self.breakers
            .iter()
            .filter_map(|(site, breaker)| {
                BreakerPhase::of(Some(*breaker), now)
                    .cooling()
                    .map(|cooling| (site.as_str(), cooling))
            })
            .collect()
    }

    pub fn availability(&self, site: &str, now: Now) -> Result<SiteAvailability, PacingError> {
        self.ensure_open(site, now.wall)?;
        if UNPACED_SITES.contains(&site) {
            return Ok(SiteAvailability::Ready);
        }
        let Some(lane) = self.lanes.get(site) else {
            return Ok(SiteAvailability::Ready);
        };
        if matches!(lane.turn, Turn::Taken { .. }) {
            return Ok(SiteAvailability::Busy);
        }
        let pacing = self.pacing_for(site);
        let gap = pacing.min_gap_seconds();
        let time = self.reached.time(now.monotonic);
        let tokens =
            f64::from(pacing.burst).min(lane.bucket.tokens + (time - lane.bucket.updated) / gap);
        if tokens >= 1.0 {
            return Ok(SiteAvailability::Ready);
        }
        let start_at = time + (1.0 - tokens) * gap;
        let due = Due::after(start_at, now.monotonic);
        let wake = if due.tick.seconds() < start_at {
            Monotonic::from_micros(due.tick.as_micros().saturating_add(1))
        } else {
            due.tick
        };
        Ok(SiteAvailability::WaitUntil(wake))
    }

    pub fn navigate(
        &mut self,
        site: &str,
        timeout_ms: u64,
        now: Now,
    ) -> Result<Admission, PacingError> {
        self.ensure_open(site, now.wall)?;
        if UNPACED_SITES.contains(&site) {
            return Ok(Admission::Unpaced);
        }
        self.issued += 1;
        let ticket = Ticket(self.issued);
        let pacing = self.pacing_for(site);
        let time = self.reached.time(now.monotonic);
        let gate = Gate {
            site,
            pacing,
            cooling: self.phase(site, now.wall).cooling(),
            now: now.monotonic,
            time,
        };
        let budget_ms = timeout_ms.saturating_sub(PACING_GRACE_MS).max(1);
        let lane = self
            .lanes
            .entry(site.to_owned())
            .or_insert_with(|| Lane::new(pacing, time));
        let arrival = Arrival {
            ticket,
            at: time,
            held: matches!(lane.turn, Turn::Taken { .. }),
            give_up: Due::after(
                time + budget_ms as f64 / MILLIS_PER_SECOND_F64,
                now.monotonic,
            ),
        };
        let step = match &mut lane.turn {
            Turn::Taken { queue, .. } => {
                queue.push_back(arrival);
                arrival.waiting_for_turn()
            }
            Turn::Free => match lane.acquire(arrival, None, &gate) {
                Ok((holder, step)) => {
                    lane.turn = Turn::Taken {
                        holder,
                        queue: VecDeque::new(),
                    };
                    step
                }
                Err(step) => step,
            },
        };
        if !matches!(step, Step::Refuse { .. }) {
            self.tickets.insert(ticket, site.to_owned());
        }
        Ok(Admission::Paced(Decision { ticket, step }))
    }

    pub fn wake(&mut self, ticket: Ticket, now: Now) -> Vec<Decision> {
        self.fire_due(now.monotonic);
        self.on_lane(ticket, now, Lane::wake)
    }

    pub fn give_up(&mut self, ticket: Ticket, now: Now) -> Vec<Decision> {
        self.fire_due(now.monotonic);
        self.on_lane(ticket, now, Lane::give_up)
    }

    pub fn site_of(&self, ticket: Ticket) -> Option<&str> {
        self.tickets.get(&ticket).map(String::as_str)
    }

    pub fn finish(&mut self, ticket: Ticket, now: Now) -> Vec<Decision> {
        let decisions = self.on_lane(ticket, now, Lane::finish);
        self.tickets.remove(&ticket);
        decisions
    }

    fn on_lane(
        &mut self,
        ticket: Ticket,
        now: Now,
        act: fn(&mut Lane, Ticket, &Gate<'_>) -> Vec<Decision>,
    ) -> Vec<Decision> {
        let Some(site) = self.tickets.get(&ticket).cloned() else {
            return Vec::new();
        };
        let time = self.reached.time(now.monotonic);
        let gate = Gate {
            site: &site,
            pacing: self.pacing_for(&site),
            cooling: self.phase(&site, now.wall).cooling(),
            now: now.monotonic,
            time,
        };
        let Some(lane) = self.lanes.get_mut(&site) else {
            return Vec::new();
        };
        let decisions = act(lane, ticket, &gate);
        for decision in &decisions {
            if matches!(decision.step, Step::Refuse { .. } | Step::Withdrawn { .. }) {
                self.tickets.remove(&decision.ticket);
            }
        }
        decisions
    }
}
