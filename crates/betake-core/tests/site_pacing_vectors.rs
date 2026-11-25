use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::path::PathBuf;

use betake_core::site_pacing::{
    ACCOUNT_SITE_PACING, ACCOUNT_TIER_SITES, Admission, BREAKER_INITIAL_COOLDOWN_SECONDS,
    BREAKER_MAX_COOLDOWN_SECONDS, BREAKER_RESET_SECONDS, BreakerLevel, BreakerPhase, Challenge,
    ChallengeOutcome, DEFAULT_SITE_PACING, Decision, Monotonic, Now, PACING_GRACE_MS, PacingError,
    PageClass, SiteBreaker, SitePacer, SitePacing, Step, Ticket, UNPACED_SITES, UnixSeconds, Wall,
    opens_breaker,
};
use serde_json::{Value, json};

const PAGE_CLASSES: [(&str, PageClass); 7] = [
    ("ok", PageClass::Ok),
    ("challenge", PageClass::Challenge),
    ("blocked", PageClass::Blocked),
    ("consent", PageClass::Consent),
    ("verification", PageClass::Verification),
    ("error", PageClass::Error),
    ("unclassified", PageClass::Unclassified),
];
const CHALLENGE_OUTCOMES: [(&str, ChallengeOutcome); 3] = [
    (
        "cleared_automatically",
        ChallengeOutcome::ClearedAutomatically,
    ),
    ("cleared_by_click", ChallengeOutcome::ClearedByClick),
    ("unresolved", ChallengeOutcome::Unresolved),
];

fn vectors(name: &str) -> Option<Value> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/core/site-pacing")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn entries<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

fn integer(value: &Value) -> Option<i64> {
    value.as_i64()
}

fn pacing_object(pacing: SitePacing) -> Value {
    json!({"min_gap_seconds": pacing.min_gap_seconds(), "burst": pacing.burst()})
}

fn refusal_object(error: &PacingError) -> Value {
    json!({"code": error.code(), "detail": error.to_string()})
}

fn breaker(row: &Value) -> Option<(String, SiteBreaker)> {
    Some((
        text(&row[0])?.to_owned(),
        SiteBreaker::new(
            BreakerLevel::new(integer(&row[1])?)?,
            UnixSeconds::new(integer(&row[2])?),
        ),
    ))
}

#[test]
fn constants_match_the_python_registry() {
    let rules = vectors("rules.json").unwrap();
    assert_eq!(
        pacing_object(DEFAULT_SITE_PACING),
        rules["pacing"]["default"]
    );
    assert_eq!(
        pacing_object(ACCOUNT_SITE_PACING),
        rules["pacing"]["account"]
    );
    assert!(ACCOUNT_SITE_PACING.min_gap_seconds() > DEFAULT_SITE_PACING.min_gap_seconds());
    assert!(ACCOUNT_SITE_PACING.burst() < DEFAULT_SITE_PACING.burst());
    let mut account_sites = ACCOUNT_TIER_SITES.to_vec();
    account_sites.sort_unstable();
    assert_eq!(json!(account_sites), rules["account_tier_sites"]);
    let mut unpaced = UNPACED_SITES.to_vec();
    unpaced.sort_unstable();
    assert_eq!(json!(unpaced), rules["unpaced_sites"]);
    assert_eq!(json!(PACING_GRACE_MS), rules["pacing_grace_ms"]);
    assert_eq!(
        json!(BREAKER_INITIAL_COOLDOWN_SECONDS),
        rules["breaker_initial_cooldown_seconds"]
    );
    assert_eq!(
        json!(BREAKER_MAX_COOLDOWN_SECONDS),
        rules["breaker_max_cooldown_seconds"]
    );
    assert_eq!(json!(BREAKER_RESET_SECONDS), rules["breaker_reset_seconds"]);
}

#[test]
fn a_pacer_without_operator_sites_paces_python_account_sites_with_the_account_limits() {
    let rules = vectors("rules.json").unwrap();
    let pacer = SitePacer::new(Vec::<String>::new());
    let account_sites = entries(&rules, "account_tier_sites");
    assert!(!account_sites.is_empty());
    for site in account_sites {
        assert_eq!(
            rules["pacing"]["account"],
            pacing_object(pacer.pacing_for(text(site).unwrap())),
            "{site}"
        );
    }
    assert_eq!(
        rules["pacing"]["default"],
        pacing_object(pacer.pacing_for("example.com"))
    );
}

