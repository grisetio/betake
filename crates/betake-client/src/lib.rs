mod client;
mod clock;
mod command;
pub mod install_config;
mod json;
mod number;
mod python;
mod recovery;
mod render;
mod session;
mod setup;
mod streams;
mod text;
mod violation;

use betake_protocol::{Object, Value};
use betake_registry::{Operation, PlainResult};

pub use crate::client::{DispatchError, dispatch_to};
pub use crate::command::{ParsedCommand, Usage};
use crate::streams::Streams;
use crate::text::{Text, text};

pub const SUCCEEDED: u8 = 0;
pub const FAILED: u8 = 1;
pub const REFUSED: u8 = setup::REFUSED;

const FORMER_NAME_NOTICE: &str = "live-web is now betake and this name stopped working on 2026-11-25; run the same command with betake\n";

const FILLED: &[&str] = &["filled"];
const CAPTURE_DONE: &[&str] = &["captured", "revealed", "ended"];

fn any_page_read(result: &Object) -> bool {
    let Some(Value::Array(pages)) = result.get("pages") else {
        return false;
    };
    pages.iter().any(|page| {
        if let Value::Object(page) = page {
            matches!(page.get("error"), None | Some(Value::Null))
        } else {
            false
        }
    })
}

fn exit_status(operation: Operation, result: &Object) -> u8 {
    let succeeded = match operation.command().plain_result {
        PlainResult::SignIn => FILLED,
        PlainResult::Capture => CAPTURE_DONE,
        PlainResult::FetchPages => {
            return if any_page_read(result) {
                SUCCEEDED
            } else {
                FAILED
            };
        }
        PlainResult::Nothing
        | PlainResult::Content(_)
        | PlainResult::Field(_)
        | PlainResult::Navigation
        | PlainResult::ActionChanges
        | PlainResult::MatchList
        | PlainResult::LogList
        | PlainResult::LogExport(_)
        | PlainResult::CaptureStatus
        | PlainResult::SecurityStatus
        | PlainResult::TabList
        | PlainResult::DetectionReport
        | PlainResult::UsageReport
        | PlainResult::SearchResults
        | PlainResult::Image
        | PlainResult::ImageMatches
        | PlainResult::ImageChange
        | PlainResult::RoundTurns
        | PlainResult::Saved
        | PlainResult::Handoff
        | PlainResult::HandoffStarted
        | PlainResult::LateDownloads
        | PlainResult::Idle => return SUCCEEDED,
    };
    if let Some(Value::String(status)) = result.get("status")
        && status
            .to_utf8()
            .is_some_and(|status| succeeded.contains(&status.as_str()))
    {
        SUCCEEDED
    } else {
        FAILED
    }
}

fn completed(command: &ParsedCommand, usage: &Usage, streams: &mut Streams) -> u8 {
    if command.operation == Operation::ViewSetup {
        return setup::view_setup(streams);
    }
    let (rendered, status) = match client::dispatch(command, usage) {
        Ok(response) => {
            let status = exit_status(command.operation, &response.result);
            (render::success(command, &response, streams), status)
        }
        Err(DispatchError::Operation(failure)) => {
            (render::failure(command, &failure, streams), FAILED)
        }
        Err(DispatchError::Local(line)) => {
            streams.err(&text!("betake: ", line, "\n"));
            return FAILED;
        }
    };
    match rendered {
        Ok(()) => status,
        Err(invalid) => {
            streams.err(&text!("betake: ", invalid.to_string(), "\n"));
            FAILED
        }
    }
}

fn with_standard_streams(act: impl FnOnce(&mut Streams) -> u8) -> u8 {
    let Ok(mut streams) = Streams::standard() else {
        return FAILED;
    };
    let status = act(&mut streams);
    if streams.finish() { status } else { FAILED }
}

pub fn run(command: &ParsedCommand, usage: &Usage) -> u8 {
    with_standard_streams(|streams| completed(command, usage, streams))
}

pub fn refuse_former_name() -> u8 {
    with_standard_streams(|streams| {
        streams.err(&Text::from(FORMER_NAME_NOTICE));
        REFUSED
    })
}

#[cfg(test)]
mod tests {
    use betake_protocol::{Object, Value};
    use betake_registry::Operation;

    use super::exit_status;

    #[test]
    fn a_fetch_exits_successfully_only_when_a_page_was_read() {
        let page = |error: Option<Value>| {
            let mut page = Object::new();
            page.insert("url", Value::String("https://example.com/".into()));
            if let Some(error) = error {
                page.insert("error", error);
            }
            Value::Object(page)
        };
        let failure = || Some(Value::Object(Object::new()));
        for (pages, expected) in [
            (vec![page(None)], 0),
            (vec![page(Some(Value::Null))], 0),
            (vec![page(failure()), page(None)], 0),
            (vec![page(None), page(failure())], 0),
            (vec![page(failure())], 1),
            (vec![page(failure()), page(failure())], 1),
        ] {
            let mut result = Object::new();
            result.insert("pages", Value::Array(pages));
            assert_eq!(
                expected,
                exit_status(Operation::WebFetch, &result),
                "{result:?}"
            );
        }
    }

    #[test]
    fn only_a_filled_secret_exits_successfully() {
        let mut result = Object::new();
        assert_eq!(1, exit_status(Operation::PageFillSecret, &result));
        result.insert("status", Value::Bool(true));
        assert_eq!(1, exit_status(Operation::PageFillSecret, &result));
        for (status, expected) in [
            ("filled", 0),
            ("needs_approval", 1),
            ("ambiguous_item", 1),
            ("needs_2fa/totp_missing", 1),
            ("denied", 1),
            ("origin_mismatch", 1),
            ("unsafe_form", 1),
            ("not_sign_in", 1),
            ("vault_locked", 1),
            ("vault_unavailable", 1),
            ("unknown", 1),
        ] {
            result.insert("status", Value::String(status.into()));
            assert_eq!(
                expected,
                exit_status(Operation::PageFillSecret, &result),
                "{status}"
            );
        }
    }

    #[test]
    fn ordinary_fills_do_not_require_a_sign_in_status() {
        let mut result = Object::new();
        assert_eq!(0, exit_status(Operation::PageFill, &result));
        result.insert("status", Value::String("denied".into()));
        assert_eq!(0, exit_status(Operation::PageFill, &result));
    }

    #[test]
    fn only_a_captured_revealed_or_ended_capture_exits_successfully() {
        let operations = [
            Operation::PageCaptureSecret,
            Operation::PageCaptureReveal,
            Operation::PageCaptureEnd,
        ];
        let mut result = Object::new();
        for operation in operations {
            assert_eq!(1, exit_status(operation, &result), "{operation:?}");
        }
        result.insert("status", Value::Bool(true));
        for operation in operations {
            assert_eq!(1, exit_status(operation, &result), "{operation:?}");
        }
        for (status, expected) in [
            ("captured", 0),
            ("revealed", 0),
            ("ended", 0),
            ("empty", 1),
            ("masked", 1),
            ("invalid_value", 1),
            ("quota_reached", 1),
            ("origin_mismatch", 1),
            ("not_capturable", 1),
            ("vault_locked", 1),
            ("vault_unavailable", 1),
            ("capture_unknown", 1),
            ("denied", 1),
            ("filled", 1),
        ] {
            result.insert("status", Value::String(status.into()));
            for operation in operations {
                assert_eq!(
                    expected,
                    exit_status(operation, &result),
                    "{operation:?} {status}"
                );
            }
        }
    }
}
