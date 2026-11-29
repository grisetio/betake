use std::cell::Cell;
use std::future::Future;
use std::rc::Rc;

use betake_core::Command;
use betake_core::navigation::Direction;
use betake_journal::{PageLoadReport, ReportDays, SiteBreaker, Timestamp};
use betake_protocol::Object;
use betake_values::CanonicalUrl;
use serde_json::{Value, json};

use crate::broker::Broker;
use crate::requests::Recorded;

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
        "shown_frame_urls": [],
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

const SHIELD: &str = "https://shield.example";
const POLL_US: u64 = 250_000;
const BLOCKED_TITLE: &str = "Secret restricted title";
const BLOCKED_BODY: &str = "Secret access words for account 4242";

fn titled(url: &str, title: &str) -> Value {
    let mut page = signals(url);
    page["title"] = json!(title);
    page["body_prefix"] = json!("Welcome");
    page["body_length"] = json!(7);
    page
}

fn blocked(url: &str, status: Option<u16>) -> Value {
    let mut page = signals(url);
    page["title"] = json!(BLOCKED_TITLE);
    page["status"] = json!(status);
    page["cookie_names"] = json!(["datadome"]);
    page["body_prefix"] = json!(BLOCKED_BODY);
    page["body_length"] = json!(BLOCKED_BODY.len());
    page
}

fn lands(url: &str, status: u16) -> Value {
    json!({"operation": "navigate", "arguments": {"url": url},
           "send": [{"event": "page_loaded",
                     "data": {"tab_id": "tab-1", "load": {"url": url, "status": status}}}],
           "result": {"tab_id": "tab-1", "url": url, "title": "Landed"}})
}

fn tail() -> Vec<Value> {
    vec![
        json!({"operation": "check_health", "result": null, "repeat": true}),
        json!({"operation": "settle", "result": null, "repeat": true}),
        json!({"operation": "shown_file", "result": null, "repeat": true}),
        json!({"operation": "take_downloads", "result": [], "repeat": true}),
        json!({"operation": "stop", "result": null}),
    ]
}

fn open(url: &str) -> Command {
    Command::PageOpen {
        tab: None,
        url: address(url),
    }
}

async fn ticking(broker: &Rc<Broker>, request: impl Future<Output = Rc<Recorded>>) -> Rc<Recorded> {
    let done = Cell::new(false);
    let asked = async {
        let recorded = request.await;
        done.set(true);
        recorded
    };
    let clock = async {
        while !done.get() {
            settle(broker).await;
            if !done.get() {
                advance(broker, POLL_US).await;
            }
        }
    };
    tokio::join!(asked, clock).0
}

fn saved_breakers(broker: &Broker) -> Vec<String> {
    broker
        .recorder
        .borrow_mut()
        .journal()
        .expect("a journal")
        .breaker_states()
        .expect("breakers")
        .into_iter()
        .map(|breaker| breaker.site)
        .collect()
}

fn report(broker: &Broker) -> PageLoadReport {
    let now = Timestamp::from_unix_micros(broker.clock.wall().as_micros()).expect("now");
    broker
        .recorder
        .borrow_mut()
        .journal()
        .expect("a journal")
        .page_load_report(ReportDays::new(1).expect("a day"), false, now)
        .expect("a report")
}

#[test]
fn an_automatic_check_that_clears_while_it_is_polled_returns_the_cleared_page() {
    let agent = session("agent");
    let url = format!("{SHIELD}/auto-clears");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 403),
        json!({"operation": "get_url", "result": url, "repeat": true}),
        json!({"operation": "get_title", "result": "Landed", "repeat": true}),
        json!({"operation": "read_current_page_signals",
               "result": titled(&url, "Just a moment...")}),
        json!({"operation": "read_current_page_signals",
               "result": titled(&url, "Home"), "repeat": true}),
        json!({"operation": "read_page_signals", "result": titled(&url, "Home"), "repeat": true}),
    ];
    replies.extend(tail());
    let script = script("clears", replies);
    scenario(&script, |broker| async move {
        let opened = ticking(&broker, ask(&broker, agent, "r1", open(&url))).await;
        assert_eq!(url, text(succeeded(&opened), "final_url"));
        assert!(saved_breakers(&broker).is_empty());
    });
    let polls = operations(&script.asked())
        .iter()
        .filter(|operation| *operation == "read_current_page_signals")
        .count();
    assert!(polls >= 2, "{polls}");
}

