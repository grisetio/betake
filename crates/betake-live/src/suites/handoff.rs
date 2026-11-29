use std::time::Duration;

use serde_json::{Value, json};

use super::handoff_helpers::{
    EVENT_TIMEOUT, REASON, VIEWER_GONE, assert_event, begin_handoff, events_since,
    first_with_prefix, io_failure, opened, take_back, take_back_from, take_back_watching, viewer,
    waited,
};
use super::slice2_helpers::{items, text, write_fixture};
use crate::clock;
use crate::handoff_viewer::{Origin, ScriptedViewer, authority_of, http_request};
use crate::harness::{looked_refs, snapshot_ref};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff",
    "LiveHandoffTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back",
            the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back,
        ),
        LiveCaseSpec::new(
            "test_after_a_handoff_fresh_refs_act_old_ones_are_stale_and_read_is_next",
            after_a_handoff_fresh_refs_act_old_ones_are_stale_and_read_is_next,
        ),
        LiveCaseSpec::new(
            "test_text_entered_while_command_is_held_is_typed_into_the_open_tab",
            text_entered_while_command_is_held_is_typed_into_the_open_tab,
        ),
        LiveCaseSpec::new(
            "test_a_paste_from_the_viewer_lands_in_the_field_as_one_input",
            a_paste_from_the_viewer_lands_in_the_field_as_one_input,
        ),
        LiveCaseSpec::new(
            "test_the_timeout_returns_the_tab_and_ends_the_token",
            the_timeout_returns_the_tab_and_ends_the_token,
        ),
    ],
);

pub const PASTE_END_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff",
    "HandoffPasteEndTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: "crates/betake-firefox-adapter/src/handoff/tests.rs",
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_paste_a_handoff_ends_during_lands_once_after_the_end_in_its_own_tab",
        a_paste_a_handoff_ends_during_lands_once_after_the_end_in_its_own_tab,
    )],
);

pub const DOUBLE_CLICK_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff",
    "HandoffDoubleClickTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: "the 0005 behaviour test on Mozilla's build",
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_persons_double_click_reaches_the_page_as_one",
        a_persons_double_click_reaches_the_page_as_one,
    )],
);

pub const HISTORY_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_handoff",
    "HandoffHistoryTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_back_and_forward_from_the_viewer_walk_the_tabs_own_history",
            back_and_forward_from_the_viewer_walk_the_tabs_own_history,
        ),
        LiveCaseSpec::new(
            "test_rapid_steps_from_the_viewer_land_where_the_person_stepped",
            rapid_steps_from_the_viewer_land_where_the_person_stepped,
        ),
        LiveCaseSpec::new(
            "test_a_step_while_the_last_one_still_loads_interrupts_it",
            a_step_while_the_last_one_still_loads_interrupts_it,
        ),
    ],
);

const SIGN_IN: &str = concat!(
    "<html><head><title>Sign in</title><style>",
    "body{margin:0;font-family:sans-serif}",
    "#code{position:absolute;left:40px;top:40px;width:200px;height:30px}",
    "#pad{position:absolute;left:300px;top:200px;width:200px;height:120px;",
    "background:#9ad}",
    "#spinner{position:absolute;left:40px;top:120px;width:40px;height:40px;",
    "background:#d9a;animation:spin 0.5s linear infinite}",
    "@keyframes spin{to{transform:rotate(360deg)}}",
    "#go{position:absolute;left:40px;top:400px}",
    "</style></head><body>",
    "<input id=\"code\" aria-label=\"Code\"><div id=\"pad\"></div><div id=\"spinner\"></div>",
    "<button id=\"go\" type=\"button\">Continue</button>",
    "<script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "report('size:'+innerWidth+'x'+innerHeight);",
    "addEventListener('resize',()=>report('resize'));",
    "document.getElementById('pad').addEventListener('click',(event)=>",
    "report('click:'+event.isTrusted+':'+event.clientX+','+event.clientY));",
    "const code=document.getElementById('code');",
    "code.addEventListener('input',(event)=>",
    "report('input:'+event.isTrusted+':'+code.value));",
    "code.addEventListener('keydown',(event)=>{",
    "if(event.key==='Enter')report('enter:'+event.isTrusted);});",
    "</script></body></html>"
);

