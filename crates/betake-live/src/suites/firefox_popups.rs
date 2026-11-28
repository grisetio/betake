use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use betake_adapter_protocol::{Event, EventName, TabId, ops};
use serde_json::{Value, json};

use super::slice4_helpers::{
    adapter_error, close_tab, code_of, get_url, items, on_screen_windows, opened_tab, pump_for,
    text, tree_of,
};
use crate::clock;
use crate::firefox_case::{DEFAULT_PROBE, Driver, FixtureServer, adapter_for};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, HarnessConfig, Lane, LiveCaseSpec,
    LiveSuiteSpec, PrefValue,
};

const SIZED: &str = "popup,width=320,height=240";
const SIZED_INNER: [i64; 2] = [320, 240];
const SETTLE: Duration = Duration::from_millis(500);
const NOT_FOUND: &str = "not_found";
const POP_UPS_ALLOWED: &str = "dom.disable_open_during_load";
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);
const ON_SCREEN: &str = "inspects host on-screen windows";
const POP_UPS_HARNESS: HarnessConfig = HarnessConfig {
    firefox_prefs: &[(POP_UPS_ALLOWED, PrefValue::Bool(false))],
    ..HarnessConfig::DEFAULT
};
const SESSION_PAGES: &[(&str, &str)] = &[
    (
        "opens-sign-in.html",
        "<!doctype html><title>Opener</title><script>window.open('sign-in.html', '_blank');</script>",
    ),
    (
        "sign-in.html",
        "<!doctype html><title>Sign in</title><p>signing in</p><script>setTimeout(() => { location.href = 'signed-in.html'; }, 300);</script>",
    ),
    (
        "signed-in.html",
        "<!doctype html><title>Signed in</title><p>signed in</p>",
    ),
    (
        "target.html",
        "<!doctype html><title>Target</title><p>target</p>",
    ),
];
const OPENER_PAGE: &str = "shop.html";
const POP_UP_PAGE: &str = "sign-in-window.html";
const SIZED_POP_UP: &str = "320x240";
const OPENER_UNCHANGED: &str = "visibility visible, 0 changes";
const POP_UP_TIMEOUT: Duration = Duration::from_secs(10);

fn report(body: &str) -> String {
    format!("fetch('/report', {{method: 'POST', body: JSON.stringify({body})}});")
}

fn pages() -> Vec<(&'static str, String)> {
    vec![
        (
            "/opens-sign-in",
            "<!doctype html><title>Opener</title><script>window.open('/sign-in', '_blank');</script>"
                .to_owned(),
        ),
        (
            "/sign-in",
            "<!doctype html><title>Sign in</title><p>signing in</p><script>setTimeout(() => { location.href = '/signed-in'; }, 300);</script>"
                .to_owned(),
        ),
        (
            "/signed-in",
            "<!doctype html><title>Signed in</title><p>signed in</p>".to_owned(),
        ),
        (
            "/opens-sized",
            format!(
                "<!doctype html><title>Sized opener</title><script>document.addEventListener('visibilitychange', () => {{{}}});const popup = window.open('/sized', 'sign-in', '{SIZED}');setTimeout(() => {{{}}}, 500);const watch = setInterval(() => {{ if (popup.closed) {{clearInterval(watch);{}}} }}, 50);</script>",
                report("{page: 'opener visibility', state: document.visibilityState}"),
                report("{page: 'opener', state: document.visibilityState}"),
                report("{page: 'pop-up closed'}"),
            ),
        ),
        (
            "/opens-sized-alone",
            format!(
                "<!doctype html><title>Sized opener</title><script>window.open('/sized', '_blank', '{SIZED},noopener');</script>"
            ),
        ),
        (
            "/sized",
            format!(
                "<!doctype html><title>Sized</title><script>{}</script>",
                report(
                    "{page: 'pop-up', inner: [innerWidth, innerHeight], opener: window.opener !== null, bars: [locationbar, menubar, personalbar, scrollbars, statusbar, toolbar].map((bar) => bar.visible)}"
                ),
            ),
        ),
        (
            "/target",
            "<!doctype html><title>Target</title><p>target</p>".to_owned(),
        ),
        (
            "/opens-and-closes",
            format!(
                "<!doctype html><title>Closer</title><script>window.open('/target', '_blank').close();window.open('/target', '_blank', '{SIZED}').close();window.open('/closes-itself', '_blank');window.open('/closes-itself', '_blank', '{SIZED}');</script>"
            ),
        ),
        (
            "/closes-itself",
            "<!doctype html><title>Closing</title><script>window.close();</script>".to_owned(),
        ),
        (
            "/follows-link",
            "<!doctype html><title>Link</title><a id=\"next\" href=\"/link-target\" target=\"_blank\">next</a><script>document.getElementById('next').click();</script>"
                .to_owned(),
        ),
        (
            "/link-target",
            format!(
                "<!doctype html><title>Link target</title><script>{}</script>",
                report("{page: 'link target', opener: window.opener !== null}"),
            ),
        ),
    ]
}

