use betake_core::{Command, ErrorCode, Inspection, Lookup, TabId, WaitState};
use betake_observation::{FindExtent, LookupKind};
use betake_protocol::{JsonString, Object, Value as Wire};
use serde_json::{Value, json};

use crate::broker::Broker;
use crate::workspace::tests::{
    Scripted, advance, ask, ask_within, created, failed, scenario, session, settle, succeeded, text,
};

const ABLE: [&str; 2] = ["core", "observe"];

fn script(name: &str, replies: Vec<Value>) -> Scripted {
    let mut all = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
    ];
    all.extend(replies);
    all.push(json!({"operation": "stop", "result": null}));
    Scripted::able(name, &ABLE, &Value::Array(all))
}

fn inert() -> Value {
    json!({"operation": "inertness", "result": {"dialogs": [], "inert_controls": 0}, "repeat": true})
}

fn page(entries: &Value) -> Value {
    json!({"operation": "capture",
           "result": {"url": "https://example.com/", "document": {"entries": entries}}})
}

fn button(target: &str, name: &str) -> Value {
    json!({"kind": "node", "depth": 0, "role": "button", "name": name, "states": [],
           "target": target, "interactive": true})
}

fn field(target: &str) -> Value {
    json!({"kind": "node", "depth": 0, "role": "textbox", "name": "Email", "states": [],
           "target": target, "interactive": true})
}

fn reference(value: &str) -> JsonString {
    JsonString::from(value.to_owned())
}

fn snapshot() -> Command {
    Command::PageSnapshot {
        tab: None,
        scope: None,
        interactive: false,
        full: false,
    }
}

fn get(reference_text: &str, inspection: Inspection) -> Command {
    Command::PageInspect {
        tab: None,
        reference: reference(reference_text),
        inspection,
        full: false,
    }
}

fn find_role(name: Option<&str>) -> Command {
    Command::PageFind {
        tab: None,
        lookup: Lookup {
            kind: LookupKind::Role,
            query: "button".to_owned(),
            name: name.map(str::to_owned),
        },
        extent: FindExtent::Limit(std::num::NonZeroUsize::new(20).expect("a limit")),
        with_url: false,
    }
}

fn asked_arguments(script: &Scripted, operation: &str) -> Vec<Value> {
    script
        .asked()
        .into_iter()
        .filter(|request| request[0] == operation)
        .map(|request| request[1].clone())
        .collect()
}

fn rows(result: &Object) -> Vec<Object> {
    match result.get("matches") {
        Some(Wire::Array(rows)) => rows
            .iter()
            .filter_map(|row| {
                if let Wire::Object(row) = row {
                    Some(row.clone())
                } else {
                    None
                }
            })
            .collect(),
        other => panic!("matches is {other:?}"),
    }
}

fn texts(result: &Object, name: &str) -> Vec<String> {
    match result.get(name) {
        Some(Wire::Array(items)) => items
            .iter()
            .filter_map(|item| {
                if let Wire::String(item) = item {
                    item.to_utf8()
                } else {
                    None
                }
            })
            .collect(),
        other => panic!("{name} is {other:?}"),
    }
}

#[test]
fn a_snapshot_publishes_refs_that_a_later_get_value_reads() {
    let agent = session("agent");
    let script = script(
        "refs",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "inspect_element",
                   "result": {"kind": "value", "input_type": "email", "value": "a@example.com"}}),
        ],
    );
    scenario(&script, |broker| async move {
        let snapshotted = ask(&broker, agent, "r1", snapshot()).await;
        let content = text(succeeded(&snapshotted), "content");
        assert!(content.contains("[ref=e1]"), "{content}");
        let read = ask(&broker, agent, "r2", get("@e1", Inspection::Value)).await;
        assert_eq!("a@example.com", text(succeeded(&read), "value"));
    });
    assert_eq!(
        vec![json!("t1")],
        asked_arguments(&script, "inspect_element")
            .iter()
            .map(|arguments| arguments["target"].clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_ref_no_snapshot_issued_is_refused_before_the_adapter_is_asked() {
    let agent = session("agent");
    let script = script("unknown", vec![]);
    scenario(&script, |broker| async move {
        let refused = ask(&broker, agent, "r1", get("@e7", Inspection::Value)).await;
        assert_eq!(
            ("not_found".to_owned(), "ref was not found".to_owned()),
            failed(&refused)
        );
    });
    assert!(asked_arguments(&script, "inspect_element").is_empty());
}

#[test]
fn a_password_value_is_refused_as_sensitive() {
    let agent = session("agent");
    let script = script(
        "secret",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "inspect_element",
                   "result": {"kind": "value", "input_type": "Password", "value": "hunter2"}}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let refused = ask(&broker, agent, "r2", get("@e1", Inspection::Value)).await;
        let (code, detail) = failed(&refused);
        assert!(!detail.contains("hunter2"), "{detail}");
        assert_eq!("sensitive_input", code, "{detail}");
    });
}

