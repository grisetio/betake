use std::collections::HashMap;
use std::sync::Arc;

use betake_adapter_protocol::ElementTarget;
use betake_adapter_protocol::types::{
    ObservationFailure, PageSnapshot, SnapshotDocument, SnapshotEntries, SnapshotEntry,
    SnapshotFrame, SnapshotNode,
};
use betake_observation::{AriaRole, Role};

use super::fault::{Fault, Step, observation};
use super::frames::Frames;
use super::reply::{field, int, list, mapping, optional_text, text};
use super::target::{TOP_FRAME, Target, Tokens, scoped};
use super::{Host, Page};
use crate::scripts::OBSERVE_SOURCE;
use crate::wire::json::{Json, Object};

pub const FRAME_READY_MS: u64 = 1000;
const POLL_MS: u64 = super::waits::WAIT_POLL_MS;

#[derive(Debug, Clone, Default)]
pub(crate) struct Entry {
    pub role: String,
    pub name: Option<String>,
    pub states: Vec<String>,
    pub value: Option<String>,
    pub reference: Option<Target>,
    pub frame: Option<i64>,
    pub choice: Option<Target>,
    pub content_name: Option<String>,
    pub content_named: bool,
    pub hit: Option<bool>,
    pub children: Vec<usize>,
    pub document: Option<String>,
}

impl Entry {
    fn is_text(&self) -> bool {
        self.role == "text"
    }

    fn is_frame(&self) -> bool {
        self.role == "iframe"
    }

    fn interactive(&self) -> bool {
        AriaRole::parse(&self.role).is_some_and(AriaRole::is_interactive)
    }

    fn needs_target(&self) -> bool {
        Role::new(self.role.as_str())
            .is_some_and(|role| role.target_required(self.name.as_deref(), self.interactive()))
    }
}

#[derive(Debug, Default)]
pub(crate) struct Tree {
    pub entries: Vec<Entry>,
}

pub(crate) struct FrameSnapshot {
    pub url: String,
    pub roots: Vec<usize>,
}

pub(crate) enum Lookup<'a> {
    Everything,
    Matching {
        kind: &'static str,
        query: &'a str,
        name: Option<&'a str>,
    },
}

impl Lookup<'_> {
    fn spec(&self) -> Json {
        let sorted = |keep: fn(AriaRole) -> bool| {
            let mut roles: Vec<&str> = AriaRole::ALL
                .iter()
                .copied()
                .filter(|role| keep(*role))
                .map(AriaRole::as_str)
                .collect();
            roles.sort_unstable();
            Json::from(roles)
        };
        let lookup = match self {
            Self::Everything => Json::Null,
            Self::Matching { kind, query, name } => Object::new()
                .with("kind", *kind)
                .with("query", *query)
                .with("name", name.map_or(Json::Null, Json::from))
                .into(),
        };
        Object::new()
            .with("interactive", sorted(AriaRole::is_interactive))
            .with("valueRoles", sorted(AriaRole::carries_a_value))
            .with("lookup", lookup)
            .into()
    }
}

