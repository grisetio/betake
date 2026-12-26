use betake_protocol::{Integer, Value};

use crate::pyre::{Compiled, PatternError, Regex, compile_ignoring_case};
use crate::text::PyStr;
use crate::unicode::{casefold, contains, rstrip, split_lines, strip};

pub const PASSAGE_GAP: &str = "…";
const NEWLINE: u32 = b'\n' as u32;
const HEADING: u32 = b'#' as u32;
const CONTINUATION_MASK: u8 = 0xC0;
const CONTINUATION: u8 = 0x80;

#[derive(Debug, Clone, PartialEq)]
pub struct Article {
    pub title: PyStr,
    pub text: PyStr,
    pub coverage: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageText {
    Empty,
    ChromeOnly,
}

impl PageText {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::ChromeOnly => "chrome_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passages {
    pub text: PyStr,
    pub matches: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentWindow {
    pub content: String,
    pub start: usize,
    pub end: usize,
    pub total_bytes: usize,
}

impl ContentWindow {
    pub fn truncated(&self) -> bool {
        self.end < self.total_bytes
    }
}

#[derive(Debug, Clone)]
pub struct TextMatcher {
    literal: Vec<u32>,
    expression: Option<Regex>,
}

impl TextMatcher {
    pub fn uses_expression(&self) -> bool {
        self.expression.is_some()
    }

    pub fn matches(&self, line: &[u32]) -> bool {
        contains(&casefold(line), &self.literal)
            || self
                .expression
                .as_ref()
                .is_some_and(|expression| expression.search(line))
    }
}

pub fn text_matcher(pattern: &str) -> Result<TextMatcher, PatternError> {
    let points: Vec<u32> = pattern.chars().map(u32::from).collect();
    let expression = match compile_ignoring_case(pattern)? {
        Compiled::Expression(expression) => Some(expression),
        Compiled::Invalid => None,
    };
    Ok(TextMatcher {
        literal: casefold(&points),
        expression,
    })
}

fn field<'a>(raw: &'a Value, name: &str) -> Option<&'a Value> {
    match raw {
        Value::Object(object) => object.get(name),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_) => None,
    }
}

fn is_mapping(raw: &Value) -> bool {
    matches!(raw, Value::Object(_))
}

