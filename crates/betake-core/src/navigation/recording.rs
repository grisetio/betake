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
use super::{CallId, Page, World};

pub const CLASSIFICATION_BUDGET_SECONDS: f64 = 0.25;
const STATUS_ONLY_CONTENT_TYPE: &str = "text/html";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingEvent {
    Tick,
    Signals {
        call: CallId,
        signals: Option<PageSignals>,
    },
    Cleared {
        call: CallId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingEffect {
    Read {
        call: CallId,
        tab: TabId,
        load: PageLoad,
    },
    ClearChallenge {
        call: CallId,
        tab: TabId,
        page: Page,
        landing: Classification,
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
enum Awaiting {
    Signals {
        until: Monotonic,
    },
    Clearing {
        landing: Classification,
        after_serial: u64,
    },
}

#[derive(Debug, Clone)]
struct Reading {
    call: CallId,
    awaiting: Awaiting,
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
        PageClass::Challenge => matches!(outcome, Some(ChallengeOutcome::Unresolved)),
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
        shown_frame_urls: Vec::new(),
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
                                awaiting: Awaiting::Signals {
                                    until: tick_due(pass.now.seconds() + budget, pass.now),
                                },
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
        match &self.reading.awaiting {
            Awaiting::Signals { until } => Some(*until),
            Awaiting::Clearing { .. } => None,
        }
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
        let (classification, outcome) = match (event, &self.reading.awaiting) {
            (RecordingEvent::Tick, Awaiting::Signals { until }) if now.has_reached(*until) => {
                pass.effects
                    .push(RecordingEffect::Abandon(self.reading.call));
                (Classification::unclassified(), None)
            }
            (RecordingEvent::Signals { call, signals }, Awaiting::Signals { .. })
                if call == self.reading.call =>
            {
                match signals {
                    Some(signals) => {
                        let classification = pass.world.classifier.classify(&signals);
                        if classification.page_class == PageClass::Challenge {
                            return self.clear(signals, classification, pass);
                        }
                        (classification, None)
                    }
                    None => (Classification::unclassified(), None),
                }
            }
            (
                RecordingEvent::Cleared { call },
                Awaiting::Clearing {
                    landing,
                    after_serial,
                },
            ) if call == self.reading.call => {
                match pass
                    .world
                    .loads
                    .take_resolution_since(self.reading.tab, *after_serial)
                {
                    Some(resolution) => (resolution.classification, Some(resolution.outcome)),
                    None => (landing.clone(), None),
                }
            }
            (
                RecordingEvent::Tick
                | RecordingEvent::Signals { .. }
                | RecordingEvent::Cleared { .. },
                Awaiting::Signals { .. } | Awaiting::Clearing { .. },
            ) => {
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
            outcome,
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

    fn clear(
        mut self,
        signals: PageSignals,
        landing: Classification,
        mut pass: Pass<'_, '_>,
    ) -> RecordingStepped {
        self.calls += 1;
        let call = CallId(self.calls);
        pass.effects.push(RecordingEffect::ClearChallenge {
            call,
            tab: self.reading.tab,
            page: Page {
                url: signals.url,
                title: signals.title,
            },
            landing: landing.clone(),
        });
        self.reading.call = call;
        self.reading.awaiting = Awaiting::Clearing {
            landing,
            after_serial: pass.world.loads.resolution_mark(),
        };
        RecordingStepped {
            progress: RecordingProgress::Running(self),
            effects: pass.effects,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use betake_classifier::{
        AbckState, CONTENT_RULES, ChallengeOutcome, Classification, PageClass, PageClassifier,
        PageSignals,
    };

    use super::{Recording, RecordingEffect, RecordingEvent, RecordingProgress, RecordingStepped};
    use crate::ids::TabId;
    use crate::navigation::{ChallengeResolution, Moment, PageLoad, PageLoadLog, World};
    use crate::site_pacing::SitePacer;
    use crate::site_refusal::SiteRefusal;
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

    const CHALLENGE_URL: &str =
        "https://shop.example.com/cdn-cgi/challenge-platform/h/g/orchestrate";

    fn moment() -> Moment {
        Moment {
            monotonic: Monotonic::from_micros(0),
            wall: Wall::from_micros(1_772_366_400_000_000),
        }
    }

    fn checking() -> PageSignals {
        PageSignals {
            url: URL.to_owned(),
            title: "Just a moment...".to_owned(),
            status: Some(200),
            frame_urls: Vec::new(),
            shown_frame_urls: Vec::new(),
            cookie_names: Vec::new(),
            abck_state: AbckState::Absent,
            body_prefix: "Checking your browser".to_owned(),
            body_length: 21,
            link_count: 0,
            control_count: 0,
            content_type: "text/html".to_owned(),
        }
    }

    fn running(stepped: RecordingStepped) -> (Recording, Vec<RecordingEffect>) {
        match stepped.progress {
            RecordingProgress::Running(recording) => (recording, stepped.effects),
            RecordingProgress::Done => panic!("{:?}", stepped.effects),
        }
    }

    #[test]
    fn a_recorded_block_applies_only_to_the_latest_document_in_its_tab() {
        let classifier = PageClassifier::load().unwrap();
        let mut world = World {
            pacer: &mut SitePacer::new(Vec::<String>::new()),
            loads: &mut PageLoadLog::new(),
            classifier: &classifier,
        };
        let mut signals = PageSignals {
            title: "Access Denied".into(),
            link_count: 9,
            status: Some(403),
            ..checking()
        };
        world.loads.arrived(
            tab(),
            PageLoad {
                url: signals.url.clone(),
                status: signals.status,
            },
        );
        let (recording, effects) = running(Recording::begin(
            BTreeSet::from([tab()]),
            moment(),
            &mut world,
        ));
        let [RecordingEffect::Read { call, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let recorded = recording.step(
            RecordingEvent::Signals {
                call: *call,
                signals: Some(signals.clone()),
            },
            moment(),
            &mut world,
        );
        assert!(matches!(recorded.effects.as_slice(), [
            RecordingEffect::SaveBreaker { .. },
            RecordingEffect::Append(row)
        ] if row.page_class == PageClass::Blocked && row.http_status == Some(403)));

        signals.status = None;
        signals.url = format!("{URL}#notice");
        assert_eq!(classifier.classify(&signals).page_class, PageClass::Ok);
        assert!(matches!(
            world.reading_refusal(tab(), signals.clone(), moment(), |_, _| panic!(
                "already cooling"
            )),
            Ok(Some(SiteRefusal::Blocked { .. }))
        ));
        signals.url = format!("{URL}?page=2");
        assert!(
            world
                .reading_refusal(tab(), signals.clone(), moment(), |_, _| {})
                .unwrap()
                .is_none()
        );
        signals.url = URL.into();
        world.loads.arrived(
            tab(),
            PageLoad {
                url: URL.into(),
                status: Some(200),
            },
        );
        assert!(
            world
                .reading_refusal(tab(), signals, moment(), |_, _| {})
                .unwrap()
                .is_none()
        );
    }

    fn noticed_challenge(resolved: Option<ChallengeOutcome>) -> Vec<RecordingEffect> {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        loads.arrived(
            tab(),
            PageLoad {
                url: URL.to_owned(),
                status: Some(200),
            },
        );
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let (recording, effects) = running(Recording::begin(
            BTreeSet::from([tab()]),
            moment(),
            &mut world,
        ));
        let [RecordingEffect::Read { call, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let read = RecordingEvent::Signals {
            call: *call,
            signals: Some(checking()),
        };
        let (recording, effects) = running(recording.step(read, moment(), &mut world));
        let [RecordingEffect::ClearChallenge { call, landing, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert_eq!(landing.page_class, PageClass::Challenge);
        assert_eq!(recording.wake_at(), None);
        if let Some(outcome) = resolved {
            world.loads.resolved(
                tab(),
                ChallengeResolution {
                    url: URL.to_owned(),
                    classification: landing.clone(),
                    outcome,
                },
            );
        }
        let stepped = recording.step(
            RecordingEvent::Cleared { call: *call },
            moment(),
            &mut world,
        );
        assert!(matches!(stepped.progress, RecordingProgress::Done));
        stepped.effects
    }

    #[test]
    fn a_challenge_the_recorder_notices_is_cleared_before_its_row_and_keeps_the_site_open() {
        let effects = noticed_challenge(Some(ChallengeOutcome::ClearedAutomatically));
        let [RecordingEffect::Append(row)] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert_eq!(row.page_class, PageClass::Challenge);
        assert_eq!(
            row.challenge_outcome,
            Some(ChallengeOutcome::ClearedAutomatically)
        );
    }

    #[test]
    fn a_challenge_the_recorder_could_not_clear_pauses_its_site_as_unresolved() {
        let effects = noticed_challenge(Some(ChallengeOutcome::Unresolved));
        let [
            RecordingEffect::SaveBreaker { site, .. },
            RecordingEffect::Append(row),
        ] = effects.as_slice()
        else {
            panic!("{effects:?}");
        };
        assert_eq!(site, "example.com");
        assert_eq!(row.challenge_outcome, Some(ChallengeOutcome::Unresolved));
    }

    #[test]
    fn an_aborted_recorder_clear_leaves_its_site_open_and_keeps_older_resolutions() {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        let mut older = unresolved_challenge();
        older.url = "https://other.example/old".to_owned();
        loads.resolved(tab(), older);
        loads.arrived(
            tab(),
            PageLoad {
                url: URL.to_owned(),
                status: Some(200),
            },
        );
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let (recording, effects) = running(Recording::begin(
            BTreeSet::from([tab()]),
            moment(),
            &mut world,
        ));
        let [RecordingEffect::Read { call, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let (recording, effects) = running(recording.step(
            RecordingEvent::Signals {
                call: *call,
                signals: Some(checking()),
            },
            moment(),
            &mut world,
        ));
        let [RecordingEffect::ClearChallenge { call, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let stepped = recording.step(
            RecordingEvent::Cleared { call: *call },
            moment(),
            &mut world,
        );
        assert!(matches!(stepped.progress, RecordingProgress::Done));
        let challenge_rows: Vec<_> = stepped
            .effects
            .iter()
            .filter_map(|effect| match effect {
                RecordingEffect::Append(row) => Some(row),
                RecordingEffect::Read { .. }
                | RecordingEffect::ClearChallenge { .. }
                | RecordingEffect::Abandon(_)
                | RecordingEffect::SaveBreaker { .. } => None,
            })
            .collect();
        assert!(challenge_rows.iter().any(|row| {
            row.site == "example.com"
                && row.page_class == PageClass::Challenge
                && row.challenge_outcome.is_none()
        }));
        assert!(
            !stepped.effects.iter().any(|effect| matches!(
                effect,
                RecordingEffect::SaveBreaker { site, .. } if site == "example.com"
            )),
            "{:?}",
            stepped.effects
        );
        assert!(challenge_rows.iter().any(|row| {
            row.site == "other.example"
                && row.challenge_outcome == Some(ChallengeOutcome::Unresolved)
        }));
    }

    #[test]
    fn a_challenge_load_the_tab_moved_past_keeps_its_site_open() {
        let classifier = PageClassifier::load().unwrap();
        let mut pacer = SitePacer::new(Vec::<String>::new());
        let mut loads = PageLoadLog::new();
        for url in [CHALLENGE_URL, URL] {
            loads.arrived(
                tab(),
                PageLoad {
                    url: url.to_owned(),
                    status: Some(200),
                },
            );
        }
        loads.landed(tab());
        let mut world = World {
            pacer: &mut pacer,
            loads: &mut loads,
            classifier: &classifier,
        };
        let (recording, effects) = running(Recording::begin(
            BTreeSet::from([tab()]),
            moment(),
            &mut world,
        ));
        let [
            RecordingEffect::Append(row),
            RecordingEffect::Read { call, .. },
        ] = effects.as_slice()
        else {
            panic!("{effects:?}");
        };
        assert_eq!(row.page_class, PageClass::Challenge);
        assert_eq!(row.challenge_outcome, None);
        let mut shown = checking();
        shown.title = "Shop".to_owned();
        let read = RecordingEvent::Signals {
            call: *call,
            signals: Some(shown),
        };
        let stepped = recording.step(read, moment(), &mut world);
        assert!(
            stepped
                .effects
                .iter()
                .all(|effect| matches!(effect, RecordingEffect::Append(_))),
            "{:?}",
            stepped.effects
        );
    }
}
