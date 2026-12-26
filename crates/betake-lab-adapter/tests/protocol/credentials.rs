use betake_adapter_protocol::types::{
    CaptureOrigins, CaptureSecretStatus, CaptureSource, CaptureVia, FieldOrigins, SecretFillKind,
    SecretFillResult, SecretFillStatus,
};
use serde_json::json;

use super::*;

const CONTEXT: &str = include_str!("../../../../fixtures/firefox/scripts/FIELD_CONTEXT_SCRIPT.js");
const GUARD: &str = include_str!("../../../../fixtures/firefox/scripts/GUARD_FORM_SCRIPT.js");
const BOX: &str = include_str!("../../../../fixtures/firefox/scripts/OTP_BOX_SCRIPT.js");
const GROUP: &str = include_str!("../../../../fixtures/firefox/scripts/OTP_GROUP_SCRIPT.js");
const CHECK: &str = include_str!("../../../../fixtures/firefox/scripts/SECRET_MATCH_SCRIPT.js");
const CAPTURE_READ: &str =
    include_str!("../../../../fixtures/firefox/scripts/CAPTURE_READ_SCRIPT.js");
const CANDIDATES: &str =
    include_str!("../../../../fixtures/firefox/scripts/CAPTURE_CANDIDATES_SCRIPT.js");
const CODE: &str = "0023456";
const ORIGIN: &str = "https://fake.test";

#[derive(Clone, Copy, Default)]
enum Form {
    #[default]
    Advance,
    Manual,
    RefuseLast,
    UnguardedLast,
    RejectSecond,
    Navigate,
    Replace,
    Truncate,
    Detach,
    Untypable,
}

fn marker(index: usize) -> Value {
    json!({"$element": format!("e{index}"), "$document": "main"})
}

fn fields(indices: impl IntoIterator<Item = usize>) -> Vec<ElementTarget> {
    indices
        .into_iter()
        .map(|index| target(&format!("0:main:e{index}")).unwrap())
        .collect()
}

impl Form {
    fn evaluate(
        &self,
        backend: &FakeBackend,
        evaluation: &Evaluation,
    ) -> Option<Result<Value, EvaluateFailure>> {
        let function = &evaluation.function;
        let receiver = &evaluation.argument["receiver"];
        let arg = &evaluation.argument["arg"];
        let calls = backend.calls();
        let typed = calls
            .iter()
            .filter_map(|call| call.strip_prefix("key_down "))
            .collect::<String>();
        let clicks = calls.iter().filter(|call| *call == "mouse_press").count();
        let count = CODE.len();
        let value = if function.contains(CONTEXT) {
            assert_eq!(clicks, 0);
            assert!(typed.is_empty());
            let has_form = matches!(self, Self::UnguardedLast) && receiver == &marker(count);
            json!({
                "document_origin": ORIGIN, "sandboxed": false, "has_form": has_form,
                "actions": has_form.then_some(ORIGIN).as_slice(),
                "methods": has_form.then_some("default-get").as_slice(), "input_type": "password", "autocomplete": "",
                "visible": true, "unoccluded": !(matches!(self, Self::RefuseLast) && receiver == &marker(count))
            })
        } else if function.contains(GUARD) {
            assert_eq!(arg, true);
            assert_eq!(receiver, &marker(count));
            assert!(typed.is_empty());
            json!(false)
        } else if function.contains(CAPTURE_READ) {
            if arg["via"] == "clipboard" || (arg["via"] == "auto" && receiver == &marker(2)) {
                json!({"action":"clipboard","masked":false,"value":null})
            } else {
                let value = match receiver["$element"].as_str() {
                    Some("e1") => Some("  code\n"),
                    Some("e3") => Some("•••123"),
                    _ => None,
                };
                json!({"action":"dom","masked":receiver == &marker(4),"value":value})
            }
        } else if function.contains(CANDIDATES) {
            let top = !evaluation.owners.is_empty();
            assert_eq!(arg["limit"], if top { 64 } else { 63 });
            let candidate = if top {
                json!({"kind":"input","target":marker(1),"label":"hidden","byte_len":7,
                    "masked":false,"multiline":true,"command_like":false})
            } else {
                json!({"kind":"button","target":{"$element":"e1","$document":"inner"},
                    "label":"Copy sk_live_abc","byte_len":null,"masked":false,"multiline":false,"command_like":false})
            };
            json!({"candidates":[candidate]})
        } else if function.contains(GROUP) {
            assert_eq!(arg, count);
            assert_eq!(receiver, &marker(1));
            if matches!(self, Self::Detach) {
                json!([])
            } else {
                json!((1..=count).map(marker).collect::<Vec<_>>())
            }
        } else if function.contains("betakeLabInput.typable(") && matches!(self, Self::Untypable) {
            Value::Null
        } else if function.contains(BOX) {
            let index = typed.len() + 1;
            let focused = clicks >= index || (!matches!(self, Self::Manual) && index > 1);
            let occupied = index == 2 && !calls.iter().any(|call| call == "key_up Backspace");
            json!({"focused": focused, "occupied": occupied})
        } else if function.contains("betakeLabInput.typingFocus(") && arg["target"] == marker(1) {
            json!({"focused": true, "replacement": marker(9)})
        } else if function.contains(CHECK) {
            let sent = typed.len();
            if sent == 0 {
                assert_eq!(arg["fields"], json!([marker(9)]));
                assert_eq!(arg["complete"], true);
                match self {
                    Self::Replace => json!(true),
                    Self::Truncate => json!(false),
                    Self::Detach => Value::Null,
                    Self::Advance
                    | Self::Manual
                    | Self::UnguardedLast
                    | Self::RefuseLast
                    | Self::RejectSecond
                    | Self::Navigate
                    | Self::Untypable => panic!("unexpected single field"),
                }
            } else {
                assert!(CODE.starts_with(&typed));
                assert_eq!(arg["complete"], sent == count);
                if sent == count {
                    let checked = std::iter::once(9)
                        .chain(2..=count)
                        .map(marker)
                        .collect::<Vec<_>>();
                    assert_eq!(arg["fields"], json!(checked));
                    assert!(arg["expected"] == typed);
                    if matches!(self, Self::Navigate) {
                        return Some(Err(EvaluateFailure::Failure(Failure::Gone)));
                    }
                } else {
                    assert_eq!(
                        arg["fields"],
                        json!([marker(if sent == 1 { 9 } else { sent })])
                    );
                    assert!(arg["expected"] == typed.chars().last().unwrap().to_string());
                }
                json!(!(matches!(self, Self::RejectSecond) && sent == 2))
            }
        } else {
            return None;
        };
        Some(Ok(json!({"value": value})))
    }
}

