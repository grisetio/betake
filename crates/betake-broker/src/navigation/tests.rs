use betake_core::Command;
use betake_journal::{ReportDays, SiteBreaker, Timestamp};
use betake_protocol::Object;
use betake_values::CanonicalUrl;
use serde_json::{Value, json};

use crate::workspace::tests::{
    Scripted, advance, ask, ask_within, created, failed, scenario, session, settle, succeeded, text,
};

const ABLE: [&str; 4] = ["core", "observe", "page_signals", "downloads"];
const FAR_REOPENING: i64 = 4_102_444_800;

fn address(url: &str) -> CanonicalUrl {
    CanonicalUrl::parse(url).expect("a canonical url")
}

fn signals(url: &str) -> Value {
    json!({
        "url": url,
        "title": "Example Domain",
        "status": 200,
        "frame_urls": [],
        "cookie_names": [],
        "abck_state": "absent",
        "body_prefix": "Example Domain. This domain is for use in documentation examples.",
        "body_length": 1_200,
        "link_count": 4,
        "control_count": 0,
        "content_type": "text/html",
    })
}

fn landing(url: &str) -> Vec<Value> {
    vec![
        json!({"operation": "read_current_page_signals", "result": signals(url), "repeat": true}),
        json!({"operation": "read_page_signals", "result": signals(url), "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "shown_file", "result": null, "repeat": true}),
        json!({"operation": "take_downloads", "result": [], "repeat": true}),
    ]
}

fn script(name: &str, replies: Vec<Value>) -> Scripted {
    Scripted::able(name, &ABLE, &Value::Array(replies))
}

fn keys(result: &Object) -> Vec<String> {
    result.iter().filter_map(|(key, _)| key.to_utf8()).collect()
}

fn operations(asked: &[Value]) -> Vec<String> {
    asked
        .iter()
        .filter_map(|request| request[0].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn a_page_opens_in_its_lazily_made_tab_and_its_load_is_journaled_under_its_site() {
    let agent = session("agent");
    let url = "https://example.com/";
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        json!({"operation": "navigate",
               "arguments": {"tab_id": "tab-1", "url": url, "wait_until": "domcontentloaded"},
               "send": [{"event": "page_loaded",
                         "data": {"tab_id": "tab-1", "load": {"url": url, "status": 200}}}],
               "result": {"tab_id": "tab-1", "url": url, "title": "Example Domain"}}),
    ];
    replies.extend(landing(url));
    replies.push(json!({"operation": "stop", "result": null}));
    let script = script("open", replies);
    scenario(&script, |broker| async move {
        let opened = ask(
            &broker,
            agent,
            "r1",
            Command::PageOpen {
                tab: None,
                url: address(url),
            },
        )
        .await;
        let result = succeeded(&opened);
        assert_eq!(["tab_id", "final_url", "title"], keys(result).as_slice());
        assert_eq!(
            (
                "tab-1".to_owned(),
                url.to_owned(),
                "Example Domain".to_owned()
            ),
            (
                text(result, "tab_id"),
                text(result, "final_url"),
                text(result, "title")
            )
        );
        let now = Timestamp::from_unix_micros(broker.clock.wall().as_micros()).expect("now");
        let report = broker
            .recorder
            .borrow_mut()
            .journal()
            .expect("a journal")
            .page_load_report(ReportDays::new(1).expect("a day"), false, now)
            .expect("a report");
        let loads: Vec<(String, i64)> = report
            .rows
            .iter()
            .map(|row| (row.site.clone(), row.loads))
            .collect();
        assert_eq!(vec![("example.com".to_owned(), 1)], loads);
    });
}

#[test]
fn a_breaker_restored_from_the_journal_refuses_its_site_before_any_navigation() {
    let agent = session("agent");
    let script = script(
        "cooling",
        vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
            json!({"operation": "stop", "result": null}),
        ],
    )
    .breaking(vec![SiteBreaker {
        site: "example.com".to_owned(),
        level: 1,
        reopens_at: FAR_REOPENING,
    }]);
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            Command::PageOpen {
                tab: None,
                url: address("https://www.example.com/page"),
            },
        )
        .await;
        assert_eq!("site_cooling_down", failed(&refused).0);
        assert_eq!(
            1,
            broker.pacing.borrow().cooldowns(broker.clock.wall()).len()
        );
    });
    assert!(!operations(&script.asked()).contains(&"navigate".to_owned()));
}

#[test]
fn a_failed_navigation_names_its_reason() {
    let agent = session("agent");
    let script = script(
        "unresolved",
        vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
            json!({"operation": "navigate",
                   "error": {"kind": "navigation_failed", "reason": "name_not_resolved"}}),
            json!({"operation": "stop", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        let refused = ask(
            &broker,
            agent,
            "r1",
            Command::PageOpen {
                tab: None,
                url: address("https://missing.example.org/"),
            },
        )
        .await;
        assert_eq!(
            (
                "navigation_failed".to_owned(),
                "navigation failed: name_not_resolved".to_owned()
            ),
            failed(&refused)
        );
    });
}

#[test]
fn a_navigation_its_deadline_cuts_off_has_an_unknown_outcome() {
    let agent = session("agent");
    let script = script(
        "cut",
        vec![
            json!({"operation": "start", "result": null}),
            created("tab-1"),
            json!({"operation": "navigate", "await_cancel": true}),
            json!({"operation": "stop", "result": null}),
        ],
    );
    scenario(&script, |broker| async move {
        let opening = ask_within(
            &broker,
            agent,
            "r1",
            Command::PageOpen {
                tab: None,
                url: address("https://example.com/"),
            },
            Some(1_000),
        );
        let alongside = async {
            settle(&broker).await;
            advance(&broker, 1_000_000).await;
            settle(&broker).await;
        };
        let (cut_off, ()) = tokio::join!(opening, alongside);
        assert_eq!(
            (
                "unknown_outcome".to_owned(),
                "request exceeded its execution timeout".to_owned()
            ),
            failed(&cut_off)
        );
    });
}

#[test]
fn a_new_tab_with_an_address_opens_and_then_navigates() {
    let agent = session("agent");
    let url = "https://example.com/start";
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        json!({"operation": "navigate",
               "result": {"tab_id": "tab-1", "url": url, "title": "Start"}}),
    ];
    replies.extend(landing(url));
    replies.push(json!({"operation": "stop", "result": null}));
    let script = script("new", replies);
    scenario(&script, |broker| async move {
        let opened = ask(
            &broker,
            agent,
            "r1",
            Command::TabNew {
                private: false,
                url: Some(address(url)),
            },
        )
        .await;
        let result = succeeded(&opened);
        assert_eq!(["tab_id", "url", "title"], keys(result).as_slice());
        assert_eq!(url, text(result, "url"));
    });
    let asked = operations(&script.asked());
    let opened = asked.iter().position(|operation| operation == "create_tab");
    let navigated = asked.iter().position(|operation| operation == "navigate");
    assert!(opened < navigated, "{asked:?}");
}