const DOUBLE_CLICK: &str = concat!(
    "<html><head><title>Rename</title><style>",
    "body{margin:0}",
    "#name{position:absolute;left:100px;top:100px;width:200px;height:60px;",
    "background:#9ad}",
    "</style></head><body><div id='name'></div><script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "report('size:'+innerWidth+'x'+innerHeight);",
    "const name=document.getElementById('name');",
    "name.addEventListener('click',(event)=>report('click:'+event.detail));",
    "name.addEventListener('dblclick',(event)=>",
    "report('dblclick:'+event.isTrusted+':'+event.detail));",
    "</script></body></html>"
);

const SPIN_MS: u64 = 1500;
const MID_PASTE: Duration = Duration::from_millis(500);
const PASTE_END_TIMEOUT_MS: u64 = 8000;

fn paste_end() -> String {
    format!(
        concat!(
            "<html><head><title>Code</title><style>",
            "body{{margin:0}}#code{{position:absolute;left:40px;top:40px;width:200px;height:30px}}",
            "</style></head><body><input id='code' aria-label='Code'><script>",
            "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
            "const code=document.getElementById('code');",
            "code.addEventListener('focus',()=>report('focus'));",
            "code.addEventListener('keydown',(event)=>{{if(event.key==='v'){{",
            "const until=performance.now()+{spin};while(performance.now()<until){{}}}}}});",
            "code.addEventListener('paste',(event)=>{{",
            "report('pasted-at:'+Date.now());",
            "report('paste:'+event.clipboardData.getData('text/plain'));}});",
            "report('paste-ready');",
            "</script></body></html>"
        ),
        spin = SPIN_MS
    )
}

const CLIPBOARD_PROBE: &str = concat!(
    "<html><head><title>Probe</title><style>",
    "body{margin:0}#clip{position:absolute;left:40px;top:40px;width:200px;height:30px}",
    "</style></head><body><input id='clip' aria-label='Clip'><script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value));",
    "document.getElementById('clip').addEventListener('paste',(event)=>",
    "report('clip:'+event.clipboardData.getData('text/plain')));",
    "report('probe-ready');",
    "</script></body></html>"
);

const HISTORY_SCRIPT: &str = concat!(
    "<script>",
    "const report=(value)=>fetch('/input-event?value='+encodeURIComponent(value),",
    "{keepalive:true});",
    "addEventListener('pageshow',(event)=>{",
    "const entry=performance.getEntriesByType('navigation')[0];",
    "const kind=event.persisted||entry.type==='back_forward'?'history':entry.type;",
    "report('shown:'+document.title+':'+kind);",
    "report('length:'+document.title+':'+history.length);});",
    "addEventListener('pagehide',()=>report('hidden:'+document.title));",
    "</script>"
);
const QUIET: Duration = Duration::from_secs(1);
const SLOW_SCRIPT: &str = concat!(
    "<script>",
    "const loads=Number(sessionStorage.getItem('loads')||0)+1;",
    "sessionStorage.setItem('loads',loads);",
    "addEventListener('unload',()=>{});",
    "fetch('/input-event?value=loading:S:'+loads,{keepalive:true});",
    "document.write('<script src=\"/release?name=slow-'+loads+'\"><'+'/script>');",
    "</script>"
);
const TOKEN_LENGTH: usize = 43;

fn history_page(title: &str, link: &str) -> String {
    format!(
        concat!(
            "<html><head><title>{title}</title><style>body{{margin:0}}",
            "a{{position:absolute;left:0;top:0;width:400px;height:200px;display:block;",
            "background:#9ad}}</style></head><body>",
            "{link}{script}</body></html>"
        ),
        title = title,
        link = link,
        script = HISTORY_SCRIPT
    )
}

fn next_link(target: &str) -> String {
    format!("<a href=\"{target}\">Next</a>")
}

