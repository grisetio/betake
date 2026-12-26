use std::rc::Rc;

use betake_adapter_protocol::SecretText;
use betake_adapter_protocol::types::{CaptureSecretResult, CaptureSecretStatus, CaptureSource};
use betake_core::actions::{Imaging, Input, NamedAct, NamedElement, NamedInput};
use betake_core::credentials::{CaptureReveal, CaptureSecret, CaptureStatus};
use betake_core::{Command, TabId};
use betake_protocol::{Integer, JsonString, Object, Value as Wire};
use serde_json::{Value, json};

use super::{Reply, invalid_value, refused_check, refused_read};
use crate::action_changes::clip_text;
use crate::broker::Broker;
use crate::credentials::Secrets;
use crate::credentials::tests::{
    asked_arguments, asked_operations, fill_as, fill_page, frame_text, needs_approval, serve_vault,
    settings, snapshot, socket_of,
};
use crate::credentials::vault::CaptureLimits;
use crate::requests::Recorded;
use crate::workspace::tests::{
    Scripted, ask, ask_as, failed, scenario_vaulted, session, settle, succeeded, text,
};

const ORIGIN: &str = "https://dash.cloudflare.com";
const TOKENS_PAGE: &str = "https://dash.cloudflare.com/profile/api-tokens";
const TOKEN: &str = "Zq3vN8xWb2LmT7kPa9RcY4dHs6Ju1EoF5gIhKtV0";
const CLI: &str = "cli-session";

fn curl() -> String {
    format!(
        "curl \"https://api.cloudflare.com/client/v4/user/tokens/verify\" \\\n     -H \"Authorization: Bearer {TOKEN}\""
    )
}

const CAPTURE_ABLE: [&str; 7] = [
    "core",
    "observe",
    "input",
    "view",
    "credentials",
    "cookies",
    "dialogs",
];

fn tab_one() -> TabId {
    TabId::parse("tab-1").expect("tab")
}

