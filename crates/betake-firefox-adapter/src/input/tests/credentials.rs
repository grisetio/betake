use betake_adapter_protocol::SecretText;
use betake_adapter_protocol::types::{
    CaptureOrigins, CaptureSecretResult, CaptureSecretStatus, CaptureSource, CaptureVia,
    FieldOrigins, SecretFillKind, SecretFillResult, SecretFillStatus,
};
use betake_firefox::scripts::{
    CAPTURE_CANDIDATES_SCRIPT, CAPTURE_READ_SCRIPT, CONNECTED_SOURCE, FIELD_CONTEXT_SCRIPT,
    GUARD_FORM_SCRIPT, OTP_BOX_SCRIPT, OTP_GROUP_SCRIPT, SECRET_MATCH_SCRIPT,
};

use super::*;

const ORIGIN: &str = "https://login.example";
const CODE: &str = "001234";

fn secret(kind: SecretFillKind) -> ops::FillSecret {
    ops::FillSecret {
        tab_id: tab("tab-1"),
        target: token(),
        origins: FieldOrigins {
            top_origin: ORIGIN.into(),
            frame_origin: ORIGIN.into(),
            form_action_origin: ORIGIN.into(),
        },
        kind,
        text: CODE.into(),
    }
}

fn marker(index: usize) -> Value {
    json!({"$element": format!("el-{index}"), "$document": "doc-1"})
}

fn fields(count: usize) -> Vec<ElementTarget> {
    (1..=count)
        .map(|i| Target::new(0, "doc-1", format!("el-{i}")).token().unwrap())
        .collect()
}

fn context(method: &str, params: &Value, covered: Option<usize>) -> Option<Reply> {
    match method {
        "page_frames" => Some(Reply::Done(
            json!([{"frame": 0, "parent": null, "url": ORIGIN}]),
        )),
        "page_run" if params["source"] == FIELD_CONTEXT_SCRIPT => Some(content(json!({
            "document_origin": ORIGIN, "sandboxed": false, "has_form": false,
            "actions": [], "methods": [], "input_type": "password", "autocomplete": "",
            "visible": true, "unoccluded": !covered.is_some_and(|i| marker(i) == params["receiver"])
        }))),
        _ => None,
    }
}

fn capture(via: CaptureVia) -> ops::CaptureSecret {
    ops::CaptureSecret {
        tab_id: tab("tab-1"),
        target: token(),
        origins: CaptureOrigins {
            top_origin: ORIGIN.into(),
            frame_origin: ORIGIN.into(),
        },
        via,
    }
}

fn captured(
    status: CaptureSecretStatus,
    source: Option<CaptureSource>,
    text: Option<&str>,
) -> CaptureSecretResult {
    CaptureSecretResult {
        status,
        source,
        value: text.map(|text| SecretText::new(text.to_owned())),
    }
}

#[tokio::test]
async fn dom_capture_rechecks_the_element_and_never_returns_a_mask_or_a_refused_value() {
    local(async {
        for (text, masked, covered, status) in [
            (
                Some("  token\n"),
                false,
                false,
                CaptureSecretStatus::Captured,
            ),
            (None, false, false, CaptureSecretStatus::Empty),
            (Some(""), false, false, CaptureSecretStatus::Empty),
            (Some("sk-•••"), false, false, CaptureSecretStatus::Masked),
            (None, true, false, CaptureSecretStatus::Masked),
            (Some("private"), false, true, CaptureSecretStatus::Occluded),
        ] {
            let read = Cell::new(false);
            let mut harness = Harness::new(move |method, params| {
                if method == "page_run" && params["source"] == CAPTURE_READ_SCRIPT {
                    assert_eq!(params["arg"], json!({"via": "dom"}));
                    assert_eq!(params["receiver"], marker(1));
                    read.set(true);
                    return Some(content(
                        json!({"action": "dom", "masked": masked, "value": text}),
                    ));
                }
                context(method, params, (read.get() && covered).then_some(1))
            })
            .await;
            let (outcome, events) = harness.call(capture(CaptureVia::Dom)).await;
            assert_eq!(
                outcome,
                Ok(captured(
                    status,
                    (!covered).then_some(CaptureSource::Dom),
                    text.filter(|_| status == CaptureSecretStatus::Captured)
                ))
            );
            assert!(events.is_empty());
            assert_eq!(harness.sent("page_run").len(), 3);
            assert_eq!(harness.reads("revealRoute"), 1);
            assert!(harness.sent("input_capture_clipboard").is_empty());
        }
    })
    .await;
}

