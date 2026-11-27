use std::cmp::Ordering;

use crate::python_tables::{DECIMAL, SPACE};
#[cfg(feature = "fetch")]
use crate::python_tables::{IGNORECASE, WORD};

fn in_ranges(ranges: &[(u32, u32)], point: u32) -> bool {
    ranges
        .binary_search_by(|&(first, last)| {
            if last < point {
                Ordering::Less
            } else if first > point {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

pub(crate) fn is_space(character: char) -> bool {
    in_ranges(SPACE, u32::from(character))
}

#[cfg(feature = "fetch")]
pub(crate) fn is_word(character: char) -> bool {
    in_ranges(WORD, u32::from(character))
}

pub(crate) fn decimal_value(character: char) -> Option<u8> {
    let point = u32::from(character);
    let index = DECIMAL
        .binary_search_by(|&(first, last, _)| {
            if last < point {
                Ordering::Less
            } else if first > point {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .ok()?;
    let &(first, _, value) = DECIMAL.get(index)?;
    u8::try_from(value + (point - first)).ok()
}

pub(crate) fn is_decimal(character: char) -> bool {
    decimal_value(character).is_some()
}

#[cfg(feature = "fetch")]
pub(crate) fn matches_ignoring_case(letter: char, character: char) -> bool {
    IGNORECASE
        .iter()
        .find(|(candidate, _)| *candidate == letter)
        .is_some_and(|(_, points)| points.contains(&u32::from(character)))
}

#[cfg(feature = "fetch")]
pub(crate) fn split(text: &str) -> Vec<&str> {
    text.split(is_space)
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(feature = "fetch")]
pub(crate) fn normalise_spaces(text: &str) -> String {
    split(text).join(" ")
}

pub(crate) fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub(crate) fn is_digit_text(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_decimal)
}

pub(crate) fn decimal_digits(text: &str) -> Option<String> {
    let digits: Option<String> = text
        .chars()
        .map(|character| decimal_value(character).map(|value| char::from(b'0' + value)))
        .collect();
    let digits = digits?;
    let trimmed = digits.trim_start_matches('0');
    Some(if trimmed.is_empty() {
        "0".to_owned()
    } else {
        trimmed.to_owned()
    })
}

pub(crate) fn compare_decimal(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

#[cfg(all(test, feature = "fetch"))]
mod tests {
    use super::{
        compare_decimal, decimal_digits, is_space, is_word, matches_ignoring_case,
        normalise_spaces, strip,
    };
    use std::cmp::Ordering;

    #[test]
    fn python_whitespace_includes_the_information_separators() {
        assert!(is_space('\u{1c}'));
        assert!(is_space('\u{85}'));
        assert!(!is_space('\u{200b}'));
        assert_eq!("a b c", normalise_spaces("\u{a0}a\u{1f}b \u{2003} c\n"));
        assert_eq!("159", strip(" \u{1c}159\u{3000}"));
    }

    #[test]
    fn python_words_exclude_combining_marks() {
        assert!(is_word('_'));
        assert!(is_word('\u{e9}'));
        assert!(!is_word('\u{301}'));
    }

    #[test]
    fn unicode_digits_have_their_values() {
        assert_eq!(
            Some("159".to_owned()),
            decimal_digits("\u{661}\u{665}\u{669}")
        );
        assert_eq!(Some("0".to_owned()), decimal_digits("000"));
        assert_eq!(None, decimal_digits("1x"));
        assert_eq!(Ordering::Less, compare_decimal("99", "100"));
    }

    #[test]
    fn ignoring_case_follows_python() {
        assert!(matches_ignoring_case('i', '\u{131}'));
        assert!(matches_ignoring_case('i', '\u{130}'));
        assert!(matches_ignoring_case('s', '\u{17f}'));
        assert!(matches_ignoring_case('k', '\u{212a}'));
        assert!(!matches_ignoring_case('i', 'j'));
    }
}
