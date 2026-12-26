#[cfg(test)]
mod mirrors;

#[cfg(test)]
mod replayed {
    use std::collections::{BTreeMap, VecDeque};
    use std::path::PathBuf;
    use std::time::Duration;

    use crate::mirrors::{
        MAX_EXTERNAL_APP_SCHEMES_PER_TAB, MAX_PENDING_DIALOGS_PER_TAB, MAX_PENDING_LOADS_PER_TAB,
        Mirrors,
    };
    use betake_adapter_protocol::types::SkippedData;
    use betake_firefox::state::choosers::Upload;
    use betake_firefox::state::dialogs::DialogWatch;
    use betake_firefox::state::downloads::{AwaitPlan, MAX_PENDING_DOWNLOADS_PER_TAB, Outcome};
    use betake_firefox::state::requests::SETTLE_REQUEST_HOLD;
    use betake_firefox::state::responses::{
        CaptureWait, DATA_LOADING_POLL, Patience, Redacted, ResponseLimits, ResponseTap,
        decoded_body,
    };
    use betake_firefox::state::standin::{
        Arrived, Command, Dialog, DialogHandle, DialogKind, DownloadFailure, DownloadHandle, Event,
        Finished, HoldId, NetworkRequest, PageEvent, PageLoad, Response, TabId,
    };
    use betake_firefox::state::{Bookkeeping, Effect};
    use betake_page_data::skipped::SkipReason;
    use serde_json::{Map, Value, json};

    const SEQUENCE_FILES: [&str; 4] = [
        "dialogs.json",
        "downloads.json",
        "responses.json",
        "page-activity.json",
    ];
    const FLOOD_ROUNDS: usize = 20_000;
    const FLOOD_PHASE_ROUNDS: usize = 2_000;