fn send(viewer: &mut ScriptedViewer, message: &Value) -> CaseOutcome {
    viewer.send(message).map_err(io_failure)
}

fn click(viewer: &mut ScriptedViewer, x: i64, y: i64) -> CaseOutcome {
    send(viewer, &json!({"type": "move", "x": x, "y": y}))?;
    for kind in ["down", "up"] {
        send(
            viewer,
            &json!({"type": kind, "x": x, "y": y, "button": "left", "clicks": 1}),
        )?;
    }
    Ok(())
}

fn keys(viewer: &mut ScriptedViewer, key: &str) -> CaseOutcome {
    for kind in ["keydown", "keyup"] {
        send(viewer, &json!({"type": kind, "key": key}))?;
    }
    Ok(())
}

fn opened_sign_in(ctx: &mut CaseContext<'_>) -> CaseOutcome<(String, String)> {
    opened(ctx, "sign-in.html", SIGN_IN, "size:")
}

fn viewport(ctx: &CaseContext<'_>) -> CaseOutcome<String> {
    Ok(format!("size:{}", first_with_prefix(ctx, "size:")?))
}

fn is_loopback_link(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let Some((port, path)) = rest.split_once('/') else {
        return false;
    };
    let Some(token) = path
        .strip_prefix("h/")
        .and_then(|path| path.strip_suffix('/'))
    else {
        return false;
    };
    !port.is_empty()
        && port.chars().all(|digit| digit.is_ascii_digit())
        && token.chars().count() == TOKEN_LENGTH
        && token
            .chars()
            .all(|each| each.is_ascii_alphanumeric() || each == '_' || each == '-')
}

