use std::cell::Cell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::future::{Future, pending, poll_fn};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::OnceLock;
use std::task::Poll;

use betake_adapter_protocol::types::{DownloadedFile, LoadState};
use betake_adapter_protocol::{Json, JsonObject, ops};
use betake_core::inputs::{RedirectWrapper, SEARCH_ENGINES};
use betake_core::navigation::{Page, UNBOUND_ENGINE_TIMEOUT_MS};
use betake_core::recent_pages::RecentPages;
use betake_core::search_results::{SearchResult, parse_results_with, search_url_with};
use betake_core::search_sites::{SearchSites, SiteHost};
use betake_core::site_pacing::{PACING_GRACE_MS, SiteAvailability};
use betake_core::tabs::ShownTab;
use betake_core::{Deadline, ErrorCode, Monotonic, SessionId, SiteRefusal, Span, TabKind};
use betake_installation::SearchEnginePlace;
use betake_journal::Context;
use betake_observation::{normalize_rendered_text, render_page_text};
use betake_page_data::page_content::{
    Outline, PageText, compact_text, content_window, find_passages, parse_article, parse_outline,
    shared_limit,
};
use betake_page_data::text::PyStr;
use betake_protocol::{Integer, Object, Value};
use betake_values::CanonicalUrl;

use crate::adapter_client::EngineLink;
use crate::broker::Broker;
use crate::convert::{engine_tab, rendered};
use crate::engine::{EngineFailure, call};
use crate::failure::RequestFailure;
use crate::json::text;
use crate::navigation::Turn;
use crate::observation::{integer, milliseconds};
use crate::race::{First, first};

const SEARCH_ENGINE_TIMEOUT_MS: u64 = 20_000;
const SEARCH_RENDER_WAIT_MS: u64 = 4_000;
const SEARCH_STABLE_MS: u64 = 150;
const SEARCH_SCRIPT_ATTEMPTS: usize = 3;
const NO_RESULTS: &str = "no_results";

const FETCH_CONCURRENCY: usize = 4;
const FETCH_URL_TIMEOUT_MS: u64 = 30_000;
const FETCH_ANSWER_RESERVE_MS: u64 = 50;
const FETCH_CONTENT_BYTES: usize = 12_000;
const FETCH_BATCH_CONTENT_BYTES: usize = 24_000;
const FETCH_FULL_CONTENT_BYTES: usize = 262_144;
const FETCH_OUTLINE_BYTES: usize = 1_000;
const FETCH_QUIET_MS: u64 = 150;
const FETCH_SETTLE_MS: u64 = 2_000;
const FETCH_MIN_ARTICLE_CHARS: usize = 400;
const FETCH_MIN_ARTICLE_COVERAGE: f64 = 0.25;
const FETCH_FIND_CONTEXT_LINES: usize = 2;
const FETCH_REUSE_SECONDS: f64 = 120.0;
const FETCH_REUSED_PAGES: usize = 32;

const READABILITY_JS: &str = include_str!("../../../src/betake/readability.js");

const SEARCH_RESULTS_SCRIPT: &str = r#"
async ({
  resultSelector, linkSelector, titleSelector, snippetSelector, waitMs, stableMs,
}) => {
  const text = (node) => (node ? node.textContent || '' : '');
  const collect = () => Array.from(document.querySelectorAll(resultSelector))
    .map((node) => {
      const link = node.querySelector(linkSelector);
      return {
        href: link ? link.href : null,
        title: text(node.querySelector(titleSelector)),
        snippet: text(node.querySelector(snippetSelector)),
      };
    })
    .filter((item) => item.href);
  const deadline = Date.now() + waitMs;
  let items = collect();
  let stableSince = Date.now();
  while (Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 50));
    const next = collect();
    if (next.length !== items.length) stableSince = Date.now();
    items = next;
    if (items.length > 0 && Date.now() - stableSince >= stableMs) break;
  }
  return items;
}
"#;

const ARTICLE_BODY: &str = r#"
const blocks = new Set([
  'ADDRESS', 'ARTICLE', 'ASIDE', 'BLOCKQUOTE', 'DD', 'DIV', 'DL', 'DT',
  'FIELDSET', 'FIGCAPTION', 'FIGURE', 'FOOTER', 'FORM', 'H1', 'H2', 'H3',
  'H4', 'H5', 'H6', 'HEADER', 'HR', 'LI', 'MAIN', 'NAV', 'OL', 'P', 'SECTION',
  'TABLE', 'TR', 'UL',
]);
const source = document.cloneNode(true);
const displayed = new Map();
const rendered = (element) => {
  let target = element;
  while (target && getComputedStyle(target).display === 'contents') {
    target = target.parentElement;
  }
  if (!target) return true;
  if (!displayed.has(target)) {
    displayed.set(target, target.checkVisibility({ visibilityProperty: true }));
  }
  return displayed.get(target);
};
if (document.body && source.body) {
  const originals = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  const copies = source.createTreeWalker(source.body, NodeFilter.SHOW_TEXT);
  const unseen = [];
  while (originals.nextNode() && copies.nextNode()) {
    const parent = originals.currentNode.parentElement;
    if (parent && !rendered(parent)) unseen.push(copies.currentNode);
  }
  for (const node of unseen) node.remove();
}
const outline = (root, shown) => Array.from(root.querySelectorAll('h1, h2, h3, h4, h5, h6'))
  .filter(shown)
  .flatMap((heading) => {
    const label = (heading.innerText || '').replace(/\s+/g, ' ').trim();
    return label ? [`${'#'.repeat(Number(heading.localName[1]))} ${label}`] : [];
  });
const pageHeadings = outline(document, rendered);
let parsed = null;
try {
  parsed = new Readability(source, {
    serializer: (element) => element,
  }).parse();
} catch (error) {
  return { pageHeadings };
}
if (!parsed || !parsed.content) return { pageHeadings };
const solid = (text) => text.replace(/\s+/g, '').length;
const visibleChars = solid(document.body ? document.body.innerText : '');
const lines = [];
let line = '';
const flush = () => {
  const collapsed = line.replace(/\s+/g, ' ').trim();
  if (collapsed && !/^(#+|-|\|)$/.test(collapsed)) lines.push(collapsed);
  line = '';
};
const walk = (node) => {
  if (node.nodeType === Node.TEXT_NODE) {
    line += node.textContent;
    return;
  }
  if (node.nodeType !== Node.ELEMENT_NODE) return;
  const tag = node.nodeName;
  if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT') return;
  if (tag === 'BR') {
    flush();
    return;
  }
  if (tag === 'PRE') {
    flush();
    for (const row of node.textContent.split('\n')) {
      if (row.trim()) lines.push(row.replace(/\s+$/, ''));
    }
    return;
  }
  if (tag === 'A') {
    const target = node.getAttribute('href') || '';
    const label = node.textContent.replace(/\s+/g, ' ').trim();
    if (label && /^https?:/i.test(node.href) && !target.startsWith('#')) {
      line += `[${label}](${node.href})`;
      return;
    }
  }
  const heading = /^H([1-6])$/.exec(tag);
  const block = blocks.has(tag);
  if (block) flush();
  if (heading) line = '#'.repeat(Number(heading[1])) + ' ';
  else if (tag === 'LI') line = '- ';
  for (const child of node.childNodes) walk(child);
  if (tag === 'TD' || tag === 'TH') line += ' | ';
  if (block) flush();
};
walk(parsed.content);
flush();
return {
  title: parsed.title || '',
  text: lines.join('\n'),
  coverage: visibleChars ? solid(parsed.textContent || '') / visibleChars : 0,
  articleHeadings: outline(parsed.content, () => true),
  pageHeadings,
};
"#;

fn article_script() -> &'static str {
    static SCRIPT: OnceLock<String> = OnceLock::new();
    SCRIPT.get_or_init(|| {
        format!("() => {{\nconst module = undefined;\n{READABILITY_JS}\n{ARTICLE_BODY}\n}}")
    })
}

#[derive(Debug, Clone)]
pub struct SearchEngineSpec {
    pub name: &'static str,
    pub host: String,
    pub url_template: String,
    pub result_selector: &'static str,
    pub link_selector: &'static str,
    pub title_selector: &'static str,
    pub snippet_selector: &'static str,
    pub wrappers: &'static [RedirectWrapper],
}

impl SearchEngineSpec {
    fn builtin(name: &str) -> Option<Self> {
        let base = SEARCH_ENGINES.iter().find(|engine| engine.name == name)?;
        let (result_selector, link_selector, title_selector, snippet_selector) = match base.name {
            "duckduckgo" => (
                "li[data-layout=\"organic\"]",
                "a[data-testid=\"result-title-a\"]",
                "a[data-testid=\"result-title-a\"]",
                "[data-result=\"snippet\"]",
            ),
            "bing" => (
                "#b_results > li.b_algo",
                "h2 > a",
                "h2",
                ".b_caption p, p.b_lineclamp2",
            ),
            _ => return None,
        };
        Some(Self {
            name: base.name,
            host: base.host.to_owned(),
            url_template: base.url_template.to_owned(),
            result_selector,
            link_selector,
            title_selector,
            snippet_selector,
            wrappers: base.wrappers,
        })
    }

    pub fn from_places(places: &[SearchEnginePlace]) -> Vec<Self> {
        if places.is_empty() {
            return SEARCH_ENGINES
                .iter()
                .filter_map(|engine| Self::builtin(engine.name))
                .collect();
        }
        places
            .iter()
            .filter_map(|place| {
                let mut spec = Self::builtin(place.name())?;
                spec.host = place.host().to_owned();
                spec.url_template = place.url_template().to_owned();
                Some(spec)
            })
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct LoadedPage {
    pub final_url: String,
    pub title: String,
    pub text: PyStr,
    pub outline: Outline,
    pub extraction: &'static str,
    pub loaded_at: f64,
    pub page_text: Option<PageText>,
}

pub struct WebReaderState {
    pub engines: Vec<SearchEngineSpec>,
    recent: RecentPages<LoadedPage>,
    private_recent: RecentPages<LoadedPage>,
}

impl WebReaderState {
    pub fn new(places: &[SearchEnginePlace]) -> Self {
        Self {
            engines: SearchEngineSpec::from_places(places),
            recent: RecentPages::new(FETCH_REUSE_SECONDS, FETCH_REUSED_PAGES),
            private_recent: RecentPages::new(FETCH_REUSE_SECONDS, FETCH_REUSED_PAGES),
        }
    }

    pub fn forget(&mut self, session: SessionId) {
        let workspace = session.to_string();
        self.recent.forget(&workspace);
        self.private_recent.forget(&workspace);
    }

    fn get(
        &mut self,
        session: SessionId,
        url: &str,
        private: bool,
        now: f64,
    ) -> Option<Rc<LoadedPage>> {
        let workspace = session.to_string();
        let store = if private {
            &mut self.private_recent
        } else {
            &mut self.recent
        };
        store.get(&workspace, url, now)
    }

    fn put(&mut self, session: SessionId, url: &str, page: &Rc<LoadedPage>, private: bool) {
        let workspace = session.to_string();
        let store = if private {
            &mut self.private_recent
        } else {
            &mut self.recent
        };
        store.put(
            &workspace,
            [url, page.final_url.as_str()],
            page,
            page.loaded_at,
        );
    }
}

fn is_page_failure(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::SiteCoolingDown
            | ErrorCode::SiteBlocked
            | ErrorCode::ChallengeNeedsHuman
            | ErrorCode::PacingTimeout
            | ErrorCode::NavigationFailed
            | ErrorCode::WaitTimeout
            | ErrorCode::ObservationFailed
            | ErrorCode::NotFound
    )
}

fn shlex_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_owned();
    }
    let safe = value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_%@+=:,./-".contains(&byte));
    if safe {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[derive(Clone, Copy)]
enum SkipReason {
    Failed(ErrorCode),
    NoResults,
}

impl SkipReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Failed(code) => code.as_str(),
            Self::NoResults => NO_RESULTS,
        }
    }
}

