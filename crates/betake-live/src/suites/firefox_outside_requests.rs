use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{
    OnScreenWindow, application_processes, browser_processes, on_screen_windows, os_error,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_outside_requests",
    "FirefoxOutsideRequestTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "diffs host on-screen windows",
    },
    &[
        LiveCaseSpec::new(
            "test_a_mailto_link_opens_no_application_and_the_report_says_so",
            a_mailto_link_opens_no_application_and_the_report_says_so,
        ),
        LiveCaseSpec::new(
            "test_an_unknown_scheme_link_opens_no_application_and_the_report_says_so",
            an_unknown_scheme_link_opens_no_application_and_the_report_says_so,
        ),
        LiveCaseSpec::new(
            "test_print_returns_reports_and_leaves_the_tab_usable",
            print_returns_reports_and_leaves_the_tab_usable,
        ),
        LiveCaseSpec::new(
            "test_a_private_tab_refuses_apps_cancels_prints_and_stores_downloads",
            a_private_tab_refuses_apps_cancels_prints_and_stores_downloads,
        ),
        LiveCaseSpec::new(
            "test_no_page_trigger_puts_a_window_on_screen_or_starts_an_application",
            no_page_trigger_puts_a_window_on_screen_or_starts_an_application,
        ),
    ],
);

const OPEN_AND_SAVE_PANEL_OWNER: &str = "Open and Save Panel Service";
const WATCH_POLL: Duration = Duration::from_millis(50);
const LATE_WINDOW: Duration = Duration::from_secs(2);
const UNKNOWN_SCHEME: &str = "x-betake-unknown";
const PRINT_ANSWER_MIN_MS: i64 = 1000;
const RECEIPT_NAME: &str = "receipt.txt";
const RECEIPT: &str = "receipt 42\n";
const OUTSIDE_PAGE: &str = concat!(
    "<html><head><title>Outside requests</title></head><body>",
    "<p id=\"status\">outside ready</p><p id=\"log\">events: none</p>",
    "<a href=\"mailto:someone@example.invalid\">Write to us</a> ",
    "<a href=\"x-betake-unknown:open\">Open the desktop app</a> ",
    "<a href=\"receipt.txt\" download>Save receipt</a> ",
    "<button type=\"button\" id=\"print\">Print receipt</button> ",
    "<button type=\"button\" id=\"ping\">Ping</button> ",
    "<label>Portrait <input type=\"file\" id=\"portrait\"></label> ",
    "<button type=\"button\" id=\"paste\">Paste the code</button> ",
    "<label>Accent <input type=\"color\" id=\"accent\"></label> ",
    "<label>Day <input type=\"date\" id=\"day\"></label> ",
    "<label>Size <select id=\"size\"><option>Small</option>",
    "<option>Large</option></select></label>",
    "<script>",
    "const status=document.getElementById('status');",
    "const log=[];",
    "const note=(name)=>{log.push(name);",
    "document.getElementById('log').textContent='events: '+log.join(' ');};",
    "for(const name of ['pagehide','beforeunload','beforeprint','afterprint']){",
    "addEventListener(name,()=>note(name));}",
    "document.addEventListener('visibilitychange',",
    "()=>note('visibility-'+document.visibilityState));",
    "document.getElementById('print').addEventListener('click',()=>{",
    "const started=performance.now();window.print();note('print-returned');",
    "status.textContent='print returned after '",
    "+Math.round(performance.now()-started)+' ms';});",
    "document.getElementById('ping').addEventListener('click',()=>{",
    "status.textContent='pinged '+Date.now();});",
    "document.getElementById('accent').addEventListener('input',",
    "()=>note('accent-input'));",
    "document.getElementById('paste').addEventListener('click',()=>{",
    "navigator.clipboard.readText().then(()=>note('pasted'),",
    "(error)=>note('paste-refused'));});",
    "</script></body></html>",
);

struct Outside {
    session: String,
    tab: String,
}

fn outside(
    ctx: &mut CaseContext<'_>,
    private: &[&str],
    body: impl FnOnce(&mut CaseContext<'_>, &Outside) -> CaseOutcome,
) -> CaseOutcome {
    let pages = ctx.root.join("fixture-pages");
    fs::write(pages.join("outside.html"), OUTSIDE_PAGE).map_err(os_error)?;
    fs::write(pages.join(RECEIPT_NAME), RECEIPT).map_err(os_error)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index = ctx.pages.index_url();
        let base = index
            .rsplit_once('/')
            .map_or(index.as_str(), |(base, _)| base);
        let url = format!("{base}/outside.html");
        let mut arguments = vec!["tab", "new"];
        arguments.extend(private);
        arguments.push(&url);
        let opened = ctx.session_result(&session, &arguments)?;
        let tab = opened["tab_id"]
            .as_str()
            .map_or_else(|| opened["tab_id"].to_string(), str::to_owned);
        ctx.session_result(
            &session,
            &["wait", "--text", "outside ready", "--tab", &tab],
        )?;
        body(ctx, &Outside { session, tab })?;
        ctx.stop_broker()
    })
}