fn script_with(name: &str, tab: Value, replies: Vec<Value>) -> Scripted {
    let mut all = vec![json!({"operation": "start", "result": null}), tab];
    all.extend(replies);
    all.extend([
        json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
        json!({"operation": "hold_dialogs", "result": null, "repeat": true}),
        json!({"operation": "release_dialogs", "result": null, "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "same_elements", "result": [], "repeat": true}),
        json!({"operation": "await_download", "result": {"started": false, "loading": null}, "repeat": true}),
        json!({"operation": "take_downloads", "result": [], "repeat": true}),
        json!({"operation": "check_health", "result": null, "repeat": true}),
        json!({"operation": "stop", "result": null}),
    ]);
    Scripted::able(name, &CAPTURE_ABLE, &Value::Array(all))
}

fn cloudflare(name: &str, replies: Vec<Value>) -> Scripted {
    let tab = json!({"operation": "create_tab",
                     "result": {"tab_id": "tab-1", "url": TOKENS_PAGE, "title": "API Tokens"}});
    script_with(name, tab, replies)
}

fn tokens_page() -> Value {
    json!({"operation": "capture", "result": {"url": TOKENS_PAGE, "document": {"entries": [
        {"kind": "node", "depth": 0, "role": "button", "name": "Create Token", "states": [],
         "target": "create", "interactive": true}]}}})
}

fn revealed_page() -> Value {
    json!({"operation": "capture", "repeat": true, "result": {"url": TOKENS_PAGE, "document": {"entries": [
        {"kind": "node", "depth": 0, "role": "heading", "name": "Your API token", "states": [],
         "target": "head", "interactive": false},
        {"kind": "node", "depth": 0, "role": "code", "name": TOKEN, "states": [],
         "target": "tok", "interactive": false},
        {"kind": "node", "depth": 0, "role": "code", "name": curl().replace('\n', " "),
         "states": [], "target": "curl", "interactive": false},
        {"kind": "node", "depth": 0, "role": "button", "name": "Copy", "states": [],
         "target": "copy1", "interactive": true}]}}})
}

fn revealed_text() -> Value {
    json!({"operation": "read_rendered_text", "result": {"parts": [
        {"kind": "text", "text": format!("Your API token\n{TOKEN}\nTest this token\n{}", curl())}]}})
}

fn cloudflare_context() -> Value {
    json!({"operation": "field_context", "repeat": true, "result": {
        "top_origin": TOKENS_PAGE, "frame_origin": TOKENS_PAGE, "sandboxed": false,
        "form_action_origin": null, "form_method": null, "input_type": "",
        "autocomplete": "", "visible": true, "unoccluded": true}})
}

fn candidate(target: &str, kind: &str, byte_len: Option<usize>, label: Option<&str>) -> Value {
    json!({"target": target, "kind": kind, "byte_len": byte_len, "multiline": false,
           "masked": false, "command_like": false, "label": label})
}

fn candidates_with(token_label: &str) -> Value {
    let mut curl_candidate = candidate("curl", "pre", Some(curl().len()), None);
    curl_candidate["multiline"] = json!(true);
    curl_candidate["command_like"] = json!(true);
    json!({"operation": "capture_candidates", "repeat": true, "result": {
    "origin": TOKENS_PAGE,
    "candidates": [
        candidate("tok", "code", Some(TOKEN.len()), Some(token_label)),
        curl_candidate,
        candidate("copy1", "button", None, Some("Copy")),
        candidate("copy2", "button", None, Some("Copy")),
    ]}})
}

fn candidates() -> Value {
    candidates_with("API token")
}

fn read_secret(value: &str, source: &str) -> Value {
    json!({"operation": "capture_secret",
           "result": {"status": "captured", "source": source, "value": value}})
}

fn check(max_bytes: usize, available_slots: usize) -> Value {
    json!({"op": "capture.check", "reply": {"ok": true, "max_bytes": max_bytes, "min_bytes": 8,
            "ttl_secs": 600, "available_slots": available_slots}})
}

fn ready() -> Value {
    check(4096, 3)
}

fn refused_with(op: &str, code: &str) -> Value {
    json!({"op": op, "reply": {"ok": false, "code": code, "message": "refused"}})
}

fn stored(byte_len: usize) -> Value {
    json!({"op": "capture.submit", "reply": {"ok": true, "capture_id": "cap_7f3a",
            "origin": ORIGIN, "byte_len": byte_len, "expires_at": 1_797_165_000_i64}})
}

fn reveal(reference: Option<&str>) -> Command {
    Command::PageCaptureReveal {
        tab: None,
        reveal: CaptureReveal {
            reference: reference.map(JsonString::from),
        },
    }
}

fn capture(reference: Option<&str>, label: Option<&str>) -> Command {
    Command::PageCaptureSecret {
        tab: None,
        capture: CaptureSecret {
            reference: reference.map(JsonString::from),
            label: label.map(str::to_owned),
            via: betake_adapter_protocol::types::CaptureVia::Auto,
        },
    }
}

fn end() -> Command {
    Command::PageCaptureEnd { tab: None }
}

fn read() -> Command {
    Command::PageRead {
        tab: None,
        scope: None,
        full: false,
    }
}

fn look() -> Command {
    Command::PageImage {
        tab: None,
        imaging: Imaging::Look {
            reference: None,
            region: None,
        },
    }
}

fn click(reference: &str) -> Command {
    Command::PageInput {
        tab: None,
        input: Input::Click {
            reference: Some(JsonString::from(reference)),
            at: None,
        },
    }
}

fn click_named(role: &str, name: &str) -> Command {
    Command::PageNamedInput {
        tab: None,
        named: NamedInput {
            element: NamedElement {
                role: role.to_owned(),
                name: name.to_owned(),
            },
            act: NamedAct::Click,
        },
    }
}

async fn as_cli(broker: &Rc<Broker>, name: &str, command: Command) -> Rc<Recorded> {
    ask_as(broker, (session("agent"), Some(CLI)), name, command, None).await
}

fn status(recorded: &Recorded) -> String {
    text(succeeded(recorded), "status")
}

fn flag(result: &Object, name: &str) -> bool {
    result.get(name) == Some(&Wire::Bool(true))
}

fn listed(recorded: &Recorded) -> Vec<Object> {
    match succeeded(recorded).get("candidates") {
        Some(Wire::Array(items)) => items
            .iter()
            .filter_map(|item| {
                if let Wire::Object(found) = item {
                    Some(found.clone())
                } else {
                    None
                }
            })
            .collect(),
        other => panic!("candidates are {other:?}"),
    }
}

fn ref_of(recorded: &Recorded, kind: &str) -> String {
    listed(recorded)
        .iter()
        .find(|candidate| text(candidate, "kind") == kind)
        .map(|candidate| text(candidate, "ref"))
        .expect("a candidate of that kind")
}

fn assert_hidden(shown: &str, secret: &str) {
    let prefix: String = secret.chars().take(16).collect();
    assert!(!shown.contains(&prefix), "{prefix} leaked into {shown}");
}

fn vault_ops(asked: &[Value]) -> Vec<String> {
    asked
        .iter()
        .filter_map(|request| request["op"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn a_cloudflare_token_is_revealed_blind_captured_by_its_copy_button_and_scrubbed_after() {
    let script = cloudflare(
        "capture-cloudflare",
        vec![
            tokens_page(),
            revealed_page(),
            cloudflare_context(),
            json!({"operation": "click", "result": null}),
            candidates(),
            read_secret(TOKEN, "clipboard"),
            revealed_text(),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) =
                serve_vault(&socket, vec![ready(), ready(), stored(TOKEN.len())]);
            succeeded(&*ask(&broker, agent, "r0", snapshot()).await);
            let revealed = as_cli(&broker, "r1", reveal(Some("@e1"))).await;
            assert_eq!("revealed", status(&revealed));
            assert_eq!(ORIGIN, text(succeeded(&revealed), "origin"));
            assert!(flag(succeeded(&revealed), "blind"));
            let shown: Vec<(String, Option<i64>, bool)> = listed(&revealed)
                .iter()
                .map(|candidate| {
                    let byte_len = if let Some(Wire::Integer(length)) = candidate.get("byte_len") {
                        length.as_i64()
                    } else {
                        None
                    };
                    (
                        text(candidate, "kind"),
                        byte_len,
                        flag(candidate, "command_like"),
                    )
                })
                .collect();
            assert_eq!(
                vec![
                    ("code".to_owned(), Some(40), false),
                    ("pre".to_owned(), i64::try_from(curl().len()).ok(), true),
                    ("button".to_owned(), None, false),
                    ("button".to_owned(), None, false),
                ],
                shown
            );
            let copy = ref_of(&revealed, "button");
            let blind_read = ask(&broker, agent, "r2", read()).await;
            let content = text(succeeded(&blind_read), "content");
            assert!(content.contains("candidates:"), "{content}");
            assert!(content.contains("button"), "{content}");
            let start: String = TOKEN.chars().take(4).collect();
            let probed = ask(&broker, agent, "r2b", click_named("code", &start)).await;
            let (code, detail) = failed(&probed);
            assert_eq!("sensitive_input", code);
            assert!(detail.contains("takes a @REF"), "{detail}");
            assert_hidden(&frame_text(&probed), TOKEN);
            let captured = as_cli(&broker, "r3", capture(Some(&copy), Some("cf-dns"))).await;
            let result = succeeded(&captured);
            assert_eq!("captured", text(result, "status"));
            assert_eq!("cap_7f3a", text(result, "capture_id"));
            assert_eq!("clipboard", text(result, "source"));
            assert_eq!("cf-dns", text(result, "label"));
            assert_eq!(
                Some(&Wire::Integer(Integer::from(40_u64))),
                result.get("byte_len")
            );
            assert!(flag(result, "blind"));
            assert!(text(result, "next").contains("latch run --capture cap_7f3a"));
            let ended = as_cli(&broker, "r4", end()).await;
            assert_eq!("ended", status(&ended));
            assert!(!broker.secrets.borrow().is_blind(tab_one()));
            let after_read = ask(&broker, agent, "r5", read()).await;
            assert!(
                text(succeeded(&after_read), "content").contains("[REDACTED]"),
                "{}",
                frame_text(&after_read)
            );
            let after_snapshot = ask(&broker, agent, "r6", snapshot()).await;
            assert!(frame_text(&after_snapshot).contains("[REDACTED]"));
            let looked = ask(&broker, agent, "r7", look()).await;
            let (code, detail) = failed(&looked);
            assert_eq!("sensitive_input", code);
            assert!(
                detail.contains("navigate away or close the tab"),
                "{detail}"
            );
            for recorded in [
                &revealed,
                &blind_read,
                &captured,
                &ended,
                &after_read,
                &after_snapshot,
                &looked,
            ] {
                assert_hidden(&frame_text(recorded), TOKEN);
            }
            let asked = asked.borrow();
            assert_eq!(
                vec!["capture.check", "capture.check", "capture.submit"],
                vault_ops(&asked)
            );
            for request in asked.iter() {
                assert_eq!(ORIGIN, request["origin"]);
                assert_eq!(ORIGIN, request["frame_origin"]);
                assert_eq!(CLI, request["session_id"]);
            }
            assert_eq!(TOKEN, asked[2]["value"]);
            assert_eq!("cf-dns", asked[2]["label"]);
            assert_eq!("tab-1", asked[2]["tab_id"]);
        },
    );
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "target": "create", "point": null})],
        asked_arguments(&script, "click")
    );
    assert!(asked_arguments(&script, "find").is_empty());
    let read = asked_arguments(&script, "capture_secret");
    assert_eq!(1, read.len());
    assert_eq!("copy1", read[0]["target"]);
    assert_eq!("auto", read[0]["via"]);
    assert_eq!(
        json!({"top_origin": ORIGIN, "frame_origin": ORIGIN}),
        read[0]["origins"]
    );
}

