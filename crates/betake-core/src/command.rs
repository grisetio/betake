use betake_protocol::{Integer, JsonString};
use betake_registry::{ArgumentName, Operation};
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
    CaptureStatus,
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
            Operation::DiagnosticsCaptureStatus => Ok(Self::CaptureStatus),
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
            | Operation::PageGetUrl
            | Operation::PageGetTitle
            | Operation::PageGetText
            | Operation::PageGetValue
            | Operation::PageGetAttribute
            | Operation::TabList
            | Operation::TabNew
            | Operation::TabSelect
            | Operation::TabClose
            | Operation::TabHandoff
            | Operation::TabTakeBack
            | Operation::MachineSetup
            | Operation::ViewSetup
            | Operation::SecurityStatus
            | Operation::DiagnosticsCaptureStart
            | Operation::DiagnosticsCaptureStop
            | Operation::DiagnosticsCapturePurge => Err(NotBuilt(operation)),
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Integer, JsonString, Object, Value};
    use betake_registry::Operation;

    use super::{Command, NotBuilt};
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
        let window = |since: i64| match parsed(
            Operation::UsageReport,
            &[("since_ms", Value::Integer(Integer::from(since)))],
        ) {
            Ok(Command::UsageReport(window)) => window.days(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            [1, 1, 2],
            [window(1), window(86_400_000), window(86_400_001)]
        );
        assert_eq!(
            Ok(7),
            parsed(Operation::UsageReport, &[]).map(|command| match command {
                Command::UsageReport(window) => window.days(),
                other => panic!("{other:?}"),
            })
        );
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
        let zero = Value::Integer(Integer::from(0));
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
            Some(&Value::Integer(Integer::from(120_000))),
            checked.object().get("queue_timeout_ms")
        );
    }
}
