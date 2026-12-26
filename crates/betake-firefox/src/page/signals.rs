use std::collections::VecDeque;

use betake_adapter_protocol::TabId;
use betake_adapter_protocol::types::{AbckState, AdapterError, PageLoad, PageSignals};
use betake_core::python::url::{UrlError, urlparse, urlunparse};
use betake_page::fnmatchcase;

use super::area::{Area, Offset, PAGE_ORIGIN, area_of, intersect, viewport_box};
use super::fault::{Fault, Step};
use super::reply::{field, int, is_true, list, mapping, number, text};
use super::target::TOP_FRAME;
use super::{Host, Page};
use crate::scripts::{PAGE_SIGNALS_SOURCE, SHOWN_FRAMES_SOURCE, VIEWPORT_SCRIPT};
use crate::wire::command::{AbckCookie, Command};
use crate::wire::event::Event;
use crate::wire::ids::TabHandle;
use crate::wire::json::{Json, Object};

pub const BODY_PREFIX_LIMIT: u64 = 8192;
pub const MAX_PENDING_LOADS_PER_TAB: usize = 16;
const SHOWN_FRAME_MIN_SIDE: f64 = 32.0;
const SHOWN_FRAME_LIMIT: usize = 16;
pub const ABCK_COOKIE: &str = "_abck";
pub const PROTECTION_COOKIE_PATTERNS: [&str; 10] = [
    "_abck",
    "cf_clearance",
    "__cf_bm",
    "__cflb",
    "datadome",
    "_px*",
    "incap_ses_*",
    "visid_incap_*",
    "reese84",
    "aws-waf-token",
];
const ABCK_MARKERS: [(&str, AbckState); 2] =
    [("~-1~", AbckState::Invalid), ("~0~", AbckState::Valid)];
const ABCK_STATES: [(&str, AbckState); 4] = [
    ("absent", AbckState::Absent),
    ("valid", AbckState::Valid),
    ("invalid", AbckState::Invalid),
    ("unknown", AbckState::Unknown),
];

fn abck_text(state: AbckState) -> &'static str {
    ABCK_STATES
        .iter()
        .find(|(_, known)| *known == state)
        .map_or("unknown", |(name, _)| name)
}

pub fn document_key(url: &str) -> Result<String, UrlError> {
    if !url.contains('#') {
        return Ok(url.to_owned());
    }
    let mut parts = urlparse(url, "")?;
    parts.fragment.clear();
    Ok(urlunparse(parts))
}

pub fn protection_cookie_names(names: &[&str]) -> Vec<String> {
    let mut kept: Vec<String> = names
        .iter()
        .filter(|name| {
            PROTECTION_COOKIE_PATTERNS
                .iter()
                .any(|pattern| fnmatchcase(name, pattern))
        })
        .map(|name| (*name).to_owned())
        .collect();
    kept.sort_unstable();
    kept.dedup();
    kept
}

fn protection_cookies(reply: &Json) -> Step<(Vec<String>, AbckState)> {
    let fields = mapping(reply)
        .filter(|fields| {
            fields.len() == 2 && fields.get("names").is_some() && fields.get("abck").is_some()
        })
        .ok_or(Fault::Malformed)?;
    let names = list(field(fields, "names"))
        .and_then(|names| names.iter().map(text).collect::<Option<Vec<_>>>())
        .ok_or(Fault::Malformed)?;
    let abck = text(field(fields, "abck"))
        .and_then(|state| {
            ABCK_STATES
                .iter()
                .find(|(name, _)| *name == state)
                .map(|(_, known)| *known)
        })
        .ok_or(Fault::Malformed)?;
    Ok((protection_cookie_names(&names), abck))
}

struct Fields {
    title: String,
    prefix: String,
    length: i64,
    links: i64,
    controls: i64,
    content_type: String,
}

