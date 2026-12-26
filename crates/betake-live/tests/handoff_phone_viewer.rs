#[cfg(test)]
mod handoff_phone_viewer {
    use std::fs::{File, OpenOptions};
    use std::io::{Read as _, Write as _};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use betake_adapter_protocol::types::{
        self, AdapterError, Bounds, Capabilities, EngineInfo, ErrorCode, FocusedField,
        ForwardedInput, Frame, LoginRole, PlainFailure, Tab, WindowRoom, WindowSize,
    };
    use betake_adapter_protocol::{
        AdapterSession, Bytes, Event, FiniteF64, FromBroker, MINORS, Received, StreamId, TabId,
    };
    use betake_image::{RgbBuffer, encode_png_rgb};
    use betake_live::broker::{BrokerProcess, open_command_request, receive_message, result_of};
    use betake_live::clock;
    use betake_live::engine::Environ;
    use betake_live::phone_viewer::{
        FIELD_WANTED, INPUT_TIMEOUT, Key, Launch, PhoneBrowser, PhoneError, Region, truthy, utf16,
        wait_until,
    };
    use betake_live::tempdir::TempDir;
    use serde_json::{Value, json};

    const GATE: &str = "BETAKE_CHROME_PHONE";
    const BROKER_BIN: &str = "BETAKE_BROKER_BIN";
    const BUILT_BROKER: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/debug/betake-broker"
    );
    const FRAME_WIDTH: f64 = 1280.0;
    const FRAME_HEIGHT: f64 = 720.0;
    const TAB_URL: &str = "https://accounts.example.com/login";
    const TEXT_FIELD: Region = [400.0, 300.0, 300.0, 40.0];
    const TEXT_CARET: Region = [410.0, 310.0, 0.0, 20.0];
    const MOVED_FIELD: Region = [200.0, 150.0, 240.0, 50.0];
    const ROOM: WindowRoom = WindowRoom {
        normal: WindowSize {
            width: 1440,
            height: 900,
        },
        chrome: WindowSize {
            width: 0,
            height: 86,
        },
        available_height: 1004,
    };
    const TOO_LONG: &str = "Not pasted: a paste can hold at most 2,048 characters.";
    const UNPASTABLE: &str = "Not pasted: the copied text holds characters a page cannot take.";
    const EMPTY: &str = "Not pasted: only text can be pasted here.";
    const NOT_TAKEN: &str =
        "The paste did not reach the page. Click or tap the field, then paste again.";
    const NOT_PASTED_DETAIL: &str = "the paste did not reach the page";
    const USERNAME: &str = "ada@example.com";
    const PASSWORD: &str = "c0rrect horse é";
    const SENT_WAIT: Duration = Duration::from_millis(300);
    const SETTLE: Duration = Duration::from_millis(200);
    const DOUBLE_TAP_GAP: Duration = Duration::from_millis(400);
    const RELAY: &str = "cat \"$0\" & reader=$!; trap 'kill \"$reader\" 2>/dev/null; wait \"$reader\" 2>/dev/null' EXIT INT TERM; cat > \"$1\"";
    const SUBMITS_SCRIPT: &str = r#"
() => {
  window.__submits = 0;
  addEventListener("submit", () => { window.__submits += 1; }, true);
}
"#;
    const SUBMITTED_SCRIPT: &str =
        "() => ({ submits: window.__submits, stayed: window.__submits !== undefined })";
    const UNFINISHED_COMPOSITION_SCRIPT: &str = r#"
() => {
  const keys = document.getElementById("keys");
  keys.dispatchEvent(new CompositionEvent("compositionstart", { data: "" }));
  keys.dispatchEvent(new InputEvent("beforeinput", {
    inputType: "insertCompositionText", data: "", bubbles: true, cancelable: true
  }));
  keys.dispatchEvent(new CompositionEvent("compositionend", { data: "" }));
}
"#;
    const LOGIN_SHOWN_SCRIPT: &str = r"
([autocomplete, partners]) => {
  const keys = document.getElementById('keys');
  const enabled = [...keys.form.elements]
    .filter((input) => input !== keys && !input.disabled)
    .map((input) => input.name);
  return keys.getAttribute('autocomplete') === autocomplete
    && JSON.stringify(enabled) === JSON.stringify(partners);
}
";
    const VISIBLE_SCRIPT: &str = r"
