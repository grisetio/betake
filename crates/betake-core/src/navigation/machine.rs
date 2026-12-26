use std::marker::PhantomData;
use std::num::NonZeroU64;

use betake_classifier::{
    CONTENT_RULES, ChallengeKind, ChallengeOutcome, Classification, PageClass, PageSignals,
    RuleName, Zone,
};

use crate::deadline::Deadline;
use crate::ids::TabId;
use crate::site_pacing::{
    Admission, Challenge, Decision, PacingError, SiteBreaker, Step, Ticket, UnixSeconds,
};
use crate::site_refusal::SiteRefusal;
use crate::time::{Monotonic, UtcSecond};

use super::clock::{Moment, earliest, engine_timeout_ms, from_pacer, tick_due};
use super::loads::{ChallengeResolution, PageLoad};
use super::{
    Answer, Ask, CallId, Effect, Ending, Event, Fault, Page, Progress, Reached, Route, Settled,
    Stepped, World,
};

pub const CHALLENGE_WAIT_SECONDS: f64 = 20.0;
pub const CONSENT_WALL_WAIT_SECONDS: f64 = 10.0;
pub const CHALLENGE_POLL_SECONDS: f64 = 0.25;
pub const CHALLENGE_READ_BUDGET_SECONDS: f64 = 1.0;
pub const CHALLENGE_DEADLINE_RESERVE_MS: u64 = 500;
pub const SETTLE_QUIET_MS: u64 = 150;
pub const SETTLE_CEILING_MS: u64 = 2_000;
const MILLIS_PER_SECOND: f64 = 1_000.0;

#[derive(Debug, Clone)]
struct Turn {
    ticket: Ticket,
    site: String,
}

#[derive(Debug, Clone)]
struct Visit {
    tab: TabId,
    page: Page,
    walled: bool,
}

#[derive(Debug, Clone)]
struct Watch {
    url: String,
    strongest: Classification,
    give_up_at: f64,
    clicked: bool,
}

#[derive(Debug, Clone)]
enum Purpose {
    Landing { load: Option<PageLoad> },
    Wall { give_up_at: f64 },
    Challenge(Watch),
}

#[derive(Debug, Clone)]
struct Arrival {
    tab: TabId,
    page: Page,
    refusal: Option<SiteRefusal>,
}

#[derive(Debug, Clone)]
enum State {
    Queued {
        start_at: Option<Monotonic>,
        give_up_at: Monotonic,
    },
    OpeningTab {
        call: CallId,
    },
    Navigating {
        call: CallId,
        tab: TabId,
    },
    Reading {
        call: CallId,
        until: Monotonic,
        visit: Visit,
        purpose: Purpose,
    },
    WallSleeping {
        wake_at: Monotonic,
        give_up_at: f64,
        visit: Visit,
    },
    ChallengeUrl {
        call: CallId,
        visit: Visit,
        landing: Classification,
    },
    Clicking {
        call: CallId,
        visit: Visit,
        watch: Watch,
    },
    ChallengeSleeping {
        wake_at: Monotonic,
        visit: Visit,
        watch: Watch,
    },
    RereadingUrl {
        call: CallId,
        tab: TabId,
        refusal: Option<SiteRefusal>,
    },
    RereadingTitle {
        call: CallId,
        tab: TabId,
        url: String,
        refusal: Option<SiteRefusal>,
    },
    Settling {
        call: CallId,
        arrival: Arrival,
    },
    Recording {
        call: CallId,
        arrival: Arrival,
    },
    ShowingFile {
        call: CallId,
        arrival: Arrival,
    },
}

impl State {
    const fn outstanding(&self) -> Option<CallId> {
        match self {
            Self::Queued { .. } | Self::WallSleeping { .. } | Self::ChallengeSleeping { .. } => {
                None
            }
            Self::OpeningTab { call }
            | Self::Navigating { call, .. }
            | Self::Reading { call, .. }
            | Self::ChallengeUrl { call, .. }
            | Self::Clicking { call, .. }
            | Self::RereadingUrl { call, .. }
            | Self::RereadingTitle { call, .. }
            | Self::Settling { call, .. }
            | Self::Recording { call, .. }
            | Self::ShowingFile { call, .. } => Some(*call),
        }
    }

    fn wake_at(&self) -> Option<Monotonic> {
        match self {
            Self::Queued {
                start_at,
                give_up_at,
            } => earliest([*start_at, Some(*give_up_at)]),
            Self::Reading { until, .. } => Some(*until),
            Self::WallSleeping { wake_at, .. } | Self::ChallengeSleeping { wake_at, .. } => {
                Some(*wake_at)
            }
            Self::OpeningTab { .. }
            | Self::Navigating { .. }
            | Self::ChallengeUrl { .. }
            | Self::Clicking { .. }
            | Self::RereadingUrl { .. }
            | Self::RereadingTitle { .. }
            | Self::Settling { .. }
            | Self::Recording { .. }
            | Self::ShowingFile { .. } => None,
        }
    }
}