#[derive(Default)]
struct Watched {
    appeared: Vec<OnScreenWindow>,
    started: BTreeMap<i32, String>,
    failure: Option<CaseError>,
}

fn watch_once(
    watched: &Mutex<Watched>,
    browser: &BTreeSet<i32>,
    applications: &BTreeMap<i32, String>,
    before: &BTreeSet<i64>,
) -> CaseOutcome {
    let launched: BTreeMap<i32, String> = application_processes()?
        .into_iter()
        .filter(|(pid, _)| !applications.contains_key(pid))
        .collect();
    let windows = on_screen_windows()?;
    let mut state = watched.lock().unwrap_or_else(PoisonError::into_inner);
    state.started.extend(launched);
    for window in windows {
        let ours = i32::try_from(window.pid)
            .is_ok_and(|pid| browser.contains(&pid) || state.started.contains_key(&pid))
            || window.owner == OPEN_AND_SAVE_PANEL_OWNER;
        if !before.contains(&window.window_id) && ours && !state.appeared.contains(&window) {
            state.appeared.push(window);
        }
    }
    Ok(())
}

fn nothing_outside_the_browser<T>(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let browser = browser_processes()?;
    ctx.assert_true(
        !browser.is_empty(),
        "the browser runs under the test process",
    )?;
    let applications = application_processes()?;
    let before: BTreeSet<i64> = on_screen_windows()?
        .into_iter()
        .map(|window| window.window_id)
        .collect();
    let watched = Mutex::new(Watched::default());
    let stopped = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stopped.load(Ordering::SeqCst) {
                if let Err(error) = watch_once(&watched, &browser, &applications, &before) {
                    watched
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .failure = Some(error);
                    return;
                }
                clock::pause(WATCH_POLL);
            }
        });
        let result = body(ctx);
        if result.is_ok() {
            clock::pause(LATE_WINDOW);
        }
        stopped.store(true, Ordering::SeqCst);
        result
    });
    let value = result?;
    let watched = watched.into_inner().unwrap_or_else(PoisonError::into_inner);
    if let Some(failure) = watched.failure {
        return Err(failure);
    }
    ctx.assert_eq(json!([[], {}]), json!([watched.appeared, watched.started]))?;
    Ok(value)
}

fn reference(ctx: &CaseContext<'_>, outside: &Outside, needle: &str) -> CaseOutcome<String> {
    let snapshot =
        ctx.session_result(&outside.session, &["snapshot", "-i", "--tab", &outside.tab])?;
    let content = snapshot["content"].as_str().unwrap_or_default();
    Ok(format!("@{}", snapshot_ref(content, needle)?))
}

fn page_text(ctx: &CaseContext<'_>, outside: &Outside) -> CaseOutcome<String> {
    let read = ctx.session_result(&outside.session, &["read", "--tab", &outside.tab])?;
    Ok(read["content"].as_str().unwrap_or_default().to_owned())
}

fn click(ctx: &CaseContext<'_>, outside: &Outside, target: &str) -> CaseOutcome<Value> {
    ctx.session_result(&outside.session, &["click", target, "--tab", &outside.tab])
}

fn assert_page_usable(ctx: &CaseContext<'_>, outside: &Outside) -> CaseOutcome {
    let ping = reference(ctx, outside, "button \"Ping\"")?;
    click(ctx, outside, &ping)?;
    ctx.session_result(
        &outside.session,
        &["wait", "--text", "pinged", "--tab", &outside.tab],
    )?;
    Ok(())
}

fn assert_plain_click_reports(
    ctx: &CaseContext<'_>,
    outside: &Outside,
    target: &str,
    report: &str,
) -> CaseOutcome {
    let plain = ctx.cli(
        Some(&outside.session),
        &["click", target, "--tab", &outside.tab],
    )?;
    ctx.assert_eq_msg(Some(0), plain.status, &plain.stderr)?;
    ctx.assert_contains(report, &plain.stdout)
}

fn a_mailto_link_opens_no_application_and_the_report_says_so(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    outside(ctx, &[], |ctx, outside| {
        let write = reference(ctx, outside, "link \"Write to us\"")?;
        let listed = ctx.session_result(&outside.session, &["tab", "list"])?;

        let clicked = nothing_outside_the_browser(ctx, |ctx| click(ctx, outside, &write))?;

        ctx.assert_eq(
            json!([{"scheme": "mailto", "opened": false}]),
            &clicked["external_apps"],
        )?;
        ctx.assert_no_key("navigated", &clicked)?;
        ctx.assert_eq(
            listed,
            ctx.session_result(&outside.session, &["tab", "list"])?,
        )?;
        ctx.assert_contains("events: none", &page_text(ctx, outside)?)?;
        assert_page_usable(ctx, outside)?;
        assert_plain_click_reports(
            ctx,
            outside,
            &write,
            "the page asked another application to open a mailto: link; betake did not open it\n",
        )
    })
}

