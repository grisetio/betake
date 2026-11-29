use std::io::{self, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustix::process::Signal;
use serde_json::{Value, json};

use crate::clock;
use crate::fixtures::{HttpServer, Request, Response};
use crate::process_table::kill;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine, shown,
};
use crate::suites::downloads::{Flag, StreamServer};
use crate::suites::recovery::profile_browser_tree;
use crate::suites::slice3_helpers::{
    assert_below, ends_after_token, items, non_space_token, os_error, path_text, picked, read_file,
    text, truthy, wait_until,
};

const LOADING_KEY: &str = "loading";
const LATE_DOWNLOADS_KEY: &str = "late_downloads";
const CONTENT: &[u8] = b"when,amount\n2026-11-01,12\n";
const WITHIN_WAIT_S: &str = "0.8";
const PAST_WAIT_S: &str = "5.0";
const ACTION_TIMEOUT: &str = "6s";
const STORED_TIMEOUT: Duration = Duration::from_secs(30);
const ARRIVED: &str = "Arrived";
const TIMER_S: f64 = 3.0;
const TIMER_MS: u32 = 3000;
const STUCK_PATH: &str = "/stuck.csv";
const RELEASE_TIMEOUT: Duration = Duration::from_secs(120);
const TAKEN_PAUSE: Duration = Duration::from_secs(2);
const LOST_WAIT_S: f64 = 20.0;
const RESTART_TIMEOUT: Duration = Duration::from_secs(90);

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_late_downloads",
    "DelayedDownloadTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts tight download-start and wait timing windows",
    },
    &[
        LiveCaseSpec::new(
            "test_a_download_starting_within_the_wait_is_reported_on_its_click",
            a_download_starting_within_the_wait_is_reported_on_its_click,
        ),
        LiveCaseSpec::new(
            "test_a_download_starting_after_the_wait_arrives_late_once",
            a_download_starting_after_the_wait_arrives_late_once,
        ),
        LiveCaseSpec::new(
            "test_a_click_reports_the_page_it_waited_for_or_that_it_is_still_loading",
            a_click_reports_the_page_it_waited_for_or_that_it_is_still_loading,
        )
        .quarantined(&[Quarantine {
            issue: 582,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_wait_download_reports_a_download_a_timer_starts_after_the_click_once",
            wait_download_reports_a_download_a_timer_starts_after_the_click_once,
        ),
        LiveCaseSpec::new(
            "test_a_download_a_pop_up_starts_within_the_wait_is_reported_on_its_click",
            a_download_a_pop_up_starts_within_the_wait_is_reported_on_its_click,
        ),
    ],
)
.shared_broker();

pub const LOST_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_late_downloads",
    "LostDownloadTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_late_download_lost_with_the_browser_is_reported_once",
        a_late_download_lost_with_the_browser_is_reported_once,
    )],
);

fn delay_of(request: &Request) -> Duration {
    request
        .query_values("delay")
        .first()
        .and_then(|delay| delay.parse::<f64>().ok())
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .unwrap_or_default()
}

fn exports_page() -> String {
    format!(
        "<html><head><title>Exports</title></head><body><a href=\"/slow.csv?delay={WITHIN_WAIT_S}\">Soon</a> <a href=\"/slow.csv?delay={PAST_WAIT_S}\">Later</a> <a href=\"/slow-page?delay={WITHIN_WAIT_S}\">Page soon</a> <a href=\"/slow-page?delay={PAST_WAIT_S}\">Page later</a> <a href=\"/slow.csv?delay={WITHIN_WAIT_S}\" target=\"_blank\">Statement window</a> <button type=\"button\">Nothing</button><button type=\"button\" id=\"prepare\">Prepare</button><script>document.getElementById('prepare').addEventListener('click',()=>setTimeout(()=>location.assign('/slow.csv?delay=0'),{TIMER_MS}));</script></body></html>"
    )
}

fn slow_answer(request: &Request) -> Response {
    if request.method != "GET" {
        return Response::status(501);
    }
    match request.path.as_str() {
        "/slow-page" => {
            clock::pause(delay_of(request));
            Response::html(format!(
                "<html><head><title>{ARRIVED}</title></head><body><p>{ARRIVED}</p></body></html>"
            ))
        }
        "/slow.csv" => {
            clock::pause(delay_of(request));
            Response::new(200, "text/csv", CONTENT)
                .with_header("Content-Disposition", "attachment; filename=\"slow.csv\"")
        }
        _ => Response::html(exports_page()),
    }
}

