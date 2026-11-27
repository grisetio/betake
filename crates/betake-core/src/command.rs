use betake_protocol::{Integer, JsonString};
use betake_registry::{ArgumentName, Installed, Operation};
use thiserror::Error;

use crate::error_code::ErrorCode;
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
    CaptureStart {
        operation: JsonString,
        duration_ms: Integer,
        next_failure: bool,
    },
    CaptureStatus,
    CaptureStop,
    SecurityStatus,
    PageGetUrl {
        tab: Option<JsonString>,
    },
    PageGetTitle {
        tab: Option<JsonString>,
    },
    PageSnapshot {
        tab: Option<JsonString>,
    },
    TabList,
    TabNew {
        private: bool,
    },
    TabSelect {
        tab: JsonString,
    },
    TabClose {
        tab: JsonString,
    },
}

impl Command {
    pub const fn uses_browser(&self) -> bool {
        match self {
            Self::PageGetUrl { .. }
            | Self::PageGetTitle { .. }
            | Self::PageSnapshot { .. }
            | Self::TabList
            | Self::TabNew { .. }
            | Self::TabSelect { .. }
            | Self::TabClose { .. } => true,
            Self::RequestStatus { .. }
            | Self::LogsList(_)
            | Self::LogsExport(_)
            | Self::UsageReport(_)
            | Self::DetectionReport { .. }
            | Self::ViewStatus
            | Self::CaptureStart { .. }
            | Self::CaptureStatus
            | Self::CaptureStop
            | Self::SecurityStatus => false,
        }
    }
}

pub fn served_operation(name: &str) -> Option<Operation> {
    Operation::named(name).filter(|operation| operation.runs_on().available(Installed::SIGNED_IN))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("operation {} is unavailable", Repr::of(.0.name()))]
pub struct NotBuilt(pub Operation);

impl NotBuilt {
    pub fn code(&self) -> ErrorCode {
        ErrorCode::UnsupportedOperation
    }
}

impl Command {
    pub fn parse(operation: Operation, arguments: &CheckedArguments) -> Result<Self, NotBuilt> {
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
            Operation::SecurityStatus => Ok(Self::SecurityStatus),
            Operation::PageGetUrl => Ok(Self::PageGetUrl {
                tab: arguments.text(ArgumentName::TabId).cloned(),
            }),
            Operation::PageGetTitle => Ok(Self::PageGetTitle {
                tab: arguments.text(ArgumentName::TabId).cloned(),
            }),
            Operation::PageSnapshot
                if arguments.get(ArgumentName::Ref).is_none()
                    && !arguments.is_true(ArgumentName::Interactive) =>
            {
                Ok(Self::PageSnapshot {
                    tab: arguments.text(ArgumentName::TabId).cloned(),
                })
            }
            Operation::TabList => Ok(Self::TabList),
            Operation::TabNew if arguments.get(ArgumentName::Url).is_none() => Ok(Self::TabNew {
                private: arguments.is_true(ArgumentName::Private),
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
            Operation::WebSearch
            | Operation::WebFetch
            | Operation::PageOpen
            | Operation::PageBack
            | Operation::PageForward
            | Operation::PageReload
            | Operation::PageRead
            | Operation::PageSnapshot
            | Operation::PageLook
            | Operation::PageMatch
            | Operation::PageMeasure
            | Operation::PageOrient
            | Operation::PageSave
            | Operation::PageData
            | Operation::PageFindRole
            | Operation::PageFindLabel
            | Operation::PageFindText
            | Operation::PageClick
            | Operation::PageHover
            | Operation::PageCheck
            | Operation::PageUncheck
            | Operation::PageFill
            | Operation::PageType
            | Operation::PagePress
            | Operation::PageDrag
            | Operation::PageSelect
            | Operation::PageScroll
            | Operation::PageUpload
            | Operation::DialogAccept
            | Operation::DialogDismiss
            | Operation::PageWaitRef
            | Operation::PageWaitUrl
            | Operation::PageWaitText
            | Operation::PageWaitDownload
            | Operation::PageGetText
            | Operation::PageGetValue
            | Operation::PageGetAttribute
            | Operation::TabNew
            | Operation::TabHandoff
            | Operation::TabTakeBack
            | Operation::MachineSetup
            | Operation::ViewSetup
            | Operation::DiagnosticsCapturePurge
            | Operation::LabOpen => Err(NotBuilt(operation)),
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Integer, JsonString, Object, Value};
    use betake_registry::Operation;

    use super::{Command, NotBuilt, served_operation};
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
    fn an_operation_without_a_handler_is_refused_by_name() {
        let refusal = parsed(
            Operation::PageOpen,
            &[(
                "url",
                Value::String(JsonString::from("https://example.com/")),
            )],
        )
        .expect_err("page.open has no handler");
        assert_eq!("operation 'page.open' is unavailable", refusal.to_string());
    }

    #[test]
    fn the_broker_serves_only_the_operations_of_the_signed_in_installation() {
        assert_eq!(Some(Operation::TabNew), served_operation("tab.new"));
        assert_eq!(None, served_operation("lab.open"));
        assert_eq!(None, served_operation("page.teleport"));
    }

    #[test]
    fn lab_open_is_refused_by_name() {
        let refusal = parsed(
            Operation::LabOpen,
            &[
                ("url", Value::String(JsonString::from("http://localhost/"))),
                ("engine", Value::String(JsonString::from("chrome"))),
            ],
        )
        .expect_err("lab.open has no handler");
        assert_eq!("operation 'lab.open' is unavailable", refusal.to_string());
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
            Ok(Command::TabNew { private: true }),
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
        assert_eq!(
            Err(NotBuilt(Operation::TabNew)),
            parsed(Operation::TabNew, &[url])
        );
        assert_eq!(
            Err(NotBuilt(Operation::PageSnapshot)),
            parsed(
                Operation::PageSnapshot,
                &[("interactive", Value::Bool(true))]
            )
        );
        assert_eq!(
            Ok(Command::PageSnapshot { tab: None }),
            parsed(Operation::PageSnapshot, &[])
        );
    }

    #[test]
    fn only_page_and_tab_commands_pass_the_browser_gate() {
        let browsing = [
            parsed(Operation::PageGetTitle, &[]),
            parsed(Operation::TabList, &[]),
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
        ];
        assert!(maintenance.iter().all(|command| {
            command
                .as_ref()
                .is_ok_and(|command| !command.uses_browser())
        }));
    }
}