(selector) => {
  const element = document.querySelector(selector);
  if (element === null) return false;
  const shown = getComputedStyle(element);
  const rect = element.getBoundingClientRect();
  return shown.visibility !== 'hidden' && shown.display !== 'none'
    && rect.width > 0 && rect.height > 0;
}
";
    const STAGE_WIDER_THAN_THE_PHONE: &str =
        "document.getElementById('stage').getBoundingClientRect().width > innerWidth * 1.5";

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Result<T, PhoneError> {
        fn must(self) -> T {
            self.unwrap_or_else(|error| panic!("{error}"))
        }
    }

    fn finite(value: f64) -> FiniteF64 {
        FiniteF64::new(value).unwrap()
    }

    fn bounds(region: Region) -> Bounds {
        let [x, y, width, height] = region;
        Bounds {
            x: finite(x),
            y: finite(y),
            width: finite(width),
            height: finite(height),
        }
    }

    fn field(
        region: Region,
        caret: Region,
        password: bool,
        login: LoginRole,
        paired: bool,
    ) -> FocusedField {
        FocusedField {
            editable: true,
            password,
            r#box: Some(bounds(region)),
            caret: Some(bounds(caret)),
            login,
            paired,
        }
    }

    fn no_field() -> FocusedField {
        FocusedField {
            editable: false,
            password: false,
            r#box: None,
            caret: None,
            login: LoginRole::None,
            paired: false,
        }
    }

    fn picture() -> Bytes {
        let width = FRAME_WIDTH as u32;
        let height = FRAME_HEIGHT as u32;
        let pixels = [40_u8, 90, 160].repeat((width * height) as usize);
        let rgb = RgbBuffer::from_raw(width, height, pixels).unwrap();
        Bytes::from(encode_png_rgb(&rgb).unwrap())
    }

    fn kind(input: &ForwardedInput) -> &'static str {
        match input {
            ForwardedInput::PointerMove(_) => "move",
            ForwardedInput::PointerPath(_) => "path",
            ForwardedInput::PointerPress(_) => "press",
            ForwardedInput::PointerAim(_) => "aim",
            ForwardedInput::PointerTap(_) => "tap",
            ForwardedInput::WheelTurn(_) => "wheel",
            ForwardedInput::PanGesture(_) => "pan",
            ForwardedInput::KeyPress(_) => "key_press",
            ForwardedInput::KeyStroke(_) => "key_stroke",
            ForwardedInput::TextEntry(_) => "text",
            ForwardedInput::PastedText(_) => "paste",
            ForwardedInput::FilledLogin(_) => "fill",
        }
    }

    fn entered(input: &ForwardedInput) -> bool {
        matches!(
            kind(input),
            "text" | "paste" | "key_stroke" | "key_press" | "fill"
        )
    }

    fn pasted(text: &str, chord: bool) -> ForwardedInput {
        ForwardedInput::PastedText(types::PastedText {
            text: text.to_owned(),
            chord,
        })
    }

    fn key_press(key: &str, pressed: bool) -> ForwardedInput {
        ForwardedInput::KeyPress(types::KeyPress {
            key: key.to_owned(),
            pressed,
        })
    }

    fn key_stroke(key: &str) -> ForwardedInput {
        ForwardedInput::KeyStroke(types::KeyStroke {
            key: key.to_owned(),
            count: 1,
        })
    }

    fn filled(
        username: Option<&str>,
        password: Option<&str>,
        code: Option<&str>,
    ) -> ForwardedInput {
        ForwardedInput::FilledLogin(types::FilledLogin {
            username: username.map(str::to_owned),
            password: password.map(str::to_owned),
            code: code.map(str::to_owned),
        })
    }

    fn point_of(input: &ForwardedInput) -> (f64, f64) {
        let at = match input {
            ForwardedInput::PointerMove(each) => &each.point,
            ForwardedInput::PointerPress(each) => &each.point,
            ForwardedInput::PointerAim(each) => &each.point,
            ForwardedInput::PointerTap(each) => &each.point,
            ForwardedInput::WheelTurn(each) => &each.point,
            ForwardedInput::PanGesture(each) => &each.point,
            ForwardedInput::PointerPath(each) => &each.points.last().unwrap().point,
            ForwardedInput::KeyPress(_)
            | ForwardedInput::KeyStroke(_)
            | ForwardedInput::TextEntry(_)
            | ForwardedInput::PastedText(_)
            | ForwardedInput::FilledLogin(_) => panic!("{input:?} has no point"),
        };
        (at.x.get(), at.y.get())
    }

    type Fill<'a> = (
        LoginRole,
        Vec<(&'a str, &'a str)>,
        Option<&'a str>,
        ForwardedInput,
    );

    struct State {
        forwarded: Vec<ForwardedInput>,
        history: Vec<String>,
        window_sizes: Vec<Option<WindowSize>>,
        focused: FocusedField,
        forward_error: bool,
        unanswered: Vec<String>,
    }

    struct Wire {
        session: AdapterSession,
        to_broker: Option<File>,
    }

    impl Wire {
        fn flush(&mut self) {
            while let Some(encoded) = self.session.poll_transmit() {
                if let Some(out) = self.to_broker.as_mut() {
                    for chunk in encoded.chunks() {
                        let _ = out.write_all(chunk);
                    }
                }
            }
        }
    }

    fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct FakeAdapter {
        state: Arc<Mutex<State>>,
        wire: Arc<Mutex<Wire>>,
        to_broker: PathBuf,
        from_broker: PathBuf,
        stopping: Arc<AtomicBool>,
        reader: Option<JoinHandle<()>>,
    }

    fn answer(
        wire: &mut Wire,
        state: &Mutex<State>,
        picture: &Bytes,
        tab: &TabId,
        received: Received,
    ) {
        let session = &mut wire.session;
        let tab_record = || Tab {
            tab_id: tab.clone(),
            url: TAB_URL.to_owned(),
            title: "Sign in".to_owned(),
        };
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "a handoff reaches only the calls answered here, and the rest are recorded for the failure message"
        )]
        let answered = match received {
            Received::Start(incoming) => {
                let _ = session.event(Event::LaunchConfiguration {
                    configuration: None,
                });
                session.answer(incoming.responder, Ok(()))
            }
            Received::Stop(incoming) => session.answer(incoming.responder, Ok(())),
            Received::CheckHealth(incoming) => session.answer(incoming.responder, Ok(())),
            Received::Sync(incoming) => session.answer(incoming.responder, Ok(())),
            Received::CreateTab(incoming) => session.answer(incoming.responder, Ok(tab_record())),
            Received::ShownFile(incoming) => session.answer(incoming.responder, Ok(None)),
            Received::GetUrl(incoming) => {
                session.answer(incoming.responder, Ok(TAB_URL.to_owned()))
            }
            Received::GetTitle(incoming) => {
                session.answer(incoming.responder, Ok("Sign in".to_owned()))
            }
            Received::CloseTab(incoming) => {
                let _ = session.event(Event::PageClosed {
                    tab_id: incoming.call.tab_id.clone(),
                });
                session.answer(incoming.responder, Ok(()))
            }
            Received::StreamFramesOpen(incoming) => {
                let stream = StreamId::from(incoming.responder.id());
                let opened = session.answer(incoming.responder, Ok(()));
                let _ = session.event(Event::StreamFrame {
                    stream,
                    frame: Frame {
                        jpeg: picture.clone(),
                        width: FRAME_WIDTH as i64,
                        height: FRAME_HEIGHT as i64,
                    },
                });
                opened
            }
            Received::StreamClose(incoming) => session.answer(incoming.responder, Ok(())),
            Received::ForwardInput(incoming) => {
                let mut state = locked(state);
                state.forwarded.push(incoming.call.event.clone());
                let outcome = if state.forward_error && kind(&incoming.call.event) == "paste" {
                    Err(AdapterError::Failed(PlainFailure {
                        code: ErrorCode::InvalidTarget,
                        detail: NOT_PASTED_DETAIL.to_owned(),
                    }))
                } else {
                    Ok(())
                };
                drop(state);
                session.answer(incoming.responder, outcome)
            }
            Received::FocusedField(incoming) => {
                let focused = locked(state).focused.clone();
                session.answer(incoming.responder, Ok(focused))
            }
            Received::TraverseHistory(incoming) => {
                let direction = match incoming.call.direction {
                    types::HistoryDirection::Back => "back",
                    types::HistoryDirection::Forward => "forward",
                };
                locked(state).history.push(direction.to_owned());
                session.answer(incoming.responder, Ok(tab_record()))
            }
            Received::WindowRoom(incoming) => session.answer(incoming.responder, Ok(Some(ROOM))),
            Received::SizeWindow(incoming) => {
                locked(state).window_sizes.push(incoming.call.size.clone());
                session.answer(incoming.responder, Ok(()))
            }
            other => {
                locked(state)
                    .unanswered
                    .push(format!("{:?}", other.operation()));
                Ok(())
            }
        };
        let _ = answered;
    }

    impl FakeAdapter {
        fn serve(to_broker: PathBuf, from_broker: PathBuf) -> Self {
            let state = Arc::new(Mutex::new(State {
                forwarded: Vec::new(),
                history: Vec::new(),
                window_sizes: Vec::new(),
                focused: no_field(),
                forward_error: false,
                unanswered: Vec::new(),
            }));
            let wire = Arc::new(Mutex::new(Wire {
                session: AdapterSession::new(
                    EngineInfo {
                        name: "fake".into(),
                        version: "1".into(),
                    },
                    Capabilities::all(),
                    MINORS.to_vec(),
                ),
                to_broker: None,
            }));
            let stopping = Arc::new(AtomicBool::new(false));
            let reader = {
                let state = Arc::clone(&state);
                let wire = Arc::clone(&wire);
                let to_broker = to_broker.clone();
                let from_broker = from_broker.clone();
                let stopping = Arc::clone(&stopping);
                thread::spawn(move || {
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let picture = picture();
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let tab = TabId::new("tab-1");
                    let Ok(out) = OpenOptions::new().write(true).open(&to_broker) else {
                        return;
                    };
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    {
                        let mut wire = locked(&wire);
                        wire.to_broker = Some(out);
                        wire.flush();
                    }
                    let Ok(mut from) = File::open(&from_broker) else {
                        return;
                    };
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                    let mut buffer = vec![0_u8; 65536];
                    while !stopping.load(Ordering::Acquire) {
                        let read = match from.read(&mut buffer) {
                            Ok(0) | Err(_) => return,
                            Ok(read) => read,
                        };
                        if stopping.load(Ordering::Acquire) {
                            return;
                        }
                        let mut wire = locked(&wire);
                        wire.session.extend(&buffer[..read]);
                        while let Ok(Some(message)) = wire.session.poll_message() {
                            match message {
                                FromBroker::Call(received) => {
                                    answer(&mut wire, &state, &picture, &tab, received);
                                }
                                FromBroker::Cancel(_)
                                | FromBroker::Welcomed(_)
                                | FromBroker::Refused(_)
                                | FromBroker::Violation(_) => {}
                            }
                        }
                        wire.flush();
                    }
                })
            };
            Self {
                state,
                wire,
                to_broker,
                from_broker,
                stopping,
                reader: Some(reader),
            }
        }

        fn state(&self) -> MutexGuard<'_, State> {
            locked(&self.state)
        }
    }

    impl Drop for FakeAdapter {
        fn drop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            drop(locked(&self.wire).to_broker.take());
            let _wake_to = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.to_broker);
            let mut wake_from = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.from_broker);
            if let Ok(file) = wake_from.as_mut() {
                let _ = file.write(&[0]);
            }
            if let Some(reader) = self.reader.take() {
                let _ = reader.join();
            }
        }
    }

    struct Case {
        phone: PhoneBrowser,
        _broker: BrokerProcess,
        fake: FakeAdapter,
        _root: TempDir,
    }

    fn mkfifo(path: &Path) {
        let made = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success(), "mkfifo {}", path.display());
    }

    fn command(socket: &Path, log: &Path, operation: &str, arguments: Value) -> Value {
        let shown = || std::fs::read_to_string(log).unwrap_or_default();
        let mut connection = open_command_request(
            socket,
            Some("agent"),
            &format!("phone-{operation}"),
            operation,
            arguments,
            Duration::from_secs(30),
            false,
        )
        .unwrap_or_else(|error| panic!("{operation}: {error:?}\n{}", shown()));
        let mut next = || {
            receive_message(&mut connection)
                .unwrap_or_else(|error| panic!("{operation}: {error:?}\n{}", shown()))
        };
        assert_eq!("accepted", next()["type"]);
        let answered = next();
        assert_eq!("succeeded", answered["status"], "{answered}");
        result_of(&answered)
    }

    fn case() -> Option<Case> {
        if std::env::var(GATE).as_deref() != Ok("1") {
            eprintln!("skipped: set {GATE}=1 to drive the loopback view in Chrome as a Pixel 7");
            return None;
        }
        let built = std::env::var(BROKER_BIN).unwrap_or_else(|_| BUILT_BROKER.to_owned());
        assert!(
            Path::new(&built).is_file(),
            "{built} is not built; run cargo build --locked --bin betake-broker first"
        );
        let root = TempDir::new("betake-phone-", Some(Path::new("/tmp"))).unwrap();
        let base = root.resolved();
        let to_broker = base.join("to-broker");
        let from_broker = base.join("from-broker");
        mkfifo(&to_broker);
        mkfifo(&from_broker);
        let fake = FakeAdapter::serve(to_broker.clone(), from_broker.clone());
        let relay = json!([
            "/bin/sh",
            "-c",
            RELAY,
            to_broker.display().to_string(),
            from_broker.display().to_string(),
        ]);
        let socket = base.join("run").join("broker.sock");
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
        let mut environ = Environ::new();
        for (name, value) in [
            ("PATH", path),
            ("HOME", base.join("home").display().to_string()),
            ("BETAKE_DATA_DIR", base.join("data").display().to_string()),
            (
                "BETAKE_RUNTIME_DIR",
                base.join("runtime").display().to_string(),
            ),
            ("BETAKE_SOCKET_PATH", socket.display().to_string()),
            ("BETAKE_ADAPTER_COMMAND", relay.to_string()),
            ("BETAKE_SERVE_VIEW_ON_LOOPBACK", "1".to_owned()),
        ] {
            environ.insert(name.into(), value);
        }
        let mut caller = Environ::new();
        caller.insert(BROKER_BIN.into(), built);
        let log = base.join("broker.log");
        let mut broker = BrokerProcess::new(
            socket.clone(),
            log.clone(),
            base.join("data")
                .join("journal")
                .join("operational-journal.sqlite3"),
            environ,
            false,
        );
        broker.start_from(&caller).unwrap();
        command(&socket, &log, "tab.list", json!({}));
        let link = command(
            &socket,
            &log,
            "tab.handoff",
            json!({"reason": "Sign in with your password"}),
        )["link"]
            .as_str()
            .unwrap()
            .to_owned();
        let phone = PhoneBrowser::open_phone(&link, Launch::default(), FRAME_WIDTH).must();
        Some(Case {
            phone,
            _broker: broker,
            fake,
            _root: root,
        })
    }

    impl Case {
        fn forwarded(&self) -> Vec<ForwardedInput> {
            self.fake.state().forwarded.clone()
        }

        fn of(&self, wanted: &str) -> Vec<ForwardedInput> {
            self.forwarded()
                .into_iter()
                .filter(|input| wanted == "any" || kind(input) == wanted)
                .collect()
        }

        fn wait_for(&self, wanted: &str, count: usize) -> Vec<ForwardedInput> {
            let waited = wait_until(&format!("{count} {wanted} inputs"), INPUT_TIMEOUT, || {
                Ok(self.of(wanted).len() >= count)
            });
            if waited.is_err() {
                let state = self.fake.state();
                panic!(
                    "{count} {wanted} inputs did not arrive: {:?}; unanswered {:?}",
                    state.forwarded, state.unanswered
                );
            }
            self.of(wanted)
        }

        fn sent_since(&self, start: usize) -> Vec<ForwardedInput> {
            clock::pause(SENT_WAIT);
            self.forwarded()
                .split_off(start)
                .into_iter()
                .filter(|input| kind(input) != "aim")
                .collect()
        }

        fn entered(&self) -> Vec<ForwardedInput> {
            self.forwarded().into_iter().filter(entered).collect()
        }

        fn wait_entered(&self, count: usize) {
            wait_until("entered inputs", INPUT_TIMEOUT, || {
                Ok(self.entered().len() >= count)
            })
            .must();
        }

        fn window_sizes(&self) -> Vec<Option<WindowSize>> {
            self.fake.state().window_sizes.clone()
        }

        fn focus(&self, focused: FocusedField) {
            self.fake.state().focused = focused;
        }

        fn focus_text_field(&self) -> usize {
            self.focus(field(TEXT_FIELD, TEXT_CARET, false, LoginRole::None, false));
            self.phone
                .tap_at(self.phone.surface_point(0.4, 0.45).must())
                .must();
            self.phone.until(FIELD_WANTED).must();
            self.forwarded().len()
        }

        fn report_field(&self, region: Region) {
            let [x, y, width, height] = region;
            self.focus(field(
                region,
                [x + 10.0, y + 10.0, 0.0, height - 20.0],
                false,
                LoginRole::None,
                false,
            ));
            let middle = [x + width / 2.0, y + height / 2.0, 0.0, 0.0];
            let [left, top, _, _] = self.phone.field_on_screen(middle, FRAME_WIDTH).must();
            self.phone.tap_at((left, top)).must();
        }

        fn report_login(&self, login: LoginRole, paired: bool, desktop: bool) {
            let password = matches!(login, LoginRole::CurrentPassword | LoginRole::NewPassword);
            self.focus(field(TEXT_FIELD, TEXT_CARET, password, login, paired));
            let point = self.phone.surface_point(0.4, 0.45).must();
            if desktop {
                self.phone.mouse_click(self.phone.page(), point).must();
            } else {
                self.phone.tap_at(point).must();
            }
            let autocomplete = match login {
                LoginRole::None => "off",
                LoginRole::Username => "username",
                LoginRole::CurrentPassword => "current-password",
                LoginRole::NewPassword => "new-password",
                LoginRole::OneTimeCode => "one-time-code",
            };
            let partner = match login {
                LoginRole::Username => Some("password"),
                LoginRole::CurrentPassword | LoginRole::NewPassword => Some("username"),
                LoginRole::None | LoginRole::OneTimeCode => None,
            };
            let partners: Vec<&str> = partner.filter(|_| paired).into_iter().collect();
            wait_until("the login form", INPUT_TIMEOUT, || {
                Ok(truthy(&self.phone.call(
                    LOGIN_SHOWN_SCRIPT,
                    &json!([autocomplete, partners]),
                )?))
            })
            .must();
        }

        fn keys_value(&self) -> Value {
            self.phone
                .evaluate("document.getElementById('keys').value")
                .must()
        }

        fn visible(&self, selector: &str) -> bool {
            truthy(&self.phone.call(VISIBLE_SCRIPT, &json!(selector)).must())
        }

        fn login_fields(&self) -> Vec<Value> {
            let surface = self.phone.login_surface().must();
            surface
                .fields
                .iter()
                .map(|each| {
                    json!({
                        "name": each.name,
                        "type": each.kind,
                        "autocomplete": each.autocomplete,
                        "enabled": each.enabled,
                        "hidden": each.hidden,
                        "value": each.value,
                    })
                })
                .collect()
        }

        fn assert_login_surfaces(&self, desktop: bool) {
            let field = |name: &str, kind: &str, autocomplete: &str, enabled: bool| {
                json!({
                    "name": name,
                    "type": kind,
                    "autocomplete": autocomplete,
                    "enabled": enabled,
                    "hidden": name != "keys" && !enabled,
                    "value": "",
                })
            };
            let idle_username = field("username", "text", "username", false);
            let idle_password = field("password", "password", "current-password", false);
            for (login, paired, fields) in [
                (
                    LoginRole::CurrentPassword,
                    true,
                    vec![
                        field("username", "text", "username", true),
                        field("keys", "password", "current-password", true),
                        idle_password.clone(),
                    ],
                ),
                (
                    LoginRole::Username,
                    true,
                    vec![
                        idle_username.clone(),
                        field("keys", "text", "username", true),
                        field("password", "password", "current-password", true),
                    ],
                ),
                (
                    LoginRole::Username,
                    false,
                    vec![
                        idle_username.clone(),
                        field("keys", "text", "username", true),
                        idle_password.clone(),
                    ],
                ),
                (
                    LoginRole::NewPassword,
                    true,
                    vec![
                        field("username", "text", "username", true),
                        field("keys", "password", "new-password", true),
                        idle_password.clone(),
                    ],
                ),
                (
                    LoginRole::CurrentPassword,
                    false,
                    vec![
                        idle_username.clone(),
                        field("keys", "password", "current-password", true),
                        idle_password.clone(),
                    ],
                ),
                (
                    LoginRole::OneTimeCode,
                    true,
                    vec![
                        idle_username.clone(),
                        field("keys", "text", "one-time-code", true),
                        idle_password.clone(),
                    ],
                ),
                (
                    LoginRole::None,
                    false,
                    vec![
                        idle_username.clone(),
                        field("keys", "text", "off", true),
                        idle_password.clone(),
                    ],
                ),
            ] {
                self.report_login(login, paired, desktop);
                let surface = self.phone.login_surface().must();
                assert_eq!(Some("form"), surface.form.as_deref(), "{login:?} {paired}");
                assert!(surface.focused, "{login:?} {paired}");
                assert_eq!(fields, self.login_fields(), "{login:?} {paired}");
            }
        }

        fn assert_fills_send_one_message_each(&self, desktop: bool) {
            let empty = vec![json!(""); 3];
            let values_of = |case: &Self| -> Vec<Value> {
                case.login_fields()
                    .iter()
                    .map(|each| each["value"].clone())
                    .collect()
            };
            let fills: [Fill<'_>; 5] = [
                (
                    LoginRole::CurrentPassword,
                    vec![("username", USERNAME), ("keys", PASSWORD)],
                    None,
                    filled(Some(USERNAME), Some(PASSWORD), None),
                ),
                (
                    LoginRole::CurrentPassword,
                    vec![("keys", PASSWORD)],
                    None,
                    filled(None, Some(PASSWORD), None),
                ),
                (
                    LoginRole::Username,
                    vec![("keys", USERNAME), ("password", PASSWORD)],
                    None,
                    filled(Some(USERNAME), Some(PASSWORD), None),
                ),
                (
                    LoginRole::Username,
                    vec![("keys", USERNAME)],
                    Some("insertReplacementText"),
                    filled(Some(USERNAME), None, None),
                ),
                (
                    LoginRole::OneTimeCode,
                    vec![("keys", "482193")],
                    None,
                    filled(None, None, Some("482193")),
                ),
            ];
            for (login, values, input_type, expected) in fills {
                self.report_login(login, true, desktop);
                let before = self.entered().len();
                self.phone.fill(&values, input_type).must();
                self.wait_entered(before + 1);
                clock::pause(SETTLE);
                assert_eq!(
                    vec![expected],
                    self.entered().split_off(before),
                    "{login:?}"
                );
                assert_eq!(empty, values_of(self), "{login:?}");
            }
            self.report_login(LoginRole::None, false, desktop);
            let before = self.entered().len();
            self.phone.fill(&[("keys", USERNAME)], None).must();
            clock::pause(SENT_WAIT);
            assert_eq!(
                Vec::<ForwardedInput>::new(),
                self.entered().split_off(before)
            );
            assert_eq!(empty, values_of(self));
        }
    }

    #[test]
    fn test_the_picture_fills_the_phone_width_under_a_compact_toolbar() {
        let Some(c) = case() else { return };
        let surface = c.phone.surface().must();
        let stage = c.phone.stage().must();
        let width = c.phone.evaluate("innerWidth").must().as_f64().unwrap();
        assert!((width - stage.width).abs() <= 1.0, "{width} {stage:?}");
        assert!((surface.y - stage.y).abs() <= 1.0, "{surface:?} {stage:?}");
        assert!(surface.y < 120.0, "{surface:?}");
        for control in ["#keyboard", "#right", "#fit", "#dismiss"] {
            assert!(c.visible(control), "{control}");
        }
        c.phone.click("#dismiss").must();
        assert!(!c.visible(".limits"));
    }

    #[test]
    fn test_the_fitted_page_ends_inside_the_phone_screen() {
        let Some(c) = case() else { return };
        wait_until("one window size", INPUT_TIMEOUT, || {
            Ok(c.window_sizes().len() == 1)
        })
        .must();
        let fitted = c.window_sizes()[0].clone().unwrap();
        let surface = c.phone.surface().must();
        let page_width = (fitted.width - ROOM.chrome.width) as f64;
        let page_height = (fitted.height - ROOM.chrome.height) as f64;
        let shown_height = page_height * surface.width / page_width;
        assert!(shown_height <= surface.height, "{shown_height} {surface:?}");
        assert!(
            shown_height > surface.height / 2.0,
            "{shown_height} {surface:?}"
        );
    }

    #[test]
    fn test_the_window_follows_the_phone_on_rotation_but_not_its_keyboard() {
        let Some(mut c) = case() else { return };
        wait_until("one window size", INPUT_TIMEOUT, || {
            Ok(c.window_sizes().len() == 1)
        })
        .must();
        let portrait = c.phone.open_keyboard_resizing_the_page().must();
        c.phone.close_keyboard(portrait).must();
        assert_eq!(1, c.window_sizes().len(), "{:?}", c.window_sizes());
        c.phone.rotate(portrait).must();
        wait_until("two window sizes", INPUT_TIMEOUT, || {
            Ok(c.window_sizes().len() == 2)
        })
        .must();
        let sizes = c.window_sizes();
        let upright = sizes[0].clone().unwrap();
        let turned = sizes[1].clone().unwrap();
        assert!(upright.height > upright.width, "{upright:?}");
        assert!(turned.width > turned.height, "{turned:?}");
    }

    #[test]
    fn test_a_tap_clicks_without_raising_the_keyboard() {
        let Some(c) = case() else { return };
        c.phone
            .tap_at(c.phone.surface_point(0.5, 0.5).must())
            .must();
        let ForwardedInput::PointerTap(tap) = c.wait_for("tap", 1).remove(0) else {
            unreachable!()
        };
        assert_eq!(types::PointerButton::Left, tap.button);
        assert_eq!(1, tap.clicks);
        assert!(
            (FRAME_WIDTH / 2.0 - tap.point.x.get()).abs() <= 4.0,
            "{tap:?}"
        );
        assert!(
            (FRAME_HEIGHT / 2.0 - tap.point.y.get()).abs() <= 4.0,
            "{tap:?}"
        );
        assert!(!c.phone.keyboard_focused().must());
    }

    #[test]
    fn test_a_double_tap_double_clicks_and_the_toggle_right_clicks() {
        let Some(c) = case() else { return };
        let point = c.phone.surface_point(0.25, 0.25).must();
        c.phone.tap_at(point).must();
        c.phone.tap_at(point).must();
        let taps = c.wait_for("tap", 2);
        let clicks: Vec<i64> = taps
            .iter()
            .filter_map(|tap| {
                if let ForwardedInput::PointerTap(tap) = tap {
                    Some(tap.clicks)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(vec![1, 2], clicks);
        assert_eq!(point_of(&taps[0]), point_of(&taps[1]));
        c.phone.click("#right").must();
        clock::pause(DOUBLE_TAP_GAP);
        c.phone
            .tap_at(c.phone.surface_point(0.75, 0.75).must())
            .must();
        let ForwardedInput::PointerTap(right) = c.wait_for("tap", 3).remove(2) else {
            unreachable!()
        };
        assert_eq!(types::PointerButton::Right, right.button);
    }

    #[test]
    fn test_mouse_events_a_browser_derives_from_a_tap_are_not_sent_again() {
        let Some(c) = case() else { return };
        let point = c.phone.surface_point(0.5, 0.5).must();
        c.phone.tap_at(point).must();
        c.phone.touch_mouse(point).must();
        c.wait_for("tap", 1);
        clock::pause(SENT_WAIT);
        let kinds: Vec<&str> = c
            .forwarded()
            .iter()
            .map(kind)
            .filter(|each| *each != "aim")
            .collect();
        assert_eq!(vec!["tap"], kinds);
        assert!(!c.phone.keyboard_focused().must());
    }

    #[test]
    fn test_a_mouse_click_right_after_a_tap_is_sent() {
        let Some(c) = case() else { return };
        c.phone
            .tap_at(c.phone.surface_point(0.3, 0.3).must())
            .must();
        c.wait_for("tap", 1);
        c.phone
            .mouse_click(c.phone.page(), c.phone.surface_point(0.6, 0.6).must())
            .must();
        let pressed: Vec<bool> = c
            .wait_for("press", 2)
            .iter()
            .map(|press| matches!(press, ForwardedInput::PointerPress(press) if press.pressed))
            .collect();
        assert_eq!(vec![true, false], pressed);
    }

    #[test]
    fn test_a_one_finger_drag_pans_the_page_with_momentum() {
        let Some(c) = case() else { return };
        let dragged = c
            .phone
            .drag_up(c.phone.surface_point(0.5, 0.8).must())
            .must();
        let ended = || {
            c.forwarded().iter().any(|input| {
                matches!(input, ForwardedInput::PanGesture(pan) if pan.phase == types::PanPhase::End)
            })
        };
        wait_until("the pan to end", INPUT_TIMEOUT, || Ok(ended())).must();
        let pans: Vec<types::PanGesture> = c
            .forwarded()
            .into_iter()
            .filter_map(|input| {
                if let ForwardedInput::PanGesture(pan) = input {
                    Some(pan)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(types::PanPhase::Begin, pans[0].phase);
        assert_eq!(types::PanPhase::End, pans.last().unwrap().phase);
        let dragged = dragged * FRAME_WIDTH / c.phone.stage().must().width;
        let travelled: f64 = pans.iter().map(|pan| pan.delta.y.get()).sum();
        assert!(travelled > dragged, "{travelled} {dragged}");
        assert!(pans.iter().all(|pan| pan.point == pans[0].point));
        assert!(c.of("tap").is_empty(), "{:?}", c.forwarded());
    }

    #[test]
    fn test_a_mouse_presses_where_its_path_ends_between_whole_pixels() {
        let Some(c) = case() else { return };
        let (x, y) = c.phone.surface_point(0.4, 0.4).must();
        let page = c.phone.page();
        c.phone.mouse_move(page, (x + 0.3, y + 0.3)).must();
        c.phone.mouse_click(page, (x + 2.7, y + 2.6)).must();
        let presses = c.wait_for("press", 2);
        let paths = c.of("path");
        let end = point_of(paths.last().unwrap());
        assert_ne!(end.0.round(), end.0, "{end:?}");
        let pressed: Vec<bool> = presses
            .iter()
            .map(|press| matches!(press, ForwardedInput::PointerPress(press) if press.pressed))
            .collect();
        assert_eq!(vec![true, false], pressed);
        assert_eq!(
            vec![end, end],
            presses.iter().map(point_of).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_android_typing_reaches_the_broker_as_text_and_keys() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        assert!(c.phone.keyboard_focused().must());
        c.phone.android_type("hello").must();
        let text = c.wait_for("text", 1).remove(0);
        assert_eq!(
            ForwardedInput::TextEntry(types::TextEntry {
                text: "hello".into()
            }),
            text
        );
        c.phone.input_event("deleteContentBackward").must();
        c.phone.input_event("insertLineBreak").must();
        assert_eq!(
            vec![key_stroke("Backspace"), key_stroke("Enter")],
            c.wait_for("key_stroke", 2)
        );
        assert!(c.of("key_press").is_empty());
        assert_eq!(json!(""), c.keys_value());
    }

    #[test]
    fn test_a_paste_the_tab_cannot_take_is_refused_with_its_reason_alone() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        let key = "\u{1f511}";
        let mut lone = utf16("lone");
        lone.push(0xd800);
        let mut reversed = vec![0xdc00];
        reversed.extend(utf16("reversed"));
        reversed.push(0xd83d);
        for (units, shown) in [
            (utf16(&"x".repeat(2049)), TOO_LONG),
            (utf16(&key.repeat(2049)), TOO_LONG),
            (lone, UNPASTABLE),
            (reversed, UNPASTABLE),
            (Vec::new(), EMPTY),
        ] {
            assert!(!c.phone.paste(&units, None).must());
            assert_eq!(
                Some(shown.to_owned()),
                c.phone.notice().must(),
                "{}",
                units.len()
            );
        }
        assert!(!c.phone.paste(&utf16(&key.repeat(2048)), None).must());
        assert_eq!(
            vec![pasted(&key.repeat(2048), false)],
            c.wait_for("paste", 1)
        );
        clock::pause(SETTLE);
        assert_eq!(vec![pasted(&key.repeat(2048), false)], c.forwarded());
    }

    #[test]
    fn test_control_characters_in_a_paste_become_spaces_as_typed_text_does() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        assert!(
            !c.phone
                .paste(&utf16("page\u{c}\u{1b}[2Jnext\u{7f}\tend\r\n"), None)
                .must()
        );
        assert_eq!(
            vec![pasted("page [2Jnext \tend\r\n", false)],
            c.wait_for("paste", 1)
        );
        assert_eq!(None, c.phone.notice().must());
    }

    #[test]
    fn test_a_paste_the_tab_did_not_take_tells_the_person() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.fake.state().forward_error = true;
        assert!(!c.phone.paste(&utf16("hunter2"), None).must());
        c.phone
            .until("!document.getElementById('notice').hidden")
            .must();
        assert_eq!(Some(NOT_TAKEN.to_owned()), c.phone.notice().must());
        assert_eq!(vec![pasted("hunter2", false)], c.forwarded());
    }

    #[test]
    fn test_a_modifier_reaches_the_tab_when_it_is_pressed() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        for (modifier, flag) in [("Meta", "metaKey"), ("Control", "ctrlKey")] {
            let start = c.forwarded().len();
            assert!(
                !c.phone
                    .key_event("keydown", modifier, &[(flag, true)])
                    .must()
            );
            wait_until("the modifier press", INPUT_TIMEOUT, || {
                Ok(c.forwarded().len() > start)
            })
            .must();
            assert_eq!(
                Some(&key_press(modifier, true)),
                c.forwarded().split_off(start).last()
            );
            assert!(!c.phone.key_event("keyup", modifier, &[]).must());
            wait_until("the modifier release", INPUT_TIMEOUT, || {
                Ok(c.forwarded().len() > start + 1)
            })
            .must();
            assert_eq!(
                Some(&key_press(modifier, false)),
                c.forwarded().split_off(start).last()
            );
        }
    }

    #[test]
    fn test_the_paste_chord_brings_its_paste_marked_as_the_chord_without_its_v() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        for (modifier, flag) in [("Meta", "metaKey"), ("Control", "ctrlKey")] {
            c.phone
                .key_event("keydown", modifier, &[(flag, true)])
                .must();
            assert!(c.phone.key_event("keydown", "v", &[(flag, true)]).must());
            assert!(
                !c.phone
                    .paste(&utf16(&format!("chord {modifier}")), None)
                    .must()
            );
            c.phone.key_event("keyup", "v", &[(flag, true)]).must();
            c.phone.key_event("keyup", modifier, &[]).must();
        }
        assert!(!c.phone.paste(&utf16("menu"), None).must());
        assert_eq!(
            vec![
                key_press("Meta", true),
                pasted("chord Meta", true),
                key_press("Meta", false),
                key_press("Control", true),
                pasted("chord Control", true),
                key_press("Control", false),
                pasted("menu", false),
            ],
            c.wait_for("any", 7)
        );
        clock::pause(SETTLE);
        assert_eq!(7, c.forwarded().len());
    }

    #[test]
    fn test_a_paste_chord_that_brings_no_text_sends_no_paste() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.phone
            .key_event("keydown", "Meta", &[("metaKey", true)])
            .must();
        c.phone
            .key_event("keydown", "v", &[("metaKey", true)])
            .must();
        assert!(!c.phone.paste(&[], None).must());
        assert_eq!(Some(EMPTY.to_owned()), c.phone.notice().must());
        c.phone
            .key_event("keydown", "v", &[("metaKey", true)])
            .must();
        c.phone.key_event("keyup", "Meta", &[]).must();
        assert!(!c.phone.paste(&utf16("menu"), None).must());
        assert_eq!(
            vec![
                key_press("Meta", true),
                key_press("Meta", false),
                pasted("menu", false)
            ],
            c.wait_for("any", 3)
        );
        clock::pause(SETTLE);
        assert_eq!(3, c.forwarded().len());
    }

    #[test]
    fn test_the_paste_chord_is_left_to_the_viewer_and_never_reaches_the_tab() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        for modifier in ["metaKey", "ctrlKey"] {
            assert!(c.phone.paste_shortcut(modifier).must(), "{modifier}");
        }
        assert!(!c.phone.paste(&utf16("after"), None).must());
        assert_eq!(vec![pasted("after", true)], c.wait_for("paste", 1));
        assert!(c.of("key_press").is_empty(), "{:?}", c.forwarded());
    }

    #[test]
    fn test_a_text_field_puts_the_input_over_it_where_the_view_shows_it() {
        let Some(c) = case() else { return };
        c.phone.assert_field_input_idle().must();
        c.focus_text_field();
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        c.report_field(MOVED_FIELD);
        c.phone
            .assert_field_input_over(MOVED_FIELD, FRAME_WIDTH)
            .must();
        c.phone
            .pinch_out(c.phone.field_point(0.5, 0.5).must())
            .must();
        c.phone.until(STAGE_WIDER_THAN_THE_PHONE).must();
        c.phone
            .assert_field_input_over(MOVED_FIELD, FRAME_WIDTH)
            .must();
        c.phone.click("#keyboard").must();
        let zoomed = FRAME_WIDTH * 28.0 / (MOVED_FIELD[3] - 20.0);
        c.phone
            .until(&format!(
                "Math.abs(document.getElementById('stage').getBoundingClientRect().width - {zoomed}) < 2"
            ))
            .must();
        c.phone
            .assert_field_input_over(MOVED_FIELD, FRAME_WIDTH)
            .must();
    }

    #[test]
    fn test_a_login_report_puts_its_partner_field_under_the_input() {
        let Some(c) = case() else { return };
        c.report_login(LoginRole::Username, true, false);
        let shown = c
            .phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        assert_eq!(vec![shown.rect], shown.partners);
    }

    #[test]
    fn test_a_report_without_an_editable_field_puts_the_input_back() {
        let Some(c) = case() else { return };
        c.focus_text_field();
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        c.focus(no_field());
        c.phone
            .tap_at(c.phone.surface_point(0.8, 0.8).must())
            .must();
        c.phone.assert_field_input_idle().must();
    }

    #[test]
    fn test_a_drag_or_pinch_on_the_field_moves_the_page_not_the_field() {
        let Some(c) = case() else { return };
        let start = c.focus_text_field();
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        c.phone.drag_up(c.phone.field_point(0.5, 0.5).must()).must();
        wait_until("the pan to end", INPUT_TIMEOUT, || {
            Ok(c.forwarded().split_off(start).iter().any(|input| {
                matches!(input, ForwardedInput::PanGesture(pan) if pan.phase == types::PanPhase::End)
            }))
        })
        .must();
        let sent = c.sent_since(start);
        assert!(sent.iter().all(|input| kind(input) == "pan"), "{sent:?}");
        assert!(!c.phone.keyboard_focused().must());
        c.phone
            .pinch_out(c.phone.field_point(0.5, 0.5).must())
            .must();
        c.phone.until(STAGE_WIDER_THAN_THE_PHONE).must();
        assert!(!c.phone.keyboard_focused().must());
    }

    #[test]
    fn test_a_long_press_that_drags_on_the_field_drags_without_pasting() {
        let Some(c) = case() else { return };
        let start = c.focus_text_field();
        c.phone.hold_clipboard("not pasted").must();
        c.phone
            .long_press(c.phone.field_point(0.5, 0.5).must(), 120.0)
            .must();
        wait_until("two presses", INPUT_TIMEOUT, || {
            Ok(c.forwarded()
                .split_off(start)
                .iter()
                .filter(|input| kind(input) == "press")
                .count()
                == 2)
        })
        .must();
        let sent = c.sent_since(start);
        let presses: Vec<&ForwardedInput> =
            sent.iter().filter(|input| kind(input) == "press").collect();
        let pressed: Vec<bool> = presses
            .iter()
            .map(|press| matches!(press, ForwardedInput::PointerPress(press) if press.pressed))
            .collect();
        assert_eq!(vec![true, false], pressed);
        assert_eq!(Some(presses[0]), sent.first());
        assert_eq!(Some(presses[1]), sent.last());
        assert!(
            sent[1..sent.len() - 1]
                .iter()
                .all(|input| kind(input) == "path"),
            "{sent:?}"
        );
        assert!(
            point_of(presses[0]).1 - point_of(presses[1]).1 > 100.0,
            "{sent:?}"
        );
    }

    #[test]
    fn test_a_long_press_beside_the_field_clicks_without_pasting() {
        let Some(c) = case() else { return };
        let start = c.focus_text_field();
        c.phone.hold_clipboard("not pasted").must();
        c.phone
            .long_press(c.phone.surface_point(0.5, 0.6).must(), 0.0)
            .must();
        c.wait_for("press", 2);
        let sent = c.sent_since(start);
        let pressed: Vec<bool> = sent
            .iter()
            .filter(|input| kind(input) == "press")
            .map(|press| matches!(press, ForwardedInput::PointerPress(press) if press.pressed))
            .collect();
        assert_eq!(vec![true, false], pressed);
        assert!(!sent.iter().any(|input| kind(input) == "paste"), "{sent:?}");
    }

    #[test]
    fn test_a_mousedown_a_browser_derives_from_a_tap_keeps_the_keyboard_open() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        let point = c.phone.surface_point(0.5, 0.8).must();
        c.phone.tap_at(point).must();
        c.wait_for("tap", 1);
        assert_eq!(vec![false, true, true], c.phone.touch_mouse(point).must());
        assert!(c.phone.keyboard_focused().must());
    }

    #[test]
    fn test_a_login_report_presents_a_login_form_focused_on_the_matching_field() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.assert_login_surfaces(false);
    }

    #[test]
    fn test_a_managers_fill_sends_one_fill_and_leaves_the_fields_empty() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.assert_fills_send_one_message_each(false);
    }

    #[test]
    fn test_a_fill_after_a_composition_that_ended_without_input_is_sent() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.report_login(LoginRole::Username, false, false);
        c.phone
            .call(UNFINISHED_COMPOSITION_SCRIPT, &Value::Null)
            .must();
        let before = c.entered().len();
        c.phone.fill(&[("keys", USERNAME)], None).must();
        c.wait_entered(before + 1);
        assert_eq!(
            vec![filled(Some(USERNAME), None, None)],
            c.entered().split_off(before)
        );
    }

    #[test]
    fn test_typing_on_a_login_form_sends_what_it_sends_elsewhere() {
        let Some(c) = case() else { return };
        c.phone.click("#keyboard").must();
        let mut sent = Vec::new();
        for login in [
            LoginRole::None,
            LoginRole::CurrentPassword,
            LoginRole::Username,
        ] {
            c.report_login(login, true, false);
            let before = c.entered().len();
            c.phone.android_type("hello").must();
            c.phone.input_event("deleteContentBackward").must();
            c.phone.input_event("insertLineBreak").must();
            c.phone.paste(&utf16("pasted"), None).must();
            c.phone.compose(&["w", "wo", "word"]).must();
            c.wait_entered(before + 6);
            clock::pause(SENT_WAIT);
            sent.push(c.entered().split_off(before));
            assert_eq!(json!(""), c.keys_value(), "{login:?}");
        }
        assert_eq!(vec![sent[0].clone(); 3], sent);
        assert!(
            !sent[0].iter().any(|input| kind(input) == "fill"),
            "{sent:?}"
        );
    }

    #[test]
    fn test_a_desktop_view_presents_the_login_form_and_sends_its_fill() {
        let Some(mut c) = case() else { return };
        let url = c.phone.url().to_owned();
        c.phone.switch_to_desktop(&url).must();
        c.assert_login_surfaces(true);
        c.assert_fills_send_one_message_each(true);
        c.report_login(LoginRole::CurrentPassword, true, true);
        c.phone.call(SUBMITS_SCRIPT, &Value::Null).must();
        let before = c.entered().len();
        let page = c.phone.page();
        for key in [LETTER_A, LETTER_B, ENTER] {
            c.phone.press_key(page, None, key).must();
        }
        c.wait_entered(before + 6);
        assert_eq!(
            vec![
                key_press("a", true),
                key_press("a", false),
                key_press("b", true),
                key_press("b", false),
                key_press("Enter", true),
                key_press("Enter", false),
            ],
            c.entered().split_off(before)
        );
        c.phone
            .evaluate("document.getElementById('keys').form.requestSubmit()")
            .must();
        assert_eq!(
            json!({"submits": 1, "stayed": true}),
            c.phone.call(SUBMITTED_SCRIPT, &Value::Null).must()
        );
    }

    const LETTER_A: Key = Key {
        key: "a",
        code: "KeyA",
        key_code: 65,
        location: 0,
        modifier: 0,
    };
    const LETTER_B: Key = Key {
        key: "b",
        code: "KeyB",
        key_code: 66,
        location: 0,
        modifier: 0,
    };
    const ENTER: Key = Key {
        key: "Enter",
        code: "Enter",
        key_code: 13,
        location: 0,
        modifier: 0,
    };

    #[test]
    fn test_a_password_report_masks_the_field_and_zooms_to_it() {
        let Some(c) = case() else { return };
        c.focus(field(TEXT_FIELD, TEXT_CARET, true, LoginRole::None, false));
        c.phone.click("#keyboard").must();
        c.phone
            .tap_at(c.phone.surface_point(0.4, 0.45).must())
            .must();
        c.phone
            .until("document.getElementById('keys').type === 'password'")
            .must();
        c.phone
            .until(
                "document.getElementById('stage').getBoundingClientRect().width > innerWidth + 1",
            )
            .must();
        let stage = c.phone.stage().must();
        let surface = c.phone.surface().must();
        let scale = stage.width / FRAME_WIDTH;
        assert!((28.0 / 20.0 - scale).abs() <= 0.01, "{scale}");
        let top = stage.y + 300.0 * scale;
        let left = stage.x + 400.0 * scale;
        assert!(top >= surface.y, "{top} {surface:?}");
        assert!(
            top + 40.0 * scale <= surface.y + surface.height,
            "{top} {surface:?}"
        );
        assert!(left >= surface.x, "{left} {surface:?}");
        c.phone.click("#fit").must();
        let width = c.phone.evaluate("innerWidth").must().as_f64().unwrap();
        assert!((width - c.phone.stage().must().width).abs() <= 1.0);
    }
}
