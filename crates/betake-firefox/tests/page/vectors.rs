use super::host::{Replay, block_on, fixture};
use betake_adapter_protocol::types::{
    AdapterError, Bounds, ElementInspectionKind, LookupKind, PageLoad,
};
use betake_adapter_protocol::{AttachmentsOut, Bytes, ElementTarget, FiniteF64, Wire};
use betake_firefox::page::Page;
use betake_firefox::wire::ids::TabHandle;
use betake_protocol::decode_payload;
use serde_json::Value;

fn token(value: &Value) -> ElementTarget {
    ElementTarget::new(value.as_str().unwrap()).unwrap()
}

fn optional_token(value: &Value) -> Option<ElementTarget> {
    (!value.is_null()).then(|| token(value))
}

fn tokens(value: &Value) -> Vec<ElementTarget> {
    value.as_array().unwrap().iter().map(token).collect()
}

fn bounds(value: &Value) -> Option<Bounds> {
    let side = |name: &str| FiniteF64::new(value[name].as_f64().unwrap()).unwrap();
    (!value.is_null()).then(|| Bounds {
        x: side("x"),
        y: side("y"),
        width: side("width"),
        height: side("height"),
    })
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

struct Encoded {
    outcome: Result<betake_adapter_protocol::Value, AdapterError>,
    attachments: Vec<Bytes>,
}

fn encoded<T: Wire>(
    outcome: Result<T, AdapterError>,
    attached: impl Fn(&T) -> Vec<Bytes>,
) -> Encoded {
    match outcome {
        Ok(value) => Encoded {
            attachments: attached(&value),
            outcome: Ok(value.to_wire(&mut AttachmentsOut::default())),
        },
        Err(error) => Encoded {
            outcome: Err(error),
            attachments: Vec::new(),
        },
    }
}

fn none<T>(_: &T) -> Vec<Bytes> {
    Vec::new()
}

fn run(page: &mut Page<'_, Replay>, operation: &str, arguments: &Value) -> Encoded {
    let a = arguments;
    block_on(async {
        match operation {
            "capture" => encoded(
                page.capture(optional_token(&a["target"]).as_ref()).await,
                none,
            ),
            "find" => encoded(
                page.find(
                    match a["kind"].as_str().unwrap() {
                        "role" => LookupKind::Role,
                        "label" => LookupKind::Label,
                        _ => LookupKind::Text,
                    },
                    a["query"].as_str().unwrap(),
                    text(&a["name"]),
                    a["limit"].as_i64(),
                )
                .await,
                none,
            ),
            "resolve_url" => encoded(page.resolve_url(&token(&a["target"])).await, none),
            "read_rendered_text" => encoded(
                page.read_rendered_text(
                    optional_token(&a["target"]).as_ref(),
                    &tokens(&a["controls"]),
                    &tokens(&a["media"]),
                )
                .await,
                none,
            ),
            "inspect_element" => encoded(
                page.inspect_element(
                    &token(&a["target"]),
                    match a["kind"].as_str().unwrap() {
                        "text" => ElementInspectionKind::Text,
                        "value" => ElementInspectionKind::Value,
                        _ => ElementInspectionKind::Attribute,
                    },
                    text(&a["attribute_name"]),
                )
                .await,
                none,
            ),
            "inertness" => encoded(page.inertness(&tokens(&a["dialogs"])).await, none),
            "consent_handler_busy" => encoded(page.consent_handler_busy().await, none),
            "behind_dialog" => encoded(
                page.behind_dialog(&token(&a["dialog"]), &tokens(&a["targets"]))
                    .await,
                none,
            ),
            "same_elements" => encoded(
                page.same_elements(&tokens(&a["known"]), &tokens(&a["found"]))
                    .await,
                none,
            ),
            "row_texts" => encoded(page.row_texts(&tokens(&a["targets"])).await, none),
            "geometry" => encoded(
                page.geometry(&tokens(&a["targets"]), a["shown"].as_bool().unwrap())
                    .await,
                none,
            ),
            "capture_view" => encoded(
                page.capture_view(
                    optional_token(&a["target"]).as_ref(),
                    &tokens(&a["marks"]),
                    &tokens(&a["media"]),
                    bounds(&a["region"]).as_ref(),
                    &tokens(&a["redact_targets"]),
                )
                .await,
                |view| vec![view.png.clone()],
            ),
            "capture_pixels" => encoded(
                page.capture_pixels(&bounds(&a["box"]).unwrap()).await,
                |png: &Option<Bytes>| png.iter().cloned().collect(),
            ),
            "shown_document" => encoded(page.shown_document().await, |shown| {
                shown.body.iter().map(|body| body.content.clone()).collect()
            }),
            "shown_file" => encoded(page.shown_file().await, none),
            "received_media" => encoded(
                page.received_media(a["url"].as_str().unwrap()).await,
                |body| body.iter().map(|body| body.content.clone()).collect(),
            ),
            "read_page_signals" => encoded(
                page.read_page_signals(&PageLoad {
                    url: a["load"]["url"].as_str().unwrap().to_owned(),
                    status: a["load"]["status"].as_i64(),
                })
                .await,
                none,
            ),
            "read_current_page_signals" => encoded(page.read_current_page_signals().await, none),
            other => panic!("no operation {other}"),
        }
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn python_names_its_unexpected_errors_by_class(
    expected: &betake_adapter_protocol::Value,
    actual: &betake_adapter_protocol::Value,
) -> bool {
    let kind = |value: &betake_adapter_protocol::Value| {
        if let betake_adapter_protocol::Value::Object(fields) = value {
            fields.get("kind").cloned()
        } else {
            None
        }
    };
    let unexpected = betake_adapter_protocol::Value::String("unexpected".into());
    kind(expected) == Some(unexpected.clone()) && kind(actual) == Some(unexpected)
}

fn replayed(file: &str) -> usize {
    let path = fixture(file);
    let text = std::fs::read_to_string(&path).unwrap();
    let cases: Value = serde_json::from_str(&text).unwrap();
    let wire = decode_payload(text.as_bytes()).unwrap();
    let betake_adapter_protocol::Value::Array(wire_cases) = wire.get("cases").unwrap() else {
        panic!("{file} has no cases");
    };
    let cases = cases["cases"].as_array().unwrap();
    let mut failures = Vec::new();
    for (case, wire_case) in cases.iter().zip(wire_cases) {
        let name = case["name"].as_str().unwrap();
        let betake_adapter_protocol::Value::Object(wire_case) = wire_case else {
            panic!("{name} is no object");
        };
        let mut host = Replay::new(case["calls"].as_array().unwrap());
        let mut page = Page::new(&mut host, TabHandle::new(case["tab"].as_str().unwrap()));
        let actual = run(
            &mut page,
            case["operation"].as_str().unwrap(),
            &case["arguments"],
        );
        match (
            &actual.outcome,
            wire_case.get("result"),
            wire_case.get("error"),
        ) {
            (Ok(value), Some(betake_adapter_protocol::Value::Object(result)), None) => {
                if Some(value) != result.get("value") {
                    failures.push(format!(
                        "{name}: {value:?}\n  expected {:?}",
                        result.get("value")
                    ));
                }
                let attachments: Vec<String> =
                    actual.attachments.iter().map(|blob| hex(blob)).collect();
                let expected: Vec<String> = case["result"]["attachments_hex"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|blob| blob.as_str().unwrap().to_owned())
                    .collect();
                if attachments != expected {
                    failures.push(format!(
                        "{name}: attachments {attachments:?}, expected {expected:?}"
                    ));
                }
            }
            (Err(error), None, Some(expected)) => {
                let error = error.to_wire(&mut AttachmentsOut::default());
                if error != *expected
                    && !python_names_its_unexpected_errors_by_class(expected, &error)
                {
                    failures.push(format!("{name}: {error:?}\n  expected {expected:?}"));
                }
            }
            (outcome, result, error) => {
                failures.push(format!(
                    "{name}: {outcome:?}, expected {result:?} {error:?}"
                ));
            }
        }
        let unused = host.unused();
        if !unused.is_empty() {
            failures.push(format!("{name}: replies never asked for: {unused:?}"));
        }
    }
    assert!(failures.is_empty(), "{file}:\n{}", failures.join("\n"));
    cases.len()
}

#[test]
fn every_scripted_reply_becomes_the_value_python_derives() {
    assert!(replayed("scripted.json") > 200);
}

#[test]
fn every_recorded_reply_becomes_the_value_python_derives() {
    for page in ["dialog", "form", "frames", "pdf", "shadow", "table"] {
        assert!(replayed(&format!("recorded/{page}.json")) > 10, "{page}");
    }
}
