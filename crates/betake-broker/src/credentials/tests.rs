use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use betake_core::actions::{Imaging, Input};
use betake_core::credentials::{OriginPolicy, SecretKind, SignIn};
use betake_core::{Command, SessionId, SessionValue};
use betake_core::{Inspection, Lookup};
use betake_observation::{FindExtent, LookupKind};
use betake_protocol::{ClockCommand, JsonString, Microseconds, Object};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::VaultSettings;
use crate::broker::Broker;
use crate::requests::Recorded;
use crate::tasks::Tasks;
use crate::workspace::tests::{
    Scripted, advance, ask, ask_within, created, failed, scenario_vaulted, session, settle,
    succeeded, text,
};

const ABLE: [&str; 7] = [
    "core",
    "observe",
    "input",
    "view",
    "credentials",
    "cookies",
    "dialogs",
];
const WHITE_PNG: &str = "89504e470d0a1a0a0000000d4948445200000010000000100802000000909168360000001449444154789c63f84f226018d530aa61f86a0000afadfd1fbd3c47f10000000049454e44ae426082";
const USER: &str = "alice@bank.test";
const PASSWORD: &str = "c0rrect horse/battery";
const TITLE: &str = "Bank of Alice";
const CODE: &str = "492039";
const PAGE: &str = "https://bank.test/login";
const THREAD: &str = "f3dd9ece-5186-45f3-b5ac-bbce00a983cf";

pub(super) type Asked = Rc<RefCell<Vec<Value>>>;

pub(super) fn script(name: &str, replies: Vec<Value>) -> Scripted {
    let mut all = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
    ];
    all.extend(replies);
    all.extend([
        json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
        json!({"operation": "hold_dialogs", "result": null, "repeat": true}),
        json!({"operation": "release_dialogs", "result": null, "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "await_download", "result": {"started": false, "loading": null}, "repeat": true}),
        json!({"operation": "take_downloads", "result": [], "repeat": true}),
        json!({"operation": "check_health", "result": null, "repeat": true}),
        json!({"operation": "stop", "result": null}),
    ]);
    Scripted::able(name, &ABLE, &Value::Array(all))
}

pub(super) fn settings(socket: PathBuf) -> VaultSettings {
    VaultSettings {
        socket: Some(socket),
        policy: OriginPolicy::default(),
        cookie_domains: vec!["bank.test".to_owned()],
        ..VaultSettings::absent()
    }
}

pub(super) fn socket_of(script: &Scripted) -> PathBuf {
    script.directory().join("vault.sock")
}

pub(super) fn serve_vault(path: &Path, replies: Vec<Value>) -> (Asked, Tasks) {
    let asked: Asked = Rc::new(RefCell::new(Vec::new()));
    let listener = UnixListener::bind(path).expect("vault socket");
    let seen = Rc::clone(&asked);
    let serving = Tasks::default();
    serving.spawn(async move {
        let mut replies = replies;
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            if BufReader::new(read).read_line(&mut line).await.is_err() {
                continue;
            }
            let request: Value = serde_json::from_str(&line).expect("request line");
            seen.borrow_mut().push(request.clone());
            let at = replies
                .iter()
                .position(|reply| reply["op"] == request["op"]);
            let Some(at) = at else {
                continue;
            };
            let scripted = replies.remove(at);
            if scripted["hold"] == json!(true) {
                held.push(write);
                continue;
            }
            let mut reply = scripted["reply"].clone();
            reply["v"] = json!(1);
            reply["id"] = request["id"].clone();
            let mut written = reply.to_string().into_bytes();
            written.push(b'\n');
            let _ = write.write_all(&written).await;
        }
    });
    (asked, serving)
}

pub(super) fn listed(items: &Value) -> Value {
    json!({"op": "origin.list", "reply": {"ok": true, "items": items}})
}

pub(super) fn bank_item() -> Value {
    json!([{"item_id": "bw-3f2a91c0-aaaa", "name": TITLE, "origin": "https://bank.test",
            "fields": ["username", "password", "totp"], "has_passkey": false,
            "requires_approval": false}])
}

fn resolved(values: &Value) -> Value {
    json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
            "origin": "https://bank.test", "values": values,
            "scrub_values": [USER, PASSWORD]}})
}

pub(super) fn context(input_type: &str, action: Option<&str>, method: Option<&str>) -> Value {
    json!({"operation": "field_context", "result": {
        "top_origin": PAGE, "frame_origin": PAGE, "sandboxed": false,
        "form_action_origin": action, "form_method": method,
        "input_type": input_type, "autocomplete": "", "visible": true, "unoccluded": true}})
}

fn filled() -> Value {
    filled_as("filled", &[])
}

fn filled_as(status: &str, targets: &[&str]) -> Value {
    json!({"operation": "fill_secret", "result": {"status": status, "filled_targets": targets}})
}

pub(super) fn fill_as(
    reference: &str,
    secret: SecretKind,
    item: Option<&str>,
    purpose: Option<&str>,
) -> Command {
    Command::PageFillSecret {
        tab: None,
        sign_in: SignIn {
            reference: JsonString::from(reference),
            secret,
            item: item.map(str::to_owned),
            purpose: purpose.map(str::to_owned),
        },
    }
}

pub(super) fn fill(reference: &str, secret: SecretKind) -> Command {
    fill_as(reference, secret, None, Some("pay the invoice"))
}

pub(super) fn snapshot() -> Command {
    Command::PageSnapshot {
        tab: None,
        scope: None,
        interactive: false,
        full: false,
    }
}

fn sign_in_page() -> Value {
    json!({"operation": "capture", "repeat": true,
           "result": {"url": PAGE, "document": {"entries": [
               {"kind": "node", "depth": 0, "role": "textbox", "name": "Email", "states": [],
                "target": "u1", "interactive": true},
               {"kind": "node", "depth": 0, "role": "textbox", "name": format!("Password {PASSWORD}"),
                "states": [], "target": "p1", "interactive": true},
               {"kind": "node", "depth": 0, "role": "button", "name": "Sign in", "states": [],
                "target": "s1", "interactive": true}]}}})
}

pub(super) fn frame_text(recorded: &Recorded) -> String {
    String::from_utf8_lossy(&recorded.frame).into_owned()
}

pub(super) fn status(recorded: &Recorded) -> String {
    text(succeeded(recorded), "status")
}

fn assert_no_secrets(shown: &str) {
    for secret in [
        USER,
        PASSWORD,
        TITLE,
        CODE,
        "alice%40bank.test",
        "YWxpY2VAYmFuay50ZXN0",
    ] {
        assert!(!shown.contains(secret), "{secret} leaked into {shown}");
    }
}

pub(super) fn asked_operations(script: &Scripted) -> Vec<String> {
    script
        .asked()
        .iter()
        .filter_map(|request| request[0].as_str().map(str::to_owned))
        .collect()
}

