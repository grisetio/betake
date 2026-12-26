use betake_protocol::{Integer, Value};

use crate::pyre::{Compiled, PatternError, Regex, compile_ignoring_case};
use crate::text::PyStr;
use crate::unicode::{casefold, contains, rstrip, split_lines, strip};

pub const PASSAGE_GAP: &str = "…";
const NEWLINE: u32 = b'\n' as u32;
const HEADING: u32 = b'#' as u32;
const CONTINUATION_MASK: u8 = 0xC0;
const CONTINUATION: u8 = 0x80;
const HEADING_BYTES: usize = 120;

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    pub headings: Vec<String>,
    pub total: usize,
}

impl Outline {
    pub fn bytes(&self) -> usize {
        self.headings
            .iter()
            .map(|heading| line_bytes(heading))
            .sum()
    }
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

fn counts_any(raw: &Value, name: &str) -> bool {
    integer(raw, name).is_some_and(|count| !is_negative(count) && !is_zero(count))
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

fn line_bytes(line: &str) -> usize {
    line.len() + 1
}

fn heading_level(heading: &str) -> usize {
    heading.chars().take_while(|&mark| mark == '#').count()
}

fn clipped_heading(heading: String) -> String {
    if heading.len() <= HEADING_BYTES {
        return heading;
    }
    let kept = heading
        .get(..heading.floor_char_boundary(HEADING_BYTES))
        .unwrap_or("");
    format!("{}{PASSAGE_GAP}", kept.trim_end())
}

pub fn parse_outline(raw: &Value, name: &str, limit: usize) -> Outline {
    let Some(Value::Array(listed)) = field(raw, name) else {
        return Outline::default();
    };
    let mut headings: Vec<(usize, String)> = listed
        .iter()
        .filter_map(|heading| match heading {
            Value::String(text) => Some(clipped_heading(PyStr::from(text).to_string_lossy())),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_) => None,
        })
        .enumerate()
        .collect();
    let total = headings.len();
    headings.sort_by_key(|(_, heading)| heading_level(heading));
    let mut bytes = 0;
    let fitting = headings
        .iter()
        .take_while(|(_, heading)| {
            bytes += line_bytes(heading);
            bytes <= limit
        })
        .count();
    headings.truncate(fitting);
    headings.sort_unstable_by_key(|(position, _)| *position);
    Outline {
        headings: headings.into_iter().map(|(_, heading)| heading).collect(),
        total,
    }
}

pub fn page_text(text: &str, measured: &Value) -> Option<PageText> {
    let points: Vec<u32> = text.chars().map(u32::from).collect();
    if strip(&points).is_empty() {
        return Some(PageText::Empty);
    }
    let main = integer(measured, "main")?;
    if !is_true(measured, "complete") || counts_any(measured, "frames") {
        return None;
    }
    (counts_any(measured, "text") && is_zero(main)).then_some(PageText::ChromeOnly)
}

pub fn shows_main_text(measured: &Value) -> bool {
    counts_any(measured, "main")
}

pub fn shows_only_frames(measured: &Value) -> bool {
    counts_any(measured, "frames") && !shows_main_text(measured)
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

pub fn shared_limit(mut demands: Vec<usize>, budget: usize) -> usize {
    demands.sort_unstable();
    let mut left = budget;
    for (served, demand) in demands.iter().enumerate() {
        let share = left / (demands.len() - served);
        if *demand > share {
            return share;
        }
        left -= demand;
    }
    budget
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Object, Value};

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

    fn outline(headings: &[&str], limit: usize) -> Outline {
        let mut raw = Object::new();
        raw.insert(
            "headings",
            Value::Array(
                headings
                    .iter()
                    .map(|heading| Value::String((*heading).into()))
                    .collect(),
            ),
        );
        parse_outline(&Value::Object(raw), "headings", limit)
    }

    #[test]
    fn an_outline_that_fits_keeps_every_heading_in_page_order() {
        let kept = outline(&["## First", "### Detail", "# Title"], 1_000);

        assert_eq!(vec!["## First", "### Detail", "# Title"], kept.headings);
        assert_eq!(3, kept.total);
    }

    #[test]
    fn a_long_outline_drops_the_deepest_headings_first() {
        let kept = outline(&["# A", "### deep", "## B", "### deeper", "## C"], 14);

        assert_eq!(vec!["# A", "## B", "## C"], kept.headings);
        assert_eq!(5, kept.total);
        assert_eq!(14, kept.bytes());
    }

    #[test]
    fn a_long_heading_is_clipped_between_characters() {
        let kept = outline(&[&format!("# {}", "é".repeat(200))], 1_000);

        let [heading] = kept.headings.as_slice() else {
            panic!("one heading in {kept:?}");
        };
        assert_eq!(
            &format!("# {}{PASSAGE_GAP}", "é".repeat((HEADING_BYTES - 2) / 2)),
            heading
        );
    }

    #[test]
    fn a_page_that_lists_no_headings_has_an_empty_outline() {
        assert_eq!(
            Outline::default(),
            parse_outline(&Value::Null, "headings", 1_000)
        );
        assert_eq!(Outline::default(), outline(&[], 1_000));
    }

    #[test]
    fn pages_that_fit_the_budget_together_are_not_cut() {
        assert_eq!(24_000, shared_limit(vec![12_000, 12_000], 24_000));
        assert_eq!(24_000, shared_limit(Vec::new(), 24_000));
    }

    #[test]
    fn long_pages_split_what_short_pages_leave() {
        assert_eq!(3_000, shared_limit(vec![12_000; 8], 24_000));
        assert_eq!(
            11_000,
            shared_limit(vec![12_000, 1_500, 12_000, 500], 24_000)
        );
        assert_eq!(
            10_000,
            shared_limit(vec![12_000, 10_000, 4_000, 12_000], 34_000)
        );
    }
}