struct SkippedEngine {
    name: &'static str,
    reason: SkipReason,
    detail: String,
}

fn skipped_projection(skipped: &[SkippedEngine], exclude: Option<&str>) -> Value {
    Value::Array(
        skipped
            .iter()
            .filter(|entry| exclude.is_none_or(|excluded| entry.name != excluded))
            .map(|entry| {
                let mut object = Object::new();
                object.insert("engine", text(entry.name));
                object.insert("reason", text(entry.reason.as_str()));
                Value::Object(object)
            })
            .collect(),
    )
}

fn no_results_next(query: &str) -> String {
    let sites = SearchSites::of_query(query);
    let hosts: Vec<&str> = sites.wanted().iter().map(SiteHost::as_str).collect();
    let hosts = hosts.join(" or ");
    match (hosts.is_empty(), query.contains('"')) {
        (true, true) => "drop the quotes or use broader words".to_owned(),
        (true, false) => "use broader words".to_owned(),
        (false, true) => format!(
            "nothing found on {hosts}; drop the quotes, use broader words, or leave out site: to search every site"
        ),
        (false, false) => format!(
            "nothing found on {hosts}; use broader words, or leave out site: to search every site"
        ),
    }
}

struct PageFailure {
    code: ErrorCode,
    detail: String,
}

impl PageFailure {
    fn unfinished() -> Self {
        Self {
            code: ErrorCode::WaitTimeout,
            detail: "the page did not finish within the fetch limit".to_owned(),
        }
    }

    fn of(failure: RequestFailure) -> Result<Self, RequestFailure> {
        if matches!(
            failure,
            RequestFailure::Deadline | RequestFailure::Engine(EngineFailure::DeadlineExpired)
        ) {
            return Ok(Self::unfinished());
        }
        if !is_page_failure(failure.code()) {
            return Err(failure);
        }
        Ok(Self {
            code: failure.code(),
            detail: failure.to_string(),
        })
    }

    fn page(&self, url: &str) -> Object {
        let mut error = Object::new();
        error.insert("code", text(self.code.as_str()));
        error.insert("detail", text(self.detail.as_str()));
        let mut page = Object::new();
        page.insert("url", text(url));
        page.insert("error", Value::Object(error));
        page
    }
}

struct TemporaryTab {
    broker: Rc<Broker>,
    link: EngineLink,
    tab: Option<ShownTab>,
}

impl TemporaryTab {
    fn new(broker: Rc<Broker>, link: EngineLink, tab: ShownTab) -> Self {
        Self {
            broker,
            link,
            tab: Some(tab),
        }
    }

    async fn close(mut self) {
        if let Some(tab) = self.tab.as_ref() {
            let id = tab.id;
            self.broker.close_temporary_tab(id, &self.link).await;
            self.tab = None;
        }
    }
}

impl Drop for TemporaryTab {
    fn drop(&mut self) {
        if let Some(tab) = self.tab.take() {
            self.broker
                .abandoned_temporary_tabs
                .borrow_mut()
                .push((tab.id, self.link.clone()));
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SearchAsk<'a> {
    pub query: &'a str,
    pub limit: i64,
    pub private: bool,
}

#[derive(Debug, Clone)]
pub struct FetchAsk {
    pub urls: Vec<CanonicalUrl>,
    pub from_byte: usize,
    pub full: bool,
    pub find: Option<String>,
    pub private: bool,
}

#[derive(Clone, Copy)]
struct WebAt<'a> {
    session: SessionId,
    link: &'a EngineLink,
    deadline: Option<&'a Deadline>,
    base: &'a Context,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchStage {
    WaitingSlot,
    WaitingPacing,
    Loading,
}

struct FetchOne {
    index: usize,
    url: String,
    from_byte: usize,
    full: bool,
    find: Option<String>,
    private: bool,
    site: Option<String>,
    stage: Cell<FetchStage>,
}

impl FetchOne {
    fn queues_behind(&self, ahead: &Self, cached: bool) -> bool {
        !cached
            && self.site.is_some()
            && self.site == ahead.site
            && self.stage.get() != FetchStage::Loading
            && ahead.stage.get() == FetchStage::WaitingPacing
    }
}

enum PageSource<'a> {
    Kept(Rc<LoadedPage>),
    Load(Turn<'a>),
}

enum PageOutcome<'a> {
    Unread(Object),
    Read(ReadPage<'a>),
}

enum Fetched<'a> {
    Page(PageOutcome<'a>),
    Failed(PageFailure),
}

type FetchFuture<'a> = Pin<Box<dyn Future<Output = Result<Fetched<'a>, RequestFailure>> + 'a>>;

enum FetchEvent<'a> {
    Finished(&'a FetchOne, Result<Fetched<'a>, RequestFailure>),
    TurnTaken,
    OutOfTime,
}

fn next_to_start(
    waiting: &VecDeque<&FetchOne>,
    in_flight: &[(&FetchOne, FetchFuture<'_>)],
    is_cached: impl Fn(&FetchOne) -> bool,
) -> Option<usize> {
    if let Some(cached) = waiting.iter().position(|one| is_cached(one)) {
        return Some(cached);
    }
    let active_loads = in_flight
        .iter()
        .filter(|(one, _)| one.stage.get() != FetchStage::WaitingPacing)
        .count();
    if active_loads >= FETCH_CONCURRENCY {
        return None;
    }
    waiting.iter().position(|one| {
        !in_flight
            .iter()
            .any(|(ahead, _)| one.queues_behind(ahead, false))
    })
}

impl FetchOne {
    fn command(&self, from_byte: Option<usize>, find: Option<&str>) -> String {
        let mut words = vec![
            "betake".to_owned(),
            "fetch".to_owned(),
            shlex_quote(&self.url),
        ];
        if let Some(from_byte) = from_byte {
            words.push("--from".to_owned());
            words.push(from_byte.to_string());
        }
        if self.private {
            words.push("--private".to_owned());
        }
        if self.full {
            words.push("--full".to_owned());
        }
        if let Some(find) = find {
            words.push("--find".to_owned());
            if find.starts_with('-') && find != "-" {
                words.push("--".to_owned());
            }
            words.push(shlex_quote(find));
        }
        words.join(" ")
    }

    fn continuation(&self, from_byte: usize) -> String {
        self.command(Some(from_byte), self.find.as_deref())
    }

    fn whole_page(&self) -> String {
        self.command(None, None)
    }
}

enum Reading {
    Text {
        body: String,
        matches: Option<usize>,
    },
    Missed,
}

struct ReadPage<'a> {
    ask: &'a FetchOne,
    loaded: Rc<LoadedPage>,
    reading: Reading,
    loaded_seconds_ago: Option<i64>,
    downloads: Vec<Value>,
}

impl ReadPage<'_> {
    fn into_object(self, limit: usize) -> Object {
        let mut page = Object::new();
        page.insert("url", text(self.ask.url.as_str()));
        page.insert("final_url", text(self.loaded.final_url.as_str()));
        page.insert("title", text(self.loaded.title.as_str()));
        page.insert("extraction", text(self.loaded.extraction));
        let (matches, truncated, next) = match &self.reading {
            Reading::Text { body, matches } => {
                let window = content_window(body, self.ask.from_byte, limit);
                let truncated = window.truncated();
                page.insert("content", text(window.content));
                page.insert("from", integer(window.start));
                page.insert(
                    "returned_bytes",
                    integer(window.end.saturating_sub(window.start)),
                );
                page.insert("total_bytes", integer(window.total_bytes));
                let next = truncated.then(|| self.ask.continuation(window.end));
                (*matches, truncated, next)
            }
            Reading::Missed => {
                let total_bytes = self.loaded.text.to_string_lossy().len();
                let outline = &self.loaded.outline;
                page.insert("total_bytes", integer(total_bytes));
                if !outline.headings.is_empty() {
                    let headings = outline.headings.iter().map(String::as_str).map(text);
                    page.insert("headings", Value::Array(headings.collect()));
                    page.insert("total_headings", integer(outline.total));
                }
                let next = (total_bytes > 0).then(|| self.ask.whole_page());
                (Some(0), false, next)
            }
        };
        if let Some(state) = self.loaded.page_text {
            page.insert("page_text", text(state.as_str()));
        }
        if let Some(count) = matches {
            page.insert("matches", integer(count));
        }
        if let Some(seconds) = self.loaded_seconds_ago {
            page.insert("loaded_seconds_ago", Value::Integer(Integer::from(seconds)));
        }
        if truncated {
            page.insert("truncated", Value::Bool(true));
        }
        if let Some(command) = next {
            page.insert("continue", text(command));
        }
        if !self.downloads.is_empty() {
            page.insert("downloads", Value::Array(self.downloads));
        }
        page
    }
}

