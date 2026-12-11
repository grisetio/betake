use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use betake_core::Inspection;
use betake_core::actions::Imaging;
use betake_core::credentials::{OriginPolicy, SecretKind, SignIn, SignInGoal};
use betake_core::{Command, SessionId, SessionValue};
use betake_protocol::{JsonString, Object};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

use super::VaultSettings;
use crate::broker::Broker;
use crate::requests::Recorded;
use crate::tasks::Tasks;
use crate::workspace::tests::{
    Scripted, advance, ask, created, failed, scenario_vaulted, session, settle, succeeded, text,
};

const ABLE: [&str; 7] = [
    "core",
    "observe",
    "input",
    "view",
    "credentials",
    "passkeys",
    "cookies",
];
const WHITE_PNG: &str = "89504e470d0a1a0a0000000d4948445200000010000000100802000000909168360000001449444154789c63f84f226018d530aa61f86a0000afadfd1fbd3c47f10000000049454e44ae426082";
const USER: &str = "alice@bank.test";
const PASSWORD: &str = "c0rrect horse/battery";
const TITLE: &str = "Bank of Alice";
const CODE: &str = "492039";
const PAGE: &str = "https://bank.test/login";
const THREAD: &str = "f3dd9ece-5186-45f3-b5ac-bbce00a983cf";

type Asked = Rc<RefCell<Vec<Value>>>;

fn script(name: &str, replies: Vec<Value>) -> Scripted {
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
        json!({"operation": "stop", "result": null}),
    ]);
    Scripted::able(name, &ABLE, &Value::Array(all))
}

fn settings(socket: PathBuf) -> VaultSettings {
    VaultSettings {
        socket: Some(socket),
        policy: OriginPolicy::default(),
        autosubmit_ms: 2_000,
        cookie_domains: vec!["bank.test".to_owned()],
        ..VaultSettings::absent()
    }
}

fn socket_of(script: &Scripted) -> PathBuf {
    script.directory().join("vault.sock")
}

fn serve_vault(path: &Path, replies: Vec<Value>) -> (Asked, Tasks) {
    let asked: Asked = Rc::new(RefCell::new(Vec::new()));
    let listener = UnixListener::bind(path).expect("vault socket");
    let seen = Rc::clone(&asked);
    let serving = Tasks::default();
    serving.spawn(async move {
        let mut replies = replies;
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
            let mut reply = replies.remove(at)["reply"].clone();
            reply["v"] = json!(1);
            reply["id"] = request["id"].clone();
            let mut written = reply.to_string().into_bytes();
            written.push(b'\n');
            let _ = write.write_all(&written).await;
        }
    });
    (asked, serving)
}

fn listed(items: &Value) -> Value {
    json!({"op": "list_for_origin", "reply": {"ok": true, "items": items}})
}

fn bank_item() -> Value {
    json!([{"item_id": "bw-3f2a91c0-aaaa", "name": TITLE, "origin": "https://bank.test",
            "fields": ["username", "password", "totp"], "has_passkey": false,
            "requires_approval": false}])
}

fn resolved(values: &Value) -> Value {
    json!({"op": "resolve_fill", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
            "origin": "https://bank.test", "values": values,
            "scrub_values": [USER, PASSWORD]}})
}

fn context(input_type: &str, action: Option<&str>, method: Option<&str>) -> Value {
    json!({"operation": "field_context", "result": {
        "top_origin": PAGE, "frame_origin": PAGE, "sandboxed": false,
        "form_action_origin": action, "form_method": method,
        "input_type": input_type, "autocomplete": "", "visible": true, "unoccluded": true}})
}

fn form(username: Option<&str>, password: Option<&str>, totp: Option<&str>) -> Value {
    json!({"operation": "sign_in_form", "result": {
        "username": username, "password": password, "totp": totp,
        "submit": "s1", "challenge": null}})
}

fn url(at: &str) -> Value {
    json!({"operation": "get_url", "result": at})
}

fn filled() -> Value {
    json!({"operation": "fill_secret", "result": "filled"})
}

fn login(item: Option<&str>) -> Command {
    Command::PageSignIn {
        tab: None,
        sign_in: SignIn {
            goal: SignInGoal::Login,
            item: item.map(str::to_owned),
            purpose: None,
        },
    }
}

