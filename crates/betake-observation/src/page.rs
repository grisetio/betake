use crate::error::ObservationError;
use crate::input::{ElementTarget, PageSnapshot, SnapshotEntry};
use crate::role::Role;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedPage {
    url: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Entry {
    Node(Node),
    Frame(Frame),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) depth: usize,
    pub(crate) role: Role,
    pub(crate) name: Option<String>,
    pub(crate) states: Vec<String>,
    pub(crate) target: Option<ElementTarget>,
    pub(crate) interactive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) depth: usize,
    pub(crate) loaded: bool,
    pub(crate) url: Option<String>,
}

impl Entry {
    pub(crate) fn depth(&self) -> usize {
        match self {
            Self::Node(node) => node.depth,
            Self::Frame(frame) => frame.depth,
        }
    }
}

impl Node {
    pub(crate) fn ref_eligible(&self) -> bool {
        self.target.is_some()
            || self
                .role
                .target_required(self.name.as_deref(), self.interactive)
    }
}

impl ObservedPage {
    pub fn check(page: PageSnapshot) -> Result<Self, ObservationError> {
        let malformed = ObservationError::MalformedCapture;
        let mut open_unloaded: Vec<bool> = Vec::new();
        let mut entries = Vec::with_capacity(page.document.entries.len());
        for entry in page.document.entries {
            let depth = match &entry {
                SnapshotEntry::Node(node) => node.depth,
                SnapshotEntry::Frame(frame) => frame.depth,
            };
            let depth = usize::try_from(depth)
                .ok()
                .filter(|&depth| depth <= open_unloaded.len())
                .ok_or(malformed)?;
            open_unloaded.truncate(depth);
            if open_unloaded.last() == Some(&true) {
                return Err(malformed);
            }
            entries.push(match entry {
                SnapshotEntry::Node(node) => {
                    if node
                        .states
                        .iter()
                        .any(|state| state.contains(['\r', '\n', '\0']))
                    {
                        return Err(malformed);
                    }
                    open_unloaded.push(false);
                    Entry::Node(Node {
                        depth,
                        role: Role::new(node.role).ok_or(malformed)?,
                        name: node.name,
                        states: node.states,
                        target: node.target,
                        interactive: node.interactive,
                    })
                }
                SnapshotEntry::Frame(frame) => {
                    open_unloaded.push(!frame.loaded);
                    Entry::Frame(Frame {
                        depth,
                        loaded: frame.loaded,
                        url: frame.url,
                    })
                }
            });
        }
        Ok(Self {
            url: page.url,
            entries,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn listed(&self) -> Vec<ElementTarget> {
        self.nodes()
            .filter(|node| node.ref_eligible())
            .filter_map(|node| node.target.clone())
            .collect()
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Node(node) => Some(node),
            Entry::Frame(_) => None,
        })
    }
}