fn token_of(url: &str) -> String {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn the_user_drives_the_tab_through_a_checked_viewer_and_hands_it_back(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, tab_id) = opened_sign_in(ctx)?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;
        let stale = snapshot_ref(&text(&snapshot["content"]), "Continue")?;
        let url = begin_handoff(ctx, &session, Value::Null)?;
        let token = token_of(&url);
        let authority = authority_of(&url);
        let port = authority.rsplit(':').next().unwrap_or_default();

        ctx.assert_true(is_loopback_link(&url), &url)?;
        ctx.assert_eq(200, http_request(&url, None).map_err(io_failure)?.status)?;
        let forged = url.replace(&token, &"A".repeat(TOKEN_LENGTH));
        ctx.assert_eq(404, http_request(&forged, None).map_err(io_failure)?.status)?;
        for host in [
            format!("attacker.example:{port}"),
            format!("localhost:{port}"),
        ] {
            ctx.assert_eq_msg(
                421,
                http_request(&url, Some(&host)).map_err(io_failure)?.status,
                &host,
            )?;
            let connected =
                ScriptedViewer::connect(&url, Origin::Same, Some(&host)).map_err(io_failure)?;
            ctx.assert_eq_msg(Some(421), connected.refused(), &host)?;
        }
        for origin in [
            "http://attacker.example".to_owned(),
            format!("http://localhost:{port}"),
        ] {
            let connected =
                ScriptedViewer::connect(&url, Origin::Given(&origin), None).map_err(io_failure)?;
            ctx.assert_eq_msg(Some(403), connected.refused(), &origin)?;
        }
        let connected = ScriptedViewer::connect(&url, Origin::Absent, None).map_err(io_failure)?;
        ctx.assert_eq(Some(403), connected.refused())?;

        let refused = ctx.session_error(&session, &["read", "--tab", &tab_id])?;
        ctx.assert_eq("tab_handed_over", &refused["code"])?;
        let other = ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
        ctx.assert_true(other["tab_id"] != tab_id.as_str(), &other.to_string())?;
        ctx.assert_contains(
            "index",
            &text(&ctx.session_result(&session, &["read"])?["content"]),
        )?;
        let elsewhere = ctx.session_name("other");
        ctx.session_result(&elsewhere, &["open", &ctx.pages.index_url()])?;
        ctx.assert_contains(
            "index",
            &text(&ctx.session_result(&elsewhere, &["read"])?["content"]),
        )?;

        let mut earlier = viewer(&url)?;
        let mut current = viewer(&url)?;
        earlier
            .receive_message("replaced", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        let handoff = current
            .receive_message("handoff", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        ctx.assert_eq(REASON, &handoff["reason"])?;
        ctx.assert_eq("127.0.0.1", &handoff["site"])?;
        let frame = current.receive_frame().map_err(io_failure)?;
        ctx.assert_eq(
            format!("size:{}x{}", frame.width, frame.height),
            viewport(ctx)?,
        )?;
        ctx.assert_eq(
            vec![0xff_u8, 0xd8],
            frame.jpeg.get(..2).unwrap_or_default().to_vec(),
        )?;

        click(&mut current, 400, 260)?;
        assert_event(ctx, "click:true:400,260")?;
        click(&mut current, 140, 55)?;
        send(&mut current, &json!({"type": "text", "text": "otp 4821"}))?;
        assert_event(ctx, "input:true:otp 4821")?;
        keys(&mut current, "Enter")?;
        assert_event(ctx, "enter:true")?;

        current.close();
        clock::pause(VIEWER_GONE);
        let mut current = viewer(&url)?;
        current.receive_frame().map_err(io_failure)?;
        send(&mut current, &json!({"type": "done"}))?;
        send(&mut current, &json!({"type": "cancel"}))?;
        let refused = ctx.session_error(&session, &["read", "--tab", &tab_id])?;
        ctx.assert_eq("tab_handed_over", &refused["code"])?;

        let (taken_back, ended) = take_back_watching(ctx, &session, &mut current, Some(&tab_id))?;
        ctx.assert_eq(json!({"type": "ended", "outcome": "taken_back"}), ended)?;
        ctx.assert_eq(
            json!({
                "tab_id": tab_id,
                "outcome": "taken_back",
                "url": ctx.pages.url("sign-in.html"),
                "title": "Sign in",
                "recovery": [format!("betake read --tab {tab_id}")],
            }),
            taken_back,
        )?;
        ctx.assert_true(http_request(&url, None).is_err(), "the view still answers")?;
        ctx.assert_false(
            ctx.pages
                .input_events()
                .iter()
                .any(|event| event == "resize"),
            "the page was resized",
        )?;

        let stale_click =
            ctx.session_error(&session, &["click", &format!("@{stale}"), "--tab", &tab_id])?;
        ctx.assert_eq("stale_ref", &stale_click["code"])?;
        let fresh = ctx.session_result(&session, &["snapshot", "-i", "--tab", &tab_id])?;
        ctx.assert_true(
            snapshot_ref(&text(&fresh["content"]), "Continue")? != stale,
            "the ref did not change",
        )?;
        ctx.session_result(&session, &["tab", "select", &tab_id])?;
        Ok(())
    })
}

fn hand_back(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let mut current = viewer(&begin_handoff(ctx, session, Value::Null)?)?;
    current
        .receive_message("handoff", EVENT_TIMEOUT)
        .map_err(io_failure)?;
    Ok(take_back_watching(ctx, session, &mut current, None)?.0)
}

fn ref_in_line(line: &str) -> Option<String> {
    line.match_indices('[').find_map(|(at, _)| {
        let rest = line.get(at + 1..)?;
        let rest = rest.strip_prefix('@').unwrap_or(rest);
        let rest = rest.strip_prefix("ref=").unwrap_or(rest);
        let digits = rest.strip_prefix('e')?;
        let (number, _) = digits.split_once(']')?;
        (!number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit()))
            .then(|| format!("e{number}"))
    })
}

fn read_ref(ctx: &CaseContext<'_>, session: &str, needle: &str) -> CaseOutcome<String> {
    let content = text(&ctx.session_result(session, &["read"])?["content"]);
    match content
        .lines()
        .filter(|line| line.contains(needle))
        .find_map(ref_in_line)
    {
        Some(found) => Ok(format!("@{found}")),
        None => ctx.fail(format!("no ref for {needle:?} in {content:?}")),
    }
}

