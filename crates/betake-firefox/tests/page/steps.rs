use std::collections::VecDeque;

use betake_adapter_protocol::types::{
    AdapterError, ElementWaitState, ErrorCode, LookupKind, PageLoad, RenderedText, SnapshotEntry,
    View,
};
use betake_adapter_protocol::{ElementTarget, Json as PageJson, JsonArray, JsonObject, TabId};
use betake_firefox::page::{
    HARD_OUTPUT_BYTES, Host, MAX_PENDING_LOADS_PER_TAB, PROTECTION_COOKIE_PATTERNS, PageLoads,
    REPLACEMENT_POLL_MS, TARGETS_TOO_LARGE_DETAIL, Target, WAIT_POLL_MS,
};
use betake_firefox::wire::event::Event;
use betake_firefox::wire::ids::TabHandle;
use betake_firefox::wire::json::Object;
use serde_json::{Value, json};

use super::host::{Replay, block_on};

const PAPER_TEXT: &str = "Atlas of estuary channels\n\nPlate two shows the northern delta";
const URL: &str = "https://example.test/";
const DEEPEST: usize = 5_000;

fn method(key: &Value) -> &str {
    key["method"].as_str().unwrap()
}

fn replying(replies: impl IntoIterator<Item = Value>) -> Replay {
    let mut replies: VecDeque<Value> = replies.into_iter().collect();
    Replay::answering(move |_, _| replies.pop_front().unwrap())
}

fn always(reply: Value) -> Replay {
    Replay::answering(move |_, _| reply.clone())
}

fn page_runs(host: &Replay) -> usize {
    host.asked
        .iter()
        .filter(|key| method(key) == "page_run")
        .count()
}

fn settled(host: &mut Replay, timeout_ms: i64) -> Result<(), AdapterError> {
    let mut page = betake_firefox::page::Page::new(host, TabHandle::new("tab"));
    block_on(page.settle(false, 50, timeout_ms))
}

fn refusal(error: AdapterError) -> (ErrorCode, String) {
    if let AdapterError::Failed(failure) = error {
        return (failure.code, failure.detail);
    }
    if let AdapterError::DriverFailure(failure) = error {
        return (failure.code, failure.detail);
    }
    panic!("{error:?} is no refusal")
}

fn element() -> ElementTarget {
    ElementTarget::new("[0, \"top\", \"1\"]").unwrap()
}

#[test]
fn settle_retries_at_once_in_the_document_that_replaced_its_own() {
    let mut host = replying([json!({"gone": true}), json!({"value": null})]);
    settled(&mut host, 5_000).unwrap();
    assert_eq!(2, page_runs(&host));
    assert_eq!(0, host.now_ms());
}

#[test]
fn settle_polls_briefly_until_a_replacement_document_is_current() {
    let mut host = replying([
        json!({"gone": true}),
        json!({"gone": true}),
        json!({"value": null}),
    ]);
    settled(&mut host, 5_000).unwrap();
    assert_eq!(3, page_runs(&host));
    assert!(host.now_ms() >= REPLACEMENT_POLL_MS);
    assert!(host.now_ms() < WAIT_POLL_MS);
}

#[test]
fn settle_holds_while_the_page_has_requests_in_flight() {
    let mut host = always(json!({"value": null})).holding_until(WAIT_POLL_MS * 3);
    settled(&mut host, 5_000).unwrap();
    assert_eq!(1, page_runs(&host));
    assert!(host.now_ms() >= WAIT_POLL_MS * 3);
}

#[test]
fn requests_that_never_end_hold_a_settle_only_to_its_timeout() {
    let mut host = always(json!({"value": null})).holding_until(u64::MAX);
    settled(&mut host, 300).unwrap();
    assert_eq!(0, page_runs(&host));
    assert_eq!(300, host.now_ms());
}

#[test]
fn settling_a_pdf_tab_needs_no_page_script() {
    let mut host = always(json!({"viewer": true}));
    settled(&mut host, 5_000).unwrap();
    assert_eq!(1, host.asked.len());
}