fn copy_button(method: &str, params: &Value) -> Option<Reply> {
    if method == "page_run" && params["source"] == CAPTURE_READ_SCRIPT {
        Some(content(
            json!({"action":"clipboard","masked":false,"value":null}),
        ))
    } else {
        context(method, params, None)
    }
}

#[tokio::test]
async fn clipboard_capture_uses_the_checked_native_click_and_never_rereads_the_button() {
    local(async {
        let mut clicks = Harness::new(|_, _| None).await;
        clicks
            .call(ops::Click {
                tab_id: tab("tab-1"),
                target: token(),
                point: None,
            })
            .await
            .0
            .unwrap();
        let click = &clicks.sent("input_run")[0];
        for (reply, status, expected) in [
            (
                json!({"ok":true,"text":"  token\n"}),
                CaptureSecretStatus::Captured,
                Some("  token\n"),
            ),
            (
                json!({"ok":true,"text":" \n "}),
                CaptureSecretStatus::Empty,
                None,
            ),
            (
                json!({"ok":true,"text":null}),
                CaptureSecretStatus::Empty,
                None,
            ),
            (
                json!({"ok":false,"not_headless":true}),
                CaptureSecretStatus::NotHeadless,
                None,
            ),
        ] {
            let mut harness = Harness::new(move |method, params| match method {
                "input_capture_clipboard" => Some(Reply::Done(reply.clone())),
                _ => copy_button(method, params),
            })
            .await;
            let (result, events) = harness.call(capture(CaptureVia::Auto)).await;
            assert_eq!(
                result,
                Ok(captured(status, Some(CaptureSource::Clipboard), expected))
            );
            assert_eq!(visible(&events), 1);
            assert_eq!(harness.sent("page_run").len(), 2);
            assert!(harness.sent("input_run").is_empty());
            let sent = harness.sent("input_capture_clipboard");
            assert_eq!(sent.len(), 1);
            let plan = &sent[0];
            for name in ["frames", "check", "steps", "tab"] {
                assert_eq!(plan[name], click[name], "{name}");
            }
            assert_eq!(plan["waitMs"], 1500);
            assert_eq!(harness.sent("input_covered").len(), 1);
        }
    })
    .await;
}

#[tokio::test]
async fn clipboard_capture_rejects_a_foreign_parent_or_a_frame_removed_by_the_click() {
    local(async {
        for foreign in [true, false] {
            let clicked = Cell::new(false);
            let mut harness = Harness::new(move |method, params| match method {
                "page_frames" => {
                    let parent = if foreign {
                        "https://other.example"
                    } else {
                        ORIGIN
                    };
                    let frames = if clicked.get() {
                        json!([{"frame":0,"url":ORIGIN}])
                    } else {
                        json!([{"frame":0,"url":ORIGIN},{"frame":1,"parent":0,"url":parent},
                            {"frame":2,"parent":1,"url":ORIGIN}])
                    };
                    Some(Reply::Done(frames))
                }
                "input_capture_clipboard" => {
                    assert_eq!(params["frames"], json!([2]));
                    clicked.set(true);
                    Some(Reply::Done(json!({"ok": true, "text": "refuse"})))
                }
                _ => copy_button(method, params),
            })
            .await;
            let mut call = capture(CaptureVia::Clipboard);
            call.target = Target::new(2, "doc-1", "el-1").token().unwrap();
            let (result, events) = harness.call(call).await;
            assert_eq!(
                result,
                Ok(captured(CaptureSecretStatus::OriginChanged, None, None))
            );
            assert_eq!(visible(&events), usize::from(!foreign));
            assert_eq!(
                harness.sent("input_capture_clipboard").len(),
                usize::from(!foreign)
            );
            assert_eq!(harness.sent("page_run").len(), if foreign { 1 } else { 2 });
        }
    })
    .await;
}

