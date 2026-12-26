use betake_protocol::{FiniteF64, float_repr};

use crate::data_paths::{Index, PathError, Step, parse_path, push_path};
use crate::driver::{EmbeddedDataKind, EmbeddedScript, JsonResponse, MetaTag};
use crate::json::{DumpOptions, JsonObject, JsonValue, dumps, loads_bytes, loads_text, raw_decode};
use crate::page_content::{TextMatcher, text_matcher};
use crate::pyre::PatternError;
use crate::redaction::redact;
use crate::text::PyStr;
use crate::unicode::is_space;

pub const DATA_BODY_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const DATA_TAB_MAX_BYTES: usize = 8 * 1024 * 1024;
pub const DATA_TAB_MAX_ENTRIES: usize = 64;
pub const DATA_MAX_READING: usize = 8;
pub const DATA_EMBEDDED_MAX_SCRIPTS: usize = 64;
pub const DATA_FRESH_DOCUMENT_MS: u64 = 1000;
pub const DATA_META_SOURCE: &str = "m1";
pub const DATA_MATCH_LIMIT: usize = 40;
const DATA_VALUE_CHARS: usize = 120;
const DATA_NEIGHBOUR_CHARS: usize = 40;
const DATA_NEIGHBOURS: usize = 4;
const DATA_TOP_KEYS: usize = 10;
const IDENTIFYING_KEYS: [&str; 6] = ["id", "name", "title", "label", "sku", "type"];
const CUT: u32 = 0x2026;
const STATE_OWNERS: [&str; 3] = ["window", "self", "globalThis"];
const BYTES_PER_KB: f64 = 1000.0;
const BYTES_PER_MB: f64 = 1_000_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataKind {
    Response,
    JsonLd,
    Script,
    State,
    Meta,
}

