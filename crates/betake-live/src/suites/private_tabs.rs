use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::fixtures::{HttpServer, Request, Response};
use crate::harness::PROCESS_TIMEOUT;
use crate::process_table::{ProcessRecord, descendants, process_snapshot};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, HarnessConfig, Lane, LiveCaseSpec,
    LiveSuiteSpec,
};
use crate::run::run_captured;
use crate::suites::slice3_helpers::host::own_descendants;
use crate::suites::slice3_helpers::search::{engine_fixture, local_engines, ordered_search_broker};
use crate::suites::slice3_helpers::{
    assert_below, bodiless, deadline_after, items, locked, tab_list, text, truthy,
};

const IDLE_SECONDS: f64 = 2.0;
const PROCESS_WAIT: Duration = Duration::from_secs(60);
const JAR_PAGE: &str = r#"<html><head><title>loading</title></head><body><script>
const name = new URLSearchParams(location.search).get("set");
if (name) {
  document.cookie = `jar_${name}=1; Max-Age=86400; SameSite=Lax; path=/`;
  localStorage.setItem(`jar_${name}`, "1");
}
const cookies = document.cookie.split(";").map((part) => part.trim().split("=")[0])
  .filter(Boolean).sort().join(",");
const stored = Object.keys(localStorage).sort().join(",");
document.title = `cookies:${cookies} storage:${stored}`;
</script></body></html>"#;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_private_tabs",
    "LivePrivateTabTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "launches a second private Firefox browser within request timeout",
    },
    &[
        LiveCaseSpec::new(
            "test_private_jars_share_nothing_with_the_profile_or_other_sessions",
            private_jars_share_nothing_with_the_profile_or_other_sessions,
        ),
        LiveCaseSpec::new(
            "test_a_private_tab_after_the_last_one_closed_starts_empty",
            a_private_tab_after_the_last_one_closed_starts_empty,
        ),
        LiveCaseSpec::new(
            "test_the_private_browser_runs_only_while_private_tabs_exist",
            the_private_browser_runs_only_while_private_tabs_exist,
        ),
        LiveCaseSpec::new(
            "test_fetch_and_search_read_through_private_tabs",
            fetch_and_search_read_through_private_tabs,
        ),
    ],
)
.harness(HarnessConfig {
    private_idle_seconds: IDLE_SECONDS,
    ..HarnessConfig::DEFAULT
});

fn article(title: &str, line: &str) -> String {
    let sentences: String = (0..8)
        .map(|index| {
            format!(
                "<p>{line} Paragraph {index} keeps the fixture article long enough, with ordinary commas and plain words, for main content extraction to score.</p>"
            )
        })
        .collect();
    format!(
        "<html><head><title>{title}</title></head><body><article><h1>{title}</h1>{sentences}</article></body></html>"
    )
}

fn jar_answer(engine_cookies: &Mutex<Vec<String>>, request: &Request) -> Response {
    if request.method != "GET" {
        return Response::status(501);
    }
    let cookie = request.header("Cookie").unwrap_or_default().to_owned();
    let mut headers: Vec<(&str, &str)> = Vec::new();
    let body = match request.path.as_str() {
        "/jar" => JAR_PAGE.as_bytes().to_vec(),
        "/seed" => {
            headers.push((
                "Set-Cookie",
                "seen=main; Max-Age=86400; SameSite=Lax; path=/",
            ));
            b"<html><head><title>seeded</title></head></html>".to_vec()
        }
        "/whoami" => article("Who Am I", &format!("Cookie header: [{cookie}].")).into_bytes(),
        path => {
            let Some(name) = path.strip_prefix("/engine/") else {
                return bodiless(404);
            };
            let asked = request.query_values("q").join(" ");
            locked(engine_cookies).push(cookie);
            match engine_fixture(name) {
                Some(fixture) if asked.contains(name) => fixture.to_vec(),
                Some(_) | None => b"<html><body><p>Nothing matched.</p></body></html>".to_vec(),
            }
        }
    };
    let mut response = Response::new(200, "text/html; charset=utf-8", body);
    for (name, value) in headers {
        response = response.with_header(name, value);
    }
    response
}