delegate_backend!(
    FieldsBackend,
    "fields",
    &[Capability::Core, Capability::Input, Capability::Credentials],
    Form
);

async fn form_lab(form: Form, url: &str) -> Lab {
    let (pipe, theirs) = tokio::io::duplex(1 << 20);
    let (input, output) = tokio::io::split(theirs);
    let backend = FieldsBackend(FakeBackend::default(), form);
    let served = tokio::spawn(serve(backend.clone(), input, output));
    let mut lab = Lab {
        session: BrokerSession::new(MINORS.to_vec()).unwrap(),
        pipe,
        backend: backend.0,
        served,
    };
    lab.flush().await;
    assert!(matches!(lab.next().await, FromAdapter::Welcomed(_)));
    let mut lab = lab.start().await;
    lab.navigate(url).await.1.unwrap();
    lab
}

#[tokio::test(start_paused = true)]
async fn capture_candidates_scope_each_target_and_keep_only_redacted_labels() {
    let mut lab = form_lab(Form::Advance, FRAMED).await;
    let result = lab
        .call(ops::CaptureCandidates { tab_id: tab() })
        .await
        .1
        .unwrap();
    assert_eq!(result.origin.as_deref(), Some(ORIGIN));
    assert_eq!(result.candidates.len(), 2);
    let first = &result.candidates[0];
    assert_eq!(first.target.as_str(), "0:main:e1");
    assert_eq!(first.label, None);
    assert_eq!(first.byte_len, Some(7));
    assert!(first.multiline);
    let second = &result.candidates[1];
    assert_eq!(second.target.as_str(), "1:inner:e1");
    assert_eq!(second.label.as_deref(), Some("Copy [redacted]"));
}