fn sized_pop_up_pages() -> [(&'static str, String); 3] {
    [
        (
            OPENER_PAGE,
            format!(
                "<!doctype html><title>Shop</title><p id=\"visibility\"></p><p id=\"pop-up\">no pop-up</p><button id=\"open\" type=\"button\">Sign in with a pop-up</button><script>const visibility = document.getElementById('visibility');const status = document.getElementById('pop-up');let changes = 0;const show = () => {{ visibility.textContent = `visibility ${{document.visibilityState}}, ${{changes}} changes`; }};document.addEventListener('visibilitychange', () => {{ changes += 1; show(); }});show();const open = () => {{ const opened = window.open('{POP_UP_PAGE}', 'sign-in', 'popup,width=320,height=240'); status.textContent = 'pop-up open'; const watch = setInterval(() => {{ if (opened.closed) {{ clearInterval(watch); status.textContent = 'pop-up closed'; }} }}, 50);}};document.getElementById('open').addEventListener('click', open);if (location.hash === '#now') {{ open(); }}</script>"
            ),
        ),
        (
            POP_UP_PAGE,
            "<!doctype html><title>Sign in</title><p id=\"size\"></p><script>const size = document.getElementById('size');const show = () => { size.textContent = `inner ${innerWidth}x${innerHeight} ${window.opener ? 'with' : 'without'} opener`; };show(); addEventListener('resize', show);</script>"
                .to_owned(),
        ),
        (
            "elsewhere.html",
            "<!doctype html><title>Elsewhere</title><p>elsewhere</p>".to_owned(),
        ),
    ]
}

pub const DRIVER_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_popups",
    "FirefoxPopUpDriverTests",
    EngineScope::Neutral,
    Lane::Serial { reason: ON_SCREEN },
    &[
        LiveCaseSpec::new(
            "test_a_window_open_pop_up_is_reported_once_with_its_opener",
            a_window_open_pop_up_is_reported_once_with_its_opener,
        ),
        LiveCaseSpec::new(
            "test_a_sized_pop_up_gets_its_own_window_and_its_requested_size",
            a_sized_pop_up_gets_its_own_window_and_its_requested_size,
        ),
        LiveCaseSpec::new(
            "test_a_sized_pop_up_without_an_opener_keeps_its_opener_tab",
            a_sized_pop_up_without_an_opener_keeps_its_opener_tab,
        ),
        LiveCaseSpec::new(
            "test_a_link_pop_up_without_an_opener_keeps_its_opener_tab",
            a_link_pop_up_without_an_opener_keeps_its_opener_tab,
        ),
        LiveCaseSpec::new(
            "test_pop_ups_that_close_at_once_are_reported_closed_and_forgotten",
            pop_ups_that_close_at_once_are_reported_closed_and_forgotten,
        ),
    ],
);

pub const SESSION_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_popups",
    "FirefoxPopUpSessionTests",
    EngineScope::Neutral,
    Lane::Serial { reason: ON_SCREEN },
    &[LiveCaseSpec::new(
        "test_a_pop_up_belongs_only_to_the_session_whose_tab_opened_it",
        a_pop_up_belongs_only_to_the_session_whose_tab_opened_it,
    )],
)
.harness(POP_UPS_HARNESS);