#[test]
fn a_locked_vault_a_foreign_origin_or_a_full_quota_stops_the_reveal_before_its_click() {
    for (name, vault, expected) in [
        (
            "capture-preflight-locked",
            refused_with("capture.check", "locked"),
            "vault_locked",
        ),
        (
            "capture-preflight-origin",
            refused_with("capture.check", "origin_mismatch"),
            "origin_mismatch",
        ),
        ("capture-preflight-quota", check(4096, 0), "quota_reached"),
    ] {
        let script = cloudflare(
            name,
            vec![
                tokens_page(),
                cloudflare_context(),
                json!({"operation": "click", "result": null}),
            ],
        );
        let socket = socket_of(&script);
        let agent = session("agent");
        scenario_vaulted(
            &script,
            (false, false, false),
            settings(socket.clone()),
            |broker| async move {
                let (_asked, _serving) = serve_vault(&socket, vec![vault]);
                succeeded(&*ask(&broker, agent, "r0", snapshot()).await);
                let refused = as_cli(&broker, "r1", reveal(Some("@e1"))).await;
                assert_eq!(expected, status(&refused));
                assert!(!flag(succeeded(&refused), "blind"));
                assert!(!broker.secrets.borrow().is_blind(tab_one()));
                assert!(!broker.secrets.borrow().is_pixel_redacted(tab_one()));
            },
        );
        assert!(
            !asked_operations(&script).contains(&"click".to_owned()),
            "{name}"
        );
    }
}

