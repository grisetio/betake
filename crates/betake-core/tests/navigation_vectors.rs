use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use betake_classifier::{AbckState, LoadError, PageClassifier, PageSignals};
use betake_core::inputs::{ByteCount, ShownFile};
use betake_core::navigation::{
    Answer, Ask, CallId, Direction, Effect, Ending, Event, Moment, Navigation, Page, PageLoad,
    PageLoadLog, PageLoadRow, Progress, Recording, RecordingEffect, RecordingEvent,
    RecordingProgress, Route, Settled, World,
};
use betake_core::shown_documents::shown_file_entry;
use betake_core::site_pacing::{SiteBreaker, SitePacer, Ticket};
use betake_core::{Deadline, Monotonic, TabId, Wall};
use betake_values::CanonicalUrl;
use serde_json::{Map, Value, json};

const WAIT_UNTIL: &str = "domcontentloaded";
const BROWSER_PAGE: &str = "browser_page";
const MAX_WAKES_PER_TICK: usize = 64;

type Failure = Value;
type File = ShownFile;

fn classifier() -> &'static Result<PageClassifier, LoadError> {
    static CLASSIFIER: OnceLock<Result<PageClassifier, LoadError>> = OnceLock::new();
    CLASSIFIER.get_or_init(PageClassifier::load)
}

fn scenarios() -> Option<Vec<Value>> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/core/navigation.json");
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()?
        .as_array()
        .cloned()
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

fn micros(value: &Value) -> Option<u64> {
    value.as_u64()
}

fn count(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?).ok()
}

fn tab(value: &Value) -> Option<TabId> {
    TabId::parse(text(value)?)
}

fn canonical(value: &Value) -> Option<CanonicalUrl> {
    CanonicalUrl::parse(text(value)?).ok()
}

fn status(value: &Value) -> Option<Option<u16>> {
    match value.as_u64() {
        Some(status) => Some(Some(u16::try_from(status).ok()?)),
        None => value.is_null().then_some(None),
    }
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|entry| text(entry).map(str::to_owned))
        .collect()
}

fn signals(value: &Value) -> Option<PageSignals> {
    let abck = text(&value["abck_state"])?;
    Some(PageSignals {
        url: text(&value["url"])?.to_owned(),
        title: text(&value["title"])?.to_owned(),
        status: status(&value["status"])?,
        frame_urls: strings(&value["frame_urls"])?,
        shown_frame_urls: strings(&value["frame_urls"])?,
        cookie_names: strings(&value["cookie_names"])?,
        abck_state: *AbckState::ALL.iter().find(|state| state.as_str() == abck)?,
        body_prefix: text(&value["body_prefix"])?.to_owned(),
        body_length: count(&value["body_length"])?,
        link_count: count(&value["link_count"])?,
        control_count: count(&value["control_count"])?,
        content_type: text(&value["content_type"])?.to_owned(),
    })
}

fn direction(value: &Value) -> Option<Direction> {
    match text(value)? {
        "back" => Some(Direction::Back),
        "forward" => Some(Direction::Forward),
        _ => None,
    }
}

fn route(value: &Value) -> Option<Route> {
    let (kind, fields) = value.as_object()?.iter().next()?;
    Some(match kind.as_str() {
        "open" => Route::Open {
            tab: tab(&fields["tab"])?,
            url: canonical(&fields["url"])?,
        },
        "reload" => Route::Reload {
            tab: tab(&fields["tab"])?,
            showing: text(&fields["showing"])?.to_owned(),
        },
        "traverse" => Route::Traverse {
            tab: tab(&fields["tab"])?,
            showing: text(&fields["showing"])?.to_owned(),
            direction: direction(&fields["direction"])?,
        },
        "new_tab" => Route::NewTab {
            url: canonical(&fields["url"])?,
        },
        "restore" => Route::Restore {
            tab: tab(&fields["tab"])?,
            url: canonical(&fields["url"])?,
        },
        _ => return None,
    })
}

fn deadline(value: &Value) -> Option<Option<Deadline>> {
    if value.is_null() {
        return Some(None);
    }
    Some(Some(Deadline::new(
        Monotonic::from_micros(micros(&value["started_us"])?),
        micros(&value["timeout_ms"])?,
    )))
}