struct Run<'a, 'w> {
    now: Moment,
    world: &'a mut World<'w>,
    effects: Vec<Effect>,
}

#[derive(Debug, Clone)]
struct Journey {
    route: Route,
    deadline: Option<Deadline>,
    turn: Option<Turn>,
    calls: u64,
}

#[derive(Debug, Clone)]
pub struct Navigation<E, F> {
    journey: Journey,
    state: State,
    answers: PhantomData<fn() -> (E, F)>,
}

fn is_consent_wall(classification: &Classification) -> bool {
    classification.page_class == PageClass::Consent
        && classification.rule.is_some_and(|name| {
            CONTENT_RULES.iter().any(|rule| {
                rule.name == name
                    && rule.page_class == Some(PageClass::Consent)
                    && rule.zone == Zone::Url
            })
        })
}

fn is_frame_rule(name: RuleName) -> bool {
    CONTENT_RULES
        .iter()
        .any(|rule| rule.name == name && rule.zone == Zone::Frame)
}

const fn is_waitable(kind: Option<ChallengeKind>) -> bool {
    match kind {
        Some(ChallengeKind::Automatic | ChallengeKind::Checkbox) => true,
        Some(ChallengeKind::Puzzle) | None => false,
    }
}

const fn clears_challenge(page_class: PageClass) -> bool {
    match page_class {
        PageClass::Ok | PageClass::Consent | PageClass::Verification | PageClass::Error => true,
        PageClass::Challenge | PageClass::Blocked | PageClass::Unclassified => false,
    }
}

const fn refusal_kind(kind: Option<ChallengeKind>) -> crate::challenge_kind::ChallengeKind {
    match kind {
        Some(ChallengeKind::Automatic) => crate::challenge_kind::ChallengeKind::Automatic,
        Some(ChallengeKind::Checkbox) => crate::challenge_kind::ChallengeKind::Checkbox,
        Some(ChallengeKind::Puzzle) | None => crate::challenge_kind::ChallengeKind::Puzzle,
    }
}

fn reopen_time(reopens_at: UnixSeconds) -> Result<UtcSecond, Fault> {
    UtcSecond::new(reopens_at.get()).ok_or(Fault::ReopenTimeOutOfRange)
}

fn pacing_refusal(error: PacingError) -> Result<SiteRefusal, Fault> {
    Ok(match error {
        PacingError::CoolingDown { site, reopens_at } => SiteRefusal::CoolingDown {
            site,
            reopens_at: reopen_time(reopens_at)?,
            caused_by_this_load: false,
        },
        PacingError::CooledByThisLoad { site, reopens_at } => SiteRefusal::CoolingDown {
            site,
            reopens_at: reopen_time(reopens_at)?,
            caused_by_this_load: true,
        },
        PacingError::Blocked { site, reopens_at } => SiteRefusal::Blocked {
            site,
            reopens_at: reopen_time(reopens_at)?,
        },
        PacingError::Timeout { site } => SiteRefusal::PacingTimeout { site },
    })
}

fn refused<E, F>(error: PacingError) -> Progress<E, F> {
    Progress::Ended(match pacing_refusal(error) {
        Ok(refusal) => Ending::Refused(refusal),
        Err(fault) => Ending::Broken(fault),
    })
}

enum Interstitial<'a> {
    Blocked,
    Challenge(&'a Classification),
}

impl World<'_> {
    fn classify_with_load(
        &self,
        signals: &mut PageSignals,
        load: Option<&PageLoad>,
    ) -> Classification {
        if let Some(load) = load {
            let (Some(shown), Some(loaded)) = (
                self.classifier.document_key(&signals.url),
                self.classifier.document_key(&load.url),
            ) else {
                return Classification::unclassified();
            };
            if shown == loaded {
                signals.status = load.status;
            }
        }
        self.classifier.classify(signals)
    }

    fn refuse(
        &mut self,
        interstitial: Interstitial<'_>,
        site: &str,
        now: Moment,
        save: impl FnOnce(SiteBreaker),
    ) -> Result<SiteRefusal, Fault> {
        let challenge = self.pacer.challenged(site, now.pacer_wall());
        if let Challenge::Opened(breaker) = challenge {
            save(breaker);
        }
        let reopens_at = reopen_time(challenge.breaker().reopens_at())?;
        let site = site.to_owned();
        Ok(match interstitial {
            Interstitial::Blocked => SiteRefusal::Blocked { site, reopens_at },
            Interstitial::Challenge(classification) => SiteRefusal::ChallengeNeedsHuman {
                vendor: classification
                    .vendor
                    .map(|vendor| vendor.as_str().to_owned()),
                kind: refusal_kind(classification.challenge_kind),
                site,
                reopens_at,
            },
        })
    }

    pub fn reading_refusal(
        &mut self,
        tab: TabId,
        mut signals: PageSignals,
        now: Moment,
        save: impl FnOnce(&str, SiteBreaker),
    ) -> Result<Option<SiteRefusal>, Fault> {
        let Some(site) = self.classifier.registrable_site(&signals.url) else {
            return Ok(None);
        };
        let site = site.as_str();
        let classification = self.classify_with_load(&mut signals, self.loads.latest(tab));
        let interstitial = match classification.page_class {
            PageClass::Challenge => Interstitial::Challenge(&classification),
            PageClass::Blocked => Interstitial::Blocked,
            PageClass::Ok
            | PageClass::Consent
            | PageClass::Verification
            | PageClass::Error
            | PageClass::Unclassified => {
                return Ok(self.classifier.requires_sign_in(&signals).then(|| {
                    SiteRefusal::SignInRequired {
                        site: site.to_owned(),
                    }
                }));
            }
        };
        self.refuse(interstitial, site, now, |breaker| save(site, breaker))
            .map(Some)
    }
}