#[test]
fn a_page_off_https_never_reaches_the_vault_or_the_click() {
    let script = cloudflare(
        "capture-preflight-http",
        vec![
            tokens_page(),
            json!({"operation": "field_context", "result": {
                "top_origin": "http://dash.cloudflare.com/x", "frame_origin": "http://dash.cloudflare.com/x",
                "sandboxed": false, "form_action_origin": null, "form_method": null,
                "input_type": "", "autocomplete": "", "visible": true, "unoccluded": true}}),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(&socket, Vec::new());
            succeeded(&*ask(&broker, agent, "r0", snapshot()).await);
            let refused = as_cli(&broker, "r1", reveal(Some("@e1"))).await;
            assert_eq!("origin_mismatch", status(&refused));
            assert!(asked.borrow().is_empty());
        },
    );
    assert!(!asked_operations(&script).contains(&"click".to_owned()));
}

#[test]
fn each_request_names_its_own_vault_session_without_changing_the_workspace() {
    let script = cloudflare("capture-sessions", vec![candidates()]);
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let locked = || refused_with("capture.check", "locked");
            let (asked, _serving) = serve_vault(&socket, vec![locked(), locked(), locked()]);
            let fallback = broker.vault_session(agent);
            for (name, vault) in [
                ("r1", Some("thread-a")),
                ("r2", Some("thread-b")),
                ("r3", None),
            ] {
                let refused = ask_as(&broker, (agent, vault), name, reveal(None), None).await;
                assert_eq!("vault_locked", status(&refused));
            }
            let sessions: Vec<Value> = asked
                .borrow()
                .iter()
                .map(|request| request["session_id"].clone())
                .collect();
            assert_eq!(
                vec![json!("thread-a"), json!("thread-b"), json!(fallback)],
                sessions
            );
            assert_eq!(fallback, broker.vault_session(agent));
        },
    );
}

#[test]
fn a_blank_vault_session_is_denied_before_the_page_is_touched() {
    let script = cloudflare("capture-blank-session", vec![candidates()]);
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(&socket, Vec::new());
            let denied = ask_as(&broker, (agent, Some("   ")), "r1", reveal(None), None).await;
            assert_eq!("denied", status(&denied));
            assert_eq!("invalid vault session", text(succeeded(&denied), "reason"));
            assert!(asked.borrow().is_empty());
        },
    );
    assert!(!asked_operations(&script).contains(&"capture_candidates".to_owned()));
}

#[test]
fn two_vault_sessions_in_one_workspace_never_share_a_held_fill_nonce() {
    let script = fill_page("capture-fill-nonces");
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let item = crate::credentials::tests::listed(&crate::credentials::tests::bank_item());
            let (asked, _serving) = serve_vault(
                &socket,
                vec![item.clone(), needs_approval(), item, needs_approval()],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let fill = || {
                fill_as(
                    "@e2",
                    betake_core::credentials::SecretKind::Password,
                    None,
                    None,
                )
            };
            ask_as(&broker, (agent, Some("thread-a")), "r1", fill(), None).await;
            ask_as(&broker, (agent, Some("thread-b")), "r2", fill(), None).await;
            let asked = asked.borrow();
            let resolves: Vec<&Value> = asked
                .iter()
                .filter(|request| request["op"] == "fill.resolve")
                .collect();
            assert_eq!(2, resolves.len());
            assert_eq!("thread-a", resolves[0]["session_id"]);
            assert_eq!("thread-b", resolves[1]["session_id"]);
            assert_ne!(resolves[0]["nonce"], resolves[1]["nonce"]);
        },
    );
}

fn held_flow(name: &str, vault: Vec<Value>, refused: &'static str) {
    let script = cloudflare(
        name,
        vec![
            cloudflare_context(),
            candidates(),
            read_secret(TOKEN, "clipboard"),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(&socket, vault);
            let revealed = as_cli(&broker, "r1", reveal(None)).await;
            assert_eq!("revealed", status(&revealed));
            let copy = ref_of(&revealed, "button");
            let held = as_cli(&broker, "r2", capture(Some(&copy), Some("cf-dns"))).await;
            let result = succeeded(&held);
            assert_eq!(refused, text(result, "status"));
            assert!(flag(result, "held"));
            assert!(flag(result, "blind"));
            assert_hidden(&frame_text(&held), TOKEN);
            assert!(broker.secrets.borrow().scrub_text(TOKEN).is_some());
            assert!(broker.secrets.borrow().is_blind(tab_one()));
            assert!(broker.secrets.borrow().has_held_capture(tab_one()));
            let retried = as_cli(&broker, "r3", capture(None, None)).await;
            let result = succeeded(&retried);
            assert_eq!("captured", text(result, "status"));
            assert_eq!("cf-dns", text(result, "label"));
            assert_hidden(&frame_text(&retried), TOKEN);
            assert!(!broker.secrets.borrow().has_held_capture(tab_one()));
            let asked = asked.borrow();
            let submitted: Vec<&Value> = asked
                .iter()
                .filter(|request| request["op"] == "capture.submit")
                .collect();
            assert_eq!(2, submitted.len());
            for request in submitted {
                assert_eq!(TOKEN, request["value"]);
                assert_eq!("cf-dns", request["label"]);
            }
        },
    );
    assert_eq!(1, asked_arguments(&script, "capture_secret").len());
}

