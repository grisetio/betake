use std::collections::{BTreeSet, VecDeque};

use betake_classifier::{
    AbckState, CONTENT_RULES, ChallengeOutcome, Classification, MAX_SITE_LENGTH, PageClass,
    PageSignals, RuleName, Site,
};

use crate::ids::TabId;
use crate::python_text::is_space;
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

fn is_flag(rule: RuleName) -> bool {
    CONTENT_RULES
        .iter()
        .any(|content| content.name == rule && content.is_flag())
}

fn journal_accepts(row: &PageLoadRow) -> bool {
    let site_bounded = !row.site.is_empty()
        && row.site.chars().count() <= MAX_SITE_LENGTH
        && !row.site.chars().any(is_space);
    let scored = match row.page_class {
        PageClass::Ok | PageClass::Unclassified => row.vendor.is_none() && row.rule.is_none(),
        PageClass::Challenge
        | PageClass::Blocked
        | PageClass::Consent
        | PageClass::Verification
        | PageClass::Error => row.vendor.is_some() && row.rule.is_some(),
    };
    let status_valid = row
        .http_status
        .is_none_or(|status| (100..=599).contains(&status));
    let flags_declared = row.flags.iter().collect::<BTreeSet<_>>().len() == row.flags.len()
        && row.flags.iter().all(|flag| is_flag(*flag));
    let outcome_fits = row.challenge_outcome.is_none() || row.page_class == PageClass::Challenge;
    site_bounded && scored && status_valid && flags_declared && outcome_fits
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
        let row = PageLoadRow {
            site: line.site.as_str().to_owned(),
            page_class: line.classification.page_class,
            vendor: line.classification.vendor,
            rule: line.classification.rule,
            http_status: line.status,
            flags: line.classification.flags,
            challenge_outcome: line.outcome,
        };
        if !journal_accepts(&row) {
            return;
        }
        if opens_breaker(row.page_class, row.challenge_outcome)
            && let Challenge::Opened(breaker) = self
                .world
                .pacer
                .challenged(&row.site, self.now.pacer_wall())
        {
            self.effects.push(RecordingEffect::SaveBreaker {
                site: row.site.clone(),
                breaker,
            });
        }
        self.effects.push(RecordingEffect::Append(row));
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use betake_classifier::{
        CONTENT_RULES, ChallengeOutcome, Classification, PageClass, PageClassifier,
    };

    use super::{Recording, RecordingEffect};
    use crate::ids::TabId;
    use crate::navigation::{ChallengeResolution, Moment, PageLoad, PageLoadLog, World};
    use crate::site_pacing::SitePacer;
    use crate::time::{Monotonic, Wall};

    const URL: &str = "https://shop.example.com/";

    fn tab() -> TabId {
        TabId::numbered(NonZeroU64::MIN)
    }

    fn unresolved_challenge() -> ChallengeResolution {
        let rule = CONTENT_RULES
            .iter()
            .find(|rule| rule.page_class == Some(PageClass::Challenge))
            .unwrap();
        let mut classification = Classification::unclassified();
        classification.page_class = PageClass::Challenge;
        classification.vendor = Some(rule.vendor);
        classification.rule = Some(rule.name);
        ChallengeResolution {
            url: URL.to_owned(),
            classification,
            outcome: ChallengeOutcome::Unresolved,
        }
    }

    fn recorded(status: u16) -> Vec<RecordingEffect> {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        loads.arrived(
            tab(),
            PageLoad {
                url: URL.to_owned(),
                status: Some(status),
            },
        );
        loads.landed(tab());
        loads.resolved(tab(), unresolved_challenge());
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let now = Moment {
            monotonic: Monotonic::from_micros(0),
            wall: Wall::from_micros(1_772_366_400_000_000),
        };
        Recording::begin(BTreeSet::from([tab()]), now, &mut world).effects
    }

    #[test]
    fn a_journaled_challenge_opens_the_breaker() {
        let effects = recorded(403);
        assert!(matches!(
            effects.as_slice(),
            [
                RecordingEffect::SaveBreaker { .. },
                RecordingEffect::Append(_)
            ]
        ));
    }

    #[test]
    fn a_row_the_journal_rejects_leaves_the_breaker_shut() {
        assert!(recorded(0).is_empty());
    }
}