impl DataKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Response => "response",
            Self::JsonLd => "json-ld",
            Self::Script => "script",
            Self::State => "state",
            Self::Meta => "meta",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataSource {
    pub id: String,
    pub kind: DataKind,
    pub label: PyStr,
    pub size: u64,
    pub value: JsonValue,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DataError {
    #[error("{0}")]
    Lookup(PyStr),
    #[error(transparent)]
    Path(#[from] PathError),
    #[error(transparent)]
    Pattern(#[from] PatternError),
}

#[derive(Debug, Clone, Copy)]
pub struct DataRequest<'a> {
    pub source: Option<&'a str>,
    pub find: Option<&'a str>,
    pub path: Option<&'a str>,
    pub full: bool,
    pub loading: usize,
    pub skipped: bool,
}

pub fn response_sources(captured: &[JsonResponse]) -> Vec<DataSource> {
    let mut ordered: Vec<&JsonResponse> = captured.iter().collect();
    ordered.sort_by_key(|item| item.sequence);
    ordered
        .into_iter()
        .filter_map(|item| {
            let value = loads_bytes(&item.content).ok()?;
            Some(DataSource {
                id: format!("r{}", item.sequence),
                kind: DataKind::Response,
                label: PyStr::from(item.url.as_str()),
                size: item.size,
                value,
            })
        })
        .collect()
}

fn skip_space(points: &[u32], mut at: usize) -> usize {
    while points.get(at).is_some_and(|&point| is_space(point)) {
        at += 1;
    }
    at
}

fn literal_at(points: &[u32], at: usize, literal: &str) -> Option<usize> {
    let mut end = at;
    for character in literal.chars() {
        if points.get(end) != Some(&u32::from(character)) {
            return None;
        }
        end += 1;
    }
    Some(end)
}

fn state_assignment(points: &[u32]) -> Option<(PyStr, usize)> {
    let start = skip_space(points, 0);
    let named = STATE_OWNERS
        .iter()
        .find_map(|owner| literal_at(points, start, owner))
        .map(|end| skip_space(points, end))
        .and_then(|end| literal_at(points, end, "."))
        .map(|end| skip_space(points, end))
        .filter(|&end| literal_at(points, end, "__").is_some())
        .unwrap_or(start);
    let after = literal_at(points, named, "__")?;
    let tail = points.get(after..).unwrap_or(&[]);
    let run = tail
        .iter()
        .position(|&point| {
            !char::from_u32(point)
                .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
        })
        .unwrap_or(tail.len());
    let underscore = u32::from(b'_');
    let ends_in_dunder = run >= 3
        && tail.get(run - 2) == Some(&underscore)
        && tail.get(run - 1) == Some(&underscore);
    if !ends_in_dunder {
        return None;
    }
    let name_end = after + run;
    let equals = skip_space(points, name_end);
    let value_start = skip_space(points, literal_at(points, equals, "=")?);
    let name = PyStr::from_code_points(points.get(named..name_end)?.iter().copied());
    Some((name, value_start))
}

fn embedded_source(index: usize, script: &EmbeddedScript) -> Option<DataSource> {
    let points: Vec<u32> = script.text.chars().map(u32::from).collect();
    let (value, kind, label) = match script.kind {
        EmbeddedDataKind::State => {
            let (label, start) = state_assignment(&points)?;
            let (value, _) = raw_decode(&points, start).ok()?;
            (value, DataKind::State, label)
        }
        EmbeddedDataKind::JsonLd => {
            let value = loads_text(&points).ok()?;
            let label = json_ld_label(&value);
            (value, DataKind::JsonLd, label)
        }
        EmbeddedDataKind::Json => {
            let value = loads_text(&points).ok()?;
            let label = if script.name.is_empty() {
                PyStr::from("application/json")
            } else {
                PyStr::from(format!("#{}", script.name))
            };
            (value, DataKind::Script, label)
        }
    };
    Some(DataSource {
        id: format!("p{index}"),
        kind,
        label,
        size: script.text.len() as u64,
        value: redact(&value),
    })
}

pub fn embedded_sources(scripts: &[EmbeddedScript]) -> Vec<DataSource> {
    scripts
        .iter()
        .enumerate()
        .filter_map(|(index, script)| embedded_source(index + 1, script))
        .collect()
}

pub fn meta_sources(tags: &[MetaTag]) -> Vec<DataSource> {
    if tags.is_empty() {
        return Vec::new();
    }
    let mut named: Vec<(PyStr, JsonValue)> = Vec::new();
    for tag in tags {
        let name = PyStr::from(tag.name.as_str());
        let content = JsonValue::String(PyStr::from(tag.content.as_str()));
        match named.iter_mut().find(|(held, _)| *held == name) {
            Some((_, JsonValue::Array(items))) => items.push(content),
            Some((_, held)) => {
                let first = std::mem::replace(held, JsonValue::Null);
                *held = JsonValue::Array(vec![first, content]);
            }
            None => named.push((name, content)),
        }
    }
    let size = tags
        .iter()
        .map(|tag| (tag.name.len() + tag.content.len()) as u64)
        .sum();
    let value = JsonValue::Object(named.into_iter().collect::<JsonObject>());
    vec![DataSource {
        id: DATA_META_SOURCE.to_owned(),
        kind: DataKind::Meta,
        label: PyStr::from("names"),
        size,
        value: redact(&value),
    }]
}

fn float_str(value: f64) -> String {
    match FiniteF64::new(value) {
        Some(finite) => float_repr(finite),
        None if value.is_nan() => "nan".to_owned(),
        None if value > 0.0 => "inf".to_owned(),
        None => "-inf".to_owned(),
    }
}

fn push_python(out: &mut PyStr, value: &JsonValue, quoted: bool) {
    match value {
        JsonValue::Null => out.push_str("None"),
        JsonValue::Bool(true) => out.push_str("True"),
        JsonValue::Bool(false) => out.push_str("False"),
        JsonValue::Integer(digits) => out.push_str(digits),
        JsonValue::Float(float) => out.push_str(&float_str(*float)),
        JsonValue::String(text) if quoted => out.push_py(&text.repr()),
        JsonValue::String(text) => out.push_py(text),
        JsonValue::Array(items) => {
            out.push_str("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                push_python(out, item, true);
            }
            out.push_str("]");
        }
        JsonValue::Object(object) => {
            out.push_str("{");
            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_py(&key.repr());
                out.push_str(": ");
                push_python(out, item, true);
            }
            out.push_str("}");
        }
    }
}

fn json_ld_label(value: &JsonValue) -> PyStr {
    let JsonValue::Object(object) = value else {
        return PyStr::from("json-ld");
    };
    let kind = match object.get(&PyStr::from("@type")) {
        Some(JsonValue::Array(items)) => {
            let mut joined = PyStr::new();
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    joined.push_str(",");
                }
                push_python(&mut joined, item, false);
            }
            Some(joined)
        }
        Some(JsonValue::String(kind)) => Some(kind.clone()),
        Some(_) | None => None,
    };
    match kind {
        Some(kind) if !kind.is_empty() => kind.prefix(DATA_NEIGHBOUR_CHARS),
        Some(_) | None if object.get(&PyStr::from("@graph")).is_some() => PyStr::from("@graph"),
        Some(_) | None => PyStr::from("json-ld"),
    }
}