#[test]
fn a_capture_refused_by_a_locked_vault_is_held_and_submitted_by_a_bare_capture_after_unlock() {
    held_flow(
        "capture-held-locked",
        vec![
            ready(),
            ready(),
            refused_with("capture.submit", "locked"),
            ready(),
            stored(TOKEN.len()),
        ],
        "vault_locked",
    );
}

#[test]
fn a_capture_forbidden_by_a_full_quota_is_held_and_submitted_once_a_slot_frees() {
    held_flow(
        "capture-held-quota",
        vec![
            ready(),
            ready(),
            refused_with("capture.submit", "forbidden"),
            check(4096, 0),
            check(4096, 1),
            stored(TOKEN.len()),
        ],
        "quota_reached",
    );
}

#[test]
fn a_vault_that_drops_the_line_after_reading_it_leaves_the_capture_unknown_and_unheld() {
    let script = cloudflare(
        "capture-unknown",
        vec![
            cloudflare_context(),
            candidates(),
            read_secret(TOKEN, "clipboard"),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(&socket, vec![ready(), ready()]);
            let revealed = as_cli(&broker, "r1", reveal(None)).await;
            let copy = ref_of(&revealed, "button");
            let unknown = as_cli(&broker, "r2", capture(Some(&copy), None)).await;
            let result = succeeded(&unknown);
            assert_eq!("capture_unknown", text(result, "status"));
            assert!(text(result, "next").contains("latch capture list"));
            assert!(!flag(result, "held"));
            assert!(!broker.secrets.borrow().has_held_capture(tab_one()));
            assert!(broker.secrets.borrow().scrub_text(TOKEN).is_some());
            let again = as_cli(&broker, "r3", capture(None, None)).await;
            assert_eq!("revealed", status(&again));
            assert_eq!(
                vec!["capture.check", "capture.check", "capture.submit"],
                vault_ops(&asked.borrow())
            );
        },
    );
}

const CANARY: &str = "canary-Hq7Lp2Vx9Rt4Kw6Mz8Bn";

fn canary_tab() -> Value {
    json!({"operation": "create_tab", "result": {"tab_id": "tab-1",
           "url": format!("{TOKENS_PAGE}?token={CANARY}"), "title": format!("Token {CANARY}")}})
}