fn batch_limit(fetched: &[PageOutcome<'_>]) -> usize {
    let mut outlined = 0;
    let mut demands = Vec::with_capacity(fetched.len());
    for page in fetched {
        let PageOutcome::Read(page) = page else {
            continue;
        };
        match &page.reading {
            Reading::Text { body, .. } => demands.push(
                body.len()
                    .saturating_sub(page.ask.from_byte)
                    .min(FETCH_CONTENT_BYTES),
            ),
            Reading::Missed => outlined += page.loaded.outline.bytes(),
        }
    }
    shared_limit(demands, FETCH_BATCH_CONTENT_BYTES.saturating_sub(outlined))
        .min(FETCH_CONTENT_BYTES)
}

impl Broker {
    fn sub_deadline(&self, outer: Option<&Deadline>, limit_ms: u64) -> Deadline {
        let budget_ms = outer.map_or(limit_ms, |outer| {
            outer.remaining_ms(self.clock.monotonic()).min(limit_ms)
        });
        Deadline::new(self.clock.monotonic(), budget_ms)
    }

    fn deadline_reached(&self, deadline: &Deadline) -> bool {
        let now = self.clock.monotonic();
        deadline.check(now).is_err() || deadline.wake_at().is_some_and(|at| now >= at)
    }

    fn remaining_ms(&self, deadline: Option<&Deadline>) -> u64 {
        deadline.map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
            deadline.remaining_ms(self.clock.monotonic())
        })
    }

    async fn load_temporary(
        &self,
        at: WebAt<'_>,
        tab: betake_core::TabId,
        url: &str,
        turn: Turn<'_>,
    ) -> Result<Page, RequestFailure> {
        let cooling_before: HashSet<String> = self
            .pacing
            .borrow()
            .cooldowns(self.clock.wall())
            .into_iter()
            .map(|breaker| breaker.site)
            .collect();
        let navigated = call(
            at.link,
            ops::Navigate {
                tab_id: engine_tab(tab),
                url: url.to_owned(),
                wait_until: LoadState::Domcontentloaded,
            },
            at.deadline,
        )
        .await?;
        drop(turn);
        let page = Page {
            url: navigated.url,
            title: navigated.title,
        };
        let cleared = self
            .clear_challenge(at.session, tab, page, at.link, at.deadline, Some(at.base))
            .await;
        self.record_page_loads(at.session, at.base, at.link, at.deadline)
            .await;
        let cleared = cleared?;
        if let Err(mut failure) = self.ensure_site_open(&cleared.url) {
            if let RequestFailure::Site(SiteRefusal::CoolingDown {
                ref site,
                ref mut caused_by_this_load,
                ..
            }) = failure
                && !cooling_before.contains(site)
            {
                self.check_readable(tab, at.link, at.deadline).await?;
                *caused_by_this_load = true;
            }
            return Err(failure);
        }
        Ok(cleared)
    }

    async fn settle_fetch(
        &self,
        tab: betake_core::TabId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<(), RequestFailure> {
        let timeout_ms = FETCH_SETTLE_MS.min(self.remaining_ms(deadline));
        call(
            link,
            ops::Settle {
                tab_id: engine_tab(tab),
                quiet_ms: milliseconds(FETCH_QUIET_MS),
                timeout_ms: milliseconds(timeout_ms),
            },
            deadline,
        )
        .await?;
        Ok(())
    }

    async fn extract_search_results(
        &self,
        at: WebAt<'_>,
        tab: betake_core::TabId,
        mut page: Page,
        engine: &SearchEngineSpec,
    ) -> Result<Value, RequestFailure> {
        let mut attempts = 0;
        loop {
            attempts += 1;
            let wait_ms = SEARCH_RENDER_WAIT_MS
                .min(self.remaining_ms(at.deadline).saturating_sub(500).max(1));
            let mut arg = JsonObject::new();
            arg.insert(
                "resultSelector",
                Json::String(engine.result_selector.to_owned()),
            );
            arg.insert(
                "linkSelector",
                Json::String(engine.link_selector.to_owned()),
            );
            arg.insert(
                "titleSelector",
                Json::String(engine.title_selector.to_owned()),
            );
            arg.insert(
                "snippetSelector",
                Json::String(engine.snippet_selector.to_owned()),
            );
            arg.insert("waitMs", Json::Int(milliseconds(wait_ms)));
            arg.insert("stableMs", Json::Int(milliseconds(SEARCH_STABLE_MS)));
            let raw = match call(
                at.link,
                ops::RunPageScript {
                    tab_id: engine_tab(tab),
                    script: SEARCH_RESULTS_SCRIPT.to_owned(),
                    argument: Json::Object(arg),
                },
                at.deadline,
            )
            .await
            {
                Ok(raw) => raw.to_value(),
                Err(error) => {
                    let failure = RequestFailure::from(error);
                    if failure.code() != ErrorCode::ObservationFailed
                        || attempts >= SEARCH_SCRIPT_ATTEMPTS
                    {
                        return Err(failure);
                    }
                    self.settle_fetch(tab, at.link, at.deadline).await?;
                    page = self
                        .clear_challenge(at.session, tab, page, at.link, at.deadline, Some(at.base))
                        .await?;
                    continue;
                }
            };
            let non_empty = match &raw {
                Value::Array(items) => !items.is_empty(),
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Object(_) => false,
            };
            if non_empty || attempts >= SEARCH_SCRIPT_ATTEMPTS {
                return Ok(raw);
            }
            let settled = self
                .clear_challenge(
                    at.session,
                    tab,
                    page.clone(),
                    at.link,
                    at.deadline,
                    Some(at.base),
                )
                .await?;
            if settled == page {
                return Ok(raw);
            }
            page = settled;
        }
    }

    async fn query_engine(
        self: &Rc<Self>,
        at: WebAt<'_>,
        engine: &SearchEngineSpec,
        ask: SearchAsk<'_>,
    ) -> Result<Vec<SearchResult>, RequestFailure> {
        let url = search_url_with(&engine.url_template, ask.query);
        self.ensure_site_open(&url)?;
        let kind = if ask.private {
            TabKind::Private
        } else {
            TabKind::SignedIn
        };
        let shown = self
            .open_temporary_tab(at.session, kind, at.link, at.deadline)
            .await?;
        let tab_id = shown.id;
        let temp = TemporaryTab::new(Rc::clone(self), at.link.clone(), shown);
        let outcome = async {
            let turn = self.pace_url(&url, at.deadline).await?;
            let page = self.load_temporary(at, tab_id, &url, turn).await?;
            self.extract_search_results(at, tab_id, page, engine).await
        }
        .await;
        self.record_page_loads(at.session, at.base, at.link, at.deadline)
            .await;
        temp.close().await;
        let raw = outcome?;
        let sites = SearchSites::of_query(ask.query);
        parse_results_with(&engine.host, engine.wrappers, &raw, &sites, ask.limit)
            .map_err(|_| RequestFailure::Engine(EngineFailure::Unexpected))
    }

    async fn query_within_budget(
        self: &Rc<Self>,
        at: WebAt<'_>,
        engine: &SearchEngineSpec,
        ask: SearchAsk<'_>,
    ) -> Result<Vec<SearchResult>, RequestFailure> {
        let budget = self.sub_deadline(at.deadline, SEARCH_ENGINE_TIMEOUT_MS);
        let scoped = WebAt {
            deadline: Some(&budget),
            ..at
        };
        let outcome = self
            .within(Some(&budget), self.query_engine(scoped, engine, ask))
            .await;
        if at
            .deadline
            .is_some_and(|outer| self.deadline_reached(outer))
        {
            return Err(RequestFailure::Deadline);
        }
        self.close_abandoned_temporary_tabs().await;
        match outcome {
            None
            | Some(Err(
                RequestFailure::Deadline | RequestFailure::Engine(EngineFailure::DeadlineExpired),
            )) => Err(RequestFailure::SearchEngineTimedOut(engine.name)),
            Some(result) => result,
        }
    }

    pub async fn web_search(
        self: &Rc<Self>,
        session: SessionId,
        ask: SearchAsk<'_>,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: &Context,
    ) -> Result<Object, RequestFailure> {
        let at = WebAt {
            session,
            link,
            deadline,
            base,
        };
        let engines = self.web_reader.borrow().engines.clone();
        let mut skipped: Vec<SkippedEngine> = Vec::new();
        let mut rendered_empty: Option<&'static str> = None;
        for engine in &engines {
            if deadline.is_some_and(|outer| self.deadline_reached(outer)) {
                return Err(RequestFailure::Deadline);
            }
            let results = match self.query_within_budget(at, engine, ask).await {
                Ok(results) => results,
                Err(failure) => {
                    if matches!(
                        failure,
                        RequestFailure::Deadline
                            | RequestFailure::Engine(EngineFailure::DeadlineExpired)
                    ) || !is_page_failure(failure.code())
                    {
                        return Err(failure);
                    }
                    skipped.push(SkippedEngine {
                        name: engine.name,
                        reason: SkipReason::Failed(failure.code()),
                        detail: failure.to_string(),
                    });
                    continue;
                }
            };
            if !results.is_empty() {
                let mut out = Object::new();
                out.insert("engine", text(engine.name));
                out.insert("skipped", skipped_projection(&skipped, None));
                out.insert(
                    "results",
                    Value::Array(
                        results
                            .into_iter()
                            .map(|item| Value::Object(item.to_object()))
                            .collect(),
                    ),
                );
                return Ok(out);
            }
            rendered_empty = Some(engine.name);
            skipped.push(SkippedEngine {
                name: engine.name,
                reason: SkipReason::NoResults,
                detail: "the engine listed no results".to_owned(),
            });
        }
        let Some(empty_engine) = rendered_empty else {
            let first_code = skipped
                .first()
                .and_then(|entry| match entry.reason {
                    SkipReason::Failed(code) => Some(code),
                    SkipReason::NoResults => None,
                })
                .unwrap_or(ErrorCode::WaitTimeout);
            let details: Vec<String> = skipped
                .iter()
                .map(|entry| format!("{}: {}", entry.name, entry.detail))
                .collect();
            return Err(RequestFailure::NoSearchEngineAnswered {
                code: first_code,
                detail: details.join("; "),
            });
        };
        let mut out = Object::new();
        out.insert("engine", text(empty_engine));
        out.insert("skipped", skipped_projection(&skipped, Some(empty_engine)));
        out.insert("results", Value::Array(Vec::new()));
        out.insert("next", text(no_results_next(ask.query)));
        Ok(out)
    }

    async fn extract_page(
        &self,
        tab: betake_core::TabId,
        link: &EngineLink,
        deadline: Option<&Deadline>,
    ) -> Result<LoadedPage, RequestFailure> {
        let extracted = match call(
            link,
            ops::RunPageScript {
                tab_id: engine_tab(tab),
                script: article_script().to_owned(),
                argument: Json::Null,
            },
            deadline,
        )
        .await
        {
            Ok(raw) => raw.to_value(),
            Err(EngineFailure::ViewerShown) => Value::Null,
            Err(error) => return Err(error.into()),
        };
        let mut title = call(
            link,
            ops::GetTitle {
                tab_id: engine_tab(tab),
            },
            deadline,
        )
        .await?;
        let final_url = call(
            link,
            ops::GetUrl {
                tab_id: engine_tab(tab),
            },
            deadline,
        )
        .await?;
        let (content, extraction, headings, shown) = match parse_article(&extracted) {
            Some(article)
                if article.text.code_points().count() >= FETCH_MIN_ARTICLE_CHARS
                    && article.coverage >= FETCH_MIN_ARTICLE_COVERAGE =>
            {
                if title.is_empty() {
                    title = article.title.to_string_lossy();
                }
                (article.text, "article", "articleHeadings", None)
            }
            Some(_) | None => {
                let raw = call(
                    link,
                    ops::ReadRenderedText {
                        tab_id: engine_tab(tab),
                        target: None,
                        controls: Vec::new(),
                        media: Vec::new(),
                    },
                    deadline,
                )
                .await?;
                let rendered = rendered(raw).ok_or(EngineFailure::Unexpected)?;
                let normalized =
                    normalize_rendered_text(&render_page_text(&rendered, |_, _, _| None));
                let compacted = compact_text(&PyStr::from(normalized.as_str()));
                let shown = self
                    .shown_page_text(link, tab, &compacted.to_string_lossy(), deadline)
                    .await?;
                (compacted, "page", "pageHeadings", shown)
            }
        };
        let loaded_at = self.clock.monotonic().as_micros() as f64 / 1_000_000.0;
        Ok(LoadedPage {
            final_url,
            title,
            text: content,
            outline: parse_outline(&extracted, headings, FETCH_OUTLINE_BYTES),
            extraction,
            loaded_at,
            page_text: shown,
        })
    }

    async fn load_page(
        self: &Rc<Self>,
        at: WebAt<'_>,
        url: &str,
        private: bool,
        turn: Turn<'_>,
    ) -> Result<(Option<LoadedPage>, Vec<DownloadedFile>), RequestFailure> {
        let kind = if private {
            TabKind::Private
        } else {
            TabKind::SignedIn
        };
        let shown = self
            .open_temporary_tab(at.session, kind, at.link, at.deadline)
            .await?;
        let tab_id = shown.id;
        let temp = TemporaryTab::new(Rc::clone(self), at.link.clone(), shown);
        let outcome = {
            let _collecting = self.collect_tab_downloads(tab_id);
            async {
                let _ = self.load_temporary(at, tab_id, url, turn).await?;
                let downloads = self
                    .take_tab_downloads(tab_id, at.link, at.deadline)
                    .await?;
                if !downloads.is_empty() {
                    return Ok((None, downloads));
                }
                self.settle_fetch(tab_id, at.link, at.deadline).await?;
                let mut loaded = self.extract_page(tab_id, at.link, at.deadline).await?;
                if loaded.page_text.is_some()
                    && self.main_text_arrived(at.link, tab_id, at.deadline).await?
                {
                    self.settle_fetch(tab_id, at.link, at.deadline).await?;
                    loaded = self.extract_page(tab_id, at.link, at.deadline).await?;
                }
                self.check_readable(tab_id, at.link, at.deadline).await?;
                let downloads = self
                    .take_tab_downloads(tab_id, at.link, at.deadline)
                    .await?;
                Ok((Some(loaded), downloads))
            }
            .await
        };
        self.record_page_loads(at.session, at.base, at.link, at.deadline)
            .await;
        temp.close().await;
        outcome
    }

    async fn read_fetch_url<'a>(
        self: &Rc<Self>,
        at: WebAt<'_>,
        ask: &'a FetchOne,
        source: PageSource<'_>,
    ) -> Result<PageOutcome<'a>, RequestFailure> {
        let reused = matches!(source, PageSource::Kept(_));
        let (loaded, downloads) = match source {
            PageSource::Kept(page) => (page, Vec::new()),
            PageSource::Load(turn) => {
                let (loaded, downloads) = self.load_page(at, &ask.url, ask.private, turn).await?;
                let Some(loaded) = loaded else {
                    let mut out = Object::new();
                    out.insert("url", text(ask.url.as_str()));
                    out.insert(
                        "downloads",
                        Value::Array(self.store_downloads(at.session, downloads)),
                    );
                    return Ok(PageOutcome::Unread(out));
                };
                let loaded = Rc::new(loaded);
                self.web_reader
                    .borrow_mut()
                    .put(at.session, &ask.url, &loaded, ask.private);
                self.turn_released().notify_waiters();
                (loaded, downloads)
            }
        };
        let reading = match &ask.find {
            Some(pattern) => {
                let search_body = loaded.text.clone();
                let search_pattern = pattern.clone();
                let passages = self
                    .clock
                    .off_reactor(move || {
                        find_passages(&search_body, &search_pattern, FETCH_FIND_CONTEXT_LINES)
                    })
                    .await
                    .ok_or(RequestFailure::Engine(EngineFailure::Unexpected))?
                    .map_err(|error| RequestFailure::NotFound(error.to_string()))?;
                if passages.matches > 0 {
                    Reading::Text {
                        body: passages.text.to_string_lossy(),
                        matches: Some(passages.matches),
                    }
                } else {
                    Reading::Missed
                }
            }
            None => Reading::Text {
                body: loaded.text.to_string_lossy(),
                matches: None,
            },
        };
        let loaded_seconds_ago = reused.then(|| {
            let now = self.clock.monotonic().as_micros() as f64 / 1_000_000.0;
            (now - loaded.loaded_at).round_ties_even() as i64
        });
        Ok(PageOutcome::Read(ReadPage {
            ask,
            loaded,
            reading,
            loaded_seconds_ago,
            downloads: self.store_downloads(at.session, downloads),
        }))
    }

    fn store_downloads(&self, session: SessionId, downloads: Vec<DownloadedFile>) -> Vec<Value> {
        downloads
            .into_iter()
            .map(|file| Value::Object(self.store_download(session, file)))
            .collect()
    }

    fn kept_page(&self, session: SessionId, url: &str, private: bool) -> Option<Rc<LoadedPage>> {
        let now = self.clock.monotonic().as_micros() as f64 / 1_000_000.0;
        self.web_reader.borrow_mut().get(session, url, private, now)
    }

    async fn acquire_load_and_turn<'a>(
        self: &'a Rc<Self>,
        batch: WebAt<'_>,
        ask: &FetchOne,
        load_slots: &'a tokio::sync::Semaphore,
    ) -> Result<(PageSource<'a>, Option<tokio::sync::SemaphorePermit<'a>>), RequestFailure> {
        if let Some(page) = self.kept_page(batch.session, &ask.url, ask.private) {
            ask.stage.set(FetchStage::Loading);
            return Ok((PageSource::Kept(page), None));
        }
        let Some(site) = ask.site.as_deref() else {
            ask.stage.set(FetchStage::WaitingSlot);
            let permit = load_slots
                .acquire()
                .await
                .map_err(|_| RequestFailure::Deadline)?;
            if let Some(page) = self.kept_page(batch.session, &ask.url, ask.private) {
                ask.stage.set(FetchStage::Loading);
                return Ok((PageSource::Kept(page), None));
            }
            let turn = self.pace_url(&ask.url, batch.deadline).await?;
            ask.stage.set(FetchStage::Loading);
            return Ok((PageSource::Load(turn), Some(permit)));
        };
        let timeout_ms = batch
            .deadline
            .map_or(UNBOUND_ENGINE_TIMEOUT_MS, |deadline| {
                deadline.remaining_ms(self.clock.monotonic())
            });
        let budget_ms = timeout_ms.saturating_sub(PACING_GRACE_MS).max(1);
        let give_up_at = self
            .clock
            .monotonic()
            .saturating_add(Span::from_millis(budget_ms));
        loop {
            let turn_released = self.turn_released();
            let mut waited = pin!(turn_released.notified());
            waited.as_mut().enable();
            if let Some(page) = self.kept_page(batch.session, &ask.url, ask.private) {
                ask.stage.set(FetchStage::Loading);
                return Ok((PageSource::Kept(page), None));
            }
            match self.site_availability(site)? {
                SiteAvailability::Ready => {
                    ask.stage.set(FetchStage::WaitingSlot);
                    let permit = match load_slots.try_acquire() {
                        Ok(permit) => permit,
                        Err(_) => load_slots
                            .acquire()
                            .await
                            .map_err(|_| RequestFailure::Deadline)?,
                    };
                    if let Some(page) = self.kept_page(batch.session, &ask.url, ask.private) {
                        ask.stage.set(FetchStage::Loading);
                        return Ok((PageSource::Kept(page), None));
                    }
                    if self.site_availability(site)? == SiteAvailability::Ready {
                        let turn = self.pace_url(&ask.url, batch.deadline).await?;
                        ask.stage.set(FetchStage::Loading);
                        return Ok((PageSource::Load(turn), Some(permit)));
                    }
                    drop(permit);
                }
                SiteAvailability::WaitUntil(start_at) => {
                    ask.stage.set(FetchStage::WaitingPacing);
                    let wake = Monotonic::from_micros(start_at.as_micros());
                    if wake > give_up_at || self.clock.monotonic() >= give_up_at {
                        return Err(RequestFailure::Site(SiteRefusal::PacingTimeout {
                            site: site.to_owned(),
                        }));
                    }
                    let _ = first(self.clock.sleep_until(wake), waited).await;
                }
                SiteAvailability::Busy => {
                    ask.stage.set(FetchStage::WaitingPacing);
                    if self.clock.monotonic() >= give_up_at {
                        return Err(RequestFailure::Site(SiteRefusal::PacingTimeout {
                            site: site.to_owned(),
                        }));
                    }
                    if matches!(
                        first(waited, self.clock.sleep_until(give_up_at)).await,
                        First::Right(())
                    ) {
                        if let Some(page) = self.kept_page(batch.session, &ask.url, ask.private) {
                            ask.stage.set(FetchStage::Loading);
                            return Ok((PageSource::Kept(page), None));
                        }
                        return Err(RequestFailure::Site(SiteRefusal::PacingTimeout {
                            site: site.to_owned(),
                        }));
                    }
                }
            }
        }
    }

    async fn fetch_one<'a>(
        self: &Rc<Self>,
        batch: WebAt<'_>,
        ask: &'a FetchOne,
        is_batch: bool,
        load_slots: &tokio::sync::Semaphore,
    ) -> Result<Fetched<'a>, RequestFailure> {
        let project_failure = |failure: RequestFailure| {
            if !is_batch
                && matches!(
                    failure.code(),
                    ErrorCode::ChallengeNeedsHuman | ErrorCode::SiteBlocked
                )
            {
                return Err(failure);
            }
            PageFailure::of(failure).map(Fetched::Failed)
        };
        let (source, _load_slot) = match self.acquire_load_and_turn(batch, ask, load_slots).await {
            Ok(acquired) => acquired,
            Err(RequestFailure::Deadline) => {
                return Ok(Fetched::Failed(PageFailure::unfinished()));
            }
            Err(failure) => return project_failure(failure),
        };
        let budget = self.sub_deadline(batch.deadline, FETCH_URL_TIMEOUT_MS);
        let at = WebAt {
            deadline: Some(&budget),
            ..batch
        };
        let Some(outcome) = self
            .within(Some(&budget), self.read_fetch_url(at, ask, source))
            .await
        else {
            self.close_abandoned_temporary_tabs().await;
            return Ok(Fetched::Failed(PageFailure::unfinished()));
        };
        match outcome {
            Ok(page) => Ok(Fetched::Page(page)),
            Err(failure) => project_failure(failure),
        }
    }

    pub async fn web_fetch(
        self: &Rc<Self>,
        session: SessionId,
        ask: &FetchAsk,
        link: &EngineLink,
        deadline: Option<&Deadline>,
        base: &Context,
    ) -> Result<Object, RequestFailure> {
        let answer_by = deadline.map(|outer| {
            let now = self.clock.monotonic();
            let left_ms = outer
                .remaining_ms(now)
                .saturating_sub(FETCH_ANSWER_RESERVE_MS);
            Deadline::new(now, left_ms.max(1))
        });
        let batch = WebAt {
            session,
            link,
            deadline: answer_by.as_ref(),
            base,
        };
        let asked: Vec<FetchOne> = ask
            .urls
            .iter()
            .enumerate()
            .map(|(index, url)| {
                let site = self.paced_site(url.as_str());
                FetchOne {
                    index,
                    url: url.as_str().to_owned(),
                    from_byte: ask.from_byte,
                    full: ask.full,
                    find: ask.find.clone().filter(|find| !find.is_empty()),
                    private: ask.private,
                    stage: Cell::new(FetchStage::WaitingSlot),
                    site,
                }
            })
            .collect();
        let is_batch = asked.len() > 1;
        let is_cached = |one: &FetchOne| self.kept_page(session, &one.url, one.private).is_some();
        let load_slots = tokio::sync::Semaphore::new(FETCH_CONCURRENCY);
        let mut waiting: VecDeque<&FetchOne> = asked.iter().collect();
        let mut in_flight: Vec<(&FetchOne, FetchFuture<'_>)> = Vec::with_capacity(asked.len());
        let mut pages: BTreeMap<usize, PageOutcome<'_>> = BTreeMap::new();
        let mut out_of_time = pin!(async {
            match batch.deadline.and_then(Deadline::wake_at) {
                Some(at) => self.clock.sleep_until(at).await,
                None => pending().await,
            }
        });
        loop {
            if let Some(next) = next_to_start(&waiting, &in_flight, is_cached)
                && let Some(one) = waiting.remove(next)
            {
                in_flight.push((
                    one,
                    Box::pin(self.fetch_one(batch, one, is_batch, &load_slots)),
                ));
            }
            if in_flight.is_empty() {
                break;
            }
            let event = poll_fn(|cx| {
                for slot in 0..in_flight.len() {
                    let (one, work) = &mut in_flight[slot];
                    let one = *one;
                    if let Poll::Ready(done) = work.as_mut().poll(cx) {
                        drop(in_flight.swap_remove(slot));
                        return Poll::Ready(FetchEvent::Finished(one, done));
                    }
                }
                if next_to_start(&waiting, &in_flight, is_cached).is_some() {
                    return Poll::Ready(FetchEvent::TurnTaken);
                }
                if out_of_time.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(FetchEvent::OutOfTime);
                }
                Poll::Pending
            })
            .await;
            match event {
                FetchEvent::Finished(one, done) => match done? {
                    Fetched::Page(page) => {
                        pages.insert(one.index, page);
                    }
                    Fetched::Failed(failure) => {
                        pages.insert(one.index, PageOutcome::Unread(failure.page(&one.url)));
                        if failure.code == ErrorCode::PacingTimeout {
                            waiting.retain(|later| {
                                let refused = later.queues_behind(one, is_cached(later));
                                if refused {
                                    pages.insert(
                                        later.index,
                                        PageOutcome::Unread(failure.page(&later.url)),
                                    );
                                }
                                !refused
                            });
                        }
                    }
                },
                FetchEvent::TurnTaken => {}
                FetchEvent::OutOfTime => {
                    let mut still_loading = Vec::new();
                    for (one, work) in in_flight.drain(..) {
                        drop(work);
                        if one.stage.get() == FetchStage::WaitingPacing
                            && let Some(site) = one.site.clone()
                        {
                            let failure = PageFailure::of(RequestFailure::Site(
                                SiteRefusal::PacingTimeout { site },
                            ))?;
                            pages.insert(one.index, PageOutcome::Unread(failure.page(&one.url)));
                            waiting.retain(|later| {
                                let refused = later.queues_behind(one, is_cached(later));
                                if refused {
                                    pages.insert(
                                        later.index,
                                        PageOutcome::Unread(failure.page(&later.url)),
                                    );
                                }
                                !refused
                            });
                        } else {
                            still_loading.push(one);
                        }
                    }
                    if pages.is_empty() {
                        self.close_abandoned_temporary_tabs().await;
                        return Err(RequestFailure::Deadline);
                    }
                    for one in still_loading.into_iter().chain(waiting) {
                        pages.insert(
                            one.index,
                            PageOutcome::Unread(PageFailure::unfinished().page(&one.url)),
                        );
                    }
                    break;
                }
            }
        }
        self.close_abandoned_temporary_tabs().await;
        let fetched: Vec<PageOutcome<'_>> = pages.into_values().collect();
        let limit = if ask.full {
            FETCH_FULL_CONTENT_BYTES
        } else {
            batch_limit(&fetched)
        };
        let mut out = Object::new();
        out.insert(
            "pages",
            Value::Array(
                fetched
                    .into_iter()
                    .map(|page| {
                        Value::Object(match page {
                            PageOutcome::Unread(page) => page,
                            PageOutcome::Read(page) => page.into_object(limit),
                        })
                    })
                    .collect(),
            ),
        );
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use betake_core::Command;
    use betake_protocol::Value as Wire;
    use betake_values::CanonicalUrl;
    use serde_json::{Value, json};

    use super::{FetchOne, FetchStage, no_results_next, shlex_quote};
    use crate::requests::Recorded;
    use crate::workspace::tests::{
        Scripted, advance, ask, ask_within, created, failed, scenario_with_stores, session, settle,
        succeeded, text,
    };

    fn web_script(name: &str, replies: Vec<Value>) -> Scripted {
        let mut all = vec![json!({"operation": "start", "result": null})];
        all.extend(replies);
        all.push(json!({"operation": "stop", "result": null}));
        Scripted::able(
            name,
            &[
                "core",
                "observe",
                "page_script",
                "page_signals",
                "downloads",
            ],
            &Value::Array(all),
        )
    }

    fn ok_signals(url: &str, title: &str) -> Value {
        json!({
            "operation": "read_current_page_signals",
            "result": {
                "url": url,
                "title": title,
                "status": 200,
                "frame_urls": [],
                "shown_frame_urls": [],
                "cookie_names": [],
                "abck_state": "absent",
                "body_prefix": "hello",
                "body_length": 200,
                "link_count": 3,
                "control_count": 1,
                "content_type": "text/html"
            },
            "repeat": true
        })
    }

    #[test]
    fn continuation_quotes_shell_special_characters() {
        assert_eq!(
            "https://example.com/a",
            shlex_quote("https://example.com/a")
        );
        let ask = FetchOne {
            index: 0,
            url: "https://example.com/a?x=1&y=2".to_owned(),
            from_byte: 0,
            full: true,
            find: Some("price|cost".to_owned()),
            private: false,
            site: None,
            stage: Cell::new(FetchStage::Loading),
        };
        assert_eq!(
            "betake fetch 'https://example.com/a?x=1&y=2' --from 12000 --full --find 'price|cost'",
            ask.continuation(12_000)
        );
    }

    #[test]
    fn next_commands_keep_a_private_fetch_private() {
        let mut ask = FetchOne {
            index: 0,
            url: "https://example.com/a".to_owned(),
            from_byte: 0,
            full: false,
            find: Some("price".to_owned()),
            private: true,
            site: None,
            stage: Cell::new(FetchStage::Loading),
        };

        assert_eq!(
            "betake fetch https://example.com/a --from 9 --private --find price",
            ask.continuation(9)
        );
        assert_eq!(
            "betake fetch https://example.com/a --private",
            ask.whole_page()
        );

        ask.find = Some("--".to_owned());
        assert_eq!(
            "betake fetch https://example.com/a --from 8000 --private --find -- --",
            ask.continuation(8_000)
        );

        ask.find = Some("--verbose".to_owned());
        assert_eq!(
            "betake fetch https://example.com/a --from 8000 --private --find -- --verbose",
            ask.continuation(8_000)
        );

        ask.find = Some("-".to_owned());
        assert_eq!(
            "betake fetch https://example.com/a --from 8000 --private --find -",
            ask.continuation(8_000)
        );
    }

    fn article(tab: &str, url: &str, extracted: Value) -> Vec<Value> {
        let on_tab = json!({"tab_id": tab});
        let mut signals = ok_signals(url, "Article");
        signals["arguments"] = on_tab.clone();
        vec![
            created(tab),
            json!({"operation": "navigate", "arguments": on_tab, "result": {"tab_id": tab, "url": url, "title": "Article"}}),
            signals,
            json!({"operation": "take_downloads", "arguments": on_tab, "result": [], "repeat": true}),
            json!({"operation": "settle", "arguments": on_tab, "result": null, "repeat": true}),
            json!({"operation": "run_page_script", "arguments": on_tab, "result": extracted}),
            json!({"operation": "get_title", "arguments": on_tab, "result": "Article"}),
            json!({"operation": "get_url", "arguments": on_tab, "result": url}),
            json!({"operation": "close_tab", "arguments": on_tab, "result": null}),
        ]
    }

    fn lines(count: usize) -> String {
        format!("{}\n", "x".repeat(99)).repeat(count)
    }

    fn fetching_with(urls: &[String], full: bool, find: Option<&str>) -> Command {
        Command::WebFetch {
            urls: urls
                .iter()
                .map(|url| CanonicalUrl::parse(url).expect("url"))
                .collect(),
            from_byte: 0,
            full,
            find: find.map(str::to_owned),
            private: false,
        }
    }

    fn pages(result: &betake_protocol::Object) -> Vec<&betake_protocol::Object> {
        let Some(Wire::Array(pages)) = result.get("pages") else {
            panic!("pages in {result:?}");
        };
        pages
            .iter()
            .map(|page| {
                let Wire::Object(page) = page else {
                    panic!("a page, not {page:?}");
                };
                page
            })
            .collect()
    }

    #[test]
    fn a_miss_returns_the_articles_headings_and_the_command_that_reads_it() {
        let url = "https://example.org/post".to_owned();
        let script = web_script(
            "web-fetch-miss",
            article(
                "tab-1",
                &url,
                json!({
                    "title": "Article",
                    "text": lines(150),
                    "coverage": 0.8,
                    "articleHeadings": ["## Install", "### Linux"],
                    "pageHeadings": ["# Article", "## Install", "### Linux", "## Newsletter"]
                }),
            ),
        );
        scenario_with_stores(&script, |broker| async move {
            let command = fetching_with(std::slice::from_ref(&url), false, Some("zebra"));
            let reply = ask(&broker, session("miss"), "m1", command).await;
            let result = succeeded(&reply);
            let [page] = pages(result)[..] else {
                panic!("one page");
            };

            assert_eq!(None, page.get("content"));
            assert_eq!(Some(&Wire::Integer(0_i64.into())), page.get("matches"));
            assert_eq!(
                Some(&Wire::Integer(15_000_i64.into())),
                page.get("total_bytes")
            );
            assert_eq!(
                Some(&Wire::Array(vec![
                    Wire::String("## Install".into()),
                    Wire::String("### Linux".into()),
                ])),
                page.get("headings")
            );
            assert_eq!(
                "betake fetch https://example.org/post",
                text(page, "continue")
            );
        });
    }

    #[test]
    fn a_batch_shares_one_content_budget_and_continues_each_page() {
        let urls: Vec<String> = (1..=8)
            .map(|index| format!("https://site{index}.example/"))
            .collect();
        let replies = urls
            .iter()
            .enumerate()
            .flat_map(|(index, url)| {
                let count = if index == 0 { 10 } else { 200 };
                article(
                    &format!("tab-{}", index + 1),
                    url,
                    json!({"title": "Article", "text": lines(count), "coverage": 0.8}),
                )
            })
            .collect();
        let script = web_script("web-fetch-batch", replies);
        scenario_with_stores(&script, |broker| async move {
            let s = session("batch");
            let sizes = |result: &betake_protocol::Object| -> Vec<usize> {
                pages(result)
                    .iter()
                    .map(|page| text(page, "content").len())
                    .collect()
            };

            let eight = ask(&broker, s, "b1", fetching_with(&urls, false, None)).await;
            let eight = succeeded(&eight);
            assert_eq!(
                vec![1_000, 3_200, 3_200, 3_200, 3_200, 3_200, 3_200, 3_200],
                sizes(eight)
            );
            let fetched = pages(eight);
            assert_eq!(None, fetched[0].get("continue"));
            for (page, url) in fetched.iter().zip(&urls).skip(1) {
                assert_eq!(Some(&Wire::Bool(true)), page.get("truncated"));
                assert_eq!(
                    format!("betake fetch {url} --from 3200"),
                    text(page, "continue")
                );
            }

            let two = ask(&broker, s, "b2", fetching_with(&urls[1..3], false, None)).await;
            assert_eq!(vec![12_000, 12_000], sizes(succeeded(&two)));

            let full = ask(&broker, s, "b3", fetching_with(&urls[1..4], true, None)).await;
            assert_eq!(vec![20_000, 20_000, 20_000], sizes(succeeded(&full)));
        });
    }

    #[test]
    fn web_search_falls_back_to_second_engine_and_closes_temporary_tabs() {
        let ddg_empty = json!({"operation": "run_page_script", "result": []});
        let bing_items = json!({
            "operation": "run_page_script",
            "result": [
                {"href": "https://example.org/guide", "title": "Rust Guide", "snippet": "A helpful guide."}
            ]
        });
        let script = web_script(
            "web-search-fallback",
            vec![
                created("tab-1"),
                json!({"operation": "navigate", "result": {"tab_id": "tab-1", "url": "https://duckduckgo.com/?q=rust", "title": "DDG"}}),
                ok_signals("https://duckduckgo.com/?q=rust", "DDG"),
                ddg_empty,
                json!({"operation": "close_tab", "result": null}),
                created("tab-2"),
                json!({"operation": "navigate", "result": {"tab_id": "tab-2", "url": "https://www.bing.com/search?q=rust", "title": "Bing"}}),
                bing_items,
                json!({"operation": "close_tab", "result": null}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("search");
            let reply = ask(
                &broker,
                s,
                "s1",
                Command::WebSearch {
                    query: "rust".to_owned(),
                    limit: 8,
                    private: false,
                },
            )
            .await;
            let result = succeeded(&reply);
            assert_eq!("bing", text(result, "engine"));
            let Some(Wire::Array(results)) = result.get("results") else {
                panic!("results");
            };
            assert_eq!(1, results.len());
            let Some(Wire::Array(skipped)) = result.get("skipped") else {
                panic!("skipped");
            };
            assert_eq!(1, skipped.len());
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    const BING_LOCALE: &str = "&mkt=en-US&setlang=en-US";

    fn engine_page(tab: &str, url: &str, rows: &Value) -> Vec<Value> {
        let mut signals = ok_signals(url, "Results");
        signals["arguments"] = json!({"tab_id": tab});
        vec![
            created(tab),
            json!({
                "operation": "navigate",
                "arguments": {"tab_id": tab},
                "result": {"tab_id": tab, "url": url, "title": "Results"}
            }),
            signals,
            json!({"operation": "run_page_script", "arguments": {"tab_id": tab}, "result": rows}),
            json!({"operation": "close_tab", "arguments": {"tab_id": tab}, "result": null}),
        ]
    }

    fn row(url: &str) -> Value {
        json!({"href": url, "title": "Title", "snippet": "Snippet"})
    }

    fn result_urls(result: &betake_protocol::Object) -> Vec<String> {
        let Some(Wire::Array(results)) = result.get("results") else {
            panic!("results");
        };
        results
            .iter()
            .map(|item| {
                let Wire::Object(item) = item else {
                    panic!("result");
                };
                text(item, "url")
            })
            .collect()
    }

    fn search(query: &str, limit: i64) -> Command {
        Command::WebSearch {
            query: query.to_owned(),
            limit,
            private: false,
        }
    }

    #[test]
    fn web_search_drops_fallback_results_off_the_site_the_query_names() {
        let mut replies = engine_page("tab-1", "https://duckduckgo.com/?q=x", &json!([]));
        replies.extend(engine_page(
            "tab-2",
            "https://www.bing.com/search?q=x",
            &json!([row("https://news.example/a"), row("https://notx.com/b")]),
        ));
        let script = web_script("web-search-off-site", replies);
        scenario_with_stores(&script, |broker| async move {
            let query = "site:x.com \"open source\" \"paper.design\"";
            let reply = ask(&broker, session("search"), "s1", search(query, 8)).await;
            let result = succeeded(&reply);
            assert_eq!("bing", text(result, "engine"));
            assert_eq!(Vec::<String>::new(), result_urls(result));
            assert_eq!(
                "nothing found on x.com; drop the quotes, use broader words, or leave out site: to search every site",
                text(result, "next")
            );
        });
        let bing = script
            .asked()
            .into_iter()
            .filter(|asked| asked[0] == "navigate")
            .filter_map(|asked| asked[1]["url"].as_str().map(str::to_owned))
            .find(|url| url.contains("bing.com"))
            .expect("bing was asked");
        assert!(bing.ends_with(BING_LOCALE), "{bing}");
    }

    #[test]
    fn web_search_counts_only_results_on_the_site_toward_the_limit() {
        let mut replies = engine_page(
            "tab-1",
            "https://duckduckgo.com/?q=x",
            &json!([row("https://news.example/a")]),
        );
        replies.extend(engine_page(
            "tab-2",
            "https://www.bing.com/search?q=x",
            &json!([
                row("https://news.example/a"),
                row("https://a.example/1"),
                row("https://docs.b.example/2"),
                row("https://a.example/3"),
            ]),
        ));
        let script = web_script("web-search-site-limit", replies);
        scenario_with_stores(&script, |broker| async move {
            let query = "SITE:a.example/docs OR site:b.example rust";
            let reply = ask(&broker, session("search"), "s1", search(query, 2)).await;
            let result = succeeded(&reply);
            assert_eq!("bing", text(result, "engine"));
            assert_eq!(
                vec!["https://a.example/1", "https://docs.b.example/2"],
                result_urls(result)
            );
            assert_eq!(None, result.get("next"));
        });
    }

    #[test]
    fn web_search_says_what_to_do_next_when_the_fallback_does_not_answer() {
        let mut replies = engine_page("tab-1", "https://duckduckgo.com/?q=x", &json!([]));
        replies.extend([
            created("tab-2"),
            json!({
                "operation": "navigate",
                "arguments": {"tab_id": "tab-2"},
                "error": {"kind": "navigation_failed", "reason": "name_not_resolved"}
            }),
            json!({"operation": "close_tab", "arguments": {"tab_id": "tab-2"}, "result": null}),
        ]);
        let script = web_script("web-search-fallback-down", replies);
        scenario_with_stores(&script, |broker| async move {
            let reply = ask(&broker, session("search"), "s1", search("rust \"a b\"", 8)).await;
            let result = succeeded(&reply);
            assert_eq!("duckduckgo", text(result, "engine"));
            assert_eq!(Vec::<String>::new(), result_urls(result));
            assert_eq!("drop the quotes or use broader words", text(result, "next"));
        });
    }

    #[test]
    fn the_next_step_names_only_what_the_query_has_to_give_up() {
        assert_eq!("use broader words", no_results_next("rust"));
        assert_eq!("use broader words", no_results_next("rust -site:a.example"));
        assert_eq!(
            "nothing found on a.example or b.example; use broader words, or leave out site: to search every site",
            no_results_next("site:a.example OR site:b.example rust")
        );
    }

    #[test]
    fn web_fetch_reads_article_reuses_cache_and_invalidates_on_action() {
        let long_text = "Rust systems programming paragraph. ".repeat(20);
        let article = json!({
            "operation": "run_page_script",
            "result": {
                "title": "Article Title",
                "text": long_text,
                "coverage": 0.8
            }
        });
        let script = web_script(
            "web-fetch-cache",
            vec![
                created("tab-1"),
                json!({"operation": "navigate", "result": {"tab_id": "tab-1", "url": "https://example.org/post", "title": "Article Title"}}),
                ok_signals("https://example.org/post", "Article Title"),
                json!({"operation": "take_downloads", "result": [], "repeat": true}),
                json!({"operation": "settle", "result": null, "repeat": true}),
                article,
                json!({"operation": "get_title", "result": "Article Title"}),
                json!({"operation": "get_url", "result": "https://example.org/post"}),
                json!({"operation": "close_tab", "result": null}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch");
            let url = CanonicalUrl::parse("https://example.org/post").expect("url");
            let first = ask(
                &broker,
                s,
                "f1",
                Command::WebFetch {
                    urls: vec![url.clone()],
                    from_byte: 0,
                    full: false,
                    find: None,
                    private: false,
                },
            )
            .await;
            let Some(Wire::Array(pages)) = succeeded(&first).get("pages") else {
                panic!("pages");
            };
            let Wire::Object(page) = &pages[0] else {
                panic!("page");
            };
            assert_eq!("article", text(page, "extraction"));
            assert_eq!("Article Title", text(page, "title"));
            assert_eq!(None, page.get("loaded_seconds_ago"));

            advance(&broker, 5_000_000).await;
            let second = ask(
                &broker,
                s,
                "f2",
                Command::WebFetch {
                    urls: vec![url],
                    from_byte: 0,
                    full: false,
                    find: Some("programming".to_owned()),
                    private: false,
                },
            )
            .await;
            let Some(Wire::Array(pages)) = succeeded(&second).get("pages") else {
                panic!("pages");
            };
            let Wire::Object(page) = &pages[0] else {
                panic!("page");
            };
            assert_eq!(
                Some(&Wire::Integer(5_i64.into())),
                page.get("loaded_seconds_ago")
            );
            assert_eq!(Some(&Wire::Integer(1_i64.into())), page.get("matches"));
        });
    }

    #[test]
    fn web_search_exceeding_request_deadline_closes_its_temporary_tab() {
        let script = web_script(
            "web-search-timeout",
            vec![
                created("tab-1"),
                json!({"operation": "navigate", "await_cancel": true}),
                json!({"operation": "close_tab", "result": null}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("timeout");
            let searching = ask_within(
                &broker,
                s,
                "t1",
                Command::WebSearch {
                    query: "slow".to_owned(),
                    limit: 8,
                    private: false,
                },
                Some(1_000),
            );
            let alongside = async {
                settle(&broker).await;
                advance(&broker, 1_000_000).await;
                settle(&broker).await;
            };
            let (reply, ()) = tokio::join!(searching, alongside);
            assert_eq!("wait_timeout", failed(&reply).0);
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    #[test]
    fn web_fetch_falls_back_to_page_text_on_viewer_shown_and_projects_page_errors() {
        let script = web_script(
            "web-fetch-mixed",
            vec![
                created("tab-1"),
                created("tab-2"),
                json!({
                    "operation": "navigate",
                    "match": {"url": "https://example.org/doc.pdf"},
                    "result": {"tab_id": "tab-1", "url": "https://example.org/doc.pdf", "title": "Doc"}
                }),
                json!({
                    "operation": "navigate",
                    "match": {"url": "https://missing.example/"},
                    "error": {"kind": "navigation_failed", "reason": "name_not_resolved"}
                }),
                ok_signals("https://example.org/doc.pdf", "Doc"),
                json!({"operation": "take_downloads", "result": [], "repeat": true}),
                json!({"operation": "settle", "result": null, "repeat": true}),
                json!({"operation": "run_page_script", "error": {"kind": "viewer_shown"}}),
                json!({"operation": "get_title", "result": "Doc"}),
                json!({"operation": "get_url", "result": "https://example.org/doc.pdf"}),
                json!({"operation": "read_rendered_text", "result": {"parts": [{"kind": "text", "text": "PDF body line"}]}}),
                json!({"operation": "run_page_script", "result": {"text": 13, "main": 13, "complete": true, "changed": false, "loading": false, "loadedMs": 100}}),
                json!({"operation": "close_tab", "result": null, "repeat": true}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("mixed");
            let reply = ask(
                &broker,
                s,
                "m1",
                Command::WebFetch {
                    urls: vec![
                        CanonicalUrl::parse("https://example.org/doc.pdf").expect("url"),
                        CanonicalUrl::parse("https://missing.example/").expect("url"),
                    ],
                    from_byte: 0,
                    full: false,
                    find: None,
                    private: false,
                },
            )
            .await;
            let Some(Wire::Array(pages)) = succeeded(&reply).get("pages") else {
                panic!("pages");
            };
            assert_eq!(2, pages.len());
            let Wire::Object(first) = &pages[0] else {
                panic!("first");
            };
            assert_eq!("page", text(first, "extraction"));
            assert_eq!("PDF body line", text(first, "content"));
            let Wire::Object(second) = &pages[1] else {
                panic!("second");
            };
            let Some(Wire::Object(error)) = second.get("error") else {
                panic!("error object");
            };
            assert_eq!("navigation_failed", text(error, "code"));
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    #[test]
    fn web_fetch_exceeding_request_deadline_closes_its_temporary_tabs() {
        let script = web_script(
            "web-fetch-timeout",
            vec![
                created("tab-1"),
                created("tab-2"),
                json!({"operation": "navigate", "await_cancel": true}),
                json!({"operation": "navigate", "await_cancel": true}),
                json!({"operation": "close_tab", "result": null}),
                json!({"operation": "close_tab", "result": null}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch-timeout");
            let fetching = ask_within(
                &broker,
                s,
                "ft1",
                Command::WebFetch {
                    urls: vec![
                        CanonicalUrl::parse("https://one.example/slow").expect("url"),
                        CanonicalUrl::parse("https://two.example/slow").expect("url"),
                    ],
                    from_byte: 0,
                    full: false,
                    find: None,
                    private: false,
                },
                Some(1_000),
            );
            let alongside = async {
                settle(&broker).await;
                advance(&broker, 1_000_000).await;
                settle(&broker).await;
            };
            let (reply, ()) = tokio::join!(fetching, alongside);
            assert_eq!("wait_timeout", failed(&reply).0);
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    fn fetching(urls: &[&str]) -> Command {
        Command::WebFetch {
            urls: urls
                .iter()
                .map(|url| CanonicalUrl::parse(url).expect("url"))
                .collect(),
            from_byte: 0,
            full: false,
            find: None,
            private: false,
        }
    }

    fn outcomes(recorded: &Recorded) -> Vec<(String, String)> {
        let Some(Wire::Array(pages)) = succeeded(recorded).get("pages") else {
            panic!("pages");
        };
        pages
            .iter()
            .map(|page| {
                let Wire::Object(page) = page else {
                    panic!("page");
                };
                let outcome = match page.get("error") {
                    Some(Wire::Object(error)) => text(error, "code"),
                    _ => text(page, "content"),
                };
                (text(page, "url"), outcome)
            })
            .collect()
    }

    fn reads(url: &str) -> Vec<Value> {
        vec![
            json!({"operation": "navigate", "arguments": {"url": url},
                   "result": {"tab_id": "tab-1", "url": url, "title": "Read"}}),
            ok_signals(url, "Read"),
            json!({"operation": "take_downloads", "result": [], "repeat": true}),
            json!({"operation": "settle", "result": null, "repeat": true}),
            json!({"operation": "run_page_script",
                   "result": {"title": "Read", "text": "word ".repeat(100), "coverage": 0.9},
                   "repeat": true}),
            json!({"operation": "get_title", "result": "Read", "repeat": true}),
            json!({"operation": "get_url", "result": url, "repeat": true}),
            json!({"operation": "close_tab", "result": null, "repeat": true}),
            json!({"operation": "check_health", "result": null, "repeat": true}),
        ]
    }

    fn hangs(url: &str) -> Value {
        json!({"operation": "navigate", "arguments": {"url": url}, "await_cancel": true})
    }

    fn opening(url: &str) -> Command {
        Command::TabNew {
            private: false,
            url: Some(CanonicalUrl::parse(url).expect("url")),
        }
    }

    #[test]
    fn a_site_that_gives_no_turn_in_time_fails_only_its_own_urls() {
        let busy: Vec<String> = (1..=5)
            .map(|page| format!("https://busy.example/{page}"))
            .collect();
        let other = "https://other.example/";
        let holding = "https://busy.example/held";
        let mut replies = vec![created("tab-9"), hangs(holding)];
        replies.extend((1..=6).map(|tab| created(&format!("tab-{tab}"))));
        replies.extend(reads(other));
        let script = web_script("web-fetch-pacing-isolated", replies);
        scenario_with_stores(&script, |broker| async move {
            let mut urls: Vec<&str> = busy.iter().map(String::as_str).collect();
            urls.push(other);
            let holder = ask_within(
                &broker,
                session("holder"),
                "h1",
                opening(holding),
                Some(20_000),
            );
            let fetched = async {
                settle(&broker).await;
                ask_within(
                    &broker,
                    session("fetch"),
                    "f1",
                    fetching(&urls),
                    Some(10_000),
                )
                .await
            };
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 20_000_000).await;
            };
            let (held, reply, ()) = tokio::join!(holder, fetched, clock);
            assert_eq!("unknown_outcome", failed(&held).0);
            let mut expected: Vec<(String, String)> = busy
                .iter()
                .map(|url| (url.clone(), "pacing_timeout".to_owned()))
                .collect();
            expected.push((other.to_owned(), "word ".repeat(100)));
            assert_eq!(expected, outcomes(&reply));
        });
        let navigated: Vec<Value> = script
            .asked()
            .into_iter()
            .filter(|asked| asked[0] == "navigate")
            .map(|asked| asked[1]["url"].clone())
            .collect();
        assert_eq!(vec![json!(holding), json!(other)], navigated);
    }

    #[test]
    fn a_page_still_loading_at_the_request_deadline_does_not_lose_the_finished_ones() {
        let slow = "https://slow.example/";
        let other = "https://other.example/";
        let mut replies = vec![created("tab-1"), created("tab-2"), hangs(slow)];
        replies.extend(reads(other));
        let script = web_script("web-fetch-partial", replies);
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch");
            let fetched = ask_within(&broker, s, "f1", fetching(&[slow, other]), Some(5_000));
            let clock = async {
                settle(&broker).await;
                advance(&broker, 5_000_000).await;
            };
            let (reply, ()) = tokio::join!(fetched, clock);
            assert_eq!(
                vec![
                    (slow.to_owned(), "wait_timeout".to_owned()),
                    (other.to_owned(), "word ".repeat(100)),
                ],
                outcomes(&reply)
            );
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    #[test]
    fn waiting_for_a_turn_does_not_use_up_the_time_a_page_has_to_load() {
        let page = "https://busy.example/page";
        let holding = "https://busy.example/held";
        let mut replies = vec![created("tab-9"), hangs(holding), created("tab-1")];
        replies.extend(reads(page));
        let script = web_script("web-fetch-turn-budget", replies);
        scenario_with_stores(&script, |broker| async move {
            let holder = ask_within(
                &broker,
                session("holder"),
                "h1",
                opening(holding),
                Some(40_000),
            );
            let fetched = async {
                settle(&broker).await;
                ask_within(
                    &broker,
                    session("fetch"),
                    "f1",
                    fetching(&[page]),
                    Some(90_000),
                )
                .await
            };
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 40_000_000).await;
            };
            let (held, reply, ()) = tokio::join!(holder, fetched, clock);
            assert_eq!("unknown_outcome", failed(&held).0);
            assert_eq!(
                vec![(page.to_owned(), "word ".repeat(100))],
                outcomes(&reply)
            );
        });
        let budgets: Vec<Value> = script
            .requests()
            .into_iter()
            .filter(|request| {
                request["operation"] == "navigate" && request["arguments"]["url"] == page
            })
            .map(|request| request["deadline_ms"].clone())
            .collect();
        assert_eq!(vec![json!(30_000)], budgets);
    }

    #[test]
    fn a_fetch_loads_at_most_four_pages_at_once() {
        let urls: Vec<String> = (1..=8)
            .map(|site| format!("https://site{site}.example/"))
            .collect();
        let mut replies: Vec<Value> = (1..=8).map(|tab| created(&format!("tab-{tab}"))).collect();
        replies.extend(urls.iter().map(|url| hangs(url)));
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-four", replies);
        scenario_with_stores(&script, |broker| async move {
            let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
            let fetched = ask_within(
                &broker,
                session("fetch"),
                "f1",
                fetching(&urls),
                Some(20_000),
            );
            let clock = async {
                settle(&broker).await;
                advance(&broker, 20_000_000).await;
            };
            let (reply, ()) = tokio::join!(fetched, clock);
            assert_eq!("wait_timeout", failed(&reply).0);
        });
        let navigated = script
            .asked()
            .into_iter()
            .filter(|asked| asked[0] == "navigate")
            .count();
        assert_eq!(super::FETCH_CONCURRENCY, navigated);
    }

    #[test]
    fn four_held_sites_do_not_starve_a_fifth_ready_site() {
        let held_urls: Vec<String> = (1..=4)
            .map(|site| format!("https://held{site}.example/"))
            .collect();
        let ready = "https://ready.example/";
        let mut replies: Vec<Value> = (1..=5).map(|tab| created(&format!("tab-{tab}"))).collect();
        for url in &held_urls {
            replies.push(hangs(url));
        }
        replies.extend(reads(ready));
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-no-starve", replies);
        scenario_with_stores(&script, |broker| async move {
            let h0 = ask_within(
                &broker,
                session("h0"),
                "h0",
                opening(&held_urls[0]),
                Some(10_000),
            );
            let h1 = ask_within(
                &broker,
                session("h1"),
                "h1",
                opening(&held_urls[1]),
                Some(10_000),
            );
            let h2 = ask_within(
                &broker,
                session("h2"),
                "h2",
                opening(&held_urls[2]),
                Some(10_000),
            );
            let h3 = ask_within(
                &broker,
                session("h3"),
                "h3",
                opening(&held_urls[3]),
                Some(10_000),
            );
            let mut batch_urls: Vec<&str> = held_urls.iter().map(String::as_str).collect();
            batch_urls.push(ready);
            let fetched = async {
                settle(&broker).await;
                ask_within(
                    &broker,
                    session("fetch"),
                    "f1",
                    fetching(&batch_urls),
                    Some(2_000),
                )
                .await
            };
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 10_000_000).await;
            };
            let (_, _, _, _, reply, ()) = tokio::join!(h0, h1, h2, h3, fetched, clock);
            let got = outcomes(&reply);
            assert_eq!(
                got.last().cloned(),
                Some((ready.to_owned(), "word ".repeat(100)))
            );
            for (url, result) in &got[..4] {
                assert_eq!(
                    result, "pacing_timeout",
                    "expected pacing_timeout for {url}, got {result}"
                );
            }
        });
    }

    #[test]
    fn a_single_held_site_reports_pacing_timeout_at_the_request_deadline() {
        let held = "https://held.example/";
        let script = web_script(
            "web-fetch-single-held-pacing-timeout",
            vec![
                created("tab-1"),
                hangs(held),
                json!({"operation": "close_tab", "result": null, "repeat": true}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let holder = ask_within(&broker, session("h0"), "h0", opening(held), Some(10_000));
            let fetched = async {
                settle(&broker).await;
                ask_within(
                    &broker,
                    session("fetch"),
                    "f1",
                    fetching(&[held]),
                    Some(2_000),
                )
                .await
            };
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 10_000_000).await;
            };
            let (_, reply, ()) = tokio::join!(holder, fetched, clock);
            assert_eq!(
                vec![(held.to_owned(), "pacing_timeout".to_owned())],
                outcomes(&reply)
            );
        });
    }

    #[test]
    fn queued_urls_do_not_consume_pacing_before_a_load_slot_is_free() {
        let slow: Vec<String> = (1..=4)
            .map(|site| format!("https://slow{site}.example/"))
            .collect();
        let fast = "https://fast.example/1";
        let mut replies: Vec<Value> = (1..=5).map(|tab| created(&format!("tab-{tab}"))).collect();
        for url in &slow {
            replies.push(hangs(url));
        }
        replies.extend(reads(fast));
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-no-early-pacing", replies);
        scenario_with_stores(&script, |broker| async move {
            let mut urls: Vec<&str> = slow.iter().map(String::as_str).collect();
            urls.push(fast);
            let fetched = ask_within(
                &broker,
                session("fetch"),
                "f1",
                fetching(&urls),
                Some(2_000),
            );
            let check = async {
                settle(&broker).await;
                let immediate = betake_core::Deadline::new(broker.clock.monotonic(), 0);
                let turn = broker.pace_url(fast, Some(&immediate)).await;
                assert!(
                    turn.is_ok(),
                    "fast.example should not have acquired a pacing turn while 4 load slots are occupied"
                );
                drop(turn);
                advance(&broker, 2_000_000).await;
            };
            let (_, ()) = tokio::join!(fetched, check);
        });
    }

    #[test]
    fn an_existing_pacing_waiter_does_not_take_a_turn_while_load_slots_are_full() {
        let a1 = "https://a.example/1";
        let a2 = "https://a.example/2";
        let others = [
            "https://b.example/",
            "https://c.example/",
            "https://d.example/",
        ];
        let mut replies: Vec<Value> = (1..=5).map(|tab| created(&format!("tab-{tab}"))).collect();
        replies.push(json!({
            "operation": "navigate",
            "when": {"url": a1},
            "result": {"tab_id": "tab-1", "url": a1, "title": "A1"}
        }));
        replies.push(ok_signals(a1, "A1"));
        replies.push(json!({
            "operation": "settle",
            "when": {"tab_id": "tab-1"},
            "await_cancel": true
        }));
        for url in others {
            replies.push(hangs(url));
        }
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-existing-waiter-no-early-turn", replies);
        scenario_with_stores(&script, |broker| async move {
            let urls = [a1, a2, others[0], others[1], others[2]];
            let fetched = ask_within(
                &broker,
                session("fetch"),
                "f1",
                fetching(&urls),
                Some(2_000),
            );
            let check = async {
                settle(&broker).await;
                settle(&broker).await;
                let immediate = betake_core::Deadline::new(broker.clock.monotonic(), 0);
                let turn = broker
                    .pace_url("https://a.example/other", Some(&immediate))
                    .await;
                assert!(
                    turn.is_ok(),
                    "a.example turn should stay free while a1 extracts and b/c/d fill all 4 load slots"
                );
                drop(turn);
                advance(&broker, 2_000_000).await;
            };
            let (_, ()) = tokio::join!(fetched, check);
        });
    }

    #[test]
    fn a_cached_page_is_not_dropped_by_a_same_site_pacing_timeout() {
        let a1 = "https://a.example/1";
        let a2 = "https://a.example/2";
        let held = "https://a.example/held";
        let mut replies = vec![created("tab-1")];
        replies.extend(reads(a2));
        replies.push(created("tab-2"));
        replies.push(hangs(held));
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-cached-survives-pacing-timeout", replies);
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch");
            let seeded = ask(&broker, s, "seed", fetching(&[a2])).await;
            assert_eq!(
                vec![(a2.to_owned(), "word ".repeat(100))],
                outcomes(&seeded)
            );

            let holder = ask_within(&broker, session("h0"), "h0", opening(held), Some(10_000));
            let fetched = async {
                settle(&broker).await;
                ask_within(&broker, s, "f1", fetching(&[a1, a2]), Some(2_000)).await
            };
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 10_000_000).await;
            };
            let (_, reply, ()) = tokio::join!(holder, fetched, clock);
            assert_eq!(
                vec![
                    (a1.to_owned(), "pacing_timeout".to_owned()),
                    (a2.to_owned(), "word ".repeat(100)),
                ],
                outcomes(&reply)
            );
        });
    }

    #[test]
    fn a_page_cached_by_an_in_batch_redirect_survives_a_same_site_pacing_timeout() {
        let old = "https://a.example/old";
        let slow = "https://a.example/slow";
        let other = "https://a.example/other";
        let new = "https://a.example/new";
        let mut redirect = reads(new);
        redirect[0] = json!({
            "operation": "navigate",
            "arguments": {"url": old},
            "result": {"tab_id": "tab-1", "url": new, "title": "Read"}
        });
        let mut replies = vec![created("tab-1"), created("tab-2")];
        replies.extend(redirect);
        replies.push(hangs(slow));
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-in-batch-redirect-cache", replies);
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch");
            let fetched = ask_within(
                &broker,
                s,
                "f1",
                fetching(&[old, slow, other, new]),
                Some(2_000),
            );
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 2_000_000).await;
            };
            let (reply, ()) = tokio::join!(fetched, clock);
            assert_eq!(
                vec![
                    (old.to_owned(), "word ".repeat(100)),
                    (slow.to_owned(), "wait_timeout".to_owned()),
                    (other.to_owned(), "pacing_timeout".to_owned()),
                    (new.to_owned(), "word ".repeat(100)),
                ],
                outcomes(&reply)
            );
        });
    }

    #[test]
    fn an_in_flight_pacing_waiter_serves_a_page_cached_by_a_cross_site_redirect() {
        let slow = "https://b.example/slow";
        let old = "https://a.example/old";
        let new = "https://b.example/new";
        let mut redirect = reads(new);
        redirect[0] = json!({
            "operation": "navigate",
            "arguments": {"url": old},
            "result": {"tab_id": "tab-2", "url": new, "title": "Read"}
        });
        let mut replies = vec![created("tab-1"), created("tab-2")];
        replies.push(hangs(slow));
        replies.extend(redirect);
        replies.push(json!({"operation": "close_tab", "result": null, "repeat": true}));
        let script = web_script("web-fetch-in-flight-waiter-redirect-cache", replies);
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch");
            let fetched = ask_within(&broker, s, "f1", fetching(&[slow, old, new]), Some(2_000));
            let clock = async {
                settle(&broker).await;
                settle(&broker).await;
                advance(&broker, 2_000_000).await;
            };
            let (reply, ()) = tokio::join!(fetched, clock);
            assert_eq!(
                vec![
                    (slow.to_owned(), "wait_timeout".to_owned()),
                    (old.to_owned(), "word ".repeat(100)),
                    (new.to_owned(), "word ".repeat(100)),
                ],
                outcomes(&reply)
            );
        });
    }

    #[test]
    fn web_search_stops_immediately_when_request_deadline_expires_during_first_engine() {
        let script = web_script(
            "web-search-no-second-engine",
            vec![
                created("tab-99"),
                created("tab-1"),
                json!({"operation": "navigate", "await_cancel": true}),
                json!({"operation": "close_tab", "result": null}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let started = ask(
                &broker,
                session("seed"),
                "start",
                Command::TabNew {
                    private: false,
                    url: None,
                },
            )
            .await;
            let _ = succeeded(&started);
            let s = session("search-expired");
            let link = broker
                .lifecycle
                .borrow()
                .engine()
                .cloned()
                .expect("running engine");
            let deadline = betake_core::Deadline::new(broker.clock.monotonic(), 500);
            let base = broker.system_context(None, None);
            let searching = broker.web_search(
                s,
                super::SearchAsk {
                    query: "expired",
                    limit: 5,
                    private: false,
                },
                &link,
                Some(&deadline),
                &base,
            );
            let alongside = async {
                settle(&broker).await;
                advance(&broker, 500_000).await;
                settle(&broker).await;
            };
            let (outcome, ()) = tokio::join!(searching, alongside);
            assert!(matches!(
                outcome,
                Err(crate::failure::RequestFailure::Deadline)
            ));
            broker.close_abandoned_temporary_tabs().await;
            assert!(broker.tabs.borrow().session_tab_ids(s).is_empty());
        });
    }

    #[test]
    fn web_fetch_claims_downloads_so_late_downloads_do_not_steal_them() {
        let script = web_script(
            "web-fetch-claims-download",
            vec![
                created("tab-1"),
                json!({
                    "operation": "navigate",
                    "result": {"tab_id": "tab-1", "url": "https://example.org/report.csv", "title": ""},
                    "send": [{"event": "download_started", "data": {"tab_id": "tab-1"}}]
                }),
                ok_signals("https://example.org/report.csv", ""),
                json!({
                    "operation": "take_downloads",
                    "result": [{"name": "report.csv", "mime_type": "text/csv", "content": 0, "failure": null}],
                    "attachments_hex": ["612c620a"]
                }),
                json!({"operation": "close_tab", "result": null}),
                created("tab-2"),
                json!({"operation": "shown_file", "result": null, "repeat": true}),
            ],
        );
        scenario_with_stores(&script, |broker| async move {
            let s = session("fetch-download");
            let fetched = ask(
                &broker,
                s,
                "fd1",
                Command::WebFetch {
                    urls: vec![CanonicalUrl::parse("https://example.org/report.csv").expect("url")],
                    from_byte: 0,
                    full: false,
                    find: None,
                    private: false,
                },
            )
            .await;
            let result = succeeded(&fetched);
            assert_eq!(None, result.get("late_downloads"));
            let Some(Wire::Array(pages)) = result.get("pages") else {
                panic!("pages");
            };
            let Wire::Object(page) = &pages[0] else {
                panic!("page");
            };
            let Some(Wire::Array(downloads)) = page.get("downloads") else {
                panic!("downloads");
            };
            assert_eq!(1, downloads.len());
            let Wire::Object(entry) = &downloads[0] else {
                panic!("download entry");
            };
            assert_eq!("report.csv", text(entry, "name"));

            settle(&broker).await;
            let next = ask(&broker, s, "fd2", Command::TabList).await;
            assert_eq!(None, succeeded(&next).get("late_downloads"));
        });
    }
}
