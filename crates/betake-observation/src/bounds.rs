use crate::python::{ignorecase_eq, split_join};

pub const DEFAULT_CONTENT_BYTES: usize = 16_384;
pub const DEFAULT_LIST_ITEMS: usize = 100;
pub const FIND_TEXT_CONTEXT_CHARS: usize = 40;
pub const TEXT_CUT: &str = "\u{2026}";
pub const HARD_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    Preferred,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedText<'a> {
    pub content: &'a str,
    pub returned_bytes: usize,
    pub total_bytes: usize,
}

impl BoundedText<'_> {
    pub fn truncated(&self) -> bool {
        self.returned_bytes < self.total_bytes
    }
}

pub fn bound_text(text: &str, limit: usize, lines: Lines) -> BoundedText<'_> {
    let total_bytes = text.len();
    if total_bytes <= limit {
        return BoundedText {
            content: text,
            returned_bytes: total_bytes,
            total_bytes,
        };
    }
    let prefix = text.as_bytes().get(..limit).unwrap_or_default();
    let end = match (prefix.iter().rposition(|&byte| byte == b'\n'), lines) {
        (Some(line_end), _) => line_end + 1,
        (None, Lines::Preferred) => (0..=limit)
            .rev()
            .find(|&end| text.is_char_boundary(end))
            .unwrap_or(0),
        (None, Lines::Complete) => 0,
    };
    let content = text.get(..end).unwrap_or_default();
    BoundedText {
        content,
        returned_bytes: content.len(),
        total_bytes,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedItems {
    pub returned_items: usize,
    pub returned_bytes: usize,
    pub total_bytes: usize,
    pub total_items: usize,
}

impl BoundedItems {
    pub fn truncated(&self) -> bool {
        self.returned_items < self.total_items
    }
}

pub fn bound_items<T>(
    items: &[T],
    limit: usize,
    encoded_bytes: impl Fn(&[T]) -> usize,
) -> BoundedItems {
    let returned = items.get(..limit).unwrap_or(items);
    BoundedItems {
        returned_items: returned.len(),
        returned_bytes: encoded_bytes(returned),
        total_bytes: encoded_bytes(items),
        total_items: items.len(),
    }
}

pub fn text_excerpt(text: &str, query: &str, context: usize) -> String {
    let flat: Vec<char> = split_join(text).chars().collect();
    let needle: Vec<char> = split_join(query).chars().collect();
    let (at, end) = find(&flat, &needle, |a, b| a == b)
        .or_else(|| find(&flat, &needle, ignorecase_eq))
        .map_or((0, 0), |at| (at, at + needle.len()));
    let mut start = at.saturating_sub(context);
    let mut stop = flat.len().min(end + context);
    if start > 0 {
        start = (start..at)
            .find(|&index| is_space_char(&flat, index))
            .map_or(start, |space| space + 1);
    }
    if stop < flat.len() {
        stop = (end..stop)
            .rev()
            .find(|&index| is_space_char(&flat, index))
            .unwrap_or(stop);
    }
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push_str(TEXT_CUT);
    }
    excerpt.extend(flat.get(start..stop).unwrap_or_default());
    if stop < flat.len() {
        excerpt.push_str(TEXT_CUT);
    }
    excerpt
}

fn find(haystack: &[char], needle: &[char], same: impl Fn(char, char) -> bool) -> Option<usize> {
    (0..=haystack.len().checked_sub(needle.len())?).find(|&at| {
        haystack
            .get(at..at + needle.len())
            .is_some_and(|window| window.iter().zip(needle).all(|(&a, &b)| same(a, b)))
    })
}

fn is_space_char(flat: &[char], index: usize) -> bool {
    flat.get(index) == Some(&' ')
}
