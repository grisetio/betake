use betake_core::actions::{
    DialogAnswer, Drag, ImageBox, ImageOffset, Imaging, Input, NamedAct, NamedElement, NamedInput,
    ScrollWay,
};
use betake_core::{Command, LogSelection};
use betake_protocol::{JsonString, Object, Value as Wire};
use betake_values::WireUpload;
use serde_json::{Value, json};

use crate::workspace::tests::{
    Scripted, advance, ask, ask_within, created, failed, move_wall, scenario, session, settle,
    succeeded, text,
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
    let mut all = vec![created("tab-1")];
    all.extend(replies);
    script_able(name, &ABLE, all)
}

fn script_able(name: &str, able: &[&str], mut replies: Vec<Value>) -> Scripted {
    replies.extend([
        json!({"operation": "start", "result": null}),
        json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true}),
        json!({"operation": "hold_dialogs", "result": null, "repeat": true}),
        json!({"operation": "release_dialogs", "result": null, "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "await_download", "result": {"started": false, "loading": null}, "repeat": true}),
        json!({"operation": "take_downloads", "result": [], "repeat": true}),
        json!({"operation": "stop", "result": null}),
    ]);
    Scripted::able(name, able, &Value::Array(replies))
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

async fn wait_for_download(
    broker: &std::rc::Rc<crate::broker::Broker>,
    agent: betake_core::SessionId,
    request: &str,
) -> std::rc::Rc<crate::requests::Recorded> {
    let wait = ask_within(
        broker,
        agent,
        request,
        Command::PageWaitDownload,
        Some(1_000),
    );
    let expire = async {
        settle(broker).await;
        advance(broker, 1_000_000).await;
    };
    tokio::join!(wait, expire).0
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

fn named(role: &str, name: &str, act: NamedAct) -> Command {
    Command::PageNamedInput {
        tab: None,
        named: NamedInput {
            element: NamedElement {
                role: role.to_owned(),
                name: name.to_owned(),
            },
            act,
        },
    }
}

fn matching(role: &str, name: &str, target: &str) -> Value {
    json!({"role": role, "name": name, "target": target, "text": null, "name_mismatch": false})
}

#[test]
fn an_action_by_role_and_name_drives_the_only_match_and_names_it() {
    let agent = session("agent");
    for (role, act, operation, extra) in [
        ("button", NamedAct::Click, "click", json!({"point": null})),
        (
            "textbox",
            NamedAct::Fill {
                text: "hello".to_owned(),
            },
            "fill",
            json!({"text": "hello"}),
        ),
        (
            "combobox",
            NamedAct::Select {
                value: "L".to_owned(),
            },
            "select",
            json!({"value": "L"}),
        ),
    ] {
        let script = script(
            &format!("named-{operation}"),
            vec![
                json!({"operation": "find", "result": [matching(role, "Size (3 left)", "s1")]}),
                json!({"operation": "capture", "repeat": true,
                       "result": {"url": "https://example.com/", "document": {"entries": [
                           {"kind": "node", "depth": 0, "role": role, "name": "Size (3 left)",
                            "states": [], "target": "s1", "interactive": true}]}}}),
                json!({"operation": "same_elements", "result": [0], "repeat": true}),
                json!({"operation": operation, "result": null, "repeat": true}),
                json!({"operation": "inspect_element", "repeat": true,
                       "result": {"kind": "value", "input_type": "text", "value": "hello"}}),
            ],
        );
        scenario(&script, |broker| async move {
            let acted = ask(&broker, agent, "r1", named(role, "size", act)).await;
            let report = succeeded(&acted);
            assert_eq!(Some("matched"), keys(report).first().map(String::as_str));
            let matched = field(report, "matched");
            assert_eq!("@e1", text(matched, "ref"));
            assert_eq!(role, text(matched, "role"));
            assert_eq!("Size (3 left)", text(matched, "name"));
            assert_eq!(Some(&Wire::Bool(false)), report.get("changed"));
            if operation == "click" {
                succeeded(&*ask(&broker, agent, "r2", click(Some("@e1"))).await);
            }
        });
        let mut expected = json!({"tab_id": "tab-1", "target": "s1"});
        for (key, value) in extra.as_object().expect("arguments") {
            expected[key] = value.clone();
        }
        assert_eq!(
            Some(&expected),
            asked_arguments(&script, operation).first(),
            "{operation}"
        );
        assert_eq!(
            vec![
                json!({"tab_id": "tab-1", "kind": "role", "query": role, "name": "size",
                        "limit": 21})
            ],
            asked_arguments(&script, "find")
        );
    }
}

#[test]
fn a_named_action_targeting_a_dismissible_modal_does_not_dismiss_it_first() {
    let agent = session("agent");
    let full_page = json!({"url": "https://example.com/", "document": {"entries": [
        {"kind": "node", "depth": 0, "role": "button", "name": "Close account",
         "states": [], "target": "p-close", "interactive": true},
        {"kind": "node", "depth": 0, "role": "dialog", "name": "Join our community",
         "states": [], "target": "d1", "interactive": false},
        {"kind": "node", "depth": 1, "role": "button", "name": "Close",
         "states": [], "target": "m-close", "interactive": true}]}});
    let inside_modal = json!({"url": "https://example.com/", "document": {"entries": [
        {"kind": "node", "depth": 0, "role": "dialog", "name": "Join our community",
         "states": [], "target": "d1", "interactive": false},
        {"kind": "node", "depth": 1, "role": "button", "name": "Close",
         "states": [], "target": "m-close", "interactive": true}]}});
    let mut replies = vec![
        json!({"operation": "inertness", "repeat": true,
               "result": {"dialogs": [{"inert_controls": 1, "escapable": false}],
                          "inert_controls": 1}}),
        json!({"operation": "capture", "when": {"target": null}, "repeat": true,
               "result": full_page}),
        json!({"operation": "capture", "when": {"target": "d1"}, "repeat": true,
               "result": inside_modal}),
        json!({"operation": "find", "result": [matching("button", "Close", "m-close")]}),
        json!({"operation": "same_elements", "result": [0], "repeat": true}),
        json!({"operation": "behind_dialog", "result": [false], "repeat": true}),
        json!({"operation": "click", "result": null}),
    ];
    let mut all = vec![created("tab-1")];
    all.append(&mut replies);
    let script = script_able("named-keeps-modal", &ABLE, all);
    scenario(&script, |broker| async move {
        let acted = ask(
            &broker,
            agent,
            "r1",
            named("button", "Close", NamedAct::Click),
        )
        .await;
        let report = succeeded(&acted);
        let matched = field(report, "matched");
        assert_eq!("Close", text(matched, "name"));
        assert!(report.get("modal_dismissed").is_none());
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "target": "m-close", "point": null})],
        asked_arguments(&script, "click")
    );
}