impl Run<'_, '_> {
    fn refuse(&mut self, interstitial: Interstitial<'_>, site: &str) -> Result<SiteRefusal, Fault> {
        self.world.refuse(interstitial, site, self.now, |breaker| {
            self.effects.push(Effect::SaveBreaker {
                site: site.to_owned(),
                breaker,
            });
        })
    }
}

impl Journey {
    fn at<E, F>(self, state: State) -> Progress<E, F> {
        Progress::Running(Box::new(Navigation {
            journey: self,
            state,
            answers: PhantomData,
        }))
    }

    fn ask(&mut self, ask: Ask, run: &mut Run<'_, '_>) -> CallId {
        self.calls += 1;
        let call = CallId(self.calls);
        run.effects.push(Effect::Ask { call, ask });
        call
    }

    fn engine_timeout_ms(&self, run: &Run<'_, '_>) -> u64 {
        engine_timeout_ms(self.deadline.as_ref(), run.now.monotonic)
    }

    fn budget(&self, seconds: f64, run: &Run<'_, '_>) -> f64 {
        let within_deadline = self
            .engine_timeout_ms(run)
            .saturating_sub(CHALLENGE_DEADLINE_RESERVE_MS);
        seconds.min(within_deadline as f64 / MILLIS_PER_SECOND)
    }

    fn report_wait(&self, waited_ms: Option<NonZeroU64>, run: &mut Run<'_, '_>) {
        if let (Some(waited_ms), Some(turn)) = (waited_ms, &self.turn) {
            run.effects.push(Effect::RecordPacingWait {
                site: turn.site.clone(),
                waited_ms,
            });
        }
    }

    fn hand_on(&self, decisions: Vec<Decision>, run: &mut Run<'_, '_>) -> Option<Step> {
        let own = self.turn.as_ref().map(|turn| turn.ticket);
        let mut step = None;
        for decision in decisions {
            if Some(decision.ticket) == own {
                step = Some(decision.step);
            } else {
                run.effects.push(Effect::Pace(decision));
            }
        }
        step
    }

    fn leave_turn(&mut self, run: &mut Run<'_, '_>) {
        let Some(turn) = &self.turn else {
            return;
        };
        let decisions = run.world.pacer.finish(turn.ticket, run.now.for_pacer());
        match self.hand_on(decisions, run) {
            Some(Step::Withdrawn { waited_ms }) => self.report_wait(waited_ms, run),
            Some(
                Step::Go { .. }
                | Step::WaitUntil { .. }
                | Step::WaitForTurn { .. }
                | Step::Refuse { .. },
            )
            | None => {}
        }
        self.turn = None;
    }

    fn broken<E, F>(mut self, fault: Fault, run: &mut Run<'_, '_>) -> Progress<E, F> {
        self.leave_turn(run);
        Progress::Ended(Ending::Broken(fault))
    }

    fn failed<E, F>(mut self, failure: E, run: &mut Run<'_, '_>) -> Progress<E, F> {
        self.leave_turn(run);
        Progress::Ended(Ending::Failed(failure))
    }

    fn pace<E, F>(mut self, run: &mut Run<'_, '_>) -> Progress<E, F> {
        let Some(site) = run
            .world
            .classifier
            .registrable_site(self.route.paced_url())
        else {
            return self.depart(run);
        };
        let timeout_ms = self.engine_timeout_ms(run);
        match run
            .world
            .pacer
            .navigate(site.as_str(), timeout_ms, run.now.for_pacer())
        {
            Err(error) => refused(error),
            Ok(Admission::Unpaced) => self.depart(run),
            Ok(Admission::Paced(decision)) => {
                self.turn = Some(Turn {
                    ticket: decision.ticket,
                    site: site.as_str().to_owned(),
                });
                self.paced(decision.step, run)
            }
        }
    }