#[tokio::test]
async fn cancelling_clipboard_capture_stops_the_matching_plan_and_recovers_the_pointer() {
    local(async {
        let mut harness = Harness::new(|method, params| match method {
            "input_capture_clipboard" => Some(Reply::Never),
            _ => copy_button(method, params),
        })
        .await;
        let ticket = harness.send(capture(CaptureVia::Clipboard), 30_000);
        harness.seen("input_capture_clipboard").await;
        harness.cancel(&ticket);
        assert_eq!(
            harness.finish(&ticket).await.0,
            Err(AdapterError::Cancelled)
        );
        let token = &harness.sent("input_capture_clipboard")[0]["token"];
        assert!(token.is_string());
        assert_eq!(&harness.sent("input_stop")[0]["token"], token);
        assert_eq!(harness.sent("input_pointer").len(), 1);
    })
    .await;
}

#[tokio::test]
async fn clipboard_capture_handles_headed_activation_and_browser_cancellation() {
    local(async {
        let mut headed = Harness::new(|method, params| match method {
            "input_activate" => Some(Reply::Fail("not_headless")),
            _ => copy_button(method, params),
        })
        .await;
        assert_eq!(
            headed.call(capture(CaptureVia::Clipboard)).await.0,
            Ok(captured(
                CaptureSecretStatus::NotHeadless,
                Some(CaptureSource::Clipboard),
                None
            ))
        );
        assert!(headed.sent("input_capture_clipboard").is_empty());
        let mut cancelled = Harness::new(|method, params| match method {
            "input_capture_clipboard" => Some(Reply::Done(json!({"ok": false, "cancelled": true}))),
            _ => copy_button(method, params),
        })
        .await;
        assert_eq!(
            cancelled.call(capture(CaptureVia::Clipboard)).await.0,
            Err(AdapterError::Cancelled)
        );
    })
    .await;
}

#[tokio::test]
async fn candidate_limits_span_only_frames_with_same_origin_ancestry() {
    local(async {
        let mut harness = Harness::new(|method, params| match method {
            "page_frames" => Some(Reply::Done(json!([
                {"frame":1,"parent":0,"url":"https://other.example"},
                {"frame":2,"parent":1,"url":ORIGIN},
                {"frame":3,"parent":0,"url":ORIGIN,"sandboxed":true},
                {"frame":4,"parent":0,"url":ORIGIN},
                {"frame":0,"url":"https://LOGIN.example:443/secrets"},
            ]))),
            "page_run" => {
                assert_eq!(params["source"], CAPTURE_CANDIDATES_SCRIPT);
                let top = params["frame"] == 0;
                let count = if top { 1 } else { 64 };
                let items = (1..=count)
                    .map(|id| {
                        json!({"target":marker(id),"kind":"button",
                    "byte_len":null,"multiline":false,"command_like":false,"masked":false,
                    "label":"Copy sk_live_abc"})
                    })
                    .collect::<Vec<_>>();
                Some(content(json!({"candidates":items})))
            }
            _ => None,
        })
        .await;
        let (result, _) = harness
            .call(ops::CaptureCandidates {
                tab_id: tab("tab-1"),
            })
            .await;
        let result = result.unwrap();
        assert_eq!(result.origin.as_deref(), Some(ORIGIN));
        assert_eq!(result.candidates.len(), 64);
        assert_eq!(result.candidates[0].target, token());
        assert_eq!(
            result.candidates[1].target,
            Target::new(4, "doc-1", "el-1").token().unwrap()
        );
        assert_eq!(
            result.candidates[1].label.as_deref(),
            Some("Copy [redacted]")
        );
        let runs = harness.sent("page_run");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["arg"]["limit"], 64);
        assert_eq!(runs[1]["arg"]["limit"], 63);
    })
    .await;
}

#[derive(Clone, Copy)]
enum Change {
    None,
    Reject(usize),
    Detach(usize),
    Navigate,
    Cover(usize),
}

