use betake_core::Command;
use betake_core::actions::{DialogAnswer, Drag, ImageBox, ImageOffset, Imaging, Input};
use betake_protocol::{JsonString, Object, Value as Wire};
use betake_values::WireUpload;
use serde_json::{Value, json};

use crate::workspace::tests::{
    Scripted, advance, ask, ask_within, created, failed, scenario, session, settle, succeeded, text,
};

const ABLE: [&str; 7] = [
    "core",
    "observe",
    "input",
    "dialogs",
    "downloads",
    "view",
    "uploads",
];
const WHITE_PNG: &str = "89504e470d0a1a0a0000000d4948445200000010000000100802000000909168360000001449444154789c63f84f226018d530aa61f86a0000afadfd1fbd3c47f10000000049454e44ae426082";

fn script(name: &str, replies: Vec<Value>) -> Scripted {
    let mut all = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
        json!({"operation": "hold_dialogs", "result": null, "repeat": true}),
        json!({"operation": "release_dialogs", "result": null, "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "await_download", "result": {"started": false, "loading": null}, "repeat": true}),
    ];
    all.extend(replies);
    all.push(json!({"operation": "take_downloads", "result": [], "repeat": true}));
    all.push(json!({"operation": "stop", "result": null}));
    Scripted::able(name, &ABLE, &Value::Array(all))
}

fn page() -> Value {
    json!({"operation": "capture", "repeat": true,
           "result": {"url": "https://example.com/", "document": {"entries": [
               {"kind": "node", "depth": 0, "role": "button", "name": "Save", "states": [],
                "target": "b1", "interactive": true}]}}})
}

fn snapshot() -> Command {
    Command::PageSnapshot {
        tab: None,
        scope: None,
        interactive: false,
        full: false,
    }
}

fn reference(value: &str) -> JsonString {
    JsonString::from(value.to_owned())
}

fn input(input: Input) -> Command {
    Command::PageInput { tab: None, input }
}

fn click(on: Option<&str>) -> Command {
    input(Input::Click {
        reference: on.map(reference),
        at: None,
    })
}

fn image(imaging: Imaging) -> Command {
    Command::PageImage { tab: None, imaging }
}

fn asked_arguments(script: &Scripted, operation: &str) -> Vec<Value> {
    script
        .asked()
        .into_iter()
        .filter(|request| request[0] == operation)
        .map(|request| request[1].clone())
        .collect()
}

fn keys(result: &Object) -> Vec<String> {
    result.iter().map(|(key, _)| key.to_string()).collect()
}

fn field<'a>(result: &'a Object, name: &str) -> &'a Object {
    match result.get(name) {
        Some(Wire::Object(found)) => found,
        other => panic!("{name} is {other:?}"),
    }
}

fn entries(result: &Object, name: &str) -> Vec<Object> {
    match result.get(name) {
        Some(Wire::Array(items)) => items
            .iter()
            .map(|item| {
                let Wire::Object(item) = item else {
                    panic!("{name} holds {item:?}");
                };
                item.clone()
            })
            .collect(),
        other => panic!("{name} is {other:?}"),
    }
}

#[test]
fn a_click_on_a_ref_drives_its_target_and_reports_a_still_page() {
    let agent = session("agent");
    let script = script(
        "click",
        vec![
            page(),
            json!({"operation": "click", "result": null,
                   "send": [{"event": "input_visible", "data": {"request_id": "$request_id"}}]}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let clicked = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        let report = succeeded(&clicked);
        assert_eq!(vec!["changed"], keys(report));
        assert_eq!(Some(&Wire::Bool(false)), report.get("changed"));
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "target": "b1", "point": null})],
        asked_arguments(&script, "click")
    );
    assert_eq!(1, asked_arguments(&script, "hold_dialogs").len());
    assert_eq!(1, asked_arguments(&script, "release_dialogs").len());
}