#[tokio::test(start_paused = true)]
async fn capture_reads_dom_values_and_never_clicks_or_falls_back_from_clipboard() {
    let mut lab = form_lab(Form::RefuseLast, PAGE).await;
    for (index, via, status, source) in [
        (
            1,
            CaptureVia::Auto,
            CaptureSecretStatus::Captured,
            Some(CaptureSource::Dom),
        ),
        (
            1,
            CaptureVia::Clipboard,
            CaptureSecretStatus::Unsupported,
            Some(CaptureSource::Clipboard),
        ),
        (
            2,
            CaptureVia::Auto,
            CaptureSecretStatus::Unsupported,
            Some(CaptureSource::Clipboard),
        ),
        (
            2,
            CaptureVia::Dom,
            CaptureSecretStatus::Empty,
            Some(CaptureSource::Dom),
        ),
        (
            3,
            CaptureVia::Dom,
            CaptureSecretStatus::Masked,
            Some(CaptureSource::Dom),
        ),
        (
            4,
            CaptureVia::Dom,
            CaptureSecretStatus::Masked,
            Some(CaptureSource::Dom),
        ),
        (
            CODE.len(),
            CaptureVia::Auto,
            CaptureSecretStatus::Occluded,
            None,
        ),
    ] {
        let (events, result) = lab
            .call(ops::CaptureSecret {
                tab_id: tab(),
                target: target(&format!("0:main:e{index}")).unwrap(),
                origins: CaptureOrigins {
                    top_origin: ORIGIN.into(),
                    frame_origin: ORIGIN.into(),
                },
                via,
            })
            .await;
        let result = result.unwrap();
        assert!(events.is_empty());
        assert_eq!((result.status, result.source), (status, source));
        assert_eq!(
            result.value.as_ref().map(|text| text.as_str()),
            (status == CaptureSecretStatus::Captured).then_some("  code\n")
        );
    }
    assert!(!lab.backend.calls().iter().any(|call| call == "mouse_press"));
}

async fn fill(form: Form, kind: SecretFillKind) -> (SecretFillResult, Vec<String>) {
    let mut lab = form_lab(form, PAGE).await;
    let (events, result) = lab
        .call(ops::FillSecret {
            tab_id: tab(),
            target: target("0:main:e1").unwrap(),
            kind,
            text: CODE.to_owned(),
            origins: FieldOrigins {
                top_origin: ORIGIN.into(),
                frame_origin: ORIGIN.into(),
                form_action_origin: ORIGIN.into(),
            },
        })
        .await;
    let visible = events
        .iter()
        .filter(|event| matches!(event, Event::InputVisible { .. }))
        .count();
    assert_eq!(
        visible,
        usize::from(!matches!(
            form,
            Form::RefuseLast | Form::UnguardedLast | Form::Untypable
        ))
    );
    (result.unwrap(), lab.backend.calls())
}

#[tokio::test(start_paused = true)]
async fn split_codes_use_keys_keep_replacements_and_only_click_when_needed() {
    for (form, count, clicks, status) in [
        (Form::Advance, 7, 1, SecretFillStatus::Filled),
        (Form::Manual, 7, 7, SecretFillStatus::Filled),
        (Form::RejectSecond, 2, 1, SecretFillStatus::NotApplied),
        (Form::Navigate, 7, 1, SecretFillStatus::Filled),
        (Form::RefuseLast, 0, 0, SecretFillStatus::Occluded),
        (Form::UnguardedLast, 0, 0, SecretFillStatus::UnsafeForm),
    ] {
        let (result, calls) = fill(form, SecretFillKind::Totp).await;
        assert_eq!(result.status, status);
        let touched = if count == 0 {
            Vec::new()
        } else {
            fields([1, 9].into_iter().chain(2..=count))
        };
        assert_eq!(result.filled_targets, touched);
        assert_eq!(
            calls.iter().filter(|call| *call == "mouse_press").count(),
            clicks
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| *call == "key_up Backspace")
                .count(),
            usize::from(count > 0)
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("key_down "))
                .count(),
            count
        );
        assert!(!calls.iter().any(|call| call.starts_with("insert_text ")));
    }
}

#[tokio::test(start_paused = true)]
async fn a_single_fill_checks_the_replacement_and_only_accepts_detachment_for_a_code() {
    for (form, kind, status) in [
        (
            Form::Replace,
            SecretFillKind::Password,
            SecretFillStatus::Filled,
        ),
        (
            Form::Truncate,
            SecretFillKind::General,
            SecretFillStatus::NotApplied,
        ),
        (
            Form::Detach,
            SecretFillKind::Password,
            SecretFillStatus::NotApplied,
        ),
        (Form::Detach, SecretFillKind::Totp, SecretFillStatus::Filled),
        (
            Form::Untypable,
            SecretFillKind::General,
            SecretFillStatus::Untypable,
        ),
    ] {
        let (result, _) = fill(form, kind).await;
        assert_eq!(result.status, status);
        if matches!(form, Form::Untypable) {
            assert!(result.filled_targets.is_empty());
        } else {
            assert_eq!(result.filled_targets, fields([1, 9]));
        }
    }
}