#[test]
fn an_automatic_check_that_never_clears_needs_a_human_and_cools_its_site() {
    let agent = session("agent");
    let url = format!("{SHIELD}/auto-stuck");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 403),
        json!({"operation": "get_url", "result": url, "repeat": true}),
        json!({"operation": "get_title", "result": "Landed", "repeat": true}),
        json!({"operation": "read_current_page_signals",
               "result": titled(&url, "Just a moment..."), "repeat": true}),
        json!({"operation": "read_page_signals",
               "result": titled(&url, "Just a moment..."), "repeat": true}),
    ];
    replies.extend(tail());
    let script = script("stuck", replies);
    scenario(&script, |broker| async move {
        let stuck = ticking(&broker, ask(&broker, agent, "r1", open(&url))).await;
        let (code, detail) = failed(&stuck);
        assert_eq!("challenge_needs_human", code, "{detail}");
        assert!(
            detail.starts_with(
                "cloudflare automatic did not clear, needs a human; shield.example reopens at "
            ),
            "{detail}"
        );
        let refused = ask(&broker, agent, "r2", open(&format!("{SHIELD}/clean"))).await;
        assert_eq!("site_cooling_down", failed(&refused).0);
        let revisits = [
            Command::PageReload { tab: None },
            Command::PageTraverse {
                tab: None,
                direction: Direction::Back,
            },
            Command::PageTraverse {
                tab: None,
                direction: Direction::Forward,
            },
            Command::TabNew {
                private: false,
                url: Some(address(&url)),
            },
        ];
        for (index, command) in revisits.into_iter().enumerate() {
            let refused = ask(&broker, agent, &format!("c{index}"), command).await;
            assert_eq!("site_cooling_down", failed(&refused).0);
        }
        assert_eq!(vec!["shield.example".to_owned()], saved_breakers(&broker));
        assert_eq!(
            vec!["shield.example".to_owned()],
            report(&broker)
                .rows
                .iter()
                .map(|row| row.site.clone())
                .collect::<Vec<_>>()
        );
    });
    let asked = operations(&script.asked());
    for never in ["click_challenge_checkbox", "reload", "traverse_history"] {
        assert!(!asked.contains(&never.to_owned()), "{asked:?}");
    }
    assert_eq!(
        1,
        asked
            .iter()
            .filter(|operation| *operation == "create_tab")
            .count()
    );
}

#[test]
fn a_blocked_page_fails_with_only_its_site_and_reopen_time() {
    let agent = session("agent");
    let url = format!("{SHIELD}/blocked/private-path?token=abc");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 403),
        json!({"operation": "read_current_page_signals",
               "result": blocked(&url, None), "repeat": true}),
        json!({"operation": "read_page_signals",
               "result": blocked(&url, Some(403)), "repeat": true}),
    ];
    replies.extend(tail());
    let script = script("blocked", replies);
    scenario(&script, |broker| async move {
        let refused = ticking(&broker, ask(&broker, agent, "r1", open(&url))).await;
        let (code, detail) = failed(&refused);
        assert_eq!("site_blocked", code, "{detail}");
        assert!(
            detail.starts_with(
                "shield.example blocked this load and offers nothing to solve; \
                 automated navigation reopens at "
            ),
            "{detail}"
        );
        for secret in [BLOCKED_TITLE, BLOCKED_BODY, "private-path", "token", "4242"] {
            assert!(!detail.contains(secret), "{detail}");
        }
        assert_eq!(vec!["shield.example".to_owned()], saved_breakers(&broker));
    });
}

fn clean_site(url: &str) -> Vec<Value> {
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        json!({"operation": "navigate", "repeat": true,
               "result": {"tab_id": "tab-1", "url": url, "title": "Home"}}),
    ];
    replies.extend(landing(url));
    replies.push(json!({"operation": "stop", "result": null}));
    replies
}