fn observed_action(
    ctx: &CaseContext<'_>,
    session: &str,
    observation: &str,
) -> CaseOutcome<Vec<String>> {
    match observation {
        "read" => Ok(vec!["click".into(), read_ref(ctx, session, "Continue")?]),
        "find" => {
            let found = ctx.session_result(session, &["find", "label", "Code"])?;
            let first = items(&found["matches"])
                .first()
                .cloned()
                .unwrap_or_default();
            Ok(vec!["fill".into(), text(&first["ref"]), "4821".into()])
        }
        _ => {
            let looked = looked_refs(&ctx.session_result(session, &["look"])?)?;
            match looked
                .into_iter()
                .find(|each| each.name.as_deref() == Some("Continue"))
            {
                Some(found) => Ok(vec!["click".into(), found.r#ref]),
                None => ctx.fail("look showed no Continue"),
            }
        }
    }
}

fn after_a_handoff_fresh_refs_act_old_ones_are_stale_and_read_is_next(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened_sign_in(ctx)?;
        let mut held = read_ref(ctx, &session, "Continue")?;
        for observation in ["read", "find", "look"] {
            let handed = hand_back(ctx, &session)?;
            ctx.assert_eq_msg(json!(["betake read"]), &handed["recovery"], observation)?;
            let stale = ctx.session_error(&session, &["click", &held])?;
            ctx.assert_eq_msg("stale_ref", &stale["code"], observation)?;
            let refused = ctx.cli(Some(&session), &["press", "Tab"])?;
            ctx.assert_eq_msg(Some(1), refused.status, &refused.stderr)?;
            let (first, rest) = refused.stderr.split_once('\n').unwrap_or_default();
            ctx.assert_true(
                first.starts_with("browser_state_changed: ")
                    && rest.starts_with("Try:\n  betake read\n"),
                &refused.stderr,
            )?;
            let action = observed_action(ctx, &session, observation)?;
            let arguments: Vec<&str> = action.iter().map(String::as_str).collect();
            ctx.session_result(&session, &arguments)?;
            held = action.get(1).cloned().unwrap_or_default();
        }
        Ok(())
    })
}

fn text_entered_while_command_is_held_is_typed_into_the_open_tab(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, tab_id) = opened_sign_in(ctx)?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;

        click(&mut current, 140, 55)?;
        for modifier in ["Meta", "Control"] {
            send(&mut current, &json!({"type": "keydown", "key": modifier}))?;
            let typed = format!("wq{}", modifier.get(..1).unwrap_or_default());
            send(&mut current, &json!({"type": "text", "text": typed}))?;
            send(&mut current, &json!({"type": "keyup", "key": modifier}))?;
        }
        assert_event(ctx, "input:true:wqMwqC")?;
        send(&mut current, &json!({"type": "keydown", "key": "Meta"}))?;
        keys(&mut current, "w")?;
        send(&mut current, &json!({"type": "keyup", "key": "Meta"}))?;
        send(&mut current, &json!({"type": "text", "text": "!"}))?;
        assert_event(ctx, "input:true:wqMwqC!")?;
        let (taken_back, ended) = take_back_watching(ctx, &session, &mut current, None)?;
        ctx.assert_eq(json!({"type": "ended", "outcome": "taken_back"}), ended)?;
        ctx.assert_eq(
            json!([tab_id, "taken_back"]),
            json!([taken_back["tab_id"], taken_back["outcome"]]),
        )
    })
}

fn a_paste_from_the_viewer_lands_in_the_field_as_one_input(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened_sign_in(ctx)?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;
        let start = ctx.pages.input_events().len();

        click(&mut current, 140, 55)?;
        send(&mut current, &json!({"type": "paste", "text": "otp 4821"}))?;
        keys(&mut current, "Enter")?;
        assert_event(ctx, "enter:true")?;
        let entered: Vec<String> = events_since(ctx, start)
            .into_iter()
            .filter(|event| event.starts_with("input:") || event.starts_with("enter:"))
            .collect();
        ctx.assert_eq(vec!["input:true:otp 4821", "enter:true"], entered)?;
        take_back_from(ctx, &session, &mut current)
    })
}