#[test]
fn a_named_find_without_matches_says_what_a_name_matches_and_lists_the_closest() {
    let agent = session("agent");
    let script = script(
        "none",
        vec![
            inert(),
            json!({"operation": "find", "result": []}),
            json!({"operation": "find", "result": [
                {"role": "button", "name": "Save draft", "target": null, "text": null,
                 "name_mismatch": true}]}),
        ],
    );
    scenario(&script, |broker| async move {
        let miss = "no matches: --name matches a whole name or part of one, ignoring case";
        for (request, closest) in [("r1", ""), ("r2", r#"; closest names: "Save draft""#)] {
            let refused = ask(&broker, agent, request, find_role(Some("Save drafts"))).await;
            assert_eq!(
                ("not_found".to_owned(), format!("{miss}{closest}")),
                failed(&refused)
            );
        }
    });
}

fn urls_of(role: &str, name: &str, resolved: &[Value]) -> Vec<Option<String>> {
    let agent = session("agent");
    let found: Vec<Value> = (0..resolved.len())
        .map(|index| {
            json!({"role": role, "name": format!("Item {index}"), "target": format!("t{index}"),
                   "text": null, "name_mismatch": false})
        })
        .collect();
    let mut replies = vec![inert(), json!({"operation": "find", "result": found})];
    replies.extend(
        resolved
            .iter()
            .map(|url| json!({"operation": "resolve_url", "result": url})),
    );
    let script = script(name, replies);
    let mut command = find_role(None);
    if let Command::PageFind {
        lookup, with_url, ..
    } = &mut command
    {
        lookup.query = role.to_owned();
        *with_url = true;
    }
    let urls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let kept = std::rc::Rc::clone(&urls);
    scenario(&script, |broker| async move {
        let found = ask(&broker, agent, "r1", command).await;
        kept.borrow_mut().extend(
            rows(succeeded(&found))
                .iter()
                .map(|row| match row.get("url") {
                    Some(Wire::String(url)) => url.to_utf8(),
                    Some(Wire::Null) => None,
                    other => panic!("url is {other:?}"),
                }),
        );
    });
    urls.take()
}

#[test]
fn an_image_url_comes_back_without_credentials_or_signatures() {
    assert_eq!(
        [
            Some("https://cdn.example/a/shoe.jpg?w=640&q=75"),
            Some("https://cdn.example/b.png?X-Amz-Signature=[redacted]&w=2"),
            Some("data:image/png;base64,..."),
            Some("blob:https://shop.example/1b9d"),
            None,
        ]
        .map(|url| url.map(str::to_owned))
        .to_vec(),
        urls_of(
            "img",
            "img-urls",
            &[
                json!("https://cdn.example/a/shoe.jpg?w=640&q=75"),
                json!("https://ann:pw@cdn.example/b.png?X-Amz-Signature=5f2c&w=2#top"),
                json!("data:image/png;base64,..."),
                json!("blob:https://shop.example/1b9d"),
                json!(null),
            ]
        )
    );
}

#[test]
fn a_link_url_comes_back_as_the_page_has_it() {
    let url = "https://shop.example/reset?token=abc#form";
    assert_eq!(
        vec![Some(url.to_owned())],
        urls_of("link", "link-urls", &[json!(url)])
    );
}

#[test]
fn repeated_find_rows_are_told_apart_by_the_text_around_them() {
    let agent = session("agent");
    let save = |target: &str| {
        json!({"role": "button", "name": "Save", "target": target, "text": null,
               "name_mismatch": false})
    };
    let script = script(
        "twins",
        vec![
            inert(),
            json!({"operation": "find", "result": [save("t1"), save("t2")]}),
            json!({"operation": "row_texts", "result": ["Billing address", "Shipping address"]}),
        ],
    );
    scenario(&script, |broker| async move {
        let found = ask(&broker, agent, "r1", find_role(None)).await;
        let rows = rows(succeeded(&found));
        assert_eq!(2, rows.len(), "{rows:?}");
        assert!(
            rows.iter().all(|row| row.get("within").is_some()),
            "{rows:?}"
        );
    });
    assert_eq!(
        vec![json!(["t1", "t2"])],
        asked_arguments(&script, "row_texts")
            .iter()
            .map(|arguments| arguments["targets"].clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_url_wait_passes_its_glob_and_timeout_to_the_adapter() {
    let agent = session("agent");
    let script = script(
        "wait",
        vec![
            inert(),
            json!({"operation": "wait_for_url", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        let waited = ask(
            &broker,
            agent,
            "r1",
            Command::PageWaitUrl {
                tab: None,
                url_glob: "**/done".to_owned(),
                timeout_ms: 2_500,
            },
        )
        .await;
        assert!(succeeded(&waited).is_empty());
    });
    let waits = asked_arguments(&script, "wait_for_url");
    assert_eq!(
        vec![(json!("**/done"), json!(2_500))],
        waits
            .iter()
            .map(|arguments| (
                arguments["url_glob"].clone(),
                arguments["timeout_ms"].clone()
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_hidden_ref_wait_is_refused_for_a_ref_never_issued() {
    let agent = session("agent");
    let script = script("hidden", vec![inert()]);
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            Command::PageWaitRef {
                tab: None,
                reference: reference("@e3"),
                state: WaitState::Hidden,
                timeout_ms: 1_000,
            },
        )
        .await;
        assert_eq!("not_found", failed(&refused).0);
    });
    assert!(asked_arguments(&script, "wait_for_element").is_empty());
}

#[test]
fn a_long_element_text_is_truncated_with_a_way_to_read_all_of_it() {
    let agent = session("agent");
    let long = "word ".repeat(40_000);
    let script = script(
        "long",
        vec![
            inert(),
            page(&json!([button("t1", "Read")])),
            json!({"operation": "inspect_element",
                   "result": {"kind": "text", "input_type": null,
                              "rendered_text": {"parts": [{"kind": "text", "text": long}]}}}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let read = ask(&broker, agent, "r2", get("@e1", Inspection::Text)).await;
        let result = succeeded(&read);
        assert_eq!(Some(&Wire::Bool(true)), result.get("truncated"));
        assert_eq!(
            vec!["betake get text @REF --full".to_owned()],
            texts(result, "recovery")
        );
    });
}

fn changed() -> Value {
    json!({"event": "document_changed", "data": {"tab_id": "tab-1"}})
}

#[test]
fn a_document_change_after_a_snapshot_makes_its_refs_stale() {
    let agent = session("agent");
    let script = script(
        "changed",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "get_url", "send": [changed()], "result": "https://example.com/"}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        ask(&broker, agent, "r2", Command::PageGetUrl { tab: None }).await;
        let refused = ask(&broker, agent, "r3", get("@e1", Inspection::Value)).await;
        assert_eq!("stale_ref", failed(&refused).0, "{:?}", failed(&refused));
    });
    assert!(asked_arguments(&script, "inspect_element").is_empty());
}

#[test]
fn a_document_change_while_a_snapshot_is_captured_withholds_its_refs() {
    let agent = session("agent");
    let mut captured = page(&json!([field("t1")]));
    captured["send"] = json!([changed()]);
    let script = script("racing", vec![inert(), captured]);
    scenario(&script, |broker| async move {
        let refused = ask(&broker, agent, "r1", snapshot()).await;
        assert_eq!(
            "browser_state_changed",
            failed(&refused).0,
            "{:?}",
            failed(&refused)
        );
        let read = ask(&broker, agent, "r2", get("@e1", Inspection::Value)).await;
        assert_eq!("not_found", failed(&read).0, "{:?}", failed(&read));
    });
}

fn first_tab() -> TabId {
    TabId::parse("tab-1").expect("a tab id")
}

fn active_refs(broker: &Broker, owner: betake_core::SessionId) -> usize {
    broker.with_refs(owner, |refs| refs.active(first_tab()).count())
}

#[test]
fn closing_a_tab_drops_its_refs_and_its_modal_check() {
    let agent = session("agent");
    let script = script(
        "closed",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "close_tab", "result": null, "repeat": true}),
            created("tab-2"),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        assert_eq!(1, active_refs(&broker, agent));
        let closed = ask(
            &broker,
            agent,
            "r2",
            Command::TabClose {
                tab: reference("tab-1"),
            },
        )
        .await;
        succeeded(&closed);
        assert_eq!(0, active_refs(&broker, agent));
        assert!(!broker.modal_checked.borrow().contains_key(&agent));
    });
}

#[test]
fn reclaiming_an_idle_session_drops_the_refs_of_the_tabs_it_unloads() {
    let agent = session("agent");
    let script = script(
        "reclaimed",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "close_tab", "result": null, "repeat": true}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        assert_eq!(1, active_refs(&broker, agent));
        broker.reclaim(agent).await;
        assert_eq!(0, active_refs(&broker, agent));
        assert!(!broker.modal_checked.borrow().contains_key(&agent));
    });
    assert!(
        script
            .asked()
            .contains(&json!(["close_tab", {"tab_id": "tab-1"}]))
    );
}

#[test]
fn a_shown_file_viewer_fails_the_wait_as_unobservable_without_suspecting_a_crash() {
    let agent = session("agent");
    let script = script(
        "viewer",
        vec![
            inert(),
            json!({"operation": "wait_for_text", "error": {"kind": "viewer_shown"}}),
        ],
    );
    scenario(&script, |broker| async move {
        let waited = ask(
            &broker,
            agent,
            "r1",
            Command::PageWaitText {
                tab: None,
                text: "Ready".to_owned(),
                timeout_ms: 1_000,
            },
        )
        .await;
        assert_eq!(
            (
                "observation_failed".to_owned(),
                betake_observation::VIEWER_DETAIL.to_owned()
            ),
            failed(&waited)
        );
    });
    assert!(asked_arguments(&script, "check_health").is_empty());
}

#[test]
fn refs_from_a_browser_that_restarted_during_the_snapshot_are_withheld() {
    let agent = session("agent");
    let mut captured = page(&json!([field("t1")]));
    captured["await_sync"] = json!(true);
    let script = script("restarted", vec![inert(), captured]);
    scenario(&script, |broker| async move {
        let snapshotting = ask(&broker, agent, "r1", snapshot());
        let restarting = async {
            while broker.lifecycle.borrow().in_use() == 0 {
                tokio::task::yield_now().await;
            }
            let generation = broker.lifecycle.borrow().generation();
            let effects = broker.mark_unhealthy(generation, ErrorCode::BrowserCrashed);
            settle(&broker).await;
            effects
        };
        let (snapshotted, effects) = tokio::join!(snapshotting, restarting);
        assert_eq!(
            (
                "browser_state_changed".to_owned(),
                "the browser stopped or restarted during the request; re-observe before acting"
                    .to_owned()
            ),
            failed(&snapshotted)
        );
        assert_eq!(0, active_refs(&broker, agent));
        broker.apply(effects, None).await;
    });
}

#[test]
fn a_scoped_snapshot_captures_its_ref_and_keeps_the_ref_it_already_held() {
    let agent = session("agent");
    let script = script(
        "scoped",
        vec![
            inert(),
            page(&json!([field("t1")])),
            page(&json!([field("t1")])),
            json!({"operation": "same_elements", "result": [0]}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let scoped = ask(
            &broker,
            agent,
            "r2",
            Command::PageSnapshot {
                tab: None,
                scope: Some(reference("@e1")),
                interactive: false,
                full: false,
            },
        )
        .await;
        let content = text(succeeded(&scoped), "content");
        assert!(content.contains("[ref=e1]"), "{content}");
    });
    assert_eq!(
        vec![Value::Null, json!("t1")],
        asked_arguments(&script, "capture")
            .iter()
            .map(|arguments| arguments["target"].clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_ref_pushed_out_by_a_later_snapshot_is_stale_and_says_what_replaced_it() {
    let agent = session("agent");
    let crowd: Vec<Value> = (1..=1_000)
        .map(|index| button(&format!("t{index}"), "More"))
        .collect();
    let script = script(
        "superseded",
        vec![
            inert(),
            page(&json!([field("t0")])),
            page(&Value::Array(crowd)),
            json!({"operation": "same_elements", "result": vec![Value::Null; 1_000]}),
            json!({"operation": "same_elements", "result": [null], "repeat": true}),
            page(&json!([field("t0")])),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let crowded = ask(
            &broker,
            agent,
            "r2",
            Command::PageSnapshot {
                tab: None,
                scope: None,
                interactive: false,
                full: true,
            },
        )
        .await;
        succeeded(&crowded);
        let refused = ask(&broker, agent, "r3", get("@e1", Inspection::Value)).await;
        assert_eq!(
            (
                "stale_ref".to_owned(),
                "ref is stale: a later snapshot replaced it".to_owned()
            ),
            failed(&refused)
        );
    });
    assert!(asked_arguments(&script, "inspect_element").is_empty());
}

#[test]
fn another_session_cannot_use_refs_this_session_was_given() {
    let agent = session("agent");
    let other = session("other");
    let script = script(
        "isolated",
        vec![inert(), page(&json!([field("t1")])), created("tab-2")],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let refused = ask(&broker, other, "o1", get("@e1", Inspection::Value)).await;
        assert_eq!("not_found", failed(&refused).0);
        assert_eq!(1, active_refs(&broker, agent));
    });
    assert!(asked_arguments(&script, "inspect_element").is_empty());
}

#[test]
fn a_ref_wait_passes_the_element_and_state_its_ref_names() {
    let agent = session("agent");
    let script = script(
        "element",
        vec![
            inert(),
            page(&json!([field("t1")])),
            json!({"operation": "wait_for_element", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        ask(&broker, agent, "r1", snapshot()).await;
        let waited = ask(
            &broker,
            agent,
            "r2",
            Command::PageWaitRef {
                tab: None,
                reference: reference("@e1"),
                state: WaitState::Visible,
                timeout_ms: 1_500,
            },
        )
        .await;
        succeeded(&waited);
    });
    assert_eq!(
        vec![json!({"tab_id": "tab-1", "target": "t1", "state": "visible", "timeout_ms": 1_500})],
        asked_arguments(&script, "wait_for_element")
    );
}

#[test]
fn a_text_wait_its_deadline_cuts_off_times_out_and_cancels_the_adapter_wait() {
    let agent = session("agent");
    let script = script(
        "silent",
        vec![
            inert(),
            json!({"operation": "wait_for_text", "await_cancel": true}),
        ],
    );
    scenario(&script, |broker| async move {
        let waiting = ask_within(
            &broker,
            agent,
            "r1",
            Command::PageWaitText {
                tab: None,
                text: "Ready".to_owned(),
                timeout_ms: 1_000,
            },
            Some(1_000),
        );
        let alongside = async {
            settle(&broker).await;
            advance(&broker, 1_000_000).await;
            settle(&broker).await;
        };
        let (waited, ()) = tokio::join!(waiting, alongside);
        assert_eq!("wait_timeout", failed(&waited).0, "{:?}", failed(&waited));
    });
    assert_eq!(1, script.cancels());
}