#[test]
fn a_canary_never_leaves_the_broker_by_any_channel_of_a_blind_tab() {
    let dialog =
        json!({"kind": "alert", "message": format!("Token {CANARY}"), "default_value": ""});
    let script = script_with(
        "capture-canary",
        canary_tab(),
        vec![
            cloudflare_context(),
            candidates_with(CANARY),
            json!({"operation": "get_url", "repeat": true,
                   "result": format!("{TOKENS_PAGE}?token={CANARY}")}),
            json!({"operation": "get_title", "repeat": true, "result": format!("Token {CANARY}")}),
            json!({"operation": "shown_file", "repeat": true, "result": null}),
            json!({"operation": "click", "error": {
                "kind": "covered", "role": "dialog", "name": format!("Token {CANARY}"),
                "target": "over",
                "controls": [{"role": "button", "name": format!("Close {CANARY} dialog"),
                              "target": "x"}],
                "opener": {"role": "button", "name": CANARY, "target": "o"},
                "escapable": true, "passing": false, "scroll": null}}),
            json!({"operation": "click", "result": null,
                   "send": [{"event": "dialog_opened",
                             "data": {"tab_id": "tab-1", "dialog": dialog, "held": true}}]}),
            json!({"operation": "answer_dialog", "repeat": true, "result": null,
                   "send": [{"event": "dialog_closed", "data": {"tab_id": "tab-1"}}]}),
            read_secret(CANARY, "dom"),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, true),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) =
                serve_vault(&socket, vec![ready(), ready(), stored(CANARY.len())]);
            let mut shown = Vec::new();
            let revealed = as_cli(&broker, "r1", reveal(None)).await;
            assert_eq!("revealed", status(&revealed));
            let code = ref_of(&revealed, "code");
            let copy = ref_of(&revealed, "button");
            assert_eq!(
                "[redacted]",
                listed(&revealed)
                    .first()
                    .map(|candidate| text(candidate, "label"))
                    .unwrap_or_default()
            );
            shown.push(frame_text(&revealed));
            shown.push(frame_text(&*ask(&broker, agent, "r2", read()).await));
            shown.push(frame_text(&*ask(&broker, agent, "r3", snapshot()).await));
            let tabs = ask(&broker, agent, "r4", Command::TabList).await;
            let listed_tab = match succeeded(&tabs).get("tabs") {
                Some(Wire::Array(tabs)) => match tabs.first() {
                    Some(Wire::Object(tab)) => tab.clone(),
                    other => panic!("tab is {other:?}"),
                },
                other => panic!("tabs are {other:?}"),
            };
            assert_eq!(ORIGIN, text(&listed_tab, "url"));
            assert_eq!("[blind mode]", text(&listed_tab, "title"));
            shown.push(frame_text(&tabs));
            let covered = ask(&broker, agent, "r4-covered", click(&copy)).await;
            assert_eq!(
                (
                    "invalid_target".to_owned(),
                    format!(
                        "{copy} is covered by dialog; try closing it with: betake press Escape"
                    )
                ),
                failed(&covered)
            );
            shown.push(frame_text(&covered));
            let clicked = ask(&broker, agent, "r5", click(&copy)).await;
            assert!(flag(succeeded(&clicked), "blind"));
            assert!(flag(succeeded(&clicked), "changed"));
            shown.push(frame_text(&clicked));
            settle(&broker).await;
            let dismissed = ask(&broker, agent, "r6", read()).await;
            assert!(
                frame_text(&dismissed).contains("[redacted in blind mode]"),
                "{}",
                frame_text(&dismissed)
            );
            shown.push(frame_text(&dismissed));
            for (name, command) in [
                ("r7", look()),
                ("r8", Command::PageGetUrl { tab: None }),
                (
                    "r9",
                    Command::PageWaitText {
                        tab: None,
                        text: CANARY.to_owned(),
                        timeout_ms: 1_000,
                    },
                ),
            ] {
                let refused = ask(&broker, agent, name, command).await;
                let (code, detail) = failed(&refused);
                assert_eq!("sensitive_input", code);
                assert!(detail.contains("betake capture end"), "{detail}");
                shown.push(frame_text(&refused));
            }
            ask(
                &broker,
                agent,
                "r10",
                Command::CaptureStart {
                    operation: JsonString::from("page.get_title"),
                    duration_ms: Integer::from(60_000_i64),
                    next_failure: true,
                },
            )
            .await;
            let diagnosed = ask(&broker, agent, "r11", Command::PageGetTitle { tab: None }).await;
            shown.push(frame_text(&diagnosed));
            let captured = as_cli(&broker, "r12", capture(Some(&code), None)).await;
            assert_eq!("captured", status(&captured));
            assert_eq!("dom", text(succeeded(&captured), "source"));
            shown.push(frame_text(&captured));
            shown.push(frame_text(&*as_cli(&broker, "r13", end()).await));
            let after = ask(&broker, agent, "r14", look()).await;
            assert_eq!("sensitive_input", failed(&after).0);
            shown.push(frame_text(&after));
            let unblind_tabs = ask(&broker, agent, "r15", Command::TabList).await;
            shown.push(frame_text(&unblind_tabs));
            shown.push(format!(
                "{:?} {:#?}",
                broker.secrets.borrow(),
                broker.secrets.borrow()
            ));
            for frame in &shown {
                assert_hidden(frame, CANARY);
            }
        },
    );
    let operations = asked_operations(&script);
    assert!(
        !operations.contains(&"capture".to_owned()),
        "{operations:?}"
    );
    assert!(!operations.contains(&"capture_view".to_owned()));
    assert!(!operations.contains(&"read_rendered_text".to_owned()));
    let stored = script
        .stored_files("capture")
        .iter()
        .map(|path| std::fs::read(path).expect("stored capture"))
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect::<String>();
    assert_hidden(&stored, CANARY);
    let journal = std::fs::read_dir(script.directory().join("journal"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect::<String>();
    assert_hidden(&journal, CANARY);
}

#[test]
fn a_popup_from_a_blind_tab_opens_blind() {
    let popup = json!({"event": "page_opened", "data": {"opened": {
        "tab": {"tab_id": "tab-2", "url": format!("{TOKENS_PAGE}?token={TOKEN}"), "title": TOKEN},
        "opener_tab_id": "tab-1",
        "private": false,
    }}});
    let mut opening = candidates();
    opening["repeat"] = json!(false);
    opening["send"] = json!([popup]);
    let script = cloudflare(
        "capture-popup",
        vec![
            json!({"operation": "capture_candidates", "result": {"origin": TOKENS_PAGE,
                   "candidates": []}}),
            opening,
            candidates(),
            json!({"operation": "get_url", "repeat": true, "result": TOKENS_PAGE}),
            json!({"operation": "get_title", "repeat": true, "result": TOKEN}),
            json!({"operation": "shown_file", "repeat": true, "result": null}),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(&socket, vec![ready()]);
            assert_eq!(
                "revealed",
                status(&*as_cli(&broker, "r1", reveal(None)).await)
            );
            assert_eq!(
                "revealed",
                status(&*as_cli(&broker, "r1b", capture(None, None)).await)
            );
            settle(&broker).await;
            let child = TabId::parse("tab-2").expect("tab");
            assert!(broker.secrets.borrow().is_blind(child));
            let child_read = ask(
                &broker,
                agent,
                "r2",
                Command::PageRead {
                    tab: Some(JsonString::from("tab-2")),
                    scope: None,
                    full: false,
                },
            )
            .await;
            assert!(flag(succeeded(&child_read), "blind"));
            let tabs = ask(&broker, agent, "r3", Command::TabList).await;
            assert_hidden(&frame_text(&tabs), TOKEN);
            assert_hidden(&frame_text(&child_read), TOKEN);
        },
    );
}

#[test]
fn masked_short_long_and_nul_values_are_refused_and_only_values_of_eight_bytes_are_learned() {
    let bullets = "\u{2022}".repeat(12);
    let long = "L".repeat(70);
    let nul = "abcdefgh\0ijk";
    let escaped: String = (0..10_000_u32)
        .flat_map(|at| {
            [
                char::from(b'a' + u8::try_from(at * 7 % 26).unwrap_or(0)),
                '\u{1}',
            ]
        })
        .collect();
    let script = cloudflare(
        "capture-invalid",
        vec![
            cloudflare_context(),
            candidates(),
            read_secret(&bullets, "clipboard"),
            read_secret("abc12", "clipboard"),
            read_secret(&long, "clipboard"),
            read_secret(nul, "clipboard"),
            read_secret(&escaped, "clipboard"),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let small = || check(64, 3);
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    small(),
                    small(),
                    small(),
                    small(),
                    small(),
                    check(100_000, 3),
                ],
            );
            let revealed = as_cli(&broker, "r1", reveal(None)).await;
            let copy = ref_of(&revealed, "button");
            let attempt = |name: &'static str| {
                let broker = Rc::clone(&broker);
                let copy = copy.clone();
                async move { as_cli(&broker, name, capture(Some(&copy), None)).await }
            };
            let masked = attempt("r2").await;
            assert_eq!("masked", status(&masked));
            assert!(broker.secrets.borrow().scrub_text(&bullets).is_none());
            let short = attempt("r3").await;
            assert_eq!("invalid_value", status(&short));
            assert!(broker.secrets.borrow().scrub_text("abc12").is_none());
            let too_long = attempt("r4").await;
            assert_eq!(
                "captured value exceeds the maximum length",
                text(succeeded(&too_long), "reason")
            );
            assert!(broker.secrets.borrow().scrub_text(&long).is_some());
            assert_hidden(&frame_text(&too_long), &long);
            let with_nul = attempt("r5").await;
            assert_eq!(
                "captured value contains a NUL byte",
                text(succeeded(&with_nul), "reason")
            );
            let over_line = attempt("r6").await;
            assert_eq!(
                "captured value exceeds the vault line limit",
                text(succeeded(&over_line), "reason")
            );
            assert!(
                !vault_ops(&asked.borrow()).contains(&"capture.submit".to_owned()),
                "no invalid value reaches the vault"
            );
        },
    );
}