#[test]
fn waiting_for_text_keeps_polling_while_the_pdf_loads() {
    let mut texts = VecDeque::from([
        json!({"loading": true}),
        json!({"text": PAPER_TEXT, "whole": true}),
    ]);
    let mut host = Replay::answering(move |key, _| match method(key) {
        "viewer_text" => texts.pop_front().unwrap(),
        _ => json!({"viewer": true}),
    });
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.wait_for_text("northern delta", 5_000)).unwrap();
    let waits: Vec<f64> = host
        .asked
        .iter()
        .filter(|key| method(key) == "viewer_text")
        .map(|key| key["params"]["waitMs"].as_f64().unwrap())
        .collect();
    assert_eq!(vec![0.0, 0.0], waits);
}

#[test]
fn an_element_wait_polls_until_the_element_shows() {
    let mut host = replying([json!({"value": false}), json!({"value": true})]);
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.wait_for_element(&element(), ElementWaitState::Visible, 5_000)).unwrap();
    assert_eq!(2, host.asked.len());
    assert_eq!(WAIT_POLL_MS, host.now_ms());
}

#[test]
fn an_element_that_never_shows_times_out() {
    let mut host = always(json!({"value": false}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    let error =
        block_on(page.wait_for_element(&element(), ElementWaitState::Visible, 250)).unwrap_err();
    assert_eq!(
        (ErrorCode::WaitTimeout, "element wait timed out".to_owned()),
        refusal(error)
    );
}

#[test]
fn a_url_wait_matches_the_tab_address_against_its_glob() {
    let mut urls = VecDeque::from([
        "https://example.test/start",
        "https://example.test/done?step=2",
    ]);
    let mut host =
        Replay::answering(move |_, _| json!({"url": urls.pop_front().unwrap(), "title": ""}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.wait_for_url("*/done?*", 5_000)).unwrap();
    assert_eq!(2, host.asked.len());
}

#[test]
fn a_throwing_page_script_is_an_observation_failure() {
    let mut host = always(json!({"thrown": "Error: nope"}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    let error = block_on(page.run_page_script("() => 1", &PageJson::Null)).unwrap_err();
    assert!(matches!(error, AdapterError::DriverFailure(_)));
    assert_eq!(ErrorCode::ObservationFailed, refusal(error).0);
}

#[test]
fn page_scripts_on_a_pdf_tab_name_the_commands_that_work() {
    let mut host = always(json!({"viewer": true}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    let error = block_on(page.run_page_script("() => 1", &PageJson::Null)).unwrap_err();
    assert!(matches!(error, AdapterError::ViewerShown));
}

#[test]
fn a_page_script_returns_the_value_it_was_given() {
    let mut argument = JsonObject::new();
    argument.insert("count", PageJson::Int(3));
    argument.insert(
        "ratio",
        PageJson::Float(betake_adapter_protocol::FiniteF64::new(0.5).unwrap()),
    );
    argument.insert(
        "rows",
        PageJson::Array(JsonArray::from(vec![
            PageJson::String("café".to_owned()),
            PageJson::Bool(true),
            PageJson::Null,
        ])),
    );
    let argument = PageJson::Object(argument);
    let mut host =
        always(json!({"value": {"count": 3, "ratio": 0.5, "rows": ["café", true, null]}}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    let returned = block_on(page.run_page_script("(arg) => arg", &argument)).unwrap();
    assert_eq!(argument, returned);
    let sent = &host.asked[0];
    assert_eq!("(arg) => arg", sent["source"].as_str().unwrap());
    assert_eq!(
        (Some(3.0), Some(0.5), &json!(["café", true, null])),
        (
            sent["arg"]["count"].as_f64(),
            sent["arg"]["ratio"].as_f64(),
            &sent["arg"]["rows"]
        )
    );
}

fn event(message: Value) -> Event {
    let message = betake_firefox::wire::json::Json::parse(&message.to_string())
        .unwrap()
        .into_object()
        .unwrap();
    Event::decode(&message).unwrap()
}

fn known_tab(handle: &TabHandle) -> Option<TabId> {
    (handle.as_str() == "1").then(|| TabId::new("tab-1"))
}

#[test]
fn a_page_load_event_reaches_its_tab() {
    let mut loads = PageLoads::default();
    for message in [
        json!({"name": "page_load", "tab": "1", "url": URL, "status": 403}),
        json!({"name": "page_load", "tab": "9", "url": URL, "status": 200}),
    ] {
        loads.route(&event(message), known_tab);
    }
    let tab = TabId::new("tab-1");
    assert_eq!(vec![tab.clone()], loads.tab_ids());
    assert_eq!(
        vec![PageLoad {
            url: URL.to_owned(),
            status: Some(403)
        }],
        loads.take(&tab)
    );
}

#[test]
fn a_closed_tab_drops_its_loads() {
    let mut loads = PageLoads::default();
    for message in [
        json!({"name": "page_load", "tab": "1", "url": URL, "status": 200}),
        json!({"name": "tab_closed", "tab": "1"}),
    ] {
        loads.route(&event(message), known_tab);
    }
    assert!(loads.tab_ids().is_empty());
}

fn load(url: &str, status: impl Into<betake_firefox::wire::json::Json>) -> Object {
    Object::new().with("url", url).with("status", status)
}

#[test]
fn loads_are_kept_per_tab_and_taken_once() {
    let mut loads = PageLoads::default();
    let first = TabId::new("tab-1");
    let second = TabId::new("tab-2");
    loads.loaded(&first, &load(URL, 403_i64));
    loads.loaded(&first, &load(URL, 200_i64));
    loads.loaded(&second, &load("status", "200"));
    assert_eq!(vec![first.clone()], loads.tab_ids());
    assert_eq!(
        vec![
            PageLoad {
                url: URL.to_owned(),
                status: Some(403)
            },
            PageLoad {
                url: URL.to_owned(),
                status: Some(200)
            },
        ],
        loads.take(&first)
    );
    assert!(loads.take(&first).is_empty());
    assert!(loads.tab_ids().is_empty());
}

#[test]
fn a_tab_keeps_only_its_latest_loads() {
    let mut loads = PageLoads::default();
    let tab = TabId::new("tab-1");
    for status in 0..MAX_PENDING_LOADS_PER_TAB + 2 {
        loads.loaded(&tab, &load(URL, i64::try_from(status).unwrap()));
    }
    let taken = loads.take(&tab);
    assert_eq!(MAX_PENDING_LOADS_PER_TAB, taken.len());
    assert_eq!(
        Some(i64::try_from(MAX_PENDING_LOADS_PER_TAB + 1).unwrap()),
        taken.last().unwrap().status
    );
}

#[test]
fn patterns_use_only_the_globs_the_parent_matches() {
    for pattern in PROTECTION_COOKIE_PATTERNS {
        let name = pattern.strip_suffix('*').unwrap_or(pattern);
        assert!(!name.is_empty(), "{pattern}");
        assert!(
            name.chars().all(
                |character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
            ),
            "{pattern}"
        );
    }
}

fn deep_page() -> Replay {
    let entries: Vec<Value> = (0..=DEEPEST)
        .map(|depth| match depth {
            0 => json!({"depth": 0, "role": "document"}),
            DEEPEST => json!({"depth": depth, "role": "button", "name": "Deepest", "ref": depth.to_string(), "hit": true}),
            _ => json!({"depth": depth, "role": "group", "ref": depth.to_string()}),
        })
        .collect();
    let observed =
        json!({"value": {"ready": true, "document": "top", "url": URL, "entries": entries}});
    Replay::answering(move |key, _| match method(key) {
        "describe_tab" => json!({"url": URL, "title": "deep"}),
        _ => observed.clone(),
    })
}

fn on_a_small_stack<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap()
}

fn deepest() -> ElementTarget {
    ElementTarget::new(format!("[0, \"top\", \"{DEEPEST}\"]")).unwrap()
}

#[test]
fn a_page_nested_five_thousand_levels_is_captured_without_recursion() {
    let depths = on_a_small_stack(|| {
        let mut host = deep_page();
        let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
        let snapshot = block_on(page.capture(None)).unwrap();
        snapshot
            .document
            .entries
            .entries()
            .iter()
            .map(SnapshotEntry::depth)
            .collect::<Vec<_>>()
    });
    assert_eq!(DEEPEST + 1, depths.len());
    assert_eq!(Some(&i64::try_from(DEEPEST).unwrap()), depths.last());
}

#[test]
fn text_is_found_at_the_bottom_of_a_page_nested_five_thousand_levels() {
    let found = on_a_small_stack(|| {
        let mut host = deep_page();
        let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
        block_on(page.find(LookupKind::Text, "Deepest", None, None)).unwrap()
    });
    let targets: Vec<Option<ElementTarget>> = found.into_iter().map(|item| item.target).collect();
    assert!(targets.contains(&Some(deepest())), "{targets:?}");
}

#[test]
fn the_deepest_element_of_a_page_nested_five_thousand_levels_is_captured_alone() {
    let snapshot = on_a_small_stack(|| {
        let mut host = deep_page();
        let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
        block_on(page.capture(Some(&deepest()))).unwrap()
    });
    let entries = snapshot.document.entries.entries();
    assert_eq!(1, entries.len());
    let SnapshotEntry::Node(node) = &entries[0] else {
        panic!("the deepest element is no node");
    };
    assert_eq!(
        ("button", Some(deepest())),
        (node.role.as_str(), node.target.clone())
    );
}

const LONG_DOCUMENT_BYTES: usize = 64 * 1024;

fn buttons_in_a_long_document(count: usize) -> Replay {
    let document = "d".repeat(LONG_DOCUMENT_BYTES);
    let mut entries = vec![json!({"depth": 0, "role": "document"})];
    entries.extend((0..count).map(|index| {
        json!({"depth": 1, "role": "button", "name": format!("Button {index}"), "ref": index.to_string(), "hit": true})
    }));
    let observed =
        json!({"value": {"ready": true, "document": document, "url": URL, "entries": entries}});
    Replay::answering(move |key, _| match method(key) {
        "describe_tab" => json!({"url": URL, "title": "long"}),
        _ => observed.clone(),
    })
}

#[test]
fn many_targets_in_one_long_document_are_returned_within_the_output_limit() {
    let count = HARD_OUTPUT_BYTES / LONG_DOCUMENT_BYTES / 2;
    let mut host = buttons_in_a_long_document(count);
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    let snapshot = block_on(page.capture(None)).unwrap();
    let targets = snapshot
        .document
        .entries
        .entries()
        .iter()
        .filter(|entry| matches!(entry, SnapshotEntry::Node(node) if node.target.is_some()))
        .count();
    assert_eq!(count, targets);
}

#[test]
fn targets_beyond_the_output_limit_are_refused_before_they_are_written() {
    let count = HARD_OUTPUT_BYTES / LONG_DOCUMENT_BYTES + 1;
    for lookup in [false, true] {
        let mut host = buttons_in_a_long_document(count);
        let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
        let error = if lookup {
            block_on(page.find(LookupKind::Role, "button", None, None)).unwrap_err()
        } else {
            block_on(page.capture(None)).unwrap_err()
        };
        assert_eq!(
            (
                ErrorCode::OutputTooLarge,
                TARGETS_TOO_LARGE_DETAIL.to_owned()
            ),
            refusal(error)
        );
    }
}

fn large_handle() -> String {
    "1".repeat(HARD_OUTPUT_BYTES / 4)
}

fn tokens_within_the_output_limit() -> usize {
    HARD_OUTPUT_BYTES / Target::new(0, "top", large_handle()).token_len()
}

fn too_many_targets() -> (ErrorCode, String) {
    (
        ErrorCode::OutputTooLarge,
        TARGETS_TOO_LARGE_DETAIL.to_owned(),
    )
}

fn one_control_marked(marks: usize) -> Result<RenderedText, AdapterError> {
    let control = Target::new(0, "top", large_handle()).token().unwrap();
    let parts: Vec<Value> = (0..marks)
        .map(|_| json!({"control": 0, "value": null, "placeholder": null, "shown": null}))
        .collect();
    let mut host = always(json!({"value": {"frames": [], "parts": parts}}));
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.read_rendered_text(None, &[control], &[]))
}

#[test]
fn one_control_marked_again_and_again_is_refused_past_the_output_limit() {
    let fits = tokens_within_the_output_limit();
    assert_eq!(fits, one_control_marked(fits).unwrap().parts.len());
    assert_eq!(
        too_many_targets(),
        refusal(one_control_marked(fits + 1).unwrap_err())
    );
}

fn large_clickables(count: usize) -> Result<View, AdapterError> {
    let handle = large_handle();
    let found: Vec<Value> = (0..count)
        .map(|_| json!({"$element": handle, "$document": "top"}))
        .collect();
    let details: Vec<Value> = (0..count)
        .map(|index| json!([index * 10, 0, 10, 10, "Open"]))
        .collect();
    let clickables =
        json!({"value": {"found": found, "described": {"details": details, "absorbed": []}}});
    let mut host = Replay::answering(move |key, _| match method(key) {
        "page_image" => json!({"png": "cG5n", "width": 800, "height": 600}),
        _ => match key["script"].as_str().unwrap() {
            "LOOK_SETTLE_SCRIPT" => json!({"value": null}),
            "VIEWPORT_SCRIPT" => json!({"value": [800, 600]}),
            "SCROLL_SCRIPT" => json!({"value": [0, 0]}),
            "SCALE_SOURCE" => json!({"value": 2}),
            "CLICKABLES_SOURCE" => clickables.clone(),
            "FRAME_BOXES_SOURCE" => json!({"value": []}),
            script => panic!("{script}"),
        },
    });
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.capture_view(None, &[], &[], None, &[]))
}

#[test]
fn clickables_whose_targets_pass_the_output_limit_are_refused() {
    let fits = tokens_within_the_output_limit();
    assert_eq!(fits, large_clickables(fits).unwrap().clickables.len());
    assert_eq!(
        too_many_targets(),
        refusal(large_clickables(fits + 1).unwrap_err())
    );
}

fn redacted_in(region: &Value) -> Result<View, AdapterError> {
    let mut host = Replay::answering(move |key, _| match method(key) {
        "page_image" => json!({"png": "cG5n", "width": 50, "height": 100}),
        _ => match key["script"].as_str().unwrap() {
            "LOOK_SETTLE_SCRIPT" => json!({"value": null}),
            "VIEWPORT_SCRIPT" => json!({"value": [800, 600]}),
            "SCROLL_SCRIPT" => json!({"value": [0, 0]}),
            "SCALE_SOURCE" => json!({"value": 1}),
            "BOX_SOURCE" => json!({"value": [10, 20, 100, 40]}),
            "CLICKABLES_SOURCE" => {
                json!({"value": {"found": [], "described": {"details": [], "absorbed": []}}})
            }
            "FRAME_BOXES_SOURCE" => json!({"value": []}),
            script => panic!("{script}"),
        },
    });
    let side = |name: &str| {
        betake_adapter_protocol::FiniteF64::new(region[name].as_f64().unwrap()).unwrap()
    };
    let region = betake_adapter_protocol::types::Bounds {
        x: side("x"),
        y: side("y"),
        width: side("width"),
        height: side("height"),
    };
    let mut page = betake_firefox::page::Page::new(&mut host, TabHandle::new("tab"));
    block_on(page.capture_view(None, &[], &[], Some(&region), &[element()]))
}

#[test]
fn a_filled_field_reaching_the_region_by_a_sliver_is_still_redacted() {
    let sliver = redacted_in(&json!({"x": 108, "y": 0, "width": 50, "height": 100})).unwrap();
    assert_eq!(
        vec![[0.0, 20.0, 2.0, 40.0]],
        sliver
            .redactions
            .iter()
            .map(|found| [
                found.x.get(),
                found.y.get(),
                found.width.get(),
                found.height.get()
            ])
            .collect::<Vec<_>>()
    );
    let elsewhere = redacted_in(&json!({"x": 300, "y": 300, "width": 50, "height": 50})).unwrap();
    assert!(elsewhere.redactions.is_empty());
}