    fn fixture(name: &str) -> Value {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/firefox/state")
            .join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn entries<'a>(vectors: &'a Value, section: &str) -> &'a [Value] {
        let entries = vectors[section].as_array().map_or(&[][..], Vec::as_slice);
        assert!(!entries.is_empty(), "{section} is empty");
        entries
    }

    fn whole(value: &Value) -> u64 {
        value.as_u64().unwrap()
    }

    fn size(value: &Value) -> usize {
        usize::try_from(whole(value)).unwrap()
    }

    fn millis(value: &Value) -> Duration {
        Duration::from_millis(whole(value))
    }

    fn patience(step: &Value) -> Patience {
        let limit = |name: &str, unset| step.get(name).map_or(unset, millis);
        Patience {
            quiet: limit("quiet_ms", Duration::ZERO),
            hold: limit("hold_ms", Duration::MAX),
            timeout: millis(&step["timeout_ms"]),
        }
    }

    fn in_millis(duration: Duration) -> u64 {
        u64::try_from(duration.as_millis()).unwrap()
    }

    fn hex(content: &[u8]) -> String {
        content.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn text(content: &[u8]) -> &str {
        std::str::from_utf8(content).unwrap()
    }

    fn limits(described: &Value) -> ResponseLimits {
        ResponseLimits {
            max_body_bytes: size(&described["max_body_bytes"]),
            max_bytes: size(&described["max_bytes"]),
            max_entries: size(&described["max_entries"]),
            max_reading: size(&described["max_reading"]),
            fresh_document: millis(&described["fresh_document_ms"]),
        }
    }

    fn dialog_kind(name: &str) -> Option<DialogKind> {
        match name {
            "alert" => Some(DialogKind::Alert),
            "confirm" => Some(DialogKind::Confirm),
            "prompt" => Some(DialogKind::Prompt),
            _ => None,
        }
    }

    fn decoded(message: &Value) -> Option<PageEvent> {
        let string = |field: &str| message[field].as_str().map(str::to_owned);
        let flag = |field: &str| message[field].as_bool() == Some(true);
        let request = || string("request").map(NetworkRequest::new);
        Some(match message["name"].as_str()? {
            "page_request" => PageEvent::PageRequest {
                request: request()?,
            },
            "page_request_ended" => PageEvent::PageRequestEnded {
                request: request()?,
            },
            "data_request" => PageEvent::DataRequest {
                request: request()?,
            },
            "data_request_ended" => PageEvent::DataRequestEnded {
                request: request()?,
            },
            "data_response" => PageEvent::DataResponse {
                request: request()?,
                response: Response {
                    url: string("url").unwrap_or_default(),
                    declared: string("declared"),
                    length: message["length"].as_i64(),
                    body: flag("body"),
                    skipped: string("skipped").and_then(|reason| match reason.as_str() {
                        "too_large" => Some(SkipReason::TooLarge),
                        "busy" => Some(SkipReason::Busy),
                        _ => None,
                    }),
                    navigation: flag("navigation"),
                },
            },
            "data_body" => PageEvent::DataBody {
                request: request()?,
                body: match string("body") {
                    Some(encoded) => Arrived::Body(encoded),
                    None if flag("tooLarge") => Arrived::TooLarge,
                    None => Arrived::Lost,
                },
            },
            "page_load" => PageEvent::PageLoad {
                url: string("url")?,
                status: message["status"].as_i64()?,
            },
            "dialog_opened" => PageEvent::DialogOpened {
                dialog: DialogHandle::new(string("dialog")?),
                kind: dialog_kind(message["kind"].as_str()?)?,
                message: string("message")?,
                default: string("default")?,
            },
            "dialog_closed" => PageEvent::DialogClosed {
                dialog: DialogHandle::new(string("dialog")?),
            },
            "download_started" => PageEvent::DownloadStarted {
                download: DownloadHandle::new(string("download")?),
                filename: string("filename")?,
                declared: string("declared")?,
            },
            "download_finished" => {
                let failure = &message["failure"];
                PageEvent::DownloadFinished {
                    download: DownloadHandle::new(string("download")?),
                    outcome: Finished {
                        path: string("path"),
                        failure: (!failure.is_null())
                            .then(|| string("failure").unwrap_or_else(|| failure.to_string())),
                    },
                }
            }
            "file_chooser_opened" => PageEvent::FileChooserOpened,
            "external_app_requested" => PageEvent::ExternalAppRequested {
                scheme: string("scheme")?,
            },
            "print_requested" => PageEvent::PrintRequested,
            _ => return None,
        })
    }

    fn described(dialog: &Dialog) -> Value {
        let kind = match dialog.kind {
            DialogKind::Alert => "alert",
            DialogKind::Confirm => "confirm",
            DialogKind::Prompt => "prompt",
        };
        json!({
            "kind": kind,
            "message": dialog.message,
            "default_value": dialog.default_value,
        })
    }

    fn reported(event: &Event) -> Value {
        match event {
            Event::DialogOpened {
                tab_id,
                dialog,
                held,
            } => json!({
                "event": "dialog_opened",
                "tab": tab_id.as_str(),
                "dialog": described(dialog),
                "held": held,
            }),
            Event::DialogClosed { tab_id } => {
                json!({"event": "dialog_closed", "tab": tab_id.as_str()})
            }
            Event::DownloadStarted { tab_id } => {
                json!({"event": "download_started", "tab": tab_id.as_str()})
            }
            Event::FileChooserOpened { tab_id } => {
                json!({"event": "file_chooser_opened", "tab": tab_id.as_str()})
            }
            Event::ExternalAppRequested { tab_id, scheme } => json!({
                "event": "external_app_requested",
                "tab": tab_id.as_str(),
                "scheme": scheme,
            }),
            Event::PrintRequested { tab_id } => {
                json!({"event": "print_requested", "tab": tab_id.as_str()})
            }
            Event::PageLoaded { tab_id, load } => json!({
                "event": "page_loaded",
                "tab": tab_id.as_str(),
                "load": {"url": load.url, "status": load.status},
            }),
            Event::NetworkRequestStarted { tab_id, request } => json!({
                "event": "network_request_started",
                "tab": tab_id.as_str(),
                "request": request.as_str(),
            }),
            Event::NetworkRequestEnded { tab_id, request } => json!({
                "event": "network_request_ended",
                "tab": tab_id.as_str(),
                "request": request.as_str(),
            }),
        }
    }

    fn sent(command: &Command) -> Value {
        match command {
            Command::DialogAnswer {
                dialog,
                accept,
                text,
            } => {
                let mut answer = json!({"dialog": dialog.as_str(), "accept": accept});
                if let Some(text) = text {
                    answer["text"] = json!(text);
                }
                json!(["dialog_answer", answer])
            }
            Command::DownloadDiscard { download } => {
                json!(["download_discard", {"download": download.as_str()}])
            }
        }
    }

    fn skipped_responses(skipped: &SkippedData) -> Map<String, Value> {
        [
            ("too_large", &skipped.too_large),
            ("evicted", &skipped.evicted),
            ("busy", &skipped.busy),
        ]
        .into_iter()
        .filter(|(_, responses)| responses.count > 0)
        .map(|(reason, responses)| {
            let latest: Vec<Value> = responses
                .latest
                .iter()
                .map(|response| json!([response.url, response.size]))
                .collect();
            let noted = json!({"count": responses.count, "latest": latest});
            (reason.to_owned(), noted)
        })
        .collect()
    }

    fn failure_name(failure: DownloadFailure) -> &'static str {
        match failure {
            DownloadFailure::TooLarge => "too_large",
            DownloadFailure::Failed => "failed",
            DownloadFailure::Unfinished => "unfinished",
        }
    }

    #[derive(Default)]
    struct Seen {
        events: Vec<Value>,
        commands: Vec<Value>,
        read: Option<Value>,
        result: Option<Value>,
    }

    struct Replay {
        name: String,
        book: Bookkeeping,
        now: Duration,
        in_flight_window: Duration,
        handles: BTreeMap<String, TabId>,
        tabs: Vec<TabId>,
        watching: Vec<(String, TabId)>,
        woken: Vec<String>,
    }

    impl Replay {
        fn new(sequence: &Value, in_flight_window: Duration) -> Self {
            Self {
                name: sequence["name"].as_str().unwrap().to_owned(),
                book: Bookkeeping::new(limits(&sequence["limits"])),
                now: Duration::ZERO,
                in_flight_window,
                handles: BTreeMap::new(),
                tabs: Vec::new(),
                watching: Vec::new(),
                woken: Vec::new(),
            }
        }

        fn check(&mut self, step: &Value) {
            let mut seen = Seen::default();
            self.run(step, &mut seen);
            let mut expect = Map::new();
            if !seen.events.is_empty() {
                expect.insert("events".to_owned(), Value::Array(seen.events));
            }
            if !seen.commands.is_empty() {
                expect.insert("commands".to_owned(), Value::Array(seen.commands));
            }
            if let Some(read) = seen.read {
                expect.insert("read".to_owned(), read);
            }
            if let Some(result) = seen.result {
                expect.insert("result".to_owned(), result);
            }
            let interrupted = std::mem::take(&mut self.woken);
            if !interrupted.is_empty() {
                expect.insert("interrupted".to_owned(), json!(interrupted));
            }
            let tabs = self.probe();
            if !tabs.is_empty() {
                expect.insert("tabs".to_owned(), Value::Object(tabs));
            }
            let mut wanted = step["expect"].clone();
            if let Some(read) = wanted.get_mut("read") {
                *read = json!({"body_hex": read["body_hex"]});
            }
            assert_eq!(wanted, Value::Object(expect), "{}: {step}", self.name);
        }

        fn nested(&mut self, step: &Value) {
            for nested in step["during"].as_array().map_or(&[][..], Vec::as_slice) {
                self.check(nested);
            }
        }

        fn tab(step: &Value) -> TabId {
            TabId::new(step["tab"].as_str().unwrap())
        }

        fn run(&mut self, step: &Value, seen: &mut Seen) {
            match step["op"].as_str().unwrap() {
                "open" => {
                    let tab = Self::tab(step);
                    self.handles
                        .insert(step["handle"].as_str().unwrap().to_owned(), tab.clone());
                    if !self.tabs.contains(&tab) {
                        self.tabs.push(tab);
                    }
                }
                "advance" => self.now += millis(&step["ms"]),
                "event" => self.event(&step["message"], &step["expect"]["read"], seen),
                "hold" => self
                    .book
                    .dialogs
                    .begin_hold(HoldId(whole(&step["hold"])), Self::tab(step)),
                "release" => self.book.dialogs.end_hold(HoldId(whole(&step["hold"]))),
                "answer" => self.answer(step, seen),
                "settle" => self.settle(step, seen),
                "await_download" => self.await_download(step, seen),
                "take_downloads" => self.take_downloads(step, seen),
                "upload" => self.upload(step, seen),
                "captured" => self.captured(step, seen),
                "reset" => {
                    self.book.reset();
                    self.handles.clear();
                }
                unknown => panic!("{}: unknown operation {unknown}", self.name),
            }
        }

        fn event(&mut self, message: &Value, redaction: &Value, seen: &mut Seen) {
            let known = message["tab"]
                .as_str()
                .and_then(|handle| self.handles.get(handle));
            let Some(tab) = known.cloned() else {
                return;
            };
            match message["name"].as_str().unwrap() {
                "tab_navigated" => self.book.navigated(&tab, self.now),
                "tab_closed" => {
                    self.book.forget(&tab);
                    self.handles.retain(|_, open| *open != tab);
                }
                _ => {
                    let Some(event) = decoded(message) else {
                        return;
                    };
                    let mut unreported_dismissals = 0_usize;
                    for effect in self.book.event(&tab, event, self.now) {
                        match effect {
                            Effect::Emit(event) => {
                                if let Event::DialogOpened { held: false, .. } = event {
                                    assert!(
                                        unreported_dismissals > 0,
                                        "{}: {message} reported a dialog before dismissing it",
                                        self.name
                                    );
                                    unreported_dismissals -= 1;
                                }
                                self.emit(&event, seen);
                            }
                            Effect::Send(command) => {
                                if let Command::DialogAnswer { accept: false, .. } = command {
                                    unreported_dismissals += 1;
                                }
                                seen.commands.push(sent(&command));
                            }
                            Effect::Read(read) => {
                                let redacted = read.decoded().and_then(|body| {
                                    seen.read = Some(json!({"body_hex": hex(&body)}));
                                    Some(Redacted {
                                        url: redaction["url"].as_str()?.to_owned(),
                                        size: body.len(),
                                        content: redaction["content"].as_str()?.into(),
                                    })
                                });
                                self.book.responses.finish(read, redacted, self.now);
                            }
                        }
                    }
                }
            }
        }

        fn emit(&mut self, event: &Event, seen: &mut Seen) {
            if let Event::DialogOpened {
                tab_id, held: true, ..
            } = event
            {
                let (woken, waiting) = std::mem::take(&mut self.watching)
                    .into_iter()
                    .partition(|(_, watched)| watched == tab_id);
                self.watching = waiting;
                self.woken
                    .extend(woken.into_iter().map(|(settle, _)| settle));
            }
            seen.events.push(reported(event));
        }

        fn answer(&mut self, step: &Value, seen: &mut Seen) {
            let text = step["text"].as_str().map(str::to_owned);
            let accept = step["accept"].as_bool().unwrap();
            let answered = self.book.dialogs.answer(&Self::tab(step), accept, text);
            seen.result = Some(match answered {
                Ok(answer) => {
                    seen.commands.push(sent(&answer.command));
                    self.emit(&answer.event, seen);
                    json!({"answered": true})
                }
                Err(refusal) => json!({"refused": refusal.to_string()}),
            });
        }

        fn settle(&mut self, step: &Value, seen: &mut Seen) {
            let tab = Self::tab(step);
            let finished = match step["work"].as_str().unwrap() {
                "returns" => Some("returned"),
                "raises" => Some("raised"),
                "blocked" => None,
                unknown => panic!("{}: unknown work {unknown}", self.name),
            };
            let result = match self.book.dialogs.watch(&tab) {
                DialogWatch::Open => "interrupted",
                DialogWatch::Unwatched => finished.unwrap_or("pending"),
                DialogWatch::Waiting => finished.unwrap_or_else(|| {
                    self.watching
                        .push((step["id"].as_str().unwrap().to_owned(), tab));
                    "pending"
                }),
            };
            seen.result = Some(json!(result));
        }

        fn await_download(&mut self, step: &Value, seen: &mut Seen) {
            let tab = Self::tab(step);
            let plan = self.book.downloads.await_plan(
                &tab,
                step["since_ms"].as_i64().unwrap(),
                step["timeout_ms"].as_i64().unwrap(),
            );
            let wait = match plan {
                AwaitPlan::Started => self.book.downloads.awaited(&tab, None),
                AwaitPlan::Ask { since_ms, wait_ms } => {
                    let handle = self
                        .handles
                        .iter()
                        .find_map(|(handle, open)| (*open == tab).then_some(handle))
                        .unwrap();
                    seen.commands.push(json!([
                        "download_await",
                        {"tab": handle, "sinceMs": since_ms, "waitMs": wait_ms},
                    ]));
                    self.nested(step);
                    let loading = step["reply"]["loading"].as_str().map(str::to_owned);
                    self.book.downloads.awaited(&tab, loading)
                }
            };
            seen.result = Some(json!({"started": wait.started, "loading": wait.loading}));
        }

        fn take_downloads(&mut self, step: &Value, seen: &mut Seen) {
            let taken = self.book.downloads.take(&Self::tab(step));
            self.nested(step);
            let finished =
                self.book.downloads.all_finished(&taken) || self.book.downloads.ended(&taken);
            let mut results = Vec::new();
            for download in taken {
                let handle = download.handle().as_str().to_owned();
                let collected = self.book.downloads.collect(download);
                seen.commands.extend(collected.discard.as_ref().map(sent));
                let mut result = json!({
                    "download": handle,
                    "filename": collected.filename,
                    "declared": collected.declared,
                });
                match collected.outcome {
                    Outcome::Stored { path } => result["read"] = json!(path),
                    Outcome::Failed(failure) => result["failure"] = json!(failure_name(failure)),
                }
                results.push(result);
            }
            let unfinished = results
                .iter()
                .any(|result| result["failure"] == failure_name(DownloadFailure::Unfinished));
            assert_eq!(finished, !unfinished, "{}: {step}", self.name);
            seen.result = Some(Value::Array(results));
        }

        fn upload(&mut self, step: &Value, seen: &mut Seen) {
            let tab = Self::tab(step);
            self.book.choosers.arm(&tab);
            self.nested(step);
            let upload = if step["answered"].as_bool().unwrap() {
                Upload::Answered
            } else {
                Upload::Unanswered
            };
            if let Some(event) = self.book.choosers.disarm(&tab, upload) {
                self.emit(&event, seen);
            }
        }

        fn captured(&mut self, step: &Value, seen: &mut Seen) {
            let tab = Self::tab(step);
            let began = self.now;
            let capture = self.book.responses.capture(&tab, began, patience(step));
            let during = step["during"].as_array().map_or(&[][..], Vec::as_slice);
            let mut due = during.iter().peekable();
            let mut pauses = Vec::new();
            while let CaptureWait::Pause(pause) =
                self.book.responses.capture_wait(&capture, self.now)
            {
                pauses.push(in_millis(pause));
                self.now += pause;
                let waited = self.now - began;
                while let Some(step) = due.next_if(|step| millis(&step["after_ms"]) <= waited) {
                    assert_eq!(millis(&step["after_ms"]), waited, "{}: {step}", self.name);
                    self.check(step);
                }
            }
            assert_eq!(None, due.next(), "{}: a step never ran", self.name);
            let responses: Vec<Value> = self
                .book
                .responses
                .kept(&tab)
                .map(|kept| {
                    json!({
                        "sequence": kept.sequence,
                        "url": kept.url,
                        "size": kept.size,
                        "content": text(&kept.content),
                    })
                })
                .collect();
            seen.result = Some(json!({"pauses_ms": pauses, "responses": responses}));
        }

        fn probe(&self) -> Map<String, Value> {
            let responses = &self.book.responses;
            let mut probed = Map::new();
            for tab in &self.tabs {
                let mut state = Map::new();
                if let Some(dialog) = self.book.dialogs.open(tab) {
                    state.insert("open_dialog".to_owned(), described(dialog));
                }
                let counts = [
                    ("loading", responses.loading(tab)),
                    ("holding", responses.holding(tab, self.now)),
                    (
                        "in_flight",
                        responses.in_flight(tab, self.now, self.in_flight_window),
                    ),
                    ("kept_bytes", responses.kept_bytes(tab)),
                ];
                for (name, count) in counts {
                    if count > 0 {
                        state.insert(name.to_owned(), json!(count));
                    }
                }
                let kept: Vec<u64> = responses.kept(tab).map(|kept| kept.sequence).collect();
                if !kept.is_empty() {
                    state.insert("kept".to_owned(), json!(kept));
                }
                let skipped = skipped_responses(&responses.skipped(tab));
                if !skipped.is_empty() {
                    state.insert("skipped".to_owned(), Value::Object(skipped));
                }
                if !state.is_empty() {
                    probed.insert(tab.as_str().to_owned(), Value::Object(state));
                }
            }
            probed
        }
    }

    #[test]
    fn each_sequence_replays_as_python_ran_it() {
        let in_flight_window = millis(&fixture("limits.json")["in_flight_window_ms"]);
        for file in SEQUENCE_FILES {
            let vectors = fixture(file);
            for sequence in entries(&vectors, "sequences") {
                let mut replay = Replay::new(sequence, in_flight_window);
                for step in entries(sequence, "steps") {
                    replay.check(step);
                }
            }
        }
    }

    fn mirrored(step: &Value) -> Option<Event> {
        let tab_id = TabId::new(step["tab"].as_str()?);
        let string = |field: &str| step[field].as_str().map(str::to_owned);
        Some(match step["op"].as_str()? {
            "dialog_opened" => Event::DialogOpened {
                tab_id,
                dialog: Dialog {
                    kind: dialog_kind(step["kind"].as_str()?)?,
                    message: string("message")?,
                    default_value: String::new(),
                },
                held: false,
            },
            "file_chooser_opened" => Event::FileChooserOpened { tab_id },
            "external_app_requested" => Event::ExternalAppRequested {
                tab_id,
                scheme: string("scheme")?,
            },
            "print_requested" => Event::PrintRequested { tab_id },
            "page_loaded" => Event::PageLoaded {
                tab_id,
                load: PageLoad {
                    url: string("url")?,
                    status: step["status"].as_i64(),
                },
            },
            _ => return None,
        })
    }

    #[test]
    fn the_broker_mirrors_keep_what_python_kept() {
        let vectors = fixture("mirrors.json");
        for sequence in entries(&vectors, "sequences") {
            let name = sequence["name"].as_str().unwrap();
            let mut mirrors = Mirrors::default();
            for step in entries(sequence, "steps") {
                let tab = || TabId::new(step["tab"].as_str().unwrap());
                let expect = match step["op"].as_str().unwrap() {
                    "forget" => {
                        mirrors.forget(&tab());
                        json!({})
                    }
                    "reset" => {
                        mirrors.reset();
                        json!({})
                    }
                    "take" => {
                        let taken = mirrors.take(&tab());
                        json!({
                            "dialogs": taken.dialogs.iter().map(described).collect::<Vec<_>>(),
                            "file_chooser": taken.file_chooser,
                            "external_apps": taken.external_apps,
                            "print": taken.print,
                            "page_loads": taken
                                .page_loads
                                .iter()
                                .map(|load| json!({"url": load.url, "status": load.status}))
                                .collect::<Vec<_>>(),
                        })
                    }
                    unknown => {
                        let event = mirrored(step)
                            .unwrap_or_else(|| panic!("{name}: unknown operation {unknown}"));
                        mirrors.mirror(&event);
                        json!({})
                    }
                };
                assert_eq!(step["expect"], expect, "{name}: {step}");
            }
        }
    }

    #[test]
    fn the_limits_match_python() {
        let described = fixture("limits.json");
        assert_eq!(ResponseLimits::default(), limits(&described));
        assert_eq!(DATA_LOADING_POLL, millis(&described["loading_poll_ms"]));
        assert_eq!(SETTLE_REQUEST_HOLD, millis(&described["request_hold_ms"]));
        assert_eq!(
            MAX_PENDING_DOWNLOADS_PER_TAB,
            size(&described["pending_downloads_per_tab"])
        );
        let mirrored = &fixture("mirrors.json")["limits"];
        assert_eq!(
            MAX_PENDING_DIALOGS_PER_TAB,
            size(&mirrored["pending_dialogs_per_tab"])
        );
        assert_eq!(
            MAX_EXTERNAL_APP_SCHEMES_PER_TAB,
            size(&mirrored["external_app_schemes_per_tab"])
        );
        assert_eq!(
            MAX_PENDING_LOADS_PER_TAB,
            size(&mirrored["pending_loads_per_tab"])
        );
    }

    #[test]
    fn bodies_decode_as_python_decodes_them() {
        let vectors = fixture("bodies.json");
        let bound = size(&vectors["decoded_bound"]);
        for entry in entries(&vectors, "decoded") {
            let content = entry["encoded"]
                .as_str()
                .and_then(|encoded| decoded_body(encoded, bound));
            assert_eq!(
                entry["hex"].as_str(),
                content.as_deref().map(hex).as_deref(),
                "{entry}"
            );
        }
    }

    #[test]
    fn the_declared_types_read_as_json_are_pythons() {
        let vectors = fixture("bodies.json");
        let tab = TabId::new("tab-1");
        for entry in entries(&vectors, "json_types") {
            let mut tap = ResponseTap::default();
            tap.responded(
                &tab,
                NetworkRequest::new("1"),
                Response {
                    url: String::new(),
                    declared: entry["declared"].as_str().map(str::to_owned),
                    length: None,
                    body: true,
                    skipped: None,
                    navigation: false,
                },
                Duration::ZERO,
            );
            let read = tap.loading(&tab) == 1;
            assert_eq!(entry["json"].as_bool(), Some(read), "{entry}");
        }
    }

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 33).unwrap() % bound
        }
    }

    #[test]
    fn a_flood_of_responses_never_passes_a_tabs_limits() {
        let limits = ResponseLimits::default();
        let tabs = [TabId::new("tab-1"), TabId::new("tab-2")];
        let mut tap = ResponseTap::new(limits);
        let mut dice = Dice(1);
        let mut announced = VecDeque::new();
        let mut reads = VecDeque::new();
        let (mut most_bytes, mut most_kept, mut most_reading) = (0, 0, 0);
        for round in 0..FLOOD_ROUNDS {
            let now = Duration::from_millis(u64::try_from(round).unwrap());
            let tab = &tabs[dice.below(tabs.len())];
            match dice.below(400) {
                0 => tap.forget(tab),
                1..=3 => tap.navigated(tab, now),
                4..=200 => {
                    let request = NetworkRequest::new(round.to_string());
                    announced.push_back((tab.clone(), request.clone()));
                    tap.responded(
                        tab,
                        request,
                        Response {
                            url: String::new(),
                            declared: Some("application/json".to_owned()),
                            length: None,
                            body: true,
                            skipped: None,
                            navigation: dice.below(50) == 0,
                        },
                        now,
                    );
                }
                _ => {
                    if let Some((owner, request)) = announced.pop_front() {
                        reads.extend(tap.arrived(
                            &owner,
                            &request,
                            Arrived::Body("WzFd".to_owned()),
                            now,
                        ));
                    }
                }
            }
            if dice.below(3) > 0
                && let Some(read) = reads.pop_front()
            {
                let large = (round / FLOOD_PHASE_ROUNDS).is_multiple_of(2);
                let size = match dice.below(8) {
                    0 if large => limits.max_bytes + dice.below(2),
                    1..=3 if large => dice.below(limits.max_body_bytes),
                    _ => dice.below(limits.max_bytes / limits.max_entries / 2),
                };
                let redacted = Redacted {
                    url: String::new(),
                    size,
                    content: vec![b' '; size],
                };
                tap.finish(read, Some(redacted), now);
            }
            for tab in &tabs {
                let kept: Vec<usize> = tap.kept(tab).map(|kept| kept.content.len()).collect();
                assert_eq!(tap.kept_bytes(tab), kept.iter().sum::<usize>());
                assert!(tap.kept_bytes(tab) <= limits.max_bytes);
                assert!(kept.len() <= limits.max_entries);
                assert!(tap.loading(tab) <= limits.max_reading);
                most_bytes = most_bytes.max(tap.kept_bytes(tab));
                most_kept = most_kept.max(kept.len());
                most_reading = most_reading.max(tap.loading(tab));
            }
        }
        assert_eq!(limits.max_bytes, most_bytes);
        assert_eq!(limits.max_entries, most_kept);
        assert_eq!(limits.max_reading, most_reading);
    }
}
