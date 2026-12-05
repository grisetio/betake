#[cfg(test)]
mod tailnet_phone_viewer {
    use std::collections::{BTreeSet, HashMap};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::Duration;

    use betake_live::clock;
    use betake_live::phone_viewer::{
        Broker, CONNECTED, ENDED, ENDED_TIMEOUT, ENDING_CONTROLS, FIELD_LINE_PX, FIELD_WANTED,
        FITTED, HISTORY_ENTRIES, HostRule, INPUT_TIMEOUT, Launch, OTHER_CARET, OTHER_FIELD,
        PhoneBrowser, PhoneError, QUIET, Region, SMALL_CARET, TAKEN_BACK, TouchType, truthy, utf16,
        wait_until,
    };
    use betake_live::run::{run_captured, wait_until as wait_for_exit};
    use betake_live::tempdir::TempDir;
    use serde_json::{Value, json};

    const GATE: &str = "BETAKE_CHROME_PHONE";
    const VIEW_PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tailnet/internal/view");
    const FRAME_WIDTH: f64 = 1280.0;
    const TEXT_FIELD: Region = [400.0, 300.0, 300.0, 40.0];
    const MOVED_FIELD: Region = [200.0, 150.0, 240.0, 50.0];
    const STALE_FIELD: Region = [400.0, 60.0, 300.0, 40.0];
    const VIEW_HOST: &str = "view.example.ts.net";
    const BUILD_TIMEOUT: Duration = Duration::from_secs(600);
    const REPLACED_WAIT: Duration = Duration::from_millis(3000);
    const SETTLE: Duration = Duration::from_millis(200);
    const SENT_WAIT: Duration = Duration::from_millis(300);

    trait Must<T> {
        fn must(self) -> T;
    }

    impl<T> Must<T> for Result<T, PhoneError> {
        fn must(self) -> T {
            self.unwrap_or_else(|error| panic!("{error}"))
        }
    }

    fn region(region: Region) -> Value {
        let [x, y, width, height] = region;
        json!({"x": x, "y": y, "width": width, "height": height})
    }

    fn number(entry: &Value, name: &str) -> f64 {
        entry[name]
            .as_f64()
            .unwrap_or_else(|| panic!("{entry} has no number {name}"))
    }

    struct ViewServer {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<Value>,
        inputs: Vec<Value>,
        answered: HashMap<String, usize>,
        placed: Option<(Region, Region)>,
    }