async fn split(advance: bool, change: Change) -> (Harness, SecretFillResult) {
    let count = CODE.len();
    let clicked = RefCell::new(Value::Null);
    let typed = RefCell::new(String::new());
    let checked = Cell::new(0);
    let mut harness = Harness::new(move |method, params| {
        let covered = if let Change::Cover(index) = change {
            Some(index)
        } else {
            None
        };
        if let Some(reply) = context(method, params, covered) {
            checked.set(checked.get() + usize::from(method == "page_run"));
            return Some(reply);
        }
        let index = typed.borrow().len() + 1;
        match method {
            "page_run" if params["source"] == OTP_GROUP_SCRIPT => {
                assert_eq!(params["arg"], count);
                Some(content(json!((1..=count).map(marker).collect::<Vec<_>>())))
            }
            "page_run" if params["source"] == OTP_BOX_SCRIPT => {
                let target = &params["receiver"];
                assert_eq!(target, &marker(index));
                Some(content(json!({
                    "focused": (advance && index > 1) || *clicked.borrow() == *target,
                    "occupied": index == 3,
                })))
            }
            "input_run" => {
                assert_eq!(checked.get(), count);
                if params["noteFocus"] == 0 {
                    clicked.replace(params["check"]["target"].clone());
                    return Some(Reply::Done(json!({"focusBefore": marker(0)})));
                }
                assert_eq!(params["focus"]["target"], marker(index));
                for step in params["steps"].as_array().unwrap() {
                    assert_ne!(step["kind"], "copy");
                    if step["kind"] == "keydown" {
                        let key = step["key"].as_str().unwrap();
                        if key == "Backspace" {
                            assert_eq!(index, 3);
                        } else if key.starts_with(|c: char| c.is_ascii_digit()) {
                            typed.borrow_mut().push_str(key);
                        }
                    }
                }
                None
            }
            "page_run" if params["source"] == SECRET_MATCH_SCRIPT => {
                let sent = typed.borrow();
                let n = sent.len();
                let arg = &params["arg"];
                assert_eq!(arg["totp"], true);
                assert_eq!(arg["complete"], n == count);
                if n == count {
                    assert_eq!(
                        arg["fields"],
                        json!((1..=count).map(marker).collect::<Vec<_>>())
                    );
                    assert!(arg["expected"] == *sent);
                } else {
                    assert_eq!(arg["fields"], json!([marker(n)]));
                    assert!(arg["expected"] == sent.chars().last().unwrap().to_string());
                }
                assert!(CODE.starts_with(&*sent));
                match change {
                    Change::Reject(at) if at == n => Some(content(json!(false))),
                    Change::Detach(at) if at == n => Some(content(Value::Null)),
                    Change::Navigate if n == count => Some(Reply::Done(json!({"gone": true}))),
                    Change::None
                    | Change::Reject(_)
                    | Change::Detach(_)
                    | Change::Navigate
                    | Change::Cover(_) => Some(content(json!(true))),
                }
            }
            _ => None,
        }
    })
    .await;
    let (result, events) = harness.call(secret(SecretFillKind::Totp)).await;
    assert_eq!(
        visible(&events),
        usize::from(!matches!(change, Change::Cover(_)))
    );
    (harness, result.unwrap())
}

#[tokio::test]
async fn each_code_box_gets_one_key_and_only_an_occupied_box_gets_backspace() {
    local(async {
        for advance in [true, false] {
            let (harness, result) = split(advance, Change::None).await;
            assert_eq!(result.status, SecretFillStatus::Filled);
            assert_eq!(result.filled_targets, fields(CODE.len()));
            assert_eq!(
                harness.reads("typingFocus"),
                if advance { 1 } else { CODE.len() }
            );
            let runs = harness.sent("input_run");
            let cleared = runs
                .iter()
                .flat_map(|run| run["steps"].as_array().unwrap())
                .filter(|step| step["kind"] == "keydown" && step["key"] == "Backspace")
                .count();
            assert_eq!(cleared, 1);
            let reads = harness.sent("page_run");
            assert_eq!(
                reads
                    .iter()
                    .filter(|read| read["source"] == SECRET_MATCH_SCRIPT)
                    .count(),
                CODE.len()
            );
        }
    })
    .await;
}