fn exports<T>(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &str) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let mut server = HttpServer::start(|request| Some(slow_answer(request)), None)
        .map_err(|error| CaseError::error("OSError", error))?;
    let url = server.url("/exports");
    let result = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        body(ctx, &session)
    });
    server.close();
    result
}

fn ref_of(ctx: &CaseContext<'_>, session: &str, role: &str, name: &str) -> CaseOutcome<String> {
    let found = ctx.session_result(session, &["find", "role", role, "--name", name])?;
    match items(&found["matches"]) {
        [only] => Ok(text(&only["ref"])),
        other => Err(CaseError::error(
            "ValueError",
            format!("expected one match, found {}", other.len()),
        )),
    }
}

fn click(ctx: &CaseContext<'_>, session: &str, reference: &str) -> CaseOutcome<Value> {
    ctx.session_result(session, &["click", reference, "--timeout", ACTION_TIMEOUT])
}

fn current_url(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    Ok(text(&ctx.session_result(session, &["get", "url"])?["url"]))
}

fn stored(ctx: &CaseContext<'_>) -> CaseOutcome<Vec<PathBuf>> {
    let directory = ctx.data_dir.join("downloads");
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(os_error(&directory, &error)),
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy())
                .is_some_and(|name| !name.starts_with('.') && name.ends_with("-slow.csv"))
        })
        .collect();
    found.sort();
    Ok(found)
}

fn assert_slow_csv(ctx: &CaseContext<'_>, download: &Value) -> CaseOutcome {
    ctx.assert_eq(
        json!({"name": "slow.csv", "type": "text/csv", "size": CONTENT.len()}),
        picked(download, &["name", "type", "size"]),
    )?;
    ctx.assert_eq(CONTENT, read_file(Path::new(&text(&download["path"])))?)
}

fn only(ctx: &CaseContext<'_>, listed: &Value) -> CaseOutcome<Value> {
    match items(listed) {
        [only] => Ok(only.clone()),
        other => ctx.fail(format!("expected one item, found {}", shown(&other))),
    }
}

fn a_download_starting_within_the_wait_is_reported_on_its_click(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    exports(ctx, |ctx, session| {
        let soon = ref_of(ctx, session, "link", "Soon")?;
        let nothing = ref_of(ctx, session, "button", "Nothing")?;

        let clicked = click(ctx, session, &soon)?;
        let following = click(ctx, session, &nothing)?;

        let download = only(ctx, &clicked["downloads"])?;
        assert_slow_csv(ctx, &download)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &clicked)?;
        ctx.assert_no_key("downloads", &following)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &following)
    })
}

fn a_download_starting_after_the_wait_arrives_late_once(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    exports(ctx, |ctx, session| {
        let later = ref_of(ctx, session, "link", "Later")?;
        let nothing = ref_of(ctx, session, "button", "Nothing")?;

        let clicked = click(ctx, session, &later)?;
        ctx.assert_no_key("downloads", &clicked)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &clicked)?;
        wait_until(STORED_TIMEOUT, || Ok(!stored(ctx)?.is_empty()))?;
        let following = click(ctx, session, &nothing)?;
        let after = click(ctx, session, &nothing)?;

        ctx.assert_no_key("downloads", &following)?;
        ctx.assert_false(truthy(&following["changed"]), "")?;
        let late = only(ctx, &following[LATE_DOWNLOADS_KEY])?;
        assert_slow_csv(ctx, &late)?;
        ctx.assert_eq("click", &late["after"])?;
        ctx.assert_eq(
            stored(ctx)?
                .iter()
                .map(|path| path_text(path))
                .collect::<Vec<_>>(),
            vec![text(&late["path"])],
        )?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &after)
    })
}

