use std::collections::{HashMap, HashSet};

use betake_observation::{AriaRole, LookupKind, collect_addressable};

pub trait Candidate {
    type Target: Clone;

    fn role(&self) -> &str;
    fn name(&self) -> Option<&str>;
    fn value(&self) -> Option<&str>;
    fn children(&self) -> &[usize];
    fn reference(&self) -> Option<&Self::Target>;
    fn choice(&self) -> Option<&Self::Target>;
    fn content_named(&self) -> bool;
    fn hit(&self) -> Option<bool>;
    fn take_content_name(&mut self);
}

#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    pub kind: LookupKind,
    pub role: &'a str,
    pub query: &'a str,
    pub name: Option<&'a str>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match<T> {
    pub role: String,
    pub name: Option<String>,
    pub target: Option<T>,
    pub text: Option<String>,
    pub name_mismatch: bool,
}

impl<T> Match<T> {
    fn without_target(role: &str, name: Option<&str>, name_mismatch: bool) -> Self {
        Self {
            role: role.to_owned(),
            name: name.map(str::to_owned),
            target: None,
            text: None,
            name_mismatch,
        }
    }
}

fn candidate(kind: LookupKind, wanted_role: &str, entry: &impl Candidate) -> bool {
    match kind {
        LookupKind::Role => entry.role() == wanted_role,
        LookupKind::Label => AriaRole::parse(entry.role()).is_some_and(AriaRole::labels_a_control),
        LookupKind::Text => true,
    }
}

fn named(entry: &impl Candidate, wanted_name: Option<&str>) -> bool {
    match (wanted_name, entry.name()) {
        (None, _) => true,
        (Some(wanted), Some(name)) => name.to_lowercase() == wanted,
        (Some(_), None) => false,
    }
}