fn integer<'a>(raw: &'a Value, name: &str) -> Option<&'a Integer> {
    match field(raw, name)? {
        Value::Integer(number) => Some(number),
        Value::Null
        | Value::Bool(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

fn is_true(raw: &Value, name: &str) -> bool {
    matches!(field(raw, name), Some(Value::Bool(true)))
}

fn is_negative(number: &Integer) -> bool {
    number.as_str().starts_with('-')
}

fn is_zero(number: &Integer) -> bool {
    number.as_str() == "0"
}

fn text_field(raw: &Value, name: &str) -> Option<PyStr> {
    match field(raw, name)? {
        Value::String(text) => Some(PyStr::from(text)),
        Value::Null
        | Value::Bool(_)
        | Value::Integer(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

pub fn parse_article(raw: &Value) -> Option<Article> {
    let title = text_field(raw, "title")?;
    let text = text_field(raw, "text")?;
    let coverage = match field(raw, "coverage")? {
        Value::Float(coverage) => coverage.get(),
        Value::Integer(coverage) => coverage
            .as_str()
            .parse::<f64>()
            .ok()
            .filter(|coverage| coverage.is_finite())?,
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            return None;
        }
    };
    let title = PyStr::from_code_points(strip(&title.to_code_points()).iter().copied());
    Some(Article {
        title,
        text,
        coverage,
    })
}

pub fn page_text(text: &str, measured: &Value) -> Option<PageText> {
    let points: Vec<u32> = text.chars().map(u32::from).collect();
    if strip(&points).is_empty() {
        return Some(PageText::Empty);
    }
    let shown = integer(measured, "text")?;
    let main = integer(measured, "main")?;
    if !is_true(measured, "complete") {
        return None;
    }
    let shows_text = !is_negative(shown) && !is_zero(shown);
    (shows_text && is_zero(main)).then_some(PageText::ChromeOnly)
}

pub fn shows_main_text(measured: &Value) -> bool {
    integer(measured, "main").is_some_and(|main| !is_negative(main) && !is_zero(main))
}

pub fn quiet_ms(measured: &Value) -> Option<Integer> {
    if !is_mapping(measured) {
        return None;
    }
    if is_true(measured, "changed") || is_true(measured, "loading") {
        return Some(Integer::from(0_u64));
    }
    integer(measured, "loadedMs")
        .filter(|loaded| !is_negative(loaded))
        .cloned()
}

fn non_blank_lines(text: &PyStr) -> Vec<Vec<u32>> {
    let points = text.to_code_points();
    split_lines(&points)
        .into_iter()
        .filter(|line| !strip(line).is_empty())
        .map(<[u32]>::to_vec)
        .collect()
}

pub fn find_passages(
    text: &PyStr,
    pattern: &str,
    context_lines: usize,
) -> Result<Passages, PatternError> {
    let lines = non_blank_lines(text);
    let matcher = text_matcher(pattern)?;
    let mut matches = 0;
    let mut heading = None;
    let mut spans = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if line.first() == Some(&HEADING) {
            heading = Some(index);
        }
        if !matcher.matches(line) {
            continue;
        }
        matches += 1;
        let start = index.saturating_sub(context_lines);
        if let Some(heading) = heading.filter(|&heading| heading < start) {
            spans.push((heading, heading + 1));
        }
        spans.push((start, lines.len().min(index + context_lines + 1)));
    }
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in spans {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            Some(_) | None => merged.push((start, end)),
        }
    }
    let mut out = PyStr::new();
    for (number, (start, end)) in merged.iter().enumerate() {
        if number > 0 {
            out.push(NEWLINE);
            out.push_str(PASSAGE_GAP);
            out.push(NEWLINE);
        }
        for (offset, line) in lines.get(*start..*end).unwrap_or(&[]).iter().enumerate() {
            if offset > 0 {
                out.push(NEWLINE);
            }
            for &point in line {
                out.push(point);
            }
        }
    }
    Ok(Passages { text: out, matches })
}

pub fn compact_text(text: &PyStr) -> PyStr {
    let points = text.to_code_points();
    let mut joined = Vec::with_capacity(points.len());
    for (index, line) in split_lines(&points).into_iter().enumerate() {
        if index > 0 {
            joined.push(NEWLINE);
        }
        joined.extend_from_slice(rstrip(line));
    }
    let mut squeezed = Vec::with_capacity(joined.len());
    let mut run = 0;
    for point in joined {
        if point == NEWLINE {
            run += 1;
            if run > 2 {
                continue;
            }
        } else {
            run = 0;
        }
        squeezed.push(point);
    }
    PyStr::from_code_points(strip(&squeezed).iter().copied())
}

pub fn content_window(text: &str, start: usize, limit: usize) -> ContentWindow {
    let encoded = text.as_bytes();
    let total = encoded.len();
    let mut begin = start.min(total);
    while encoded
        .get(begin)
        .is_some_and(|&byte| byte & CONTINUATION_MASK == CONTINUATION)
    {
        begin += 1;
    }
    let rest = text.get(begin..).unwrap_or("");
    let content = if rest.len() <= limit {
        rest
    } else {
        let mut end = limit;
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = rest.get(..end).unwrap_or("");
        match prefix.rfind('\n') {
            Some(newline) => prefix.get(..=newline).unwrap_or(""),
            None => prefix,
        }
    };
    ContentWindow {
        content: content.to_owned(),
        start: begin,
        end: begin + content.len(),
        total_bytes: total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, pattern: &str, context_lines: usize) -> (String, usize) {
        let passages = find_passages(&PyStr::from(text), pattern, context_lines).unwrap();
        (passages.text.to_string_lossy(), passages.matches)
    }

    #[test]
    fn a_passage_carries_the_nearest_heading_above_it() {
        for (text, context_lines, expected, matches) in [
            ("hit\n# A\nx\ny", 0, "hit", 1),
            ("# A\nx\n# B\ny\nhit", 0, "# B\n…\nhit", 1),
            ("# A\nx\nhit\n# B\ny\nhit", 0, "# A\n…\nhit\n# B\n…\nhit", 2),
            ("# A\nx\n#\ny\nhit", 0, "#\n…\nhit", 1),
            ("# A\nx\n  # B\ny\nhit", 0, "# A\n…\nhit", 1),
            ("# A\nx\n# hit", 0, "# hit", 1),
            ("# A\nhit", 1, "# A\nhit", 1),
            ("# A\nx\ny\nhit\nz", 1, "# A\n…\ny\nhit\nz", 1),
            ("# A\nx\nhit\nhit", 0, "# A\n…\nhit\nhit", 2),
            ("x\nhit\ny", 0, "hit", 1),
            ("# A\nx", 0, "", 0),
            ("", 0, "", 0),
        ] {
            assert_eq!(
                (expected.to_owned(), matches),
                found(text, "hit", context_lines),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_long_page_without_headings_is_searched_in_one_pass() {
        let lines = 100_000;
        let page = vec!["hit"; lines].join("\n");
        assert_eq!((page.clone(), lines), found(&page, "hit", 2));
    }
}
