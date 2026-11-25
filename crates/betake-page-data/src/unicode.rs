use std::cmp::Ordering;

use crate::unicode_tables::{
    ALNUM, CASEFOLD, DECIMAL, EXTRA_CASES, NETLOC_BREAKERS, PRINTABLE, SIMPLE_LOWER, SPACE,
    SRE_CASED, SRE_UPPER, XID_CONTINUE, XID_START,
};

fn in_ranges(table: &[(u32, u32)], point: u32) -> bool {
    table
        .binary_search_by(|&(start, end)| {
            if end < point {
                Ordering::Less
            } else if start > point {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

fn mapped(table: &[(u32, u32, u32, i32)], point: u32) -> u32 {
    let found = table.binary_search_by(|&(start, end, _, _)| {
        if end < point {
            Ordering::Less
        } else if start > point {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    });
    match found.ok().and_then(|index| table.get(index)) {
        Some(&(start, _, step, delta)) if (point - start).is_multiple_of(step) => {
            point.saturating_add_signed(delta)
        }
        Some(_) | None => point,
    }
}

fn expansion(table: &'static [(u32, &'static [u32])], point: u32) -> Option<&'static [u32]> {
    table
        .binary_search_by_key(&point, |&(key, _)| key)
        .ok()
        .and_then(|index| table.get(index))
        .map(|&(_, expanded)| expanded)
}

pub(crate) fn is_alnum(point: u32) -> bool {
    in_ranges(ALNUM, point)
}

pub(crate) fn is_decimal(point: u32) -> bool {
    in_ranges(DECIMAL, point)
}

pub(crate) fn is_space(point: u32) -> bool {
    in_ranges(SPACE, point)
}

pub(crate) fn is_printable(point: u32) -> bool {
    in_ranges(PRINTABLE, point)
}

pub(crate) fn is_xid_start(point: u32) -> bool {
    in_ranges(XID_START, point)
}

pub(crate) fn is_xid_continue(point: u32) -> bool {
    in_ranges(XID_CONTINUE, point)
}

pub(crate) fn is_word(point: u32) -> bool {
    point == u32::from(b'_') || is_alnum(point)
}

pub(crate) fn sre_is_cased(point: u32) -> bool {
    in_ranges(SRE_CASED, point)
}

pub(crate) fn sre_lower(point: u32) -> u32 {
    mapped(SIMPLE_LOWER, point)
}

pub(crate) fn sre_upper(point: u32) -> u32 {
    mapped(SRE_UPPER, point)
}

pub(crate) fn extra_cases(point: u32) -> &'static [u32] {
    expansion(EXTRA_CASES, point).unwrap_or(&[])
}

pub(crate) fn casefold_into(point: u32, out: &mut Vec<u32>) {
    match expansion(CASEFOLD, point) {
        Some(folded) => out.extend_from_slice(folded),
        None => out.push(sre_lower(point)),
    }
}

pub(crate) fn casefold(points: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(points.len());
    for &point in points {
        casefold_into(point, &mut out);
    }
    out
}

pub(crate) fn is_netloc_breaker(point: u32) -> bool {
    NETLOC_BREAKERS.binary_search(&point).is_ok()
}

pub(crate) fn is_line_boundary(point: u32) -> bool {
    matches!(
        point,
        0x0A | 0x0B | 0x0C | 0x0D | 0x1C | 0x1D | 0x1E | 0x85 | 0x2028 | 0x2029
    )
}

pub(crate) fn split_lines(points: &[u32]) -> Vec<&[u32]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while let Some(&point) = points.get(index) {
        if is_line_boundary(point) {
            lines.push(points.get(start..index).unwrap_or(&[]));
            index += 1;
            if point == 0x0D && points.get(index) == Some(&0x0A) {
                index += 1;
            }
            start = index;
        } else {
            index += 1;
        }
    }
    if start < points.len() {
        lines.push(points.get(start..).unwrap_or(&[]));
    }
    lines
}

pub(crate) fn strip(points: &[u32]) -> &[u32] {
    let start = points
        .iter()
        .position(|&point| !is_space(point))
        .unwrap_or(points.len());
    let end = points
        .iter()
        .rposition(|&point| !is_space(point))
        .map_or(start, |last| last + 1);
    points.get(start..end).unwrap_or(&[])
}

pub(crate) fn strip_str(text: &str) -> &str {
    text.trim_matches(|character: char| is_space(u32::from(character)))
}

pub(crate) fn rstrip(points: &[u32]) -> &[u32] {
    let end = points
        .iter()
        .rposition(|&point| !is_space(point))
        .map_or(0, |last| last + 1);
    points.get(..end).unwrap_or(&[])
}

pub(crate) fn contains(haystack: &[u32], needle: &[u32]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::{casefold, split_lines, sre_lower, sre_upper, strip};

    #[test]
    fn case_tables_follow_sre() {
        assert_eq!(0x6B, sre_lower(0x212A));
        assert_eq!(0x39C, sre_upper(0xB5));
        assert_eq!(0x53, sre_upper(0xDF));
        assert_eq!(vec![0x73, 0x73], casefold(&[0xDF]));
        assert_eq!(vec![0x10428], casefold(&[0x10400]));
    }

    #[test]
    fn lines_split_and_strip_like_python() {
        let text: Vec<u32> = "a\r\nb\u{85}\u{1c} c ".chars().map(u32::from).collect();
        let lines: Vec<Vec<u32>> = split_lines(&text)
            .into_iter()
            .map(<[u32]>::to_vec)
            .collect();
        assert_eq!(
            vec![vec![0x61], vec![0x62], vec![], vec![0x20, 0x63, 0x20]],
            lines
        );
        assert_eq!(&[0x63], strip(&[0x1F, 0x63, 0xA0]));
    }
}
