use betake_protocol::{JsonString, Object, Value};

use crate::inputs::{RedirectEncoding, RedirectWrapper, SEARCH_LIMITS, SearchEngine};
use crate::python::base64::{Alphabet, Base64Error, b64decode};
use crate::python::repr::{PythonText, python_str};
use crate::python::text::char_len;
use crate::python::url::{SplitUrl, parse_qs, quote_plus, urlsplit};
use crate::search_sites::SearchSites;

const BASE64_PREFIX: &str = "a1";
const ELLIPSIS: &str = "...";
const WEB_SCHEMES: [&str; 2] = ["http", "https"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("string argument should contain only ASCII characters")]
    NonAsciiWrappedUrl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: PythonText,
    pub url: String,
    pub snippet: PythonText,
}

impl SearchResult {
    pub fn to_object(&self) -> Object {
        let mut object = Object::new();
        object.insert("title", Value::String(self.title.to_json()));
        object.insert("url", Value::String(JsonString::from(self.url.as_str())));
        object.insert("snippet", Value::String(self.snippet.to_json()));
        object
    }
}

pub fn search_url(engine: &SearchEngine, query: &str) -> String {
    search_url_with(engine.url_template, query)
}

pub fn search_url_with(url_template: &str, query: &str) -> String {
    url_template.replace("{query}", &quote_plus(query))
}

pub(crate) fn on_host(hostname: Option<&str>, host: &str) -> bool {
    hostname.is_some_and(|hostname| {
        hostname == host
            || hostname
                .strip_suffix(host)
                .is_some_and(|start| start.ends_with('.'))
    })
}

fn decode_wrapped(wrapper: &RedirectWrapper, query: &str) -> Result<Option<String>, SearchError> {
    let Some(value) = parse_qs(query)
        .into_iter()
        .find_map(|(name, values)| (name == wrapper.parameter).then_some(values))
        .and_then(|values| values.into_iter().next())
    else {
        return Ok(None);
    };
    match wrapper.encoding {
        RedirectEncoding::Plain => Ok(Some(value)),
        RedirectEncoding::Base64A1 => {
            let Some(encoded) = value.strip_prefix(BASE64_PREFIX) else {
                return Ok(None);
            };
            let padding = (4 - char_len(encoded) % 4) % 4;
            match b64decode(
                &format!("{encoded}{}", "=".repeat(padding)),
                Alphabet::UrlSafe,
            ) {
                Ok(bytes) => Ok(String::from_utf8(bytes).ok()),
                Err(Base64Error::NotAscii) => Err(SearchError::NonAsciiWrappedUrl),
                Err(Base64Error::InvalidLength | Base64Error::IncorrectPadding) => Ok(None),
            }
        }
    }
}

fn web_parts(url: &str) -> Option<SplitUrl> {
    urlsplit(url, "")
        .ok()
        .filter(|parts| WEB_SCHEMES.contains(&parts.scheme.as_str()) && parts.hostname().is_some())
}

fn on_admitted_site(sites: &SearchSites, url: &str) -> bool {
    web_parts(url)
        .and_then(|parts| parts.hostname())
        .is_some_and(|hostname| sites.admits(&hostname))
}

pub fn decode_result_url(engine: &SearchEngine, href: &str) -> Result<Option<String>, SearchError> {
    decode_result_url_with(engine.host, engine.wrappers, href)
}

pub fn decode_result_url_with(
    host: &str,
    wrappers: &[RedirectWrapper],
    href: &str,
) -> Result<Option<String>, SearchError> {
    let Ok(parts) = urlsplit(href, "") else {
        return Ok(None);
    };
    let mut target = href.to_owned();
    if on_host(parts.hostname().as_deref(), host)
        && let Some(wrapper) = wrappers.iter().find(|item| item.path == parts.path)
    {
        match decode_wrapped(wrapper, &parts.query)? {
            Some(decoded) => target = decoded,
            None => return Ok(None),
        }
    }
    let Some(target_parts) = web_parts(&target) else {
        return Ok(None);
    };
    if on_host(target_parts.hostname().as_deref(), host) {
        return Ok(None);
    }
    Ok(Some(target))
}

fn compact(text: Option<&Value>, limit: usize) -> PythonText {
    let collapsed = text.map(python_str).unwrap_or_default().joined_words();
    if collapsed.len() <= limit {
        return collapsed;
    }
    let mut kept = collapsed
        .prefix(limit.saturating_sub(ELLIPSIS.len()))
        .rstripped();
    kept.push_str(ELLIPSIS);
    kept
}

pub fn parse_results(
    engine: &SearchEngine,
    raw: &Value,
    sites: &SearchSites,
    limit: i64,
) -> Result<Vec<SearchResult>, SearchError> {
    parse_results_with(engine.host, engine.wrappers, raw, sites, limit)
}

pub fn parse_results_with(
    host: &str,
    wrappers: &[RedirectWrapper],
    raw: &Value,
    sites: &SearchSites,
    limit: i64,
) -> Result<Vec<SearchResult>, SearchError> {
    let Value::Array(items) = raw else {
        return Ok(Vec::new());
    };
    let mut results: Vec<SearchResult> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        let Value::Object(item) = item else {
            continue;
        };
        let Some(Value::String(href)) = item.get("href") else {
            continue;
        };
        let Some(url) = decode_result_url_with(host, wrappers, &href.to_string())? else {
            continue;
        };
        if seen.contains(&url) || !on_admitted_site(sites, &url) {
            continue;
        }
        let title = compact(item.get("title"), SEARCH_LIMITS.title_chars);
        if title.is_empty() {
            continue;
        }
        seen.push(url.clone());
        results.push(SearchResult {
            title,
            url,
            snippet: compact(item.get("snippet"), SEARCH_LIMITS.snippet_chars),
        });
        if i64::try_from(results.len()).is_ok_and(|count| count == limit) {
            break;
        }
    }
    Ok(results)
}
