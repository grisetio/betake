use std::collections::HashMap;

use betake_adapter_protocol::types::{ElementMatch, SnapshotEntry, SnapshotFrame, SnapshotNode};
use betake_page::{Candidate, Wanted, find_matches};
use serde_json::{Map, Value};

use crate::target::Target;
use crate::values::{is_interactive, target_required};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Malformed;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Entry {
    pub(crate) role: String,
    pub(crate) name: Option<String>,
    pub(crate) states: Vec<String>,
    pub(crate) value: Option<String>,
    pub(crate) handle: Option<Target>,
    pub(crate) frame: Option<i64>,
    pub(crate) choice: Option<Target>,
    pub(crate) content_name: Option<String>,
    pub(crate) content_named: bool,
    pub(crate) hit: Option<bool>,
    pub(crate) children: Vec<usize>,
    pub(crate) shown: Option<String>,
}

impl Candidate for Entry {
    type Target = Target;

    fn role(&self) -> &str {
        &self.role
    }

    fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    fn children(&self) -> &[usize] {
        &self.children
    }

    fn reference(&self) -> Option<&Target> {
        self.handle.as_ref()
    }

    fn choice(&self) -> Option<&Target> {
        self.choice.as_ref()
    }

    fn content_named(&self) -> bool {
        self.content_named
    }

    fn hit(&self) -> Option<bool> {
        self.hit
    }

    fn take_content_name(&mut self) {
        self.name.clone_from(&self.content_name);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Tree {
    entries: Vec<Entry>,
}

fn optional_text(item: &Map<String, Value>, key: &str) -> Result<Option<String>, Malformed> {
    match item.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            Err(Malformed)
        }
    }
}

fn optional_target(
    item: &Map<String, Value>,
    key: &str,
    frame: u32,
    document: &str,
) -> Result<Option<Target>, Malformed> {
    optional_text(item, key)?
        .map(|handle| Target::new(frame, document, &handle).ok_or(Malformed))
        .transpose()
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            None
        }
    }
}