#[test]
fn an_action_by_a_name_that_matches_several_elements_touches_none_and_lists_their_refs() {
    let agent = session("agent");
    let script = script(
        "named-several",
        vec![
            json!({"operation": "find", "result": [
                matching("button", "Add to cart", "c1"),
                matching("button", "Add to cart", "c2"),
                matching("button", "Add to list", "c3")]}),
            json!({"operation": "row_texts", "result": ["Blue shirt $20", "Red shirt $25"]}),
            json!({"operation": "capture", "repeat": true,
                   "result": {"url": "https://example.com/", "document": {"entries": []}}}),
            json!({"operation": "same_elements", "result": [], "repeat": true}),
            json!({"operation": "click", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            named("button", "add to", NamedAct::Click),
        )
        .await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                "3 button elements match --name \"add to\"; act on one ref: \
                 @e1 button \"Add to cart\" in \"Blue shirt $20\"; \
                 @e2 button \"Add to cart\" in \"Red shirt $25\"; \
                 @e3 button \"Add to list\""
                    .to_owned()
            ),
            failed(&refused)
        );
        succeeded(&*ask(&broker, agent, "r2", click(Some("@e2"))).await);
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "target": "c2", "point": null})],
        asked_arguments(&script, "click")
    );
}

#[test]
fn a_name_that_matches_more_elements_than_are_listed_says_so() {
    let agent = session("agent");
    let found: Vec<Value> = (0..21)
        .map(|index| matching("button", &format!("Row {index}"), &format!("t{index}")))
        .collect();
    let script = script(
        "named-many",
        vec![json!({"operation": "find", "result": found})],
    );
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            named("button", "row", NamedAct::Click),
        )
        .await;
        let (code, detail) = failed(&refused);
        assert_eq!("invalid_target", code);
        assert!(
            detail.starts_with("more than 20 button elements match --name \"row\""),
            "{detail}"
        );
        assert!(detail.ends_with("@e20 button \"Row 19\""), "{detail}");
    });
}

#[test]
fn an_action_by_a_name_nothing_matches_touches_nothing_and_lists_the_closest_names() {
    let agent = session("agent");
    let script = script(
        "named-none",
        vec![json!({"operation": "find", "result": [
            {"role": "button", "name": "Save draft", "target": null, "text": null,
             "name_mismatch": true}]})],
    );
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            named("button", "Save drafts", NamedAct::Click),
        )
        .await;
        assert_eq!(
            (
                "not_found".to_owned(),
                "no matches: --name matches a whole name or part of one, ignoring case; \
                 closest names: \"Save draft\""
                    .to_owned()
            ),
            failed(&refused)
        );
    });
    assert!(asked_arguments(&script, "click").is_empty());
}