#[test]
fn a_pacing_wait_longer_than_the_request_deadline_is_refused_before_navigating() {
    let agent = session("agent");
    let url = "https://clean.example/page";
    let script = script("late", clean_site(url));
    scenario(&script, |broker| async move {
        for name in ["r1", "r2", "r3"] {
            let opened = ask(&broker, agent, name, open(url)).await;
            succeeded(&opened);
        }
        let late = ask_within(&broker, agent, "r4", open(url), Some(500)).await;
        assert_eq!(
            (
                "pacing_timeout".to_owned(),
                "clean.example navigation pacing would outlast the request deadline".to_owned()
            ),
            failed(&late)
        );
    });
    let navigations = operations(&script.asked())
        .iter()
        .filter(|operation| *operation == "navigate")
        .count();
    assert_eq!(3, navigations);
}

#[test]
fn a_navigation_past_the_burst_waits_on_the_clock_and_journals_its_wait() {
    let agent = session("agent");
    let url = "https://clean.example/page";
    let script = script("paced", clean_site(url));
    scenario(&script, |broker| async move {
        for name in ["r1", "r2", "r3"] {
            let opened = ask(&broker, agent, name, open(url)).await;
            succeeded(&opened);
        }
        let started = broker.clock.monotonic();
        let paced = ticking(&broker, ask(&broker, agent, "r4", open(url))).await;
        succeeded(&paced);
        assert!(
            broker
                .clock
                .monotonic()
                .saturating_since(started)
                .as_micros()
                >= 1_000_000
        );
        let pacing: Vec<(String, i64)> = report(&broker)
            .pacing
            .iter()
            .map(|row| (row.site.clone(), row.waits))
            .collect();
        assert_eq!(vec![("clean.example".to_owned(), 1)], pacing);
    });
}

#[test]
fn reload_back_and_forward_revisit_the_current_tab() {
    let agent = session("agent");
    let url = "https://example.com/";
    let tab = json!({"tab_id": "tab-1", "url": url, "title": "Example Domain"});
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        json!({"operation": "navigate", "result": tab}),
        json!({"operation": "reload", "result": tab}),
        json!({"operation": "traverse_history", "arguments": {"direction": "back"},
               "result": tab}),
        json!({"operation": "traverse_history", "arguments": {"direction": "forward"},
               "result": tab}),
    ];
    replies.extend(landing(url));
    replies.push(json!({"operation": "stop", "result": null}));
    let script = script("revisit", replies);
    scenario(&script, |broker| async move {
        let opened = ask(&broker, agent, "r1", open(url)).await;
        succeeded(&opened);
        let revisits = [
            Command::PageReload { tab: None },
            Command::PageTraverse {
                tab: None,
                direction: Direction::Back,
            },
            Command::PageTraverse {
                tab: None,
                direction: Direction::Forward,
            },
        ];
        for (index, command) in revisits.into_iter().enumerate() {
            let revisited =
                ticking(&broker, ask(&broker, agent, &format!("v{index}"), command)).await;
            assert_eq!(url, text(succeeded(&revisited), "final_url"));
        }
    });
    let asked = script.asked();
    let directions: Vec<Value> = asked
        .iter()
        .filter(|request| request[0] == "traverse_history")
        .map(|request| request[1]["direction"].clone())
        .collect();
    assert_eq!(vec![json!("back"), json!("forward")], directions);
    assert!(operations(&asked).contains(&"reload".to_owned()));
}

const TURNSTILE: &str =
    "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/h/g/turnstile";
const CAPTCHA: &str = "https://geo.captcha-delivery.com/captcha/?initialCid=x";

fn framed(url: &str, frame: &str, shown: bool) -> Value {
    let mut page = titled(url, "Sign in");
    page["frame_urls"] = json!([url, frame]);
    page["shown_frame_urls"] = if shown { json!([frame]) } else { json!([]) };
    page
}