    fn paced<E, F>(mut self, step: Step, run: &mut Run<'_, '_>) -> Progress<E, F> {
        match step {
            Step::Go { waited_ms } => {
                self.report_wait(waited_ms, run);
                self.depart(run)
            }
            Step::WaitUntil {
                start_at,
                give_up_at,
            } => self.at(State::Queued {
                start_at: Some(from_pacer(start_at)),
                give_up_at: from_pacer(give_up_at),
            }),
            Step::WaitForTurn { give_up_at } => self.at(State::Queued {
                start_at: None,
                give_up_at: from_pacer(give_up_at),
            }),
            Step::Refuse { error, waited_ms } => {
                self.report_wait(waited_ms, run);
                self.turn = None;
                refused(error)
            }
            Step::Withdrawn { waited_ms } => {
                self.report_wait(waited_ms, run);
                self.turn = None;
                Progress::Ended(Ending::Broken(Fault::UnexpectedPacing))
            }
        }
    }

    fn queue_tick<E, F>(
        self,
        start_at: Option<Monotonic>,
        give_up_at: Monotonic,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let Some(ticket) = self.turn.as_ref().map(|turn| turn.ticket) else {
            return self.broken(Fault::UnexpectedPacing, run);
        };
        let now = run.now.for_pacer();
        let decisions = if start_at.is_some_and(|start_at| run.now.has_reached(start_at)) {
            run.world.pacer.wake(ticket, now)
        } else if run.now.has_reached(give_up_at) {
            run.world.pacer.give_up(ticket, now)
        } else {
            Vec::new()
        };
        match self.hand_on(decisions, run) {
            Some(step) => self.paced(step, run),
            None => self.at(State::Queued {
                start_at,
                give_up_at,
            }),
        }
    }

    fn depart<E, F>(mut self, run: &mut Run<'_, '_>) -> Progress<E, F> {
        match self.route.tab() {
            Some(tab) => self.navigate(tab, run),
            None => {
                let call = self.ask(Ask::OpenTab, run);
                self.at(State::OpeningTab { call })
            }
        }
    }

    fn navigate<E, F>(mut self, tab: TabId, run: &mut Run<'_, '_>) -> Progress<E, F> {
        let ask = match &self.route {
            Route::Open { url, .. } | Route::NewTab { url } | Route::Restore { url, .. } => {
                Ask::Navigate {
                    tab,
                    url: url.clone(),
                }
            }
            Route::Reload { .. } => Ask::Reload { tab },
            Route::Traverse { direction, .. } => Ask::Traverse {
                tab,
                direction: *direction,
            },
            Route::SettleChallenge { .. } => {
                return self.broken(Fault::UnexpectedPacing, run);
            }
        };
        let call = self.ask(ask, run);
        self.at(State::Navigating { call, tab })
    }

    fn read<E, F>(
        mut self,
        visit: Visit,
        purpose: Purpose,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let call = self.ask(Ask::ReadSignals { tab: visit.tab }, run);
        self.at(State::Reading {
            call,
            until: tick_due(run.now.seconds() + CHALLENGE_READ_BUDGET_SECONDS, run.now),
            visit,
            purpose,
        })
    }

    fn classified<E, F>(
        self,
        mut visit: Visit,
        purpose: Purpose,
        classification: Classification,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        match purpose {
            Purpose::Landing { .. } => {
                if is_consent_wall(&classification) {
                    visit.walled = true;
                    let give_up_at =
                        run.now.seconds() + self.budget(CONSENT_WALL_WAIT_SECONDS, run);
                    self.wait_at_wall(visit, give_up_at, run)
                } else {
                    self.resolve(visit, classification, run)
                }
            }
            Purpose::Wall { give_up_at } => {
                if is_consent_wall(&classification) {
                    self.wait_at_wall(visit, give_up_at, run)
                } else {
                    self.resolve(visit, classification, run)
                }
            }
            Purpose::Challenge(watch) => self.watch(visit, watch, classification, run),
        }
    }

    fn wait_at_wall<E, F>(
        self,
        visit: Visit,
        give_up_at: f64,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let now = run.now.seconds();
        if now >= give_up_at {
            return self.resolve(visit, Classification::unclassified(), run);
        }
        self.at(State::WallSleeping {
            wake_at: tick_due(give_up_at.min(now + CHALLENGE_POLL_SECONDS), run.now),
            give_up_at,
            visit,
        })
    }

    fn resolve<E, F>(
        mut self,
        visit: Visit,
        landing: Classification,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        match landing.page_class {
            PageClass::Challenge => {
                let call = self.ask(Ask::Url { tab: visit.tab }, run);
                self.at(State::ChallengeUrl {
                    call,
                    visit,
                    landing,
                })
            }
            PageClass::Blocked => self.settled(visit, None, true, run),
            PageClass::Ok
            | PageClass::Consent
            | PageClass::Verification
            | PageClass::Error
            | PageClass::Unclassified => self.settled(visit, None, false, run),
        }
    }

