use std::collections::{BTreeSet, HashMap};
use std::future::{Future, pending};
use std::num::NonZeroU64;
use std::pin::Pin;
use std::rc::Rc;

use betake_adapter_protocol::ops;
use betake_adapter_protocol::types::{HistoryDirection, LoadState};
use betake_classifier::PageClassifier;
use betake_core::inputs::ShownFile;
use betake_core::navigation::{
    Answer, Ask, Direction, Effect, Ending, Event, Moment, Navigation, Page, PageLoadLog,
    PageLoadRow, Progress, Reached, Recording, RecordingEffect, RecordingEvent, RecordingProgress,
    Route, Settled, World,
};
use betake_core::shown_documents::shown_file_entry;
use betake_core::site_pacing::{
    Admission, BreakerLevel, PacingError, SiteAvailability, SiteBreaker, SitePacer, Step, Ticket,
    UNPACED_SITES, UnixSeconds,
};
use betake_core::tab_slot::Page as TabPage;
use betake_core::tabs::ShownTab;
use betake_core::{
    Capability, Deadline, ErrorCode, SessionId, SiteRefusal, TabId, TabKind, UtcSecond, Wall,
};
use betake_journal::{
    ChallengeOutcome, Context, FlagName, Kind, LaunchId, Match, OwnershipKind, PageClass,
    PageLoad as JournalLoad, PageLoadParts, RuleName, Site, Vendor,
};
use betake_protocol::{JsonString, Object, Value};
use betake_values::CanonicalUrl;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::{engine_load, engine_tab, page_load, shown_file, signals};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::json::text;
use crate::race::{First, first};
use crate::workspace::TabLoad;

const UNKNOWN_LAUNCH_CONFIG: &str = "unknown";
const RECORDING_LIMIT_US: u64 = 500_000;

pub struct Pacing {
    pacer: SitePacer,
    loads: PageLoadLog,
    classifier: Rc<PageClassifier>,
    launch_config: String,
    waiting: HashMap<Ticket, UnboundedSender<Step>>,
    turn_released: Rc<Notify>,
}

impl Pacing {
    pub fn new(
        classifier: Rc<PageClassifier>,
        account_sites: Vec<String>,
        breakers: &[betake_journal::SiteBreaker],
    ) -> Self {
        let mut pacer = SitePacer::new(account_sites);
        pacer.restore(breakers.iter().filter_map(|breaker| {
            Some((
                breaker.site.clone(),
                SiteBreaker::new(
                    BreakerLevel::new(breaker.level)?,
                    UnixSeconds::new(breaker.reopens_at),
                ),
            ))
        }));
        Self {
            pacer,
            loads: PageLoadLog::new(),
            classifier,
            launch_config: UNKNOWN_LAUNCH_CONFIG.to_owned(),
            waiting: HashMap::new(),
            turn_released: Rc::new(Notify::new()),
        }
    }

    fn world(&mut self) -> World<'_> {
        World {
            pacer: &mut self.pacer,
            loads: &mut self.loads,
            classifier: &self.classifier,
        }
    }

    pub fn cooldowns(&self, wall: Wall) -> Vec<betake_journal::SiteBreaker> {
        self.pacer
            .open_cooldowns(betake_core::site_pacing::Wall::from_micros(
                wall.as_micros(),
            ))
            .into_iter()
            .map(|(site, breaker)| betake_journal::SiteBreaker {
                site: site.to_owned(),
                level: breaker.level().get(),
                reopens_at: breaker.reopens_at().get(),
            })
            .collect()
    }

    pub fn challenge_frame_vendor(&self, frame_url: &str) -> Option<String> {
        self.classifier
            .challenge_frame_vendor(frame_url)
            .map(|vendor| vendor.as_str().to_owned())
    }

    pub fn recorded_site(&self, tab: TabId) -> Option<&str> {
        self.loads.recorded_site(tab)
    }

    pub fn launched(&mut self, config_id: String) {
        self.launch_config = config_id;
    }

    pub fn browser_restarted(&mut self) {
        self.loads.browser_restarted();
        self.loads.forget_sites();
    }

    pub fn tab_closed(&mut self, tab: TabId) {
        self.loads.tab_closed(tab);
        self.loads.forget_site(tab);
    }
}