fn lookup(message: PyStr) -> DataError {
    DataError::Lookup(message)
}

pub fn find_source<'a>(
    sources: &'a [DataSource],
    source_id: &str,
) -> Result<&'a DataSource, DataError> {
    sources
        .iter()
        .find(|source| source.id == source_id)
        .ok_or_else(|| {
            lookup(PyStr::from(format!(
                "the page holds no data source {source_id}; run data"
            )))
        })
}

pub fn value_at<'a>(source: &'a DataSource, steps: &[Step]) -> Result<&'a JsonValue, DataError> {
    let mut value = &source.value;
    for step in steps {
        let next = match (step, value) {
            (Step::Index(index), JsonValue::Array(items)) => {
                index.position().and_then(|position| items.get(position))
            }
            (Step::Key(key), JsonValue::Object(object)) => object.get(key),
            (Step::Index(_) | Step::Key(_), _) => None,
        };
        value = next.ok_or_else(|| {
            let mut message = PyStr::from(format!("{} has no value at ", source.id));
            push_path(&mut message, steps);
            message.push_str(&format!(
                "; search it with data {} --find PATTERN",
                source.id
            ));
            lookup(message)
        })?;
    }
    Ok(value)
}

fn still_loading(loading: usize) -> String {
    if loading == 1 {
        "1 request that may return JSON is still loading".to_owned()
    } else {
        format!("{loading} requests that may return JSON are still loading")
    }
}

fn loading_notice(loading: usize, recovery: &str) -> String {
    if loading == 0 {
        return String::new();
    }
    let them = if loading == 1 { "it" } else { "them" };
    format!("{}; {recovery} {them}\n", still_loading(loading))
}

pub fn render_listing(sources: &[DataSource], loading: usize, skipped: bool) -> PyStr {
    if sources.is_empty() && skipped {
        if loading > 0 {
            return PyStr::from(format!(
                "no data yet: data kept none of the JSON or messages the page has \
                 received or embeds, but {}; run data again\n",
                still_loading(loading)
            ));
        }
        return PyStr::from(
            "no data: data kept none of the JSON or messages the page has received or embeds\n",
        );
    }
    if sources.is_empty() {
        if loading > 0 {
            return PyStr::from(format!(
                "no data yet: the page has received no JSON responses and embeds \
                 no JSON data or meta tags, but {}; run data again\n",
                still_loading(loading)
            ));
        }
        return PyStr::from(
            "no data: the page has received no JSON responses and embeds no \
             JSON data or meta tags\n",
        );
    }
    let mut out = PyStr::new();
    for source in sources {
        out.push_str(&format!("{} {} ", source.id, source.kind.as_str()));
        out.push_py(&source.label);
        out.push_str(&format!(" {}: ", size_text(source.size)));
        out.push_py(&shape(&source.value));
        out.push_str("\n");
    }
    out.push_str(&loading_notice(loading, "run data again to list"));
    out
}