struct JarSite {
    server: HttpServer,
    engine_cookies: Arc<Mutex<Vec<String>>>,
}

impl JarSite {
    fn start() -> CaseOutcome<Self> {
        let engine_cookies: Arc<Mutex<Vec<String>>> = Arc::default();
        let server = {
            let engine_cookies = Arc::clone(&engine_cookies);
            HttpServer::start(
                move |request| Some(jar_answer(&engine_cookies, request)),
                None,
            )
            .map_err(|error| CaseError::error("OSError", error))?
        };
        Ok(Self {
            server,
            engine_cookies,
        })
    }

    fn origin(&self) -> String {
        self.server.base_url()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    fn engine_cookies(&self) -> Vec<String> {
        locked(&self.engine_cookies).clone()
    }
}

fn browser_roots(
    launched: impl Fn(&str) -> bool,
    records: &[ProcessRecord],
) -> CaseOutcome<BTreeMap<i32, String>> {
    let ours = own_descendants(records);
    let mut roots = BTreeMap::new();
    for record in records {
        let tokens: Vec<&str> = record.command.split_whitespace().collect();
        if ours.contains(&record.pid)
            && !record.defunct
            && !tokens.contains(&"-contentproc")
            && tokens.contains(&"-profile")
            && launched(&record.command)
        {
            let profile = tokens
                .iter()
                .position(|token| *token == "-profile")
                .and_then(|index| tokens.get(index + 1))
                .ok_or_else(|| CaseError::error("IndexError", "list index out of range"))?;
            roots.insert(record.pid, (*profile).to_owned());
        }
    }
    Ok(roots)
}

fn process_start(pid: i32) -> CaseOutcome<Option<String>> {
    Ok(process_snapshot()?
        .into_iter()
        .find(|record| record.pid == pid)
        .map(|record| record.started))
}

fn browser_tree(root: i32) -> CaseOutcome<BTreeSet<i32>> {
    let mut tree = descendants(&process_snapshot()?, root);
    tree.insert(root);
    Ok(tree)
}

fn open_paths(pids: &BTreeSet<i32>) -> CaseOutcome<Vec<String>> {
    let listed: Vec<String> = pids.iter().map(i32::to_string).collect();
    let mut command = Command::new("lsof");
    command.args(["-Fn", "-p", &listed.join(",")]);
    let completed = match run_captured(command, PROCESS_TIMEOUT) {
        Ok(completed) => completed,
        Err(error) if error.not_found() => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(completed
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix('n').map(str::to_owned))
        .collect())
}

fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

type Roots = BTreeMap<i32, String>;

fn main_and_private_roots(ctx: &CaseContext<'_>) -> CaseOutcome<(Roots, Roots)> {
    let engine = ctx.engine.clone();
    let roots = browser_roots(|command| engine.launched(command), &process_snapshot()?)?;
    let profile = [
        ctx.profile_dir.display().to_string(),
        resolved(&ctx.profile_dir).display().to_string(),
    ];
    let (main, private): (Roots, Roots) = roots
        .into_iter()
        .partition(|(_, path)| profile.contains(path));
    Ok((main, private))
}

fn wait_until(
    ctx: &CaseContext<'_>,
    mut condition: impl FnMut() -> CaseOutcome<bool>,
    label: &str,
) -> CaseOutcome {
    let deadline = deadline_after(PROCESS_WAIT);
    while clock::now() < deadline {
        if condition()? {
            return Ok(());
        }
        clock::pause(Duration::from_millis(200));
    }
    ctx.fail(label)
}

fn title(ctx: &CaseContext<'_>, session: &str, tab: &[&str]) -> CaseOutcome<String> {
    let mut arguments = vec!["get", "title"];
    arguments.extend_from_slice(tab);
    Ok(text(&ctx.session_result(session, &arguments)?["title"]))
}

fn jar_path(setting: Option<&str>) -> String {
    setting.map_or_else(
        || "/jar".to_owned(),
        |setting| format!("/jar?set={setting}"),
    )
}

fn open_jar(
    ctx: &CaseContext<'_>,
    site: &JarSite,
    session: &str,
    setting: Option<&str>,
) -> CaseOutcome<String> {
    ctx.session_result(session, &["open", &site.url(&jar_path(setting))])?;
    title(ctx, session, &[])
}

fn new_private_jar(
    ctx: &CaseContext<'_>,
    site: &JarSite,
    session: &str,
    setting: Option<&str>,
) -> CaseOutcome<String> {
    Ok(text(
        &ctx.session_result(
            session,
            &["tab", "new", "--private", &site.url(&jar_path(setting))],
        )?["tab_id"],
    ))
}

fn with_jars(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &JarSite) -> CaseOutcome,
) -> CaseOutcome {
    let site = JarSite::start()?;
    let engines = local_engines(&site.origin());
    ordered_search_broker(ctx, &engines, |ctx| body(ctx, &site))
}