#[test]
fn cooldowns_double_to_the_ceiling_as_python_computes_them() {
    let rules = vectors("rules.json").unwrap();
    let cooldowns = entries(&rules, "cooldown_seconds");
    assert!(!cooldowns.is_empty());
    for pair in cooldowns {
        let level = BreakerLevel::new(integer(&pair[0]).unwrap()).unwrap();
        assert_eq!(
            integer(&pair[1]).unwrap(),
            level.cooldown_seconds(),
            "level {}",
            pair[0]
        );
    }
}

#[test]
fn only_uncleared_challenges_and_blocks_open_the_breaker() {
    let rules = vectors("rules.json").unwrap();
    let cases = entries(&rules, "opens_breaker");
    assert_eq!(
        PAGE_CLASSES.len() * (CHALLENGE_OUTCOMES.len() + 1),
        cases.len()
    );
    for case in cases {
        let page_class = PAGE_CLASSES
            .iter()
            .find(|(name, _)| Some(*name) == text(&case["page_class"]))
            .map(|(_, page_class)| *page_class)
            .unwrap();
        let outcome = case["challenge_outcome"].as_str().map(|wanted| {
            CHALLENGE_OUTCOMES
                .iter()
                .find(|(name, _)| *name == wanted)
                .map(|(_, outcome)| *outcome)
                .unwrap()
        });
        assert_eq!(
            case["opens"].as_bool().unwrap(),
            opens_breaker(page_class, outcome),
            "{case}"
        );
    }
}

#[test]
fn reopen_times_print_as_python_formats_them() {
    let rules = vectors("rules.json").unwrap();
    let times = entries(&rules, "reopen_times");
    assert!(!times.is_empty());
    for pair in times {
        assert_eq!(
            text(&pair[1]).unwrap(),
            UnixSeconds::new(integer(&pair[0]).unwrap()).to_string()
        );
    }
}

#[test]
fn refusal_texts_match_python_byte_for_byte() {
    let rules = vectors("rules.json").unwrap();
    let refusals = entries(&rules, "refusals");
    assert!(!refusals.is_empty());
    for refusal in refusals {
        let site = text(&refusal["site"]).unwrap().to_owned();
        let reopens_at = UnixSeconds::new(refusal["reopens_at"].as_i64().unwrap_or_default());
        let error = match text(&refusal["refusal"]).unwrap() {
            "cooling_down" => PacingError::CoolingDown { site, reopens_at },
            "cooled_by_this_load" => PacingError::CooledByThisLoad { site, reopens_at },
            "blocked" => PacingError::Blocked { site, reopens_at },
            "pacing_timeout" => PacingError::Timeout { site },
            other => panic!("unknown refusal {other}"),
        };
        assert_eq!(
            json!({"code": refusal["code"], "detail": refusal["detail"]}),
            refusal_object(&error)
        );
    }
}

#[test]
fn journal_breaker_values_round_trip_unchanged() {
    for (level, reopens_at) in [
        (1, 1_800_000_600),
        (9, 0),
        (i64::MAX, i64::MAX),
        (1, i64::MIN),
    ] {
        let restored = SiteBreaker::new(
            BreakerLevel::new(level).unwrap(),
            UnixSeconds::new(reopens_at),
        );
        assert_eq!(
            (level, reopens_at),
            (restored.level().get(), restored.reopens_at().get())
        );
    }
    assert_eq!(None, BreakerLevel::new(0));
    assert_eq!(None, BreakerLevel::new(-1));
}