#[tokio::test]
async fn refusal_stops_before_input_and_failed_readback_keeps_only_the_boxes_typed() {
    local(async {
        for (change, status, count) in [
            (Change::Cover(6), SecretFillStatus::Occluded, 0),
            (Change::Reject(2), SecretFillStatus::NotApplied, 2),
            (Change::Detach(1), SecretFillStatus::NotApplied, 1),
            (Change::Reject(6), SecretFillStatus::NotApplied, 6),
            (Change::Detach(6), SecretFillStatus::Filled, 6),
            (Change::Navigate, SecretFillStatus::Filled, 6),
        ] {
            let (harness, result) = split(true, change).await;
            assert_eq!(result.status, status);
            assert_eq!(result.filled_targets, fields(count));
            assert_eq!(harness.sent("input_run").is_empty(), count == 0);
        }
    })
    .await;
}

#[tokio::test]
async fn a_single_fill_tracks_the_replacement_and_checks_it_even_when_the_paste_was_rejected() {
    local(async {
        for (kind, read, status) in [
            (
                SecretFillKind::General,
                json!({"value": true}),
                SecretFillStatus::Filled,
            ),
            (
                SecretFillKind::Password,
                json!({"value": false}),
                SecretFillStatus::NotApplied,
            ),
            (
                SecretFillKind::Password,
                json!({"stale": true}),
                SecretFillStatus::NotApplied,
            ),
            (
                SecretFillKind::General,
                json!({"value": null}),
                SecretFillStatus::NotApplied,
            ),
            (
                SecretFillKind::Totp,
                json!({"gone": true}),
                SecretFillStatus::Filled,
            ),
            (
                SecretFillKind::Totp,
                json!({"value": false}),
                SecretFillStatus::NotApplied,
            ),
        ] {
            let mut harness = Harness::new(move |method, params| match method {
                "page_run" if params["source"] == OTP_GROUP_SCRIPT => {
                    assert_eq!(kind, SecretFillKind::Totp);
                    Some(content(json!([])))
                }
                "input_run" if params["noteFocus"] == 0 => {
                    Some(Reply::Done(json!({"focusBefore": marker(0)})))
                }
                "input_read" if params["name"] == "typingFocus" => {
                    Some(content(json!({"focused": true, "replacement": marker(2)})))
                }
                "page_run" if params["source"] == SECRET_MATCH_SCRIPT => {
                    assert_eq!(params["arg"]["fields"], json!([marker(2)]));
                    assert_eq!(params["arg"]["complete"], true);
                    assert_eq!(params["arg"]["totp"], kind == SecretFillKind::Totp);
                    Some(Reply::Done(read.clone()))
                }
                _ => context(method, params, None),
            })
            .await;
            let (outcome, events) = harness.call(secret(kind)).await;
            assert_eq!(visible(&events), 1);
            assert_eq!(
                outcome,
                Ok(SecretFillResult {
                    status,
                    filled_targets: fields(2)
                })
            );
        }
    })
    .await;
}

#[tokio::test]
async fn an_unprotected_default_get_form_never_receives_input() {
    local(async {
        let detached = Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::StaleRef,
            detail: "element is detached".into(),
        }));
        for (guard, expected) in [
            (
                json!({"value": false}),
                Ok(SecretFillResult {
                    status: SecretFillStatus::UnsafeForm,
                    filled_targets: Vec::new(),
                }),
            ),
            (json!({"stale": true}), detached.clone()),
            (json!({"gone": true}), detached),
        ] {
            let mut harness = Harness::new(move |method, params| match method {
                "page_run" if params["source"] == FIELD_CONTEXT_SCRIPT => Some(content(json!({
                    "document_origin": ORIGIN, "sandboxed": false, "has_form": true,
                    "actions": [ORIGIN], "methods": ["default-get"], "input_type": "password",
                    "autocomplete": "", "visible": true, "unoccluded": true
                }))),
                "page_run" if params["source"] == GUARD_FORM_SCRIPT => {
                    assert_eq!(params["receiver"], marker(1));
                    Some(Reply::Done(guard.clone()))
                }
                "page_run" if params["source"] == CONNECTED_SOURCE => Some(content(json!(false))),
                _ => context(method, params, None),
            })
            .await;
            let (outcome, events) = harness.call(secret(SecretFillKind::Password)).await;
            assert_eq!(outcome, expected);
            assert_eq!(visible(&events), 0);
            assert!(harness.sent("input_run").is_empty());
        }
    })
    .await;
}