fn entry(item: &Object, frame: i64, document: &Arc<str>) -> Option<(i64, Entry)> {
    let depth = int(field(item, "depth"))?;
    let role = text(field(item, "role"))?;
    let states = match item.get("states") {
        None => Vec::new(),
        Some(states) => list(states)?
            .iter()
            .map(|state| text(state).map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
    };
    let child = field(item, "frame");
    let child_frame = if child.is_null() {
        None
    } else {
        Some(int(child)?)
    };
    let hit = match field(item, "hit") {
        Json::Null => None,
        Json::Bool(hit) => Some(*hit),
        Json::Number(_) | Json::String(_) | Json::Array(_) | Json::Object(_) => return None,
    };
    let owned = |key: &str| optional_text(field(item, key)).map(|found| found.map(str::to_owned));
    let reference = owned("ref").ok()?;
    let choice = owned("choice").ok()?;
    let at = |handle: Option<String>| {
        handle.map(|handle| Target::new(frame, Arc::clone(document), handle))
    };
    Some((
        depth,
        Entry {
            role: role.to_owned(),
            name: owned("name").ok()?,
            states,
            value: owned("value").ok()?,
            reference: at(reference),
            frame: child_frame,
            choice: at(choice),
            content_name: owned("contentName").ok()?,
            content_named: item.get("contentName").is_some(),
            hit,
            children: Vec::new(),
            document: None,
        },
    ))
}

impl Tree {
    fn add(&mut self, value: &Json, frame: i64, document: &Arc<str>) -> Step<Vec<usize>> {
        let items = list(value).ok_or(Fault::Malformed)?;
        let mut roots = Vec::new();
        let mut stack: Vec<(i64, usize)> = Vec::new();
        for raw in items {
            let item = mapping(raw).ok_or(Fault::Malformed)?;
            let (depth, entry) =
                super::snapshot::entry(item, frame, document).ok_or(Fault::Malformed)?;
            let index = self.entries.len();
            self.entries.push(entry);
            while stack.last().is_some_and(|(open, _)| *open >= depth) {
                stack.pop();
            }
            match stack.last() {
                Some((open, parent)) => {
                    if depth != open + 1 {
                        return Err(Fault::Malformed);
                    }
                    let parent = *parent;
                    if let Some(parent) = self.entries.get_mut(parent) {
                        parent.children.push(index);
                    }
                }
                None => {
                    if depth != 0 {
                        return Err(Fault::Malformed);
                    }
                    roots.push(index);
                }
            }
            stack.push((depth, index));
        }
        Ok(roots)
    }

    pub(crate) fn get(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)
    }

    pub(crate) fn walk(&self, roots: &[usize]) -> Vec<usize> {
        let mut ordered = Vec::new();
        let mut pending: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(index) = pending.pop() {
            let Some(entry) = self.get(index) else {
                continue;
            };
            if !entry.is_frame() && !entry.is_text() {
                ordered.push(index);
            }
            pending.extend(entry.children.iter().rev());
        }
        ordered
    }

    fn frame_holders(&self, roots: &[usize]) -> Vec<usize> {
        let mut holders = Vec::new();
        let mut pending: Vec<usize> = roots.to_vec();
        while let Some(index) = pending.pop() {
            let Some(entry) = self.get(index) else {
                continue;
            };
            if entry.is_frame() {
                holders.push(index);
                continue;
            }
            pending.extend(&entry.children);
        }
        holders
    }

    fn find(&self, roots: &[usize], target: &Target) -> Option<usize> {
        let mut pending: Vec<usize> = roots.iter().rev().copied().collect();
        while let Some(index) = pending.pop() {
            let entry = self.get(index)?;
            if entry.reference.as_ref() == Some(target) {
                return Some(index);
            }
            pending.extend(entry.children.iter().rev());
        }
        None
    }

    pub(crate) fn assign_content_names(&mut self, roots: &[usize]) -> Vec<(usize, Target)> {
        let mut targets = Vec::new();
        for index in self.walk(roots) {
            let Some(entry) = self.entries.get_mut(index) else {
                continue;
            };
            if !entry.needs_target() {
                continue;
            }
            let Some(target) = entry.reference.clone().or_else(|| entry.choice.clone()) else {
                continue;
            };
            if entry.reference.is_some() && entry.content_named {
                entry.name = entry.content_name.clone();
            }
            targets.push((index, target));
        }
        targets
    }

    fn document_parts(&mut self, roots: &[usize], tokens: &mut Tokens) -> Step<Vec<SnapshotEntry>> {
        let targets: HashMap<usize, Target> =
            self.assign_content_names(roots).into_iter().collect();
        enum Work {
            Entry(usize, i64),
            Text(String, i64),
        }
        let mut parts = Vec::new();
        let mut work: Vec<Work> = roots
            .iter()
            .rev()
            .map(|index| Work::Entry(*index, 0))
            .collect();
        while let Some(item) = work.pop() {
            let (index, depth) = match item {
                Work::Text(name, depth) => {
                    parts.push(text_node(depth, Some(name)));
                    continue;
                }
                Work::Entry(index, depth) => (index, depth),
            };
            let Some(entry) = self.get(index) else {
                continue;
            };
            if entry.is_frame() {
                match (&entry.document, &entry.reference) {
                    (Some(url), Some(reference)) => {
                        parts.push(SnapshotEntry::Frame(SnapshotFrame {
                            depth,
                            loaded: true,
                            target: Some(tokens.token(reference)?),
                            url: Some(url.clone()),
                        }));
                        work.extend(
                            entry
                                .children
                                .iter()
                                .rev()
                                .map(|child| Work::Entry(*child, depth + 1)),
                        );
                    }
                    (_, _) => parts.push(SnapshotEntry::Frame(SnapshotFrame {
                        depth,
                        loaded: false,
                        target: None,
                        url: None,
                    })),
                }
                continue;
            }
            if entry.is_text() {
                parts.push(text_node(depth, entry.value.clone()));
            } else {
                parts.push(SnapshotEntry::Node(SnapshotNode {
                    depth,
                    role: entry.role.clone(),
                    name: entry.name.clone(),
                    states: entry.states.clone(),
                    target: targets
                        .get(&index)
                        .map(|target| tokens.token(target))
                        .transpose()?,
                    interactive: entry.interactive(),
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
                    .map(|child| Work::Entry(*child, depth + 1)),
            );
        }
        Ok(parts)
    }
}

fn text_node(depth: i64, name: Option<String>) -> SnapshotEntry {
    SnapshotEntry::Node(SnapshotNode {
        depth,
        role: "text".to_owned(),
        name,
        states: Vec::new(),
        target: None,
        interactive: false,
    })
}

fn document(parts: Vec<SnapshotEntry>) -> Step<SnapshotDocument> {
    let entries = SnapshotEntries::new(parts).map_err(|_| Fault::Malformed)?;
    Ok(SnapshotDocument { entries })
}

fn whole_document(parts: Vec<SnapshotEntry>) -> Step<SnapshotDocument> {
    let tops = parts.iter().filter(|part| part.depth() == 0).count();
    let single_document = tops == 1
        && matches!(parts.first(), Some(SnapshotEntry::Node(node)) if node.role == "document");
    if single_document {
        return document(parts);
    }
    let mut entries = Vec::with_capacity(parts.len() + 1);
    entries.push(SnapshotEntry::Node(SnapshotNode {
        depth: 0,
        role: "document".to_owned(),
        name: None,
        states: Vec::new(),
        target: None,
        interactive: false,
    }));
    entries.extend(parts.into_iter().map(|mut part| {
        match &mut part {
            SnapshotEntry::Node(node) => node.depth += 1,
            SnapshotEntry::Frame(frame) => frame.depth += 1,
        }
        part
    }));
    document(entries)
}

impl<H: Host> Page<'_, H> {
    async fn observe_once(
        &mut self,
        tree: &mut Tree,
        frame: i64,
        lookup: &Lookup<'_>,
    ) -> Step<Option<FrameSnapshot>> {
        let found = self.run(frame, OBSERVE_SOURCE, lookup.spec(), None).await?;
        let observed = mapping(&found).ok_or(Fault::Malformed)?;
        match field(observed, "ready") {
            Json::Bool(true) => {
                let (Some(document), Some(url)) = (
                    text(field(observed, "document")),
                    text(field(observed, "url")),
                ) else {
                    return Err(Fault::Malformed);
                };
                let document: Arc<str> = Arc::from(document);
                let roots = tree.add(field(observed, "entries"), frame, &document)?;
                Ok(Some(FrameSnapshot {
                    url: url.to_owned(),
                    roots,
                }))
            }
            Json::Bool(false) => Ok(None),
            Json::Null | Json::Number(_) | Json::String(_) | Json::Array(_) | Json::Object(_) => {
                Err(Fault::Malformed)
            }
        }
    }

    async fn observe_frames(
        &mut self,
        tree: &mut Tree,
        frames: &[i64],
        lookup: &Lookup<'_>,
        wait_ms: u64,
    ) -> Step<Vec<Step<FrameSnapshot>>> {
        let deadline = self.host.now_ms().saturating_add(wait_ms);
        let mut observed: Vec<Option<Step<FrameSnapshot>>> = Vec::with_capacity(frames.len());
        observed.resize_with(frames.len(), || None);
        let mut retrying = false;
        let mut final_round = false;
        loop {
            for (slot, frame) in observed.iter_mut().zip(frames) {
                if slot.is_some() {
                    continue;
                }
                if retrying && !final_round && self.host.now_ms() >= deadline {
                    break;
                }
                match self.observe_once(tree, *frame, lookup).await {
                    Ok(Some(snapshot)) => *slot = Some(Ok(snapshot)),
                    Ok(None) => {}
                    Err(fault) if fault.in_page() => *slot = Some(Err(fault)),
                    Err(other) => return Err(other),
                }
            }
            if observed.iter().all(Option::is_some) || final_round {
                break;
            }
            let left_ms = deadline.saturating_sub(self.host.now_ms());
            if left_ms == 0 {
                break;
            }
            let pause_ms = POLL_MS.min(left_ms);
            self.host.pause(pause_ms).await;
            final_round = pause_ms == left_ms || self.host.now_ms() >= deadline;
            retrying = true;
        }
        Ok(observed
            .into_iter()
            .map(|slot| slot.unwrap_or(Err(Fault::Gone)))
            .collect())
    }

    pub(crate) async fn observe(&mut self, lookup: &Lookup<'_>) -> Step<(Tree, FrameSnapshot)> {
        let mut tree = Tree::default();
        let wait_ms = self.host.engine_timeout_ms();
        let top = self
            .observe_frames(&mut tree, &[TOP_FRAME], lookup, wait_ms)
            .await?
            .into_iter()
            .next()
            .unwrap_or(Err(Fault::Gone))?;
        let mut urls: Option<Vec<(i64, String)>> = None;
        let mut frames = Frames::from(TOP_FRAME);
        let mut pending = vec![(top.roots.clone(), 0)];
        while let Some((roots, parent)) = pending.pop() {
            let holders: Vec<(usize, i64, usize)> = tree
                .frame_holders(&roots)
                .into_iter()
                .filter_map(|index| {
                    let entry = tree.get(index)?;
                    entry.reference.as_ref()?;
                    let frame = entry.frame?;
                    Some((index, frame, frames.enter(parent, frame)?))
                })
                .collect();
            let wanted: Vec<i64> = holders.iter().map(|(_, frame, _)| *frame).collect();
            let attached = self
                .observe_frames(&mut tree, &wanted, lookup, FRAME_READY_MS)
                .await?
                .into_iter()
                .map(Result::ok);
            for ((holder, frame, entered), child) in holders.into_iter().zip(attached) {
                let child = match child {
                    Some(child) => {
                        pending.push((child.roots.clone(), entered));
                        child
                    }
                    None => {
                        let known = match &urls {
                            Some(known) => known,
                            None => urls.insert(self.frame_urls().await?),
                        };
                        FrameSnapshot {
                            url: known
                                .iter()
                                .find(|(known, _)| *known == frame)
                                .map(|(_, url)| url.clone())
                                .unwrap_or_default(),
                            roots: Vec::new(),
                        }
                    }
                };
                if let Some(holder) = tree.entries.get_mut(holder) {
                    holder.document = Some(child.url);
                    holder.children = child.roots;
                }
            }
        }
        Ok((tree, top))
    }

    pub async fn capture(
        &mut self,
        target: Option<&ElementTarget>,
    ) -> Result<PageSnapshot, betake_adapter_protocol::types::AdapterError> {
        self.captured(target)
            .await
            .map_err(Fault::observation_error)
    }

    async fn captured(&mut self, target: Option<&ElementTarget>) -> Step<PageSnapshot> {
        let (mut tree, top) = self.observe(&Lookup::Everything).await?;
        let mut tokens = Tokens::output();
        let document = match target {
            None => whole_document(tree.document_parts(&top.roots, &mut tokens)?)?,
            Some(token) => {
                let Some(target) = scoped(token) else {
                    return Err(Fault::Adapter(observation(
                        ObservationFailure::TargetDetached,
                    )));
                };
                match tree.find(&top.roots, &target) {
                    Some(found) => document(tree.document_parts(&[found], &mut tokens)?)?,
                    None => {
                        if !self.connected(&target).await? {
                            return Err(Fault::Adapter(observation(
                                ObservationFailure::TargetDetached,
                            )));
                        }
                        document(Vec::new())?
                    }
                }
            }
        };
        Ok(PageSnapshot {
            url: self.tab_url().await?,
            document,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Tree;
    use crate::wire::json::Json;

    #[test]
    fn the_targets_of_a_frame_share_its_document() {
        let entries = Json::parse(
            r#"[{"depth": 0, "role": "document"},
                {"depth": 1, "role": "button", "ref": "1", "choice": "2"},
                {"depth": 1, "role": "link", "ref": "3"}]"#,
        )
        .unwrap();
        let document: Arc<str> = Arc::from("top");
        let mut tree = Tree::default();
        tree.add(&entries, 0, &document).unwrap();
        let shared: Vec<bool> = tree
            .entries
            .iter()
            .flat_map(|entry| [&entry.reference, &entry.choice])
            .flatten()
            .map(|target| std::ptr::eq(target.document(), document.as_ref()))
            .collect();
        assert_eq!(vec![true; 3], shared);
    }

    #[test]
    fn a_named_video_keeps_its_target_and_a_named_generic_does_not() {
        let entries = Json::parse(
            r#"[{"depth": 0, "role": "video", "name": "Harbor Atlas trailer", "ref": "1"},
                {"depth": 0, "role": "generic", "name": "Harbor Atlas notes", "ref": "2"},
                {"depth": 0, "role": "video", "ref": "3"}]"#,
        )
        .unwrap();
        let document: Arc<str> = Arc::from("top");
        let mut tree = Tree::default();
        let roots = tree.add(&entries, 0, &document).unwrap();
        let kept: Vec<usize> = tree
            .assign_content_names(&roots)
            .into_iter()
            .map(|(index, _)| index)
            .collect();
        assert_eq!(vec![0], kept);
    }
}
