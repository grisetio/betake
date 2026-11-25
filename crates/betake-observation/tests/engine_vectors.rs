#[cfg(test)]
mod support;

#[cfg(test)]
mod replay {
    use std::collections::{HashMap, VecDeque};
    use std::num::NonZeroUsize;

    use betake_observation::{
        CheckedMatches, DescribedElement, ElementDescriptor, ElementMatch, ElementTarget, Extent,
        FindExtent, FindRequest, Found, HeldRefs, LookupKind, Mode, NEAR_NAME_LIMIT,
        ObservationError, ObservationFailure, ObservedPage, PageSnapshot, PageSurvey, Prepared,
        Ref, RefLimits, RefNumbers, RefStatus, RefTable, Replacement, Scope, Snapshot,
        SnapshotDocument, SnapshotEntry, SnapshotFrame, SnapshotNode, SnapshotRequest,
        Supersession, collect_find_matches, near_names, prepare_find, prepare_snapshot, survey,
    };
    use serde_json::{Value, json};

    use crate::support::{count, flag, optional, target, text, texts, vectors};

    const WORKSPACE: &str = "workspace-1";
    const TAB: &str = "tab-1";

    fn token(target: Option<&ElementTarget>) -> Value {
        target.map_or(Value::Null, |target| json!(target.as_str()))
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
                        loaded: flag(&entry["loaded"]),
                        target: target(&entry["target"]),
                        url: optional(&entry["url"]),
                    })
                } else {
                    SnapshotEntry::Node(SnapshotNode {
                        depth,
                        role: text(&entry["role"]),
                        name: optional(&entry["name"]),
                        states: texts(&entry["states"]),
                        target: target(&entry["target"]),
                        interactive: flag(&entry["interactive"]),
                    })
                }
            })
            .collect();
        PageSnapshot {
            url: text(&value["url"]),
            document: SnapshotDocument { entries },
        }
    }

    fn element_match(value: &Value) -> ElementMatch {
        ElementMatch {
            role: text(&value["role"]),
            name: optional(&value["name"]),
            target: target(&value["target"]),
            text: optional(&value["text"]),
            name_mismatch: flag(&value["name_mismatch"]),
        }
    }

    fn match_json(found: &ElementMatch) -> Value {
        json!({
            "role": found.role,
            "name": found.name,
            "target": token(found.target.as_ref()),
            "text": found.text,
            "name_mismatch": found.name_mismatch,
        })
    }

    fn descriptor_json(descriptor: &ElementDescriptor) -> Value {
        json!({
            "role": descriptor.role.as_str(),
            "name": descriptor.name,
            "path": descriptor.path.as_ref().map(|path| {
                path.iter()
                    .map(|step| json!([step.role.as_str(), step.name]))
                    .collect::<Vec<_>>()
            }),
            "unique": descriptor.unique,
        })
    }

    fn element_json(element: &DescribedElement) -> Value {
        json!({
            "descriptor": descriptor_json(&element.descriptor),
            "target": token(element.target.as_ref()),
            "reportable": element.reportable,
            "states": element.states,
        })
    }

    fn supersession_json(supersession: Option<&Supersession>) -> Value {
        supersession.map_or(Value::Null, |supersession| {
            json!({
                "observation": supersession.observation.as_str(),
                "target": supersession.target.as_str(),
            })
        })
    }

    fn refs_json<T>(prepared: &Prepared<T>) -> (Value, Value) {
        (
            prepared
                .refs()
                .iter()
                .map(|(reference, target)| json!([reference.to_string(), target.as_str()]))
                .collect(),
            prepared
                .descriptors()
                .iter()
                .map(|(reference, descriptor)| {
                    json!([reference.to_string(), descriptor_json(descriptor)])
                })
                .collect(),
        )
    }

    fn snapshot_json(prepared: &Prepared<Snapshot>, summary: bool) -> Value {
        let view = prepared.view();
        if summary {
            return json!({
                "summary": {"refs": prepared.refs().len(), "content_bytes": view.content.len()},
                "truncated": view.truncated(),
                "returned_bytes": view.returned_bytes,
                "total_bytes": view.total_bytes,
            });
        }
        let (refs, descriptors) = refs_json(prepared);
        json!({
            "content": view.content,
            "truncated": view.truncated(),
            "returned_bytes": view.returned_bytes,
            "total_bytes": view.total_bytes,
            "refs": refs,
            "descriptors": descriptors,
        })
    }

    fn find_json(prepared: &Prepared<Found>) -> Value {
        let view = prepared.view();
        let (refs, descriptors) = refs_json(prepared);
        json!({
            "matches": view.rows.iter().map(|row| {
                row.columns().into_iter().map(|(key, value)| json!([key, value])).collect::<Vec<_>>()
            }).collect::<Vec<_>>(),
            "matches_bytes": view.rows_json().len(),
            "has_more": view.has_more,
            "refs": refs,
            "near_names": view.near_names,
            "descriptors": descriptors,
        })
    }

    fn error_json(error: ObservationError) -> Value {
        json!({"code": error.code().as_str(), "detail": error.to_string()})
    }

    fn known_ref(value: &Value) -> Ref {
        Ref::parse(value.as_str().unwrap()).unwrap()
    }

    fn nonzero(value: &Value, default: usize) -> NonZeroUsize {
        NonZeroUsize::new(
            value
                .as_u64()
                .map_or(default, |value| usize::try_from(value).unwrap()),
        )
        .unwrap()
    }

    struct Adapter {
        exchanges: VecDeque<Value>,
    }

    impl Adapter {
        fn next(&mut self, call: &str, tab: &str) -> Value {
            let exchange = self
                .exchanges
                .pop_front()
                .unwrap_or_else(|| panic!("no recorded {call}"));
            assert_eq!(call, exchange["call"], "{exchange}");
            assert_eq!(tab, exchange["tab"], "{exchange}");
            exchange
        }

        fn outcome(exchange: &Value) -> Result<&Value, ObservationError> {
            match exchange["failure"].as_str() {
                None => Ok(&exchange["returned"]),
                Some("unexpected") => Err(ObservationError::AdapterFailed),
                Some(failure) => Err(ObservationFailure::parse(failure).unwrap().into()),
            }
        }

        fn capture(
            &mut self,
            tab: &str,
            target: Option<&ElementTarget>,
        ) -> Result<PageSnapshot, ObservationError> {
            let exchange = self.next("capture", tab);
            assert_eq!(token(target), exchange["target"]);
            Self::outcome(&exchange).map(page)
        }

        fn find(
            &mut self,
            tab: &str,
            request: &FindRequest,
        ) -> Result<Vec<ElementMatch>, ObservationError> {
            let exchange = self.next("find", tab);
            assert_eq!(
                json!([
                    request.kind.as_str(),
                    request.query,
                    request.name,
                    request.adapter_limit()
                ]),
                json!([
                    exchange["kind"],
                    exchange["query"],
                    exchange["name"],
                    exchange["limit"]
                ]),
            );
            Self::outcome(&exchange).map(|returned| {
                returned
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(element_match)
                    .collect()
            })
        }

        fn resolve_url(
            &mut self,
            tab: &str,
            target: &ElementTarget,
        ) -> Result<Option<String>, ObservationError> {
            let exchange = self.next("resolve_url", tab);
            assert_eq!(target.as_str(), exchange["target"]);
            Self::outcome(&exchange).map(optional)
        }

        fn same_elements(
            &mut self,
            tab: &str,
            known: &[ElementTarget],
            found: &[ElementTarget],
        ) -> Vec<Option<i64>> {
            let exchange = self.next("same_elements", tab);
            let tokens = |targets: &[ElementTarget]| -> Value {
                targets
                    .iter()
                    .map(|target| json!(target.as_str()))
                    .collect()
            };
            assert_eq!(tokens(known), exchange["known"]);
            assert_eq!(tokens(found), exchange["found"]);
            exchange["returned"]
                .as_array()
                .unwrap()
                .iter()
                .map(Value::as_i64)
                .collect()
        }
    }

    struct Session {
        limits: RefLimits,
        snapshot_bytes: NonZeroUsize,
        find_limit: NonZeroUsize,
        numbers: HashMap<String, RefNumbers>,
        tables: HashMap<(String, String), RefTable>,
        adapter: Adapter,
        pending: HashMap<String, (String, String, Prepared<Snapshot>)>,
        surveys: HashMap<String, PageSurvey>,
    }

    type Outcome = Result<Value, ObservationError>;

    impl Session {
        fn new(options: &Value, limits: &Value) -> Self {
            Self {
                limits: RefLimits {
                    kept: nonzero(&options["kept_refs"], count(&limits["kept_refs"])),
                    superseded: nonzero(
                        &options["superseded_kept"],
                        count(&limits["superseded_kept"]),
                    ),
                },
                snapshot_bytes: nonzero(
                    &options["snapshot_bytes"],
                    count(&limits["snapshot_bytes"]),
                ),
                find_limit: nonzero(&options["find_limit"], count(&limits["find_limit"])),
                numbers: HashMap::new(),
                tables: HashMap::new(),
                adapter: Adapter {
                    exchanges: VecDeque::new(),
                },
                pending: HashMap::new(),
                surveys: HashMap::new(),
            }
        }

        fn parts(&mut self, workspace: &str, tab: &str) -> (&mut RefTable, &mut RefNumbers) {
            let limits = self.limits;
            (
                self.tables
                    .entry((workspace.to_owned(), tab.to_owned()))
                    .or_insert_with(|| RefTable::new(limits)),
                self.numbers.entry(workspace.to_owned()).or_default(),
            )
        }

        fn held(&mut self, workspace: &str, tab: &str, found: &[ElementTarget]) -> HeldRefs {
            let Some(query) = self.parts(workspace, tab).0.held_query(found) else {
                return HeldRefs::default();
            };
            let matches = self.adapter.same_elements(tab, query.known(), found);
            query.answer(&matches)
        }

        fn capture(
            &mut self,
            workspace: &str,
            tab: &str,
            target: Option<&ElementTarget>,
        ) -> Result<ObservedPage, ObservationError> {
            let _ = self.parts(workspace, tab);
            ObservedPage::check(self.adapter.capture(tab, target)?)
        }

        fn survey(
            &mut self,
            workspace: &str,
            tab: &str,
            target: Option<&ElementTarget>,
        ) -> Result<PageSurvey, ObservationError> {
            let token = self.parts(workspace, tab).0.token();
            let page = self.capture(workspace, tab, target)?;
            let scope = if target.is_some() {
                Scope::Element
            } else {
                Scope::Page
            };
            Ok(survey(token, &page, scope))
        }

        fn attach(
            &mut self,
            workspace: &str,
            tab: &str,
            survey: &PageSurvey,
            elements: &[DescribedElement],
            known: &HeldRefs,
            supersede: bool,
        ) -> Result<Vec<Option<Ref>>, ObservationError> {
            let (table, numbers) = self.parts(workspace, tab);
            table.attach(numbers, survey.token, elements, known, supersede)
        }

        fn snapshot(&mut self, step: &Value, workspace: &str, tab: &str) -> Outcome {
            let target = target(&step["target"]);
            let token = self.parts(workspace, tab).0.token();
            let page = self.capture(workspace, tab, target.as_ref())?;
            let held = self.held(workspace, tab, &page.listed());
            let request = SnapshotRequest {
                mode: if flag(&step["interactive_only"]) {
                    Mode::Interactive
                } else {
                    Mode::All
                },
                scope: if target.is_some() {
                    Scope::Element
                } else {
                    Scope::Page
                },
                extent: if flag(&step["full"]) {
                    Extent::Full
                } else {
                    Extent::Bounded(self.snapshot_bytes)
                },
            };
            let numbers = self.parts(workspace, tab).1;
            let prepared = prepare_snapshot(token, tab, &page, &held, numbers, request)?;
            let result = snapshot_json(&prepared, flag(&step["summary"]));
            if flag(&step["publish"]) {
                self.parts(workspace, tab).0.publish(prepared)?;
            } else if let Some(label) = step["label"].as_str() {
                self.pending.insert(
                    label.to_owned(),
                    (workspace.to_owned(), tab.to_owned(), prepared),
                );
            }
            Ok(result)
        }

        fn find(&mut self, step: &Value, workspace: &str, tab: &str) -> Outcome {
            let request = FindRequest {
                kind: LookupKind::parse(step["kind"].as_str().unwrap()).unwrap(),
                query: text(&step["query"]),
                name: optional(&step["name"]),
                extent: if flag(&step["full"]) {
                    FindExtent::Full
                } else {
                    FindExtent::Limit(nonzero(&step["limit"], self.find_limit.get()))
                },
                with_url: flag(&step["with_url"]),
            };
            let token = self.parts(workspace, tab).0.token();
            let matches = CheckedMatches::check(self.adapter.find(tab, &request)?)?;
            let held = self.held(workspace, tab, &matches.listed());
            let pending = prepare_find(
                token,
                &matches,
                &held,
                self.parts(workspace, tab).1,
                &request,
            );
            let mut urls = Vec::new();
            for target in pending.url_targets() {
                urls.push(self.adapter.resolve_url(tab, target)?);
            }
            let prepared = pending.finish(urls)?;
            let result = find_json(&prepared);
            if flag(&step["publish"]) {
                self.parts(workspace, tab).0.publish(prepared)?;
            }
            Ok(result)
        }

        fn publish(&mut self, label: &str) -> Outcome {
            let (workspace, tab, prepared) = self.pending.remove(label).unwrap();
            self.parts(&workspace, &tab)
                .0
                .publish(prepared)
                .map(|_| Value::Null)
        }

        fn include(&mut self, step: &Value) -> Outcome {
            let element =
                &self.surveys[step["survey"].as_str().unwrap()].elements[count(&step["element"])];
            let (target, descriptor) =
                (element.target.clone().unwrap(), element.descriptor.clone());
            let label = text(&step["label"]);
            let (workspace, tab, mut prepared) = self.pending.remove(&label).unwrap();
            let reference = prepared.include(self.parts(&workspace, &tab).1, target, descriptor);
            self.pending.insert(label, (workspace, tab, prepared));
            Ok(json!(reference.to_string()))
        }

        fn attach_step(&mut self, step: &Value, workspace: &str, tab: &str) -> Outcome {
            let surveyed = self.surveys[step["survey"].as_str().unwrap()].clone();
            let chosen: Vec<DescribedElement> = step["elements"]
                .as_array()
                .unwrap()
                .iter()
                .map(|index| surveyed.elements[count(index)].clone())
                .collect();
            let known: HeldRefs = if flag(&step["held"]) {
                let targets: Vec<ElementTarget> = chosen
                    .iter()
                    .map(|element| element.target.clone().unwrap())
                    .collect();
                self.held(workspace, tab, &targets)
            } else {
                step["known"]
                    .as_array()
                    .map(|pairs| {
                        pairs
                            .iter()
                            .map(|pair| (count(&pair[0]), known_ref(&pair[1])))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let refs = self.attach(
                workspace,
                tab,
                &surveyed,
                &chosen,
                &known,
                flag(&step["supersede"]),
            )?;
            Ok(refs
                .iter()
                .map(|reference| reference.map(|reference| reference.to_string()))
                .collect())
        }

        fn replacement(&mut self, step: &Value, workspace: &str, tab: &str) -> Outcome {
            let reference = known_ref(&step["ref"]);
            let wanted = self.parts(workspace, tab).0.descriptor(reference).cloned();
            let surveyed = self.survey(workspace, tab, None)?;
            let stale = target(&step["stale_target"]).unwrap();
            let replacement = self.parts(workspace, tab).0.replacement(
                reference,
                wanted,
                &stale,
                &surveyed,
                count(&step["listing_limit"]),
            )?;
            match replacement {
                Replacement::Found(target) => Ok(json!({"target": target.as_str()})),
                Replacement::Listing(shown) => {
                    let targets: Vec<ElementTarget> = shown
                        .iter()
                        .filter_map(|element| element.target.clone())
                        .collect();
                    let held = self.held(workspace, tab, &targets);
                    let refs = self.attach(workspace, tab, &surveyed, &shown, &held, false)?;
                    Ok(
                        json!({"listed": refs.iter().zip(&shown).map(|(reference, element)| {
                        json!([reference.map(|reference| reference.to_string()), element_json(element)])
                    }).collect::<Vec<_>>()}),
                    )
                }
            }
        }

        fn run(&mut self, step: &Value) -> Outcome {
            let workspace = step["workspace"].as_str().unwrap_or(WORKSPACE).to_owned();
            let tab = step["tab"].as_str().unwrap_or(TAB).to_owned();
            let (workspace, tab) = (workspace.as_str(), tab.as_str());
            match step["do"].as_str().unwrap() {
                "snapshot" => self.snapshot(step, workspace, tab),
                "find" => self.find(step, workspace, tab),
                "publish" => self.publish(step["label"].as_str().unwrap()),
                "include" => self.include(step),
                "survey" => {
                    let surveyed = self.survey(workspace, tab, target(&step["target"]).as_ref())?;
                    let result = json!({
                        "url": surveyed.url,
                        "elements": surveyed.elements.iter().map(element_json).collect::<Vec<_>>(),
                        "frame_urls": surveyed.frame_urls,
                    });
                    self.surveys.insert(text(&step["label"]), surveyed);
                    Ok(result)
                }
                "attach" => self.attach_step(step, workspace, tab),
                "replacement" => self.replacement(step, workspace, tab),
                "resolve" => {
                    let table = self.parts(workspace, tab).0;
                    table
                        .resolve(known_ref(&step["ref"]))
                        .map(|target| json!(target.as_str()))
                }
                "superseded" => {
                    let table = self.parts(workspace, tab).0;
                    Ok(supersession_json(table.superseded(known_ref(&step["ref"]))))
                }
                "expire_ref" => {
                    self.parts(workspace, tab)
                        .0
                        .expire_ref(known_ref(&step["ref"]));
                    Ok(Value::Null)
                }
                "expire_target" => {
                    self.parts(workspace, tab)
                        .0
                        .expire_target(&target(&step["target"]).unwrap());
                    Ok(Value::Null)
                }
                "invalidate_tab" => {
                    self.parts(workspace, tab).0.invalidate();
                    Ok(Value::Null)
                }
                other => panic!("unknown step {other}"),
            }
        }

        fn state(&mut self, workspace: &str, tab: &str) -> Value {
            let next = self.parts(workspace, tab).1.next_number().get();
            let table = self.parts(workspace, tab).0;
            let refs: Vec<Value> = (1..next)
                .map(|number| {
                    let reference = Ref::parse(&format!("@e{number}")).unwrap();
                    let status = match table.status(reference) {
                        RefStatus::Active(_) => "active",
                        RefStatus::Stale => "stale_ref",
                        RefStatus::Unknown => "not_found",
                    };
                    json!({
                        "ref": reference.to_string(),
                        "status": status,
                        "superseded": supersession_json(table.superseded(reference)),
                        "descriptor": table.descriptor(reference).map_or(Value::Null, descriptor_json),
                    })
                })
                .collect();
            json!({
                "next_ref": next,
                "active": table.active().map(|(reference, target)| json!([reference.to_string(), target.as_str()])).collect::<Vec<_>>(),
                "current": table.current().map(|(reference, _)| reference.to_string()).collect::<Vec<_>>(),
                "refs": refs,
            })
        }
    }

    #[test]
    fn every_engine_case_replays_as_python_recorded_it() {
        let vectors = vectors("engine.json");
        let limits = &vectors["limits"];
        assert_eq!(
            json!([
                betake_observation::DEFAULT_CONTENT_BYTES,
                betake_observation::DEFAULT_LIST_ITEMS,
                betake_observation::ACTIVE_REFS_KEPT.get(),
                betake_observation::SUPERSEDED_REFS_KEPT.get(),
                betake_observation::HARD_OUTPUT_BYTES,
            ]),
            json!([
                limits["snapshot_bytes"],
                limits["find_limit"],
                limits["kept_refs"],
                limits["superseded_kept"],
                limits["hard_output_bytes"],
            ])
        );
        let cases = vectors["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let name = &case["name"];
            let mut session = Session::new(&case["engine"], limits);
            for (index, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                session.adapter.exchanges = step["adapter"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into();
                let outcome = session.run(step);
                assert!(
                    session.adapter.exchanges.is_empty(),
                    "{name} step {index}: unused adapter calls"
                );
                match outcome {
                    Ok(result) => assert_eq!(step["result"], result, "{name} step {index}"),
                    Err(error) => {
                        assert_eq!(step["error"], error_json(error), "{name} step {index}")
                    }
                }
                let workspace = step["workspace"].as_str().unwrap_or(WORKSPACE);
                let tab = step["tab"].as_str().unwrap_or(TAB);
                assert_eq!(
                    step["state"],
                    session.state(workspace, tab),
                    "{name} step {index} state"
                );
            }
        }
    }

    #[test]
    fn find_helpers_agree_with_python() {
        let vectors = vectors("text.json");
        for case in vectors["near_names"].as_array().unwrap() {
            let names = texts(&case["names"]);
            let near = near_names(
                case["wanted"].as_str().unwrap(),
                names.iter().map(String::as_str),
                NEAR_NAME_LIMIT,
            );
            assert_eq!(case["near"], json!(near), "{case}");
        }
        for case in vectors["collected"].as_array().unwrap() {
            let matches: Vec<ElementMatch> = case["matches"]
                .as_array()
                .unwrap()
                .iter()
                .map(element_match)
                .collect();
            let limit = case["limit"]
                .as_u64()
                .map(|limit| usize::try_from(limit).unwrap());
            let collected: Vec<Value> = collect_find_matches(&matches, limit)
                .iter()
                .map(match_json)
                .collect();
            assert_eq!(case["collected"], json!(collected), "{case}");
        }
    }

    fn node(depth: i64, role: &str, name: Option<&str>, target: Option<&str>) -> SnapshotEntry {
        SnapshotEntry::Node(SnapshotNode {
            depth,
            role: role.to_owned(),
            name: name.map(str::to_owned),
            states: Vec::new(),
            target: target.and_then(ElementTarget::new),
            interactive: target.is_some(),
        })
    }

    fn observed(entries: Vec<SnapshotEntry>) -> ObservedPage {
        ObservedPage::check(PageSnapshot {
            url: "https://example.test/".to_owned(),
            document: SnapshotDocument { entries },
        })
        .unwrap()
    }

    #[test]
    fn publishing_into_another_table_is_refused() {
        let page = observed(vec![
            node(0, "document", None, None),
            node(1, "button", Some("Save"), Some("t1")),
        ]);
        let mut issuer = RefTable::default();
        let mut other = RefTable::default();
        let mut numbers = RefNumbers::default();
        let request = SnapshotRequest {
            mode: Mode::All,
            scope: Scope::Page,
            extent: Extent::Full,
        };
        let prepared = prepare_snapshot(
            issuer.token(),
            TAB,
            &page,
            &HeldRefs::default(),
            &mut numbers,
            request,
        )
        .unwrap();
        let [(reference, _)] = prepared.refs() else {
            panic!("one ref expected");
        };
        let reference = *reference;
        assert_eq!(
            other.publish(prepared.clone()).unwrap_err(),
            ObservationError::StateChanged
        );
        assert_eq!(
            other.resolve(reference).unwrap_err(),
            ObservationError::RefNotFound
        );
        let surveyed = survey(issuer.token(), &page, Scope::Page);
        assert_eq!(
            other
                .attach(
                    &mut numbers,
                    surveyed.token,
                    &surveyed.elements,
                    &HeldRefs::default(),
                    true
                )
                .unwrap_err(),
            ObservationError::StateChanged
        );
        issuer.publish(prepared).unwrap();
        assert_eq!(issuer.resolve(reference).unwrap().as_str(), "t1");
    }

    #[test]
    fn survey_paths_follow_nested_named_ancestors() {
        let long = "n".repeat(4096);
        let mut entries = vec![node(0, "document", Some("Doc"), None)];
        entries.extend((1..=40).map(|depth| node(depth, "group", Some(&long), None)));
        entries.extend([
            node(41, "button", Some("Deep"), Some("t0")),
            node(1, "group", Some("Outer"), None),
            node(2, "group", Some("Inner"), None),
            node(3, "button", Some("Save"), Some("t1")),
            node(3, "text", Some("hello"), None),
            node(4, "button", Some("Hidden"), Some("t9")),
            node(3, "button", Some("Save"), Some("t2")),
            node(2, "group", None, None),
            node(3, "link", Some("Go"), Some("t3")),
            SnapshotEntry::Frame(SnapshotFrame {
                depth: 1,
                loaded: true,
                target: None,
                url: Some("https://frame.test/".to_owned()),
            }),
            node(2, "button", Some("Save"), Some("t4")),
            node(1, "dialog", Some("Confirm"), None),
            node(2, "button", Some("Save"), Some("t5")),
            node(1, "button", Some("Save"), Some("t6")),
        ]);
        let surveyed = survey(RefTable::default().token(), &observed(entries), Scope::Page);
        let described: Vec<Value> = surveyed.elements.iter().map(element_json).collect();
        let deep: Vec<Value> = (0..40).map(|_| json!(["group", long])).collect();
        let element = |name: &str, target: &str, path: Value, unique: bool| {
            json!({
                "descriptor": {"role": "button", "name": name, "path": path, "unique": unique},
                "target": target,
                "reportable": true,
                "states": [],
            })
        };
        let inner = json!([["group", "Outer"], ["group", "Inner"]]);
        assert_eq!(
            json!(described),
            json!([
                element("Deep", "t0", json!(deep), true),
                element("Save", "t1", inner.clone(), false),
                element("Save", "t2", inner, false),
                {
                    "descriptor": {"role": "link", "name": "Go", "path": [["group", "Outer"]], "unique": true},
                    "target": "t3",
                    "reportable": true,
                    "states": [],
                },
                element("Save", "t4", json!([["iframe", "0"]]), true),
                {
                    "descriptor": {"role": "dialog", "name": "Confirm", "path": [], "unique": true},
                    "target": null,
                    "reportable": true,
                    "states": [],
                },
                element("Save", "t5", json!([["dialog", "Confirm"]]), true),
                element("Save", "t6", json!([]), true),
            ])
        );
        assert_eq!(surveyed.frame_urls, ["https://frame.test/"]);
    }
}