fn an_unknown_scheme_link_opens_no_application_and_the_report_says_so(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    outside(ctx, &[], |ctx, outside| {
        let link = reference(ctx, outside, "link \"Open the desktop app\"")?;

        let clicked = nothing_outside_the_browser(ctx, |ctx| click(ctx, outside, &link))?;

        ctx.assert_eq(
            json!([{"scheme": UNKNOWN_SCHEME, "opened": false}]),
            &clicked["external_apps"],
        )?;
        ctx.assert_no_key("navigated", &clicked)?;
        ctx.assert_contains("events: beforeunload\n", &page_text(ctx, outside)?)?;
        assert_page_usable(ctx, outside)
    })
}

fn waited_ms(text: &str) -> CaseOutcome<i64> {
    let (_, after) = text
        .split_once("print returned after ")
        .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))?;
    let digits = after.split_once(" ms").map_or(after, |(digits, _)| digits);
    digits
        .parse()
        .map_err(|error| CaseError::error("ValueError", error))
}

fn print_returns_reports_and_leaves_the_tab_usable(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    outside(ctx, &[], |ctx, outside| {
        let receipt = reference(ctx, outside, "button \"Print receipt\"")?;

        let clicked = nothing_outside_the_browser(ctx, |ctx| click(ctx, outside, &receipt))?;

        ctx.assert_eq("cancelled", &clicked["print"])?;
        ctx.session_result(
            &outside.session,
            &[
                "wait",
                "--text",
                "print returned after",
                "--tab",
                &outside.tab,
            ],
        )?;
        let text = page_text(ctx, outside)?;
        ctx.assert_contains("events: beforeprint afterprint print-returned", &text)?;
        let waited = waited_ms(&text)?;
        ctx.assert_true(
            waited >= PRINT_ANSWER_MIN_MS,
            &format!("{waited} not greater than or equal to {PRINT_ANSWER_MIN_MS}"),
        )?;
        assert_page_usable(ctx, outside)?;
        assert_plain_click_reports(
            ctx,
            outside,
            &receipt,
            "the page asked to print; betake closed the print preview without printing\n",
        )
    })
}

fn a_private_tab_refuses_apps_cancels_prints_and_stores_downloads(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    outside(ctx, &["--private"], |ctx, outside| {
        let write = reference(ctx, outside, "link \"Write to us\"")?;
        let receipt = reference(ctx, outside, "button \"Print receipt\"")?;
        let save = reference(ctx, outside, "link \"Save receipt\"")?;

        let (wrote, printed, saved) = nothing_outside_the_browser(ctx, |ctx| {
            Ok((
                click(ctx, outside, &write)?,
                click(ctx, outside, &receipt)?,
                click(ctx, outside, &save)?,
            ))
        })?;

        ctx.assert_eq(
            json!([{"scheme": "mailto", "opened": false}]),
            &wrote["external_apps"],
        )?;
        ctx.assert_eq("cancelled", &printed["print"])?;
        let downloads = saved["downloads"].as_array().cloned().unwrap_or_default();
        ctx.assert_eq(
            json!([[RECEIPT_NAME, RECEIPT.chars().count()]]),
            downloads
                .iter()
                .map(|item| json!([item["name"], item["size"]]))
                .collect::<Vec<_>>(),
        )?;
        let path = downloads
            .first()
            .and_then(|item| item["path"].as_str())
            .unwrap_or_default();
        ctx.assert_eq(
            RECEIPT,
            fs::read_to_string(Path::new(path)).map_err(os_error)?,
        )?;
        assert_page_usable(ctx, outside)
    })
}

fn no_page_trigger_puts_a_window_on_screen_or_starts_an_application(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    outside(ctx, &[], |ctx, outside| {
        let mut triggers = Vec::new();
        for needle in [
            "Portrait",
            "button \"Paste the code\"",
            "Accent",
            "Day",
            "Size",
            "link \"Write to us\"",
            "link \"Open the desktop app\"",
            "button \"Print receipt\"",
        ] {
            triggers.push(reference(ctx, outside, needle)?);
        }

        nothing_outside_the_browser(ctx, |ctx| {
            for trigger in &triggers {
                click(ctx, outside, trigger)?;
            }
            Ok(())
        })?;

        ctx.session_result(
            &outside.session,
            &[
                "wait",
                "--text",
                "print returned after",
                "--tab",
                &outside.tab,
            ],
        )?;
        ctx.assert_contains(
            "events: beforeunload beforeprint afterprint print-returned\n",
            &page_text(ctx, outside)?,
        )?;
        assert_page_usable(ctx, outside)
    })
}