fn ask_object(ask: &Ask) -> Value {
    match ask {
        Ask::OpenTab => json!({"open_tab": {}}),
        Ask::Navigate { tab, url } => json!({"navigate": {
            "tab": tab.to_string(), "url": url.as_str(), "wait_until": WAIT_UNTIL,
        }}),
        Ask::Reload { tab } => {
            json!({"reload": {"tab": tab.to_string(), "wait_until": WAIT_UNTIL}})
        }
        Ask::Traverse { tab, direction } => json!({"traverse": {
            "tab": tab.to_string(), "direction": direction.as_str(), "wait_until": WAIT_UNTIL,
        }}),
        Ask::ReadSignals { tab } => json!({"read_signals": {"tab": tab.to_string()}}),
        Ask::Url { tab } => json!({"url": {"tab": tab.to_string()}}),
        Ask::Title { tab } => json!({"title": {"tab": tab.to_string()}}),
        Ask::ClickChallengeCheckbox { tab } => {
            json!({"click_checkbox": {"tab": tab.to_string()}})
        }
        Ask::Settle {
            tab,
            quiet_ms,
            timeout_ms,
        } => json!({"settle": {
            "tab": tab.to_string(), "quiet_ms": quiet_ms, "timeout_ms": timeout_ms,
        }}),
        Ask::RecordNavigation { tab, page } => json!({"record_navigation": {
            "tab": tab.to_string(), "url": page.url, "title": page.title,
        }}),
        Ask::ShownFile { tab } => json!({"shown_file": {"tab": tab.to_string()}}),
    }
}

fn row_object(row: &PageLoadRow) -> Value {
    json!({
        "site": row.site,
        "page_class": row.page_class.as_str(),
        "vendor": row.vendor.map(|vendor| vendor.as_str()),
        "rule": row.rule.map(|rule| rule.as_str()),
        "http_status": row.http_status,
        "flags": row.flags.iter().map(|flag| flag.as_str()).collect::<Vec<_>>(),
        "challenge_outcome": row.challenge_outcome.map(|outcome| outcome.as_str()),
    })
}

fn breaker_object(site: &str, breaker: SiteBreaker) -> Value {
    json!({
        "do": "save_breaker",
        "site": site,
        "level": breaker.level().get(),
        "reopens_at": breaker.reopens_at().get(),
    })
}

fn landed_page(answer: &Value) -> Option<Page> {
    Some(Page {
        url: text(&answer["navigated"]["url"])?.to_owned(),
        title: text(&answer["navigated"]["title"])?.to_owned(),
    })
}

fn answered<T>(
    failed: Option<Failure>,
    read: impl FnOnce() -> Option<T>,
) -> Option<Result<T, Failure>> {
    match failed {
        Some(failure) => Some(Err(failure)),
        None => read().map(Ok),
    }
}

fn answer_to(ask: &Value, answer: &Value) -> Option<Answer<Failure, File>> {
    let kind = ask.as_object()?.keys().next()?.as_str();
    let failed = answer.get("failed").cloned();
    Some(match kind {
        "open_tab" => Answer::TabOpened(Ok(tab(&answer["tab_opened"])?)),
        "navigate" | "reload" | "traverse" => {
            Answer::Navigated(answered(failed, || landed_page(answer))?)
        }
        "read_signals" => Answer::Signals(answer.get("signals").and_then(signals)),
        "url" => Answer::Url(answered(failed, || {
            text(&answer["url"]).map(str::to_owned)
        })?),
        "title" => Answer::Title(answered(failed, || {
            text(&answer["title"]).map(str::to_owned)
        })?),
        "click_checkbox" => Answer::Clicked(answer["clicked"].as_bool().unwrap_or(false)),
        "settle" => Answer::Settled(match failed {
            None => Settled::Quiet,
            Some(failure) if failure["code"] == BROWSER_PAGE => Settled::BrowserPage,
            Some(failure) => Settled::Failed(failure),
        }),
        "record_navigation" => Answer::Recorded(answered(failed, || Some(()))?),
        "shown_file" => Answer::ShownFile(answered(failed, || shown_file(&answer["shown_file"]))?),
        _ => return None,
    })
}

