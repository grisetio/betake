#[cfg(test)]
mod vectors;

#[cfg(test)]
mod replay {
    use crate::vectors;
    use std::collections::{HashMap, VecDeque};
    use std::num::NonZeroUsize;

    use betake_core::TabId;
    use betake_core::refs::{
        Document, ElementSearch, HeldAnswer, ListedControl, ObservationRefusal, RefRefusal,
        Replacement, StaleReplay, TabHeldRefs, TabSurvey, Unpublished, Unresolved, WorkspaceRefs,
    };
    use betake_observation::{
        ACTIVE_REFS_KEPT, CheckedMatches, DEFAULT_CONTENT_BYTES, DEFAULT_LIST_ITEMS, ElementMatch,
        ElementTarget, Extent, FindExtent, FindRequest, LookupKind, Mode, ObservationError,
        ObservationFailure, ObservedPage, PageSnapshot, Ref, RefLimits, Role, SUPERSEDED_REFS_KEPT,
        Scope, Snapshot, SnapshotDocument, SnapshotEntry, SnapshotFrame, SnapshotNode,
        SnapshotRequest, split_join,
    };
    use serde_json::{Value, json};

    const STALE_REF: &str = "stale_ref";

    fn text(value: &Value) -> String {
        value.as_str().unwrap().to_owned()
    }

    fn optional(value: &Value) -> Option<String> {
        value.as_str().map(str::to_owned)
    }

    fn count(value: &Value) -> usize {
        usize::try_from(value.as_u64().unwrap()).unwrap()
    }

    fn target(value: &Value) -> Option<ElementTarget> {
        value
            .as_str()
            .map(|token| ElementTarget::new(token).unwrap())
    }

    fn tab(value: &Value) -> TabId {
        TabId::parse(value.as_str().unwrap()).unwrap()
    }

    fn reference(value: &Value) -> Ref {
        Ref::parse(value.as_str().unwrap()).unwrap()
    }

    fn page(value: &Value) -> PageSnapshot {
        let entries = value["document"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let depth = entry["depth"].as_i64().unwrap();
                if entry["kind"] == "frame" {
                    SnapshotEntry::Frame(SnapshotFrame {
                        depth,
                        loaded: entry["loaded"].as_bool().unwrap(),
                        target: target(&entry["target"]),
                        url: optional(&entry["url"]),
                    })
                } else {
                    SnapshotEntry::Node(SnapshotNode {
                        depth,
                        role: text(&entry["role"]),
                        name: optional(&entry["name"]),
                        states: entry["states"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(text)
                            .collect(),
                        target: target(&entry["target"]),
                        interactive: entry["interactive"].as_bool().unwrap(),
                    })
                }
            })
            .collect();
        PageSnapshot {
            url: text(&value["url"]),
            document: SnapshotDocument { entries },
        }
    }

    fn tokens(targets: &[ElementTarget]) -> Value {
        targets
            .iter()
            .map(|target| json!(target.as_str()))
            .collect()
    }