pub(super) fn asked_arguments(script: &Scripted, operation: &str) -> Vec<Value> {
    script
        .asked()
        .into_iter()
        .filter(|request| request[0] == operation)
        .map(|request| request[1].clone())
        .collect()
}

async fn run_with_clock(
    broker: &Rc<Broker>,
    name: &str,
    command: Command,
    steps: u64,
) -> Rc<Recorded> {
    let agent = session("agent");
    let stepping = async {
        for _ in 0..steps {
            settle(broker).await;
            advance(broker, 500_000).await;
        }
    };
    let (recorded, ()) = tokio::join!(ask(broker, agent, name, command), stepping);
    recorded
}

#[test]
fn a_username_and_a_password_fill_blind_and_tell_the_vault_the_checked_origins() {
    let script = script(
        "vault-fill-both",
        vec![
            sign_in_page(),
            context("email", Some("https://bank.test/session"), Some("post")),
            filled(),
            context("password", Some("https://bank.test/session"), Some("post")),
            filled(),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved(&json!({"username": USER})),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let user = ask(
                &broker,
                agent,
                "r1",
                fill_as("@e1", SecretKind::Username, None, None),
            )
            .await;
            assert_eq!("filled", status(&user));
            assert_no_secrets(&frame_text(&user));
            let password = ask(&broker, agent, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&password));
            assert_no_secrets(&frame_text(&password));
            let asked = asked.borrow();
            let operations: Vec<&Value> = asked.iter().map(|request| &request["op"]).collect();
            assert_eq!(
                vec!["origin.list", "fill.resolve", "origin.list", "fill.resolve"],
                operations
            );
            assert_eq!("https://bank.test", asked[0]["origin"]);
            assert_eq!("https://bank.test", asked[0]["frame_origin"]);
            assert_eq!(json!(["username"]), asked[0]["fields"]);
            assert_eq!(json!(["username"]), asked[1]["fields"]);
            assert_eq!(json!(35), asked[1]["wait_timeout_secs"]);
            assert_eq!(json!(["password"]), asked[2]["fields"]);
            assert_eq!("bw-3f2a91c0-aaaa", asked[1]["item_id"]);
            assert_eq!("https://bank.test", asked[1]["form_action_origin"]);
            assert_eq!("fill username on https://bank.test", asked[1]["purpose"]);
            assert_eq!("tab-1", asked[1]["tab_id"]);
            assert_eq!(43, asked[1]["nonce"].as_str().map_or(0, str::len));
            assert_eq!(json!(["password"]), asked[3]["fields"]);
            assert_eq!("pay the invoice", asked[3]["purpose"]);
            assert_eq!(asked[1]["nonce"], asked[3]["nonce"]);
        },
    );
    let fills = asked_arguments(&script, "fill_secret");
    assert_eq!(2, fills.len());
    assert_eq!(json!("u1"), fills[0]["target"]);
    assert_eq!(json!(USER), fills[0]["text"]);
    assert_eq!(json!("general"), fills[0]["kind"]);
    assert_eq!(json!("p1"), fills[1]["target"]);
    assert_eq!(json!(PASSWORD), fills[1]["text"]);
    assert_eq!(json!("password"), fills[1]["kind"]);
    assert_eq!(
        json!({"top_origin": "https://bank.test", "frame_origin": "https://bank.test",
               "form_action_origin": "https://bank.test"}),
        fills[1]["origins"]
    );
    let operations = asked_operations(&script);
    assert!(!operations.contains(&"click".to_owned()));
    assert!(!operations.contains(&"press".to_owned()));
}

#[test]
fn fill_redacts_the_filled_field_in_get_read_snapshot_look_and_the_journal() {
    let script = script(
        "vault-fill",
        vec![
            sign_in_page(),
            context("password", None, None),
            filled(),
            json!({"operation": "inspect_element", "result":
                   {"kind": "value", "input_type": "password", "value": PASSWORD}}),
            json!({"operation": "inspect_element", "result":
                   {"kind": "attribute", "input_type": "password", "value": PASSWORD}}),
            json!({"operation": "inspect_element", "result":
                   {"kind": "value", "input_type": "email", "value": "typed by the agent"}}),
            json!({"operation": "read_rendered_text", "result": {"parts": [
                {"kind": "text", "text": "Sign in"},
                {"kind": "control", "target": "p1", "value": PASSWORD, "placeholder": null,
                 "shown_text": PASSWORD},
                {"kind": "control", "target": "u1", "value": "typed by the agent",
                 "placeholder": null, "shown_text": null}]}}),
            json!({"operation": "capture_view",
                   "result": {"png": 0, "width": 16, "height": 16,
                              "marks": [null, null, null],
                              "clickables": [], "origin": {"x": 0, "y": 0},
                              "scroll": {"x": 0, "y": 0}, "media": [],
                              "redactions": [{"x": 4, "y": 4, "width": 6, "height": 4}]},
                   "attachments_hex": [WHITE_PNG]}),
            json!({"operation": "same_elements", "result": [null], "repeat": true}),
            json!({"operation": "click", "error": {
                "kind": "covered", "role": "status", "name": format!("Signing in with {PASSWORD}"),
                "target": "over",
                "controls": [{"role": "button", "name": format!("Hide {PASSWORD} panel"),
                              "target": "x"}],
                "opener": null, "escapable": false, "passing": false, "scroll": null}}),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                ],
            );
            let first = ask(&broker, agent, "r1", snapshot()).await;
            assert!(frame_text(&first).contains(PASSWORD));
            let filled = ask(&broker, agent, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&filled));
            let mut shown = vec![frame_text(&filled)];
            let value = ask(
                &broker,
                agent,
                "r3",
                Command::PageInspect {
                    tab: None,
                    reference: JsonString::from("@e2"),
                    inspection: Inspection::Value,
                    full: false,
                },
            )
            .await;
            assert!(
                frame_text(&value).contains("[REDACTED]"),
                "{}",
                frame_text(&value)
            );
            shown.push(frame_text(&value));
            let attribute = ask(
                &broker,
                agent,
                "r4",
                Command::PageInspect {
                    tab: None,
                    reference: JsonString::from("@e2"),
                    inspection: Inspection::Attribute {
                        name: "value".to_owned(),
                    },
                    full: false,
                },
            )
            .await;
            assert!(frame_text(&attribute).contains("[REDACTED]"));
            shown.push(frame_text(&attribute));
            let other = ask(
                &broker,
                agent,
                "r5",
                Command::PageInspect {
                    tab: None,
                    reference: JsonString::from("@e1"),
                    inspection: Inspection::Value,
                    full: false,
                },
            )
            .await;
            assert!(frame_text(&other).contains("typed by the agent"));
            let read = ask(
                &broker,
                agent,
                "r6",
                Command::PageRead {
                    tab: None,
                    scope: None,
                    full: false,
                },
            )
            .await;
            shown.push(frame_text(&read));
            let again = ask(&broker, agent, "r7", snapshot()).await;
            assert!(frame_text(&again).contains("[REDACTED]"));
            shown.push(frame_text(&again));
            let looked = ask(
                &broker,
                agent,
                "r8",
                Command::PageImage {
                    tab: None,
                    imaging: Imaging::Look {
                        reference: None,
                        region: None,
                    },
                },
            )
            .await;
            let path = text(succeeded(&looked), "path");
            let image =
                betake_image::decode_rgb(&std::fs::read(&path).expect("look image")).expect("png");
            let pixel = |x: u32, y: u32| {
                let at = usize::try_from((y * image.width + x) * 3).expect("small");
                image.data[at..at + 3].to_vec()
            };
            let scale = image.width / 16;
            assert_eq!(vec![0, 0, 0], pixel(6 * scale, 5 * scale));
            assert_eq!(vec![255, 255, 255], pixel(14 * scale, 14 * scale));
            let covered = ask(
                &broker,
                agent,
                "r9",
                Command::PageInput {
                    tab: None,
                    input: Input::Click {
                        reference: Some(JsonString::from("@e3")),
                        at: None,
                    },
                },
            )
            .await;
            assert_eq!(
                (
                    "invalid_target".to_owned(),
                    r#"@e3 is covered by status "Signing in with [REDACTED]"; close it with "Hide [REDACTED] panel""#
                        .to_owned()
                ),
                failed(&covered)
            );
            shown.push(frame_text(&covered));
            for frame in &shown {
                assert_no_secrets(frame);
            }
            assert_eq!(2, asked.borrow().len());
            assert_eq!("pay the invoice", asked.borrow()[1]["purpose"]);
            assert_eq!(json!(["password"]), asked.borrow()[1]["fields"]);
        },
    );
    let capture = asked_arguments(&script, "capture_view")[0].clone();
    assert_eq!(json!(["p1"]), capture["redact_targets"]);
    assert_eq!(Some(3), capture["marks"].as_array().map(Vec::len));
    let journal = std::fs::read_dir(script.directory().join("journal"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path()).ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .collect::<String>();
    assert!(!journal.contains(PASSWORD));
}