struct Journey<'a> {
    session: SessionId,
    kind: TabKind,
    link: &'a EngineLink,
    deadline: Option<&'a Deadline>,
    base: Option<&'a Context>,
}

type Asked<'a> = Pin<Box<dyn Future<Output = Answer<RequestFailure, ShownFile>> + 'a>>;

pub(crate) struct Turn<'broker> {
    broker: &'broker Broker,
    ticket: Option<Ticket>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let Some(ticket) = self.ticket.take() else {
            return;
        };
        let now = self.broker.moment();
        let (site, decisions, turn_released) = {
            let mut pacing = self.broker.pacing.borrow_mut();
            pacing.waiting.remove(&ticket);
            let site = pacing.pacer.site_of(ticket).map(str::to_owned);
            let decisions = pacing.pacer.finish(ticket, now.for_pacer());
            (site, decisions, Rc::clone(&pacing.turn_released))
        };
        for decision in decisions {
            if decision.ticket == ticket {
                if let (
                    Some(site),
                    Step::Withdrawn {
                        waited_ms: Some(waited_ms),
                    },
                ) = (site.as_deref(), &decision.step)
                {
                    self.broker.record_pacing_wait(site, *waited_ms);
                }
            } else {
                self.broker.deliver_pacing(decision.ticket, decision.step);
            }
        }
        turn_released.notify_waiters();
    }
}

fn journal_class(class: betake_classifier::PageClass) -> Option<PageClass> {
    PageClass::parse(class.as_str())
}

fn journal_outcome(outcome: betake_classifier::ChallengeOutcome) -> Option<ChallengeOutcome> {
    ChallengeOutcome::parse(outcome.as_str())
}

fn page_load_row(row: &PageLoadRow, launch_config: &str) -> Option<JournalLoad> {
    let matched = match (row.vendor, row.rule) {
        (Some(vendor), Some(rule)) => Some(Match {
            vendor: Vendor::new(vendor.as_str()).ok()?,
            rule: RuleName::new(rule.as_str()).ok()?,
        }),
        _ => None,
    };
    JournalLoad::new(PageLoadParts {
        site: Site::new(&row.site).ok()?,
        page_class: journal_class(row.page_class)?,
        matched,
        http_status: row.http_status.map(i64::from),
        flags: row
            .flags
            .iter()
            .map(|flag| FlagName::new(flag.as_str()).ok())
            .collect::<Option<_>>()?,
        launch_config: LaunchId::new(launch_config).ok()?,
        challenge_outcome: match row.challenge_outcome {
            Some(outcome) => Some(journal_outcome(outcome)?),
            None => None,
        },
    })
    .ok()
}

fn shown(tab: betake_adapter_protocol::types::Tab) -> Result<Page, RequestFailure> {
    Ok(Page {
        url: tab.url,
        title: tab.title,
    })
}

fn settled(result: Result<(), EngineFailure>) -> Settled<RequestFailure> {
    match result {
        Ok(()) => Settled::Quiet,
        Err(failure) if failure.code() == ErrorCode::BrowserPage => Settled::BrowserPage,
        Err(failure) => Settled::Failed(failure.into()),
    }
}

fn ending_failure(
    ending: Ending<RequestFailure, ShownFile>,
) -> Result<Reached<ShownFile>, RequestFailure> {
    match ending {
        Ending::Reached(reached) => Ok(reached),
        Ending::Refused(refusal) => Err(RequestFailure::Site(refusal)),
        Ending::Failed(failure) => Err(failure),
        Ending::TimedOut => Err(RequestFailure::Deadline),
        Ending::Broken(_) => Err(EngineFailure::Unexpected.into()),
    }
}