fn a_click_reports_the_page_it_waited_for_or_that_it_is_still_loading(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    exports(ctx, |ctx, session| {
        let exports_url = current_url(ctx, session)?;
        let soon = ref_of(ctx, session, "link", "Page soon")?;

        let clicked = click(ctx, session, &soon)?;

        let navigated = &clicked["navigated"];
        ctx.assert_eq(ARRIVED, &navigated["title"])?;
        ctx.assert_contains("/slow-page", &text(&navigated["url"]))?;
        ctx.assert_no_key(LOADING_KEY, &clicked)?;

        ctx.session_result(session, &["open", &exports_url])?;
        let later = ref_of(ctx, session, "link", "Page later")?;
        let clicked = click(ctx, session, &later)?;

        ctx.assert_eq(json!(true), &clicked["changed"])?;
        ctx.assert_no_key("navigated", &clicked)?;
        let loading = &clicked[LOADING_KEY];
        ctx.assert_contains(
            &format!("/slow-page?delay={PAST_WAIT_S}"),
            &text(&loading["url"]),
        )?;
        wait_until(STORED_TIMEOUT, || {
            Ok(current_url(ctx, session)?.contains("/slow-page"))
        })
    })
}

fn late_line_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("late download on ")?;
    let (tab, rest) = rest.split_once(' ')?;
    if !ends_after_token(tab, ",") {
        return None;
    }
    let rest = rest.strip_prefix("started after an earlier click: ")?;
    let (path, rest) = rest.split_once(' ')?;
    let tail = format!("\"slow.csv\" text/csv {} bytes", CONTENT.len());
    (non_space_token(path) && ends_after_token(path, "-slow.csv") && rest == tail).then_some(path)
}

fn wait_download_reports_a_download_a_timer_starts_after_the_click_once(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (clicked, waited, elapsed, following) = exports(ctx, |ctx, session| {
        let prepare = ref_of(ctx, session, "button", "Prepare")?;

        let clicked = click(ctx, session, &prepare)?;
        let began = clock::now();
        let waited = ctx.cli(Some(session), &["wait", "--download"])?;
        let elapsed = clock::seconds_since(began);
        let following = ctx.session_result(session, &["get", "title"])?;
        Ok((clicked, waited, elapsed, following))
    })?;

    ctx.assert_no_key("downloads", &clicked)?;
    ctx.assert_no_key(LATE_DOWNLOADS_KEY, &clicked)?;
    ctx.assert_eq_msg(0, waited.status, &waited.stderr)?;
    ctx.assert_eq("", &waited.stderr)?;
    let lines: Vec<&str> = waited.stdout.lines().collect();
    let [line] = lines.as_slice() else {
        return Err(CaseError::error(
            "ValueError",
            format!("expected one line, found {}", shown(&lines)),
        ));
    };
    if late_line_path(line).is_none() {
        return ctx.fail(format!(
            "Regex didn't match: late download line not found in {}",
            shown(line)
        ));
    }
    let stored_paths = stored(ctx)?;
    let [path] = stored_paths.as_slice() else {
        return Err(CaseError::error(
            "ValueError",
            format!("expected one stored file, found {}", shown(&stored_paths)),
        ));
    };
    ctx.assert_contains(&path_text(path), line)?;
    ctx.assert_eq(CONTENT, read_file(path)?)?;
    assert_below(ctx, elapsed, TIMER_S + 5.0, "")?;
    ctx.assert_no_key(LATE_DOWNLOADS_KEY, &following)
}

fn a_download_a_pop_up_starts_within_the_wait_is_reported_on_its_click(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    exports(ctx, |ctx, session| {
        let window = ref_of(ctx, session, "link", "Statement window")?;
        let nothing = ref_of(ctx, session, "button", "Nothing")?;

        let clicked = click(ctx, session, &window)?;
        let following = click(ctx, session, &nothing)?;

        let download = only(ctx, &clicked["downloads"])?;
        assert_slow_csv(ctx, &download)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &clicked)?;
        ctx.assert_no_key("downloads", &following)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &following)
    })
}

fn stuck_page() -> String {
    format!(
        "<html><head><title>Stuck</title></head><body><button type=\"button\" id=\"prepare\">Prepare</button><script>document.getElementById('prepare').addEventListener('click',()=>setTimeout(()=>location.assign('{STUCK_PATH}'),{TIMER_MS}));</script></body></html>"
    )
}