fn refused(
    name: &str,
    replies: Vec<Value>,
    vault: Vec<Value>,
    command: Command,
) -> (String, Object, Vec<Value>, Vec<String>) {
    let script = script(name, replies);
    let socket = socket_of(&script);
    let found = Rc::new(RefCell::new(None));
    let kept = Rc::clone(&found);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(&socket, vault);
            let agent = session("agent");
            ask(&broker, agent, "r0", snapshot()).await;
            let recorded = run_with_clock(&broker, "r1", command, 6).await;
            assert_no_secrets(&frame_text(&recorded));
            *kept.borrow_mut() = Some((
                status(&recorded),
                succeeded(&recorded).clone(),
                asked.borrow().clone(),
            ));
        },
    );
    let (status, result, asked) = found.borrow_mut().take().expect("ran");
    (status, result, asked, asked_operations(&script))
}

#[test]
fn a_cross_origin_form_action_is_refused_before_the_vault_is_asked() {
    let (status, result, asked, operations) = refused(
        "vault-cross-origin",
        vec![
            sign_in_page(),
            context("password", Some("https://evil.test/steal"), Some("post")),
        ],
        Vec::new(),
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert_eq!(
        "the form submits to another origin",
        text(&result, "reason")
    );
    assert!(asked.is_empty());
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_get_form_is_refused_before_the_vault_is_asked() {
    let (status, result, asked, _) = refused(
        "vault-get-form",
        vec![
            sign_in_page(),
            context("password", Some("https://bank.test/login"), Some("get")),
        ],
        Vec::new(),
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("unsafe_form", status);
    assert_eq!("the form submits with GET", text(&result, "reason"));
    assert_eq!(
        "do not enter secrets here; use another sign-in form",
        text(&result, "next")
    );
    assert!(asked.is_empty());
}

#[test]
fn a_password_goes_only_into_a_password_field() {
    let (status, result, asked, operations) = refused(
        "vault-not-password",
        vec![sign_in_page(), context("text", None, None)],
        Vec::new(),
        fill("@e1", SecretKind::Password),
    );
    assert_eq!("not_sign_in", status);
    assert_eq!(
        "a password goes only into a password field",
        text(&result, "reason")
    );
    assert!(asked.is_empty());
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_plain_http_page_never_reaches_the_vault() {
    let (status, _, asked, _) = refused(
        "vault-http",
        vec![
            sign_in_page(),
            json!({"operation": "field_context", "result": {
                "top_origin": "http://bank.test/login", "frame_origin": "http://bank.test/login",
                "sandboxed": false, "form_action_origin": null, "form_method": null,
                "input_type": "password", "autocomplete": "", "visible": true, "unoccluded": true}}),
        ],
        Vec::new(),
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert!(asked.is_empty());
}

#[test]
fn a_sandboxed_frame_is_refused() {
    let (status, result, asked, _) = refused(
        "vault-sandboxed",
        vec![
            sign_in_page(),
            json!({"operation": "field_context", "result": {
                "top_origin": PAGE, "frame_origin": PAGE, "sandboxed": true,
                "form_action_origin": null, "form_method": null,
                "input_type": "password", "autocomplete": "", "visible": true, "unoccluded": true}}),
        ],
        Vec::new(),
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert_eq!(
        "the field is in a sandboxed or opaque frame",
        text(&result, "reason")
    );
    assert!(asked.is_empty());
}

#[test]
fn needs_approval_carries_the_request_id_and_the_latch_wait_hint() {
    let (status, result, asked, operations) = refused(
        "vault-approval",
        vec![sign_in_page(), context("password", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": false, "code": "needs_approval",
                    "request_id": "r_42", "message": format!("approve {TITLE} for {USER}")}}),
        ],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("needs_approval", status);
    assert_eq!("r_42", text(&result, "request_id"));
    assert_eq!(
        "run latch wait r_42, then run this command again",
        text(&result, "next")
    );
    assert_eq!(2, asked.len());
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_denied_fill_fills_nothing() {
    let (status, _, _, operations) = refused(
        "vault-denied",
        vec![sign_in_page(), context("password", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": false, "code": "denied",
                    "message": "the user said no"}}),
        ],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("denied", status);
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

fn two_bank_items() -> Value {
    json!([
        {"item_id": "bw-11111111-aaaa", "name": "Personal\nchecking", "origin": "https://bank.test",
         "fields": ["password"], "has_passkey": false, "requires_approval": false},
        {"item_id": "bw-22222222-bbbb", "name": "Work", "origin": "https://bank.test",
         "fields": ["password"], "has_passkey": false, "requires_approval": false}])
}

#[test]
fn several_items_without_item_are_ambiguous_and_list_short_ids_with_names() {
    let (status, result, asked, operations) = refused(
        "vault-ambiguous",
        vec![sign_in_page(), context("password", None, None)],
        vec![listed(&two_bank_items())],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("ambiguous_item", status);
    let shown = String::from_utf8(crate::json::compact(&result).expect("json")).expect("utf8");
    assert!(
        shown.contains(
            r#""candidates":[{"item":"bw-11111","name":"Personal checking","fields":["password"]},{"item":"bw-22222","name":"Work","fields":["password"]}]"#
        ),
        "{shown}"
    );
    assert_eq!(
        "run this command again with --item and one of the candidates",
        text(&result, "next")
    );
    assert_eq!(1, asked.len());
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn an_item_prefix_picks_one_of_several_items() {
    let (status, _, asked, operations) = refused(
        "vault-item-prefix",
        vec![sign_in_page(), context("password", None, None), filled()],
        vec![
            listed(&two_bank_items()),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-22222222-bbbb",
                    "origin": "https://bank.test", "values": {"password": PASSWORD},
                    "scrub_values": [PASSWORD]}}),
        ],
        fill_as("@e2", SecretKind::Password, Some("bw-2222"), None),
    );
    assert_eq!("filled", status);
    assert_eq!(None, asked[0].get("fields"));
    assert_eq!("bw-22222222-bbbb", asked[1]["item_id"]);
    assert!(operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_vault_answer_for_another_item_fills_nothing() {
    let (status, result, _, operations) = refused(
        "vault-other-item",
        vec![sign_in_page(), context("password", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-elsewhere",
                    "origin": "https://bank.test", "values": {"password": PASSWORD},
                    "scrub_values": [PASSWORD]}}),
        ],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert_eq!(
        "the vault answered for another item or origin",
        text(&result, "reason")
    );
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_totp_fill_asks_the_vault_for_a_fresh_code() {
    let (status, _, asked, _) = refused(
        "vault-totp",
        vec![sign_in_page(), context("text", None, None), filled()],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
                    "origin": "https://bank.test", "values": {"totp": CODE}, "scrub_values": [CODE]}}),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("filled", status);
    assert_eq!(json!(["totp"]), asked[0]["fields"]);
    assert_eq!(json!(["totp"]), asked[1]["fields"]);
}

#[test]
fn an_item_without_a_code_reports_totp_missing() {
    let (status, result, asked, operations) = refused(
        "vault-no-totp",
        vec![sign_in_page(), context("text", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
                    "origin": "https://bank.test", "values": {}, "scrub_values": []}}),
            listed(&bank_item()),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("needs_2fa/totp_missing", status);
    assert_eq!(3, asked.len());
    assert_eq!(json!(["totp"]), asked[2]["fields"]);
    assert_eq!(
        "the vault holds no authenticator code for this login; ask the user for the code",
        text(&result, "next")
    );
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn an_unreachable_vault_is_vault_unavailable() {
    let script = script(
        "vault-unreachable",
        vec![sign_in_page(), context("password", None, None)],
    );
    let socket = script.directory().join("nobody.sock");
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket),
        |broker| async move {
            ask(&broker, agent, "r0", snapshot()).await;
            let recorded = ask(&broker, agent, "r1", fill("@e2", SecretKind::Password)).await;
            assert_eq!("vault_unavailable", status(&recorded));
        },
    );
}

#[test]
fn a_broker_with_no_vault_socket_reports_vault_unavailable() {
    let script = script(
        "vault-absent",
        vec![sign_in_page(), context("password", None, None)],
    );
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        VaultSettings::absent(),
        |broker| async move {
            ask(&broker, agent, "r0", snapshot()).await;
            let recorded = ask(&broker, agent, "r1", fill("@e2", SecretKind::Password)).await;
            assert_eq!("vault_unavailable", status(&recorded));
            let unknown = ask(&broker, agent, "r2", fill("@e9", SecretKind::Password)).await;
            assert_eq!("not_found", failed(&unknown).0);
        },
    );
}

fn frame(value: &Value) -> Vec<u8> {
    let json = value.to_string();
    let mut frame = u32::try_from(json.len())
        .expect("short")
        .to_be_bytes()
        .to_vec();
    frame.extend_from_slice(json.as_bytes());
    frame
}

async fn read_frame(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> Value {
    use tokio::io::AsyncReadExt;
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix).await.expect("prefix");
    let mut payload = vec![0; usize::try_from(u32::from_be_bytes(prefix)).expect("length")];
    stream.read_exact(&mut payload).await.expect("payload");
    serde_json::from_slice(&payload).expect("json")
}

async fn converse(
    broker: &Rc<Broker>,
    role: &str,
    operation: &str,
    arguments: Value,
) -> Vec<Value> {
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    broker
        .connections
        .spawn(crate::connection::answer(Rc::clone(broker), server, true));
    client
        .write_all(&frame(
            &json!({"type": "hello", "protocol": {"major": 1, "minors": [0]},
                                  "role": role, "session": "latchd"}),
        ))
        .await
        .expect("hello");
    client
        .write_all(&frame(&json!({"type": "request", "request_id": "c1",
                                  "operation": operation, "arguments": arguments})))
        .await
        .expect("request");
    let mut frames = vec![read_frame(&mut client).await];
    while !matches!(
        frames.last().map(|frame| frame["type"].clone()),
        Some(Value::String(kind)) if kind == "result" || kind == "error"
    ) {
        frames.push(read_frame(&mut client).await);
    }
    frames
}

async fn cookie_exchange(path: &Path, lines: &[&str]) -> Vec<Value> {
    let stream = tokio::net::UnixStream::connect(path)
        .await
        .expect("cookie socket");
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut answers = Vec::new();
    for line in lines {
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .expect("request");
        let mut answer = String::new();
        reader.read_line(&mut answer).await.expect("answer");
        answers.push(serde_json::from_str(&answer).expect("answer line"));
    }
    answers
}

#[test]
fn latch_reads_named_cookies_on_the_cookie_socket_and_agents_never_can() {
    let script = script(
        "vault-cookies",
        vec![json!({"operation": "read_cookies", "result": [
            {"name": "sid", "value": "s3ss10n", "domain": ".bank.test", "path": "/",
             "expires": 2_000_000_000.25, "secure": true, "http_only": true},
            {"name": "csrf", "value": "t0k3n", "domain": "app.bank.test", "path": "/",
             "expires": 1_900_000_000, "secure": true, "http_only": false},
            {"name": "csrf", "value": "n0t-s3nt", "domain": "other.bank.test", "path": "/",
             "expires": 1_000, "secure": true, "http_only": false},
            {"name": "tracking", "value": "ad", "domain": "bank.test", "path": "/",
             "expires": 1_000, "secure": false, "http_only": false}]})],
    );
    let socket = socket_of(&script);
    let cookie_socket = script.directory().join("cookies.sock");
    let listening = cookie_socket.clone();
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket),
        |broker| async move {
            let listener = UnixListener::bind(&listening).expect("cookie listener");
            let serving = Tasks::default();
            let accepting = Rc::clone(&broker);
            serving.spawn(async move {
                super::accept_cookies(&accepting, &listener).await;
            });
            let answers = cookie_exchange(
                &listening,
                &[
                    r#"{"op":"session.read_cookies","v":1,"id":"k1","domain":"app.bank.test","allowed_cookie_names":["sid","csrf"]}"#,
                    r#"{"op":"read_domain_cookies","v":1,"id":"k2","domain":"mail.test","allowed_cookie_names":["sid"]}"#,
                ],
            )
            .await;
            assert_eq!(
                json!({"v": 1, "id": "k1", "ok": true, "domain": "app.bank.test",
                       "earliest_expires_at": 1_900_000_000_i64, "cookies": [
                {"name": "sid", "value": "s3ss10n", "domain": ".bank.test", "path": "/",
                 "expires_at": 2_000_000_000_i64, "secure": true, "http_only": true},
                {"name": "csrf", "value": "t0k3n", "domain": "app.bank.test", "path": "/",
                 "expires_at": 1_900_000_000_i64, "secure": true, "http_only": false}]}),
                answers[0]
            );
            assert_eq!(
                json!({"v": 1, "id": "k2", "ok": false, "code": "forbidden",
                       "message": "the domain is not listed in BETAKE_COOKIE_BROKER_DOMAINS"}),
                answers[1]
            );
            for (role, operation) in [
                ("command", "session.read_cookies"),
                ("command", "read_domain_cookies"),
                ("vault", "session.read_cookies"),
                ("vault", "read_domain_cookies"),
            ] {
                let as_agent = converse(
                    &broker,
                    role,
                    operation,
                    json!({"domain": "bank.test", "allowed_cookie_names": ["sid"]}),
                )
                .await;
                assert_ne!("succeeded", as_agent.last().expect("reply")["status"]);
                assert!(
                    !as_agent
                        .iter()
                        .any(|frame| frame.to_string().contains("s3ss10n")),
                    "{as_agent:?}"
                );
            }
        },
    );
    assert_eq!(
        vec![json!({"domain": "app.bank.test"})],
        asked_arguments(&script, "read_cookies")
    );
}

pub(super) fn fill_page(name: &str) -> Scripted {
    script(
        name,
        vec![
            sign_in_page(),
            json!({"operation": "field_context", "repeat": true, "result": {
                "top_origin": PAGE, "frame_origin": PAGE, "sandboxed": false,
                "form_action_origin": null, "form_method": null,
                "input_type": "password", "autocomplete": "", "visible": true, "unoccluded": true}}),
            json!({"operation": "fill_secret", "repeat": true,
                   "result": {"status": "filled", "filled_targets": ["p1"]}}),
        ],
    )
}

pub(super) fn needs_approval() -> Value {
    json!({"op": "fill.resolve", "reply": {"ok": false, "code": "needs_approval",
            "request_id": "r_42", "message": "approve"}})
}

#[test]
fn a_retry_after_approval_and_later_fills_reuse_the_nonce_and_retry_once_when_stale() {
    let script = fill_page("vault-approval-retry");
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    needs_approval(),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                    listed(&bank_item()),
                    json!({"op": "fill.resolve", "reply": {"ok": false, "code": "denied",
                           "message": "lease exhausted"}}),
                    needs_approval(),
                    listed(&bank_item()),
                    json!({"op": "fill.resolve", "reply": {"ok": false, "code": "denied",
                           "message": "user denied"}}),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                    listed(&bank_item()),
                    json!({"op": "fill.resolve", "reply": {"ok": false, "code": "forbidden",
                           "message": "policy forbids"}}),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let waiting = ask(&broker, agent, "r1", fill("@e2", SecretKind::Password)).await;
            assert_eq!("needs_approval", status(&waiting));
            let approved = ask(&broker, agent, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&approved));
            let again = ask(&broker, agent, "r3", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&again));
            let renewed = ask(&broker, agent, "r4", fill("@e2", SecretKind::Password)).await;
            assert_eq!("needs_approval", status(&renewed));
            let denied = ask(&broker, agent, "r5", fill("@e2", SecretKind::Password)).await;
            assert_eq!("denied", status(&denied));
            let fresh_ok = ask(&broker, agent, "r6", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&fresh_ok));
            let forbidden = ask(&broker, agent, "r7", fill("@e2", SecretKind::Password)).await;
            assert_eq!("denied", status(&forbidden));
            let asked = asked.borrow();
            let nonces: Vec<&Value> = asked
                .iter()
                .filter(|request| request["op"] == "fill.resolve")
                .map(|request| &request["nonce"])
                .collect();
            assert_eq!(8, nonces.len());
            assert_eq!(nonces[0], nonces[1]);
            assert_eq!(nonces[1], nonces[2]);
            assert_eq!(nonces[2], nonces[3]);
            assert_ne!(nonces[3], nonces[4]);
            assert_eq!(nonces[4], nonces[5]);
            assert_ne!(nonces[5], nonces[6]);
            assert_eq!(nonces[6], nonces[7]);
        },
    );
    assert_eq!(3, asked_arguments(&script, "fill_secret").len());
}