fn entry_text<E: Candidate>(entries: &[E], index: usize) -> Option<String> {
    enum Pending<'a> {
        Entry(usize),
        Name(&'a str),
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut pending = vec![Pending::Entry(index)];
    while let Some(item) = pending.pop() {
        let entry = match item {
            Pending::Name(name) => {
                parts.push(name);
                continue;
            }
            Pending::Entry(index) => match entries.get(index) {
                Some(entry) => entry,
                None => continue,
            },
        };
        if let Some(value) = entry.value() {
            parts.push(value);
        }
        for child in entry.children().iter().rev() {
            match entries.get(*child) {
                Some(found) if found.role() != "text" && found.name().is_some() => {
                    pending.push(Pending::Name(found.name().unwrap_or_default()));
                }
                Some(_) | None => pending.push(Pending::Entry(*child)),
            }
        }
    }
    if parts.is_empty() {
        return entries
            .get(index)
            .and_then(|entry| entry.name().map(str::to_owned));
    }
    Some(parts.join(" "))
}

fn contains_text<E: Candidate>(entries: &[E], entry: &E, query: &str) -> bool {
    entry.name().is_some_and(|name| name.contains(query))
        || entry.value().is_some_and(|value| value.contains(query))
        || entry.children().iter().any(|child| {
            entries.get(*child).is_some_and(|child| {
                child.role() == "text" && child.value().is_some_and(|value| value.contains(query))
            })
        })
}

pub fn find_matches<E: Candidate>(
    entries: &mut [E],
    ordered: &[usize],
    wanted: &Wanted<'_>,
) -> Vec<Match<E::Target>> {
    let kind = wanted.kind;
    let chosen: Vec<usize> = ordered
        .iter()
        .copied()
        .filter(|index| {
            entries
                .get(*index)
                .is_some_and(|entry| candidate(kind, wanted.role, entry))
        })
        .collect();
    let mut resolved: HashMap<usize, E::Target> = HashMap::new();
    for index in &chosen {
        let Some(entry) = entries.get(*index) else {
            continue;
        };
        if let Some(reference) = entry.reference() {
            if kind != LookupKind::Role
                || wanted.name.is_none()
                || entry.name().is_none()
                || named(entry, wanted.name)
            {
                resolved.insert(*index, reference.clone());
            }
        } else if let Some(choice) = entry.choice()
            && kind != LookupKind::Text
        {
            resolved.insert(*index, choice.clone());
        }
    }
    if kind == LookupKind::Role {
        for index in &chosen {
            if let Some(entry) = entries.get_mut(*index)
                && entry.content_named()
                && resolved.contains_key(index)
            {
                entry.take_content_name();
            }
        }
    }
    let mut mismatched = Vec::new();
    let mut matched = HashSet::new();
    for index in &chosen {
        let Some(entry) = entries.get(*index) else {
            continue;
        };
        if kind != LookupKind::Role || named(entry, wanted.name) {
            matched.insert(*index);
        } else {
            mismatched.push(*index);
        }
    }
    let located: HashMap<usize, E::Target> = chosen
        .iter()
        .filter(|index| matched.contains(*index))
        .filter(|index| {
            entries
                .get(**index)
                .is_some_and(|entry| entry.hit() == Some(true))
        })
        .filter_map(|index| resolved.get(index).map(|target| (*index, target.clone())))
        .collect();
    if kind != LookupKind::Role {
        for index in &chosen {
            if let Some(entry) = entries.get_mut(*index)
                && entry.content_named()
                && entry.reference().is_some()
                && located.contains_key(index)
            {
                entry.take_content_name();
            }
        }
    }
    let mut found = Vec::new();
    for index in &chosen {
        if !matched.contains(index) {
            continue;
        }
        let Some(entry) = entries.get(*index) else {
            continue;
        };
        if let Some(target) = located.get(index) {
            found.push(Match {
                role: entry.role().to_owned(),
                name: entry.name().map(str::to_owned),
                target: Some(target.clone()),
                text: if kind == LookupKind::Text {
                    entry_text(entries, *index)
                } else {
                    None
                },
                name_mismatch: false,
            });
        } else if kind == LookupKind::Role
            || (kind == LookupKind::Label && entry.name() == Some(wanted.query))
            || (kind == LookupKind::Text && contains_text(entries, entry, wanted.query))
        {
            found.push(Match::without_target(entry.role(), entry.name(), false));
        }
    }
    if !found.iter().any(|item| item.target.is_some()) {
        found.extend(
            mismatched
                .iter()
                .filter_map(|index| entries.get(*index))
                .map(|entry| Match::without_target(entry.role(), entry.name(), true)),
        );
    }
    let kept = collect_addressable(&found, wanted.limit, |item| item.target.is_some()).len();
    found.truncate(kept);
    found
}

#[cfg(test)]
mod tests {
    use betake_observation::LookupKind;

    use super::{Candidate, Wanted, find_matches};

    struct Entry {
        role: &'static str,
        name: Option<&'static str>,
        reference: Option<u32>,
        hit: bool,
    }

    impl Candidate for Entry {
        type Target = u32;

        fn role(&self) -> &str {
            self.role
        }

        fn name(&self) -> Option<&str> {
            self.name
        }

        fn value(&self) -> Option<&str> {
            None
        }

        fn children(&self) -> &[usize] {
            &[]
        }

        fn reference(&self) -> Option<&u32> {
            self.reference.as_ref()
        }

        fn choice(&self) -> Option<&u32> {
            None
        }

        fn content_named(&self) -> bool {
            false
        }

        fn hit(&self) -> Option<bool> {
            Some(self.hit)
        }

        fn take_content_name(&mut self) {}
    }

    fn button(name: &'static str, reference: Option<u32>, hit: bool) -> Entry {
        Entry {
            role: "button",
            name: Some(name),
            reference,
            hit,
        }
    }

    #[test]
    fn the_limit_counts_only_matches_with_a_target() {
        let mut entries = vec![
            button("Covered", Some(1), false),
            button("First", Some(2), true),
            button("Unaddressed", None, true),
            button("Second", Some(3), true),
            button("Third", Some(4), true),
        ];
        let wanted = Wanted {
            kind: LookupKind::Role,
            role: "button",
            query: "button",
            name: None,
            limit: Some(2),
        };
        let found = find_matches(&mut entries, &[0, 1, 2, 3, 4], &wanted);
        let targets: Vec<Option<u32>> = found.iter().map(|item| item.target).collect();
        assert_eq!(vec![None, Some(2), None, Some(3)], targets);
    }

    #[test]
    fn a_role_search_by_name_offers_the_mismatched_names_when_nothing_matches() {
        let mut entries = vec![button("Send", Some(1), true), button("Save", Some(2), true)];
        let wanted = Wanted {
            kind: LookupKind::Role,
            role: "button",
            query: "button",
            name: Some("submit"),
            limit: None,
        };
        let found = find_matches(&mut entries, &[0, 1], &wanted);
        let offered: Vec<(Option<&str>, bool)> = found
            .iter()
            .map(|item| (item.name.as_deref(), item.name_mismatch))
            .collect();
        assert_eq!(vec![(Some("Send"), true), (Some("Save"), true)], offered);
    }
}