fn page_fields(value: &Json) -> Step<Fields> {
    let Some([title, body]) = list(value) else {
        return Err(Fault::Malformed);
    };
    let Some([prefix, length, links, controls, content_type]) = list(body) else {
        return Err(Fault::Malformed);
    };
    match (
        text(title),
        text(prefix),
        text(content_type),
        int(length),
        int(links),
        int(controls),
    ) {
        (
            Some(title),
            Some(prefix),
            Some(content_type),
            Some(length),
            Some(links),
            Some(controls),
        ) => Ok(Fields {
            title: title.to_owned(),
            prefix: prefix.to_owned(),
            length,
            links,
            controls,
            content_type: content_type.to_owned(),
        }),
        (_, _, _, _, _, _) => Err(Fault::Malformed),
    }
}

fn status_only_signals(load: &PageLoad) -> PageSignals {
    PageSignals {
        url: load.url.clone(),
        title: String::new(),
        status: load.status,
        frame_urls: Vec::new(),
        shown_frame_urls: Vec::new(),
        cookie_names: Vec::new(),
        abck_state: AbckState::Absent,
        body_prefix: String::new(),
        body_length: 0,
        link_count: 0,
        control_count: 0,
        content_type: "text/html".to_owned(),
    }
}

#[derive(Debug, Default)]
pub struct PageLoads {
    pending: Vec<(TabId, VecDeque<PageLoad>)>,
}

impl PageLoads {
    pub fn loaded(&mut self, tab: &TabId, message: &Object) {
        let (Some(url), Some(status)) =
            (text(field(message, "url")), int(field(message, "status")))
        else {
            return;
        };
        self.push(tab, url, status);
    }

    pub fn route(&mut self, event: &Event, tab_id: impl FnOnce(&TabHandle) -> Option<TabId>) {
        let Some(tab) = tab_id(event.tab()) else {
            return;
        };
        match event {
            Event::PageLoad { url, status, .. } => self.push(&tab, url, *status),
            Event::TabClosed { .. } => self.forget(&tab),
            Event::TabOpened { .. }
            | Event::TabNavigated { .. }
            | Event::FileChooserOpened { .. }
            | Event::PrintRequested { .. }
            | Event::ExternalAppRequested { .. }
            | Event::PageRequest { .. }
            | Event::PageRequestEnded { .. }
            | Event::DataRequest { .. }
            | Event::DataRequestEnded { .. }
            | Event::DataResponse { .. }
            | Event::DataBody { .. }
            | Event::DialogOpened { .. }
            | Event::DialogClosed { .. }
            | Event::DownloadStarted { .. }
            | Event::DownloadFinished { .. } => {}
        }
    }

    fn push(&mut self, tab: &TabId, url: &str, status: i64) {
        let load = PageLoad {
            url: url.to_owned(),
            status: Some(status),
        };
        let index = match self.pending.iter().position(|(known, _)| known == tab) {
            Some(index) => index,
            None => {
                self.pending.push((tab.clone(), VecDeque::new()));
                self.pending.len() - 1
            }
        };
        if let Some((_, loads)) = self.pending.get_mut(index) {
            if loads.len() == MAX_PENDING_LOADS_PER_TAB {
                loads.pop_front();
            }
            loads.push_back(load);
        }
    }

    pub fn forget(&mut self, tab: &TabId) {
        self.pending.retain(|(known, _)| known != tab);
    }

    pub fn reset(&mut self) {
        self.pending.clear();
    }

    pub fn tab_ids(&self) -> Vec<TabId> {
        self.pending
            .iter()
            .filter(|(_, loads)| !loads.is_empty())
            .map(|(tab, _)| tab.clone())
            .collect()
    }

    pub fn take(&mut self, tab: &TabId) -> Vec<PageLoad> {
        match self.pending.iter().position(|(known, _)| known == tab) {
            Some(index) => self.pending.remove(index).1.into(),
            None => Vec::new(),
        }
    }
}

