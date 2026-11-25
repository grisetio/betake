use std::collections::{HashMap, HashSet};

use betake_adapter_protocol::types::{AdapterError, ElementMatch, LookupKind, ObservationFailure};
use betake_observation::{AriaRole, split_join};

use super::fault::{Fault, Step, observation};
use super::snapshot::{Entry, Lookup, Tree};
use super::target::{Target, Tokens};
use super::{Host, Page};

fn candidate(kind: LookupKind, wanted_role: &str, entry: &Entry) -> bool {
    match kind {
        LookupKind::Role => entry.role == wanted_role,
        LookupKind::Label => AriaRole::parse(&entry.role).is_some_and(AriaRole::labels_a_control),
        LookupKind::Text => true,
    }
}

fn named(entry: &Entry, wanted_name: Option<&str>) -> bool {
    match (wanted_name, &entry.name) {
        (None, _) => true,
        (Some(wanted), Some(name)) => name.to_lowercase() == wanted,
        (Some(_), None) => false,
    }
}

fn entry_text(tree: &Tree, index: usize) -> Option<String> {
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
            Pending::Entry(index) => match tree.get(index) {
                Some(entry) => entry,
                None => continue,
            },
        };
        if let Some(value) = &entry.value {
            parts.push(value);
        }
        for child in entry.children.iter().rev() {
            match tree.get(*child) {
                Some(found) if found.role != "text" && found.name.is_some() => {
                    pending.push(Pending::Name(found.name.as_deref().unwrap_or_default()));
                }
                Some(_) | None => pending.push(Pending::Entry(*child)),
            }
        }
    }
    if parts.is_empty() {
        return tree.get(index).and_then(|entry| entry.name.clone());
    }
    Some(parts.join(" "))
}

fn contains_text(tree: &Tree, entry: &Entry, query: &str) -> bool {
    entry
        .name
        .as_deref()
        .is_some_and(|name| name.contains(query))
        || entry
            .value
            .as_deref()
            .is_some_and(|value| value.contains(query))
        || entry.children.iter().any(|child| {
            tree.get(*child).is_some_and(|child| {
                child.role == "text"
                    && child
                        .value
                        .as_deref()
                        .is_some_and(|value| value.contains(query))
            })
        })
}

fn collected(found: Vec<ElementMatch>, limit: Option<i64>) -> Vec<ElementMatch> {
    let Some(limit) = limit else {
        return found;
    };
    let mut collected = Vec::new();
    let mut addressable = 0;
    for item in found {
        let reached = item.target.is_some() && {
            addressable += 1;
            addressable == limit
        };
        collected.push(item);
        if reached {
            break;
        }
    }
    collected
}

struct Wanted<'a> {
    kind: LookupKind,
    query: &'a str,
    name: Option<&'a str>,
    limit: Option<i64>,
}