#[test]
fn extreme_restored_breakers_escalate_as_python_ints_do() {
    let now = UnixSeconds::new(1_800_000_000);
    let reopened = SiteBreaker::new(
        BreakerLevel::new(i64::MAX).unwrap(),
        UnixSeconds::new(1_799_999_999),
    );
    let ancient = SiteBreaker::new(BreakerLevel::CEILING, UnixSeconds::new(i64::MIN));
    let far = SiteBreaker::new(BreakerLevel::FIRST, UnixSeconds::new(i64::MAX));

    assert_eq!(
        BreakerLevel::CEILING,
        BreakerPhase::of(Some(reopened), now)
            .challenged(now)
            .breaker()
            .level()
    );
    assert_eq!(
        BreakerLevel::FIRST,
        BreakerPhase::of(Some(ancient), now)
            .challenged(now)
            .breaker()
            .level()
    );
    assert_eq!(
        Challenge::InForce(far),
        BreakerPhase::of(Some(far), now).challenged(now)
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timer {
    Wake,
    GiveUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavState {
    Waiting,
    Navigating,
    Done,
}

#[derive(Debug)]
struct Nav {
    site: String,
    hold: bool,
    ticket: Option<Ticket>,
    state: NavState,
}

#[derive(Default)]
struct Record {
    result: Value,
    started: Vec<String>,
    refused: Vec<Value>,
    waits: Vec<Value>,
    persisted: Vec<Value>,
}

struct Run {
    pacer: SitePacer,
    account_sites: Vec<String>,
    wall_epoch_us: i64,
    now_us: u64,
    navs: BTreeMap<String, Nav>,
    names: BTreeMap<Ticket, String>,
    timers: Vec<(Ticket, Timer, Monotonic)>,
    record: Record,
}

impl Run {
    fn new(script: &Value) -> Option<Self> {
        let account_sites = entries(script, "account_sites")
            .iter()
            .map(|site| text(site).map(str::to_owned))
            .collect::<Option<Vec<String>>>()?;
        Some(Self {
            pacer: SitePacer::new(account_sites.clone()),
            account_sites,
            wall_epoch_us: integer(&script["wall_epoch_us"])?,
            now_us: 0,
            navs: BTreeMap::new(),
            names: BTreeMap::new(),
            timers: Vec::new(),
            record: Record::default(),
        })
    }

    fn now(&self) -> Now {
        Now {
            monotonic: Monotonic::from_micros(self.now_us),
            wall: Wall::from_micros(self.wall_epoch_us.saturating_add_unsigned(self.now_us)),
        }
    }

    fn record_wait(&mut self, site: &str, waited_ms: Option<NonZeroU64>) {
        if let Some(waited) = waited_ms {
            self.record.waits.push(json!([site, waited.get()]));
        }
    }

    fn refuse(&mut self, nav: &str, error: &PacingError) {
        let mut refused = refusal_object(error);
        refused["nav"] = json!(nav);
        self.record.refused.push(refused);
    }

    fn apply_all(&mut self, decisions: Vec<Decision>) -> Option<()> {
        decisions
            .into_iter()
            .try_for_each(|decision| self.apply(decision))
    }

    fn apply(&mut self, Decision { ticket, step }: Decision) -> Option<()> {
        let name = self.names.get(&ticket)?.clone();
        let nav = self.navs.get(&name)?;
        let (site, hold) = (nav.site.clone(), nav.hold);
        self.timers
            .retain(|(timer_ticket, ..)| *timer_ticket != ticket);
        let state = match step {
            Step::Go { waited_ms } => {
                self.record_wait(&site, waited_ms);
                self.record.started.push(name.clone());
                if hold {
                    NavState::Navigating
                } else {
                    let decisions = self.pacer.finish(ticket, self.now());
                    self.apply_all(decisions)?;
                    NavState::Done
                }
            }
            Step::WaitUntil {
                start_at,
                give_up_at,
            } => {
                self.timers.push((ticket, Timer::Wake, start_at));
                self.timers.push((ticket, Timer::GiveUp, give_up_at));
                NavState::Waiting
            }
            Step::WaitForTurn { give_up_at } => {
                self.timers.push((ticket, Timer::GiveUp, give_up_at));
                NavState::Waiting
            }
            Step::Refuse { error, waited_ms } => {
                self.record_wait(&site, waited_ms);
                self.refuse(&name, &error);
                NavState::Done
            }
            Step::Withdrawn { waited_ms } => {
                self.record_wait(&site, waited_ms);
                NavState::Done
            }
        };
        self.navs.get_mut(&name)?.state = state;
        Some(())
    }

    fn navigate(&mut self, step: &Value) -> Option<()> {
        let name = text(&step["nav"])?.to_owned();
        let site = text(&step["site"])?.to_owned();
        let hold = step["hold"].as_bool()?;
        let admission = self
            .pacer
            .navigate(&site, step["timeout_ms"].as_u64()?, self.now());
        let (state, ticket) = match admission {
            Err(error) => {
                self.refuse(&name, &error);
                (NavState::Done, None)
            }
            Ok(Admission::Unpaced) => {
                self.record.started.push(name.clone());
                let state = if hold {
                    NavState::Navigating
                } else {
                    NavState::Done
                };
                (state, None)
            }
            Ok(Admission::Paced(decision)) => (NavState::Waiting, Some(decision)),
        };
        self.navs.insert(
            name.clone(),
            Nav {
                site,
                hold,
                ticket: ticket.as_ref().map(|decision| decision.ticket),
                state,
            },
        );
        match ticket {
            Some(decision) => {
                self.names.insert(decision.ticket, name);
                self.apply(decision)
            }
            None => Some(()),
        }
    }

    fn end(&mut self, name: &str) -> Option<()> {
        let nav = self.navs.get_mut(name)?;
        if nav.state == NavState::Navigating {
            nav.state = NavState::Done;
        }
        let Some(ticket) = nav.ticket else {
            return Some(());
        };
        self.timers
            .retain(|(timer_ticket, ..)| *timer_ticket != ticket);
        let decisions = self.pacer.finish(ticket, self.now());
        self.apply_all(decisions)
    }

    fn next_due(&self, to_us: u64) -> Option<usize> {
        self.timers
            .iter()
            .enumerate()
            .filter(|(_, (.., due))| due.as_micros() <= to_us)
            .min_by_key(|(index, (.., due))| (*due, *index))
            .map(|(index, _)| index)
    }

    fn advance(&mut self, to_us: u64) -> Option<()> {
        while let Some(index) = self.next_due(to_us) {
            let (ticket, timer, due) = self.timers.remove(index);
            self.now_us = self.now_us.max(due.as_micros());
            let decisions = match timer {
                Timer::Wake => self.pacer.wake(ticket, self.now()),
                Timer::GiveUp => self.pacer.give_up(ticket, self.now()),
            };
            self.apply_all(decisions)?;
        }
        self.now_us = to_us;
        Some(())
    }

    fn act(&mut self, step: &Value) -> Option<()> {
        let wall = self.now().wall;
        match text(&step["do"])? {
            "navigate" => self.navigate(step)?,
            "release" | "fail" | "cancel" => self.end(text(&step["nav"])?)?,
            "advance" => self.advance(step["to_us"].as_u64()?)?,
            "challenged" => {
                let site = text(&step["site"])?;
                let challenge = self.pacer.challenged(site, wall);
                let breaker = challenge.breaker();
                let row = [breaker.level().get(), breaker.reopens_at().get()];
                if let Challenge::Opened(_) = challenge {
                    self.record.persisted.push(json!([site, row[0], row[1]]));
                }
                self.record.result = json!(row);
            }
            "ensure_open" => {
                if let Err(error) = self.pacer.ensure_open(text(&step["site"])?, wall) {
                    self.record.result = refusal_object(&error);
                }
            }
            "restart" => self.pacer = SitePacer::new(self.account_sites.clone()),
            "restore" => {
                let breakers = entries(step, "breakers")
                    .iter()
                    .map(breaker)
                    .collect::<Option<Vec<_>>>()?;
                self.pacer.restore(breakers);
            }
            "pacing_for" => {
                self.record.result = pacing_object(self.pacer.pacing_for(text(&step["site"])?));
            }
            _ => return None,
        }
        Some(())
    }

    fn navs_in(&self, state: NavState) -> Vec<&str> {
        self.navs
            .iter()
            .filter(|(_, nav)| nav.state == state)
            .map(|(name, _)| name.as_str())
            .collect()
    }

    fn step(&mut self, step: &Value) -> Option<Value> {
        self.record = Record::default();
        self.act(step)?;
        let cooldowns: Vec<Value> = self
            .pacer
            .open_cooldowns(self.now().wall)
            .into_iter()
            .map(|(site, breaker)| json!([site, breaker.level().get(), breaker.reopens_at().get()]))
            .collect();
        let mut record = std::mem::take(&mut self.record);
        record
            .refused
            .sort_by(|left, right| left["nav"].as_str().cmp(&right["nav"].as_str()));
        let expect = [
            ("result", record.result),
            ("started", json!(record.started)),
            ("refused", json!(record.refused)),
            ("waits", json!(record.waits)),
            ("persisted", json!(record.persisted)),
            ("waiting", json!(self.navs_in(NavState::Waiting))),
            ("navigating", json!(self.navs_in(NavState::Navigating))),
            ("cooldowns", json!(cooldowns)),
        ];
        Some(Value::Object(
            expect
                .into_iter()
                .filter(|(_, value)| match value {
                    Value::Null => false,
                    Value::Array(items) => !items.is_empty(),
                    Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_) => true,
                })
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        ))
    }
}

#[test]
fn scripts_decide_as_the_python_pacer_does() {
    let scripts = vectors("scripts.json").unwrap();
    let scripts = scripts.as_array().unwrap();
    assert!(!scripts.is_empty());
    for script in scripts {
        let name = script["name"].as_str().unwrap();
        let mut run = Run::new(script).unwrap();
        for (index, step) in entries(script, "steps").iter().enumerate() {
            assert_eq!(
                Some(&step["expect"]),
                run.step(step).as_ref(),
                "{name}, step {index}: {step}"
            );
        }
    }
}