    impl ViewServer {
        fn start(binary: &std::path::Path) -> (Self, Value) {
            let mut child = Command::new(binary)
                .args(["-test.run", "^TestServeTheFramesViewToAPhoneBrowser$"])
                .current_dir(VIEW_PACKAGE)
                .env("BETAKE_VIEW_PHONE", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            let (sender, lines) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { return };
                    if line.starts_with('{') {
                        let Ok(parsed) = serde_json::from_str(&line) else {
                            continue;
                        };
                        if sender.send(parsed).is_err() {
                            return;
                        }
                    }
                }
            });
            let serving: Value = lines.recv_timeout(INPUT_TIMEOUT).unwrap();
            assert_eq!("serving", serving["type"]);
            let server = Self {
                stdin: child.stdin.take(),
                child,
                lines,
                inputs: Vec::new(),
                answered: HashMap::new(),
                placed: None,
            };
            (server, serving)
        }

        fn received(&mut self) -> Vec<Value> {
            while let Ok(line) = self.lines.try_recv() {
                let message = &line["message"];
                assert!(message.is_object(), "{line}");
                self.inputs.push(message.clone());
            }
            self.inputs.clone()
        }

        fn of_kind(&mut self, kind: &str) -> Vec<Value> {
            self.received()
                .into_iter()
                .filter(|entry| entry["type"] == kind)
                .collect()
        }

        fn wait_for(&mut self, kind: &str, count: usize) -> Result<Vec<Value>, PhoneError> {
            wait_until(&format!("{count} {kind} inputs"), INPUT_TIMEOUT, || {
                Ok(self.of_kind(kind).len() >= count)
            })?;
            Ok(self.of_kind(kind))
        }

        fn first(&mut self, kind: &str) -> Value {
            self.wait_for(kind, 1).must().swap_remove(0)
        }

        fn ended_pans(&mut self) -> usize {
            self.received()
                .iter()
                .filter(|entry| entry["type"] == "pan" && entry["phase"] == "end")
                .count()
        }

        fn control(&mut self, message: &Value) -> Result<(), PhoneError> {
            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| PhoneError::Expected("the view server's input is closed".into()))?;
            writeln!(stdin, "{message}")
                .and_then(|()| stdin.flush())
                .map_err(PhoneError::io("writing to the view server"))
        }

        fn close_handoff(&mut self, outcome: &str) -> Result<(), PhoneError> {
            self.control(&json!({"close": outcome}))
        }

        fn report(&mut self, field: Value) -> Result<(), PhoneError> {
            let mut message = json!({"type": "field"});
            if let (Some(message), Value::Object(field)) = (message.as_object_mut(), field) {
                message.extend(field);
            }
            self.control(&message)
        }

        fn report_field(&mut self, region: Region) {
            let [x, y, width, height] = region;
            self.report(json!({
                "editable": true,
                "password": false,
                "rect": {"x": x, "y": y, "width": width, "height": height},
                "caret": {"x": x + 10.0, "y": y + 10.0, "width": 0, "height": height - 20.0},
            }))
            .must();
        }

        fn directions(&mut self) -> Vec<String> {
            self.of_kind("history")
                .iter()
                .map(|entry| entry["direction"].as_str().unwrap_or_default().to_owned())
                .collect()
        }

        fn taps(&mut self) -> usize {
            self.of_kind("tap").len()
        }

        fn sent(&mut self) -> Vec<Value> {
            clock::pause(SENT_WAIT);
            self.received()
                .into_iter()
                .filter(|entry| entry["type"] != "aim" && entry["type"] != "area")
                .collect()
        }
    }

    impl Broker for ViewServer {
        fn place_field(&mut self, region: Region, caret: Region) {
            self.placed = Some((region, caret));
        }

        fn answer(&mut self, kind: &str) -> Result<(), PhoneError> {
            let seen = self.answered.get(kind).copied().unwrap_or(0) + 1;
            self.answered.insert(kind.to_owned(), seen);
            if kind == "pan" {
                wait_until("the pan to end", INPUT_TIMEOUT, || {
                    Ok(self.ended_pans() >= seen)
                })?;
            } else {
                self.wait_for(kind, seen)?;
            }
            let (field, caret) = self
                .placed
                .ok_or_else(|| PhoneError::Expected("no field was placed".into()))?;
            self.report(json!({
                "editable": true,
                "password": false,
                "rect": region(field),
                "caret": region(caret),
                "pressed": kind == "tap",
            }))
        }
    }

    impl Drop for ViewServer {
        fn drop(&mut self) {
            drop(self.stdin.take());
            let exited = wait_for_exit(&mut self.child, clock::now() + INPUT_TIMEOUT);
            if !matches!(exited, Ok(Some(_))) {
                drop(self.child.kill());
                drop(self.child.wait());
            }
        }
    }

    struct Case {
        phone: PhoneBrowser,
        server: ViewServer,
        _build: TempDir,
    }

    fn case() -> Option<Case> {
        if std::env::var(GATE).as_deref() != Ok("1") {
            eprintln!("skipped: set {GATE}=1 to drive the tailnet view in Chrome as a Pixel 7");
            return None;
        }
        let build = TempDir::new("betake-phone-view-", None).unwrap();
        let binary = build.path().join("view.test");
        let mut command = Command::new("go");
        command
            .args(["test", "-c", "-o"])
            .arg(&binary)
            .arg(".")
            .current_dir(VIEW_PACKAGE);
        let built = run_captured(command, BUILD_TIMEOUT).unwrap();
        assert_eq!(Some(0), built.status, "{}", built.stderr);
        let (server, serving) = ViewServer::start(&binary);
        let url = serving["url"].as_str().unwrap().to_owned();
        let port = serving["port"].as_str().unwrap();
        let rule = HostRule::parse(&format!("MAP {VIEW_HOST}:443 127.0.0.1:{port}")).unwrap();
        let phone = PhoneBrowser::open_phone(
            &url,
            Launch {
                host_rules: vec![rule],
                ignore_https_errors: true,
            },
            FRAME_WIDTH,
        )
        .must();
        Some(Case {
            phone,
            server,
            _build: build,
        })
    }

    fn ending_controls(phone: &PhoneBrowser) -> bool {
        truthy(&phone.evaluate(ENDING_CONTROLS).must())
    }

    #[test]
    fn test_the_view_reconnects_by_itself_after_its_socket_drops() {
        let Some(mut c) = case() else { return };
        let statuses = c.phone.drop_socket_and_reconnect().must();
        assert!(
            statuses.iter().any(|status| status == "Reconnecting…"),
            "{statuses:?}"
        );
        c.phone
            .tap_at(c.phone.surface_point(0.5, 0.5).must())
            .must();
        c.server.wait_for("tap", 1).must();
    }

    #[test]
    fn test_an_open_view_without_ending_controls_says_the_agent_took_the_tab() {
        let Some(mut c) = case() else { return };
        c.phone.until(CONNECTED).must();
        assert!(!ending_controls(&c.phone));
        c.server.close_handoff("taken_back").must();
        c.phone
            .until_within(c.phone.page(), TAKEN_BACK, ENDED_TIMEOUT)
            .must();
    }

    #[test]
    fn test_a_view_away_when_the_handoff_ends_says_it_ended() {
        let Some(mut c) = case() else { return };
        assert_eq!(
            ("Reconnecting…".to_owned(), true),
            c.phone.lose_socket_and_stay_away().must()
        );
        c.server.close_handoff("closed").must();
        c.phone
            .until_within(c.phone.page(), ENDED, ENDED_TIMEOUT)
            .must();
        assert!(!ending_controls(&c.phone));
    }

    #[test]
    fn test_a_replaced_view_stops_until_it_is_reloaded() {
        let Some(mut c) = case() else { return };
        let replaced =
            "document.getElementById('status').textContent.startsWith('Opened in another')";
        c.phone.until(CONNECTED).must();
        let url = c.phone.url().to_owned();
        let second = c.phone.new_page(&url).must();
        c.phone.until_on(second, CONNECTED).must();
        c.phone.until(replaced).must();
        assert!(!ending_controls(&c.phone));
        let sockets = c.phone.evaluate("window.__sockets.length").must();
        clock::pause(REPLACED_WAIT);
        assert_eq!(sockets, c.phone.evaluate("window.__sockets.length").must());
        c.phone.until_on(second, CONNECTED).must();
        c.phone.reload(c.phone.page()).must();
        c.phone.until(CONNECTED).must();
        c.phone.until(FITTED).must();
        c.phone.until_on(second, replaced).must();
        c.phone
            .tap_at(c.phone.surface_point(0.5, 0.5).must())
            .must();
        c.server.wait_for("tap", 1).must();
    }

    #[test]
    fn test_gestures_reach_the_broker_through_the_frames_view() {
        let Some(mut c) = case() else { return };
        let inner_width = c.phone.evaluate("innerWidth").must().as_f64().unwrap();
        let stage_width = c.phone.stage().must().width;
        assert!(
            (inner_width - stage_width).abs() <= 1.0,
            "{inner_width} {stage_width}"
        );
        c.phone
            .tap_at(c.phone.surface_point(0.5, 0.5).must())
            .must();
        let tap = c.server.first("tap");
        assert_eq!(json!(["left", 1]), json!([tap["button"], tap["clicks"]]));
        assert!(
            (FRAME_WIDTH / 2.0 - number(&tap, "x")).abs() <= 4.0,
            "{tap}"
        );
        assert!(!c.phone.keyboard_focused().must());

        let dragged = c
            .phone
            .drag_up(c.phone.surface_point(0.5, 0.8).must())
            .must();
        wait_until("a pan to end", INPUT_TIMEOUT, || {
            Ok(c.server.ended_pans() > 0)
        })
        .must();
        let pans = c.server.wait_for("pan", 1).must();
        assert_eq!(
            (json!("begin"), json!("end")),
            (
                pans[0]["phase"].clone(),
                pans[pans.len() - 1]["phase"].clone()
            )
        );
        let travelled: f64 = pans.iter().map(|pan| number(pan, "dy")).sum();
        let stage_width = c.phone.stage().must().width;
        assert!(
            travelled > dragged * FRAME_WIDTH / stage_width,
            "{travelled}"
        );
    }

    #[test]
    fn test_the_browsers_back_and_forward_step_the_tab_and_keep_the_view() {
        let Some(mut c) = case() else { return };
        c.phone.arm_history_with_a_tap().must();
        let server = &mut c.server;
        c.phone
            .assert_browser_history_steps_the_tab(&mut || server.directions(), None)
            .must();
    }

    #[test]
    fn test_before_the_first_touch_a_phones_back_steps_the_tab_and_keeps_the_view() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_close_requests_step_the_tab_until_the_first_touch(&mut || server.directions())
            .must();
    }

    #[test]
    fn test_before_the_first_touch_a_jump_over_the_views_entries_is_one_step() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_a_jump_before_the_first_touch_is_one_step(&mut || server.directions())
            .must();
    }

    #[test]
    fn test_a_desktop_close_request_before_the_first_click_steps_nothing() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_a_desktop_close_request_steps_nothing(&mut || server.directions())
            .must();
    }

    #[test]
    fn test_bursts_of_steps_stay_in_the_view_and_never_overstep() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_bursts_stay_in_the_view_and_never_overstep(&mut || server.directions())
            .must();
    }

    #[test]
    fn test_once_the_handoff_ends_back_leaves_the_view() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_back_leaves_the_view_once_the_handoff_ends(&mut || {
                server.close_handoff("taken_back")
            })
            .must();
    }

    #[test]
    fn test_a_replaced_desktop_view_lets_back_leave_it() {
        let Some(mut c) = case() else { return };
        c.phone.assert_back_leaves_a_replaced_desktop_view().must();
    }

    #[test]
    fn test_a_view_that_cannot_add_history_entries_still_starts() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_a_view_whose_history_fails_still_works(0, &mut || server.taps())
            .must();
    }

    #[test]
    fn test_a_view_that_cannot_arm_its_history_entries_lets_back_leave() {
        let Some(mut c) = case() else { return };
        let server = &mut c.server;
        c.phone
            .assert_a_view_whose_history_fails_still_works(HISTORY_ENTRIES, &mut || server.taps())
            .must();
    }

    #[test]
    fn test_a_desktop_browsers_history_steps_the_tab_and_its_chord_is_not_typed() {
        let Some(mut c) = case() else { return };
        let page = c.phone.open_desktop().must();
        assert_eq!(vec![false], c.phone.press_history_chord(page).must());
        clock::pause(QUIET);
        assert!(!c.server.received().iter().any(|entry| {
            entry["type"] == "keydown" && (entry["key"] == "[" || entry["key"] == "ArrowLeft")
        }));
        let chorded = c.server.directions().len();
        let server = &mut c.server;
        c.phone
            .assert_browser_history_steps_the_tab(
                &mut || server.directions().into_iter().skip(chorded).collect(),
                Some(page),
            )
            .must();
    }

    #[test]
    fn test_a_tap_ripples_under_the_finger_without_taking_input() {
        let Some(mut c) = case() else { return };
        c.phone.assert_taps_ripple_under_the_finger().must();
        c.server.wait_for("tap", 2).must();
    }

    #[test]
    fn test_one_finger_aims_on_touch_down_where_its_tap_lands() {
        let Some(mut c) = case() else { return };
        let point = c.phone.surface_point(0.25, 0.25).must();
        c.phone.touch(TouchType::Start, Some(point), None).must();
        let aim = c.server.first("aim");
        assert_eq!(Vec::<Value>::new(), c.server.wait_for("tap", 0).must());
        c.phone.touch(TouchType::End, None, None).must();
        c.phone.tap_at(point).must();
        let taps = c.server.wait_for("tap", 2).must();
        let [tap, double] = taps.as_slice() else {
            panic!("expected two taps, got {taps:?}");
        };
        assert_eq!((&aim["x"], &aim["y"]), (&tap["x"], &tap["y"]));
        let keys: BTreeSet<&str> = aim
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(BTreeSet::from(["type", "x", "y"]), keys);
        assert_eq!(json!([1, 2]), json!([tap["clicks"], double["clicks"]]));
        clock::pause(SETTLE);
        assert_eq!(1, c.server.wait_for("aim", 1).must().len());
    }

    #[test]
    fn test_a_second_finger_does_not_aim() {
        let Some(mut c) = case() else { return };
        let first = c.phone.surface_point(0.3, 0.5).must();
        let second = c.phone.surface_point(0.7, 0.5).must();
        c.phone.fingers(TouchType::Start, &[first], None).must();
        let aim = c.server.first("aim");
        c.phone
            .fingers(TouchType::Start, &[first, second], None)
            .must();
        c.phone
            .fingers(TouchType::Move, &[first, (second.0 + 40.0, second.1)], None)
            .must();
        c.phone.fingers(TouchType::End, &[], None).must();
        clock::pause(SETTLE);
        assert_eq!(vec![aim], c.server.wait_for("aim", 1).must());
        assert_eq!(Vec::<Value>::new(), c.server.wait_for("tap", 0).must());
    }

    #[test]
    fn test_the_area_is_reported_on_connect_and_rotation_but_not_for_the_keyboard() {
        let Some(mut c) = case() else { return };
        let connected = c.server.first("area");
        let inner_width = c.phone.evaluate("innerWidth").must();
        assert_eq!(inner_width.as_f64(), connected["width"].as_f64());
        let surface_height = c.phone.surface().must().height.round_ties_even();
        assert_eq!(Some(surface_height), connected["height"].as_f64());
        let portrait = c.phone.open_keyboard_resizing_the_page().must();
        c.phone.close_keyboard(portrait).must();
        assert_eq!(1, c.server.wait_for("area", 1).must().len());
        c.phone.rotate(portrait).must();
        let rotated = c.server.wait_for("area", 2).must().swap_remove(1);
        assert_eq!(Some(f64::from(portrait.height)), rotated["width"].as_f64());
        assert!(number(&rotated, "height") < number(&connected, "height"));
    }

    #[test]
    fn test_a_paste_reaches_the_broker_as_one_paste_with_its_line_breaks() {
        let Some(mut c) = case() else { return };
        c.phone.click("#keyboard").must();
        let text = format!("first line\r\nsecond\tline\n{}", "\u{1F511}".repeat(4_096));
        assert!(!c.phone.paste(&utf16(&text), None).must());
        assert!(
            c.phone
                .key_event("keydown", "v", &[("metaKey", true)])
                .must()
        );
        assert!(!c.phone.paste(&utf16("chord"), None).must());
        let pasted: Vec<Value> = c
            .server
            .wait_for("paste", 2)
            .must()
            .iter()
            .map(|entry| entry["text"].clone())
            .collect();
        assert_eq!(vec![json!(text), json!("chord")], pasted);
        clock::pause(SETTLE);
        let typed: Vec<Value> = c
            .server
            .received()
            .into_iter()
            .filter(|entry| {
                ["paste", "text", "key", "keydown"]
                    .contains(&entry["type"].as_str().unwrap_or_default())
            })
            .collect();
        assert_eq!(
            vec![
                json!({"type": "paste", "text": text, "chord": false}),
                json!({"type": "paste", "text": "chord", "chord": true}),
            ],
            typed
        );
    }

    #[test]
    fn test_a_refused_or_lost_paste_is_told_to_the_person_and_never_sent() {
        let Some(mut c) = case() else { return };
        c.phone.click("#keyboard").must();
        assert!(!c.phone.paste(&utf16(&"x".repeat(32_769)), None).must());
        assert_eq!(
            Some("Not pasted: a paste can hold at most 32,768 characters.".to_owned()),
            c.phone.notice().must()
        );
        let mut lone = utf16("lone");
        lone.push(0xd800);
        assert!(!c.phone.paste(&lone, None).must());
        assert_eq!(
            Some("Not pasted: the copied text holds characters a page cannot take.".to_owned()),
            c.phone.notice().must()
        );
        assert!(!c.phone.paste(&utf16("page\x0cnext\x1b"), None).must());
        let pasted: Vec<Value> = c
            .server
            .wait_for("paste", 1)
            .must()
            .iter()
            .map(|entry| entry["text"].clone())
            .collect();
        assert_eq!(vec![json!("page next ")], pasted);
        c.server
            .control(&json!({"type": "paste_missed", "reason": "not_taken"}))
            .must();
        c.phone
            .until(
                "document.getElementById('notice').textContent.startsWith('The paste did not reach the page.')",
            )
            .must();
        clock::pause(SETTLE);
        assert_eq!(
            vec![json!({"type": "paste", "text": "page next ", "chord": false})],
            c.server.of_kind("paste")
        );
    }

    #[test]
    fn test_a_keyboard_the_browser_hands_back_unasked_waits_to_be_reopened() {
        let Some(mut c) = case() else { return };
        c.server.report_field(TEXT_FIELD);
        c.phone.until(FIELD_WANTED).must();
        c.phone.click("#keyboard").must();
        c.phone.hand_focus_back_unasked().must();
        c.phone
            .assert_the_keyboard_is_shown_closed_until_reopened()
            .must();
        assert_eq!("Backspace", c.server.first("key")["key"]);
    }

    #[test]
    fn test_the_field_input_follows_reports_through_the_frames_view() {
        let Some(mut c) = case() else { return };
        c.phone.assert_field_input_idle().must();
        c.server.report_field(TEXT_FIELD);
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        c.server.report_field(MOVED_FIELD);
        c.phone
            .assert_field_input_over(MOVED_FIELD, FRAME_WIDTH)
            .must();
        c.phone
            .pinch_out(c.phone.field_point(0.5, 0.5).must())
            .must();
        c.phone
            .until(
                "document.getElementById('stage').getBoundingClientRect().width > innerWidth * 1.5",
            )
            .must();
        c.phone
            .assert_field_input_over(MOVED_FIELD, FRAME_WIDTH)
            .must();
        c.server
            .report(json!({"editable": false, "password": false, "rect": null, "caret": null}))
            .must();
        c.phone.assert_field_input_idle().must();
    }

    #[test]
    fn test_a_long_press_on_the_field_leaves_paste_to_the_system_menu() {
        let Some(mut c) = case() else { return };
        c.server.report_field(TEXT_FIELD);
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        c.phone.hold_clipboard("not pasted").must();
        c.phone.record_native_events().must();
        c.phone
            .long_press(c.phone.field_point(0.5, 0.5).must(), 0.0)
            .must();
        assert_eq!(Vec::<Value>::new(), c.server.sent());
        assert_eq!(
            json!(["pointerdown", "keys", false]),
            c.phone.native_events().must()[0]
        );
        assert!(!c.phone.paste(&utf16("pasted"), None).must());
        assert_eq!(
            vec![json!({"type": "paste", "text": "pasted", "chord": false})],
            c.server.sent()
        );
    }

    #[test]
    fn test_a_tap_on_the_field_reaches_the_tab_there_and_opens_the_keyboard() {
        let Some(mut c) = case() else { return };
        c.server.report_field(TEXT_FIELD);
        c.phone
            .assert_field_input_over(TEXT_FIELD, FRAME_WIDTH)
            .must();
        let point = c.phone.field_point(0.1, 0.5).must();
        let stage = c.phone.stage().must();
        let scale = stage.width / FRAME_WIDTH;
        c.phone.record_native_events().must();
        c.phone.tap_at(point).must();
        let tap = c.server.first("tap");
        assert!(
            ((point.0 - stage.x) / scale - number(&tap, "x")).abs() <= 2.0,
            "{tap}"
        );
        assert!(
            ((point.1 - stage.y) / scale - number(&tap, "y")).abs() <= 2.0,
            "{tap}"
        );
        c.phone.until("document.activeElement.id === 'keys'").must();
        assert_eq!(
            vec![
                json!(["pointerdown", "keys", false]),
                json!(["mousedown", "keys", false])
            ],
            c.phone.native_events().must()
        );
    }

    #[test]
    fn test_typing_and_field_reports_work_through_the_frames_view() {
        let Some(mut c) = case() else { return };
        c.phone.click("#keyboard").must();
        assert!(c.phone.keyboard_focused().must());
        c.phone.android_type("hello").must();
        assert_eq!("hello", c.server.first("text")["text"]);
        c.phone.input_event("deleteContentBackward").must();
        c.phone.input_event("insertLineBreak").must();
        let keys: Vec<Value> = c
            .server
            .wait_for("key", 2)
            .must()
            .iter()
            .map(|key| key["key"].clone())
            .collect();
        assert_eq!(vec![json!("Backspace"), json!("Enter")], keys);

        c.server
            .report(json!({
                "editable": true,
                "password": true,
                "rect": {"x": 400, "y": 300, "width": 300, "height": 40},
                "caret": {"x": 410, "y": 310, "width": 0, "height": 20},
            }))
            .must();
        c.phone
            .until("document.getElementById('keys').type === 'password'")
            .must();
        c.phone
            .until(
                "document.getElementById('stage').getBoundingClientRect().width > innerWidth + 1",
            )
            .must();
        c.server
            .report(json!({"editable": false, "password": false, "rect": null, "caret": null}))
            .must();
        c.phone.until("document.activeElement.id !== 'keys'").must();
        c.phone
            .until("document.getElementById('keys').type === 'text'")
            .must();
    }

    #[test]
    fn test_a_scroll_with_the_keyboard_open_leaves_the_zoom_alone() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_a_scroll_leaves_the_zoom_alone(&mut c.server)
            .must();
    }

    #[test]
    fn test_a_tap_after_a_scroll_zooms_to_the_tapped_field() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_a_tap_after_a_scroll_zooms_to_the_field(&mut c.server)
            .must();
    }

    #[test]
    fn test_typing_follows_the_caret_at_the_zoom_the_person_chose() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_typing_follows_the_caret_at_the_chosen_zoom(&mut c.server)
            .must();
    }

    #[test]
    fn test_the_keyboard_a_tap_on_the_field_opens_zooms_to_it() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_the_keyboard_a_tap_on_the_field_opens_zooms_to_it(&mut c.server)
            .must();
    }

    #[test]
    fn test_a_resize_keeps_the_zoom_the_person_chose() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_a_resize_keeps_the_zoom_the_person_chose(&mut c.server)
            .must();
    }

    #[test]
    fn test_typing_after_a_tap_that_changed_nothing_follows_the_caret() {
        let Some(mut c) = case() else { return };
        c.phone
            .assert_typing_after_a_tap_that_changed_nothing_follows_the_caret(&mut c.server)
            .must();
    }

    #[test]
    fn test_a_report_from_before_a_tap_leaves_the_tap_its_zoom() {
        let Some(mut c) = case() else { return };
        c.phone.zoom_to_a_tapped_field(&mut c.server).must();
        c.phone.scroll_the_tab(&mut c.server, 2).must();
        let zoomed = c.phone.scale().must();
        c.phone.tap_at(c.phone.middle(0.3).must()).must();
        c.server.wait_for("tap", 2).must();
        c.server
            .report(json!({
                "editable": true,
                "password": false,
                "rect": region(STALE_FIELD),
                "caret": region(SMALL_CARET),
                "pressed": false,
            }))
            .must();
        c.phone.reported(3).must();
        assert!((zoomed - c.phone.scale().must()).abs() <= 0.01);
        c.server.place_field(OTHER_FIELD, OTHER_CARET);
        c.server.answer("tap").must();
        c.phone.reported(4).must();
        let scale = c.phone.scale().must();
        assert!(
            (FIELD_LINE_PX / OTHER_CARET[3] - scale).abs() <= 0.01,
            "{scale}"
        );
        let shown = c.phone.on_screen(OTHER_FIELD).must();
        let surface = c.phone.surface().must();
        assert!(shown.x >= surface.x, "{shown:?} {surface:?}");
        assert!(shown.y >= surface.y, "{shown:?} {surface:?}");
    }

    #[test]
    fn test_a_login_report_shows_a_login_form_whose_fill_is_one_message() {
        let Some(mut c) = case() else { return };
        c.phone.click("#keyboard").must();
        c.server
            .report(json!({
                "editable": true,
                "password": true,
                "rect": {"x": 400, "y": 300, "width": 300, "height": 40},
                "caret": {"x": 410, "y": 310, "width": 0, "height": 20},
                "login": "current-password",
                "paired": true,
            }))
            .must();
        c.phone
            .until(
                "document.getElementById('keys').getAttribute('autocomplete') === 'current-password'",
            )
            .must();
        let surface = c.phone.login_surface().must();
        assert_eq!(
            (Some("form"), true),
            (surface.form.as_deref(), surface.focused)
        );
        let shown: Vec<(&str, &str, Option<&str>, bool)> = surface
            .fields
            .iter()
            .map(|field| {
                (
                    field.name.as_str(),
                    field.kind.as_str(),
                    field.autocomplete.as_deref(),
                    field.enabled,
                )
            })
            .collect();
        assert_eq!(
            vec![
                ("username", "text", Some("username"), true),
                ("keys", "password", Some("current-password"), true),
                ("password", "password", Some("current-password"), false),
            ],
            shown
        );
        c.phone
            .fill(
                &[("username", "ada@example.com"), ("keys", "c0rrect horse é")],
                None,
            )
            .must();
        assert_eq!(
            vec![json!({
                "type": "fill",
                "username": "ada@example.com",
                "password": "c0rrect horse é",
            })],
            c.server.wait_for("fill", 1).must()
        );
        c.phone.android_type("hello").must();
        assert_eq!("hello", c.server.first("text")["text"]);
        clock::pause(SETTLE);
        let kinds: Vec<String> = c
            .server
            .received()
            .iter()
            .filter_map(|entry| entry["type"].as_str())
            .filter(|kind| ["fill", "paste", "text", "key", "keydown"].contains(kind))
            .map(str::to_owned)
            .collect();
        assert_eq!(vec!["fill", "text"], kinds);
        let values: Vec<String> = c
            .phone
            .login_surface()
            .must()
            .fields
            .into_iter()
            .map(|field| field.value)
            .collect();
        assert_eq!(vec!["", "", ""], values);
    }
}