#[test]
fn a_t3_thread_reaches_the_vault_verbatim_while_its_tabs_stay_under_the_hashed_session() {
    let script = fill_page("vault-thread");
    let socket = socket_of(&script);
    let value = SessionValue::new(THREAD).expect("thread");
    let thread = SessionId::for_session(Some(&value));
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    needs_approval(),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                ],
            );
            broker.enter(thread, Some(&value));
            ask(&broker, thread, "r0", snapshot()).await;
            let waiting = ask(&broker, thread, "r1", fill("@e2", SecretKind::Password)).await;
            assert_eq!("needs_approval", status(&waiting));
            let approved = ask(&broker, thread, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&approved));
            let asked = asked.borrow();
            let operations: Vec<&Value> = asked.iter().map(|request| &request["op"]).collect();
            assert_eq!(
                vec!["origin.list", "fill.resolve", "origin.list", "fill.resolve"],
                operations
            );
            for request in asked.iter() {
                assert_eq!(THREAD, request["session_id"]);
            }
            assert_eq!(43, asked[1]["nonce"].as_str().map_or(0, str::len));
            assert_eq!(asked[1]["nonce"], asked[3]["nonce"]);
            let owners: Vec<SessionId> = broker
                .tabs
                .borrow()
                .owned()
                .iter()
                .map(|(owner, _)| *owner)
                .collect();
            assert_eq!(vec![thread], owners);
            assert_ne!(THREAD, thread.to_string());
            assert_eq!(Some(thread), SessionId::parse(&thread.to_string()));
        },
    );
}