fn the_timeout_returns_the_tab_and_ends_the_token(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, tab_id) = opened_sign_in(ctx)?;
        let url = begin_handoff(ctx, &session, json!({"timeout_ms": 3_000}))?;
        let mut current = viewer(&url)?;
        current.receive_frame().map_err(io_failure)?;
        let ended = current
            .receive_message("ended", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        ctx.assert_eq(json!({"type": "ended", "outcome": "timed_out"}), ended)?;
        let timed_out = take_back(ctx, &session, None)?;
        ctx.assert_eq(
            json!(["timed_out", tab_id]),
            json!([timed_out["outcome"], timed_out["tab_id"]]),
        )?;
        ctx.assert_true(http_request(&url, None).is_err(), "the view still answers")?;
        ctx.assert_eq(
            "Sign in",
            &ctx.session_result(&session, &["get", "title"])?["title"],
        )
    })
}

fn prefixed(ctx: &CaseContext<'_>, prefix: &str) -> Vec<String> {
    ctx.pages
        .input_events()
        .into_iter()
        .filter(|event| event.starts_with(prefix))
        .collect()
}

fn a_paste_a_handoff_ends_during_lands_once_after_the_end_in_its_own_tab(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "probe.html", CLIPBOARD_PROBE, "probe-ready")?;
        let paste_url = write_fixture(ctx, "paste-end.html", &paste_end())?;
        ctx.session_result(&session, &["tab", "new", &paste_url])?;
        assert_event(ctx, "paste-ready")?;
        let url = begin_handoff(ctx, &session, json!({"timeout_ms": PASTE_END_TIMEOUT_MS}))?;
        let began = clock::now();
        let ends_at_ms = clock::unix_ms() + PASTE_END_TIMEOUT_MS as f64;
        let mut current = viewer(&url)?;
        current.receive_frame().map_err(io_failure)?;
        click(&mut current, 140, 55)?;
        assert_event(ctx, "focus")?;
        send(&mut current, &json!({"type": "keydown", "key": "Meta"}))?;
        let send_at = began + Duration::from_millis(PASTE_END_TIMEOUT_MS) - MID_PASTE;
        ctx.assert_true(clock::now() < send_at, "the viewer took too long to focus")?;
        clock::pause(send_at.saturating_duration_since(clock::now()));
        send(
            &mut current,
            &json!({"type": "paste", "text": "otp 4821", "chord": true}),
        )?;
        current
            .receive_message("ended", EVENT_TIMEOUT)
            .map_err(io_failure)?;
        ctx.assert_eq("timed_out", &take_back(ctx, &session, None)?["outcome"])?;
        assert_event(ctx, "paste:otp 4821")?;
        let pasted: Vec<f64> = prefixed(ctx, "pasted-at:")
            .iter()
            .filter_map(|event| event.strip_prefix("pasted-at:")?.parse().ok())
            .collect();
        let [pasted_at] = pasted.as_slice() else {
            return ctx.fail(format!("expected one paste, saw {pasted:?}"));
        };
        ctx.assert_true(
            ends_at_ms < *pasted_at,
            &format!("the paste landed at {pasted_at}, before the handoff ended at {ends_at_ms}"),
        )?;
        ctx.assert_eq(Vec::<String>::new(), prefixed(ctx, "clip:"))?;
        ctx.assert_eq(vec!["paste:otp 4821"], prefixed(ctx, "paste:"))
    })
}

fn a_persons_double_click_reaches_the_page_as_one(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "rename.html", DOUBLE_CLICK, "size:")?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;
        send(&mut current, &json!({"type": "move", "x": 200, "y": 130}))?;
        for clicks in [1, 2] {
            for kind in ["down", "up"] {
                send(
                    &mut current,
                    &json!({"type": kind, "x": 200, "y": 130, "button": "left", "clicks": clicks}),
                )?;
            }
        }
        let expected = ["click:1", "click:2", "dblclick:true:2"];
        for event in expected {
            assert_event(ctx, event)?;
        }
        let mut clicked: Vec<String> = ctx
            .pages
            .input_events()
            .into_iter()
            .filter(|event| event.starts_with("click:") || event.starts_with("dblclick:"))
            .collect();
        clicked.sort();
        ctx.assert_eq(expected.to_vec(), clicked)?;
        take_back_from(ctx, &session, &mut current)
    })
}