fn matches(
    tree: &mut Tree,
    ordered: &[usize],
    wanted: &Wanted<'_>,
    role: &str,
) -> Step<Vec<ElementMatch>> {
    let mut tokens = Tokens::output();
    let kind = wanted.kind;
    let chosen: Vec<usize> = ordered
        .iter()
        .copied()
        .filter(|index| {
            tree.get(*index)
                .is_some_and(|entry| candidate(kind, role, entry))
        })
        .collect();
    let mut resolved: HashMap<usize, Target> = HashMap::new();
    for index in &chosen {
        let Some(entry) = tree.get(*index) else {
            continue;
        };
        if let Some(reference) = &entry.reference {
            if kind != LookupKind::Role
                || wanted.name.is_none()
                || entry.name.is_none()
                || named(entry, wanted.name)
            {
                resolved.insert(*index, reference.clone());
            }
        } else if let Some(choice) = &entry.choice
            && kind != LookupKind::Text
        {
            resolved.insert(*index, choice.clone());
        }
    }
    let rename = |tree: &mut Tree, index: usize| {
        if let Some(entry) = tree.entries.get_mut(index) {
            entry.name = entry.content_name.clone();
        }
    };
    if kind == LookupKind::Role {
        for index in &chosen {
            if tree.get(*index).is_some_and(|entry| entry.content_named)
                && resolved.contains_key(index)
            {
                rename(tree, *index);
            }
        }
    }
    let mut mismatched = Vec::new();
    let mut matched = HashSet::new();
    for index in &chosen {
        let Some(entry) = tree.get(*index) else {
            continue;
        };
        if kind != LookupKind::Role || named(entry, wanted.name) {
            matched.insert(*index);
        } else {
            mismatched.push(*index);
        }
    }
    let located: HashMap<usize, Target> = chosen
        .iter()
        .filter(|index| matched.contains(*index))
        .filter(|index| {
            tree.get(**index)
                .is_some_and(|entry| entry.hit == Some(true))
        })
        .filter_map(|index| resolved.get(index).map(|target| (*index, target.clone())))
        .collect();
    if kind != LookupKind::Role {
        for index in &chosen {
            if tree
                .get(*index)
                .is_some_and(|entry| entry.content_named && entry.reference.is_some())
                && located.contains_key(index)
            {
                rename(tree, *index);
            }
        }
    }
    let mut found = Vec::new();
    for index in &chosen {
        if !matched.contains(index) {
            continue;
        }
        let Some(entry) = tree.get(*index) else {
            continue;
        };
        if let Some(target) = located.get(index) {
            found.push(ElementMatch {
                role: entry.role.clone(),
                name: entry.name.clone(),
                target: Some(tokens.token(target)?),
                text: if kind == LookupKind::Text {
                    entry_text(tree, *index)
                } else {
                    None
                },
                name_mismatch: false,
            });
        } else if kind == LookupKind::Role
            || (kind == LookupKind::Label && entry.name.as_deref() == Some(wanted.query))
            || (kind == LookupKind::Text && contains_text(tree, entry, wanted.query))
        {
            found.push(ElementMatch {
                role: entry.role.clone(),
                name: entry.name.clone(),
                target: None,
                text: None,
                name_mismatch: false,
            });
        }
    }
    if !found.iter().any(|item| item.target.is_some()) {
        found.extend(
            mismatched
                .iter()
                .filter_map(|index| tree.get(*index))
                .map(|entry| ElementMatch {
                    role: entry.role.clone(),
                    name: entry.name.clone(),
                    target: None,
                    text: None,
                    name_mismatch: true,
                }),
        );
    }
    Ok(collected(found, wanted.limit))
}

impl<H: Host> Page<'_, H> {
    pub async fn find(
        &mut self,
        kind: LookupKind,
        query: &str,
        name: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<ElementMatch>, AdapterError> {
        if limit.is_some_and(|limit| limit <= 0) {
            return Err(observation(ObservationFailure::MalformedCapture));
        }
        let wanted_role = split_join(query).to_lowercase();
        let wanted_name = name.map(|name| split_join(name).to_lowercase());
        if kind == LookupKind::Role && AriaRole::parse(&wanted_role).is_none() {
            return Ok(Vec::new());
        }
        let lookup = match kind {
            LookupKind::Role => Lookup::Matching {
                kind: "role",
                query: &wanted_role,
                name: wanted_name.as_deref(),
            },
            LookupKind::Label => Lookup::Matching {
                kind: "label",
                query,
                name: None,
            },
            LookupKind::Text => Lookup::Matching {
                kind: "text",
                query,
                name: None,
            },
        };
        let wanted = Wanted {
            kind,
            query,
            name: wanted_name.as_deref(),
            limit,
        };
        self.found(&lookup, &wanted, &wanted_role)
            .await
            .map_err(Fault::observation_error)
    }

    async fn found(
        &mut self,
        lookup: &Lookup<'_>,
        wanted: &Wanted<'_>,
        role: &str,
    ) -> Step<Vec<ElementMatch>> {
        let (mut tree, top) = self.observe(lookup).await?;
        let ordered = tree.walk(&top.roots);
        matches(&mut tree, &ordered, wanted, role)
    }
}