fn shown_file(value: &Value) -> Option<Option<ShownFile>> {
    if value.is_null() {
        return Some(None);
    }
    let size = if value["size"].is_null() {
        None
    } else {
        Some(ByteCount::new(value["size"].as_i64()?)?)
    };
    Some(Some(ShownFile {
        url: text(&value["url"])?.to_owned(),
        media_type: text(&value["media_type"])?.to_owned(),
        file_name: text(&value["file_name"])?.to_owned(),
        size,
    }))
}

fn ending_object(route: &Route, ending: &Ending<Failure, File>) -> Option<Value> {
    Some(match ending {
        Ending::Reached(reached) => {
            let mut result = Map::new();
            result.insert("tab_id".to_owned(), json!(reached.tab.to_string()));
            result.insert(route.address_key().to_owned(), json!(reached.page.url));
            result.insert("title".to_owned(), json!(reached.page.title));
            if let Some(file) = &reached.file {
                let entry = shown_file_entry(file).ok()?;
                let mut described = Map::new();
                described.insert("name".to_owned(), json!(entry.name.as_str()));
                described.insert("type".to_owned(), json!(entry.media_type));
                if let Some(size) = entry.size {
                    described.insert("size".to_owned(), json!(size.get()));
                }
                result.insert("file".to_owned(), Value::Object(described));
            }
            json!({"result": result})
        }
        Ending::Refused(refusal) => json!({"error": {
            "code": refusal.code().as_str(), "detail": refusal.to_string(),
        }}),
        Ending::Failed(failure) => json!({"error": failure}),
        Ending::TimedOut | Ending::Broken(_) => {
            let error = ending.outcome_error()?;
            json!({"error": {"code": error.code().as_str(), "detail": error.to_string()}})
        }
    })
}

enum Machine {
    Navigation(Navigation<Failure, File>),
    Recording(Recording),
    Ended,
}

struct Replay<'c> {
    classifier: &'c PageClassifier,
    pacer: SitePacer,
    loads: PageLoadLog,
    wall_epoch_us: i64,
    routes: Vec<Option<Route>>,
    machines: Vec<Machine>,
    outstanding: Vec<Option<(CallId, Value)>>,
    emitted: Vec<Vec<Value>>,
    endings: Vec<Option<Value>>,
}

impl<'c> Replay<'c> {
    fn new(scenario: &Value, classifier: &'c PageClassifier) -> Option<Self> {
        let runs = scenario["runs"].as_array()?.len();
        Some(Self {
            classifier,
            pacer: SitePacer::new(strings(&scenario["account_sites"])?),
            loads: PageLoadLog::new(),
            wall_epoch_us: scenario["wall_epoch_us"].as_i64()?,
            routes: vec![None; runs],
            machines: (0..runs).map(|_| Machine::Ended).collect(),
            outstanding: vec![None; runs],
            emitted: vec![Vec::new(); runs],
            endings: vec![None; runs],
        })
    }

    fn moment(&self, at_us: u64) -> Option<Moment> {
        Some(Moment {
            monotonic: Monotonic::from_micros(at_us),
            wall: Wall::from_micros(self.wall_epoch_us.checked_add(i64::try_from(at_us).ok()?)?),
        })
    }