#[test]
fn an_action_by_name_watches_every_element_the_last_snapshot_showed() {
    let agent = session("agent");
    let node = |name: &str, target: &str| {
        json!({"kind": "node", "depth": 0, "role": "button", "name": name, "states": [],
               "target": target, "interactive": true})
    };
    let script = script(
        "named-watched",
        vec![
            json!({"operation": "capture", "repeat": true,
                   "result": {"url": "https://example.com/", "document": {"entries":
                       [node("Open", "o1"), node("Below", "b1")]}}}),
            json!({"operation": "find", "result": [matching("button", "Open", "o1")]}),
            json!({"operation": "same_elements", "arguments": {"found": ["o1"]}, "result": [0],
                   "repeat": true}),
            json!({"operation": "click", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let acted = ask(
            &broker,
            agent,
            "r2",
            named("button", "open", NamedAct::Click),
        )
        .await;
        assert_eq!("@e1", text(field(succeeded(&acted), "matched"), "ref"));
    });
    assert_eq!(
        Some(&json!(["o1", "b1"])),
        asked_arguments(&script, "geometry")
            .first()
            .map(|asked| &asked["targets"])
    );
}

fn shop() -> Value {
    json!({"operation": "capture", "repeat": true,
           "result": {"url": "https://example.com/", "document": {"entries": [
               {"kind": "node", "depth": 0, "role": "button", "name": "Buy", "states": [],
                "target": "b1", "interactive": true},
               {"kind": "node", "depth": 0, "role": "button", "name": "Reject all", "states": [],
                "target": "b2", "interactive": true}]}}})
}

fn covered_click() -> Value {
    json!({"operation": "click", "error": {
        "kind": "covered", "role": "region", "name": "We use cookies", "target": "bar",
        "controls": [{"role": "button", "name": "Accept all", "target": "b9"},
                     {"role": "button", "name": "Reject all", "target": "fresh"}],
        "opener": null, "escapable": false, "passing": false,
        "scroll": {"direction": "down", "pixels": 48, "nested": false}}})
}

#[test]
fn a_covered_ref_is_refused_with_the_ref_of_the_control_that_uncovers_it() {
    let agent = session("agent");
    let script = script(
        "covered",
        vec![
            shop(),
            covered_click(),
            json!({"operation": "same_elements", "result": [null]}),
            json!({"operation": "same_elements", "result": [null]}),
            json!({"operation": "same_elements", "result": [1]}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let refused = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                r#"@e1 is covered by region "We use cookies"; scroll @e1 clear with: betake scroll down 48, or refuse consent with "Reject all": betake click @e2"#
                    .to_owned()
            ),
            failed(&refused)
        );
        let logs = ask(
            &broker,
            agent,
            "r3",
            Command::LogsList(LogSelection {
                failed: true,
                since_ms: None,
                operation: None,
                before_sequence: None,
                full: true,
            }),
        )
        .await;
        let logs = String::from_utf8_lossy(&logs.frame).into_owned();
        assert!(logs.contains("target_validation"), "{logs}");
        assert!(!logs.contains("We use cookies"), "{logs}");
    });
    assert_eq!(1, asked_arguments(&script, "click").len());
    let looked_up: Vec<Value> = asked_arguments(&script, "same_elements")
        .iter()
        .map(|arguments| arguments["found"].clone())
        .collect();
    assert_eq!(
        vec![json!(["bar"]), json!(["bar"]), json!(["fresh"])],
        looked_up
    );
}

#[test]
fn a_covered_ref_is_still_described_when_no_ref_can_be_looked_up() {
    let agent = session("agent");
    let script = script(
        "covered-unmatched",
        vec![
            shop(),
            covered_click(),
            json!({"operation": "same_elements", "repeat": true,
                   "error": {"kind": "failed", "code": "observation_failed", "detail": "gone"}}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let refused = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        assert_eq!(
            (
                "invalid_target".to_owned(),
                r#"@e1 is covered by region "We use cookies"; scroll @e1 clear with: betake scroll down 48, or refuse consent with "Reject all""#
                    .to_owned()
            ),
            failed(&refused)
        );
    });
}
#[test]
fn typing_into_the_field_the_page_focused_instead_is_reported_under_its_own_key() {
    let agent = session("agent");
    let script = script(
        "type",
        vec![
            json!({"operation": "capture", "repeat": true,
                   "result": {"url": "https://example.com/", "document": {"entries": [
                       {"kind": "node", "depth": 0, "role": "textbox", "name": "Field", "states": [],
                        "target": "t1", "interactive": true},
                       {"kind": "node", "depth": 0, "role": "textbox", "name": "Twin", "states": [],
                        "target": "t2", "interactive": true}]}}}),
            json!({"operation": "type_text", "result": "t2",
                   "send": [{"event": "input_visible", "data": {"request_id": "$request_id"}}]}),
            json!({"operation": "same_elements", "result": [1]}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let typed = ask(
            &broker,
            agent,
            "r2",
            input(Input::Type {
                reference: reference("@e1"),
                text: "hello".to_owned(),
            }),
        )
        .await;
        let report = succeeded(&typed);
        assert_eq!(
            vec!["changed", "typed_into_replacement", "typed_into"],
            keys(report)
        );
        assert_eq!(
            Some(&Wire::Bool(true)),
            report.get("typed_into_replacement")
        );
        assert_eq!("@e2", text(report, "typed_into"));
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "text": "hello", "target": "t1"})],
        asked_arguments(&script, "type_text")
    );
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
        let unrelated = wait_for_download(&broker, session("other"), "unrelated").await;
        assert_eq!("wait_timeout", failed(&unrelated).0);
        let waited = wait_for_download(&broker, agent, "wait").await;
        let (code, detail) = failed(&waited);
        assert_eq!("covered_by_modal", code);
        assert!(detail.contains("betake dialog accept --tab tab-1"));
        assert!(detail.contains("betake dialog dismiss --tab tab-1"));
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
fn a_page_failure_during_a_scroll_is_a_crash_only_when_the_browser_stopped_answering() {
    let agent = session("agent");
    let gone = json!({"kind": "failed", "code": "browser_crashed", "detail": "gone"});
    let failures = [
        json!({"kind": "unexpected", "detail": "RuntimeError"}),
        json!({"kind": "observation_failed", "failure": "accessibility_capture"}),
        json!({"kind": "driver_failure", "stage": "transport", "cause": "engine_page_failure",
               "code": "browser_crashed", "detail": "the browser failed the request"}),
    ];
    for (at, failure) in failures.iter().enumerate() {
        for (visible, healthy, expected) in [
            (
                false,
                true,
                (
                    "observation_failed",
                    "no input was sent because the page could not be read; try again, and reload if it fails again",
                ),
            ),
            (
                false,
                false,
                (
                    "browser_crashed",
                    "the browser stopped answering before any input was sent",
                ),
            ),
            (
                true,
                true,
                (
                    "unknown_outcome",
                    "action outcome is unknown; inspect page state before continuing",
                ),
            ),
        ] {
            let sent = if visible {
                json!([{"event": "input_visible", "data": {"request_id": "$request_id"}}])
            } else {
                json!([])
            };
            let health = if healthy {
                json!({"operation": "check_health", "result": null, "repeat": true})
            } else {
                json!({"operation": "check_health", "error": gone, "repeat": true})
            };
            let script = script(
                &format!("scroll-{at}-{visible}-{healthy}"),
                vec![
                    page(),
                    health,
                    json!({"operation": "scroll", "error": failure, "send": sent}),
                ],
            );
            scenario(&script, |broker| async move {
                let scrolled = ask(
                    &broker,
                    agent,
                    "r1",
                    input(Input::Scroll {
                        reference: None,
                        direction: ScrollWay::Down,
                        pixels: 300,
                    }),
                )
                .await;
                let (code, detail) = failed(&scrolled);
                assert_eq!(expected, (code.as_str(), detail.as_str()), "{failure}");
            });
        }
    }
}

#[test]
fn one_click_collects_both_batches_of_downloads_in_order() {
    let batch = |start: usize| {
        let files = (0..4)
            .map(|index| {
                json!({
                    "name": format!("{}.csv", start + index),
                    "mime_type": "text/csv", "content": index, "failure": null
                })
            })
            .collect::<Vec<_>>();
        json!({"operation":"take_downloads", "result":files, "attachments_hex":["61","62","63","64"]})
    };
    let script = script(
        "download-batches",
        vec![
            page(),
            json!({"operation":"click","result":null}),
            batch(0),
            batch(4),
        ],
    );
    scenario(&script, |broker| async move {
        let agent = session("agent");
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let clicked = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        let files = entries(succeeded(&clicked), "downloads");
        assert_eq!(8, files.len());
        for (index, file) in files.iter().enumerate() {
            assert!(text(file, "path").ends_with(&format!("-{index}.csv")));
        }
    });
    assert_eq!(2, asked_arguments(&script, "take_downloads").len());
}

#[test]
fn wait_download_repeats_a_saved_click_once_only_in_its_session_until_another_action() {
    let agent = session("agent");
    let script = script(
        "wait-saved",
        vec![
            page(),
            json!({"operation": "click", "result": null, "repeat": true}),
            json!({"operation": "take_downloads", "repeat": true,
                "result": [{"name": "a.csv", "mime_type": "text/csv", "content": 0, "failure": null}],
                "attachments_hex": ["612c62"]}),
            json!({"operation": "get_url", "result": "https://example.com/"}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        let clicked = ask(&broker, agent, "r2", click(Some("@e1"))).await;
        let files = entries(succeeded(&clicked), "downloads");
        assert_eq!(1, files.len());
        assert!(text(&files[0], "path").ends_with("-a.csv"));
        let other = wait_for_download(&broker, session("other"), "w1").await;
        assert_eq!("wait_timeout", failed(&other).0);
        let waited = wait_for_download(&broker, agent, "w2").await;
        assert_eq!(files, entries(succeeded(&waited), "downloads"));
        let again = wait_for_download(&broker, agent, "w3").await;
        assert_eq!("wait_timeout", failed(&again).0);
        let clicked = ask(&broker, agent, "r3", click(Some("@e1"))).await;
        assert_eq!(1, entries(succeeded(&clicked), "downloads").len());
        succeeded(&*ask(&broker, agent, "r4", Command::PageGetUrl { tab: None }).await);
        let stale = wait_for_download(&broker, agent, "w4").await;
        assert_eq!("wait_timeout", failed(&stale).0);
    });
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
fn a_late_download_lost_with_the_browser_wakes_wait_download_with_a_failed_download() {
    let agent = session("agent");
    let script = script(
        "late-lost",
        vec![
            json!({"operation": "get_url", "result": "https://example.com/",
                   "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}]}),
            json!({"operation": "take_downloads", "arguments": {"timeout_ms": 600_000},
                   "error": {"kind": "failed", "code": "browser_crashed", "detail": "gone"}}),
            json!({"operation": "get_url", "result": "https://example.com/", "repeat": true}),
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
        let [Wire::Object(entry)] = late.as_slice() else {
            panic!("{late:?}");
        };
        assert_eq!(vec!["name", "type", "error", "tab_id"], keys(entry));
        assert_eq!("download", text(entry, "name"));
        assert_eq!("application/octet-stream", text(entry, "type"));
        assert_eq!("failed", text(entry, "error"));
        assert_eq!("tab-1", text(entry, "tab_id"));
        let after = ask(&broker, agent, "r3", Command::PageGetUrl { tab: None }).await;
        assert!(succeeded(&after).get("late_downloads").is_none());
    });
}

#[test]
fn an_upload_of_betakes_own_state_is_refused_before_the_page_sees_it() {
    let agent = session("agent");
    let script = script("upload", vec![page()]);
    let session_directory = script.protected().join(agent.to_string());
    std::fs::create_dir_all(&session_directory).expect("protected");
    let kept = [script.protected(), session_directory].map(|directory| {
        let kept = directory.join("secret.txt");
        std::fs::write(&kept, b"secret").expect("file");
        kept
    });
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", snapshot()).await);
        for (id, kept) in ["r2", "r3"].into_iter().zip(kept) {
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
                id,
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
                failed(&uploaded),
                "{}",
                kept.display()
            );
        }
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
                              "scroll": {"x": 0, "y": 0}, "media": [], "redactions": []},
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

const SERIAL: [&str; 8] = [
    "core",
    "observe",
    "input",
    "dialogs",
    "downloads",
    "view",
    "uploads",
    "serial_input",
];
const SQUARE_BEFORE: &str = "89504e470d0a1a0a0000000d4948445200000020000000200802000000fc18eda30000005e49444154789ced93410ac0300804b3d27f8b2f3787422e21d882124c9c9327176615aada22a1d0ed2d5f0080d8009d1acda66843c0f3bdae97bf7f935f1155c0f98ab0ba6b111933335fac88b675e005b96d5a500126a5c8a41499842beae5911237da8e354d0000000049454e44ae426082";
const SQUARE_AFTER: &str = "89504e470d0a1a0a0000000d4948445200000020000000200802000000fc18eda30000005b49444154789ced93c10a002108057dd27f8b5fee1e16f612641112b6cea95303f30a66469170e8ed944f00205660dda2d9121d10b4d5d15ee67f4ffe445c82fb1361fca255f53b8bc82f13f1e10df6c99f884be051895c2a11793cc1911237816a8fb80000000049454e44ae426082";
const DAY_US: u64 = 24 * 60 * 60 * 1_000_000;
const RETENTION_CHECK_US: u64 = 60 * 1_000_000;

fn modal_page(tab: &str, escapable: bool) -> Vec<Value> {
    let cover =
        json!({"dialogs": [{"inert_controls": 1, "escapable": escapable}], "inert_controls": 1});
    vec![
        json!({"operation": "inertness", "arguments": {"tab_id": tab, "dialogs": []}, "result": cover}),
        json!({"operation": "inertness", "arguments": {"tab_id": tab, "dialogs": ["d1"]}, "result": cover}),
        json!({"operation": "capture", "arguments": {"tab_id": tab, "target": "d1"}, "repeat": true,
               "result": {"url": "https://example.com/", "document": {"entries": [
                   {"kind": "node", "depth": 0, "role": "dialog", "name": "Notice", "states": [],
                    "target": "d1", "interactive": false}]}}}),
        json!({"operation": "capture", "arguments": {"tab_id": tab}, "repeat": true,
               "result": {"url": "https://example.com/", "document": {"entries": [
                   {"kind": "node", "depth": 0, "role": "button", "name": "Save", "states": [],
                    "target": "b1", "interactive": true},
                   {"kind": "node", "depth": 0, "role": "dialog", "name": "Notice", "states": [],
                    "target": "d1", "interactive": false}]}}}),
    ]
}

fn find_text(query: &str) -> Command {
    Command::PageFind {
        tab: None,
        lookup: betake_core::Lookup {
            kind: betake_observation::LookupKind::Text,
            query: query.to_owned(),
            name: None,
        },
        extent: betake_observation::FindExtent::Full,
        with_url: false,
    }
}

fn looked(png: &str) -> Value {
    json!({"operation": "capture_view",
           "result": {"png": 0, "width": 32, "height": 32, "marks": [null],
                      "clickables": [], "origin": {"x": 0, "y": 0},
                      "scroll": {"x": 0, "y": 0}, "media": [], "redactions": []},
           "attachments_hex": [png]})
}

fn look() -> Command {
    image(Imaging::Look {
        reference: None,
        region: None,
    })
}

fn deadlines(script: &Scripted, operation: &str) -> Vec<Value> {
    script
        .requests()
        .into_iter()
        .filter(|request| request["operation"] == operation)
        .map(|request| request["deadline_ms"].clone())
        .collect()
}

#[test]
fn a_wait_for_another_sessions_input_pauses_the_deadline_of_every_call_after_it() {
    let first = session("first");
    let second = session("second");
    let mut replies = vec![created("tab-1"), created("tab-2")];
    replies.extend(modal_page("tab-2", true));
    replies.extend([
        json!({"operation": "capture", "arguments": {"tab_id": "tab-1"}, "repeat": true,
               "result": {"url": "https://example.com/", "document": {"entries": [
                   {"kind": "node", "depth": 0, "role": "button", "name": "Save", "states": [],
                    "target": "b1", "interactive": true}]}}}),
        json!({"operation": "click", "await_cancel": true}),
        json!({"operation": "press", "result": null}),
        json!({"operation": "inertness", "arguments": {"tab_id": "tab-2", "dialogs": ["d1"]},
               "result": {"dialogs": [null], "inert_controls": 0}}),
    ]);
    let script = script_able("serial", &SERIAL, replies);
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, first, "r1", snapshot()).await);
        succeeded(
            &*ask(
                &broker,
                second,
                "r2",
                Command::TabNew {
                    url: None,
                    private: false,
                },
            )
            .await,
        );
        let clicking = ask_within(&broker, first, "r3", click(Some("@e1")), Some(1_000));
        let observing = async {
            settle(&broker).await;
            ask_within(&broker, second, "r4", snapshot(), Some(5_000)).await
        };
        let alongside = async {
            settle(&broker).await;
            settle(&broker).await;
            advance(&broker, 1_000_000).await;
            settle(&broker).await;
        };
        let (clicked, observed, ()) = tokio::join!(clicking, observing, alongside);
        assert_eq!("wait_timeout", failed(&clicked).0);
        let result = succeeded(&observed);
        assert_eq!(
            "Notice",
            text(&entries(result, "modal_dismissed")[0], "name")
        );
    });
    let captures = deadlines(&script, "capture");
    assert_eq!(Some(&json!(5_000)), captures.last(), "{captures:?}");
}

#[test]
fn a_find_without_matches_names_the_modal_left_open() {
    let agent = session("agent");
    let mut replies = modal_page("tab-1", false);
    replies.push(json!({"operation": "find", "result": []}));
    let script = script("find-modal", replies);
    scenario(&script, |broker| async move {
        let found = ask(&broker, agent, "r1", find_text("Missing")).await;
        let (code, detail) = failed(&found);
        assert_eq!("not_found", code);
        assert!(detail.starts_with("no matches: dialog"), "{detail}");
        assert!(detail.contains("Notice"), "{detail}");
    });
}

#[test]
fn a_timeout_names_the_modal_checked_last_when_looking_again_takes_too_long() {
    let agent = session("agent");
    let mut replies = modal_page("tab-1", false);
    replies.insert(
        1,
        json!({"operation": "inertness", "arguments": {"tab_id": "tab-1", "dialogs": []},
               "await_cancel": true}),
    );
    replies.push(json!({"operation": "find", "await_cancel": true}));
    let script = script("find-cached", replies);
    scenario(&script, |broker| async move {
        let finding = ask_within(&broker, agent, "r1", find_text("Save"), Some(1_000));
        let alongside = async {
            settle(&broker).await;
            advance(&broker, 1_000_000).await;
            settle(&broker).await;
            advance(&broker, 1_500_000).await;
            settle(&broker).await;
        };
        let (found, ()) = tokio::join!(finding, alongside);
        let (code, detail) = failed(&found);
        assert_eq!("wait_timeout", code);
        assert!(detail.contains("; dialog"), "{detail}");
        assert!(detail.contains("Notice"), "{detail}");
    });
}

#[test]
fn a_stop_cancels_a_late_download_still_being_taken() {
    let agent = session("agent");
    let script = script(
        "late-stop",
        vec![
            json!({"operation": "get_url", "result": "https://example.com/",
                   "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}]}),
            json!({"operation": "take_downloads", "arguments": {"timeout_ms": 600_000},
                   "await_cancel": true}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", Command::PageGetUrl { tab: None }).await);
        settle(&broker).await;
    });
    assert_eq!(1, script.cancels());
}

#[test]
fn looks_and_downloads_are_removed_a_day_after_they_were_stored() {
    let agent = session("agent");
    let script = script(
        "retention",
        vec![
            page(),
            looked(WHITE_PNG),
            json!({"operation": "get_url", "result": "https://example.com/",
                   "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}]}),
            json!({"operation": "take_downloads", "arguments": {"timeout_ms": 600_000},
                   "result": [{"name": "notes.txt", "mime_type": "text/plain",
                               "content": 0, "failure": null}],
                   "attachments_hex": ["6869"]}),
        ],
    );
    scenario(&script, |broker| async move {
        let image = text(succeeded(&*ask(&broker, agent, "r1", look()).await), "path");
        let read = ask(&broker, agent, "r2", Command::PageGetUrl { tab: None }).await;
        let mut late = succeeded(&read).get("late_downloads").cloned();
        if late.is_none() {
            let waited = ask(&broker, agent, "r3", Command::PageWaitDownload).await;
            late = succeeded(&waited).get("late_downloads").cloned();
        }
        let Some(Wire::Array(late)) = late else {
            panic!("no late download: {late:?}");
        };
        let Wire::Object(entry) = &late[0] else {
            panic!("{late:?}");
        };
        let download = text(entry, "path");
        assert!(std::path::Path::new(&image).is_file());
        assert!(std::path::Path::new(&download).is_file());
        move_wall(&broker, DAY_US - 5 * RETENTION_CHECK_US / 2).await;
        advance(&broker, 5 * RETENTION_CHECK_US / 2 - 1).await;
        settle(&broker).await;
        assert!(std::path::Path::new(&image).is_file());
        assert!(std::path::Path::new(&download).is_file());
        advance(&broker, 1).await;
        settle(&broker).await;
        assert!(!std::path::Path::new(&image).exists());
        assert!(!std::path::Path::new(&download).exists());
    });
}

#[test]
fn match_orient_and_measure_read_the_looks_as_python_does() {
    let agent = session("agent");
    let script = script(
        "measure",
        vec![page(), looked(SQUARE_BEFORE), looked(SQUARE_AFTER)],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r1", look()).await);
        succeeded(&*ask(&broker, agent, "r2", look()).await);
        let template = ImageBox {
            x: 10,
            y: 8,
            width: 8,
            height: 8,
        };
        let strict = ask(
            &broker,
            agent,
            "r3",
            image(Imaging::Match {
                boxes: vec![template],
                within: None,
                loose: false,
            }),
        )
        .await;
        assert_eq!(
            json!({"templates": [{"box": [10, 8, 8, 8], "matches": [
                {"box": [2, 8, 8, 8], "score": 0.47},
                {"box": [18, 8, 8, 8], "score": 0.46},
                {"box": [14, 16, 8, 8], "score": 0.44}]}]}),
            shown(succeeded(&strict))
        );
        let loose = ask(
            &broker,
            agent,
            "r4",
            image(Imaging::Match {
                boxes: vec![template],
                within: None,
                loose: true,
            }),
        )
        .await;
        assert_eq!(
            json!({"templates": [{"box": [10, 8, 8, 8], "matches": [
                {"box": [14, 16, 6, 6], "score": 0.57, "standout": 1.3, "turned": -175, "scale": 0.77},
                {"box": [2, 9, 7, 7], "score": 0.52, "standout": 1.6, "turned": 90, "scale": 0.92},
                {"box": [17, 6, 11, 11], "score": 0.52, "standout": 2.3, "turned": -90, "scale": 1.41}]}]}),
            shown(succeeded(&loose))
        );
        let oriented = ask(
            &broker,
            agent,
            "r5",
            image(Imaging::Orient {
                area: ImageBox {
                    x: 4,
                    y: 4,
                    width: 20,
                    height: 20,
                },
            }),
        )
        .await;
        assert_eq!(
            json!({"centre": [10, 11], "radius": 8, "turns": []}),
            shown(succeeded(&oriented))
        );
        let measured = ask(
            &broker,
            agent,
            "r6",
            image(Imaging::Measure {
                area: ImageBox {
                    x: 6,
                    y: 6,
                    width: 12,
                    height: 12,
                },
            }),
        )
        .await;
        assert_eq!(
            json!({"box": [6, 6, 12, 12], "moved": [0.7, 0.1], "move_score": 0.86,
                   "turned": -90.0, "turn_score": 0.22}),
            shown(succeeded(&measured))
        );
    });
}

#[test]
fn a_click_at_a_point_of_the_look_and_a_held_drag_reach_the_page_at_that_point() {
    let agent = session("agent");
    let script = script(
        "pointer",
        vec![
            page(),
            looked(WHITE_PNG),
            json!({"operation": "click_at", "result": null}),
            json!({"operation": "geometry", "repeat": true,
                   "result": {"scroll": {"x": 0, "y": 0}, "viewport": null, "placements": [
                       {"box": {"x": 0, "y": 0, "width": 10, "height": 10}, "view": {"x": 0, "y": 0},
                        "scrolled_within": {"x": 0, "y": 0}, "shown": true}]}}),
            json!({"operation": "capture_pixels", "result": null, "repeat": true}),
            json!({"operation": "drag_at", "result": null,
                   "send": [{"event": "pointer_held",
                             "data": {"tab_id": "tab-1", "point": {"x": 6, "y": 2}}}]}),
            json!({"operation": "release_drag", "result": null,
                   "send": [{"event": "pointer_held", "data": {"tab_id": "tab-1", "point": null}}]}),
        ],
    );
    scenario(&script, |broker| async move {
        succeeded(&*ask(&broker, agent, "r0", snapshot()).await);
        succeeded(&*ask(&broker, agent, "r1", look()).await);
        let clicked = ask(
            &broker,
            agent,
            "r2",
            input(Input::Click {
                reference: None,
                at: Some(betake_core::actions::ImagePoint { x: 3, y: 4 }),
            }),
        )
        .await;
        succeeded(&clicked);
        let held = ask(
            &broker,
            agent,
            "r3",
            input(Input::Drag(Drag {
                reference: None,
                to_ref: None,
                from_point: Some(betake_core::actions::ImagePoint { x: 2, y: 2 }),
                to_point: Some(betake_core::actions::ImagePoint { x: 6, y: 2 }),
                by: None,
                hold: true,
                release: false,
                measure: None,
            })),
        )
        .await;
        succeeded(&held);
        let refused = ask(&broker, agent, "r4", click(Some("@e1"))).await;
        assert_eq!(
            ("invalid_target".to_owned(), super::HELD_BUTTON.to_owned()),
            failed(&refused)
        );
        let released = ask(
            &broker,
            agent,
            "r5",
            input(Input::Drag(Drag {
                reference: None,
                to_ref: None,
                from_point: None,
                to_point: None,
                by: None,
                hold: false,
                release: true,
                measure: None,
            })),
        )
        .await;
        succeeded(&released);
    });
    assert_eq!(
        vec![
            json!({"tab_id": "tab-1", "point": {"x": 3.0, "y": 4.0}, "scroll": {"x": 0.0, "y": 0.0},
                    "watch": {"x": -21.0, "y": -20.0, "width": 48.0, "height": 48.0}})
        ],
        asked_arguments(&script, "click_at")
    );
    assert_eq!(
        vec![
            json!({"tab_id": "tab-1", "start": {"x": 2.0, "y": 2.0}, "end": {"x": 6.0, "y": 2.0},
                    "scroll": {"x": 0.0, "y": 0.0}, "hold": true})
        ],
        asked_arguments(&script, "drag_at")
    );
    assert_eq!(
        vec![json!({"tab_id": "tab-1",
                    "watch": {"x": 0.0, "y": 0.0, "width": 100_000.0, "height": 100_000.0}})],
        asked_arguments(&script, "release_drag")
    );
}

fn shown(result: &Object) -> Value {
    plain(&Wire::Object(result.clone()))
}

fn plain(value: &Wire) -> Value {
    match value {
        Wire::Null => Value::Null,
        Wire::Bool(flag) => Value::Bool(*flag),
        Wire::Integer(number) => Value::from(number.as_i64().expect("an i64")),
        Wire::Float(number) => Value::from(number.get()),
        Wire::String(text) => Value::String(text.to_utf8().expect("utf-8")),
        Wire::Array(items) => Value::Array(items.iter().map(plain).collect()),
        Wire::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.to_utf8().expect("utf-8"), plain(item)))
                .collect(),
        ),
    }
}