fn noticed_after_a_wait(name: &str, later: &Value, paused: &[&str]) -> Scripted {
    let url = format!("{SHIELD}/account");
    let signin = format!("{SHIELD}/signin");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 200),
        json!({"operation": "read_current_page_signals", "result": signals(&url)}),
        json!({"operation": "read_page_signals", "result": signals(&url)}),
        json!({"operation": "wait_for_url",
               "send": [{"event": "page_loaded",
                         "data": {"tab_id": "tab-1", "load": {"url": signin, "status": 200}}}],
               "result": null}),
        json!({"operation": "read_page_signals", "result": titled(&signin, "Just a moment...")}),
        json!({"operation": "get_url", "result": signin, "repeat": true}),
        json!({"operation": "get_title", "result": "Sign in", "repeat": true}),
        json!({"operation": "read_current_page_signals", "result": later, "repeat": true}),
        json!({"operation": "read_page_signals", "result": later, "repeat": true}),
        lands(&format!("{SHIELD}/clean"), 200),
    ];
    replies.extend(tail());
    let script = script(name, replies);
    let paused: Vec<String> = paused.iter().map(|site| (*site).to_owned()).collect();
    scenario(&script, |broker| async move {
        let opened = ticking(&broker, ask(&broker, agent(), "r1", open(&url))).await;
        succeeded(&opened);
        let wait = Command::PageWaitUrl {
            tab: None,
            url_glob: "**/signin".to_owned(),
            timeout_ms: 2_500,
        };
        let waited = ticking(&broker, ask(&broker, agent(), "r2", wait)).await;
        succeeded(&waited);
        assert_eq!(paused, saved_breakers(&broker));
        let again = ask(&broker, agent(), "r3", open(&format!("{SHIELD}/clean"))).await;
        if paused.is_empty() {
            succeeded(&again);
        } else {
            assert_eq!("site_cooling_down", failed(&again).0);
        }
    });
    script
}

fn agent() -> betake_core::SessionId {
    session("agent")
}

#[test]
fn a_challenge_first_noticed_after_a_wait_is_waited_out_before_any_pause() {
    let signin = format!("{SHIELD}/signin");
    let script = noticed_after_a_wait("noticed-clears", &titled(&signin, "Sign in"), &[]);
    let asked = operations(&script.asked());
    assert!(asked.contains(&"get_url".to_owned()), "{asked:?}");
}

#[test]
fn a_challenge_first_noticed_after_a_wait_that_never_clears_pauses_its_site() {
    let signin = format!("{SHIELD}/signin");
    noticed_after_a_wait(
        "noticed-stuck",
        &titled(&signin, "Just a moment..."),
        &["shield.example"],
    );
}

#[test]
fn a_page_with_a_challenge_frame_it_does_not_show_opens_without_a_pause() {
    let agent = session("agent");
    let url = format!("{SHIELD}/signin");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 200),
        json!({"operation": "read_current_page_signals",
               "result": framed(&url, CAPTCHA, false), "repeat": true}),
        json!({"operation": "read_page_signals",
               "result": framed(&url, CAPTCHA, false), "repeat": true}),
    ];
    replies.extend(tail());
    let script = script("hidden-frame", replies);
    scenario(&script, |broker| async move {
        let opened = ticking(&broker, ask(&broker, agent, "r1", open(&url))).await;
        assert_eq!(url, text(succeeded(&opened), "final_url"));
        assert!(saved_breakers(&broker).is_empty());
    });
    let asked = operations(&script.asked());
    assert!(!asked.contains(&"get_url".to_owned()), "{asked:?}");
}

#[test]
fn a_checkbox_frame_that_hides_itself_once_clicked_clears_the_check() {
    let agent = session("agent");
    let url = format!("{SHIELD}/login");
    let mut replies = vec![
        json!({"operation": "start", "result": null}),
        created("tab-1"),
        lands(&url, 200),
        json!({"operation": "get_url", "result": url, "repeat": true}),
        json!({"operation": "get_title", "result": "Sign in", "repeat": true}),
        json!({"operation": "read_current_page_signals", "result": framed(&url, TURNSTILE, true)}),
        json!({"operation": "read_current_page_signals", "result": framed(&url, TURNSTILE, true)}),
        json!({"operation": "click_challenge_checkbox", "result": true}),
        json!({"operation": "read_current_page_signals",
               "result": framed(&url, TURNSTILE, false), "repeat": true}),
        json!({"operation": "read_page_signals",
               "result": framed(&url, TURNSTILE, false), "repeat": true}),
    ];
    replies.extend(tail());
    let script = script("hides-once-clicked", replies);
    scenario(&script, |broker| async move {
        let opened = ticking(&broker, ask(&broker, agent, "r1", open(&url))).await;
        assert_eq!(url, text(succeeded(&opened), "final_url"));
        assert!(saved_breakers(&broker).is_empty());
    });
    let asked = operations(&script.asked());
    assert!(
        asked.contains(&"click_challenge_checkbox".to_owned()),
        "{asked:?}"
    );
}