fn private_jars_share_nothing_with_the_profile_or_other_sessions(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_jars(ctx, |ctx, site| {
        let first = ctx.session_name("first");
        let second = ctx.session_name("second");

        ctx.assert_eq(
            "cookies:jar_main storage:jar_main",
            open_jar(ctx, site, &first, Some("main"))?,
        )?;

        let private = new_private_jar(ctx, site, &first, None)?;
        ctx.assert_eq("cookies: storage:", title(ctx, &first, &[])?)?;
        let listed = tab_list(ctx, &first)?;
        let flagged: serde_json::Map<String, Value> = listed
            .iter()
            .filter(|tab| truthy(&tab["private"]))
            .map(|tab| (text(&tab["tab_id"]), tab["private"].clone()))
            .collect();
        ctx.assert_eq(json!({private: true}), flagged)?;
        ctx.assert_eq(
            "cookies:jar_alpha storage:jar_alpha",
            open_jar(ctx, site, &first, Some("alpha"))?,
        )?;

        let main_tab = listed
            .iter()
            .find(|tab| !truthy(&tab["private"]))
            .map(|tab| text(&tab["tab_id"]))
            .ok_or_else(|| CaseError::error("StopIteration", "no main tab"))?;
        ctx.session_result(&first, &["tab", "select", &main_tab])?;
        ctx.assert_eq(
            "cookies:jar_main storage:jar_main",
            open_jar(ctx, site, &first, None)?,
        )?;

        new_private_jar(ctx, site, &second, None)?;
        ctx.assert_eq("cookies: storage:", title(ctx, &second, &[])?)?;

        let sibling = new_private_jar(ctx, site, &first, None)?;
        ctx.assert_eq(
            "cookies:jar_alpha storage:jar_alpha",
            title(ctx, &first, &["--tab", &sibling])?,
        )
    })
}

fn a_private_tab_after_the_last_one_closed_starts_empty(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_jars(ctx, |ctx, site| {
        let session = ctx.session_name("agent");

        let first = new_private_jar(ctx, site, &session, Some("beta"))?;
        let second = new_private_jar(ctx, site, &session, None)?;
        ctx.assert_eq(
            "cookies:jar_beta storage:jar_beta",
            title(ctx, &session, &[])?,
        )?;

        ctx.session_result(&session, &["tab", "close", &first])?;
        ctx.assert_eq(
            "cookies:jar_beta storage:jar_beta",
            title(ctx, &session, &["--tab", &second])?,
        )?;
        ctx.session_result(&session, &["tab", "close", &second])?;

        new_private_jar(ctx, site, &session, None)?;
        ctx.assert_eq("cookies: storage:", title(ctx, &session, &[])?)
    })
}