    fn watch<E, F>(
        mut self,
        visit: Visit,
        mut watch: Watch,
        current: Classification,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let still_flagged = watch
            .strongest
            .rule
            .is_some_and(|rule| current.flags.contains(&rule) && !is_frame_rule(rule));
        if clears_challenge(current.page_class) && !still_flagged {
            let outcome = if watch.clicked {
                ChallengeOutcome::ClearedByClick
            } else {
                ChallengeOutcome::ClearedAutomatically
            };
            return self.unwatch(visit, watch, outcome, run);
        }
        match current.page_class {
            PageClass::Blocked => {
                return self.unwatch(visit, watch, ChallengeOutcome::Unresolved, run);
            }
            PageClass::Challenge => {
                let kind = current.challenge_kind;
                if kind > watch.strongest.challenge_kind {
                    watch.strongest = current;
                }
                if !is_waitable(kind) {
                    return self.unwatch(visit, watch, ChallengeOutcome::Unresolved, run);
                }
                if kind == Some(ChallengeKind::Checkbox) && !watch.clicked {
                    let call = self.ask(Ask::ClickChallengeCheckbox { tab: visit.tab }, run);
                    return self.at(State::Clicking { call, visit, watch });
                }
            }
            PageClass::Ok
            | PageClass::Consent
            | PageClass::Verification
            | PageClass::Error
            | PageClass::Unclassified => {}
        }
        self.wait_on_challenge(visit, watch, run)
    }

    fn wait_on_challenge<E, F>(
        self,
        visit: Visit,
        watch: Watch,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let now = run.now.seconds();
        if now >= watch.give_up_at {
            return self.unwatch(visit, watch, ChallengeOutcome::Unresolved, run);
        }
        self.at(State::ChallengeSleeping {
            wake_at: tick_due(watch.give_up_at.min(now + CHALLENGE_POLL_SECONDS), run.now),
            visit,
            watch,
        })
    }

    fn unwatch<E, F>(
        self,
        visit: Visit,
        watch: Watch,
        outcome: ChallengeOutcome,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let resolution = ChallengeResolution {
            url: watch.url,
            classification: watch.strongest,
            outcome,
        };
        self.settled(visit, Some(resolution), false, run)
    }

    fn settled<E, F>(
        self,
        visit: Visit,
        resolution: Option<ChallengeResolution>,
        blocked: bool,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let Visit { tab, page, walled } = visit;
        if blocked && let Some(site) = run.world.classifier.registrable_site(&page.url) {
            return match run.refuse(Interstitial::Blocked, site.as_str()) {
                Ok(refusal) => self.arrive(
                    Arrival {
                        tab,
                        page,
                        refusal: Some(refusal),
                    },
                    run,
                ),
                Err(fault) => self.broken(fault, run),
            };
        }
        let Some(resolution) = resolution else {
            if walled {
                return self.reread(tab, None, run);
            }
            return self.arrive(
                Arrival {
                    tab,
                    page,
                    refusal: None,
                },
                run,
            );
        };
        run.world.loads.resolved(tab, resolution.clone());
        let unresolved_site = match resolution.outcome {
            ChallengeOutcome::Unresolved => run.world.classifier.registrable_site(&resolution.url),
            ChallengeOutcome::ClearedAutomatically | ChallengeOutcome::ClearedByClick => None,
        };
        let Some(site) = unresolved_site else {
            return self.reread(tab, None, run);
        };
        match run.refuse(
            Interstitial::Challenge(&resolution.classification),
            site.as_str(),
        ) {
            Ok(refusal) => self.reread(tab, Some(refusal), run),
            Err(fault) => self.broken(fault, run),
        }
    }

    fn reread<E, F>(
        mut self,
        tab: TabId,
        refusal: Option<SiteRefusal>,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        let call = self.ask(Ask::Url { tab }, run);
        self.at(State::RereadingUrl { call, tab, refusal })
    }

    fn arrive<E, F>(mut self, arrival: Arrival, run: &mut Run<'_, '_>) -> Progress<E, F> {
        match self.route {
            Route::Open { .. } | Route::Reload { .. } | Route::Traverse { .. }
                if arrival.refusal.is_none() =>
            {
                let ask = Ask::Settle {
                    tab: arrival.tab,
                    quiet_ms: SETTLE_QUIET_MS,
                    timeout_ms: self.engine_timeout_ms(run).min(SETTLE_CEILING_MS),
                };
                let call = self.ask(ask, run);
                self.at(State::Settling { call, arrival })
            }
            Route::Open { .. }
            | Route::Reload { .. }
            | Route::Traverse { .. }
            | Route::NewTab { .. }
            | Route::Restore { .. } => self.record(arrival, run),
            Route::SettleChallenge { .. } => Self::ended(arrival, None),
        }
    }

    fn record<E, F>(mut self, arrival: Arrival, run: &mut Run<'_, '_>) -> Progress<E, F> {
        let ask = Ask::RecordNavigation {
            tab: arrival.tab,
            page: arrival.page.clone(),
        };
        let call = self.ask(ask, run);
        self.at(State::Recording { call, arrival })
    }

    fn recorded<E, F>(mut self, arrival: Arrival, run: &mut Run<'_, '_>) -> Progress<E, F> {
        let shows_file = match self.route {
            Route::Open { .. } | Route::Reload { .. } | Route::Traverse { .. } => true,
            Route::NewTab { .. } => arrival.refusal.is_none(),
            Route::Restore { .. } | Route::SettleChallenge { .. } => false,
        };
        if shows_file {
            let call = self.ask(Ask::ShownFile { tab: arrival.tab }, run);
            self.at(State::ShowingFile { call, arrival })
        } else {
            Self::ended(arrival, None)
        }
    }