pub fn render_value(source: &DataSource, steps: &[Step]) -> Result<PyStr, DataError> {
    let value = value_at(source, steps)?;
    let body = dumps(value, DumpOptions::INDENTED).unwrap_or_default();
    let mut out = PyStr::from(format!("{} ", source.id));
    push_path(&mut out, steps);
    out.push_str("\n");
    out.push_py(&body);
    out.push_str("\n");
    Ok(out)
}

#[derive(Clone, Copy)]
enum Parent<'a> {
    Root,
    Object(&'a JsonObject),
    Array,
}

fn walk<'a>(
    value: &'a JsonValue,
    steps: &mut Vec<Step>,
    parent: Parent<'a>,
    visit: &mut impl FnMut(&[Step], &'a JsonValue, Parent<'a>),
) {
    if !steps.is_empty() {
        visit(steps, value, parent);
    }
    match value {
        JsonValue::Object(object) => {
            for (key, item) in object.iter() {
                steps.push(Step::Key(key.clone()));
                walk(item, steps, Parent::Object(object), visit);
                steps.pop();
            }
        }
        JsonValue::Array(items) => {
            for (position, item) in items.iter().enumerate() {
                steps.push(Step::Index(Index::new(position)));
                walk(item, steps, Parent::Array, visit);
                steps.pop();
            }
        }
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Integer(_)
        | JsonValue::Float(_)
        | JsonValue::String(_) => {}
    }
}

fn scalar_text(value: &JsonValue) -> PyStr {
    match value {
        JsonValue::String(text) => text.clone(),
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Integer(_)
        | JsonValue::Float(_)
        | JsonValue::Array(_)
        | JsonValue::Object(_) => dumps(value, DumpOptions::DEFAULT).unwrap_or_default(),
    }
}

fn is_hit(matcher: &TextMatcher, key: Option<&PyStr>, value: &JsonValue) -> bool {
    key.is_some_and(|key| matcher.matches(&key.to_code_points()))
        || (!value.is_container()
            && !matches!(value, JsonValue::Null)
            && matcher.matches(&scalar_text(value).to_code_points()))
}

fn cut(text: PyStr, limit: usize) -> PyStr {
    if text.char_len() <= limit {
        return text;
    }
    let mut kept = text.prefix(limit.saturating_sub(1));
    kept.push(CUT);
    kept
}

fn preview(value: &JsonValue, limit: usize) -> PyStr {
    cut(
        dumps(value, DumpOptions::COMPACT).unwrap_or_default(),
        limit,
    )
}

fn identifying_rank(name: &PyStr) -> usize {
    IDENTIFYING_KEYS
        .iter()
        .position(|key| name.as_str() == Some(*key))
        .unwrap_or(IDENTIFYING_KEYS.len())
}

fn neighbours(parent: Parent<'_>, key: Option<&PyStr>) -> PyStr {
    let Parent::Object(object) = parent else {
        return PyStr::new();
    };
    let mut names: Vec<(&PyStr, &JsonValue)> = object
        .iter()
        .filter(|(name, item)| Some(*name) != key && !item.is_container())
        .collect();
    names.sort_by_key(|(name, _)| identifying_rank(name));
    let mut out = PyStr::new();
    for (index, (name, item)) in names.into_iter().take(DATA_NEIGHBOURS).enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_py(name);
        out.push_str(": ");
        out.push_py(&preview(item, DATA_NEIGHBOUR_CHARS));
    }
    out
}