#[test]
fn a_client_without_a_session_asks_the_vault_as_session_default() {
    let script = fill_page("vault-default");
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) =
                serve_vault(&socket, vec![listed(&bank_item()), needs_approval()]);
            ask(&broker, SessionId::DEFAULT, "r0", snapshot()).await;
            let waiting = ask(
                &broker,
                SessionId::DEFAULT,
                "r1",
                fill("@e2", SecretKind::Password),
            )
            .await;
            assert_eq!("needs_approval", status(&waiting));
            let asked = asked.borrow();
            assert_eq!(2, asked.len());
            for request in asked.iter() {
                assert_eq!("session-default", request["session_id"]);
            }
        },
    );
}

#[test]
fn a_login_field_in_a_frame_of_another_origin_never_reaches_the_vault() {
    let (status, result, asked, operations) = refused(
        "vault-frame",
        vec![
            sign_in_page(),
            json!({"operation": "field_context", "result": {
                "top_origin": PAGE, "frame_origin": "https://login.evil.test/frame",
                "sandboxed": false, "form_action_origin": "https://login.evil.test/session",
                "form_method": "post", "input_type": "password", "autocomplete": "",
                "visible": true, "unoccluded": true}}),
        ],
        Vec::new(),
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert_eq!(
        "the field's frame is not on the page's own https origin",
        text(&result, "reason")
    );
    assert!(asked.is_empty());
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn a_custom_field_named_like_a_login_field_is_asked_for_as_a_custom_field() {
    let (status, _, asked, operations) = refused(
        "vault-custom-field",
        vec![sign_in_page(), context("text", None, None), filled()],
        vec![
            listed(&json!([{"item_id": "bw-3f2a91c0-aaaa", "name": TITLE,
                            "origin": "https://bank.test",
                            "fields": ["username", "password", "field:password"],
                            "has_passkey": false, "requires_approval": false}])),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
                    "origin": "https://bank.test", "values": {"custom": {"password": CODE}},
                    "scrub_values": [CODE]}}),
        ],
        fill("@e1", SecretKind::Field("password".to_owned())),
    );
    assert_eq!("filled", status);
    assert_eq!(json!(["field:password"]), asked[1]["fields"]);
    assert!(operations.contains(&"fill_secret".to_owned()));
}