fn count(ctx: &CaseContext<'_>, event: &str) -> usize {
    ctx.pages
        .input_events()
        .iter()
        .filter(|seen| *seen == event)
        .count()
}

fn step(
    ctx: &CaseContext<'_>,
    current: &mut ScriptedViewer,
    direction: &str,
    event: &str,
) -> CaseOutcome {
    let seen = count(ctx, event);
    send(current, &json!({"type": "history", "direction": direction}))?;
    waited(ctx, &format!("{event:?} after {direction}"), || {
        count(ctx, event) > seen
    })
}

fn step_into_nothing(
    ctx: &CaseContext<'_>,
    current: &mut ScriptedViewer,
    direction: &str,
) -> CaseOutcome {
    let seen = ctx.pages.input_events().len();
    send(current, &json!({"type": "history", "direction": direction}))?;
    clock::pause(QUIET);
    ctx.assert_eq_msg(Vec::<String>::new(), events_since(ctx, seen), direction)
}

fn tap_link(ctx: &CaseContext<'_>, current: &mut ScriptedViewer, title: &str) -> CaseOutcome {
    send(current, &json!({"type": "tap", "x": 100, "y": 100}))?;
    assert_event(ctx, &format!("shown:{title}:navigate"))
}

fn back_and_forward_from_the_viewer_walk_the_tabs_own_history(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    write_fixture(ctx, "history-b.html", &history_page("B", ""))?;
    let page_a = history_page("A", &next_link("history-b.html"));
    ctx.with_broker(true, |ctx| {
        let (session, tab_id) = opened(ctx, "history-a.html", &page_a, "length:A:")?;
        let length: usize = first_with_prefix(ctx, "length:A:")?
            .parse()
            .unwrap_or_default();
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;
        tap_link(ctx, &mut current, "B")?;

        step(ctx, &mut current, "back", "shown:A:history")?;
        step(ctx, &mut current, "forward", "shown:B:history")?;
        step_into_nothing(ctx, &mut current, "forward")?;
        step(ctx, &mut current, "back", "shown:A:history")?;
        for _ in 1..length {
            step(ctx, &mut current, "back", "hidden:A")?;
        }
        step_into_nothing(ctx, &mut current, "back")?;
        for _ in 1..length {
            step(ctx, &mut current, "forward", "shown:A:history")?;
        }
        ctx.assert_eq(1, count(ctx, "shown:A:navigate"))?;
        ctx.assert_eq(1, count(ctx, "shown:B:navigate"))?;

        let (result, _) = take_back_watching(ctx, &session, &mut current, None)?;
        ctx.assert_eq(
            json!(["taken_back", tab_id, ctx.pages.url("history-a.html"), "A"]),
            json!([
                result["outcome"],
                result["tab_id"],
                result["url"],
                result["title"]
            ]),
        )
    })
}

fn shown_last(ctx: &CaseContext<'_>, start: usize) -> Option<String> {
    events_since(ctx, start)
        .into_iter()
        .rev()
        .find(|event| event.starts_with("shown:"))
}

fn burst(
    ctx: &CaseContext<'_>,
    current: &mut ScriptedViewer,
    directions: &str,
    title: &str,
) -> CaseOutcome {
    let start = ctx.pages.input_events().len();
    for direction in directions.split_whitespace() {
        send(current, &json!({"type": "history", "direction": direction}))?;
    }
    let wanted = format!("shown:{title}:history");
    waited(ctx, &format!("{wanted:?} after {directions}"), || {
        shown_last(ctx, start).as_deref() == Some(wanted.as_str())
    })?;
    clock::pause(QUIET);
    ctx.assert_eq(Some(wanted.clone()), shown_last(ctx, start))?;
    let landed = events_since(ctx, start);
    let last = landed
        .iter()
        .rposition(|event| *event == wanted)
        .map_or(0, |at| at + 1);
    let hidden = format!("hidden:{title}");
    ctx.assert_false(
        landed.get(last..).unwrap_or_default().contains(&hidden),
        &format!("{landed:?}"),
    )
}