#[test]
fn a_dialog_the_click_opens_is_reported_and_answered_by_dialog_accept() {
    let agent = session("agent");
    let dialog = json!({"kind": "confirm", "message": "Delete it?", "default_value": ""});
    let script = script(
        "dialog",
        vec![
            page(),
            json!({"operation": "click", "result": null,
                   "send": [{"event": "dialog_opened",
                             "data": {"tab_id": "tab-1", "dialog": dialog, "held": true}}]}),
            json!({"operation": "answer_dialog", "result": null,
                   "send": [{"event": "dialog_closed", "data": {"tab_id": "tab-1"}}]}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let clicked = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        let report = succeeded(&clicked);
        assert_eq!(vec!["changed", "dialog"], keys(report));
        assert_eq!("Delete it?", text(field(report, "dialog"), "message"));
        let refused = ask(
            &broker,
            agent,
            "r3",
            Command::DialogAnswer {
                tab: None,
                answer: DialogAnswer::Accept {
                    text: Some("no".to_owned()),
                },
            },
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "only a prompt dialog takes text".to_owned()
            ),
            failed(&refused)
        );
        let accepted = ask(
            &broker,
            agent,
            "r4",
            Command::DialogAnswer {
                tab: None,
                answer: DialogAnswer::Accept { text: None },
            },
        )
        .await;
        succeeded(&accepted);
        let again = ask(
            &broker,
            agent,
            "r5",
            Command::DialogAnswer {
                tab: None,
                answer: DialogAnswer::Dismiss,
            },
        )
        .await;
        assert_eq!(
            ("not_found".to_owned(), "no dialog is open".to_owned()),
            failed(&again)
        );
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "accept": true, "text": null})],
        asked_arguments(&script, "answer_dialog")
    );
}

#[test]
fn a_dialog_left_open_is_dismissed_before_the_next_command_and_named_in_its_result() {
    let agent = session("agent");
    let dialog = json!({"kind": "alert", "message": "Saved", "default_value": ""});
    let script = script(
        "left-open",
        vec![
            page(),
            json!({"operation": "click", "result": null,
                   "send": [{"event": "dialog_opened",
                             "data": {"tab_id": "tab-1", "dialog": dialog, "held": true}}]}),
            json!({"operation": "answer_dialog", "result": null,
                   "send": [{"event": "dialog_closed", "data": {"tab_id": "tab-1"}}]}),
            json!({"operation": "get_url", "result": "https://example.com/"}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        succeeded(&*ask(&broker, agent, "r2", click(Some("@e1"))).await);
        let read = ask(&broker, agent, "r3", Command::PageGetUrl { tab: None }).await;
        let result = succeeded(&read);
        assert_eq!(vec!["dialogs_dismissed", "url"], keys(result));
        let dismissed = entries(result, "dialogs_dismissed");
        assert_eq!("alert", text(&dismissed[0], "kind"));
        assert_eq!("Saved", text(&dismissed[0], "message"));
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "accept": false, "text": null})],
        asked_arguments(&script, "answer_dialog")
    );
}

#[test]
fn a_click_without_a_ref_or_a_drag_without_a_hold_says_what_to_run_first() {
    let agent = session("agent");
    let script = script("unlooked", vec![page()]);
    scenario(&script, |broker| async move {
        let clicked = ask(
            &broker,
            agent,
            "r1",
            input(Input::Click {
                reference: None,
                at: Some(betake_core::actions::ImagePoint { x: 3, y: 4 }),
            }),
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "points without a ref are in pixels of the page's look; run look first".to_owned()
            ),
            failed(&clicked)
        );
        let dragged = ask(
            &broker,
            agent,
            "r2",
            input(Input::Drag(Drag {
                reference: None,
                to_ref: None,
                from_point: None,
                to_point: None,
                by: Some(ImageOffset { x: 5, y: 0 }),
                hold: false,
                release: false,
                measure: None,
            })),
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "no drag holds the button; start one with --from X,Y or a @REF".to_owned()
            ),
            failed(&dragged)
        );
    });
}

#[test]
fn an_expired_click_is_an_unknown_outcome_once_input_was_visible_and_a_timeout_before() {
    let agent = session("agent");
    for (name, visible, expected) in [
        ("visible", true, "unknown_outcome"),
        ("unseen", false, "wait_timeout"),
    ] {
        let sent = if visible {
            json!([{"event": "input_visible", "data": {"request_id": "$request_id"}}])
        } else {
            json!([])
        };
        let script = script(
            name,
            vec![
                page(),
                json!({"operation": "click", "await_cancel": true, "send": sent}),
            ],
        );
        scenario(&script, |broker| async move {
            succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
            let clicking = ask_within(&broker, agent, "r2", click(Some("@e1")), Some(1_000));
            let alongside = async {
                settle(&broker).await;
                advance(&broker, 1_000_000).await;
                settle(&broker).await;
            };
            let (clicked, ()) = tokio::join!(clicking, alongside);
            assert_eq!(expected, failed(&clicked).0, "{:?}", failed(&clicked));
        });
    }
}

