use betake_registry::{Capability, Installed, Operation, TabKind, TabUse};

use super::admission::{Admitted, Refusal, admit};
use super::kind::{Aim, AnyTab, EitherKind, Kind, Lab, SignedIn};

mod sealed {
    pub trait Sealed {}
}

pub trait TabCommand: sealed::Sealed {
    const OPERATION: Operation;
    type Aim: Aim;
}

pub trait OpensTab: sealed::Sealed {
    const OPERATION: Operation;
    type Kind: Kind;
}

const fn same_kind(left: TabKind, right: TabKind) -> bool {
    left as u8 == right as u8
}

const fn holds(kinds: &[TabKind], kind: TabKind) -> bool {
    let mut index = 0;
    while index < kinds.len() {
        if same_kind(kinds[index], kind) {
            return true;
        }
        index += 1;
    }
    false
}

const fn same_kinds(left: &[TabKind], right: &[TabKind]) -> bool {
    let mut index = 0;
    while index < left.len() {
        if !holds(right, left[index]) {
            return false;
        }
        index += 1;
    }
    let mut index = 0;
    while index < right.len() {
        if !holds(left, right[index]) {
            return false;
        }
        index += 1;
    }
    true
}

const fn same_capability(left: Capability, right: Capability) -> bool {
    left as u8 == right as u8
}

pub const fn declares(needs: &[Capability], call: &[Capability]) -> bool {
    let mut index = 0;
    while index < call.len() {
        let mut need = 0;
        while need < needs.len() {
            if same_capability(needs[need], call[index]) {
                return true;
            }
            need += 1;
        }
        index += 1;
    }
    false
}

pub const fn declares_or_core(needs: &[Capability], call: &[Capability]) -> bool {
    declares(&[Capability::Core], call) || declares(needs, call)
}

const fn takes(declared: TabUse, kinds: &[TabKind]) -> bool {
    match declared {
        TabUse::Existing(declared) => same_kinds(declared, kinds),
        TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Opens(_) => false,
    }
}

pub const fn opens(declared: TabUse, kind: TabKind) -> bool {
    match declared {
        TabUse::Opens(declared) => same_kind(declared, kind),
        TabUse::NoTab | TabUse::OwnTabs(_) | TabUse::Existing(_) => false,
    }
}

const fn aims_at_no_tab(declared: TabUse) -> bool {
    match declared {
        TabUse::NoTab | TabUse::OwnTabs(_) => true,
        TabUse::Existing(_) | TabUse::Opens(_) => false,
    }
}

macro_rules! served {
    (
        on_tab { $($command:ident => $aim:ident,)+ }
        opening { $($opener:ident => $kind:ident,)+ }
        aimed_at_no_tab { $($other:ident,)+ }
    ) => {
        $(
            #[derive(Debug)]
            pub enum $command {}

            impl sealed::Sealed for $command {}

            impl TabCommand for $command {
                const OPERATION: Operation = Operation::$command;
                type Aim = $aim;
            }

            const _: () = assert!(
                takes(Operation::$command.runs_on().tab, <$aim as Aim>::KINDS),
                concat!(stringify!($command), " takes other tab kinds than the registry declares")
            );
        )+

        $(
            #[derive(Debug)]
            pub enum $opener {}

            impl sealed::Sealed for $opener {}

            impl OpensTab for $opener {
                const OPERATION: Operation = Operation::$opener;
                type Kind = $kind;
            }

            const _: () = assert!(
                opens(Operation::$opener.runs_on().tab, <$kind as Kind>::KIND),
                concat!(stringify!($opener), " opens another tab kind than the registry declares")
            );
        )+

        $(
            const _: () = assert!(
                aims_at_no_tab(Operation::$other.runs_on().tab),
                concat!(stringify!($other), " takes a tab the broker does not admit")
            );
        )+

        pub enum Aimed {
            $($command(Admitted<$command>),)+
        }

        impl Aimed {
            pub const fn operation(&self) -> Operation {
                match self {
                    $(Self::$command(_) => Operation::$command,)+
                }
            }
        }

        pub fn aimed(
            operation: Operation,
            tab: &AnyTab,
            installed: Installed,
        ) -> Result<Option<Aimed>, Refusal> {
            match operation {
                $(Operation::$command => {
                    admit::<$command>(tab, installed).map(|admitted| Some(Aimed::$command(admitted)))
                })+
                $(Operation::$opener)|+ | $(Operation::$other)|+ => Ok(None),
            }
        }
    };
}

served! {
    on_tab {
        PageOpen => EitherKind,
        PageBack => EitherKind,
        PageForward => EitherKind,
        PageReload => EitherKind,
        PageRead => EitherKind,
        PageSnapshot => EitherKind,
        PageLook => EitherKind,
        PageMatch => EitherKind,
        PageMeasure => EitherKind,
        PageOrient => EitherKind,
        PageSave => EitherKind,
        PageData => EitherKind,
        PageFindRole => EitherKind,
        PageFindLabel => EitherKind,
        PageFindText => EitherKind,
        PageClick => EitherKind,
        PageHover => EitherKind,
        PageCheck => EitherKind,
        PageUncheck => EitherKind,
        PageFill => EitherKind,
        PageType => EitherKind,
        PagePress => EitherKind,
        PageDrag => EitherKind,
        PageSelect => EitherKind,
        PageScroll => EitherKind,
        PageUpload => EitherKind,
        DialogAccept => EitherKind,
        DialogDismiss => EitherKind,
        PageWaitRef => EitherKind,
        PageWaitUrl => EitherKind,
        PageWaitText => EitherKind,
        PageWaitIdle => EitherKind,
        PageWaitDownload => EitherKind,
        PageGetUrl => EitherKind,
        PageGetTitle => EitherKind,
        PageGetText => EitherKind,
        PageGetValue => EitherKind,
        PageGetAttribute => EitherKind,
        TabSelect => EitherKind,
        TabClose => EitherKind,
        TabHandoff => SignedIn,
        TabTakeBack => SignedIn,
        PageFillSecret => SignedIn,
        PageCaptureSecret => SignedIn,
        PageCaptureReveal => SignedIn,
        PageCaptureEnd => SignedIn,
    }
    opening {
        TabNew => SignedIn,
        LabOpen => Lab,
    }
    aimed_at_no_tab {
        WebSearch,
        WebFetch,
        TabList,
        LogsList,
        LogsExport,
        RequestStatus,
        DetectionReport,
        UsageReport,
        MachineSetup,
        ViewSetup,
        ViewStatus,
        SecurityStatus,
        DiagnosticsCaptureStart,
        DiagnosticsCaptureStatus,
        DiagnosticsCaptureStop,
        DiagnosticsCapturePurge,
    }
}