fn rapid_steps_from_the_viewer_land_where_the_person_stepped(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    write_fixture(
        ctx,
        "rapid-b.html",
        &history_page("B", &next_link("rapid-c.html")),
    )?;
    write_fixture(ctx, "rapid-c.html", &history_page("C", ""))?;
    let page_a = history_page("A", &next_link("rapid-b.html"));
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "rapid-a.html", &page_a, "length:A:")?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;
        for title in ["B", "C"] {
            tap_link(ctx, &mut current, title)?;
        }

        burst(ctx, &mut current, "back back", "A")?;
        burst(ctx, &mut current, "forward forward back", "B")?;
        burst(ctx, &mut current, "forward", "C")?;

        let (result, _) = take_back_watching(ctx, &session, &mut current, None)?;
        ctx.assert_eq("C", &result["title"])
    })
}

fn a_step_while_the_last_one_still_loads_interrupts_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    write_fixture(
        ctx,
        "slow-a.html",
        &history_page("A", &next_link("slow-s.html")),
    )?;
    write_fixture(
        ctx,
        "slow-s.html",
        &history_page("S", &format!("{}{SLOW_SCRIPT}", next_link("slow-c.html"))),
    )?;
    write_fixture(ctx, "slow-c.html", &history_page("C", ""))?;
    let page_z = history_page("Z", &next_link("slow-a.html"));
    ctx.pages.release("slow-1");
    ctx.with_broker(true, |ctx| {
        let (session, _) = opened(ctx, "slow-z.html", &page_z, "length:Z:")?;
        let mut current = viewer(&begin_handoff(ctx, &session, Value::Null)?)?;
        current.receive_frame().map_err(io_failure)?;
        for title in ["A", "S", "C"] {
            tap_link(ctx, &mut current, title)?;
        }

        let start = ctx.pages.input_events().len();
        send(
            &mut current,
            &json!({"type": "history", "direction": "back"}),
        )?;
        assert_event(ctx, "loading:S:2")?;
        send(
            &mut current,
            &json!({"type": "history", "direction": "back"}),
        )?;
        assert_event(ctx, "shown:A:history")?;
        ctx.pages.release("slow-2");
        clock::pause(QUIET);
        ctx.assert_eq(Some("shown:A:history".to_owned()), shown_last(ctx, start))?;
        ctx.assert_false(
            events_since(ctx, start)
                .iter()
                .any(|event| event == "hidden:A"),
            &format!("{:?}", events_since(ctx, start)),
        )?;

        let (result, _) = take_back_watching(ctx, &session, &mut current, None)?;
        ctx.assert_eq("A", &result["title"])
    })
}

#[cfg(test)]
mod tests {
    use super::{is_loopback_link, ref_in_line, token_of};

    #[test]
    fn a_loopback_link_carries_a_port_and_a_whole_token() {
        let token = "A".repeat(43);
        let url = format!("http://127.0.0.1:4100/h/{token}/");
        assert!(is_loopback_link(&url));
        assert_eq!(token, token_of(&url));
        assert!(!is_loopback_link("http://127.0.0.1:4100/h/short/"));
        assert!(!is_loopback_link(&format!(
            "http://localhost:4100/h/{token}/"
        )));
    }

    #[test]
    fn a_read_line_names_its_ref_in_any_of_its_forms() {
        assert_eq!(
            Some("e4".to_owned()),
            ref_in_line("button \"Continue\" [@e4]")
        );
        assert_eq!(Some("e12".to_owned()), ref_in_line("- button [ref=e12]"));
        assert_eq!(None, ref_in_line("[note] Continue"));
    }
}