fn stuck_answer(
    connection: &mut TcpStream,
    request: &Request,
    sent: &Flag,
    released: &Flag,
) -> io::Result<()> {
    if request.path != STUCK_PATH {
        let page = stuck_page();
        return connection.write_all(
            format!(
                "HTTP/1.0 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{page}",
                page.len()
            )
            .as_bytes(),
        );
    }
    connection.write_all(
        format!(
            "HTTP/1.0 200 OK\r\nContent-Type: text/csv\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"stuck.csv\"\r\n\r\n",
            CONTENT.len() * 1000
        )
        .as_bytes(),
    )?;
    connection.write_all(CONTENT)?;
    connection.flush()?;
    sent.set();
    released.wait(RELEASE_TIMEOUT);
    Ok(())
}

fn lost_line(line: &str, tab: &str) -> bool {
    line == format!(
        "late download on {tab}, started after an earlier click, failed: \"stuck.csv\" text/csv: the browser could not finish it"
    )
}

fn a_late_download_lost_with_the_browser_is_reported_once(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let sent = Arc::new(Flag::default());
    let released = Arc::new(Flag::default());
    let mut server = {
        let sent = Arc::clone(&sent);
        let released = Arc::clone(&released);
        StreamServer::start(move |connection, request| {
            stuck_answer(connection, request, &sent, &released)
        })?
    };
    let url = server.url("/stuck");
    let result = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let tab = text(&ctx.session_result(&session, &["tab", "new", &url])?["tab_id"]);
        let prepare = ref_of(ctx, &session, "button", "Prepare")?;

        let clicked = click(ctx, &session, &prepare)?;
        ctx.assert_true(sent.wait(STORED_TIMEOUT), "the download never started")?;
        clock::pause(TAKEN_PAUSE);
        let generation = ctx.browser_generation()?;
        for pid in profile_browser_tree(ctx)?.into_keys() {
            kill(pid, Signal::KILL);
        }
        let began = clock::now();
        let waited = ctx.cli(Some(&session), &["wait", "--download"])?;
        let elapsed = clock::seconds_since(began);
        wait_until(RESTART_TIMEOUT, || {
            Ok(ctx.browser_generation()? != generation && ctx.browser_state()? == "running")
        })?;
        let following = ctx.session_result(&session, &["get", "title"])?;

        ctx.assert_no_key("downloads", &clicked)?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &clicked)?;
        ctx.assert_eq_msg(0, waited.status, &waited.stderr)?;
        let lines: Vec<&str> = waited.stdout.lines().collect();
        let [line] = lines.as_slice() else {
            return ctx.fail(format!("expected one line, found {}", shown(&lines)));
        };
        if !lost_line(line, &tab) {
            return ctx.fail(format!("no lost download line in {}", shown(line)));
        }
        assert_below(ctx, elapsed, LOST_WAIT_S, "")?;
        ctx.assert_no_key(LATE_DOWNLOADS_KEY, &following)?;
        ctx.stop_broker()
    });
    released.set();
    server.close();
    result
}

#[cfg(test)]
mod tests {
    use super::{late_line_path, lost_line};

    #[test]
    fn a_late_download_line_names_its_tab_and_stored_path() {
        assert_eq!(
            Some("/d/1-slow.csv"),
            late_line_path(
                "late download on tab-1, started after an earlier click: /d/1-slow.csv \"slow.csv\" text/csv 26 bytes"
            )
        );
        assert_eq!(
            None,
            late_line_path(
                "late download on tab-1 started after an earlier click: /d/1-slow.csv \"slow.csv\" text/csv 26 bytes"
            )
        );
        assert_eq!(
            None,
            late_line_path(
                "late download on tab-1, started after an earlier click: -slow.csv \"slow.csv\" text/csv 26 bytes"
            )
        );
    }

    #[test]
    fn a_lost_download_line_names_its_tab_and_the_browser_failure() {
        assert!(lost_line(
            "late download on tab-1, started after an earlier click, failed: \"stuck.csv\" text/csv: the browser could not finish it",
            "tab-1"
        ));
        assert!(!lost_line(
            "late download on tab-2, started after an earlier click, failed: \"stuck.csv\" text/csv: the browser could not finish it",
            "tab-1"
        ));
        assert!(!lost_line(
            "late download on tab-1, started after an earlier click, failed: \"stuck.csv\" text/csv: still running when the command ended; cancelled",
            "tab-1"
        ));
    }
}