fn fill(reference: &str, secret: SecretKind) -> Command {
    Command::PageSignIn {
        tab: None,
        sign_in: SignIn {
            goal: SignInGoal::Fill {
                reference: JsonString::from(reference),
                secret,
            },
            item: None,
            purpose: Some("pay the invoice".to_owned()),
        },
    }
}

fn snapshot() -> Command {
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

fn frame_text(recorded: &Recorded) -> String {
    String::from_utf8_lossy(&recorded.frame).into_owned()
}

fn status(recorded: &Recorded) -> String {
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

fn asked_operations(script: &Scripted) -> Vec<String> {
    script
        .asked()
        .iter()
        .filter_map(|request| request[0].as_str().map(str::to_owned))
        .collect()
}

fn asked_arguments(script: &Scripted, operation: &str) -> Vec<Value> {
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
fn login_fills_username_and_password_submits_and_reports_signed_in_without_values() {
    let script = script(
        "vault-login",
        vec![
            url(PAGE),
            form(Some("u1"), Some("p1"), None),
            context("password", Some("https://bank.test/session"), Some("post")),
            filled(),
            filled(),
            json!({"operation": "click", "result": null}),
            url("https://bank.test/home"),
            form(None, None, None),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved(&json!({"username": USER, "password": PASSWORD})),
                ],
            );
            let recorded = run_with_clock(&broker, "r1", login(None), 2).await;
            assert_eq!("signed_in", status(&recorded));
            assert_no_secrets(&frame_text(&recorded));
            let asked = asked.borrow();
            assert_eq!(2, asked.len());
            assert_eq!("list_for_origin", asked[0]["op"]);
            assert_eq!("https://bank.test", asked[0]["origin"]);
            assert_eq!("resolve_fill", asked[1]["op"]);
            assert_eq!(json!(["username", "password"]), asked[1]["fields"]);
            assert_eq!("https://bank.test", asked[1]["form_action_origin"]);
            assert_eq!("sign in on https://bank.test", asked[1]["purpose"]);
            assert_eq!("tab-1", asked[1]["tab_id"]);
            assert_eq!(43, asked[1]["nonce"].as_str().map_or(0, str::len));
        },
    );
    let fills = asked_arguments(&script, "fill_secret");
    assert_eq!(2, fills.len());
    assert_eq!(json!(false), fills[0]["password"]);
    assert_eq!(json!(true), fills[1]["password"]);
    assert_eq!(json!("p1"), fills[1]["target"]);
    assert_eq!(
        json!({"top_origin": "https://bank.test", "frame_origin": "https://bank.test",
               "form_action_origin": "https://bank.test"}),
        fills[1]["origins"]
    );
    assert_eq!(json!("s1"), asked_arguments(&script, "click")[0]["target"]);
}

#[test]
fn a_password_step_without_a_username_field_fills_only_the_password_and_submits() {
    let script = script(
        "vault-password-step",
        vec![
            url(PAGE),
            form(None, Some("p1"), None),
            context("password", Some("https://bank.test/session"), Some("post")),
            filled(),
            json!({"operation": "click", "result": null}),
            url("https://bank.test/home"),
            form(None, None, None),
        ],
    );
    let socket = socket_of(&script);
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
            let recorded = run_with_clock(&broker, "r1", login(None), 2).await;
            assert_eq!("signed_in", status(&recorded));
            assert_no_secrets(&frame_text(&recorded));
            assert_eq!(json!(["password"]), asked.borrow()[1]["fields"]);
        },
    );
    let fills = asked_arguments(&script, "fill_secret");
    assert_eq!(1, fills.len());
    assert_eq!(json!("p1"), fills[0]["target"]);
    assert_eq!(json!(true), fills[0]["password"]);
    assert_eq!(json!("s1"), asked_arguments(&script, "click")[0]["target"]);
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
    assert_eq!("origin_mismatch", status);
    assert_eq!("the form submits with GET", text(&result, "reason"));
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
            json!({"op": "resolve_fill", "reply": {"ok": false, "code": "needs_approval",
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
            json!({"op": "resolve_fill", "reply": {"ok": false, "code": "denied",
                    "message": "the user said no"}}),
        ],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("denied", status);
    assert!(!operations.contains(&"fill_secret".to_owned()));
}

#[test]
fn several_items_without_item_are_ambiguous_and_list_short_ids_only() {
    let (status, result, asked, _) = refused(
        "vault-ambiguous",
        vec![sign_in_page(), context("password", None, None)],
        vec![listed(&json!([
            {"item_id": "bw-11111111-aaaa", "name": "Personal", "origin": "https://bank.test",
             "fields": ["password"], "has_passkey": false, "requires_approval": false},
            {"item_id": "bw-22222222-bbbb", "name": TITLE, "origin": "https://bank.test",
             "fields": ["password"], "has_passkey": false, "requires_approval": false}]))],
        fill("@e2", SecretKind::Password),
    );
    assert_eq!("ambiguous_item", status);
    let shown = String::from_utf8(crate::json::compact(&result).expect("json")).expect("utf8");
    assert!(
        shown.contains("\"candidates\":[\"bw-11111\",\"bw-22222\"]"),
        "{shown}"
    );
    assert!(!shown.contains("Personal"));
    assert_eq!(1, asked.len());
}

#[test]
fn a_page_that_keeps_its_password_field_gets_cleared_and_autosubmit_failed() {
    let (status, _, _, operations) = refused(
        "vault-autosubmit",
        vec![
            url(PAGE),
            sign_in_page(),
            form(Some("u1"), Some("p1"), None),
            context("password", None, None),
            filled(),
            filled(),
            json!({"operation": "click", "result": null}),
            json!({"operation": "get_url", "result": PAGE, "repeat": true}),
            json!({"operation": "sign_in_form", "repeat": true, "result": {
                "username": "u1", "password": "p1", "totp": null,
                "submit": "s1", "challenge": null}}),
            json!({"operation": "fill", "result": null, "repeat": true}),
        ],
        vec![
            listed(&bank_item()),
            resolved(&json!({"username": USER, "password": PASSWORD})),
        ],
        login(None),
    );
    assert_eq!("autosubmit_failed", status);
    let cleared = operations
        .iter()
        .filter(|operation| *operation == "fill")
        .count();
    assert_eq!(2, cleared);
}

#[test]
fn a_two_step_login_fills_the_totp_field_with_a_fresh_code() {
    let (status, _, asked, _) = refused(
        "vault-totp",
        vec![
            url(PAGE),
            sign_in_page(),
            form(Some("u1"), Some("p1"), None),
            context("password", None, None),
            filled(),
            filled(),
            json!({"operation": "click", "result": null}),
            url(PAGE),
            form(None, None, Some("c1")),
            context("text", None, None),
            filled(),
            json!({"operation": "click", "result": null}),
            url("https://bank.test/home"),
            form(None, None, None),
        ],
        vec![
            listed(&bank_item()),
            resolved(&json!({"username": USER, "password": PASSWORD})),
            json!({"op": "resolve_fill", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
                    "origin": "https://bank.test", "values": {"totp": CODE}, "scrub_values": [CODE]}}),
        ],
        login(None),
    );
    assert_eq!("signed_in", status);
    assert_eq!(3, asked.len());
    assert_eq!(json!(["totp"]), asked[2]["fields"]);
}

