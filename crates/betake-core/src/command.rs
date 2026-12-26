use std::num::NonZeroUsize;

use betake_adapter_protocol::types::CaptureVia;
use betake_observation::{FindExtent, LookupKind};
use betake_protocol::{Integer, JsonString};
use betake_registry::python_text::{code_points, is_space};
use betake_registry::{ArgumentName, Engine, Installed, Operation, is_capture_label};
use betake_values::CanonicalUrl;
use thiserror::Error;

use crate::actions::{DialogAnswer, Imaging, Input, NamedInput};
use crate::credentials::{CaptureReveal, CaptureSecret, SecretKind, SignIn};
use crate::error_code::ErrorCode;
use crate::navigation::Direction;
use crate::python_text::Repr;
use crate::wire::CheckedArguments;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSelection {
    pub failed: bool,
    pub since_ms: Option<Integer>,
    pub operation: Option<JsonString>,
    pub before_sequence: Option<Integer>,
    pub full: bool,
}

impl LogSelection {
    fn parse(arguments: &CheckedArguments) -> Self {
        Self {
            failed: arguments.is_true(ArgumentName::Failed),
            since_ms: arguments.integer(ArgumentName::SinceMs).cloned(),
            operation: arguments.text(ArgumentName::Operation).cloned(),
            before_sequence: arguments.integer(ArgumentName::BeforeSequence).cloned(),
            full: arguments.is_true(ArgumentName::Full),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportWindow {
    since_ms: u64,
}

impl ReportWindow {
    const MILLISECONDS_PER_DAY: u64 = 86_400_000;

    fn parse(arguments: &CheckedArguments) -> Self {
        Self {
            since_ms: arguments
                .integer(ArgumentName::SinceMs)
                .and_then(Integer::as_i64)
                .and_then(|since| u64::try_from(since).ok())
                .unwrap_or(0),
        }
    }

    pub const fn days(self) -> u64 {
        self.since_ms.div_ceil(Self::MILLISECONDS_PER_DAY)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitState {
    Visible,
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub kind: LookupKind,
    pub query: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inspection {
    Text,
    Value,
    Attribute { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    RequestStatus {
        request_id: JsonString,
    },
    LogsList(LogSelection),
    LogsExport(LogSelection),
    UsageReport(ReportWindow),
    DetectionReport {
        window: ReportWindow,
        by_launch: bool,
        full: bool,
    },
    ViewStatus,
    ViewSetup,
    CaptureStart {
        operation: JsonString,
        duration_ms: Integer,
        next_failure: bool,
    },
    CaptureStatus,
    CaptureStop,
    CapturePurge,
    SecurityStatus,
    PageGetUrl {
        tab: Option<JsonString>,
    },
    PageGetTitle {
        tab: Option<JsonString>,
    },
    PageSnapshot {
        tab: Option<JsonString>,
        scope: Option<JsonString>,
        interactive: bool,
        full: bool,
    },
    PageRead {
        tab: Option<JsonString>,
        scope: Option<JsonString>,
        full: bool,
    },
    PageData {
        tab: Option<JsonString>,
        source: Option<String>,
        find: Option<String>,
        path: Option<String>,
        full: bool,
    },
    PageSave {
        tab: Option<JsonString>,
        reference: Option<JsonString>,
    },
    PageOpen {
        tab: Option<JsonString>,
        url: CanonicalUrl,
    },
    PageReload {
        tab: Option<JsonString>,
    },
    PageTraverse {
        tab: Option<JsonString>,
        direction: Direction,
    },
    PageFind {
        tab: Option<JsonString>,
        lookup: Lookup,
        extent: FindExtent,
        with_url: bool,
    },
    PageInspect {
        tab: Option<JsonString>,
        reference: JsonString,
        inspection: Inspection,
        full: bool,
    },
    PageWaitUrl {
        tab: Option<JsonString>,
        url_glob: String,
        timeout_ms: u64,
    },
    PageWaitText {
        tab: Option<JsonString>,
        text: String,
        timeout_ms: u64,
    },
    PageWaitIdle {
        tab: Option<JsonString>,
    },
    PageWaitRef {
        tab: Option<JsonString>,
        reference: JsonString,
        state: WaitState,
        timeout_ms: u64,
    },
    TabList,
    TabNew {
        private: bool,
        url: Option<CanonicalUrl>,
    },
    LabOpen {
        url: CanonicalUrl,
        engine: Option<Engine>,
    },
    TabSelect {
        tab: JsonString,
    },
    TabClose {
        tab: JsonString,
    },
    TabHandoff {
        tab: Option<JsonString>,
        reason: JsonString,
        timeout_ms: Integer,
    },
    TabTakeBack {
        tab: Option<JsonString>,
    },
    MachineSetup,
    PageInput {
        tab: Option<JsonString>,
        input: Input,
    },
    PageNamedInput {
        tab: Option<JsonString>,
        named: NamedInput,
    },
    PageFillSecret {
        tab: Option<JsonString>,
        sign_in: SignIn,
    },
    PageCaptureSecret {
        tab: Option<JsonString>,
        capture: CaptureSecret,
    },
    PageCaptureReveal {
        tab: Option<JsonString>,
        reveal: CaptureReveal,
    },
    PageCaptureEnd {
        tab: Option<JsonString>,
    },
    DialogAnswer {
        tab: Option<JsonString>,
        answer: DialogAnswer,
    },
    PageWaitDownload,
    PageImage {
        tab: Option<JsonString>,
        imaging: Imaging,
    },
    WebSearch {
        query: String,
        limit: i64,
        private: bool,
    },
    WebFetch {
        urls: Vec<CanonicalUrl>,
        from_byte: usize,
        full: bool,
        find: Option<String>,
        private: bool,
    },
}

impl Command {
    pub const fn uses_browser(&self) -> bool {
        match self {
            Self::PageGetUrl { .. }
            | Self::PageGetTitle { .. }
            | Self::PageSnapshot { .. }
            | Self::PageRead { .. }
            | Self::PageData { .. }
            | Self::PageSave { .. }
            | Self::PageOpen { .. }
            | Self::PageReload { .. }
            | Self::PageTraverse { .. }
            | Self::PageFind { .. }
            | Self::PageInspect { .. }
            | Self::PageWaitUrl { .. }
            | Self::PageWaitText { .. }
            | Self::PageWaitIdle { .. }
            | Self::PageWaitRef { .. }
            | Self::TabList
            | Self::TabNew { .. }
            | Self::TabSelect { .. }
            | Self::TabClose { .. }
            | Self::TabHandoff { .. }
            | Self::PageInput { .. }
            | Self::PageNamedInput { .. }
            | Self::PageFillSecret { .. }
            | Self::PageCaptureSecret { .. }
            | Self::PageCaptureReveal { .. }
            | Self::PageCaptureEnd { .. }
            | Self::DialogAnswer { .. }
            | Self::PageImage { .. }
            | Self::WebSearch { .. }
            | Self::WebFetch { .. } => true,
            Self::PageWaitDownload
            | Self::RequestStatus { .. }
            | Self::LogsList(_)
            | Self::LogsExport(_)
            | Self::UsageReport(_)
            | Self::DetectionReport { .. }
            | Self::ViewStatus
            | Self::ViewSetup
            | Self::CaptureStart { .. }
            | Self::CaptureStatus
            | Self::CaptureStop
            | Self::CapturePurge
            | Self::SecurityStatus
            | Self::TabTakeBack { .. }
            | Self::LabOpen { .. }
            | Self::MachineSetup => false,
        }
    }
}

pub fn served_operation(name: &str, installed: Installed) -> Option<Operation> {
    Operation::named(name).filter(|operation| operation.runs_on().available(installed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("operation {} is unavailable", Repr::of(.0.name()))]
pub struct NotBuilt(pub Operation);

impl NotBuilt {
    pub fn code(&self) -> ErrorCode {
        ErrorCode::UnsupportedOperation
    }
}

fn utf8(arguments: &CheckedArguments, name: ArgumentName) -> Option<String> {
    arguments.text(name).and_then(JsonString::to_utf8)
}

fn required_text(arguments: &CheckedArguments, name: ArgumentName) -> String {
    utf8(arguments, name).unwrap_or_default()
}

fn required_json(arguments: &CheckedArguments, name: ArgumentName) -> JsonString {
    arguments
        .text(name)
        .cloned()
        .unwrap_or_else(|| JsonString::from(""))
}

fn milliseconds(arguments: &CheckedArguments, name: ArgumentName) -> u64 {
    arguments
        .integer(name)
        .and_then(Integer::as_i64)
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0)
}

fn address(arguments: &CheckedArguments) -> Option<CanonicalUrl> {
    utf8(arguments, ArgumentName::Url).and_then(|url| CanonicalUrl::parse(&url).ok())
}

fn addresses(arguments: &CheckedArguments) -> Option<Vec<CanonicalUrl>> {
    let Some(betake_protocol::Value::Array(items)) = arguments.get(ArgumentName::Urls) else {
        return None;
    };
    items
        .iter()
        .map(|item| match item {
            betake_protocol::Value::String(text) => text
                .to_utf8()
                .and_then(|url| CanonicalUrl::parse(&url).ok()),
            betake_protocol::Value::Null
            | betake_protocol::Value::Bool(_)
            | betake_protocol::Value::Integer(_)
            | betake_protocol::Value::Float(_)
            | betake_protocol::Value::Array(_)
            | betake_protocol::Value::Object(_) => None,
        })
        .collect()
}

fn capture_label(arguments: &CheckedArguments) -> Result<Option<String>, NotBuilt> {
    let refused = NotBuilt(Operation::PageCaptureSecret);
    let Some(label) = arguments.text(ArgumentName::Label) else {
        return Ok(None);
    };
    if !is_capture_label(label) {
        return Err(refused);
    }
    let points: Vec<u32> = code_points(label).collect();
    let first = points.iter().position(|point| !is_space(*point));
    let last = points.iter().rposition(|point| !is_space(*point));
    first
        .zip(last)
        .and_then(|(first, last)| points.get(first..=last))
        .and_then(|kept| {
            kept.iter()
                .map(|point| char::from_u32(*point))
                .collect::<Option<String>>()
        })
        .map(Some)
        .ok_or(refused)
}

fn capture_via(arguments: &CheckedArguments) -> Option<CaptureVia> {
    utf8(arguments, ArgumentName::Via)
        .map_or(Some(CaptureVia::Auto), |via| CaptureVia::from_name(&via))
}

fn find(arguments: &CheckedArguments, kind: LookupKind, query: ArgumentName) -> Command {
    let extent = if arguments.is_true(ArgumentName::Full) {
        FindExtent::Full
    } else {
        FindExtent::Limit(
            usize::try_from(milliseconds(arguments, ArgumentName::Limit))
                .ok()
                .and_then(NonZeroUsize::new)
                .unwrap_or(NonZeroUsize::MIN),
        )
    };
    Command::PageFind {
        tab: arguments.text(ArgumentName::TabId).cloned(),
        lookup: Lookup {
            kind,
            query: required_text(arguments, query),
            name: match kind {
                LookupKind::Role => utf8(arguments, ArgumentName::Name),
                LookupKind::Label | LookupKind::Text => None,
            },
        },
        extent,
        with_url: arguments.is_true(ArgumentName::WithUrl),
    }
}

fn inspect(arguments: &CheckedArguments, inspection: Inspection) -> Command {
    Command::PageInspect {
        tab: arguments.text(ArgumentName::TabId).cloned(),
        reference: required_json(arguments, ArgumentName::Ref),
        inspection,
        full: arguments.is_true(ArgumentName::Full),
    }
}

impl Command {
    pub fn parse(operation: Operation, arguments: &CheckedArguments) -> Result<Self, NotBuilt> {
        let tab = || arguments.text(ArgumentName::TabId).cloned();
        match operation {
            Operation::RequestStatus => Ok(Self::RequestStatus {
                request_id: arguments
                    .text(ArgumentName::RequestId)
                    .cloned()
                    .unwrap_or_else(|| JsonString::from("")),
            }),
            Operation::LogsList => Ok(Self::LogsList(LogSelection::parse(arguments))),
            Operation::LogsExport => Ok(Self::LogsExport(LogSelection::parse(arguments))),
            Operation::UsageReport => Ok(Self::UsageReport(ReportWindow::parse(arguments))),
            Operation::DetectionReport => Ok(Self::DetectionReport {
                window: ReportWindow::parse(arguments),
                by_launch: arguments.is_true(ArgumentName::ByLaunch),
                full: arguments.is_true(ArgumentName::Full),
            }),
            Operation::ViewStatus => Ok(Self::ViewStatus),
            Operation::ViewSetup => Ok(Self::ViewSetup),
            Operation::DiagnosticsCaptureStart => Ok(Self::CaptureStart {
                operation: arguments
                    .text(ArgumentName::Operation)
                    .cloned()
                    .unwrap_or_else(|| JsonString::from("")),
                duration_ms: arguments
                    .integer(ArgumentName::DurationMs)
                    .cloned()
                    .unwrap_or_else(|| Integer::from(0_i64)),
                next_failure: arguments.is_true(ArgumentName::NextFailure),
            }),
            Operation::DiagnosticsCaptureStatus => Ok(Self::CaptureStatus),
            Operation::DiagnosticsCaptureStop => Ok(Self::CaptureStop),
            Operation::DiagnosticsCapturePurge => Ok(Self::CapturePurge),
            Operation::SecurityStatus => Ok(Self::SecurityStatus),
            Operation::PageGetUrl => Ok(Self::PageGetUrl {
                tab: arguments.text(ArgumentName::TabId).cloned(),
            }),
            Operation::PageGetTitle => Ok(Self::PageGetTitle {
                tab: arguments.text(ArgumentName::TabId).cloned(),
            }),
            Operation::PageSnapshot => Ok(Self::PageSnapshot {
                tab: tab(),
                scope: arguments.text(ArgumentName::Ref).cloned(),
                interactive: arguments.is_true(ArgumentName::Interactive),
                full: arguments.is_true(ArgumentName::Full),
            }),
            Operation::PageRead => Ok(Self::PageRead {
                tab: tab(),
                scope: arguments.text(ArgumentName::Ref).cloned(),
                full: arguments.is_true(ArgumentName::Full),
            }),
            Operation::PageData => Ok(Self::PageData {
                tab: tab(),
                source: utf8(arguments, ArgumentName::Source),
                find: utf8(arguments, ArgumentName::Find),
                path: utf8(arguments, ArgumentName::Path),
                full: arguments.is_true(ArgumentName::Full),
            }),
            Operation::PageSave => Ok(Self::PageSave {
                tab: tab(),
                reference: arguments.text(ArgumentName::Ref).cloned(),
            }),
            Operation::PageOpen => match address(arguments) {
                Some(url) => Ok(Self::PageOpen { tab: tab(), url }),
                None => Err(NotBuilt(operation)),
            },
            Operation::PageReload => Ok(Self::PageReload { tab: tab() }),
            Operation::PageBack => Ok(Self::PageTraverse {
                tab: tab(),
                direction: Direction::Back,
            }),
            Operation::PageForward => Ok(Self::PageTraverse {
                tab: tab(),
                direction: Direction::Forward,
            }),
            Operation::PageFindRole => Ok(find(arguments, LookupKind::Role, ArgumentName::Role)),
            Operation::PageFindLabel => Ok(find(arguments, LookupKind::Label, ArgumentName::Label)),
            Operation::PageFindText => Ok(find(arguments, LookupKind::Text, ArgumentName::Text)),
            Operation::PageGetText => Ok(inspect(arguments, Inspection::Text)),
            Operation::PageGetValue => Ok(inspect(arguments, Inspection::Value)),
            Operation::PageGetAttribute => Ok(inspect(
                arguments,
                Inspection::Attribute {
                    name: required_text(arguments, ArgumentName::Name),
                },
            )),
            Operation::PageWaitUrl => Ok(Self::PageWaitUrl {
                tab: tab(),
                url_glob: required_text(arguments, ArgumentName::UrlGlob),
                timeout_ms: milliseconds(arguments, ArgumentName::TimeoutMs),
            }),
            Operation::PageWaitText => Ok(Self::PageWaitText {
                tab: tab(),
                text: required_text(arguments, ArgumentName::Text),
                timeout_ms: milliseconds(arguments, ArgumentName::TimeoutMs),
            }),
            Operation::PageWaitIdle => Ok(Self::PageWaitIdle { tab: tab() }),
            Operation::PageWaitRef => Ok(Self::PageWaitRef {
                tab: tab(),
                reference: required_json(arguments, ArgumentName::Ref),
                state: match utf8(arguments, ArgumentName::State).as_deref() {
                    Some("hidden") => WaitState::Hidden,
                    Some(_) | None => WaitState::Visible,
                },
                timeout_ms: milliseconds(arguments, ArgumentName::TimeoutMs),
            }),
            Operation::TabList => Ok(Self::TabList),
            Operation::TabNew => Ok(Self::TabNew {
                private: arguments.is_true(ArgumentName::Private),
                url: address(arguments),
            }),
            Operation::TabSelect => Ok(Self::TabSelect {
                tab: arguments
                    .text(ArgumentName::TabId)
                    .cloned()
                    .unwrap_or_else(|| JsonString::from("")),
            }),
            Operation::TabClose => Ok(Self::TabClose {
                tab: arguments
                    .text(ArgumentName::TabId)
                    .cloned()
                    .unwrap_or_else(|| JsonString::from("")),
            }),
            Operation::TabHandoff => Ok(Self::TabHandoff {
                tab: arguments.text(ArgumentName::TabId).cloned(),
                reason: arguments
                    .text(ArgumentName::Reason)
                    .cloned()
                    .unwrap_or_else(|| JsonString::from("")),
                timeout_ms: arguments
                    .integer(ArgumentName::TimeoutMs)
                    .cloned()
                    .unwrap_or_else(|| Integer::from(3_600_000_i64)),
            }),
            Operation::TabTakeBack => Ok(Self::TabTakeBack {
                tab: arguments.text(ArgumentName::TabId).cloned(),
            }),
            Operation::MachineSetup => Ok(Self::MachineSetup),
            Operation::WebSearch => Ok(Self::WebSearch {
                query: required_text(arguments, ArgumentName::Query),
                limit: arguments
                    .integer(ArgumentName::Limit)
                    .and_then(Integer::as_i64)
                    .unwrap_or(8),
                private: arguments.is_true(ArgumentName::Private),
            }),
            Operation::WebFetch => match addresses(arguments) {
                Some(urls) => Ok(Self::WebFetch {
                    urls,
                    from_byte: usize::try_from(milliseconds(arguments, ArgumentName::FromByte))
                        .unwrap_or(0),
                    full: arguments.is_true(ArgumentName::Full),
                    find: utf8(arguments, ArgumentName::Find),
                    private: arguments.is_true(ArgumentName::Private),
                }),
                None => Err(NotBuilt(operation)),
            },
            Operation::PageClick
            | Operation::PageHover
            | Operation::PageCheck
            | Operation::PageUncheck
            | Operation::PageFill
            | Operation::PageType
            | Operation::PagePress
            | Operation::PageDrag
            | Operation::PageSelect
            | Operation::PageScroll
            | Operation::PageUpload => match NamedInput::parse(operation, arguments) {
                Some(named) => Ok(Self::PageNamedInput { tab: tab(), named }),
                None => Input::parse(operation, arguments)
                    .map(|input| Self::PageInput { tab: tab(), input })
                    .ok_or(NotBuilt(operation)),
            },
            Operation::PageFillSecret => {
                let secret = utf8(arguments, ArgumentName::Secret)
                    .and_then(|kind| SecretKind::parse(&kind).ok())
                    .ok_or(NotBuilt(operation))?;
                Ok(Self::PageFillSecret {
                    tab: tab(),
                    sign_in: SignIn {
                        reference: required_json(arguments, ArgumentName::Ref),
                        secret,
                        item: utf8(arguments, ArgumentName::Item),
                        purpose: utf8(arguments, ArgumentName::Purpose),
                    },
                })
            }
            Operation::PageCaptureSecret => Ok(Self::PageCaptureSecret {
                tab: tab(),
                capture: CaptureSecret {
                    reference: arguments.text(ArgumentName::Ref).cloned(),
                    label: capture_label(arguments)?,
                    via: capture_via(arguments).ok_or(NotBuilt(operation))?,
                },
            }),
            Operation::PageCaptureReveal => Ok(Self::PageCaptureReveal {
                tab: tab(),
                reveal: CaptureReveal {
                    reference: arguments.text(ArgumentName::Ref).cloned(),
                },
            }),
            Operation::PageCaptureEnd => Ok(Self::PageCaptureEnd { tab: tab() }),
            Operation::DialogAccept => Ok(Self::DialogAnswer {
                tab: tab(),
                answer: DialogAnswer::Accept {
                    text: utf8(arguments, ArgumentName::Text),
                },
            }),
            Operation::DialogDismiss => Ok(Self::DialogAnswer {
                tab: tab(),
                answer: DialogAnswer::Dismiss,
            }),
            Operation::PageWaitDownload => Ok(Self::PageWaitDownload),
            Operation::PageLook
            | Operation::PageMatch
            | Operation::PageMeasure
            | Operation::PageOrient => Imaging::parse(operation, arguments)
                .map(|imaging| Self::PageImage {
                    tab: tab(),
                    imaging,
                })
                .ok_or(NotBuilt(operation)),
            Operation::LabOpen => match address(arguments) {
                Some(url) => Ok(Self::LabOpen {
                    url,
                    engine: utf8(arguments, ArgumentName::Engine)
                        .and_then(|name| Engine::named(&name)),
                }),
                None => Err(NotBuilt(operation)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::CaptureVia;
    use betake_observation::{FindExtent, LookupKind};
    use betake_protocol::{Integer, JsonString, Object, Value};
    use betake_registry::{Component, Engine, Installed, Operation, WIRE_INTEGER_LIMIT};
    use betake_values::CanonicalUrl;

    use super::{Command, Inspection, Lookup, NotBuilt, WaitState, served_operation};
    use crate::actions::{
        DialogAnswer, Drag, ImageBox, ImageOffset, ImagePoint, Imaging, Input, ScrollWay,
    };
    use crate::credentials::{CaptureReveal, CaptureSecret, SecretKind, SignIn};
    use crate::navigation::Direction;
    use crate::wire::{WireError, check};

    fn parsed(operation: Operation, arguments: &[(&str, Value)]) -> Result<Command, NotBuilt> {
        let mut object = Object::new();
        for (name, value) in arguments {
            object.insert(*name, value.clone());
        }
        let checked = check(operation.command(), &object).expect("valid arguments");
        Command::parse(operation, &checked)
    }

    #[test]
    fn a_report_window_rounds_up_to_whole_days() {
        let days = |arguments: &[(&str, Value)]| {
            if let Ok(Command::UsageReport(window)) = parsed(Operation::UsageReport, arguments) {
                Some(window.days())
            } else {
                None
            }
        };
        let since = |since: i64| days(&[("since_ms", Value::Integer(Integer::from(since)))]);
        assert_eq!(
            [Some(1), Some(1), Some(2)],
            [since(1), since(86_400_000), since(86_400_001)]
        );
        assert_eq!(Some(7), days(&[]));
    }

    #[test]
    fn fill_secret_builds_a_sign_in_with_its_ref_kind_item_and_purpose() {
        let text = |value: &str| Value::String(JsonString::from(value));
        let fill = parsed(
            Operation::PageFillSecret,
            &[
                ("ref", text("@e4")),
                ("secret", text("field:account_number")),
                ("tab_id", text("tab-2")),
            ],
        );
        assert_eq!(
            Ok(Command::PageFillSecret {
                tab: Some(JsonString::from("tab-2")),
                sign_in: SignIn {
                    reference: JsonString::from("@e4"),
                    secret: SecretKind::Field("account_number".to_owned()),
                    item: None,
                    purpose: None,
                },
            }),
            fill
        );
        let chosen = parsed(
            Operation::PageFillSecret,
            &[
                ("ref", text("@e5")),
                ("secret", text("password")),
                ("item", text("bw-3f2a")),
                ("purpose", text("pay rent")),
            ],
        );
        assert_eq!(
            Ok(Command::PageFillSecret {
                tab: None,
                sign_in: SignIn {
                    reference: JsonString::from("@e5"),
                    secret: SecretKind::Password,
                    item: Some("bw-3f2a".to_owned()),
                    purpose: Some("pay rent".to_owned()),
                },
            }),
            chosen
        );
        let mut unknown = Object::new();
        unknown.insert("ref", text("@e4"));
        unknown.insert("secret", text("pin"));
        assert!(check(Operation::PageFillSecret.command(), &unknown).is_err());
    }

    #[test]
    fn capture_builds_its_ref_trimmed_label_and_way_with_auto_by_default() {
        let text = |value: &str| Value::String(JsonString::from(value));
        assert_eq!(
            Ok(Command::PageCaptureSecret {
                tab: Some(JsonString::from("tab-2")),
                capture: CaptureSecret {
                    reference: Some(JsonString::from("@e4")),
                    label: Some("Cloudflare API token".to_owned()),
                    via: CaptureVia::Clipboard,
                },
            }),
            parsed(
                Operation::PageCaptureSecret,
                &[
                    ("ref", text("@e4")),
                    ("label", text("  Cloudflare API token ")),
                    ("via", text("clipboard")),
                    ("tab_id", text("tab-2")),
                ],
            )
        );
        assert_eq!(
            Ok(Command::PageCaptureSecret {
                tab: None,
                capture: CaptureSecret {
                    reference: None,
                    label: None,
                    via: CaptureVia::Auto,
                },
            }),
            parsed(Operation::PageCaptureSecret, &[])
        );
        assert_eq!(
            Ok(Command::PageCaptureReveal {
                tab: None,
                reveal: CaptureReveal {
                    reference: Some(JsonString::from("@e9")),
                },
            }),
            parsed(Operation::PageCaptureReveal, &[("ref", text("@e9"))])
        );
        assert_eq!(
            Ok(Command::PageCaptureEnd {
                tab: Some(JsonString::from("tab-3")),
            }),
            parsed(Operation::PageCaptureEnd, &[("tab_id", text("tab-3"))])
        );
        for command in [
            Command::PageCaptureSecret {
                tab: None,
                capture: CaptureSecret {
                    reference: None,
                    label: None,
                    via: CaptureVia::Dom,
                },
            },
            Command::PageCaptureReveal {
                tab: None,
                reveal: CaptureReveal { reference: None },
            },
            Command::PageCaptureEnd { tab: None },
        ] {
            assert!(command.uses_browser());
        }
    }

    #[test]
    fn capture_refuses_an_unknown_way_and_a_label_that_is_blank_long_or_unprintable() {
        let text = |value: &str| Value::String(JsonString::from(value));
        let refused = |name: &str, value: &str| {
            let mut arguments = Object::new();
            arguments.insert(name, text(value));
            check(Operation::PageCaptureSecret.command(), &arguments)
                .err()
                .map(|refusal| refusal.to_string())
        };
        assert!(refused("via", "screen").is_some());
        for label in [
            "",
            "   ",
            "tab\tlabel",
            "zero\u{200b}width",
            &"a".repeat(129),
        ] {
            assert_eq!(
                Some("LABEL must be 1 to 128 printable characters".to_owned()),
                refused("label", label),
                "{label:?}"
            );
        }
        assert_eq!(None, refused("label", &"a".repeat(128)));
        assert_eq!(None, refused("via", "dom"));
    }

    #[test]
    fn the_broker_serves_the_operations_of_its_installation() {
        let signed_in = Installed::SIGNED_IN;
        let chrome = signed_in.with(Component::Engine(Engine::ChromeForTesting));
        assert_eq!(
            Some(Operation::TabNew),
            served_operation("tab.new", signed_in)
        );
        assert_eq!(None, served_operation("lab.open", signed_in));
        assert_eq!(
            Some(Operation::LabOpen),
            served_operation("lab.open", chrome)
        );
        assert_eq!(None, served_operation("page.teleport", chrome));
    }

    #[test]
    fn lab_open_names_its_address_and_the_engine_asked_for() {
        let url = (
            "url",
            Value::String(JsonString::from("http://localhost:8000")),
        );
        let engine = ("engine", Value::String(JsonString::from("chrome")));
        assert_eq!(
            Ok(Command::LabOpen {
                url: CanonicalUrl::parse("http://localhost:8000/").unwrap(),
                engine: Some(Engine::ChromeForTesting),
            }),
            parsed(Operation::LabOpen, &[url.clone(), engine])
        );
        assert_eq!(
            Ok(Command::LabOpen {
                url: CanonicalUrl::parse("http://localhost:8000/").unwrap(),
                engine: None,
            }),
            parsed(Operation::LabOpen, &[url])
        );
    }

    #[test]
    fn an_engine_argument_names_a_lab_engine() {
        let engine = |name: &str| {
            let mut object = Object::new();
            object.insert("url", Value::String(JsonString::from("http://localhost/")));
            object.insert("engine", Value::String(JsonString::from(name)));
            check(Operation::LabOpen.command(), &object).map_err(|refusal| refusal.to_string())
        };
        assert!(engine("chrome").is_ok());
        assert!(engine("webkit").is_ok());
        let invalid = Err("engine has an invalid engine value".to_owned());
        assert_eq!(invalid, engine("firefox"));
        assert_eq!(invalid, engine("Chrome"));
    }

    #[test]
    fn wire_arguments_are_refused_in_the_words_of_the_python_registry() {
        let refused = |operation: Operation, arguments: &[(&str, Value)]| {
            let mut object = Object::new();
            for (name, value) in arguments {
                object.insert(*name, value.clone());
            }
            check(operation.command(), &object)
                .expect_err("refused")
                .to_string()
        };
        let zero = Value::Integer(Integer::from(0_i64));
        assert_eq!(
            "before_sequence has an invalid positive_integer value",
            refused(Operation::LogsList, &[("before_sequence", zero.clone())])
        );
        assert_eq!(
            "unknown arguments: a, b",
            refused(Operation::LogsList, &[("b", zero.clone()), ("a", zero)])
        );
        assert_eq!(
            "missing required arguments: request_id",
            refused(Operation::RequestStatus, &[])
        );
        assert_eq!(
            "failed has an invalid boolean value",
            refused(Operation::LogsList, &[("failed", Value::Null)])
        );
        assert!(matches!(
            check(Operation::PageClick.command(), &Object::new()),
            Err(WireError::Rule(_))
        ));
    }

    #[test]
    fn a_fetch_reads_from_any_byte_the_wire_can_carry_and_from_the_first() {
        let from = |byte: Value| {
            let urls = vec![Value::String(JsonString::from("https://example.com/"))];
            let mut arguments = Object::new();
            arguments.insert("urls", Value::Array(urls));
            arguments.insert("from_byte", byte);
            check(Operation::WebFetch.command(), &arguments)
                .map(|checked| Command::parse(Operation::WebFetch, &checked))
                .map_err(|refusal| refusal.to_string())
        };
        for (byte, expected) in [(0_i64, 0_usize), (1, 1), (12_000, 12_000)] {
            let Ok(Ok(Command::WebFetch { from_byte, .. })) =
                from(Value::Integer(Integer::from(byte)))
            else {
                panic!("byte {byte} was refused");
            };
            assert_eq!(expected, from_byte);
        }
        for byte in [
            Value::Integer(Integer::from(-1_i64)),
            Value::Integer(Integer::from(WIRE_INTEGER_LIMIT + 1)),
            Value::Bool(false),
        ] {
            assert_eq!(
                Err("from_byte has an invalid non_negative_integer value".to_owned()),
                from(byte)
            );
        }
    }

    #[test]
    fn defaults_fill_what_the_request_left_out() {
        let checked = check(Operation::DetectionReport.command(), &Object::new()).expect("valid");
        let names: Vec<String> = checked
            .object()
            .iter()
            .map(|(name, _)| name.to_string())
            .collect();
        assert_eq!(
            ["since_ms", "by_launch", "full", "queue_timeout_ms"],
            names.as_slice()
        );
        assert_eq!(
            Some(&Value::Integer(Integer::from(120_000_i64))),
            checked.object().get("queue_timeout_ms")
        );
    }

    #[test]
    fn a_browser_command_is_parsed_only_in_the_forms_the_broker_serves() {
        let tab = |name: &str| ("tab_id", Value::String(JsonString::from(name)));
        assert_eq!(
            Ok(Command::PageGetUrl {
                tab: Some(JsonString::from("tab-2"))
            }),
            parsed(Operation::PageGetUrl, &[tab("tab-2")])
        );
        assert_eq!(
            Ok(Command::TabNew {
                private: true,
                url: None
            }),
            parsed(Operation::TabNew, &[("private", Value::Bool(true))])
        );
        assert_eq!(
            Ok(Command::TabClose {
                tab: JsonString::from("tab-1")
            }),
            parsed(Operation::TabClose, &[tab("tab-1")])
        );
        let url = (
            "url",
            Value::String(JsonString::from("https://example.com/")),
        );
        let canonical = CanonicalUrl::parse("https://example.com/").expect("a url");
        assert_eq!(
            Ok(Command::TabNew {
                private: false,
                url: Some(canonical.clone())
            }),
            parsed(Operation::TabNew, std::slice::from_ref(&url))
        );
        assert_eq!(
            Ok(Command::PageOpen {
                tab: None,
                url: canonical
            }),
            parsed(Operation::PageOpen, &[url])
        );
        assert_eq!(
            Ok(Command::PageSnapshot {
                tab: None,
                scope: Some(JsonString::from("@e3")),
                interactive: true,
                full: false
            }),
            parsed(
                Operation::PageSnapshot,
                &[
                    ("interactive", Value::Bool(true)),
                    ("ref", Value::String(JsonString::from("@e3")))
                ]
            )
        );
        assert_eq!(
            Ok(Command::PageTraverse {
                tab: None,
                direction: Direction::Forward
            }),
            parsed(Operation::PageForward, &[])
        );
    }

    #[test]
    fn a_find_takes_its_limit_unless_it_asks_for_everything() {
        let role = ("role", Value::String(JsonString::from("link")));
        let name = ("name", Value::String(JsonString::from("Next")));
        let Ok(Command::PageFind {
            lookup,
            extent,
            with_url,
            ..
        }) = parsed(Operation::PageFindRole, &[role.clone(), name.clone()])
        else {
            panic!("a find");
        };
        assert_eq!(
            Lookup {
                kind: LookupKind::Role,
                query: "link".to_owned(),
                name: Some("Next".to_owned())
            },
            lookup
        );
        assert!(matches!(extent, FindExtent::Limit(limit) if limit.get() == 100));
        assert!(!with_url);
        let full = parsed(
            Operation::PageFindRole,
            &[role, ("full", Value::Bool(true))],
        );
        assert!(matches!(
            full,
            Ok(Command::PageFind {
                extent: FindExtent::Full,
                ..
            })
        ));
        let label = parsed(
            Operation::PageFindLabel,
            &[("label", Value::String(JsonString::from("Email")))],
        );
        assert!(matches!(
            label,
            Ok(Command::PageFind {
                lookup: Lookup {
                    kind: LookupKind::Label,
                    name: None,
                    ..
                },
                ..
            })
        ));
    }

    #[test]
    fn a_wait_carries_its_own_timeout_to_the_engine() {
        let waited = parsed(
            Operation::PageWaitRef,
            &[
                ("ref", Value::String(JsonString::from("@e1"))),
                ("state", Value::String(JsonString::from("hidden"))),
                ("timeout_ms", Value::Integer(Integer::from(2_500_i64))),
            ],
        );
        assert_eq!(
            Ok(Command::PageWaitRef {
                tab: None,
                reference: JsonString::from("@e1"),
                state: WaitState::Hidden,
                timeout_ms: 2_500
            }),
            waited
        );
        assert!(matches!(
            parsed(
                Operation::PageGetAttribute,
                &[
                    ("ref", Value::String(JsonString::from("@e1"))),
                    ("name", Value::String(JsonString::from("href")))
                ]
            ),
            Ok(Command::PageInspect { inspection: Inspection::Attribute { name }, .. }) if name == "href"
        ));
    }

    #[test]
    fn only_page_and_tab_commands_pass_the_browser_gate() {
        let browsing = [
            parsed(Operation::PageGetTitle, &[]),
            parsed(Operation::TabList, &[]),
            parsed(
                Operation::TabHandoff,
                &[("reason", Value::String(JsonString::from("Sign in")))],
            ),
        ];
        assert!(
            browsing
                .iter()
                .all(|command| command.as_ref().is_ok_and(Command::uses_browser))
        );
        let maintenance = [
            parsed(Operation::SecurityStatus, &[]),
            parsed(Operation::DiagnosticsCaptureStop, &[]),
            parsed(Operation::ViewStatus, &[]),
            parsed(Operation::TabTakeBack, &[]),
            parsed(Operation::MachineSetup, &[]),
        ];
        assert!(maintenance.iter().all(|command| {
            command
                .as_ref()
                .is_ok_and(|command| !command.uses_browser())
        }));
    }

    #[test]
    fn handoff_take_back_and_machine_setup_parse_their_arguments() {
        assert_eq!(
            Ok(Command::TabHandoff {
                tab: Some(JsonString::from("tab-2")),
                reason: JsonString::from("Sign in"),
                timeout_ms: Integer::from(60_000_i64),
            }),
            parsed(
                Operation::TabHandoff,
                &[
                    ("tab_id", Value::String(JsonString::from("tab-2"))),
                    ("reason", Value::String(JsonString::from("Sign in"))),
                    ("timeout_ms", Value::Integer(Integer::from(60_000_i64))),
                ]
            )
        );
        assert_eq!(
            Ok(Command::TabHandoff {
                tab: None,
                reason: JsonString::from("Solve captcha"),
                timeout_ms: Integer::from(3_600_000_i64),
            }),
            parsed(
                Operation::TabHandoff,
                &[("reason", Value::String(JsonString::from("Solve captcha")))]
            )
        );
        assert_eq!(
            Ok(Command::TabTakeBack {
                tab: Some(JsonString::from("tab-2")),
            }),
            parsed(
                Operation::TabTakeBack,
                &[("tab_id", Value::String(JsonString::from("tab-2")))]
            )
        );
        assert_eq!(
            Ok(Command::MachineSetup),
            parsed(Operation::MachineSetup, &[])
        );
    }

    fn integers(values: &[i64]) -> Value {
        Value::Array(
            values
                .iter()
                .map(|value| Value::Integer(Integer::from(*value)))
                .collect(),
        )
    }

    fn string(text: &str) -> Value {
        Value::String(JsonString::from(text))
    }

    #[test]
    fn input_commands_carry_their_ref_points_and_text() {
        assert_eq!(
            Ok(Command::PageInput {
                tab: None,
                input: Input::Click {
                    reference: None,
                    at: Some(ImagePoint { x: 3, y: 4 })
                },
            }),
            parsed(Operation::PageClick, &[("at", integers(&[3, 4]))])
        );
        assert_eq!(
            Ok(Command::PageInput {
                tab: None,
                input: Input::Fill {
                    reference: JsonString::from("@e2"),
                    text: "hi".to_owned()
                },
            }),
            parsed(
                Operation::PageFill,
                &[("ref", string("@e2")), ("text", string("hi"))]
            )
        );
        assert_eq!(
            Ok(Command::PageInput {
                tab: None,
                input: Input::Scroll {
                    reference: None,
                    direction: ScrollWay::Up,
                    pixels: 40
                },
            }),
            parsed(
                Operation::PageScroll,
                &[
                    ("direction", string("up")),
                    ("pixels", Value::Integer(Integer::from(40_i64)))
                ]
            )
        );
    }

    #[test]
    fn a_drag_keeps_each_of_its_endpoints_and_flags() {
        let Ok(Command::PageInput {
            input: Input::Drag(drag),
            ..
        }) = parsed(
            Operation::PageDrag,
            &[
                ("from_point", integers(&[1, 2])),
                ("by", integers(&[5, -6])),
                ("hold", Value::Bool(true)),
                ("measure", integers(&[0, 0, 10, 20])),
            ],
        )
        else {
            panic!("page.drag parses");
        };
        assert_eq!(
            Drag {
                reference: None,
                to_ref: None,
                from_point: Some(ImagePoint { x: 1, y: 2 }),
                to_point: None,
                by: Some(ImageOffset { x: 5, y: -6 }),
                hold: true,
                release: false,
                measure: Some(ImageBox {
                    x: 0,
                    y: 0,
                    width: 10,
                    height: 20
                }),
            },
            drag
        );
    }

    #[test]
    fn dialog_image_and_download_commands_parse() {
        assert_eq!(
            Ok(Command::DialogAnswer {
                tab: None,
                answer: DialogAnswer::Accept {
                    text: Some("yes".to_owned())
                },
            }),
            parsed(Operation::DialogAccept, &[("text", string("yes"))])
        );
        assert_eq!(
            Ok(Command::DialogAnswer {
                tab: None,
                answer: DialogAnswer::Dismiss
            }),
            parsed(Operation::DialogDismiss, &[])
        );
        assert_eq!(
            Ok(Command::PageWaitIdle {
                tab: Some(JsonString::from("tab-2"))
            }),
            parsed(
                Operation::PageWaitIdle,
                &[("idle", Value::Bool(true)), ("tab_id", string("tab-2"))]
            )
        );
        assert_eq!(
            Ok(Command::PageWaitDownload),
            parsed(
                Operation::PageWaitDownload,
                &[("download", Value::Bool(true))]
            )
        );
        assert_eq!(
            Ok(Command::PageImage {
                tab: None,
                imaging: Imaging::Match {
                    boxes: vec![ImageBox {
                        x: 1,
                        y: 2,
                        width: 3,
                        height: 4
                    }],
                    within: None,
                    loose: true,
                },
            }),
            parsed(
                Operation::PageMatch,
                &[
                    ("boxes", Value::Array(vec![integers(&[1, 2, 3, 4])])),
                    ("loose", Value::Bool(true)),
                ]
            )
        );
    }
}