#[test]
fn a_late_download_is_held_for_the_next_result_or_page_wait_download() {
    let agent = session("agent");
    let script = script(
        "late",
        vec![
            json!({"operation": "get_url", "result": "https://example.com/",
                   "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}]}),
            json!({"operation": "take_downloads", "arguments": {"timeout_ms": 600_000},
                   "result": [{"name": "big.bin", "mime_type": "application/octet-stream",
                               "content": 0, "failure": "too_large"}],
                   "attachments_hex": [""]}),
        ],
    );
    scenario(&script, |broker| async move {
        let read = ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await;
        let mut late = succeeded(&read).get("late_downloads").cloned();
        if late.is_none() {
            let waited = ask(&broker, agent, "r2", Command::PageWaitDownload).await;
            late = succeeded(&waited).get("late_downloads").cloned();
        }
        let Some(Wire::Array(late)) = late else {
            panic!("no late download: {late:?}");
        };
        let Wire::Object(entry) = &late[0] else {
            panic!("{late:?}");
        };
        assert_eq!(vec!["name", "type", "error", "tab_id"], keys(entry));
        assert_eq!("too_large", text(entry, "error"));
        assert_eq!("tab-1", text(entry, "tab_id"));
    });
}

#[test]
fn an_upload_of_betakes_own_state_is_refused_before_the_page_sees_it() {
    let agent = session("agent");
    let script = script("upload", vec![page()]);
    std::fs::create_dir_all(script.protected()).expect("protected");
    let kept = script.protected().join("secret.txt");
    std::fs::write(&kept, b"secret").expect("file");
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let mut upload = Object::new();
        upload.insert("name", Wire::String(JsonString::from("secret.txt")));
        upload.insert(
            "path",
            Wire::String(JsonString::from(kept.display().to_string())),
        );
        upload.insert("content", Wire::String(JsonString::from("c2VjcmV0")));
        let uploaded = ask(
            &broker,
            agent,
            "r2",
            input(Input::Upload {
                reference: reference("@e1"),
                file: WireUpload::from_value(&Wire::Object(upload)).expect("upload"),
            }),
        )
        .await;
        assert_eq!(
            (
                "sensitive_input".to_owned(),
                "files holding betake's own state cannot be uploaded".to_owned()
            ),
            failed(&uploaded)
        );
    });
    assert!(asked_arguments(&script, "upload").is_empty());
}

#[test]
fn a_look_is_stored_and_its_pixels_bound_match_and_measure() {
    let agent = session("agent");
    let script = script(
        "look",
        vec![
            page(),
            json!({"operation": "capture_view",
                   "result": {"png": 0, "width": 16, "height": 16, "marks": [null],
                              "clickables": [], "origin": {"x": 0, "y": 0},
                              "scroll": {"x": 0, "y": 0}, "media": []},
                   "attachments_hex": [WHITE_PNG]}),
        ],
    );
    scenario(&script, |broker| async move {
        let looked = ask(
            &broker,
            agent,
            "r1",
            image(Imaging::Look {
                reference: None,
                region: None,
            }),
        )
        .await;
        let result = succeeded(&looked);
        assert_eq!(
            vec!["path", "width", "height", "zoom", "refs"],
            keys(result)
        );
        assert!(std::path::Path::new(&text(result, "path")).is_file());
        let outside = ask(
            &broker,
            agent,
            "r2",
            image(Imaging::Match {
                boxes: vec![ImageBox {
                    x: 10,
                    y: 10,
                    width: 8,
                    height: 8,
                }],
                within: None,
                loose: false,
            }),
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "each box must lie inside the latest look image, 16x16".to_owned()
            ),
            failed(&outside)
        );
        let measured = ask(
            &broker,
            agent,
            "r3",
            image(Imaging::Measure {
                area: ImageBox {
                    x: 0,
                    y: 0,
                    width: 8,
                    height: 8,
                },
            }),
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "measure compares the latest look with an earlier look of the page that shows the whole box; look before and after the change".to_owned()
            ),
            failed(&measured)
        );
    });
}