pub const SIZED_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_popups",
    "FirefoxSizedPopUpTests",
    EngineScope::Neutral,
    Lane::Serial { reason: ON_SCREEN },
    &[LiveCaseSpec::new(
        "test_a_sized_pop_up_opens_its_own_window_in_its_opener_session",
        a_sized_pop_up_opens_its_own_window_in_its_opener_session,
    )],
)
.harness(POP_UPS_HARNESS);

#[derive(Debug, Clone)]
struct Opened {
    tab_id: TabId,
    opener_tab_id: Option<TabId>,
}

#[derive(Default)]
struct Seen {
    opened: Vec<Opened>,
    navigated: Vec<(TabId, String)>,
    closed: Vec<TabId>,
}

struct PopUps {
    server: FixtureServer,
    driver: Driver,
    seen: Rc<RefCell<Seen>>,
}

impl Drop for PopUps {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn opener_value(tab: Option<&TabId>) -> Value {
    tab.map_or(Value::Null, |tab| Value::from(tab.as_str()))
}

impl PopUps {
    fn set_up(ctx: &mut CaseContext<'_>) -> CaseOutcome<Self> {
        let pages = pages();
        let served: Vec<(&str, &str)> = pages
            .iter()
            .map(|(path, page)| (*path, page.as_str()))
            .collect();
        let server = FixtureServer::new(DEFAULT_PROBE, &served)?;
        let seen: Rc<RefCell<Seen>> = Rc::default();
        let config = ctx.config_with(json!({"firefox_prefs": {POP_UPS_ALLOWED: false}}))?;
        let mut driver = adapter_for(config)?;
        let recorded = Rc::clone(&seen);
        driver.set_handler(EventName::PageOpened, move |event| {
            if let Event::PageOpened { opened } = event {
                recorded.borrow_mut().opened.push(Opened {
                    tab_id: opened.tab.tab_id.clone(),
                    opener_tab_id: opened.opener_tab_id.clone(),
                });
            }
        });
        let recorded = Rc::clone(&seen);
        driver.set_handler(EventName::TabNavigated, move |event| {
            if let Event::TabNavigated { tab_id, url } = event {
                recorded
                    .borrow_mut()
                    .navigated
                    .push((tab_id.clone(), url.clone()));
            }
        });
        let recorded = Rc::clone(&seen);
        driver.set_handler(EventName::PageClosed, move |event| {
            if let Event::PageClosed { tab_id } = event {
                recorded.borrow_mut().closed.push(tab_id.clone());
            }
        });
        let driver = ctx.started(Some(driver))?;
        Ok(Self {
            server,
            driver,
            seen,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.server.url(), path.trim_start_matches('/'))
    }

    fn eventually(&mut self, mut condition: impl FnMut(&Self) -> bool, what: &str) -> CaseOutcome {
        let deadline = clock::now() + EVENT_TIMEOUT;
        while !condition(self) {
            if clock::now() > deadline {
                return Err(CaseError::Failed(what.to_owned()));
            }
            pump_for(&mut self.driver, POLL)?;
        }
        Ok(())
    }

    fn open(&mut self, path: &str) -> CaseOutcome<TabId> {
        let url = self.url(path);
        opened_tab(&mut self.driver, &url)
    }

    fn assert_not_found(&mut self, ctx: &CaseContext<'_>, tab: &TabId) -> CaseOutcome {
        let raised = adapter_error(get_url(&mut self.driver, tab))?;
        ctx.assert_eq(Some(NOT_FOUND), code_of(&raised))
    }

    fn nothing_on_screen(&self, ctx: &CaseContext<'_>) -> CaseOutcome {
        let Some(pid) = self.driver.browser_pid() else {
            return ctx.fail("the browser has no pid");
        };
        let tree = tree_of(pid)?;
        let shown: Vec<_> = on_screen_windows()?
            .into_iter()
            .filter(|window| i32::try_from(window.pid).is_ok_and(|pid| tree.contains(&pid)))
            .collect();
        ctx.assert_eq(json!([]), shown)
    }

    fn reports(&self, page: &str) -> Vec<Value> {
        self.server
            .reports()
            .into_iter()
            .filter(|report| {
                report.is_object() && report.get("page").and_then(Value::as_str) == Some(page)
            })
            .collect()
    }

    fn openers(&self) -> Vec<Value> {
        self.seen
            .borrow()
            .opened
            .iter()
            .map(|event| opener_value(event.opener_tab_id.as_ref()))
            .collect()
    }

    fn first_opened(&self) -> CaseOutcome<TabId> {
        self.seen
            .borrow()
            .opened
            .first()
            .map(|event| event.tab_id.clone())
            .ok_or_else(|| CaseError::Failed("no pop-up was reported".into()))
    }

    fn closed(&self) -> Vec<TabId> {
        self.seen.borrow().closed.clone()
    }
}

fn tab_names(tabs: &[TabId]) -> Vec<String> {
    tabs.iter().map(|tab| tab.as_str().to_owned()).collect()
}

fn a_window_open_pop_up_is_reported_once_with_its_opener(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut popups = PopUps::set_up(ctx)?;
    let opener = popups.open("/opens-sign-in")?;
    popups.eventually(
        |popups| !popups.seen.borrow().opened.is_empty(),
        "no pop-up was reported",
    )?;
    let popup = popups.first_opened()?;
    let signed_in = popups.url("/signed-in");
    popups.eventually(
        |popups| {
            popups
                .seen
                .borrow()
                .navigated
                .iter()
                .any(|(tab, url)| *tab == popup && *url == signed_in)
        },
        "the pop-up's own navigation was not reported",
    )?;

    ctx.assert_eq(vec![opener_value(Some(&opener))], popups.openers())?;
    ctx.assert_true(opener != popup, &format!("{opener} == {popup}"))?;
    ctx.assert_eq(&signed_in, get_url(&mut popups.driver, &popup)?)?;
    ctx.assert_eq(
        "Signed in",
        popups.driver.call(
            ops::GetTitle {
                tab_id: popup.clone(),
            },
            None,
        )?,
    )?;
    ctx.assert_eq(
        popups.url("/opens-sign-in"),
        get_url(&mut popups.driver, &opener)?,
    )?;
    let target = popups.url("/target");
    opened_tab(&mut popups.driver, &target)?;
    pump_for(&mut popups.driver, SETTLE)?;
    ctx.assert_eq(1, popups.seen.borrow().opened.len())?;

    close_tab(&mut popups.driver, &popup)?;
    ctx.assert_eq(Vec::<String>::new(), tab_names(&popups.closed()))?;
    popups.assert_not_found(ctx, &popup)
}

fn a_sized_pop_up_gets_its_own_window_and_its_requested_size(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut popups = PopUps::set_up(ctx)?;
    let opener = popups.open("/opens-sized")?;
    popups.eventually(
        |popups| {
            !popups.seen.borrow().opened.is_empty()
                && !popups.reports("pop-up").is_empty()
                && !popups.reports("opener").is_empty()
        },
        "the pop-up was not adopted or a page never reported",
    )?;
    let popup_view = popups
        .reports("pop-up")
        .first()
        .cloned()
        .unwrap_or_default();

    ctx.assert_eq(vec![opener_value(Some(&opener))], popups.openers())?;
    ctx.assert_eq(SIZED_INNER, &popup_view["inner"])?;
    ctx.assert_true(popup_view["opener"].as_bool() == Some(true), "")?;
    ctx.assert_eq([false; 6], &popup_view["bars"])?;
    ctx.assert_eq(
        vec!["visible"],
        popups
            .reports("opener")
            .iter()
            .map(|report| report["state"].clone())
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(Vec::<Value>::new(), popups.reports("opener visibility"))?;
    popups.nothing_on_screen(ctx)?;

    let popup = popups.first_opened()?;
    close_tab(&mut popups.driver, &popup)?;
    popups.eventually(
        |popups| !popups.reports("pop-up closed").is_empty(),
        "the opener never saw its pop-up close",
    )?;
    ctx.assert_eq(Vec::<String>::new(), tab_names(&popups.closed()))?;
    ctx.assert_eq(Vec::<Value>::new(), popups.reports("opener visibility"))?;
    ctx.assert_eq(
        popups.url("/opens-sized"),
        get_url(&mut popups.driver, &opener)?,
    )
}

fn a_sized_pop_up_without_an_opener_keeps_its_opener_tab(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut popups = PopUps::set_up(ctx)?;
    let opener = popups.open("/opens-sized-alone")?;
    popups.eventually(
        |popups| !popups.seen.borrow().opened.is_empty() && !popups.reports("pop-up").is_empty(),
        "the pop-up was not adopted or never reported",
    )?;
    let popup = popups.first_opened()?;

    ctx.assert_eq(vec![opener_value(Some(&opener))], popups.openers())?;
    let view = popups
        .reports("pop-up")
        .first()
        .cloned()
        .unwrap_or_default();
    ctx.assert_eq(SIZED_INNER, &view["inner"])?;
    ctx.assert_false(view["opener"].as_bool() != Some(false), "")?;
    close_tab(&mut popups.driver, &popup)?;
    popups.assert_not_found(ctx, &popup)
}

fn a_link_pop_up_without_an_opener_keeps_its_opener_tab(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let mut popups = PopUps::set_up(ctx)?;
    let opener = popups.open("/follows-link")?;
    popups.eventually(
        |popups| !popups.seen.borrow().opened.is_empty(),
        "no pop-up was reported",
    )?;
    let popup = popups.first_opened()?;
    popups.eventually(
        |popups| !popups.reports("link target").is_empty(),
        "the pop-up never loaded",
    )?;

    ctx.assert_eq(
        opener_value(Some(&opener)),
        popups.openers().first().cloned().unwrap_or_default(),
    )?;
    ctx.assert_eq(
        vec![false],
        popups
            .reports("link target")
            .iter()
            .map(|report| report["opener"].clone())
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(
        popups.url("/link-target"),
        get_url(&mut popups.driver, &popup)?,
    )
}

fn pop_ups_that_close_at_once_are_reported_closed_and_forgotten(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let mut popups = PopUps::set_up(ctx)?;
    let opener = popups.open("/opens-and-closes")?;
    popups.eventually(
        |popups| popups.seen.borrow().closed.len() >= 2,
        "the pop-ups were not reported closed",
    )?;
    pump_for(&mut popups.driver, SETTLE)?;

    let openers: BTreeSet<String> = popups.openers().iter().map(text).collect();
    ctx.assert_eq(BTreeSet::from([opener.as_str().to_owned()]), openers)?;
    let mut opened: Vec<String> = popups
        .seen
        .borrow()
        .opened
        .iter()
        .map(|event| event.tab_id.as_str().to_owned())
        .collect();
    let closed = popups.closed();
    let mut closed_names = tab_names(&closed);
    opened.sort();
    closed_names.sort();
    ctx.assert_eq(&closed_names, &opened)?;
    for tab in &closed {
        popups.assert_not_found(ctx, tab)?;
    }
    ctx.assert_eq(
        popups.url("/opens-and-closes"),
        get_url(&mut popups.driver, &opener)?,
    )
}

fn fixture_url(ctx: &CaseContext<'_>, name: &str) -> String {
    let index = ctx.pages.index_url();
    let base = index
        .rsplit_once('/')
        .map_or(index.as_str(), |(base, _)| base);
    format!("{base}/{name}")
}

fn tabs(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<Value>> {
    Ok(items(&ctx.session_result(session, &["tab", "list"])?["tabs"]).to_vec())
}

fn tab_ids(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    Ok(tabs(ctx, session)?
        .iter()
        .map(|tab| text(&tab["tab_id"]))
        .collect())
}

fn write_fixture_page(ctx: &CaseContext<'_>, name: &str, source: &str) -> CaseOutcome {
    let path = ctx.root.join("fixture-pages").join(name);
    std::fs::write(&path, source).map_err(|error| CaseError::error("OSError", error))
}

fn a_pop_up_belongs_only_to_the_session_whose_tab_opened_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    for (name, source) in SESSION_PAGES {
        write_fixture_page(ctx, name, source)?;
    }
    ctx.with_broker(true, |ctx| {
        let owner = ctx.session_name("owner");
        let other = ctx.session_name("other");
        let other_tab =
            ctx.session_result(&other, &["tab", "new", &fixture_url(ctx, "target.html")])?;
        let opener = ctx.session_result(
            &owner,
            &["tab", "new", &fixture_url(ctx, "opens-sign-in.html")],
        )?;
        let signed_in = fixture_url(ctx, "signed-in.html");

        let deadline = clock::now() + EVENT_TIMEOUT;
        let mut popup: Option<Value> = None;
        while clock::now() < deadline {
            popup = tabs(ctx, &owner)?
                .into_iter()
                .find(|tab| tab["url"].as_str() == Some(signed_in.as_str()));
            if popup.is_some() {
                break;
            }
            clock::pause(POLL);
        }
        let Some(popup) = popup else {
            return ctx.fail("the pop-up never reached its own page");
        };
        let popup_tab = text(&popup["tab_id"]);

        ctx.assert_eq("Signed in", &popup["title"])?;
        ctx.assert_eq(
            BTreeSet::from([text(&opener["tab_id"]), popup_tab.clone()]),
            tab_ids(ctx, &owner)?.into_iter().collect::<BTreeSet<_>>(),
        )?;
        ctx.assert_eq(vec![text(&other_tab["tab_id"])], tab_ids(ctx, &other)?)?;
        ctx.assert_eq(
            "not_found",
            &ctx.session_error(&other, &["get", "url", "--tab", &popup_tab])?["code"],
        )?;
        ctx.assert_eq(
            json!({"url": signed_in}),
            ctx.session_result(&owner, &["get", "url", "--tab", &popup_tab])?,
        )?;
        ctx.stop_broker()
    })
}

fn wait_for_pop_up(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    let deadline = clock::now() + POP_UP_TIMEOUT;
    let pop_up = fixture_url(ctx, POP_UP_PAGE);
    while clock::now() < deadline {
        if let Some(tab) = tabs(ctx, session)?
            .iter()
            .find(|tab| tab["url"].as_str() == Some(pop_up.as_str()))
        {
            return Ok(text(&tab["tab_id"]));
        }
        clock::pause(POLL);
    }
    ctx.fail("the pop-up never entered the session's tab list")
}

fn open_sized_pop_up(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    let url = format!("{}#now", fixture_url(ctx, OPENER_PAGE));
    Ok(text(
        &ctx.session_result(session, &["tab", "new", &url])?["tab_id"],
    ))
}

fn a_sized_pop_up_opens_its_own_window_in_its_opener_session(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    for (name, source) in sized_pop_up_pages() {
        write_fixture_page(ctx, name, &source)?;
    }
    ctx.with_broker(true, |ctx| {
        let owner = ctx.session_name("owner");
        let other = ctx.session_name("other");
        let other_tab = text(
            &ctx.session_result(&other, &["tab", "new", &fixture_url(ctx, "elsewhere.html")])?
                ["tab_id"],
        );
        let opener = open_sized_pop_up(ctx, &owner)?;
        let popup = wait_for_pop_up(ctx, &owner)?;

        ctx.session_result(
            &owner,
            &[
                "wait",
                "--text",
                &format!("inner {SIZED_POP_UP} with opener"),
                "--tab",
                &popup,
            ],
        )?;
        ctx.session_result(
            &owner,
            &["wait", "--text", OPENER_UNCHANGED, "--tab", &opener],
        )?;
        ctx.assert_eq(vec![other_tab], tab_ids(ctx, &other)?)?;
        ctx.assert_eq(
            "not_found",
            &ctx.session_error(&other, &["get", "url", "--tab", &popup])?["code"],
        )?;

        ctx.session_result(&owner, &["tab", "close", &popup])?;
        ctx.session_result(
            &owner,
            &["wait", "--text", "pop-up closed", "--tab", &opener],
        )?;
        ctx.session_result(
            &owner,
            &["wait", "--text", OPENER_UNCHANGED, "--tab", &opener],
        )?;
        ctx.assert_eq(vec![opener], tab_ids(ctx, &owner)?)?;
        ctx.stop_broker()
    })
}