    fn pairs<'a>(refs: impl Iterator<Item = (Ref, &'a ElementTarget)>) -> Value {
        refs.map(|(reference, target)| json!([reference.to_string(), target.as_str()]))
            .collect()
    }

    fn observation_refused(error: ObservationError) -> Value {
        let refused = ObservationRefusal::from(error);
        json!({"code": refused.code().as_str(), "detail": refused.to_string()})
    }

    fn ref_refused(refused: &RefRefusal) -> Value {
        json!({"code": refused.code().as_str(), "detail": refused.to_string()})
    }

    type Outcome = Result<Value, Value>;

    struct Replay {
        limits: RefLimits,
        sessions: HashMap<String, WorkspaceRefs>,
        exchanges: VecDeque<Value>,
        unpublished: HashMap<String, (String, Unpublished<Snapshot>)>,
        surveys: HashMap<String, TabSurvey>,
    }

    impl Replay {
        fn refs(&mut self, workspace: &str) -> &mut WorkspaceRefs {
            let limits = self.limits;
            self.sessions
                .entry(workspace.to_owned())
                .or_insert_with(|| WorkspaceRefs::new(limits))
        }

        fn exchange(&mut self, call: &str, tab: TabId) -> Value {
            let exchange = self
                .exchanges
                .pop_front()
                .unwrap_or_else(|| panic!("no recorded {call}"));
            assert_eq!(call, exchange["call"], "{exchange}");
            assert_eq!(tab.to_string(), exchange["tab"], "{exchange}");
            exchange
        }

        fn capture(
            &mut self,
            tab: TabId,
            scope: Option<&ElementTarget>,
        ) -> Result<ObservedPage, ObservationError> {
            let exchange = self.exchange("capture", tab);
            assert_eq!(
                scope.map_or(Value::Null, |scope| json!(scope.as_str())),
                exchange["target"]
            );
            if exchange["then"] == "document_changed" {
                self.invalidate("tab_in_every_session", "", tab);
            }
            match exchange["failure"].as_str() {
                None => ObservedPage::check(page(&exchange["returned"])),
                Some(failure) => Err(ObservationFailure::parse(failure).unwrap().into()),
            }
        }

        fn same_elements(
            &mut self,
            tab: TabId,
            known: &[ElementTarget],
            found: &[ElementTarget],
        ) -> Vec<Option<i64>> {
            let exchange = self.exchange("same_elements", tab);
            assert_eq!(tokens(known), exchange["known"]);
            assert_eq!(tokens(found), exchange["found"]);
            exchange["returned"]
                .as_array()
                .unwrap()
                .iter()
                .map(Value::as_i64)
                .collect()
        }

        fn held(
            &mut self,
            workspace: &str,
            document: &Document,
            found: &[ElementTarget],
        ) -> TabHeldRefs {
            let Some(query) = self.refs(workspace).held_query(document, found) else {
                return TabHeldRefs::none(*document);
            };
            let same = self.same_elements(document.tab(), query.known(), found);
            query.answer(&same)
        }

        fn ref_now(&mut self, workspace: &str, search: &ElementSearch) -> Option<Ref> {
            let tab = search.tab();
            let wanted = [search.target().clone()];
            if let Some(query) = self.refs(workspace).search_held(search) {
                let same = self.same_elements(tab, query.known(), &wanted);
                match WorkspaceRefs::held_answer(query, &same) {
                    HeldAnswer::Held(held) => return Some(held),
                    HeldAnswer::Unusable => return None,
                    HeldAnswer::NotHeld => {}
                }
            }
            let document = self.refs(workspace).document(tab);
            let surveyed = document.survey(&self.capture(tab, None).ok()?, Scope::Page);
            let present = surveyed.present();
            if present.is_empty() {
                return None;
            }
            let same = self.same_elements(tab, &present, &wanted);
            self.refs(workspace).adopt(search, &surveyed, &same)
        }

        fn observe(
            &mut self,
            workspace: &str,
            tab: TabId,
            scope: Option<&ElementTarget>,
        ) -> Result<(Document, ObservedPage), ObservationError> {
            let document = self.refs(workspace).document(tab);
            Ok((document, self.capture(tab, scope)?))
        }

        fn snapshot(
            &mut self,
            step: &Value,
            workspace: &str,
            tab: TabId,
        ) -> Result<Value, ObservationError> {
            let scope = target(&step["target"]);
            let (document, page) = self.observe(workspace, tab, scope.as_ref())?;
            let held = self.held(workspace, &document, &page.listed());
            let request = SnapshotRequest {
                mode: Mode::All,
                scope: if scope.is_some() {
                    Scope::Element
                } else {
                    Scope::Page
                },
                extent: Extent::Bounded(NonZeroUsize::new(DEFAULT_CONTENT_BYTES).unwrap()),
            };
            let unpublished = self
                .refs(workspace)
                .snapshot(&document, &page, &held, request)?;
            let result = json!({
                "content": unpublished.view().content,
                "refs": pairs(unpublished.refs().iter().map(|(reference, target)| (*reference, target))),
            });
            if step["publish"] == true {
                self.refs(workspace).publish(unpublished)?;
            } else {
                self.unpublished
                    .insert(text(&step["label"]), (workspace.to_owned(), unpublished));
            }
            Ok(result)
        }

        fn find(
            &mut self,
            step: &Value,
            workspace: &str,
            tab: TabId,
        ) -> Result<Value, ObservationError> {
            let request = FindRequest {
                kind: LookupKind::Role,
                query: text(&step["query"]),
                name: None,
                extent: FindExtent::Limit(NonZeroUsize::new(DEFAULT_LIST_ITEMS).unwrap()),
                with_url: false,
            };
            let document = self.refs(workspace).document(tab);
            let exchange = self.exchange("find", tab);
            assert_eq!(
                json!([
                    request.kind.as_str(),
                    request.query,
                    request.adapter_limit()
                ]),
                json!([exchange["kind"], exchange["query"], exchange["limit"]])
            );
            let matches = CheckedMatches::check(
                exchange["returned"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|found| ElementMatch {
                        role: text(&found["role"]),
                        name: optional(&found["name"]),
                        target: target(&found["target"]),
                        text: optional(&found["text"]),
                        name_mismatch: found["name_mismatch"].as_bool().unwrap(),
                    })
                    .collect(),
            )?;
            let held = self.held(workspace, &document, &matches.listed());
            let refs = self.refs(workspace);
            let unpublished = refs
                .find(&document, &matches, &held, &request)?
                .finish(Vec::new())?;
            let published = refs.publish(unpublished)?;
            Ok(json!({
                "refs": pairs(published.refs().iter().map(|(reference, target)| (*reference, target))),
            }))
        }

        fn drive(script: &mut VecDeque<Value>) -> Result<(), Value> {
            let outcome = script.pop_front().unwrap();
            if outcome["outcome"] == "done" {
                return Ok(());
            }
            Err(if outcome["raised_by"] == "engine" {
                assert_eq!(STALE_REF, outcome["code"]);
                observation_refused(ObservationError::StaleRef)
            } else {
                json!({"code": outcome["code"], "detail": outcome["detail"]})
            })
        }

        fn use_ref(
            &mut self,
            step: &Value,
            workspace: &str,
            tab: TabId,
            driven: &mut Vec<String>,
        ) -> Result<(), Value> {
            let mut script: VecDeque<Value> = step["drive"].as_array().unwrap().clone().into();
            let scoped = match self.refs(workspace).resolve(tab, reference(&step["ref"])) {
                Ok(scoped) => scoped,
                Err(Unresolved::Refused(refused)) => return Err(ref_refused(&refused)),
                Err(Unresolved::Superseded(superseded)) => {
                    let now = self.ref_now(workspace, &superseded.search());
                    return Err(ref_refused(&superseded.refusal(now)));
                }
            };
            assert_eq!(tab, scoped.tab());
            assert_eq!(tab, scoped.document().tab());
            assert_eq!(reference(&step["ref"]), scoped.reference());
            driven.push(scoped.target().as_str().to_owned());
            let Err(failed) = Self::drive(&mut script) else {
                return Ok(());
            };
            if failed["code"] != STALE_REF {
                return Err(failed);
            }
            let replay = if step["visible_input"] == "not_started" {
                StaleReplay::BeforeVisibleInput
            } else {
                StaleReplay::Never
            };
            let Some(replacing) = self.refs(workspace).stale_drive(scoped, replay) else {
                return Err(failed);
            };
            let surveyed = self
                .observe(workspace, replacing.tab(), None)
                .map(|(document, page)| document.survey(&page, Scope::Page));
            let Ok(surveyed) = surveyed else {
                return Err(ref_refused(&self.refs(workspace).unobserved(replacing)));
            };
            let limit = count(&step["listing_limit"]);
            match self.refs(workspace).replace(replacing, surveyed, limit) {
                Err(refused) => Err(ref_refused(&refused)),
                Ok(Replacement::Listing(listing)) => {
                    let held = self.held(workspace, &listing.document(), &listing.targets());
                    Err(ref_refused(
                        &self.refs(workspace).replacement_listed(listing, &held),
                    ))
                }
                Ok(Replacement::Retry(retry)) => {
                    assert_eq!(tab, retry.tab());
                    assert_eq!(reference(&step["ref"]), retry.reference());
                    driven.push(retry.target().as_str().to_owned());
                    let again = Self::drive(&mut script);
                    if let Err(failed) = &again
                        && failed["code"] == STALE_REF
                    {
                        self.refs(workspace).retry_stale(retry);
                    }
                    again
                }
            }
        }

        fn invalidate(&mut self, event: &str, workspace: &str, tab: TabId) {
            match event {
                "tab" => self.refs(workspace).invalidate_tab(tab),
                "tab_in_every_session" => {
                    for refs in self.sessions.values_mut() {
                        refs.invalidate_tab(tab);
                    }
                }
                "every_tab" => {
                    for refs in self.sessions.values_mut() {
                        refs.invalidate_all();
                    }
                }
                "session_forgotten" => {
                    self.sessions.remove(workspace);
                }
                other => panic!("unknown event {other}"),
            }
        }

        fn run(&mut self, step: &Value) -> Outcome {
            let workspace = step["workspace"].as_str().unwrap_or_default().to_owned();
            let workspace = workspace.as_str();
            match step["do"].as_str().unwrap() {
                "snapshot" => self
                    .snapshot(step, workspace, tab(&step["tab"]))
                    .map_err(observation_refused),
                "find" => self
                    .find(step, workspace, tab(&step["tab"]))
                    .map_err(observation_refused),
                "survey" => {
                    let (document, page) = self
                        .observe(workspace, tab(&step["tab"]), None)
                        .map_err(observation_refused)?;
                    let surveyed = document.survey(&page, Scope::Page);
                    assert_eq!(tab(&step["tab"]), surveyed.tab());
                    let listed = surveyed
                        .elements()
                        .iter()
                        .map(|element| element.target.as_ref().map(ElementTarget::as_str))
                        .collect();
                    self.surveys.insert(text(&step["label"]), surveyed);
                    Ok(listed)
                }
                "include" => {
                    let element = &self.surveys[step["survey"].as_str().unwrap()].elements()
                        [count(&step["element"])];
                    let (offered, descriptor) =
                        (element.target.clone().unwrap(), element.descriptor.clone());
                    let label = text(&step["label"]);
                    let (workspace, mut unpublished) = self.unpublished.remove(&label).unwrap();
                    let included =
                        self.refs(&workspace)
                            .include(&mut unpublished, offered, descriptor);
                    self.unpublished.insert(label, (workspace, unpublished));
                    Ok(json!(included.to_string()))
                }
                "publish" => {
                    let (workspace, unpublished) = self
                        .unpublished
                        .remove(step["label"].as_str().unwrap())
                        .unwrap();
                    self.refs(&workspace)
                        .publish(unpublished)
                        .map(|_| Value::Null)
                        .map_err(observation_refused)
                }
                "use" => {
                    let mut driven = Vec::new();
                    let outcome = self.use_ref(step, workspace, tab(&step["tab"]), &mut driven);
                    assert_eq!(step["driven"], json!(driven), "{step}");
                    outcome.map(|()| Value::Null)
                }
                "ref_now" => {
                    let search =
                        ElementSearch::of(tab(&step["tab"]), target(&step["target"]).unwrap());
                    Ok(self
                        .ref_now(workspace, &search)
                        .map_or(Value::Null, |now| json!(now.to_string())))
                }
                "invalidate" => {
                    self.invalidate(
                        step["event"].as_str().unwrap(),
                        workspace,
                        tab(&step["tab"]),
                    );
                    Ok(Value::Null)
                }
                other => panic!("unknown step {other}"),
            }
        }

        fn status(refs: &WorkspaceRefs, tab: TabId, number: u64) -> String {
            match refs.resolve(tab, Ref::parse(&format!("@e{number}")).unwrap()) {
                Ok(_) => "active".to_owned(),
                Err(Unresolved::Superseded(superseded)) => {
                    format!("superseded by {}", superseded.by().as_str())
                }
                Err(Unresolved::Refused(refused)) => refused.code().as_str().to_owned(),
            }
        }

        fn state(&self, recorded: &Value) -> Value {
            let fresh = WorkspaceRefs::new(self.limits);
            recorded
                .as_object()
                .unwrap()
                .iter()
                .map(|(workspace, expected)| {
                    let refs = self.sessions.get(workspace).unwrap_or(&fresh);
                    let next = refs.next_number().get();
                    let tabs: serde_json::Map<String, Value> = expected["tabs"]
                        .as_object()
                        .unwrap()
                        .keys()
                        .map(|name| {
                            let tab = TabId::parse(name).unwrap();
                            let state = json!({
                                "active": pairs(refs.active(tab)),
                                "current": refs
                                    .current(tab)
                                    .map(|(reference, _)| reference.to_string())
                                    .collect::<Vec<_>>(),
                                "refs": (1..next)
                                    .map(|number| Self::status(refs, tab, number))
                                    .collect::<Vec<_>>(),
                            });
                            (name.clone(), state)
                        })
                        .collect();
                    (workspace.clone(), json!({"next_ref": next, "tabs": tabs}))
                })
                .collect::<serde_json::Map<String, Value>>()
                .into()
        }
    }

    fn agent_line(error: &Value) -> String {
        format!(
            "{}: {}",
            error["code"].as_str().unwrap(),
            split_join(error["detail"].as_str().unwrap())
        )
    }

    #[test]
    fn every_ref_case_replays_as_python_recorded_it() {
        let vectors = vectors::load("refs.json").unwrap();
        assert_eq!(
            json!([ACTIVE_REFS_KEPT.get(), SUPERSEDED_REFS_KEPT.get()]),
            json!([
                vectors["limits"]["kept_refs"],
                vectors["limits"]["superseded_kept"]
            ])
        );
        let cases = vectors::entries(&vectors, "cases");
        assert!(!cases.is_empty());
        for case in cases {
            let name = &case["name"];
            let mut replay = Replay {
                limits: RefLimits {
                    kept: case["kept_refs"].as_u64().map_or(ACTIVE_REFS_KEPT, |kept| {
                        NonZeroUsize::new(usize::try_from(kept).unwrap()).unwrap()
                    }),
                    superseded: SUPERSEDED_REFS_KEPT,
                },
                sessions: HashMap::new(),
                exchanges: VecDeque::new(),
                unpublished: HashMap::new(),
                surveys: HashMap::new(),
            };
            for (index, step) in vectors::entries(case, "steps").iter().enumerate() {
                replay.exchanges = step["adapter"].as_array().unwrap().clone().into();
                let outcome = replay.run(step);
                assert!(
                    replay.exchanges.is_empty(),
                    "{name} step {index}: unused adapter calls"
                );
                match outcome {
                    Ok(result) => assert_eq!(step["result"], result, "{name} step {index}"),
                    Err(error) => {
                        let recorded = &step["error"];
                        assert_eq!(
                            json!([recorded["code"], recorded["detail"]]),
                            json!([error["code"], error["detail"]]),
                            "{name} step {index}"
                        );
                        if step["do"] == "use" {
                            assert_eq!(
                                recorded["agent"],
                                agent_line(&error),
                                "{name} step {index}"
                            );
                        }
                    }
                }
                assert_eq!(
                    step["state"],
                    replay.state(&step["state"]),
                    "{name} step {index} state"
                );
            }
        }
    }

    #[test]
    fn the_broker_words_each_observation_failure_as_python_does() {
        let vectors = vectors::load("refs.json").unwrap();
        let recorded = vectors::entries(&vectors, "observation_errors");
        let errors = [
            ("MalformedCapture", ObservationError::MalformedCapture),
            ("MalformedMatches", ObservationError::MalformedMatches),
            ("AdapterFailed", ObservationError::AdapterFailed),
            ("NotObservable", ObservationError::NotObservable),
            ("FileViewer", ObservationError::FileViewer),
            ("BrowserCrashed", ObservationError::BrowserCrashed),
            ("BrowserPage", ObservationError::BrowserPage),
            ("StaleRef", ObservationError::StaleRef),
            ("RefNotFound", ObservationError::RefNotFound),
            ("StateChanged", ObservationError::StateChanged),
            ("OutputTooLarge", ObservationError::OutputTooLarge),
        ];
        assert_eq!(errors.len(), recorded.len());
        for ((variant, error), recorded) in errors.into_iter().zip(recorded) {
            assert_eq!(variant, recorded["variant"]);
            assert_eq!(
                recorded["engine"],
                json!({"code": error.code().as_str(), "detail": error.to_string()}),
                "{variant}"
            );
            assert_eq!(recorded["broker"], observation_refused(error), "{variant}");
        }
    }

    #[test]
    fn listed_controls_read_as_python_writes_them() {
        let vectors = vectors::load("refs.json").unwrap();
        let recorded = vectors::entries(&vectors, "listed_controls");
        assert!(!recorded.is_empty());
        for case in recorded {
            let controls = vectors::entries(case, "controls")
                .iter()
                .map(|control| ListedControl {
                    reference: control[0].as_str().map(|_| reference(&control[0])),
                    role: Role::new(text(&control[1])).unwrap(),
                    name: optional(&control[2]),
                })
                .collect();
            assert_eq!(
                case["detail"],
                RefRefusal::Replaced { controls }.to_string()
            );
        }
    }
}
