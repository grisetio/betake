use betake_adapter_protocol::types::{
    FieldOrigins, SecretFillKind, SecretFillResult, SecretFillStatus,
};
use betake_firefox::scripts::{
    FIELD_CONTEXT_SCRIPT, OTP_BOX_SCRIPT, OTP_GROUP_SCRIPT, SECRET_MATCH_SCRIPT,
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