fn the_private_browser_runs_only_while_private_tabs_exist(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    with_jars(ctx, |ctx, site| {
        let session = ctx.session_name("agent");
        ctx.assert_eq(
            "cookies:jar_main storage:jar_main",
            open_jar(ctx, site, &session, Some("main"))?,
        )?;
        let (main_before, private_before) = main_and_private_roots(ctx)?;
        ctx.assert_eq(1, main_before.len())?;
        ctx.assert_eq(Roots::new(), &private_before)?;

        let started = clock::now();
        let private = new_private_jar(ctx, site, &session, None)?;
        let startup_seconds = clock::seconds_since(started);
        let (main_during, private_during) = main_and_private_roots(ctx)?;
        ctx.assert_eq(&main_before, &main_during)?;
        ctx.assert_eq(1, private_during.len())?;
        let Some((private_pid, private_profile)) = private_during.into_iter().next() else {
            return ctx.fail("no private browser runs");
        };
        let private_started = process_start(private_pid)?;
        if private_started.is_none() {
            return ctx.fail("unexpectedly None");
        }
        let profile = resolved(&ctx.profile_dir);
        let private_resolved = resolved(Path::new(&private_profile));
        ctx.assert_false(private_resolved.starts_with(&profile), "")?;
        ctx.assert_false(private_resolved.starts_with(&ctx.root), "")?;
        let profile_text = ctx.profile_dir.display().to_string();
        let resolved_text = profile.display().to_string();
        for path in open_paths(&browser_tree(private_pid)?)? {
            ctx.assert_false(
                path.starts_with(&profile_text) || path.starts_with(&resolved_text),
                &path,
            )?;
        }
        ctx.assert_eq("cookies: storage:", title(ctx, &session, &[])?)?;

        ctx.session_result(&session, &["tab", "close", &private])?;
        wait_until(
            ctx,
            || Ok(main_and_private_roots(ctx)?.1.is_empty()),
            "the private browser did not stop after its idle period",
        )?;
        wait_until(
            ctx,
            || Ok(process_start(private_pid)? != private_started),
            "the broker did not collect the exited private browser",
        )?;
        ctx.assert_false(Path::new(&private_profile).exists(), "")?;
        let (main_after, _) = main_and_private_roots(ctx)?;
        ctx.assert_eq(&main_before, &main_after)?;
        ctx.assert_eq(
            "cookies:jar_main storage:jar_main",
            open_jar(ctx, site, &session, None)?,
        )?;
        assert_below(ctx, startup_seconds, 60.0, "")
    })
}

fn only_page(pages: &Value) -> CaseOutcome<Value> {
    match items(pages) {
        [page] => Ok(page.clone()),
        other => Err(CaseError::error(
            "ValueError",
            format!("expected one page, found {}", other.len()),
        )),
    }
}

fn fetch_and_search_read_through_private_tabs(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    with_jars(ctx, |ctx, site| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["open", &site.url("/seed")])?;

        let signed_in =
            only_page(&ctx.session_result(&session, &["fetch", &site.url("/whoami")])?["pages"])?;
        let private = only_page(
            &ctx.session_result(&session, &["fetch", "--private", &site.url("/whoami")])?["pages"],
        )?;
        ctx.assert_contains("Cookie header: [seen=main].", &text(&signed_in["content"]))?;
        ctx.assert_contains("Cookie header: [].", &text(&private["content"]))?;

        ctx.session_result(&session, &["search", "duckduckgo"])?;
        let result = ctx.session_result(&session, &["search", "--private", "duckduckgo"])?;
        ctx.assert_eq("duckduckgo", &result["engine"])?;
        ctx.assert_true(truthy(&result["results"]), "")?;
        ctx.assert_eq(vec!["seen=main", ""], site.engine_cookies())
    })
}