    fn world(&mut self) -> World<'_> {
        World {
            pacer: &mut self.pacer,
            loads: &mut self.loads,
            classifier: self.classifier,
        }
    }

    fn emit(&mut self, run: usize, at_us: u64, entry: Value) -> Option<()> {
        let mut entry = entry.as_object()?.clone();
        entry.insert("at_us".to_owned(), json!(at_us));
        self.emitted.get_mut(run)?.push(Value::Object(entry));
        Some(())
    }

    fn begin(&mut self, run: usize, entry: &Value, at_us: u64) -> Option<()> {
        let now = self.moment(at_us)?;
        match text(&entry["kind"])? {
            "navigation" => {
                let route = route(&entry["route"])?;
                *self.routes.get_mut(run)? = Some(route.clone());
                let deadline = deadline(&entry["deadline"])?;
                let stepped = Navigation::begin(route, deadline, now, &mut self.world());
                self.navigated(run, stepped.progress, stepped.effects, at_us)
            }
            "recording" => {
                let owned = entry["owned"]
                    .as_array()?
                    .iter()
                    .map(tab)
                    .collect::<Option<BTreeSet<TabId>>>()?;
                let stepped = Recording::begin(owned, now, &mut self.world());
                self.recorded(run, stepped.progress, stepped.effects, at_us)
            }
            _ => None,
        }
    }

    fn take(&mut self, run: usize) -> Option<Machine> {
        Some(std::mem::replace(
            self.machines.get_mut(run)?,
            Machine::Ended,
        ))
    }

    fn step_navigation(
        &mut self,
        run: usize,
        event: Event<Failure, File>,
        at_us: u64,
    ) -> Option<()> {
        let Machine::Navigation(navigation) = self.take(run)? else {
            return None;
        };
        let now = self.moment(at_us)?;
        let stepped = navigation.step(event, now, &mut self.world());
        self.navigated(run, stepped.progress, stepped.effects, at_us)
    }

    fn step_recording(&mut self, run: usize, event: RecordingEvent, at_us: u64) -> Option<()> {
        let Machine::Recording(recording) = self.take(run)? else {
            return None;
        };
        let now = self.moment(at_us)?;
        let stepped = recording.step(event, now, &mut self.world());
        self.recorded(run, stepped.progress, stepped.effects, at_us)
    }

    fn abandoned(&mut self, run: usize, call: CallId, at_us: u64) -> Option<()> {
        let (asked, _) = self.outstanding.get_mut(run)?.take()?;
        (asked == call).then_some(())?;
        self.emit(run, at_us, json!({"do": "abandon"}))
    }

    fn asked(&mut self, run: usize, call: CallId, ask: Value, at_us: u64) -> Option<()> {
        *self.outstanding.get_mut(run)? = Some((call, ask.clone()));
        self.emit(run, at_us, json!({"do": "ask", "ask": ask}))
    }

    fn holder(&self, decision_ticket: Ticket) -> Option<usize> {
        self.machines.iter().position(|machine| {
            matches!(machine, Machine::Navigation(navigation)
                if navigation.ticket() == Some(decision_ticket))
        })
    }

    fn navigated(
        &mut self,
        run: usize,
        progress: Progress<Failure, File>,
        effects: Vec<Effect>,
        at_us: u64,
    ) -> Option<()> {
        match progress {
            Progress::Running(navigation) => {
                *self.machines.get_mut(run)? = Machine::Navigation(*navigation);
            }
            Progress::Ended(ending) => {
                let route = self.routes.get(run)?.as_ref()?;
                let ending = ending_object(route, &ending)?;
                *self.endings.get_mut(run)? = Some(ending);
            }
        }
        for effect in effects {
            match effect {
                Effect::Ask { call, ask } => self.asked(run, call, ask_object(&ask), at_us)?,
                Effect::Abandon(call) => self.abandoned(run, call, at_us)?,
                Effect::Pace(decision) => {
                    let holder = self.holder(decision.ticket)?;
                    self.step_navigation(holder, Event::Paced(decision.step), at_us)?;
                }
                Effect::RecordPacingWait { site, waited_ms } => self.emit(
                    run,
                    at_us,
                    json!({"do": "pacing_wait", "site": site, "wait_ms": waited_ms.get()}),
                )?,
                Effect::SaveBreaker { site, breaker } => {
                    self.emit(run, at_us, breaker_object(&site, breaker))?;
                }
            }
        }
        Some(())
    }

    fn recorded(
        &mut self,
        run: usize,
        progress: RecordingProgress,
        effects: Vec<RecordingEffect>,
        at_us: u64,
    ) -> Option<()> {
        for effect in effects {
            match effect {
                RecordingEffect::Read { call, tab, load } => {
                    let ask = json!({"read_load_signals": {
                        "tab": tab.to_string(), "url": load.url, "status": load.status,
                    }});
                    self.asked(run, call, ask, at_us)?;
                }
                RecordingEffect::ClearChallenge {
                    call, tab, page, ..
                } => {
                    let ask = json!({"clear_challenge": {
                        "tab": tab.to_string(), "url": page.url, "title": page.title,
                    }});
                    self.asked(run, call, ask, at_us)?;
                }
                RecordingEffect::Abandon(call) => self.abandoned(run, call, at_us)?,
                RecordingEffect::SaveBreaker { site, breaker } => {
                    self.emit(run, at_us, breaker_object(&site, breaker))?;
                }
                RecordingEffect::Append(row) => self.emit(
                    run,
                    at_us,
                    json!({"do": "page_load_row", "row": row_object(&row)}),
                )?,
            }
        }
        match progress {
            RecordingProgress::Running(recording) => {
                *self.machines.get_mut(run)? = Machine::Recording(recording);
                Some(())
            }
            RecordingProgress::Done => self.emit(run, at_us, json!({"do": "done"})),
        }
    }

    fn answer(&mut self, run: usize, answer: &Value, at_us: u64) -> Option<()> {
        let (call, ask) = self.outstanding.get_mut(run)?.take()?;
        match self.machines.get(run)? {
            Machine::Navigation(_) => {
                let answer = answer_to(&ask, answer)?;
                self.step_navigation(run, Event::Answer { call, answer }, at_us)
            }
            Machine::Recording(_) => {
                let signals = answer.get("signals").and_then(signals);
                self.step_recording(run, RecordingEvent::Signals { call, signals }, at_us)
            }
            Machine::Ended => None,
        }
    }

    fn tick(&mut self, at_us: u64) -> Option<()> {
        let now = Monotonic::from_micros(at_us);
        for _ in 0..MAX_WAKES_PER_TICK {
            let due = self.machines.iter().position(|machine| match machine {
                Machine::Navigation(navigation) => navigation.wake_at().is_some_and(|at| at <= now),
                Machine::Recording(recording) => recording.wake_at().is_some_and(|at| at <= now),
                Machine::Ended => false,
            });
            let Some(run) = due else {
                return Some(());
            };
            if matches!(self.machines.get(run)?, Machine::Navigation(_)) {
                self.step_navigation(run, Event::Tick, at_us)?;
            } else {
                self.step_recording(run, RecordingEvent::Tick, at_us)?;
            }
        }
        None
    }

    fn play(&mut self, runs: &[Value], step: &Value) -> Option<()> {
        let at_us = micros(&step["at_us"])?;
        let run = match step.get("run") {
            Some(run) => Some(count(run)?),
            None => None,
        };
        match (text(&step["do"])?, run) {
            ("begin", Some(run)) => self.begin(run, runs.get(run)?, at_us),
            ("answer", Some(run)) => self.answer(run, &step["answer"], at_us),
            ("tick", None) => self.tick(at_us),
            ("page_loaded", None) => {
                let load = PageLoad {
                    url: text(&step["url"])?.to_owned(),
                    status: status(&step["status"])?,
                };
                self.loads.arrived(tab(&step["tab"])?, load);
                Some(())
            }
            (_, Some(_)) => Some(()),
            (_, None) => None,
        }
    }
}