impl Tree {
    pub(crate) fn entry(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)
    }

    fn children(&self, index: usize) -> &[usize] {
        self.entry(index).map_or(&[], |entry| &entry.children)
    }

    pub(crate) fn add(
        &mut self,
        value: Option<&Value>,
        frame: u32,
        document: &str,
    ) -> Result<Vec<usize>, Malformed> {
        let Some(Value::Array(items)) = value else {
            return Err(Malformed);
        };
        let mut roots = Vec::new();
        let mut stack: Vec<(i64, usize)> = Vec::new();
        for raw in items {
            let Value::Object(item) = raw else {
                return Err(Malformed);
            };
            let depth = item.get("depth").and_then(integer).ok_or(Malformed)?;
            let Some(Value::String(role)) = item.get("role") else {
                return Err(Malformed);
            };
            let states = match item.get("states") {
                None => Vec::new(),
                Some(Value::Array(states)) => states
                    .iter()
                    .map(|state| state.as_str().map(str::to_owned).ok_or(Malformed))
                    .collect::<Result<_, _>>()?,
                Some(
                    Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Object(_),
                ) => return Err(Malformed),
            };
            let child_frame = match item.get("frame") {
                None | Some(Value::Null) => None,
                Some(other) => Some(integer(other).ok_or(Malformed)?),
            };
            let hit = match item.get("hit") {
                None | Some(Value::Null) => None,
                Some(Value::Bool(hit)) => Some(*hit),
                Some(Value::Number(_) | Value::String(_) | Value::Array(_) | Value::Object(_)) => {
                    return Err(Malformed);
                }
            };
            let entry = Entry {
                role: role.clone(),
                name: optional_text(item, "name")?,
                states,
                value: optional_text(item, "value")?,
                handle: optional_target(item, "ref", frame, document)?,
                frame: child_frame,
                choice: optional_target(item, "choice", frame, document)?,
                content_name: optional_text(item, "contentName")?,
                content_named: item.contains_key("contentName"),
                hit,
                children: Vec::new(),
                shown: None,
            };
            while stack.last().is_some_and(|(open, _)| *open >= depth) {
                stack.pop();
            }
            let index = self.entries.len();
            match stack.last() {
                Some((open, parent)) if depth == open + 1 => {
                    if let Some(parent) = self.entries.get_mut(*parent) {
                        parent.children.push(index);
                    }
                }
                None if depth == 0 => roots.push(index),
                Some(_) | None => return Err(Malformed),
            }
            self.entries.push(entry);
            stack.push((depth, index));
        }
        Ok(roots)
    }

    pub(crate) fn hold(&mut self, holder: usize, url: String, roots: Vec<usize>) {
        if let Some(entry) = self.entries.get_mut(holder) {
            entry.shown = Some(url);
            entry.children = roots;
        }
    }

    pub(crate) fn holders(&self, roots: &[usize]) -> Vec<(usize, i64)> {
        let mut holders = Vec::new();
        let mut pending = roots.to_vec();
        while let Some(index) = pending.pop() {
            let Some(entry) = self.entry(index) else {
                continue;
            };
            if entry.role == "iframe" {
                if let (Some(_), Some(frame)) = (&entry.handle, entry.frame) {
                    holders.push((index, frame));
                }
                continue;
            }
            pending.extend(&entry.children);
        }
        holders
    }

    pub(crate) fn walk(&self, roots: &[usize]) -> Vec<usize> {
        let mut ordered = Vec::new();
        let mut pending: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(index) = pending.pop() {
            let Some(entry) = self.entry(index) else {
                continue;
            };
            if entry.role != "iframe" && entry.role != "text" {
                ordered.push(index);
            }
            pending.extend(entry.children.iter().rev());
        }
        ordered
    }

    pub(crate) fn find(&self, roots: &[usize], target: &Target) -> Option<usize> {
        let mut pending: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(index) = pending.pop() {
            if self.entry(index)?.handle.as_ref() == Some(target) {
                return Some(index);
            }
            pending.extend(self.children(index).iter().rev());
        }
        None
    }

    pub(crate) fn parts(&mut self, roots: &[usize]) -> Vec<SnapshotEntry> {
        let mut targets: HashMap<usize, Target> = HashMap::new();
        for index in self.walk(roots) {
            let Some(entry) = self.entry(index) else {
                continue;
            };
            if !target_required(
                &entry.role,
                entry.name.as_deref(),
                is_interactive(&entry.role),
            ) {
                continue;
            }
            let Some(target) = entry.handle.clone().or_else(|| entry.choice.clone()) else {
                continue;
            };
            targets.insert(index, target);
            if let Some(entry) = self.entries.get_mut(index)
                && entry.handle.is_some()
                && entry.content_named
            {
                entry.take_content_name();
            }
        }
        enum Work {
            Convert(usize, i64),
            Text(String, i64),
        }
        let text = |name: Option<String>, depth: i64| {
            SnapshotEntry::Node(SnapshotNode {
                depth,
                role: "text".to_owned(),
                name,
                states: Vec::new(),
                target: None,
                interactive: false,
            })
        };
        let mut parts = Vec::new();
        let mut work: Vec<Work> = roots
            .iter()
            .rev()
            .map(|root| Work::Convert(*root, 0))
            .collect();
        while let Some(step) = work.pop() {
            let (index, depth) = match step {
                Work::Text(value, depth) => {
                    parts.push(text(Some(value), depth));
                    continue;
                }
                Work::Convert(index, depth) => (index, depth),
            };
            let Some(entry) = self.entry(index) else {
                continue;
            };
            if entry.role == "iframe" {
                let (Some(url), Some(holder)) = (&entry.shown, &entry.handle) else {
                    parts.push(SnapshotEntry::Frame(SnapshotFrame {
                        depth,
                        loaded: false,
                        target: None,
                        url: None,
                    }));
                    continue;
                };
                parts.push(SnapshotEntry::Frame(SnapshotFrame {
                    depth,
                    loaded: true,
                    target: holder.token(),
                    url: Some(url.clone()),
                }));
            } else if entry.role == "text" {
                parts.push(text(entry.value.clone(), depth));
            } else {
                parts.push(SnapshotEntry::Node(SnapshotNode {
                    depth,
                    role: entry.role.clone(),
                    name: entry.name.clone(),
                    states: entry.states.clone(),
                    target: targets.get(&index).and_then(Target::token),
                    interactive: is_interactive(&entry.role),
                }));
                if let Some(value) = &entry.value {
                    work.push(Work::Text(value.clone(), depth + 1));
                }
            }
            work.extend(
                entry
                    .children
                    .iter()
                    .rev()
                    .map(|child| Work::Convert(*child, depth + 1)),
            );
        }
        parts
    }

    pub(crate) fn matches(&mut self, roots: &[usize], wanted: &Wanted<'_>) -> Vec<ElementMatch> {
        let ordered = self.walk(roots);
        find_matches(&mut self.entries, &ordered, wanted)
            .into_iter()
            .map(|found| ElementMatch {
                role: found.role,
                name: found.name,
                target: found.target.as_ref().and_then(Target::token),
                text: found.text,
                name_mismatch: found.name_mismatch,
            })
            .collect()
    }
}