fn limits() -> CaptureLimits {
    CaptureLimits {
        min_bytes: 8,
        max_bytes: 64,
        ttl_secs: 600,
        available_slots: 3,
    }
}

#[test]
fn a_reply_shows_only_set_fields_and_the_next_step_of_its_status() {
    let shown =
        crate::json::compact(&Reply::of(CaptureStatus::Ended).result()).map(String::from_utf8);
    assert_eq!(Some(Ok(r#"{"status":"ended"}"#.to_owned())), shown);
    let held = Reply::of(CaptureStatus::VaultLocked).held();
    let shown =
        String::from_utf8(crate::json::compact(&held.result()).expect("json")).expect("utf8");
    assert_eq!(
        r#"{"status":"vault_locked","held":true,"next":"ask the user to unlock latch, then run betake capture to retry"}"#,
        shown
    );
}

#[test]
fn a_vault_refusal_and_an_adapter_status_map_to_one_capture_status() {
    for (code, status) in [
        (Some("locked"), CaptureStatus::VaultLocked),
        (Some("origin_mismatch"), CaptureStatus::OriginMismatch),
        (Some("forbidden"), CaptureStatus::Denied),
        (Some("denied"), CaptureStatus::Denied),
        (Some("broker_error"), CaptureStatus::VaultUnavailable),
        (None, CaptureStatus::VaultUnavailable),
    ] {
        assert_eq!(status, refused_check(code).status, "{code:?}");
    }
    for (read, status) in [
        (CaptureSecretStatus::Empty, CaptureStatus::Empty),
        (CaptureSecretStatus::Masked, CaptureStatus::Masked),
        (
            CaptureSecretStatus::OriginChanged,
            CaptureStatus::OriginMismatch,
        ),
        (CaptureSecretStatus::Hidden, CaptureStatus::NotCapturable),
        (CaptureSecretStatus::Occluded, CaptureStatus::NotCapturable),
        (
            CaptureSecretStatus::NotHeadless,
            CaptureStatus::NotCapturable,
        ),
        (
            CaptureSecretStatus::Unsupported,
            CaptureStatus::NotCapturable,
        ),
    ] {
        assert_eq!(Some(status), refused_read(read).map(|reply| reply.status));
    }
    assert_eq!(None, refused_read(CaptureSecretStatus::Captured));
}

#[test]
fn a_value_outside_the_vault_limits_or_with_a_nul_is_invalid() {
    assert!(invalid_value("short", limits()).is_some());
    assert!(invalid_value(&"x".repeat(65), limits()).is_some());
    assert!(invalid_value("long enough\0", limits()).is_some());
    assert_eq!(None, invalid_value("just right", limits()));
}

#[test]
fn a_learned_secret_is_scrubbed_before_a_clip_could_cut_its_tail_off() {
    let mut secrets = Secrets::default();
    secrets.learn_captured(TOKEN);
    let title = format!("{}{TOKEN}", "x".repeat(100));
    let clipped = clip_text(&secrets, &title, 120);
    assert!(clipped.contains("[REDACTED]"), "{clipped}");
    assert_hidden(&clipped, &TOKEN.chars().take(10).collect::<String>());
}

#[test]
fn a_captured_value_and_its_result_never_show_in_debug_output() {
    let result = CaptureSecretResult {
        status: CaptureSecretStatus::Captured,
        source: Some(CaptureSource::Clipboard),
        value: Some(SecretText::new(CANARY.to_owned())),
    };
    let shown = format!("{result:?} {result:#?}");
    assert_hidden(&shown, CANARY);
    let mut secrets = Secrets::default();
    secrets.learn_captured(CANARY);
    let shown = format!("{secrets:?} {secrets:#?}");
    assert_hidden(&shown, CANARY);
}

#[test]
fn another_session_cannot_access_a_blind_tab_and_an_invalid_tab_fails() {
    let script = cloudflare("capture-blind-ownership", vec![candidates()]);
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, true),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(&socket, vec![check(16_384, 4)]);
            let owner = session("owner");
            let other = session("other");
            let revealed = ask_as(&broker, (owner, Some(CLI)), "r1", reveal(None), None).await;
            assert_eq!("revealed", status(&revealed));
            let foreign = ask_as(
                &broker,
                (other, Some(CLI)),
                "r2",
                Command::PageRead {
                    tab: Some(JsonString::from("tab-1")),
                    scope: None,
                    full: false,
                },
                None,
            )
            .await;
            assert_eq!("not_found", failed(&foreign).0);
            let bogus = ask_as(
                &broker,
                (owner, Some(CLI)),
                "r3",
                Command::PageRead {
                    tab: Some(JsonString::from("not-a-tab")),
                    scope: None,
                    full: false,
                },
                None,
            )
            .await;
            assert_eq!("not_found", failed(&bogus).0);
        },
    );
}

