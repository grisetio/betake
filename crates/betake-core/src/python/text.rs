use super::tables;

const CAPITAL_SIGMA: char = '\u{3a3}';
const SMALL_SIGMA: char = '\u{3c3}';
const FINAL_SIGMA: char = '\u{3c2}';
const CAPITAL_I_WITH_DOT: char = '\u{130}';
const COMBINING_DOT_ABOVE: char = '\u{307}';

fn in_ranges(ranges: &[(u32, u32)], point: u32) -> bool {
    let after = ranges.partition_point(|&(start, _)| start <= point);
    after
        .checked_sub(1)
        .and_then(|index| ranges.get(index))
        .is_some_and(|&(_, end)| point <= end)
}

pub fn is_space(character: char) -> bool {
    tables::SPACE.binary_search(&u32::from(character)).is_ok()
}

pub fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(is_space).filter(|word| !word.is_empty())
}

pub fn join_words(text: &str) -> String {
    split(text).collect::<Vec<_>>().join(" ")
}

pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub fn rstrip(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

pub fn prefix(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .and_then(|(index, _)| text.get(..index))
        .unwrap_or(text)
}

pub fn suffix_from(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .and_then(|(index, _)| text.get(index..))
        .unwrap_or("")
}

pub fn is_cased(character: char) -> bool {
    in_ranges(tables::CASED, u32::from(character))
}

pub fn is_case_ignorable(character: char) -> bool {
    in_ranges(tables::CASE_IGNORABLE, u32::from(character))
}

pub fn is_printable(point: u32) -> bool {
    !in_ranges(tables::NOT_PRINTABLE, point)
}

pub fn decimal_value(character: char) -> Option<u32> {
    let point = u32::from(character);
    let after = tables::DECIMAL_ZEROS.partition_point(|&zero| zero <= point);
    let zero = tables::DECIMAL_ZEROS.get(after.checked_sub(1)?)?;
    let value = point - zero;
    (value < 10).then_some(value)
}

fn lower_char(character: char) -> char {
    let point = u32::from(character);
    let after = tables::LOWER.partition_point(|&(start, ..)| start <= point);
    after
        .checked_sub(1)
        .and_then(|index| tables::LOWER.get(index))
        .filter(|&&(start, end, stride, _)| point <= end && (point - start) % stride == 0)
        .and_then(|&(_, _, _, delta)| point.checked_add_signed(delta))
        .and_then(char::from_u32)
        .unwrap_or(character)
}

fn sigma(before: &[char], after: &[char]) -> char {
    let preceded = before
        .iter()
        .rev()
        .find(|&&character| !is_case_ignorable(character))
        .is_some_and(|&character| is_cased(character));
    let followed = after
        .iter()
        .find(|&&character| !is_case_ignorable(character))
        .is_some_and(|&character| is_cased(character));
    if preceded && !followed {
        FINAL_SIGMA
    } else {
        SMALL_SIGMA
    }
}

pub fn lower(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut lowered = String::with_capacity(text.len());
    for (index, &character) in characters.iter().enumerate() {
        match character {
            CAPITAL_SIGMA => lowered.push(sigma(
                characters.get(..index).unwrap_or_default(),
                characters.get(index + 1..).unwrap_or_default(),
            )),
            CAPITAL_I_WITH_DOT => {
                lowered.push('i');
                lowered.push(COMBINING_DOT_ABOVE);
            }
            _ => lowered.push(lower_char(character)),
        }
    }
    lowered
}

pub fn ascii_fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii() {
            folded.push(character);
            continue;
        }
        let point = u32::from(character);
        let after = tables::ASCII_FOLD.partition_point(|&(start, ..)| start <= point);
        let Some(&(start, end, first)) = after
            .checked_sub(1)
            .and_then(|index| tables::ASCII_FOLD.get(index))
        else {
            continue;
        };
        if point > end {
            continue;
        }
        if start == end {
            folded.push_str(first);
        } else if let Some(shifted) = first
            .chars()
            .next()
            .and_then(|first| char::from_u32(u32::from(first) + (point - start)))
        {
            folded.push(shifted);
        }
    }
    folded
}

pub fn json_string(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len() + 2);
    encoded.push('"');
    for character in text.chars() {
        match character {
            '"' => encoded.push_str("\\\""),
            '\\' => encoded.push_str("\\\\"),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            '\u{8}' => encoded.push_str("\\b"),
            '\u{c}' => encoded.push_str("\\f"),
            '\u{0}'..='\u{1f}' => encoded.push_str(&format!("\\u{:04x}", u32::from(character))),
            _ => encoded.push(character),
        }
    }
    encoded.push('"');
    encoded
}