impl<H: Host> Page<'_, H> {
    pub async fn read_page_signals(
        &mut self,
        load: &PageLoad,
    ) -> Result<PageSignals, AdapterError> {
        self.page_signals(Some(load))
            .await
            .map_err(Fault::into_error)
    }

    pub async fn read_current_page_signals(&mut self) -> Result<PageSignals, AdapterError> {
        self.page_signals(None).await.map_err(Fault::into_error)
    }

    async fn page_signals(&mut self, load: Option<&PageLoad>) -> Step<PageSignals> {
        if let Some(load) = load {
            let shown = document_key(&self.tab_url().await?).map_err(|_| Fault::Malformed)?;
            let loaded = document_key(&load.url).map_err(|_| Fault::Malformed)?;
            if shown != loaded {
                return Ok(status_only_signals(load));
            }
        }
        let url = self.tab_url().await;
        let page = self
            .run(
                TOP_FRAME,
                PAGE_SIGNALS_SOURCE,
                Json::from(BODY_PREFIX_LIMIT),
                None,
            )
            .await;
        let frames = self.frame_urls().await;
        let cookies = self.call(self.cookie_request()).await;
        let (url, page, frames, cookies) = (url?, page?, frames?, cookies?);
        let fields = page_fields(&page)?;
        let (cookie_names, abck_state) = protection_cookies(&cookies)?;
        let shown = self.shown_frames().await?;
        Ok(PageSignals {
            url,
            title: fields.title,
            status: load.and_then(|load| load.status),
            shown_frame_urls: frames
                .iter()
                .filter(|(frame, _)| shown.contains(frame))
                .map(|(_, url)| url.clone())
                .collect(),
            frame_urls: frames.into_iter().map(|(_, url)| url).collect(),
            cookie_names,
            abck_state,
            body_prefix: fields.prefix,
            body_length: fields.length,
            link_count: fields.links,
            control_count: fields.controls,
            content_type: fields.content_type,
        })
    }

    async fn shown_frames(&mut self) -> Step<Vec<i64>> {
        let viewport = match self.run(TOP_FRAME, VIEWPORT_SCRIPT, Json::Null, None).await {
            Ok(viewport) => viewport,
            Err(fault) if fault.passes() => return Err(fault),
            Err(_) => return Ok(Vec::new()),
        };
        let Ok(viewport) = viewport_box(&viewport) else {
            return Ok(Vec::new());
        };
        let mut shown = Vec::new();
        let mut pending: VecDeque<(i64, Area, Offset)> =
            VecDeque::from([(TOP_FRAME, viewport, PAGE_ORIGIN)]);
        while let Some((frame, clip, offset)) = pending.pop_front() {
            let holders = match self.run(frame, SHOWN_FRAMES_SOURCE, Json::Null, None).await {
                Ok(holders) => holders,
                Err(fault) if fault.passes() => return Err(fault),
                Err(_) => continue,
            };
            for holder in list(&holders).unwrap_or_default() {
                if shown.len() >= SHOWN_FRAME_LIMIT {
                    return Ok(shown);
                }
                let Some(fields) = list(holder).filter(|fields| fields.len() == 8) else {
                    continue;
                };
                let (Some(child), Some(local), Some(left), Some(top)) = (
                    fields.first().and_then(int),
                    fields.get(1..5).and_then(area_of),
                    fields.get(5).and_then(number),
                    fields.get(6).and_then(number),
                ) else {
                    continue;
                };
                if !fields.get(7).is_some_and(is_true) {
                    continue;
                }
                let Some(seen) = intersect(Some(local.shifted(offset)), clip) else {
                    continue;
                };
                if seen.width < SHOWN_FRAME_MIN_SIDE || seen.height < SHOWN_FRAME_MIN_SIDE {
                    continue;
                }
                shown.push(child);
                pending.push_back((
                    child,
                    seen,
                    Offset {
                        x: offset.x + left,
                        y: offset.y + top,
                    },
                ));
            }
        }
        Ok(shown)
    }

    fn cookie_request(&self) -> Command {
        Command::PageCookies {
            tab: self.tab.clone(),
            patterns: PROTECTION_COOKIE_PATTERNS
                .iter()
                .map(|pattern| (*pattern).to_owned())
                .collect(),
            abck: AbckCookie {
                name: ABCK_COOKIE.to_owned(),
                markers: ABCK_MARKERS
                    .iter()
                    .map(|(marker, state)| ((*marker).to_owned(), abck_text(*state).to_owned()))
                    .collect(),
            },
        }
    }
}