    fn ended<E, F>(arrival: Arrival, file: Option<F>) -> Progress<E, F> {
        Progress::Ended(match arrival.refusal {
            Some(refusal) => Ending::Refused(refusal),
            None => Ending::Reached(Reached {
                tab: arrival.tab,
                page: arrival.page,
                file,
            }),
        })
    }

    fn expire<E, F>(mut self, state: &State, run: &mut Run<'_, '_>) -> Progress<E, F> {
        if let Some(call) = state.outstanding() {
            run.effects.push(Effect::Abandon(call));
        }
        self.leave_turn(run);
        Progress::Ended(Ending::TimedOut)
    }

    fn tick<E, F>(self, state: State, run: &mut Run<'_, '_>) -> Progress<E, F> {
        let expired = self
            .deadline
            .as_ref()
            .and_then(Deadline::wake_at)
            .is_some_and(|at| run.now.has_reached(at));
        if expired {
            return self.expire(&state, run);
        }
        match state {
            State::Queued {
                start_at,
                give_up_at,
            } => self.queue_tick(start_at, give_up_at, run),
            State::Reading {
                call,
                until,
                visit,
                purpose,
            } if run.now.has_reached(until) => {
                run.effects.push(Effect::Abandon(call));
                self.classified(visit, purpose, Classification::unclassified(), run)
            }
            State::WallSleeping {
                wake_at,
                give_up_at,
                visit,
            } if run.now.has_reached(wake_at) => {
                self.read(visit, Purpose::Wall { give_up_at }, run)
            }
            State::ChallengeSleeping {
                wake_at,
                visit,
                watch,
            } if run.now.has_reached(wake_at) => self.read(visit, Purpose::Challenge(watch), run),
            waiting @ (State::Reading { .. }
            | State::WallSleeping { .. }
            | State::ChallengeSleeping { .. }
            | State::OpeningTab { .. }
            | State::Navigating { .. }
            | State::ChallengeUrl { .. }
            | State::Clicking { .. }
            | State::RereadingUrl { .. }
            | State::RereadingTitle { .. }
            | State::Settling { .. }
            | State::Recording { .. }
            | State::ShowingFile { .. }) => self.at(waiting),
        }
    }

    fn answered<E, F>(
        mut self,
        state: State,
        answer: Answer<E, F>,
        run: &mut Run<'_, '_>,
    ) -> Progress<E, F> {
        match state {
            idle @ (State::Queued { .. }
            | State::WallSleeping { .. }
            | State::ChallengeSleeping { .. }) => self.at(idle),
            State::OpeningTab { .. } => match answer {
                Answer::TabOpened(Ok(tab)) => self.navigate(tab, run),
                Answer::TabOpened(Err(failure)) => self.failed(failure, run),
                Answer::Navigated(_)
                | Answer::Signals(_)
                | Answer::Url(_)
                | Answer::Title(_)
                | Answer::Clicked(_)
                | Answer::Settled(_)
                | Answer::Recorded(_)
                | Answer::ShownFile(_) => self.broken(Fault::UnexpectedAnswer, run),
            },
            State::Navigating { tab, .. } => {
                let Answer::Navigated(navigated) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                self.leave_turn(run);
                match navigated {
                    Ok(page) => {
                        let load = run.world.loads.landed(tab);
                        let visit = Visit {
                            tab,
                            page,
                            walled: false,
                        };
                        self.read(visit, Purpose::Landing { load }, run)
                    }
                    Err(failure) => Progress::Ended(Ending::Failed(failure)),
                }
            }
            State::Reading { visit, purpose, .. } => {
                let Answer::Signals(signals) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                let load = match &purpose {
                    Purpose::Landing { load } => load.as_ref(),
                    Purpose::Wall { .. } | Purpose::Challenge(_) => None,
                };
                let classification = signals
                    .map_or_else(Classification::unclassified, |mut signals| {
                        run.world.classify_with_load(&mut signals, load)
                    });
                self.classified(visit, purpose, classification, run)
            }
            State::ChallengeUrl { visit, landing, .. } => {
                let Answer::Url(url) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                let url = match url {
                    Ok(url) => url,
                    Err(failure) => return self.failed(failure, run),
                };
                let waitable = is_waitable(landing.challenge_kind);
                let left_recorded_page = matches!(
                    self.route,
                    Route::SettleChallenge {
                        landing: Some(_),
                        ..
                    }
                ) && matches!(
                    (
                        run.world.classifier.document_key(&url),
                        run.world.classifier.document_key(&visit.page.url),
                    ),
                    (Some(current), Some(expected)) if current != expected
                );
                let watch = Watch {
                    url,
                    strongest: landing,
                    give_up_at: run.now.seconds() + self.budget(CHALLENGE_WAIT_SECONDS, run),
                    clicked: false,
                };
                if waitable {
                    self.read(visit, Purpose::Challenge(watch), run)
                } else if left_recorded_page {
                    self.settled(visit, None, false, run)
                } else {
                    self.unwatch(visit, watch, ChallengeOutcome::Unresolved, run)
                }
            }
            State::Clicking {
                visit, mut watch, ..
            } => {
                let Answer::Clicked(clicked) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                watch.clicked = clicked;
                if clicked {
                    self.read(visit, Purpose::Challenge(watch), run)
                } else {
                    self.wait_on_challenge(visit, watch, run)
                }
            }
            State::RereadingUrl { tab, refusal, .. } => {
                let Answer::Url(url) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                match url {
                    Ok(url) => {
                        let call = self.ask(Ask::Title { tab }, run);
                        self.at(State::RereadingTitle {
                            call,
                            tab,
                            url,
                            refusal,
                        })
                    }
                    Err(failure) => self.failed(failure, run),
                }
            }
            State::RereadingTitle {
                tab, url, refusal, ..
            } => {
                let Answer::Title(title) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                match title {
                    Ok(title) => self.arrive(
                        Arrival {
                            tab,
                            page: Page { url, title },
                            refusal,
                        },
                        run,
                    ),
                    Err(failure) => self.failed(failure, run),
                }
            }
            State::Settling { arrival, .. } => {
                let Answer::Settled(settled) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                match settled {
                    Settled::Quiet | Settled::BrowserPage => self.record(arrival, run),
                    Settled::Failed(failure) => self.failed(failure, run),
                }
            }
            State::Recording { arrival, .. } => {
                let Answer::Recorded(recorded) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                match recorded {
                    Ok(()) => self.recorded(arrival, run),
                    Err(failure) => self.failed(failure, run),
                }
            }
            State::ShowingFile { arrival, .. } => {
                let Answer::ShownFile(shown) = answer else {
                    return self.broken(Fault::UnexpectedAnswer, run);
                };
                match shown {
                    Ok(file) => Self::ended(arrival, file),
                    Err(failure) => self.failed(failure, run),
                }
            }
        }
    }
}