#[test]
fn a_dom_capture_can_be_retried_and_an_explicit_capture_clears_a_stale_held_secret() {
    let second = "Xy9wM4vRc8KpL2nQa7TzB1fGj5Hu0DmE3sWkNrV6";
    let script = cloudflare(
        "capture-dom-retry-and-stale-held",
        vec![
            candidates(),
            json!({"operation": "field_context", "repeat": true, "result": {
                "top_origin": TOKENS_PAGE,
                "frame_origin": TOKENS_PAGE,
                "sandboxed": false,
                "form_action_origin": null,
                "form_method": null,
                "input_type": "",
                "autocomplete": "",
                "visible": true,
                "unoccluded": true
            }}),
            json!({"operation": "capture_secret", "result": {
                "status": "captured", "source": "dom", "value": TOKEN
            }}),
            json!({"operation": "capture_secret", "result": {
                "status": "captured", "source": "dom", "value": second
            }}),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, true),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    check(16_384, 4),
                    check(16_384, 4),
                    refused_with("capture.submit", "locked"),
                    check(16_384, 4),
                    stored(second.len()),
                ],
            );
            let revealed = as_cli(&broker, "r1", reveal(None)).await;
            let code_ref = ref_of(&revealed, "code");
            let locked = as_cli(&broker, "r2", capture(Some(&code_ref), None)).await;
            assert_eq!("vault_locked", status(&locked));
            assert!(broker.secrets.borrow().has_held_capture(tab_one()));
            let retried = as_cli(&broker, "r3", capture(Some(&code_ref), None)).await;
            assert_eq!("captured", status(&retried));
            assert!(!broker.secrets.borrow().has_held_capture(tab_one()));
            let rescanned = as_cli(&broker, "r4", capture(None, None)).await;
            assert_eq!("revealed", status(&rescanned));
            let secret_calls: Vec<String> = asked
                .borrow()
                .iter()
                .filter(|req| req["op"] == "capture.submit")
                .filter_map(|req| req["value"].as_str().map(str::to_owned))
                .collect();
            assert_eq!(vec![TOKEN.to_owned(), second.to_owned()], secret_calls);
        },
    );
}