#[test]
fn a_passkey_login_presents_the_vault_credential_and_never_returns_it() {
    let key = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg";
    let (status, _, asked, operations) = refused(
        "vault-passkey",
        vec![
            url(PAGE),
            sign_in_page(),
            json!({"operation": "sign_in_form", "result": {
                "username": null, "password": null, "totp": null,
                "submit": "s1", "challenge": null}}),
            json!({"operation": "present_passkey", "result": true}),
        ],
        vec![
            listed(
                &json!([{"item_id": "bw-passkey-1", "name": TITLE, "origin": "https://bank.test",
                            "fields": [], "has_passkey": true, "requires_approval": false}]),
            ),
            json!({"op": "resolve_passkey", "reply": {"ok": true,
                    "credential_id_b64url": "Y3JlZA", "rp_id": "bank.test",
                    "user_handle_b64url": "dXNlcg", "private_key_pkcs8_b64url": key,
                    "sign_count": 4}}),
        ],
        login(None),
    );
    assert_eq!("signed_in", status);
    assert_eq!("resolve_passkey", asked[1]["op"]);
    assert_eq!("bank.test", asked[1]["rp_id"]);
    assert!(operations.contains(&"present_passkey".to_owned()));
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
                    r#"{"op":"read_domain_cookies","v":1,"id":"k1","domain":"app.bank.test","allowed_cookie_names":["sid","csrf"]}"#,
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
            for role in ["command", "vault"] {
                let as_agent = converse(
                    &broker,
                    role,
                    "read_domain_cookies",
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

fn fill_page(name: &str) -> Scripted {
    script(
        name,
        vec![
            sign_in_page(),
            json!({"operation": "field_context", "repeat": true, "result": {
                "top_origin": PAGE, "frame_origin": PAGE, "sandboxed": false,
                "form_action_origin": null, "form_method": null,
                "input_type": "password", "autocomplete": "", "visible": true, "unoccluded": true}}),
            json!({"operation": "fill_secret", "result": "filled", "repeat": true}),
        ],
    )
}

fn needs_approval() -> Value {
    json!({"op": "resolve_fill", "reply": {"ok": false, "code": "needs_approval",
            "request_id": "r_42", "message": "approve"}})
}

#[test]
fn a_retry_after_approval_reuses_the_pending_nonce_and_a_success_releases_it() {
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
                ],
            );
            ask(&broker, agent, "r0", snapshot()).await;
            let waiting = ask(&broker, agent, "r1", fill("@e2", SecretKind::Password)).await;
            assert_eq!("needs_approval", status(&waiting));
            let approved = ask(&broker, agent, "r2", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&approved));
            let again = ask(&broker, agent, "r3", fill("@e2", SecretKind::Password)).await;
            assert_eq!("filled", status(&again));
            let asked = asked.borrow();
            let nonces: Vec<&Value> = asked
                .iter()
                .filter(|request| request["op"] == "resolve_fill")
                .map(|request| &request["nonce"])
                .collect();
            assert_eq!(3, nonces.len());
            assert_eq!(nonces[0], nonces[1]);
            assert_ne!(nonces[1], nonces[2]);
        },
    );
    assert_eq!(2, asked_arguments(&script, "fill_secret").len());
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
                vec![
                    "list_for_origin",
                    "resolve_fill",
                    "list_for_origin",
                    "resolve_fill"
                ],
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
fn a_submit_that_fails_clears_the_filled_fields() {
    let script = script(
        "vault-submit-fails",
        vec![
            url(PAGE),
            form(Some("u1"), Some("p1"), None),
            context("password", Some("https://bank.test/session"), Some("post")),
            filled(),
            filled(),
            json!({"operation": "click", "error":
                   {"kind": "failed", "code": "not_found", "detail": "the button went away"}}),
            json!({"operation": "fill", "result": null, "repeat": true}),
        ],
    );
    let socket = socket_of(&script);
    scenario_vaulted(
        &script,
        (false, false, false),
        settings(socket.clone()),
        |broker| async move {
            let (_asked, _serving) = serve_vault(
                &socket,
                vec![
                    listed(&bank_item()),
                    resolved(&json!({"username": USER, "password": PASSWORD})),
                ],
            );
            let recorded = run_with_clock(&broker, "r1", login(None), 2).await;
            assert_eq!("not_found", failed(&recorded).0);
            assert_no_secrets(&frame_text(&recorded));
        },
    );
    let cleared = asked_arguments(&script, "fill");
    assert_eq!(
        vec![json!("p1"), json!("u1")],
        cleared
            .iter()
            .map(|cleared| cleared["target"].clone())
            .collect::<Vec<_>>()
    );
    assert!(cleared.iter().all(|cleared| cleared["text"] == ""));
}

#[test]
fn a_login_field_in_a_frame_of_another_origin_never_reaches_the_vault() {
    let (status, result, asked, operations) = refused(
        "vault-frame",
        vec![
            url(PAGE),
            sign_in_page(),
            form(Some("u1"), Some("p1"), None),
            json!({"operation": "field_context", "result": {
                "top_origin": PAGE, "frame_origin": "https://login.evil.test/frame",
                "sandboxed": false, "form_action_origin": "https://login.evil.test/session",
                "form_method": "post", "input_type": "password", "autocomplete": "",
                "visible": true, "unoccluded": true}}),
        ],
        Vec::new(),
        login(None),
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
            json!({"op": "resolve_fill", "reply": {"ok": true, "item_id": "bw-3f2a91c0-aaaa",
                    "origin": "https://bank.test", "values": {"custom": {"password": CODE}},
                    "scrub_values": [CODE]}}),
        ],
        fill("@e1", SecretKind::Field("password".to_owned())),
    );
    assert_eq!("filled", status);
    assert_eq!(json!(["field:password"]), asked[1]["fields"]);
    assert!(operations.contains(&"fill_secret".to_owned()));
}