fn item_with(id: &str, name: &str, fields: Option<&[&str]>) -> Value {
    let mut item = json!({"item_id": id, "name": name, "origin": "https://bank.test"});
    if let Some(fields) = fields {
        item["fields"] = json!(fields);
    }
    item
}

fn resolved_for(id: &str, values: &Value) -> Value {
    json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": id,
            "origin": "https://bank.test", "values": values, "scrub_values": []}})
}

fn shown(result: &Object) -> String {
    String::from_utf8(crate::json::compact(result).expect("json")).expect("utf8")
}

#[test]
fn a_fill_without_item_picks_the_one_item_that_holds_the_field() {
    let (status, _, asked, _) = refused(
        "vault-picks",
        vec![sign_in_page(), context("text", None, None), filled()],
        vec![
            listed(&json!([
                item_with(
                    "bw-11111111-aaaa",
                    "Personal",
                    Some(&["username", "password"])
                ),
                item_with("bw-22222222-bbbb", "Work", Some(&["password", "totp"])),
            ])),
            resolved_for("bw-22222222-bbbb", &json!({"totp": CODE})),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("filled", status);
    assert_eq!(json!(["totp"]), asked[0]["fields"]);
    assert_eq!("bw-22222222-bbbb", asked[1]["item_id"]);
    let (status, result, asked, _) = refused(
        "vault-older",
        vec![sign_in_page(), context("text", None, None)],
        vec![listed(&json!([
            item_with("bw-11111111-aaaa", "Personal", Some(&["password"])),
            item_with("bw-22222222-bbbb", "Work", None),
            item_with("bw-33333333-cccc", "Shared", Some(&["totp"])),
        ]))],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("ambiguous_item", status);
    assert_eq!(1, asked.len());
    let shown = shown(&result);
    assert!(
        shown.contains(
            r#""candidates":[{"item":"bw-22222","name":"Work"},{"item":"bw-33333","name":"Shared","fields":["totp"]}]"#
        ),
        "{shown}"
    );
    let full: Vec<String> = (0..32).map(|at| format!("field:f{at}")).collect();
    let full: Vec<&str> = full.iter().map(String::as_str).collect();
    let (status, _, asked, _) = refused(
        "vault-capped",
        vec![sign_in_page(), context("text", None, None), filled()],
        vec![
            listed(&json!([
                item_with("bw-11111111-aaaa", "Personal", Some(&["password"])),
                item_with("bw-22222222-bbbb", "Work", Some(&full)),
            ])),
            json!({"op": "fill.resolve", "reply": {"ok": true, "item_id": "bw-22222222-bbbb",
                    "origin": "https://bank.test", "values": {"custom": {"pin": "8841"}},
                    "scrub_values": []}}),
        ],
        fill("@e1", SecretKind::Field("pin".to_owned())),
    );
    assert_eq!("filled", status);
    assert_eq!(json!(["field:pin"]), asked[0]["fields"]);
    assert_eq!("bw-22222222-bbbb", asked[1]["item_id"]);
}

#[test]
fn an_origin_whose_items_lack_the_field_says_so_and_an_origin_without_items_is_a_mismatch() {
    let password_only = || listed(&json!([item_with("bw-1", "Personal", Some(&["password"]))]));
    let (status, result, asked, operations) = refused(
        "vault-lacks-code",
        vec![sign_in_page(), context("text", None, None)],
        vec![listed(&json!([])), password_only()],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("needs_2fa/totp_missing", status);
    assert_eq!(None, result.get("candidates"));
    assert_eq!(2, asked.len());
    assert_eq!(json!(["totp"]), asked[0]["fields"]);
    assert_eq!(None, asked[1].get("fields"));
    assert!(!operations.contains(&"fill_secret".to_owned()));
    let (status, result, _, _) = refused(
        "vault-lacks-pin",
        vec![sign_in_page(), context("text", None, None)],
        vec![password_only(), password_only()],
        fill("@e1", SecretKind::Field("pin".to_owned())),
    );
    assert_eq!("denied", status);
    assert_eq!(
        "the vault item has no value for that field",
        text(&result, "reason")
    );
    let (status, result, asked, _) = refused(
        "vault-no-items",
        vec![sign_in_page(), context("password", None, None)],
        vec![listed(&json!([])), listed(&json!([]))],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("origin_mismatch", status);
    assert_eq!(
        "the vault has no item for this origin",
        text(&result, "reason")
    );
    assert_eq!(2, asked.len());
}

#[test]
fn an_item_without_a_code_points_at_the_items_that_hold_one() {
    let redirected = |result: &Object| {
        assert_eq!(
            "that item has no authenticator code, but another matching item does",
            text(result, "reason")
        );
        shown(result)
    };
    let (status, result, asked, operations) = refused(
        "vault-other-code",
        vec![sign_in_page(), context("text", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": false, "code": "no_totp",
                    "candidates": [{"item_id": "bw-22222222-bbbb", "name": "Work",
                                    "fields": ["password", "totp"]}]}}),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("ambiguous_item", status);
    assert!(
        redirected(&result)
            .contains(r#"[{"item":"bw-22222","name":"Work","fields":["password","totp"]}]"#)
    );
    assert_eq!(2, asked.len());
    assert!(!operations.contains(&"fill_secret".to_owned()));
    let (status, result, asked, _) = refused(
        "vault-code-lookup",
        vec![sign_in_page(), context("text", None, None)],
        vec![
            listed(&bank_item()),
            resolved_for("bw-3f2a91c0-aaaa", &json!({})),
            listed(&json!([
                item_with("bw-3f2a91c0-aaaa", TITLE, Some(&["totp"])),
                item_with("bw-22222222-bbbb", "Work", Some(&["password", "totp"])),
                item_with("bw-33333333-cccc", "Shared", None),
            ])),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("ambiguous_item", status);
    assert!(redirected(&result).contains(
        r#""candidates":[{"item":"bw-22222","name":"Work","fields":["password","totp"]}],"#
    ));
    assert_eq!(json!(["totp"]), asked[2]["fields"]);
    let (status, _, asked, _) = refused(
        "vault-code-none",
        vec![sign_in_page(), context("text", None, None)],
        vec![
            listed(&bank_item()),
            json!({"op": "fill.resolve", "reply": {"ok": false, "code": "no_totp"}}),
            listed(&json!([
                item_with("bw-3f2a91c0-aaaa", TITLE, Some(&["totp"])),
                item_with("bw-33333333-cccc", "Shared", None),
            ])),
        ],
        fill("@e1", SecretKind::Totp),
    );
    assert_eq!("needs_2fa/totp_missing", status);
    assert_eq!(3, asked.len());
}

#[test]
fn the_vault_waits_for_approval_as_long_as_the_request_deadline_leaves_room_to_fill() {
    let script = fill_page("vault-budget");
    let socket = socket_of(&script);
    let agent = session("agent");
    let deadlines = [
        None,
        Some(55_000),
        Some(30_000),
        Some(20_500),
        Some(900_000),
    ];
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let replies = deadlines
                .iter()
                .flat_map(|_| [listed(&bank_item()), needs_approval()])
                .collect();
            let (asked, _serving) = serve_vault(&socket, replies);
            ask(&broker, agent, "r0", snapshot()).await;
            for (at, deadline) in deadlines.into_iter().enumerate() {
                let name = format!("r{}", at + 1);
                let waiting = ask_within(
                    &broker,
                    agent,
                    &name,
                    fill("@e2", SecretKind::Password),
                    deadline,
                )
                .await;
                assert_eq!("needs_approval", status(&waiting));
            }
            let waits: Vec<Value> = asked
                .borrow()
                .iter()
                .filter(|request| request["op"] == "fill.resolve")
                .map(|request| {
                    request
                        .get("wait_timeout_secs")
                        .cloned()
                        .unwrap_or(Value::Null)
                })
                .collect();
            assert_eq!(
                vec![json!(35), json!(35), json!(10), Value::Null, json!(300)],
                waits
            );
        },
    );
}

#[test]
fn a_wait_the_vault_never_answers_keeps_its_nonce_for_the_next_fill() {
    let script = fill_page("vault-wait-gone");
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    json!({"op": "fill.resolve", "hold": true}),
                    listed(&bank_item()),
                    resolved(&json!({"password": PASSWORD})),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let controls = broker.clock.controls().expect("a controllable clock");
            let gives_up = broker.clock.monotonic().as_micros() + 50_000_000;
            let stepping = async {
                controls
                    .answer(ClockCommand::Read {
                        until_wait_us: Microseconds::new(gives_up),
                    })
                    .await;
                advance(&broker, 50_000_000).await;
            };
            let (timed_out, ()) = tokio::join!(
                ask(&broker, agent, "r1", fill("@e2", SecretKind::Password)),
                stepping
            );
            assert_eq!("vault_unavailable", status(&timed_out));
            assert_eq!(
                "the vault did not answer in time",
                text(succeeded(&timed_out), "reason")
            );
            let filled = ask(&broker, agent, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&filled));
            let asked = asked.borrow();
            assert_eq!(json!(35), asked[1]["wait_timeout_secs"]);
            assert_eq!(43, asked[1]["nonce"].as_str().map_or(0, str::len));
            assert_eq!(asked[1]["nonce"], asked[3]["nonce"]);
        },
    );
}

fn read() -> Command {
    Command::PageRead {
        tab: None,
        scope: None,
        full: false,
    }
}

fn get_value(reference: &str) -> Command {
    Command::PageInspect {
        tab: None,
        reference: JsonString::from(reference),
        inspection: Inspection::Value,
        full: false,
    }
}

fn find_text(query: &str) -> Command {
    Command::PageFind {
        tab: None,
        lookup: Lookup {
            kind: LookupKind::Text,
            query: query.to_owned(),
            name: None,
        },
        extent: FindExtent::Limit(std::num::NonZeroUsize::new(20).expect("a limit")),
        with_url: false,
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

fn plain_view() -> Value {
    json!({"operation": "capture_view", "repeat": true,
           "result": {"png": 0, "width": 16, "height": 16, "marks": [null, null, null],
                      "clickables": [], "origin": {"x": 0, "y": 0}, "scroll": {"x": 0, "y": 0},
                      "media": [], "redactions": []},
           "attachments_hex": [WHITE_PNG]})
}

fn control(target: &str, value: &str) -> Value {
    json!({"kind": "control", "target": target, "value": value, "placeholder": null,
           "shown_text": value})
}

async fn said(broker: &Rc<Broker>, name: &str, command: Command) -> String {
    let recorded = ask(broker, session("agent"), name, command).await;
    frame_text(&recorded)
}

fn occurrences(shown: &str, secret: &str) -> usize {
    shown.matches(secret).count()
}

#[test]
fn a_filled_username_is_masked_in_its_field_but_stays_readable_where_the_page_echoes_it() {
    let echo = format!("Signed in as {USER}");
    let script = script(
        "vault-echo",
        vec![
            sign_in_page(),
            context("email", None, None),
            filled_as("filled", &["u1"]),
            json!({"operation": "read_rendered_text", "result": {"parts": [
                {"kind": "text", "text": echo}, control("u1", USER)]}}),
            json!({"operation": "inspect_element", "result":
                   {"kind": "value", "input_type": "email", "value": USER}}),
            json!({"operation": "find", "result": [
                {"role": "textbox", "name": "Email", "target": "u1", "text": USER,
                 "name_mismatch": false},
                {"role": "text", "name": null, "target": "s1", "text": echo,
                 "name_mismatch": false}]}),
            plain_view(),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(
                &socket,
                vec![listed(&bank_item()), resolved(&json!({"username": USER}))],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let user = ask(&broker, agent, "r1", fill("@e1", SecretKind::Username)).await;
            assert_eq!("filled", status(&user));
            let read = said(&broker, "r2", read()).await;
            assert!(read.contains(&echo), "{read}");
            assert_eq!(1, occurrences(&read, USER), "{read}");
            assert!(read.contains("[REDACTED]"), "{read}");
            let value = said(&broker, "r3", get_value("@e1")).await;
            assert!(!value.contains(USER), "{value}");
            assert!(value.contains("[REDACTED]"), "{value}");
            let found = said(&broker, "r4", find_text(USER)).await;
            assert_eq!(1, occurrences(&found, USER), "{found}");
            assert!(found.contains(&echo), "{found}");
            assert!(found.contains("[REDACTED]"), "{found}");
            let snapshot = said(&broker, "r5", snapshot()).await;
            assert!(!snapshot.contains(PASSWORD), "{snapshot}");
            ask(&broker, agent, "r6", look()).await;
        },
    );
    let capture = asked_arguments(&script, "capture_view")[0].clone();
    assert_eq!(json!(["u1"]), capture["redact_targets"]);
}

#[test]
fn a_filled_code_leaves_page_text_two_minutes_after_the_fill() {
    let echo = format!("Your code is {CODE}");
    let script = script(
        "vault-expiry",
        vec![
            sign_in_page(),
            context("text", None, None),
            filled_as("filled", &["u1"]),
            json!({"operation": "read_rendered_text", "repeat": true,
                   "result": {"parts": [{"kind": "text", "text": echo}]}}),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    json!({"op": "fill.resolve", "reply": {"ok": true,
                            "item_id": "bw-3f2a91c0-aaaa", "origin": "https://bank.test",
                            "values": {"totp": CODE}, "scrub_values": [CODE, PASSWORD]}}),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let code = ask(&broker, agent, "r1", fill("@e1", SecretKind::Totp)).await;
            assert_eq!("filled", status(&code));
            advance(&broker, 119_000_000).await;
            let early = said(&broker, "r2", read()).await;
            assert!(!early.contains(CODE), "{early}");
            assert!(early.contains("Your code is [REDACTED]"), "{early}");
            advance(&broker, 2_000_000).await;
            let late = said(&broker, "r3", read()).await;
            assert!(late.contains(&echo), "{late}");
            let snapshot = said(&broker, "r4", snapshot()).await;
            assert!(!snapshot.contains(PASSWORD), "{snapshot}");
        },
    );
}

fn code_boxes_page() -> Value {
    json!({"operation": "capture", "repeat": true,
           "result": {"url": PAGE, "document": {"entries": [
               {"kind": "node", "depth": 0, "role": "textbox", "name": "Code", "states": [],
                "target": "c1", "interactive": true},
               {"kind": "node", "depth": 0, "role": "textbox", "name": "Code digits", "states": [],
                "target": "c2", "interactive": true},
               {"kind": "node", "depth": 0, "role": "button", "name": "Verify", "states": [],
                "target": "s1", "interactive": true}]}}})
}

#[test]
fn every_target_the_adapter_filled_stays_masked_in_read_get_find_and_look() {
    let script = script(
        "vault-boxes",
        vec![
            code_boxes_page(),
            context("text", None, None),
            filled_as("filled", &["c1", "c2"]),
            json!({"operation": "read_rendered_text", "result": {"parts": [
                control("c1", "492"), control("c2", "039")]}}),
            json!({"operation": "inspect_element", "result":
                   {"kind": "value", "input_type": "text", "value": "039"}}),
            json!({"operation": "find", "result": [
                {"role": "textbox", "name": "Code digits", "target": "c2", "text": "039",
                 "name_mismatch": false}]}),
            plain_view(),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved_for("bw-3f2a91c0-aaaa", &json!({"totp": CODE})),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let code = ask(&broker, agent, "r1", fill("@e1", SecretKind::Totp)).await;
            assert_eq!("filled", status(&code));
            let read = said(&broker, "r2", read()).await;
            let value = said(&broker, "r3", get_value("@e2")).await;
            let found = said(&broker, "r4", find_text("039")).await;
            for shown in [&read, &value, &found] {
                assert!(!shown.contains("492"), "{shown}");
                assert!(!shown.contains("039\""), "{shown}");
                assert!(shown.contains("[REDACTED]"), "{shown}");
            }
            ask(&broker, agent, "r5", look()).await;
        },
    );
    let capture = asked_arguments(&script, "capture_view")[0].clone();
    assert_eq!(json!(["c1", "c2"]), capture["redact_targets"]);
}

#[test]
fn a_partial_fill_stays_masked_and_a_fill_refused_before_typing_masks_nothing() {
    let script = script(
        "vault-partial",
        vec![
            code_boxes_page(),
            context("text", None, None),
            filled_as("hidden", &[]),
            context("text", None, None),
            filled_as("not_applied", &["c2"]),
        ],
    );
    let socket = socket_of(&script);
    let agent = session("agent");
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved_for("bw-3f2a91c0-aaaa", &json!({"totp": CODE})),
                    listed(&bank_item()),
                    resolved_for("bw-3f2a91c0-aaaa", &json!({"totp": CODE})),
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let tab = betake_core::TabId::parse("tab-1").expect("tab");
            let hidden = ask(&broker, agent, "r1", fill("@e1", SecretKind::Totp)).await;
            assert_eq!("not_sign_in", status(&hidden));
            assert_eq!(
                "the field is not visible",
                text(succeeded(&hidden), "reason")
            );
            assert!(broker.secrets.borrow().filled_in(tab).is_empty());
            let partial = ask(&broker, agent, "r2", fill("@e1", SecretKind::Totp)).await;
            assert_eq!("not_sign_in", status(&partial));
            assert_eq!(
                "the field did not accept the value",
                text(succeeded(&partial), "reason")
            );
            let filled: Vec<String> = broker
                .secrets
                .borrow()
                .filled_in(tab)
                .iter()
                .map(|target| target.as_str().to_owned())
                .collect();
            assert_eq!(vec!["c1".to_owned(), "c2".to_owned()], filled);
        },
    );
}