pub fn render_matches(
    sources: &[&DataSource],
    pattern: &str,
    limit: Option<usize>,
) -> Result<PyStr, DataError> {
    let matcher = text_matcher(pattern)?;
    let mut lines: Vec<PyStr> = Vec::new();
    let mut total = 0_usize;
    for source in sources {
        walk(
            &source.value,
            &mut Vec::new(),
            Parent::Root,
            &mut |steps, value, parent| {
                let key = match steps.last() {
                    Some(Step::Key(key)) => Some(key),
                    Some(Step::Index(_)) | None => None,
                };
                if !is_hit(&matcher, key, value) {
                    return;
                }
                total += 1;
                if limit.is_some_and(|limit| total > limit) {
                    return;
                }
                let mut line = PyStr::from(format!("{} ", source.id));
                push_path(&mut line, steps);
                line.push_str(" = ");
                line.push_py(&preview(value, DATA_VALUE_CHARS));
                let near = neighbours(parent, key);
                if !near.is_empty() {
                    line.push_str(" (");
                    line.push_py(&near);
                    line.push_str(")");
                }
                lines.push(line);
            },
        );
    }
    if lines.is_empty() {
        let searched = sources.len();
        let plural = if searched == 1 { "" } else { "s" };
        let mut out = PyStr::from("no key or value matches ");
        out.push_py(&PyStr::from(pattern).repr());
        out.push_str(&format!(
            " in {searched} data source{plural}; run data to list them\n"
        ));
        return Ok(out);
    }
    if let Some(limit) = limit.filter(|&limit| total > limit) {
        let mut more = PyStr::new();
        more.push(CUT);
        more.push_str(&format!(
            " {} more matches; name a SOURCE, narrow PATTERN, or add --full",
            total - limit
        ));
        lines.push(more);
    }
    let mut out = PyStr::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.push_str("\n");
        }
        out.push_py(line);
    }
    out.push_str("\n");
    Ok(out)
}

pub fn render_data(sources: &[DataSource], request: DataRequest<'_>) -> Result<PyStr, DataError> {
    if request.path.is_some() && request.source.is_none() {
        return Err(lookup(PyStr::from(
            "--path needs a SOURCE; run data to list them",
        )));
    }
    if request.path.is_some() && request.find.is_some() {
        return Err(lookup(PyStr::from("use --path or --find, not both")));
    }
    let chosen: Vec<&DataSource> = match request.source {
        None => sources.iter().collect(),
        Some(source_id) => vec![find_source(sources, source_id)?],
    };
    if let Some(find) = request.find {
        let limit = (!request.full).then_some(DATA_MATCH_LIMIT);
        let mut matches = render_matches(&chosen, find, limit)?;
        if request.source.is_none() {
            matches.push_str(&loading_notice(
                request.loading,
                "repeat the search to include",
            ));
        }
        return Ok(matches);
    }
    let Some(source) = chosen.first().filter(|_| request.source.is_some()) else {
        return Ok(render_listing(sources, request.loading, request.skipped));
    };
    let steps = parse_path(request.path.unwrap_or("$"))?;
    render_value(source, &steps)
}

fn shape(value: &JsonValue) -> PyStr {
    match value {
        JsonValue::Object(object) => {
            let mut out = PyStr::from("{");
            for (index, (name, item)) in object.iter().take(DATA_TOP_KEYS).enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_py(name);
                match item {
                    JsonValue::Array(items) => out.push_str(&format!("[{}]", items.len())),
                    JsonValue::Object(inner) => out.push_str(&format!("{{{}}}", inner.len())),
                    JsonValue::Null
                    | JsonValue::Bool(_)
                    | JsonValue::Integer(_)
                    | JsonValue::Float(_)
                    | JsonValue::String(_) => {}
                }
            }
            if let Some(more) = object
                .len()
                .checked_sub(DATA_TOP_KEYS)
                .filter(|&more| more > 0)
            {
                out.push_str(&format!(", +{more} more"));
            }
            out.push_str("}");
            out
        }
        JsonValue::Array(items) => {
            let mut out = PyStr::from(format!("[{}]", items.len()));
            if let Some(first) = items
                .iter()
                .find(|item| matches!(item, JsonValue::Object(_)))
            {
                out.push_str(" of ");
                out.push_py(&shape(first));
            }
            out
        }
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Integer(_)
        | JsonValue::Float(_)
        | JsonValue::String(_) => preview(value, DATA_NEIGHBOUR_CHARS),
    }
}

fn size_text(size: u64) -> String {
    if size < 1000 {
        return format!("{size} B");
    }
    if size < 1_000_000 {
        return format!("{:.1} KB", size as f64 / BYTES_PER_KB);
    }
    format!("{:.1} MB", size as f64 / BYTES_PER_MB)
}
