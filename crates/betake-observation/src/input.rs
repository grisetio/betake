#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ElementTarget(String);

impl ElementTarget {
    pub fn new(token: impl Into<String>) -> Option<Self> {
        let token = token.into();
        (!token.is_empty()).then_some(Self(token))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LookupKind {
    Role,
    Label,
    Text,
}

impl LookupKind {
    pub const ALL: [Self; 3] = [Self::Role, Self::Label, Self::Text];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Role => "role",
            Self::Label => "label",
            Self::Text => "text",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObservationFailure {
    Transport,
    AccessibilityCapture,
    MalformedCapture,
    TargetDetached,
    BrowserPage,
    FileViewer,
}

impl ObservationFailure {
    pub const ALL: [Self; 6] = [
        Self::Transport,
        Self::AccessibilityCapture,
        Self::MalformedCapture,
        Self::TargetDetached,
        Self::BrowserPage,
        Self::FileViewer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transport => "transport",
            Self::AccessibilityCapture => "accessibility_capture",
            Self::MalformedCapture => "malformed_capture",
            Self::TargetDetached => "target_detached",
            Self::BrowserPage => "browser_page",
            Self::FileViewer => "file_viewer",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|failure| failure.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSnapshot {
    pub url: String,
    pub document: SnapshotDocument,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnapshotDocument {
    pub entries: Vec<SnapshotEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotEntry {
    Node(SnapshotNode),
    Frame(SnapshotFrame),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotNode {
    pub depth: i64,
    pub role: String,
    pub name: Option<String>,
    pub states: Vec<String>,
    pub target: Option<ElementTarget>,
    pub interactive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotFrame {
    pub depth: i64,
    pub loaded: bool,
    pub target: Option<ElementTarget>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementMatch {
    pub role: String,
    pub name: Option<String>,
    pub target: Option<ElementTarget>,
    pub text: Option<String>,
    pub name_mismatch: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderedText {
    pub parts: Vec<RenderedPart>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderedPart {
    Text(TextChunk),
    Control(ControlMark),
    Frame(ChildFrame),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlMark {
    pub target: ElementTarget,
    pub value: Option<String>,
    pub placeholder: Option<String>,
    pub shown_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildFrame {
    pub document: Option<RenderedText>,
}
