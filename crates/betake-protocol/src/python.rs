use std::fmt::Write as _;

use unicode_general_category::{GeneralCategory, get_general_category};

use crate::value::JsonString;

fn category(code_point: u32) -> GeneralCategory {
    char::from_u32(code_point).map_or(GeneralCategory::Surrogate, get_general_category)
}

pub(crate) fn is_printable(code_point: u32) -> bool {
    code_point == u32::from(' ')
        || !matches!(
            category(code_point),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::Surrogate
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

pub(crate) fn is_space(code_point: u32) -> bool {
    matches!(
        code_point,
        0x09..=0x0d
            | 0x1c..=0x20
            | 0x85
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
    )
}

pub(crate) fn decimal_value(code_point: u32) -> Option<u32> {
    let is_decimal = |point: u32| category(point) == GeneralCategory::DecimalNumber;
    if !is_decimal(code_point) {
        return None;
    }
    let first = (0..code_point)
        .rev()
        .take_while(|point| is_decimal(*point))
        .last()
        .unwrap_or(code_point);
    Some((code_point - first) % 10)
}

pub(crate) fn repr(text: &JsonString) -> String {
    let points: Vec<u32> = text.code_points().collect();
    let has = |wanted: char| points.contains(&u32::from(wanted));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for point in points {
        match char::from_u32(point) {
            Some(letter) if letter == quote || letter == '\\' => {
                out.push('\\');
                out.push(letter);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            Some(letter) if letter < ' ' || letter == '\x7f' => {
                let _ = write!(out, "\\x{point:02x}");
            }
            Some(letter) if letter.is_ascii() || is_printable(point) => out.push(letter),
            Some(_) | None if point <= 0xff => {
                let _ = write!(out, "\\x{point:02x}");
            }
            Some(_) | None if point <= 0xffff => {
                let _ = write!(out, "\\u{point:04x}");
            }
            Some(_) | None => {
                let _ = write!(out, "\\U{point:08x}");
            }
        }
    }
    out.push(quote);
    out
}

pub(crate) fn int_list(items: impl IntoIterator<Item = impl std::fmt::Display>) -> String {
    let items: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    format!("[{}]", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::{decimal_value, is_printable, repr};
    use crate::value::JsonString;

    #[test]
    fn repr_quotes_and_escapes_as_python_does() {
        let lone = JsonString::from_units(vec![0x61, 0xd800]);
        for (text, expected) in [
            (JsonString::from("control"), "'control'"),
            (JsonString::from("it's"), "\"it's\""),
            (JsonString::from("'\""), "'\\'\"'"),
            (
                JsonString::from("a\tb\n\u{7f}\u{1}é\u{a0}\u{200b}😀\u{e000}\u{10ffff}"),
                "'a\\tb\\n\\x7f\\x01é\\xa0\\u200b😀\\ue000\\U0010ffff'",
            ),
            (lone, "'a\\ud800'"),
        ] {
            assert_eq!(expected, repr(&text));
        }
    }

    #[test]
    fn printable_follows_python_categories() {
        assert!(is_printable(u32::from(' ')));
        assert!(!is_printable(0x3000));
        assert!(!is_printable(0xdc80));
        assert!(is_printable(u32::from('é')));
    }

    #[test]
    fn decimal_digits_count_from_their_run() {
        assert_eq!(Some(3), decimal_value(0x0663));
        assert_eq!(Some(7), decimal_value(0x1d7d5));
        assert_eq!(None, decimal_value(u32::from('a')));
    }
}
