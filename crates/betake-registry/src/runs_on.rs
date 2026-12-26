use betake_adapter_protocol::types::Capability;

use crate::engine::{Component, Engine, Installed, TabKind};
use crate::operation::Operation;

const SIGNED_IN: &[TabKind] = &[TabKind::SignedIn];
const LAB: &[TabKind] = &[TabKind::Lab];
const BOTH: &[TabKind] = &[TabKind::SignedIn, TabKind::Lab];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabUse {
    NoTab,
    OwnTabs(TabKind),
    Existing(&'static [TabKind]),
    Opens(TabKind),
}

impl TabUse {
    pub const fn kinds(self) -> &'static [TabKind] {
        match self {
            Self::NoTab => &[],
            Self::OwnTabs(kind) | Self::Opens(kind) => match kind {
                TabKind::SignedIn => SIGNED_IN,
                TabKind::Lab => LAB,
            },
            Self::Existing(kinds) => kinds,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Component(Component),
    Engine(&'static [TabKind]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunsOn {
    pub tab: TabUse,
    pub needs: &'static [Capability],
    pub requires: &'static [Component],
    pub elsewhere: Option<Operation>,
}

impl RunsOn {
    pub fn runs_on(self, engine: Engine) -> bool {
        self.tab.kinds().contains(&engine.kind())
            && self.needs.iter().all(|capability| engine.has(*capability))
    }

    pub fn engines(self, installed: Installed) -> impl Iterator<Item = Engine> {
        installed
            .engines()
            .filter(move |engine| self.runs_on(*engine))
    }

    pub fn missing(self, installed: Installed) -> Option<Missing> {
        if let Some(component) = self
            .requires
            .iter()
            .find(|component| !installed.contains(**component))
        {
            return Some(Missing::Component(*component));
        }
        match self.tab {
            TabUse::NoTab => None,
            TabUse::OwnTabs(_) | TabUse::Existing(_) | TabUse::Opens(_) => self
                .engines(installed)
                .next()
                .is_none()
                .then_some(Missing::Engine(self.tab.kinds())),
        }
    }

    pub fn available(self, installed: Installed) -> bool {
        self.missing(installed).is_none()
    }
}

const fn broker() -> RunsOn {
    RunsOn {
        tab: TabUse::NoTab,
        needs: &[],
        requires: &[],
        elsewhere: None,
    }
}

const fn shared(needs: &'static [Capability]) -> RunsOn {
    RunsOn {
        tab: TabUse::Existing(BOTH),
        needs,
        requires: &[],
        elsewhere: None,
    }
}

const fn signed_in(tab: TabUse, needs: &'static [Capability]) -> RunsOn {
    RunsOn {
        tab,
        needs,
        requires: &[],
        elsewhere: None,
    }
}

pub const LAB_TAB_OPERATIONS: [Operation; 8] = [
    Operation::PageOpen,
    Operation::PageReload,
    Operation::PageBack,
    Operation::PageForward,
    Operation::PageGetUrl,
    Operation::PageGetTitle,
    Operation::TabSelect,
    Operation::TabClose,
];

const CORE: &[Capability] = &[Capability::Core];
const OBSERVE: &[Capability] = &[Capability::Observe];
const BROWSE: &[Capability] = &[Capability::Core, Capability::Observe];
const LOOK: &[Capability] = &[Capability::Observe, Capability::View];
const LOOKED: &[Capability] = &[Capability::View];
const INPUT: &[Capability] = &[Capability::Observe, Capability::Input];
const CREDENTIALS: &[Capability] = &[
    Capability::Observe,
    Capability::Input,
    Capability::Credentials,
];

impl Operation {
    pub fn served_by(self, engine: Engine) -> bool {
        let runs_on = self.runs_on();
        let built = match runs_on.tab {
            TabUse::Existing(_) => {
                engine.kind() != TabKind::Lab || LAB_TAB_OPERATIONS.contains(&self)
            }
            TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Opens(_) => true,
        };
        built && runs_on.runs_on(engine)
    }

    pub const fn runs_on(self) -> RunsOn {
        match self {
            Self::WebSearch | Self::WebFetch => {
                signed_in(TabUse::OwnTabs(TabKind::SignedIn), BROWSE)
            }
            Self::PageOpen
            | Self::PageBack
            | Self::PageForward
            | Self::PageReload
            | Self::PageGetUrl
            | Self::PageGetTitle
            | Self::TabClose => shared(CORE),
            Self::PageRead
            | Self::PageSnapshot
            | Self::PageFindRole
            | Self::PageFindLabel
            | Self::PageFindText
            | Self::PageWaitRef
            | Self::PageWaitUrl
            | Self::PageWaitText
            | Self::PageWaitIdle
            | Self::PageGetText
            | Self::PageGetValue
            | Self::PageGetAttribute => shared(OBSERVE),
            Self::PageLook => shared(LOOK),
            Self::PageMatch | Self::PageMeasure | Self::PageOrient => shared(LOOKED),
            Self::PageSave => shared(&[Capability::Observe, Capability::PageData]),
            Self::PageData => shared(&[Capability::PageData]),
            Self::PageClick
            | Self::PageHover
            | Self::PageCheck
            | Self::PageUncheck
            | Self::PageFill
            | Self::PageType
            | Self::PagePress
            | Self::PageDrag
            | Self::PageSelect
            | Self::PageScroll => shared(INPUT),
            Self::PageUpload => shared(&[Capability::Observe, Capability::Uploads]),
            Self::DialogAccept | Self::DialogDismiss => shared(&[Capability::Dialogs]),
            Self::PageWaitDownload => shared(&[Capability::Downloads]),
            Self::TabSelect => shared(&[]),
            Self::TabNew => RunsOn {
                elsewhere: Some(Self::LabOpen),
                ..signed_in(TabUse::Opens(TabKind::SignedIn), CORE)
            },
            Self::TabHandoff => signed_in(
                TabUse::Existing(SIGNED_IN),
                &[Capability::EncodedStream, Capability::HandoffInput],
            ),
            Self::TabTakeBack => signed_in(TabUse::Existing(SIGNED_IN), &[]),
            Self::PageFillSecret
            | Self::PageCaptureSecret
            | Self::PageCaptureReveal
            | Self::PageCaptureEnd => signed_in(TabUse::Existing(SIGNED_IN), CREDENTIALS),
            Self::LabOpen => RunsOn {
                tab: TabUse::Opens(TabKind::Lab),
                needs: CORE,
                requires: &[],
                elsewhere: Some(Self::TabNew),
            },
            Self::TabList
            | Self::LogsList
            | Self::LogsExport
            | Self::RequestStatus
            | Self::DetectionReport
            | Self::UsageReport
            | Self::MachineSetup
            | Self::ViewSetup
            | Self::ViewStatus
            | Self::SecurityStatus
            | Self::DiagnosticsCaptureStart
            | Self::DiagnosticsCaptureStatus
            | Self::DiagnosticsCaptureStop
            | Self::DiagnosticsCapturePurge => broker(),
        }
    }
}