impl<E, F> Navigation<E, F> {
    pub fn begin(
        route: Route,
        deadline: Option<Deadline>,
        now: Moment,
        world: &mut World<'_>,
    ) -> Stepped<E, F> {
        let mut run = Run {
            now,
            world,
            effects: Vec::new(),
        };
        let journey = Journey {
            route,
            deadline,
            turn: None,
            calls: 0,
        };
        let progress = match &journey.route {
            Route::SettleChallenge { tab, page, landing } => {
                let visit = Visit {
                    tab: *tab,
                    page: (**page).clone(),
                    walled: false,
                };
                match landing.as_deref().cloned() {
                    Some(landing) => journey.resolve(visit, landing, &mut run),
                    None => {
                        let load = run.world.loads.landed(visit.tab);
                        journey.read(visit, Purpose::Landing { load }, &mut run)
                    }
                }
            }
            Route::Open { .. }
            | Route::Reload { .. }
            | Route::Traverse { .. }
            | Route::NewTab { .. }
            | Route::Restore { .. } => journey.pace(&mut run),
        };
        Stepped {
            progress,
            effects: run.effects,
        }
    }

    pub const fn route(&self) -> &Route {
        &self.journey.route
    }

    pub fn ticket(&self) -> Option<Ticket> {
        self.journey.turn.as_ref().map(|turn| turn.ticket)
    }

    pub fn wake_at(&self) -> Option<Monotonic> {
        earliest([
            self.journey.deadline.as_ref().and_then(Deadline::wake_at),
            self.state.wake_at(),
        ])
    }