fn pacing_refusal(error: PacingError) -> RequestFailure {
    let reopen = |at: UnixSeconds| {
        UtcSecond::new(at.get()).ok_or(RequestFailure::Engine(EngineFailure::Unexpected))
    };
    let refusal = match error {
        PacingError::CoolingDown { site, reopens_at } => match reopen(reopens_at) {
            Ok(reopens_at) => SiteRefusal::CoolingDown {
                site,
                reopens_at,
                caused_by_this_load: false,
            },
            Err(failure) => return failure,
        },
        PacingError::CooledByThisLoad { site, reopens_at } => match reopen(reopens_at) {
            Ok(reopens_at) => SiteRefusal::CoolingDown {
                site,
                reopens_at,
                caused_by_this_load: true,
            },
            Err(failure) => return failure,
        },
        PacingError::Blocked { site, reopens_at } => match reopen(reopens_at) {
            Ok(reopens_at) => SiteRefusal::Blocked { site, reopens_at },
            Err(failure) => return failure,
        },
        PacingError::Timeout { site } => SiteRefusal::PacingTimeout { site },
    };
    RequestFailure::Site(refusal)
}

fn milliseconds(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl Broker {
    pub fn moment(&self) -> Moment {
        Moment {
            monotonic: self.clock.monotonic(),
            wall: self.clock.wall(),
        }
    }

    fn save_breaker(&self, site: &str, breaker: SiteBreaker) {
        let row = betake_journal::SiteBreaker {
            site: site.to_owned(),
            level: breaker.level().get(),
            reopens_at: breaker.reopens_at().get(),
        };
        self.recorder
            .borrow_mut()
            .save_breaker(&row, self.clock.wall());
    }

    fn record_pacing_wait(&self, site: &str, waited_ms: NonZeroU64) {
        self.recorder.borrow_mut().record_pacing_wait(
            site,
            i64::try_from(waited_ms.get()).unwrap_or(i64::MAX),
            self.clock.wall(),
        );
    }

    fn deliver_pacing(&self, ticket: Ticket, step: Step) {
        if let Some(waiting) = self.pacing.borrow().waiting.get(&ticket) {
            let _ = waiting.send(step);
        }
    }

    fn ask<'a>(&'a self, journey: &'a Journey<'a>, ask: Ask) -> Asked<'a> {
        let link = journey.link;
        let deadline = journey.deadline;
        match ask {
            Ask::OpenTab => Box::pin(async move {
                let created = self
                    .create_tab(journey.session, journey.kind, link, deadline)
                    .await;
                Answer::TabOpened(created.map(|tab| {
                    self.record_ownership(OwnershipKind::TabOpened, journey.session, journey.base);
                    tab.id
                }))
            }),
            Ask::Navigate { tab, url } => Box::pin(async move {
                let navigated = call(
                    link,
                    ops::Navigate {
                        tab_id: engine_tab(tab),
                        url: url.into_string(),
                        wait_until: LoadState::Domcontentloaded,
                    },
                    deadline,
                )
                .await;
                Answer::Navigated(navigated.map_err(RequestFailure::from).and_then(shown))
            }),
            Ask::Reload { tab } => Box::pin(async move {
                let reloaded = call(
                    link,
                    ops::Reload {
                        tab_id: engine_tab(tab),
                        wait_until: LoadState::Domcontentloaded,
                    },
                    deadline,
                )
                .await;
                Answer::Navigated(reloaded.map_err(RequestFailure::from).and_then(shown))
            }),
            Ask::Traverse { tab, direction } => Box::pin(async move {
                let traversed = call(
                    link,
                    ops::TraverseHistory {
                        tab_id: engine_tab(tab),
                        direction: match direction {
                            Direction::Back => HistoryDirection::Back,
                            Direction::Forward => HistoryDirection::Forward,
                        },
                        wait_until: LoadState::Domcontentloaded,
                    },
                    deadline,
                )
                .await;
                Answer::Navigated(traversed.map_err(RequestFailure::from).and_then(shown))
            }),
            Ask::ReadSignals { tab } => Box::pin(async move {
                let read = call(
                    link,
                    ops::ReadCurrentPageSignals {
                        tab_id: engine_tab(tab),
                    },
                    deadline,
                )
                .await;
                Answer::Signals(read.ok().map(signals))
            }),
            Ask::Url { tab } => Box::pin(async move {
                let url = call(
                    link,
                    ops::GetUrl {
                        tab_id: engine_tab(tab),
                    },
                    deadline,
                )
                .await;
                Answer::Url(url.map_err(RequestFailure::from))
            }),
            Ask::Title { tab } => Box::pin(async move {
                let title = call(
                    link,
                    ops::GetTitle {
                        tab_id: engine_tab(tab),
                    },
                    deadline,
                )
                .await;
                Answer::Title(title.map_err(RequestFailure::from))
            }),
            Ask::ClickChallengeCheckbox { tab } => Box::pin(async move {
                let clicked = call(
                    link,
                    ops::ClickChallengeCheckbox {
                        tab_id: engine_tab(tab),
                    },
                    deadline,
                )
                .await;
                Answer::Clicked(clicked.unwrap_or(false))
            }),
            Ask::Settle {
                tab,
                quiet_ms,
                timeout_ms,
            } => Box::pin(async move {
                let quiet = call(
                    link,
                    ops::Settle {
                        tab_id: engine_tab(tab),
                        include_frames: false,
                        quiet_ms: milliseconds(quiet_ms),
                        timeout_ms: milliseconds(timeout_ms),
                    },
                    deadline,
                )
                .await;
                Answer::Settled(settled(quiet))
            }),
            Ask::RecordNavigation { tab, page } => {
                let recorded = self.record_tab_navigation(
                    journey.session,
                    ShownTab {
                        id: tab,
                        page: TabPage {
                            url: page.url,
                            title: page.title,
                        },
                    },
                );
                Box::pin(async move { Answer::Recorded(recorded) })
            }
            Ask::ShownFile { tab } => Box::pin(async move {
                let shown = call(
                    link,
                    ops::ShownFile {
                        tab_id: engine_tab(tab),
                    },
                    deadline,
                )
                .await;
                Answer::ShownFile(
                    shown
                        .map(|shown| shown.map(shown_file))
                        .map_err(RequestFailure::from),
                )
            }),
        }
    }

    pub fn absorb_page_loads(&self, link: &EngineLink) {
        let arrived: Vec<(TabId, Vec<_>)> = link.with_mirrors(|mirrors| {
            mirrors
                .page_load_tab_ids()
                .into_iter()
                .filter_map(|engine| {
                    let loads = mirrors.take_page_loads(&engine);
                    Some((TabId::parse(engine.as_str())?, loads))
                })
                .collect()
        });
        let mut pacing = self.pacing.borrow_mut();
        for (tab, loads) in arrived {
            for load in loads {
                pacing.loads.arrived(tab, page_load(load));
            }
        }
    }

    async fn travel(
        &self,
        route: Route,
        journey: &Journey<'_>,
    ) -> Result<Reached<ShownFile>, RequestFailure> {
        let (sender, mut paced) = unbounded_channel();
        let mut turn = Turn {
            broker: self,
            ticket: None,
        };
        self.absorb_page_loads(journey.link);
        let now = self.moment();
        let begun = {
            let mut pacing = self.pacing.borrow_mut();
            Navigation::begin(route, journey.deadline.cloned(), now, &mut pacing.world())
        };
        let mut progress = begun.progress;
        let mut effects = begun.effects;
        let mut asked: Option<(betake_core::navigation::CallId, Asked<'_>)> = None;
        loop {
            for effect in effects.drain(..) {
                match effect {
                    Effect::Ask { call, ask } => asked = Some((call, self.ask(journey, ask))),
                    Effect::Abandon(call) => {
                        if asked.as_ref().is_some_and(|(asking, _)| *asking == call) {
                            asked = None;
                        }
                    }
                    Effect::Pace(decision) => self.deliver_pacing(decision.ticket, decision.step),
                    Effect::RecordPacingWait { site, waited_ms } => {
                        self.record_pacing_wait(&site, waited_ms);
                    }
                    Effect::SaveBreaker { site, breaker } => self.save_breaker(&site, breaker),
                }
            }
            let navigation = match progress {
                Progress::Ended(ending) => {
                    if let Some(ticket) = turn.ticket.take() {
                        self.pacing.borrow_mut().waiting.remove(&ticket);
                    }
                    self.turn_released().notify_waiters();
                    return ending_failure(ending);
                }
                Progress::Running(navigation) => *navigation,
            };
            let held = navigation.ticket();
            if held != turn.ticket {
                let released_any = turn.ticket.is_some();
                let turn_released = {
                    let mut pacing = self.pacing.borrow_mut();
                    if let Some(released) = turn.ticket.take() {
                        pacing.waiting.remove(&released);
                    }
                    if let Some(ticket) = held {
                        pacing.waiting.insert(ticket, sender.clone());
                    }
                    turn.ticket = held;
                    Rc::clone(&pacing.turn_released)
                };
                if released_any {
                    turn_released.notify_waiters();
                }
            }
            let wake_at = navigation.wake_at();
            let answered = async {
                match asked.as_mut() {
                    Some((call, future)) => (*call, future.await),
                    None => pending().await,
                }
            };
            let woken = async {
                match wake_at {
                    Some(at) => self.clock.sleep_until(at).await,
                    None => pending().await,
                }
            };
            let event = match first(answered, first(paced.recv(), woken)).await {
                First::Left((call, answer)) => {
                    asked = None;
                    Event::Answer { call, answer }
                }
                First::Right(First::Left(Some(step))) => Event::Paced(step),
                First::Right(First::Left(None) | First::Right(())) => Event::Tick,
            };
            self.absorb_page_loads(journey.link);
            let now = self.moment();
            let stepped = {
                let mut pacing = self.pacing.borrow_mut();
                navigation.step(event, now, &mut pacing.world())
            };
            progress = stepped.progress;
            effects = stepped.effects;
        }
    }

    pub async fn navigate(
        &self,
        session: SessionId,
        route: Route,
        kind: TabKind,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: Option<&Context>,
    ) -> Result<Reached<ShownFile>, RequestFailure> {
        let journey = Journey {
            session,
            kind,
            link,
            deadline,
            base,
        };
        self.travel(route, &journey).await
    }

    fn record_tab_navigation(&self, owner: SessionId, tab: ShownTab) -> Result<(), RequestFailure> {
        let id = tab.id;
        self.tabs.borrow_mut().record_navigation(owner, tab)?;
        self.invalidate_refs(id);
        Ok(())
    }

    fn registrable_site(&self, url: &str) -> Option<String> {
        self.pacing
            .borrow()
            .classifier
            .registrable_site(url)
            .map(|site| site.as_str().to_owned())
    }

    pub(crate) fn paced_site(&self, url: &str) -> Option<String> {
        self.registrable_site(url)
            .filter(|site| !UNPACED_SITES.contains(&site.as_str()))
    }

    pub(crate) fn site_availability(&self, site: &str) -> Result<SiteAvailability, RequestFailure> {
        let now = self.moment();
        self.pacing
            .borrow()
            .pacer
            .availability(site, now.for_pacer())
            .map_err(pacing_refusal)
    }

    pub(crate) fn turn_released(&self) -> Rc<Notify> {
        Rc::clone(&self.pacing.borrow().turn_released)
    }

    pub(crate) async fn pace_url(
        &self,
        url: &str,
        deadline: Option<&Deadline>,
    ) -> Result<Turn<'_>, RequestFailure> {
        let Some(site) = self.registrable_site(url) else {
            return Ok(Turn {
                broker: self,
                ticket: None,
            });
        };
        let timeout_ms = deadline.map_or(
            betake_core::navigation::UNBOUND_ENGINE_TIMEOUT_MS,
            |deadline| deadline.remaining_ms(self.clock.monotonic()),
        );
        let (sender, mut receiver) = unbounded_channel();
        let admission = {
            let now = self.moment();
            self.pacing
                .borrow_mut()
                .pacer
                .navigate(&site, timeout_ms, now.for_pacer())
        }
        .map_err(pacing_refusal)?;
        let Admission::Paced(decision) = admission else {
            return Ok(Turn {
                broker: self,
                ticket: None,
            });
        };
        let ticket = decision.ticket;
        let mut step = decision.step;
        let mut turn = Turn {
            broker: self,
            ticket: Some(ticket),
        };
        self.pacing.borrow_mut().waiting.insert(ticket, sender);
        loop {
            match step {
                Step::Go { waited_ms } => {
                    if let Some(waited_ms) = waited_ms {
                        self.record_pacing_wait(&site, waited_ms);
                    }
                    self.pacing.borrow_mut().waiting.remove(&ticket);
                    return Ok(turn);
                }
                Step::Refuse { error, waited_ms } => {
                    if let Some(waited_ms) = waited_ms {
                        self.record_pacing_wait(&site, waited_ms);
                    }
                    self.pacing.borrow_mut().waiting.remove(&ticket);
                    turn.ticket = None;
                    return Err(pacing_refusal(error));
                }
                Step::Withdrawn { waited_ms } => {
                    if let Some(waited_ms) = waited_ms {
                        self.record_pacing_wait(&site, waited_ms);
                    }
                    self.pacing.borrow_mut().waiting.remove(&ticket);
                    turn.ticket = None;
                    return Err(RequestFailure::Deadline);
                }
                Step::WaitUntil {
                    start_at,
                    give_up_at,
                } => {
                    let start = betake_core::Monotonic::from_micros(start_at.as_micros());
                    let give_up = betake_core::Monotonic::from_micros(give_up_at.as_micros());
                    let wake = start.min(give_up);
                    match first(receiver.recv(), self.clock.sleep_until(wake)).await {
                        First::Left(Some(next)) => step = next,
                        First::Left(None) => {
                            turn.ticket = None;
                            return Err(RequestFailure::Deadline);
                        }
                        First::Right(()) => {
                            let now = self.moment();
                            let (decisions, turn_released) = {
                                let mut pacing = self.pacing.borrow_mut();
                                let decisions = if start <= give_up {
                                    pacing.pacer.wake(ticket, now.for_pacer())
                                } else {
                                    pacing.pacer.give_up(ticket, now.for_pacer())
                                };
                                (decisions, Rc::clone(&pacing.turn_released))
                            };
                            let mut own = None;
                            for decision in decisions {
                                if decision.ticket == ticket {
                                    own = Some(decision.step);
                                } else {
                                    self.deliver_pacing(decision.ticket, decision.step);
                                }
                            }
                            turn_released.notify_waiters();
                            if let Some(next) = own {
                                step = next;
                            }
                        }
                    }
                }
                Step::WaitForTurn { give_up_at } => {
                    let give_up = betake_core::Monotonic::from_micros(give_up_at.as_micros());
                    match first(receiver.recv(), self.clock.sleep_until(give_up)).await {
                        First::Left(Some(next)) => step = next,
                        First::Left(None) => {
                            turn.ticket = None;
                            return Err(RequestFailure::Deadline);
                        }
                        First::Right(()) => {
                            let now = self.moment();
                            let (decisions, turn_released) = {
                                let mut pacing = self.pacing.borrow_mut();
                                let decisions = pacing.pacer.give_up(ticket, now.for_pacer());
                                (decisions, Rc::clone(&pacing.turn_released))
                            };
                            let mut own = None;
                            for decision in decisions {
                                if decision.ticket == ticket {
                                    own = Some(decision.step);
                                } else {
                                    self.deliver_pacing(decision.ticket, decision.step);
                                }
                            }
                            turn_released.notify_waiters();
                            if let Some(next) = own {
                                step = next;
                            }
                        }
                    }
                }
            }
        }
    }

    pub async fn navigation_result(
        &self,
        session: SessionId,
        address_key: &str,
        reached: Reached<ShownFile>,
        link: &EngineLink,
    ) -> Result<Object, RequestFailure> {
        let mut result = Object::new();
        result.insert("tab_id", text(reached.tab.to_string()));
        result.insert(address_key, text(reached.page.url));
        result.insert("title", text(reached.page.title));
        if let Some(file) = reached.file {
            let entry = shown_file_entry(&file).map_err(|_| EngineFailure::Unexpected)?;
            result.insert("file", Value::Object(entry.to_object()));
        }
        Ok(self
            .with_downloads(session, reached.tab, link, result, false)
            .await?)
    }

    pub async fn open_page(
        self: &Rc<Self>,
        session: SessionId,
        tab: Option<&JsonString>,
        url: &CanonicalUrl,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: Option<&Context>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(session, tab, TabLoad::Blank, link, deadline)
            .await?;
        let route = Route::Open {
            tab: shown.id,
            url: url.clone(),
        };
        let key = route.address_key();
        let reached = self
            .navigate(session, route, TabKind::SignedIn, link, deadline, base)
            .await?;
        self.navigation_result(session, key, reached, link).await
    }

    pub async fn revisit_page(
        self: &Rc<Self>,
        session: SessionId,
        tab: Option<&JsonString>,
        direction: Option<Direction>,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: Option<&Context>,
    ) -> Result<Object, RequestFailure> {
        let shown = self
            .resolve(session, tab, TabLoad::Restored, link, deadline)
            .await?;
        let route = match direction {
            Some(direction) => Route::Traverse {
                tab: shown.id,
                showing: shown.page.url,
                direction,
            },
            None => Route::Reload {
                tab: shown.id,
                showing: shown.page.url,
            },
        };
        let key = route.address_key();
        let reached = self
            .navigate(session, route, TabKind::SignedIn, link, deadline, base)
            .await?;
        self.navigation_result(session, key, reached, link).await
    }

    pub async fn open_tab_at(
        &self,
        session: SessionId,
        kind: TabKind,
        url: &CanonicalUrl,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: Option<&Context>,
    ) -> Result<Object, RequestFailure> {
        let route = Route::NewTab { url: url.clone() };
        let key = route.address_key();
        let reached = self
            .navigate(session, route, kind, link, deadline, base)
            .await?;
        self.navigation_result(session, key, reached, link).await
    }

    pub(crate) fn ensure_site_open(&self, url: &str) -> Result<(), RequestFailure> {
        let Some(site) = self.registrable_site(url) else {
            return Ok(());
        };
        let wall = self.moment().pacer_wall();
        self.pacing
            .borrow()
            .pacer
            .ensure_open(&site, wall)
            .map_err(pacing_refusal)
    }

    pub(crate) async fn check_readable(
        &self,
        tab: TabId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<(), RequestFailure> {
        if !link.capabilities().contains(Capability::PageSignals) {
            return Ok(());
        }
        let current = match call(
            link,
            ops::ReadCurrentPageSignals {
                tab_id: engine_tab(tab),
            },
            deadline,
        )
        .await
        {
            Ok(current) => signals(current),
            Err(EngineFailure::ViewerShown) => return Ok(()),
            Err(failure) => return Err(failure.into()),
        };
        self.absorb_page_loads(link);
        let refusal = self
            .pacing
            .borrow_mut()
            .world()
            .reading_refusal(tab, current, self.moment(), |site, breaker| {
                self.save_breaker(site, breaker)
            })
            .map_err(|_| EngineFailure::Unexpected)?;
        match refusal {
            Some(refusal) => Err(refusal.into()),
            None => Ok(()),
        }
    }

    pub(crate) async fn clear_challenge(
        &self,
        session: SessionId,
        tab: TabId,
        page: Page,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: Option<&Context>,
    ) -> Result<Page, RequestFailure> {
        let reached = self
            .navigate(
                session,
                Route::SettleChallenge {
                    tab,
                    page: Box::new(page),
                    landing: None,
                },
                TabKind::SignedIn,
                link,
                deadline,
                base,
            )
            .await?;
        Ok(reached.page)
    }

    pub async fn record_page_loads(
        &self,
        session: SessionId,
        base: &Context,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) {
        let owned: BTreeSet<TabId> = self
            .tabs
            .borrow()
            .session_tab_ids(session)
            .into_iter()
            .collect();
        self.absorb_page_loads(link);
        let now = self.moment();
        let begun = {
            let mut pacing = self.pacing.borrow_mut();
            Recording::begin(owned, now, &mut pacing.world())
        };
        let limit = self
            .clock
            .monotonic()
            .saturating_add(betake_core::Span::from_micros(RECORDING_LIMIT_US));
        let mut progress = begun.progress;
        let mut effects = begun.effects;
        let mut reading: Option<(betake_core::navigation::CallId, Asked<'_>)> = None;
        let mut clearing = None;
        loop {
            for effect in effects.drain(..) {
                match effect {
                    RecordingEffect::Read {
                        call: id,
                        tab,
                        load,
                    } => {
                        let read: Asked<'_> = Box::pin(async move {
                            let read = call(
                                link,
                                ops::ReadPageSignals {
                                    tab_id: engine_tab(tab),
                                    load: engine_load(&load),
                                },
                                None,
                            )
                            .await;
                            Answer::Signals(read.ok().map(signals))
                        });
                        reading = Some((id, read));
                    }
                    RecordingEffect::ClearChallenge {
                        call: id,
                        tab,
                        page,
                        landing,
                    } => {
                        clearing = Some((
                            id,
                            Route::SettleChallenge {
                                tab,
                                page: Box::new(page),
                                landing: Some(Box::new(landing)),
                            },
                        ));
                    }
                    RecordingEffect::Abandon(id) => {
                        if reading.as_ref().is_some_and(|(asking, _)| *asking == id) {
                            reading = None;
                        }
                    }
                    RecordingEffect::SaveBreaker { site, breaker } => {
                        self.save_breaker(&site, breaker);
                    }
                    RecordingEffect::Append(row) => {
                        let launch = self.pacing.borrow().launch_config.clone();
                        if let Some(load) = page_load_row(&row, &launch) {
                            self.append(base.clone(), Kind::PageLoad(load));
                        }
                    }
                }
            }
            let recording = match progress {
                RecordingProgress::Done => return,
                RecordingProgress::Running(recording) => recording,
            };
            let event = if let Some((id, route)) = clearing.take() {
                let _ = self
                    .navigate(
                        session,
                        route,
                        TabKind::SignedIn,
                        link,
                        deadline,
                        Some(base),
                    )
                    .await;
                RecordingEvent::Cleared { call: id }
            } else {
                let wake_at = recording.wake_at();
                let answered = async {
                    match reading.as_mut() {
                        Some((id, future)) => (*id, future.await),
                        None => pending().await,
                    }
                };
                let woken = async {
                    match wake_at {
                        Some(at) => self.clock.sleep_until(at).await,
                        None => pending().await,
                    }
                };
                match first(answered, first(woken, self.clock.sleep_until(limit))).await {
                    First::Left((id, Answer::Signals(signals))) => {
                        reading = None;
                        RecordingEvent::Signals { call: id, signals }
                    }
                    First::Left(_) | First::Right(First::Left(())) => RecordingEvent::Tick,
                    First::Right(First::Right(())) => return,
                }
            };
            let now = self.moment();
            let stepped = {
                let mut pacing = self.pacing.borrow_mut();
                recording.step(event, now, &mut pacing.world())
            };
            progress = stepped.progress;
            effects = stepped.effects;
        }
    }
}

#[cfg(test)]
mod tests;
