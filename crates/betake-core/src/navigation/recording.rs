use std::collections::{BTreeSet, VecDeque};

use betake_classifier::{
    AbckState, ChallengeOutcome, Classification, PageClass, PageSignals, Site,
};

use crate::ids::TabId;
use crate::site_pacing::{Challenge, SiteBreaker};
use crate::time::Monotonic;

use super::clock::{Moment, tick_due};
use super::loads::{PageLoad, PageLoadRow, PendingLoad};
use super::{CallId, World};

pub const CLASSIFICATION_BUDGET_SECONDS: f64 = 0.25;
const STATUS_ONLY_CONTENT_TYPE: &str = "text/html";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingEvent {
    Tick,
    Signals {
        call: CallId,
        signals: Option<PageSignals>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingEffect {
    Read {
        call: CallId,
        tab: TabId,
        load: PageLoad,
    },
    Abandon(CallId),
    SaveBreaker {
        site: String,
        breaker: SiteBreaker,
    },
    Append(PageLoadRow),
}

#[derive(Debug)]
pub enum RecordingProgress {
    Running(Recording),
    Done,
}

#[derive(Debug)]
pub struct RecordingStepped {
    pub progress: RecordingProgress,
    pub effects: Vec<RecordingEffect>,
}

#[derive(Debug, Clone)]
struct Reading {
    call: CallId,
    until: Monotonic,
    tab: TabId,
    site: Site,
    status: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct Recording {
    owned: BTreeSet<TabId>,
    pending: VecDeque<PendingLoad>,
    classify_until: f64,
    reading: Reading,
    calls: u64,
}

struct Pass<'a, 'w> {
    now: Moment,
    world: &'a mut World<'w>,
    effects: Vec<RecordingEffect>,
}

struct Line<'a> {
    site: &'a Site,
    classification: Classification,
    status: Option<u16>,
    outcome: Option<ChallengeOutcome>,
}

const fn opens_breaker(page_class: PageClass, outcome: Option<ChallengeOutcome>) -> bool {
    match page_class {
        PageClass::Challenge => !matches!(
            outcome,
            Some(ChallengeOutcome::ClearedAutomatically | ChallengeOutcome::ClearedByClick)
        ),
        PageClass::Blocked => true,
        PageClass::Ok
        | PageClass::Consent
        | PageClass::Verification
        | PageClass::Error
        | PageClass::Unclassified => false,
    }
}

fn status_only_signals(load: &PageLoad) -> PageSignals {
    PageSignals {
        url: load.url.clone(),
        title: String::new(),
        status: load.status,
        frame_urls: Vec::new(),
        cookie_names: Vec::new(),
        abck_state: AbckState::Absent,
        body_prefix: String::new(),
        body_length: 0,
        link_count: 0,
        control_count: 0,
        content_type: STATUS_ONLY_CONTENT_TYPE.to_owned(),
    }
}

impl Pass<'_, '_> {
    fn append(&mut self, line: Line<'_>) {
        let site = line.site.as_str();
        if opens_breaker(line.classification.page_class, line.outcome)
            && let Challenge::Opened(breaker) =
                self.world.pacer.challenged(site, self.now.pacer_wall())
        {
            self.effects.push(RecordingEffect::SaveBreaker {
                site: site.to_owned(),
                breaker,
            });
        }
        self.effects.push(RecordingEffect::Append(PageLoadRow {
            site: site.to_owned(),
            page_class: line.classification.page_class,
            vendor: line.classification.vendor,
            rule: line.classification.rule,
            http_status: line.status,
            flags: line.classification.flags,
            challenge_outcome: line.outcome,
        }));
    }
}

struct Queue {
    owned: BTreeSet<TabId>,
    pending: VecDeque<PendingLoad>,
    classify_until: f64,
    calls: u64,
}

impl Queue {
    fn drain(mut self, pass: &mut Pass<'_, '_>) -> RecordingProgress {
        while let Some(PendingLoad { tab, held, current }) = self.pending.pop_front() {
            let Some(site) = pass.world.classifier.registrable_site(&held.load.url) else {
                continue;
            };
            let resolution = match held.resolution {
                Some(resolution) => Some(resolution),
                None => {
                    match pass
                        .world
                        .loads
                        .claim(tab, &held.load.url, pass.world.classifier)
                    {
                        Ok(claimed) => claimed,
                        Err(_) => return RecordingProgress::Done,
                    }
                }
            };
            let outcome = resolution.as_ref().map(|resolution| resolution.outcome);
            let classification = match resolution {
                Some(resolution) => resolution.classification,
                None if current => {
                    let budget = self.classify_until - pass.now.seconds();
                    if budget > 0.0 {
                        self.calls += 1;
                        let call = CallId(self.calls);
                        pass.effects.push(RecordingEffect::Read {
                            call,
                            tab,
                            load: held.load.clone(),
                        });
                        return RecordingProgress::Running(Recording {
                            owned: self.owned,
                            pending: self.pending,
                            classify_until: self.classify_until,
                            reading: Reading {
                                call,
                                until: tick_due(pass.now.seconds() + budget, pass.now),
                                tab,
                                site,
                                status: held.load.status,
                            },
                            calls: self.calls,
                        });
                    }
                    Classification::unclassified()
                }
                None => pass
                    .world
                    .classifier
                    .classify(&status_only_signals(&held.load)),
            };
            if current {
                pass.world.loads.note_site(tab, site.as_str().to_owned());
            }
            pass.append(Line {
                site: &site,
                classification,
                status: held.load.status,
                outcome,
            });
        }
        for resolution in pass.world.loads.take_unclaimed(&self.owned) {
            if let Some(site) = pass.world.classifier.registrable_site(&resolution.url) {
                pass.append(Line {
                    site: &site,
                    classification: resolution.classification,
                    status: None,
                    outcome: Some(resolution.outcome),
                });
            }
        }
        RecordingProgress::Done
    }
}

impl Recording {
    pub fn begin(owned: BTreeSet<TabId>, now: Moment, world: &mut World<'_>) -> RecordingStepped {
        let pending = world.loads.take_pending(&owned);
        let mut pass = Pass {
            now,
            world,
            effects: Vec::new(),
        };
        let progress = Queue {
            owned,
            pending,
            classify_until: now.seconds() + CLASSIFICATION_BUDGET_SECONDS,
            calls: 0,
        }
        .drain(&mut pass);
        RecordingStepped {
            progress,
            effects: pass.effects,
        }
    }

    pub const fn wake_at(&self) -> Option<Monotonic> {
        Some(self.reading.until)
    }

    pub fn step(
        self,
        event: RecordingEvent,
        now: Moment,
        world: &mut World<'_>,
    ) -> RecordingStepped {
        let mut pass = Pass {
            now,
            world,
            effects: Vec::new(),
        };
        let classification = match event {
            RecordingEvent::Tick if now.has_reached(self.reading.until) => {
                pass.effects
                    .push(RecordingEffect::Abandon(self.reading.call));
                Classification::unclassified()
            }
            RecordingEvent::Signals { call, signals } if call == self.reading.call => signals
                .map_or_else(Classification::unclassified, |signals| {
                    pass.world.classifier.classify(&signals)
                }),
            RecordingEvent::Tick | RecordingEvent::Signals { .. } => {
                return RecordingStepped {
                    progress: RecordingProgress::Running(self),
                    effects: pass.effects,
                };
            }
        };
        let Self {
            owned,
            pending,
            classify_until,
            reading,
            calls,
        } = self;
        pass.world
            .loads
            .note_site(reading.tab, reading.site.as_str().to_owned());
        pass.append(Line {
            site: &reading.site,
            classification,
            status: reading.status,
            outcome: None,
        });
        let progress = Queue {
            owned,
            pending,
            classify_until,
            calls,
        }
        .drain(&mut pass);
        RecordingStepped {
            progress,
            effects: pass.effects,
        }
    }
}
