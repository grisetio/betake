use std::collections::{BTreeMap, BTreeSet};

use crate::text::{lines, repr};

pub const INDEX_PATH: &str = "docs/research/README.md";
const RESEARCH_PREFIX: &str = "docs/research/";
const HEADER: [&str; 4] = ["Date", "Report", "Status", "Finding"];
const CURRENT: &str = "current";
const HISTORICAL: &str = "historical";
const SUPERSEDED_PREFIX: &str = "superseded by ";

pub fn research_reports<'a>(tracked: impl IntoIterator<Item = &'a String>) -> BTreeSet<String> {
    tracked
        .into_iter()
        .filter(|name| name.ends_with(".md") && *name != INDEX_PATH)
        .filter_map(|name| name.strip_prefix(RESEARCH_PREFIX))
        .map(str::to_owned)
        .collect()
}

fn is_separator(cell: &str) -> bool {
    let inner = cell.strip_prefix(':').unwrap_or(cell);
    let inner = inner.strip_suffix(':').unwrap_or(inner);
    inner.len() >= 3 && inner.chars().all(|character| character == '-')
}

fn table_rows(text: &str) -> Vec<(usize, Vec<&str>)> {
    let mut rows = Vec::new();
    for (index, line) in lines(text).into_iter().enumerate() {
        let stripped = line.trim();
        if !stripped.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = stripped
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if cells == HEADER || cells.iter().all(|cell| is_separator(cell)) {
            continue;
        }
        rows.push((index + 1, cells));
    }
    rows
}

fn linked_report(cell: &str) -> Option<&str> {
    let inside = cell.strip_prefix('[')?.strip_suffix(')')?;
    let (label, target) = inside.split_once("](")?;
    let valid = !label.is_empty()
        && !label.contains(']')
        && !target.is_empty()
        && !target.contains(|character: char| character == ')' || character.is_whitespace());
    (valid && label == target).then_some(target)
}

fn is_leap(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn is_date(cell: &str) -> bool {
    let parts: Vec<&str> = cell.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let digits =
        |part: &str, width: usize| part.len() == width && part.chars().all(|c| c.is_ascii_digit());
    if !digits(year, 4) || !digits(month, 2) || !digits(day, 2) {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=last).contains(&day)
}

fn date_problem(cell: &str) -> Option<String> {
    (!is_date(cell)).then(|| format!("{} is not a YYYY-MM-DD date", repr(cell)))
}

fn status_problem(cell: &str, report: &str, reports: &BTreeSet<String>) -> Option<String> {
    if cell == CURRENT || cell == HISTORICAL {
        return None;
    }
    let Some(rest) = cell.strip_prefix(SUPERSEDED_PREFIX) else {
        return Some(format!(
            "{} is not {CURRENT}, {HISTORICAL}, or {SUPERSEDED_PREFIX}<report>",
            repr(cell)
        ));
    };
    let Some(successor) = linked_report(rest) else {
        return Some(format!(
            "{} does not link the report that supersedes it",
            repr(cell)
        ));
    };
    if successor == report {
        return Some(format!("{report} supersedes itself"));
    }
    if !reports.contains(successor) {
        return Some(format!(
            "{report} is superseded by {successor}, which does not exist"
        ));
    }
    None
}

pub fn index_problems(text: &str, reports: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    let mut indexed: BTreeMap<String, usize> = BTreeMap::new();
    for (number, cells) in table_rows(text) {
        let [when, report_cell, status, finding] = cells.as_slice() else {
            problems.push(format!(
                "line {number}: {} cells, not {}",
                cells.len(),
                HEADER.len()
            ));
            continue;
        };
        let Some(report) = linked_report(report_cell) else {
            problems.push(format!(
                "line {number}: {} does not link a report",
                repr(report_cell)
            ));
            continue;
        };
        *indexed.entry(report.to_owned()).or_default() += 1;
        let found = [
            (!reports.contains(report)).then(|| format!("{report} does not exist")),
            date_problem(when),
            status_problem(status, report, reports),
            finding
                .is_empty()
                .then(|| format!("{report} has no finding")),
        ];
        problems.extend(
            found
                .into_iter()
                .flatten()
                .map(|problem| format!("line {number}: {problem}")),
        );
    }
    problems.extend(
        indexed
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(report, count)| format!("{report} is indexed {count} times")),
    );
    problems.extend(
        reports
            .iter()
            .filter(|report| !indexed.contains_key(*report))
            .map(|report| format!("{report} is missing from the index")),
    );
    problems
}