    pub fn step(self, event: Event<E, F>, now: Moment, world: &mut World<'_>) -> Stepped<E, F> {
        let mut run = Run {
            now,
            world,
            effects: Vec::new(),
        };
        let Self { journey, state, .. } = self;
        let progress = match event {
            Event::Tick => journey.tick(state, &mut run),
            Event::Paced(step) => {
                if let State::Queued { .. } = state {
                    journey.paced(step, &mut run)
                } else {
                    if let Some(call) = state.outstanding() {
                        run.effects.push(Effect::Abandon(call));
                    }
                    journey.broken(Fault::UnexpectedPacing, &mut run)
                }
            }
            Event::Answer { call, answer } => {
                if state.outstanding() == Some(call) {
                    journey.answered(state, answer, &mut run)
                } else {
                    journey.at(state)
                }
            }
        };
        Stepped {
            progress,
            effects: run.effects,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use betake_classifier::{
        AbckState, ChallengeKind, ChallengeOutcome, Classification, PageClass, PageClassifier,
        PageSignals, RuleName, Vendor,
    };

    use super::{Answer, Ask, Effect, Ending, Event, Navigation, Page, Progress, Route};
    use crate::ids::TabId;
    use crate::navigation::{Moment, PageLoadLog, World};
    use crate::site_pacing::SitePacer;
    use crate::time::{Monotonic, Wall};
    use betake_values::CanonicalUrl;

    fn tab() -> TabId {
        TabId::numbered(NonZeroU64::MIN)
    }

    fn moment() -> Moment {
        Moment {
            monotonic: Monotonic::from_micros(0),
            wall: Wall::from_micros(1_772_366_400_000_000),
        }
    }

    fn non_waitable_challenge() -> Classification {
        let mut classification = Classification::unclassified();
        classification.page_class = PageClass::Challenge;
        classification.vendor = Some(Vendor::Perimeterx);
        classification.rule = Some(RuleName::PerimeterxUrl);
        classification.challenge_kind = Some(ChallengeKind::Puzzle);
        classification
    }

    #[test]
    fn a_post_navigation_redirect_onto_a_non_waitable_challenge_still_unwatches_as_unresolved() {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let started = Navigation::<(), ()>::begin(
            Route::Open {
                tab: tab(),
                url: CanonicalUrl::parse("https://shop.example.com/").unwrap(),
            },
            None,
            moment(),
            &mut world,
        );
        let Progress::Running(nav) = started.progress else {
            panic!("expected running navigation");
        };
        let [
            Effect::Ask {
                call,
                ask: Ask::Navigate { .. },
            },
        ] = started.effects.as_slice()
        else {
            panic!("{:?}", started.effects);
        };
        let stepped = nav.step(
            Event::Answer {
                call: *call,
                answer: Answer::Navigated(Ok(Page {
                    url: "https://shop.example.com/".to_owned(),
                    title: "Shop".to_owned(),
                })),
            },
            moment(),
            &mut world,
        );
        let Progress::Running(nav) = stepped.progress else {
            panic!("expected signals read");
        };
        let [
            Effect::Ask {
                call,
                ask: Ask::ReadSignals { .. },
            },
        ] = stepped.effects.as_slice()
        else {
            panic!("{:?}", stepped.effects);
        };
        let stepped = nav.step(
            Event::Answer {
                call: *call,
                answer: Answer::Signals(Some(PageSignals {
                    url: "https://shop.example.com/px/captcha".to_owned(),
                    title: "Access to this page has been denied".to_owned(),
                    status: Some(403),
                    frame_urls: Vec::new(),
                    shown_frame_urls: Vec::new(),
                    cookie_names: Vec::new(),
                    abck_state: AbckState::Absent,
                    body_prefix: String::new(),
                    body_length: 0,
                    link_count: 0,
                    control_count: 0,
                    content_type: "text/html".to_owned(),
                })),
            },
            moment(),
            &mut world,
        );
        let Progress::Running(nav) = stepped.progress else {
            panic!("expected challenge url check");
        };
        let [
            Effect::Ask {
                call,
                ask: Ask::Url { .. },
            },
        ] = stepped.effects.as_slice()
        else {
            panic!("{:?}", stepped.effects);
        };
        let stepped = nav.step(
            Event::Answer {
                call: *call,
                answer: Answer::Url(Ok("https://shop.example.com/px/captcha".to_owned())),
            },
            moment(),
            &mut world,
        );
        assert!(matches!(stepped.progress, Progress::Running(_)));
        assert!(
            matches!(
                stepped.effects.as_slice(),
                [
                    Effect::SaveBreaker { site, .. },
                    Effect::Ask {
                        ask: Ask::Url { .. },
                        ..
                    }
                ] if site == "example.com"
            ),
            "{:?}",
            stepped.effects
        );
        let resolution = world
            .loads
            .take_resolution_since(tab(), 0)
            .expect("unresolved resolution recorded");
        assert_eq!(resolution.outcome, ChallengeOutcome::Unresolved);
    }

    #[test]
    fn a_recorder_clear_whose_tab_left_a_non_waitable_challenge_settles_without_unresolved() {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let mark = world.loads.resolution_mark();
        let started = Navigation::<(), ()>::begin(
            Route::SettleChallenge {
                tab: tab(),
                page: Box::new(Page {
                    url: "https://shop.example.com/px/captcha".to_owned(),
                    title: String::new(),
                }),
                landing: Some(Box::new(non_waitable_challenge())),
            },
            None,
            moment(),
            &mut world,
        );
        let Progress::Running(nav) = started.progress else {
            panic!("expected challenge url check");
        };
        let [
            Effect::Ask {
                call,
                ask: Ask::Url { .. },
            },
        ] = started.effects.as_slice()
        else {
            panic!("{:?}", started.effects);
        };
        let stepped = nav.step(
            Event::Answer {
                call: *call,
                answer: Answer::Url(Ok("https://shop.example.com/home".to_owned())),
            },
            moment(),
            &mut world,
        );
        assert!(matches!(
            stepped.progress,
            Progress::Ended(Ending::Reached(_))
        ));
        assert!(stepped.effects.is_empty(), "{:?}", stepped.effects);
        assert!(world.loads.take_resolution_since(tab(), mark).is_none());
    }
}
