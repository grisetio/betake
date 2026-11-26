#[cfg(test)]
mod custody {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use betake_core::handoff_machine::{
        Arrival, Custody, Effect, Ending, EndsAt, Farewell, HandedBack, Handoff, PageSeen, Start,
        TakeBack, ViewAccess, ViewEntry, ViewFallback, ViewerId, ViewerIdentity, refuse_start,
        take_back_target,
    };
    use betake_core::{ErrorCode, Monotonic, Span, TabId, Wall};
    use betake_protocol::{JsonString, Object, Value, decode_payload, encode_frame};

    const AGENT: &str = "agent";
    const VIEW_FAILED: &str = "the view could not open";
    const FALLBACKS: [ViewFallback; 3] = [
        ViewFallback::NoCandidates,
        ViewFallback::IceTimeout,
        ViewFallback::NoH264,
    ];

    type Key = (String, TabId);

    fn scenarios() -> Vec<Value> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/core/handoff/custody.json");
        let recorded = std::fs::read_to_string(path).unwrap();
        let wrapped = decode_payload(format!("{{\"scenarios\":{recorded}}}").as_bytes()).unwrap();
        let Some(Value::Array(scenarios)) = wrapped.get("scenarios") else {
            panic!("custody.json is not a list");
        };
        scenarios.clone()
    }

    fn object(value: &Value) -> &Object {
        let Value::Object(object) = value else {
            panic!("{value:?} is not an object");
        };
        object
    }

    fn field<'a>(object: &'a Object, key: &str) -> &'a Value {
        object
            .get(key)
            .unwrap_or_else(|| panic!("{object:?} has no {key}"))
    }

    fn list(value: &Value) -> &[Value] {
        let Value::Array(items) = value else {
            panic!("{value:?} is not a list");
        };
        items
    }

    fn text(value: &Value) -> String {
        let Value::String(text) = value else {
            panic!("{value:?} is not a string");
        };
        text.to_utf8().unwrap()
    }

    fn present(value: &Value) -> Option<&Value> {
        (*value != Value::Null).then_some(value)
    }

    fn maybe_text(value: &Value) -> Option<String> {
        present(value).map(text)
    }

    fn flag(value: &Value) -> bool {
        let Value::Bool(flag) = value else {
            panic!("{value:?} is not a bool");
        };
        *flag
    }

    fn integer(value: &Value) -> i64 {
        let Value::Integer(integer) = value else {
            panic!("{value:?} is not an integer");
        };
        integer.as_i64().unwrap()
    }

    fn micros(value: &Value) -> u64 {
        u64::try_from(integer(value)).unwrap()
    }

    fn tab(value: &Value) -> Option<TabId> {
        maybe_text(value).map(|tab| TabId::parse(&tab).unwrap())
    }

    fn string(text: &str) -> Value {
        Value::String(JsonString::from(text))
    }

    fn ordered(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Object {
        let mut object = Object::new();
        for (key, value) in pairs {
            object.insert(key, value);
        }
        object
    }

    fn error(code: ErrorCode, detail: &str) -> Object {
        ordered([("code", string(code.as_str())), ("detail", string(detail))])
    }

    fn assert_same(produced: &Value, recorded: &Value, context: &str) {
        let json = |value: &Value| {
            let frame = encode_frame(&ordered([("value", value.clone())])).unwrap();
            String::from_utf8(frame[4..].to_vec()).unwrap()
        };
        assert_eq!(json(produced), json(recorded), "{context}");
    }

    fn fallback(name: &str) -> ViewFallback {
        FALLBACKS
            .into_iter()
            .find(|fallback| fallback.as_str() == name)
            .unwrap()
    }

    fn entry(recorded: &Object) -> ViewEntry {
        let access = match maybe_text(field(recorded, "link")) {
            Some(link) => ViewAccess::Link(link),
            None => ViewAccess::Unavailable(maybe_text(field(recorded, "unavailable"))),
        };
        ViewEntry {
            access,
            warning: maybe_text(field(recorded, "warning")),
        }
    }

    fn custody_state(custody: &Custody) -> Value {
        let outcome = |outcome: Option<&'static str>| outcome.map_or(Value::Null, string);
        Value::Object(match custody {
            Custody::Agent { seen, ended } => ordered([
                (
                    "ended",
                    outcome(ended.map(|ended| Ending::from(ended).outcome().as_str())),
                ),
                ("with", string("agent")),
                ("seen", Value::Bool(*seen == PageSeen::Seen)),
            ]),
            Custody::Person(handoff) => ordered([
                ("ended", Value::Null),
                ("with", string("person")),
                (
                    "ending",
                    outcome(handoff.ending().map(|ending| ending.as_str())),
                ),
                ("viewing", Value::Bool(handoff.viewing())),
                ("armed", Value::Bool(handoff.deadline().is_some())),
            ]),
        })
    }

    #[derive(Default)]
    struct Outcome {
        result: Option<Object>,
        error: Option<Object>,
    }

    #[derive(Default)]
    struct Broker {
        tabs: Vec<(Key, Custody)>,
        viewers: HashMap<String, ViewerId>,
        names: HashMap<ViewerId, String>,
        connections: u64,
        return_held: bool,
        farewells_held: bool,
        unsent: Vec<(usize, ViewerId, Farewell)>,
        effects: Vec<String>,
        farewells: Object,
    }

    impl Broker {
        fn index(&mut self, session: &str, tab: TabId) -> usize {
            let key = (session.to_owned(), tab);
            self.tabs
                .iter()
                .position(|(known, _)| *known == key)
                .unwrap_or_else(|| {
                    self.tabs.push((key, Custody::default()));
                    self.tabs.len() - 1
                })
        }

        fn custody(&mut self, session: &str, tab: TabId) -> &mut Custody {
            let index = self.index(session, tab);
            &mut self.tabs[index].1
        }

        fn note(&mut self, effects: impl IntoIterator<Item = Effect>, now: Monotonic) {
            self.effects
                .extend(effects.into_iter().map(|effect| match effect {
                    Effect::Journal(phase) => format!("journal:{}", phase.as_str()),
                    Effect::ArmTimer { at } => {
                        format!("arm_timer:{}", at.saturating_since(now).as_micros())
                    }
                    Effect::OpenView => "open_view".to_owned(),
                    Effect::RevokeView => "revoke_view".to_owned(),
                    Effect::NoteSessionActivity => "session_active".to_owned(),
                    Effect::ForgetObservations => "forget_observations".to_owned(),
                }));
        }

        fn farewell(&mut self, viewer: ViewerId, farewell: Farewell) {
            let name = self.names[&viewer].clone();
            self.viewers.remove(&name);
            self.farewells.insert(
                name.as_str(),
                Value::Object(ordered([
                    (
                        "messages",
                        Value::Array(farewell.message().map(Value::Object).into_iter().collect()),
                    ),
                    (
                        "close",
                        Value::Integer(i64::from(farewell.close_code()).into()),
                    ),
                ])),
            );
        }

        fn ending(&mut self, index: usize, effects: Vec<Effect>, now: Monotonic) {
            self.note(effects, now);
            let Some(handoff) = self.tabs[index].1.handed_over_mut() else {
                return;
            };
            if handoff.ending().is_none() {
                return;
            }
            let Some(viewer) = handoff.viewer() else {
                return;
            };
            let farewell = handoff.farewell(viewer);
            if !self.farewells_held {
                handoff.viewer_closed(viewer);
                self.farewell(viewer, farewell);
            } else if !self.unsent.iter().any(|(_, unsent, _)| *unsent == viewer) {
                self.unsent.push((index, viewer, farewell));
            }
        }

        fn send_farewells(&mut self) {
            self.farewells_held = false;
            for (index, viewer, farewell) in std::mem::take(&mut self.unsent) {
                if let Some(handoff) = self.tabs[index].1.handed_over_mut() {
                    handoff.viewer_closed(viewer);
                }
                self.farewell(viewer, farewell);
            }
        }

        fn give_back(&mut self, index: usize) -> Option<Ending> {
            let returned = self.tabs[index].1.returned()?;
            self.note(returned.effects, Monotonic::from_micros(0));
            Some(returned.ending)
        }

        fn give_back_returning(&mut self) -> Vec<(TabId, Ending)> {
            (0..self.tabs.len())
                .filter_map(|index| {
                    let tab = self.tabs[index].0.1;
                    self.give_back(index).map(|ending| (tab, ending))
                })
                .collect()
        }

        fn drain_warnings(&mut self, session: &str) -> Value {
            Value::Array(
                self.tabs
                    .iter_mut()
                    .filter(|((owner, _), _)| owner == session)
                    .filter_map(|((_, tab), custody)| custody.fallback_warning(*tab))
                    .map(Value::Object)
                    .collect(),
            )
        }

        fn hand_over(&mut self, step: &Object) -> Outcome {
            let tab = tab(field(step, "tab")).unwrap();
            let current = flag(field(step, "current"));
            let now = Monotonic::from_micros(micros(field(step, "mono_us")));
            let wall = Wall::from_micros(integer(field(step, "wall_us")));
            let timeout = Span::from_micros(micros(field(step, "timeout_us")));
            let entry = present(field(step, "entry")).map(|recorded| entry(object(recorded)));
            let report = |custody: &mut Custody, repeated: bool| Outcome {
                result: Some(
                    custody
                        .handed_over_mut()
                        .unwrap()
                        .report(tab, current, wall, repeated, entry.as_ref().unwrap())
                        .to_object(),
                ),
                error: None,
            };
            let index = self.index(AGENT, tab);
            let custody = &mut self.tabs[index].1;
            if custody.handed_over().is_some() {
                return report(custody, true);
            }
            let view_refusal = maybe_text(field(step, "view_refusal"));
            if let Err(refusal) =
                refuse_start(view_refusal.as_deref(), flag(field(step, "pointer_held")))
            {
                return Outcome {
                    result: None,
                    error: Some(error(refusal.code(), &refusal.to_string())),
                };
            }
            let effects = custody
                .hand_over(Start {
                    site: text(field(step, "site")),
                    reason: text(field(step, "reason")),
                    now,
                    ends_at: EndsAt::after(wall, timeout).unwrap(),
                    timeout,
                })
                .unwrap();
            self.note(effects, now);
            if flag(field(step, "view_opens")) {
                return report(&mut self.tabs[index].1, false);
            }
            let closed = self.tabs[index].1.close();
            self.ending(index, closed, now);
            assert_eq!(Some(Ending::Closed), self.give_back(index));
            self.tabs[index].1.forget_ended();
            Outcome {
                result: None,
                error: Some(error(ErrorCode::BrowserUnavailable, VIEW_FAILED)),
            }
        }

        fn command(&mut self, step: &Object) -> Outcome {
            let session = text(field(step, "session"));
            let Some(tab) = tab(field(step, "tab")) else {
                return Outcome::default();
            };
            let wall = Wall::from_micros(integer(field(step, "wall_us")));
            let custody = self.custody(&session, tab);
            let refused = custody
                .refuse_while_with_person(tab, flag(field(step, "current")), wall)
                .map_err(|refusal| error(refusal.code(), &refusal.to_string()))
                .and_then(|()| {
                    if flag(field(step, "acts_blind")) {
                        custody
                            .refuse_blind_action()
                            .map_err(|refusal| error(refusal.code(), &refusal.to_string()))
                    } else {
                        Ok(())
                    }
                });
            if refused.is_ok() && flag(field(step, "succeeded")) && flag(field(step, "shows_page"))
            {
                custody.page_shown();
            }
            Outcome {
                result: None,
                error: refused.err(),
            }
        }

        fn take_back(&mut self, step: &Object) -> Outcome {
            let session = text(field(step, "session"));
            let now = Monotonic::from_micros(micros(field(step, "mono_us")));
            let held: Vec<TabId> = self
                .tabs
                .iter()
                .filter(|((owner, _), custody)| *owner == session && custody.held())
                .map(|((_, tab), _)| *tab)
                .collect();
            let target = take_back_target(
                maybe_text(field(step, "requested")).as_deref(),
                tab(field(step, "current_tab")),
                &held,
            );
            let recorded = maybe_text(field(step, "target"));
            let tab = match target {
                Ok(tab) => tab,
                Err(refusal) => {
                    assert!(
                        recorded.as_deref().and_then(TabId::parse).is_none(),
                        "take-back target"
                    );
                    return Outcome {
                        result: None,
                        error: Some(error(refusal.code(), &refusal.to_string())),
                    };
                }
            };
            assert_eq!(recorded, Some(tab.to_string()), "take-back target");
            let index = self.index(&session, tab);
            let ending = match self.tabs[index].1.take_back(tab, now) {
                Err(refusal) => {
                    return Outcome {
                        result: None,
                        error: Some(error(refusal.code(), &refusal.to_string())),
                    };
                }
                Ok(TakeBack::Reports(ending)) => ending,
                Ok(TakeBack::Waits { effects }) => {
                    self.ending(index, effects, now);
                    assert_eq!(self.return_held, flag(field(step, "waits")));
                    self.return_held = false;
                    let returned = self.give_back_returning();
                    self.tabs[index].1.forget_ended();
                    returned
                        .into_iter()
                        .find_map(|(returned, ending)| (returned == tab).then_some(ending))
                        .unwrap()
                }
            };
            let report = match ending.still_open() {
                None => HandedBack::Closed { tab },
                Some((outcome, view_fallback)) => {
                    let recorded = object(field(step, "result"));
                    let (url, title) =
                        (text(field(recorded, "url")), text(field(recorded, "title")));
                    return Outcome {
                        result: Some(
                            HandedBack::Returned {
                                tab,
                                current: flag(field(step, "current")),
                                outcome,
                                url: &url,
                                title: &title,
                                view_fallback,
                            }
                            .to_object(),
                        ),
                        error: None,
                    };
                }
            };
            Outcome {
                result: Some(report.to_object()),
                error: None,
            }
        }

        fn advance(&mut self, step: &Object) {
            let now = Monotonic::from_micros(micros(field(step, "mono_us")));
            let mut due: Vec<(Monotonic, usize)> = self
                .tabs
                .iter()
                .enumerate()
                .filter_map(|(index, (_, custody))| {
                    custody
                        .handed_over()?
                        .deadline()
                        .filter(|deadline| *deadline <= now)
                        .map(|deadline| (deadline, index))
                })
                .collect();
            due.sort_unstable();
            for (_, index) in due {
                let effects = self.tabs[index].1.timeout(now);
                self.ending(index, effects, now);
                if !self.return_held {
                    self.give_back(index);
                }
            }
        }

        fn viewer_connects(&mut self, step: &Object) -> Value {
            let name = text(field(step, "viewer"));
            let tab = tab(field(step, "tab")).unwrap();
            let index = self.index(AGENT, tab);
            let Some(handoff) = self.tabs[index].1.handed_over_mut() else {
                return string("no_link");
            };
            let identity = match maybe_text(field(step, "identity")) {
                None => None,
                Some(text) => match ViewerIdentity::parse(&text) {
                    Some(identity) => Some(identity),
                    None => return string("bad_identity"),
                },
            };
            self.connections += 1;
            let viewer = ViewerId::new(self.connections);
            self.viewers.insert(name.clone(), viewer);
            self.names.insert(viewer, name);
            match handoff.viewer_arrives(viewer, identity) {
                Arrival::Ending => string("ending"),
                Arrival::Superseded => {
                    self.farewell(viewer, Farewell::Replaced);
                    string("superseded")
                }
                Arrival::Admitted { replaces } => {
                    let greeting = handoff.greeting();
                    if let Some(replaced) = replaces {
                        let farewell = handoff.farewell(replaced.viewer);
                        handoff.viewer_closed(replaced.viewer);
                        self.farewell(replaced.viewer, farewell);
                    }
                    assert_same(
                        &Value::Object(greeting),
                        field(step, "greeting"),
                        "greeting",
                    );
                    string("admitted")
                }
            }
        }

        fn handoff_on(&mut self, step: &Object) -> &mut Handoff {
            let tab = tab(field(step, "tab")).unwrap();
            self.custody(AGENT, tab).handed_over_mut().unwrap()
        }

        fn tab_closes(&mut self, step: &Object) {
            let tab = tab(field(step, "tab")).unwrap();
            let now = Monotonic::from_micros(micros(field(step, "mono_us")));
            for index in 0..self.tabs.len() {
                if self.tabs[index].0.1 != tab {
                    continue;
                }
                let effects = self.tabs[index].1.close();
                self.ending(index, effects, now);
                if !self.return_held {
                    self.give_back(index);
                }
            }
        }

        fn browser_stops(&mut self, step: &Object) {
            let now = Monotonic::from_micros(micros(field(step, "mono_us")));
            assert!(!self.return_held);
            for index in 0..self.tabs.len() {
                let effects = self.tabs[index].1.close();
                self.ending(index, effects, now);
                self.give_back(index);
            }
            for (_, custody) in &mut self.tabs {
                custody.page_shown();
            }
        }

        fn session_forgotten(&mut self, step: &Object) {
            let session = text(field(step, "session"));
            for ((owner, _), custody) in &mut self.tabs {
                if *owner == session && custody.handed_over().is_none() {
                    *custody = Custody::default();
                }
            }
        }

        fn play(&mut self, step: &Object, context: &str) {
            self.effects.clear();
            self.farewells = Object::new();
            let session = || text(field(step, "session"));
            let now = || Monotonic::from_micros(micros(field(step, "mono_us")));
            let outcome = match text(field(step, "do")).as_str() {
                "hand_over" => Some((self.hand_over(step), AGENT.to_owned())),
                "command" => Some((self.command(step), session())),
                "take_back" => Some((self.take_back(step), session())),
                "advance" => {
                    self.advance(step);
                    None
                }
                "viewer_connects" => {
                    let arrival = self.viewer_connects(step);
                    assert_same(&arrival, field(step, "arrival"), context);
                    None
                }
                "viewer_leaves" => {
                    let viewer = self.viewers.remove(&text(field(step, "viewer"))).unwrap();
                    self.handoff_on(step).viewer_closed(viewer);
                    None
                }
                "person_types" => {
                    let now = now();
                    let activity = self.handoff_on(step).activity_mut();
                    activity.forwarding_began(now);
                    activity.forwarding_ended(now);
                    None
                }
                "forward_begins" => {
                    let now = now();
                    self.handoff_on(step).activity_mut().forwarding_began(now);
                    None
                }
                "forward_ends" => {
                    let now = now();
                    self.handoff_on(step).activity_mut().forwarding_ended(now);
                    None
                }
                "person_steps_back" => {
                    let now = now();
                    self.handoff_on(step).activity_mut().note_input(now);
                    None
                }
                "viewer_says" => None,
                "view_falls_back" => {
                    let fallback = fallback(&text(field(step, "fallback")));
                    self.handoff_on(step).view_fell_back(fallback);
                    None
                }
                "hold_return" => {
                    self.return_held = true;
                    None
                }
                "hold_farewells" => {
                    self.farewells_held = true;
                    None
                }
                "farewells_sent" => {
                    self.send_farewells();
                    None
                }
                "return_completes" => {
                    self.return_held = false;
                    let returned: Vec<Value> = self
                        .give_back_returning()
                        .into_iter()
                        .map(|(tab, _)| string(&tab.to_string()))
                        .collect();
                    assert_same(
                        &Value::Array(returned),
                        field(step, "tabs_returned"),
                        context,
                    );
                    None
                }
                "tab_closes" => {
                    self.tab_closes(step);
                    None
                }
                "browser_stops" => {
                    self.browser_stops(step);
                    None
                }
                "session_forgotten" => {
                    self.session_forgotten(step);
                    None
                }
                other => panic!("{context}: no step {other}"),
            };
            if let Some((outcome, session)) = outcome {
                self.check_outcome(step, outcome, &session, context);
            }
            if let Some(recorded) = step.get("farewells") {
                assert_same(
                    &Value::Object(std::mem::take(&mut self.farewells)),
                    recorded,
                    &format!("{context}: farewells"),
                );
            }
            let effects = Value::Array(self.effects.iter().map(|effect| string(effect)).collect());
            assert_same(
                &effects,
                field(step, "effects"),
                &format!("{context}: effects"),
            );
            self.check_tabs(object(field(step, "tabs")), context);
        }

        fn check_outcome(&mut self, step: &Object, outcome: Outcome, session: &str, context: &str) {
            let warnings = self.drain_warnings(session);
            assert_same(
                &warnings,
                field(step, "warnings"),
                &format!("{context}: warnings"),
            );
            let recorded_error = step.get("error").map(object);
            let gated = recorded_error.filter(|recorded| recorded.get("detail").is_some());
            assert_same(
                &outcome.error.map_or(Value::Null, Value::Object),
                &gated.cloned().map_or(Value::Null, Value::Object),
                &format!("{context}: error"),
            );
            assert_same(
                &outcome.result.map_or(Value::Null, Value::Object),
                step.get("result").unwrap_or(&Value::Null),
                &format!("{context}: result"),
            );
        }

        fn check_tabs(&mut self, recorded: &Object, context: &str) {
            for (name, state) in recorded.iter() {
                let name = name.to_utf8().unwrap();
                let (session, tab) = name.split_once('/').unwrap();
                let tab = TabId::parse(tab).unwrap();
                let produced = custody_state(self.custody(session, tab));
                assert_same(&produced, state, &format!("{context}: custody of {name}"));
            }
        }
    }

    #[test]
    fn custody_does_what_the_broker_did() {
        let scenarios = scenarios();
        assert!(!scenarios.is_empty());
        for scenario in &scenarios {
            let scenario = object(scenario);
            let name = text(field(scenario, "name"));
            let mut broker = Broker::default();
            for (number, step) in list(field(scenario, "steps")).iter().enumerate() {
                broker.play(object(step), &format!("{name} step {number}"));
            }
        }
    }
}
