use std::cmp::Ordering;
use std::collections::HashMap;
use std::num::NonZeroUsize;

use crate::bounds::{FIND_TEXT_CONTEXT_CHARS, HARD_OUTPUT_BYTES, text_excerpt};
use crate::difflib::similarity;
use crate::error::ObservationError;
use crate::input::{ElementMatch, ElementTarget, LookupKind};
use crate::python::{Escape, casefold, json_quoted, split_join};
use crate::reference::{Ref, RefNumbers};
use crate::role::Role;
use crate::survey::ElementDescriptor;
use crate::table::{HeldRefs, LifecycleToken, ObservationKind, Observed, Prepared};

pub const NEAR_NAME_LIMIT: usize = 5;
pub const NEAR_NAME_RATIO: f64 = 0.6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedMatch {
    pub role: Role,
    pub name: Option<String>,
    pub target: Option<ElementTarget>,
    pub text: Option<String>,
    pub name_mismatch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedMatches(Vec<CheckedMatch>);

impl CheckedMatches {
    pub fn check(matches: Vec<ElementMatch>) -> Result<Self, ObservationError> {
        matches
            .into_iter()
            .map(|found| {
                Ok(CheckedMatch {
                    role: Role::new(found.role).ok_or(ObservationError::MalformedMatches)?,
                    name: found.name,
                    target: found.target,
                    text: found.text,
                    name_mismatch: found.name_mismatch,
                })
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn listed(&self) -> Vec<ElementTarget> {
        self.candidates()
            .map(|(target, _)| target.clone())
            .collect()
    }

    fn candidates(&self) -> impl Iterator<Item = (&ElementTarget, &CheckedMatch)> {
        self.0
            .iter()
            .filter(|found| !found.name_mismatch)
            .filter_map(|found| Some((found.target.as_ref()?, found)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindExtent {
    Limit(NonZeroUsize),
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindRequest {
    pub kind: LookupKind,
    pub query: String,
    pub name: Option<String>,
    pub extent: FindExtent,
    pub with_url: bool,
}

impl FindRequest {
    pub fn adapter_limit(&self) -> Option<usize> {
        match self.extent {
            FindExtent::Limit(limit) => Some(limit.get() + 1),
            FindExtent::Full => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Absent,
    Null,
    Value(String),
}

impl Cell {
    fn from_option(value: Option<String>) -> Self {
        value.map_or(Self::Null, Self::Value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundRow {
    pub reference: Ref,
    pub role: Role,
    pub name: Option<String>,
    pub text: Cell,
    pub url: Cell,
}

impl FoundRow {
    pub fn columns(&self) -> Vec<(&'static str, Option<String>)> {
        let mut columns = vec![
            ("ref", Some(self.reference.to_string())),
            ("role", Some(self.role.to_string())),
            ("name", self.name.clone()),
        ];
        for (key, cell) in [("text", &self.text), ("url", &self.url)] {
            match cell {
                Cell::Absent => {}
                Cell::Null => columns.push((key, None)),
                Cell::Value(value) => columns.push((key, Some(value.clone()))),
            }
        }
        columns
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub rows: Vec<FoundRow>,
    pub has_more: bool,
    pub near_names: Vec<String>,
}

impl Found {
    pub fn rows_json(&self) -> String {
        rows_json(&self.rows)
    }
}

impl Observed for Found {
    const KIND: ObservationKind = ObservationKind::Find;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFind {
    token: LifecycleToken,
    returned: Vec<(FoundRow, ElementTarget)>,
    has_more: bool,
    near_names: Vec<String>,
    with_url: bool,
    unique: HashMap<(Role, Option<String>), bool>,
}

pub fn prepare_find(
    token: LifecycleToken,
    matches: &CheckedMatches,
    held: &HeldRefs,
    numbers: &mut RefNumbers,
    request: &FindRequest,
) -> PendingFind {
    let mut candidates: Vec<(FoundRow, ElementTarget)> = Vec::new();
    for (index, (target, found)) in matches.candidates().enumerate() {
        let text = match request.kind {
            LookupKind::Text => Cell::from_option(
                found
                    .text
                    .as_deref()
                    .map(|text| text_excerpt(text, &request.query, FIND_TEXT_CONTEXT_CHARS)),
            ),
            LookupKind::Role | LookupKind::Label => Cell::Absent,
        };
        let row = FoundRow {
            reference: held.get(index).unwrap_or_else(|| numbers.reserve()),
            role: found.role.clone(),
            name: found.name.clone(),
            text,
            url: Cell::Absent,
        };
        candidates.push((row, target.clone()));
    }
    let near = match &request.name {
        Some(name) if candidates.is_empty() => near_names(
            name,
            matches
                .0
                .iter()
                .filter(|found| found.name_mismatch)
                .filter_map(|found| found.name.as_deref()),
            NEAR_NAME_LIMIT,
        ),
        Some(_) | None => Vec::new(),
    };
    let mut identities: HashMap<(Role, Option<String>), usize> = HashMap::new();
    for (row, _) in &candidates {
        *identities
            .entry((row.role.clone(), row.name.clone()))
            .or_default() += 1;
    }
    let has_more = match request.extent {
        FindExtent::Limit(limit) => candidates.len() > limit.get(),
        FindExtent::Full => false,
    };
    if let FindExtent::Limit(limit) = request.extent {
        candidates.truncate(limit.get());
    }
    PendingFind {
        token,
        returned: candidates,
        has_more,
        near_names: near,
        with_url: request.with_url,
        unique: identities
            .into_iter()
            .map(|(identity, count)| (identity, !has_more && count == 1))
            .collect(),
    }
}

impl PendingFind {
    pub fn url_targets(&self) -> Vec<&ElementTarget> {
        if self.with_url {
            self.returned.iter().map(|(_, target)| target).collect()
        } else {
            Vec::new()
        }
    }

    pub fn finish(self, urls: Vec<Option<String>>) -> Result<Prepared<Found>, ObservationError> {
        let mut returned = self.returned;
        if self.with_url {
            if urls.len() != returned.len() {
                return Err(ObservationError::MalformedMatches);
            }
            for ((row, _), url) in returned.iter_mut().zip(urls) {
                row.url = Cell::from_option(url);
            }
        }
        let (rows, targets): (Vec<FoundRow>, Vec<ElementTarget>) = returned.into_iter().unzip();
        if rows_json(&rows).len() > HARD_OUTPUT_BYTES {
            return Err(ObservationError::OutputTooLarge);
        }
        let refs = rows.iter().map(|row| row.reference).zip(targets).collect();
        let descriptors = rows
            .iter()
            .map(|row| {
                let unique = self
                    .unique
                    .get(&(row.role.clone(), row.name.clone()))
                    .copied()
                    .unwrap_or(false);
                (
                    row.reference,
                    ElementDescriptor {
                        role: row.role.clone(),
                        name: row.name.clone(),
                        path: None,
                        unique,
                    },
                )
            })
            .collect();
        let view = Found {
            rows,
            has_more: self.has_more,
            near_names: self.near_names,
        };
        Ok(Prepared::new(self.token, refs, descriptors, view))
    }
}

pub fn rows_json(rows: &[FoundRow]) -> String {
    let objects: Vec<String> = rows
        .iter()
        .map(|row| {
            let fields: Vec<String> = row
                .columns()
                .into_iter()
                .map(|(key, value)| {
                    let value = value.map_or_else(
                        || "null".to_owned(),
                        |value| json_quoted(&value, Escape::NonAscii),
                    );
                    format!("\"{key}\":{value}")
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        })
        .collect();
    format!("[{}]", objects.join(","))
}

pub fn near_names<'a>(
    wanted: &str,
    names: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<String> {
    let folded = casefold(&split_join(wanted));
    if folded.is_empty() {
        return Vec::new();
    }
    let folded_chars: Vec<char> = folded.chars().collect();
    let mut ranked: Vec<(&str, bool, f64)> = Vec::new();
    for name in names {
        let candidate = casefold(&split_join(name));
        if candidate.is_empty() || ranked.iter().any(|&(seen, _, _)| seen == name) {
            continue;
        }
        let contained = candidate.contains(&folded)
            || format!(" {folded} ").contains(&format!(" {candidate} "));
        let candidate_chars: Vec<char> = candidate.chars().collect();
        let ratio = similarity(&folded_chars, &candidate_chars);
        if contained || ratio >= NEAR_NAME_RATIO {
            ranked.push((name, contained, ratio));
        }
    }
    ranked.sort_by(|first, second| {
        second
            .1
            .cmp(&first.1)
            .then_with(|| second.2.partial_cmp(&first.2).unwrap_or(Ordering::Equal))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(name, _, _)| name.to_owned())
        .collect()
}

pub fn collect_find_matches(matches: &[ElementMatch], limit: Option<usize>) -> &[ElementMatch] {
    collect_addressable(matches, limit, |found| found.target.is_some())
}

pub fn collect_addressable<T>(
    matches: &[T],
    limit: Option<usize>,
    addressable_match: impl Fn(&T) -> bool,
) -> &[T] {
    let Some(limit) = limit else {
        return matches;
    };
    let mut addressable = 0;
    for (index, found) in matches.iter().enumerate() {
        if addressable_match(found) {
            addressable += 1;
            if addressable == limit {
                return matches.get(..=index).unwrap_or(matches);
            }
        }
    }
    matches
}
