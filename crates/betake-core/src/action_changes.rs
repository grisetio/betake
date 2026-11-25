use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::num::NonZeroUsize;

use betake_observation::{DescribedElement, Role};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity<'a> {
    pub role: &'a Role,
    pub name: Option<&'a str>,
}

impl<'a> Identity<'a> {
    pub fn of(element: &'a DescribedElement) -> Self {
        Self {
            role: &element.descriptor.role,
            name: element.descriptor.name.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change<'a> {
    pub element: &'a DescribedElement,
    pub among: NonZeroUsize,
    pub restored: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ElementDiff<'a> {
    pub appeared: Vec<Change<'a>>,
    pub disappeared: Vec<Change<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DiffError {
    #[error(
        "element {after} after the action was paired with element {before} before it, outside the elements observed"
    )]
    PairOutOfRange { after: usize, before: usize },
}

fn reportable_counts(elements: &[DescribedElement]) -> HashMap<Identity<'_>, usize> {
    let mut counts = HashMap::new();
    for element in elements.iter().filter(|element| element.reportable) {
        *counts.entry(Identity::of(element)).or_default() += 1;
    }
    counts
}

pub fn changed_identities<'a>(
    before: &'a [DescribedElement],
    after: &'a [DescribedElement],
) -> HashSet<Identity<'a>> {
    let before_counts = reportable_counts(before);
    let after_counts = reportable_counts(after);
    before_counts
        .keys()
        .chain(after_counts.keys())
        .filter(|identity| before_counts.get(identity) != after_counts.get(identity))
        .copied()
        .collect()
}

fn continues(before: &DescribedElement, after: &DescribedElement) -> bool {
    let (earlier, later) = (&before.descriptor.name, &after.descriptor.name);
    before.descriptor.role == after.descriptor.role
        && (earlier == later || earlier.is_none() || later.is_none())
}

fn restored(before: &DescribedElement, after: &DescribedElement) -> bool {
    before.descriptor.name.is_none() && after.descriptor.name.is_some()
}

fn unmatched<'a>(
    elements: &'a [DescribedElement],
    changed: &HashSet<Identity<'a>>,
    matched: &BTreeSet<usize>,
) -> HashMap<Identity<'a>, Vec<usize>> {
    let mut grouped: HashMap<Identity<'a>, Vec<usize>> = HashMap::new();
    for (index, element) in elements.iter().enumerate() {
        let identity = Identity::of(element);
        if element.reportable && changed.contains(&identity) && !matched.contains(&index) {
            grouped.entry(identity).or_default().push(index);
        }
    }
    grouped
}

fn among(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).unwrap_or(NonZeroUsize::MIN)
}

pub fn diff_elements<'a>(
    before: &'a [DescribedElement],
    after: &'a [DescribedElement],
    same: &BTreeMap<usize, usize>,
) -> Result<ElementDiff<'a>, DiffError> {
    let changed = changed_identities(before, after);
    let mut continued: BTreeMap<usize, usize> = BTreeMap::new();
    for (&index, &matched) in same {
        let (Some(earlier), Some(later)) = (before.get(matched), after.get(index)) else {
            return Err(DiffError::PairOutOfRange {
                after: index,
                before: matched,
            });
        };
        if continues(earlier, later) {
            continued.insert(index, matched);
        }
    }
    let kept: BTreeSet<usize> = continued.values().copied().collect();
    let arrived = unmatched(after, &changed, &continued.keys().copied().collect());
    let left = unmatched(before, &changed, &kept);
    let restored_at: BTreeSet<usize> = continued
        .iter()
        .filter(|&(&index, &matched)| {
            after[index].reportable && restored(&before[matched], &after[index])
        })
        .map(|(&index, _)| index)
        .collect();
    let mut appeared: BTreeMap<usize, NonZeroUsize> = restored_at
        .iter()
        .map(|&index| (index, NonZeroUsize::MIN))
        .collect();
    let mut disappeared: BTreeMap<usize, NonZeroUsize> = BTreeMap::new();
    for identity in &changed {
        let new = arrived.get(identity).map_or(&[][..], Vec::as_slice);
        let gone = left.get(identity).map_or(&[][..], Vec::as_slice);
        if gone.is_empty() {
            appeared.extend(new.iter().map(|&index| (index, NonZeroUsize::MIN)));
        } else if new.is_empty() {
            disappeared.extend(gone.iter().map(|&index| (index, NonZeroUsize::MIN)));
        } else if new.len() > gone.len() {
            let count = among(new.len());
            appeared.extend(new[gone.len()..].iter().map(|&index| (index, count)));
        } else if gone.len() > new.len() {
            let count = among(gone.len());
            disappeared.extend(gone[new.len()..].iter().map(|&index| (index, count)));
        }
    }
    Ok(ElementDiff {
        appeared: appeared
            .into_iter()
            .map(|(index, among)| Change {
                element: &after[index],
                among,
                restored: restored_at.contains(&index),
            })
            .collect(),
        disappeared: disappeared
            .into_iter()
            .map(|(index, among)| Change {
                element: &before[index],
                among,
                restored: false,
            })
            .collect(),
    })
}