fn expected(steps: &[Value], run: usize) -> Option<Vec<Value>> {
    let mut entries = Vec::new();
    for step in steps {
        if step.get("run").and_then(count) != Some(run)
            || matches!(text(&step["do"])?, "begin" | "answer")
        {
            continue;
        }
        let mut step = step.as_object()?.clone();
        step.remove("run");
        entries.push(Value::Object(step));
    }
    Some(entries)
}

#[test]
fn every_recorded_navigation_steps_as_the_python_broker_did() {
    let classifier = classifier().as_ref().unwrap();
    let scenarios = scenarios().unwrap();
    assert!(!scenarios.is_empty());
    for scenario in &scenarios {
        let name = text(&scenario["name"]).unwrap();
        let runs = scenario["runs"].as_array().unwrap();
        let steps = scenario["steps"].as_array().unwrap();
        let mut replay = Replay::new(scenario, classifier).unwrap();
        for (index, step) in steps.iter().enumerate() {
            replay
                .play(runs, step)
                .unwrap_or_else(|| panic!("{name}: step {index} could not be taken: {step}"));
        }
        for (run, entry) in runs.iter().enumerate() {
            assert_eq!(
                expected(steps, run).unwrap(),
                replay.emitted[run],
                "{name}: run {run} did other work"
            );
            if text(&entry["kind"]) == Some("navigation") {
                assert_eq!(
                    Some(&entry["ending"]),
                    replay.endings[run].as_ref(),
                    "{name}: run {run} ended otherwise"
                );
            } else {
                assert!(
                    matches!(replay.machines[run], Machine::Ended),
                    "{name}: recording {run} did not finish"
                );
            }
        }
    }
}
