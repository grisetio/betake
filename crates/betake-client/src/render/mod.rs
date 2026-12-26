mod action;
mod capture;
mod lab;
mod pages;
mod reports;
mod sign_in;
mod visual;

use betake_protocol::{
    DebugEvent, DebugEventType, DebugPhase, DebugTrace, JsonString, Object, Value,
};
use betake_registry::{Operation, PlainResult};

use crate::client::{OperationFailure, Succeeded};
use crate::command::ParsedCommand;
use crate::json;
use crate::number::Int;
use crate::python::{
    boolean, equals_text, get, get_or, has, integer, is_none, is_true, list, mapping,
    optional_string, string,
};
use crate::recovery::{format_recovery, format_warning};
use crate::streams::{Streams, To};
use crate::text::{Text, text};

const LATE_DOWNLOADS_KEY: &str = "late_downloads";
const DOWNLOAD_MAX_MEBIBYTES: usize = betake_protocol::MAX_FILE_BYTES / (1024 * 1024);
const RETURNED_TAB_FIELDS: [&str; 4] = ["outcome", "tab_id", "url", "title"];
const CLOSED_TAB_FIELDS: [&str; 3] = ["outcome", "tab_id", "detail"];
const NAVIGATION_FIELDS: [&str; 3] = ["tab_id", "final_url", "title"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("broker returned an invalid warning")]
    Warning,
    #[error("broker returned invalid truncation metadata")]
    Truncation,
    #[error("broker returned invalid next steps")]
    NextSteps,
    #[error("broker returned an invalid handoff result")]
    Handoff,
    #[error("broker returned invalid expired-cursor metadata")]
    ExpiredCursor,
    #[error("broker returned invalid log continuation metadata")]
    LogContinuation,
    #[error("broker returned an invalid detection report result")]
    DetectionReport,
    #[error("broker returned an invalid usage report result")]
    UsageReport,
    #[error("broker returned an invalid action result")]
    Action,
    #[error("broker returned an invalid saved media result")]
    Saved,
    #[error("broker returned an invalid image result")]
    Image,
    #[error("broker returned an invalid pixel box")]
    PixelBox,
    #[error("broker returned an invalid match result")]
    Match,
    #[error("broker returned an invalid orient result")]
    Orient,
    #[error("broker returned an invalid change result")]
    Change,
    #[error("broker returned an invalid dialog notice")]
    DialogNotice,
    #[error("broker returned an invalid match list result")]
    MatchList,
    #[error("broker returned an invalid modal notice")]
    ModalNotice,
    #[error("broker returned an invalid download result")]
    Download,
    #[error("broker returned an invalid shown file")]
    ShownFile,
    #[error("broker returned an invalid late download result")]
    LateDownload,
    #[error("broker returned an invalid idle result")]
    Idle,
    #[error("broker returned an invalid search result")]
    Search,
    #[error("broker returned an invalid page text notice")]
    PageText,
    #[error("broker returned an invalid fetch result")]
    Fetch,
    #[error("broker returned an invalid security status")]
    SecurityStatus,
    #[error("broker returned an invalid sign-in result")]
    SignIn,
    #[error("broker returned an invalid capture result")]
    Capture,
    #[error("broker returned an invalid bounded content result")]
    BoundedContent,
    #[error("broker returned an invalid navigation result")]
    Navigation,
    #[error("broker returned an invalid log list result")]
    LogList,
    #[error("broker returned an invalid log export result")]
    LogExport,
    #[error("broker returned an invalid tab list result")]
    TabList,
    #[error("broker returned an invalid capture status")]
    CaptureStatus,
    #[error("broker returned an invalid {} result", .0.to_uppercase())]
    Field(&'static str),
    #[error("broker returned an invalid lab engine or blocked list")]
    Lab,
}

type Rendered = Result<(), Invalid>;

fn mappings<'a>(result: &'a Object, key: &str) -> Result<Vec<&'a Object>, Invalid> {
    match result.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(rows)) => rows
            .iter()
            .map(mapping)
            .collect::<Option<Vec<_>>>()
            .ok_or(Invalid::Action),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Object(_),
        ) => Err(Invalid::Action),
    }
}

fn quoted(value: Option<&JsonString>) -> Text {
    value.map_or_else(Text::new, |value| {
        text!(" ", Text::from(value).json_quoted())
    })
}

fn quoted_if_named(value: &Value) -> Text {
    quoted(string(value))
}

fn json_text(value: &JsonString) -> Text {
    Text::from(value).json_quoted()
}

fn non_empty(value: &JsonString) -> Option<&JsonString> {
    (!value.is_empty()).then_some(value)
}

fn line_terminated(content: &JsonString) -> Text {
    let content = Text::from(content);
    if content.is_empty() || content.ends_with_newline() {
        content
    } else {
        text!(content, "\n")
    }
}

fn invocations(value: &Value) -> Option<Vec<&JsonString>> {
    list(value)?
        .iter()
        .map(|item| string(item).filter(|item| !item.is_empty()))
        .collect()
}

fn pixel_box(value: &Value) -> Result<[Int; 4], Invalid> {
    integers::<4>(value).ok_or(Invalid::PixelBox)
}

fn integers<const N: usize>(value: &Value) -> Option<[Int; N]> {
    let items: Vec<Int> = list(value)?.iter().map(integer).collect::<Option<_>>()?;
    items.try_into().ok()
}

fn warning_message(warning: &Value) -> Result<Text, Invalid> {
    let fields = mapping(warning).ok_or(Invalid::Warning)?;
    match (string(get(fields, "code")), string(get(fields, "detail"))) {
        (Some(code), Some(detail)) => Ok(format_warning(code, detail)),
        (Some(_) | None, Some(_) | None) => Err(Invalid::Warning),
    }
}

fn render_warnings(warnings: &[Value], streams: &mut Streams) -> Rendered {
    for warning in warnings {
        streams.err(&warning_message(warning)?);
    }
    Ok(())
}

fn render_debug(trace: &DebugTrace, streams: &mut Streams) {
    streams.err(&text!("debug\t", trace.trace_id.as_str(), "\n"));
    for event in trace.events.as_slice() {
        let mut fields: Vec<&str> = vec!["debug"];
        match event {
            DebugEvent::Request(phase) => {
                fields.extend([DebugEventType::Request.as_str(), phase.as_str()]);
            }
            DebugEvent::Terminal(outcome) => {
                fields.extend([
                    DebugEventType::Request.as_str(),
                    DebugPhase::Terminal.as_str(),
                    outcome.outcome().as_str(),
                ]);
                fields.extend(outcome.error_code().map(|code| code.as_str()));
            }
            DebugEvent::Diagnostic { stage, cause } => {
                fields.extend([
                    DebugEventType::Diagnostic.as_str(),
                    stage.as_str(),
                    cause.as_str(),
                ]);
            }
            DebugEvent::Recovery(phase) => {
                fields.extend([DebugEventType::Recovery.as_str(), phase.as_str()]);
            }
        }
        streams.err(&text!(fields.join("\t"), "\n"));
    }
    if trace.truncated {
        streams.err(&Text::from("debug\ttruncated\n"));
    }
}

fn render_truncation(result: &Object, streams: &mut Streams) -> Rendered {
    if !is_true(get(result, "truncated")) {
        return Ok(());
    }
    let (Some(returned), Some(total), Some(recovery)) = (
        integer(get(result, "returned_bytes")),
        integer(get(result, "total_bytes")),
        invocations(get(result, "recovery")),
    ) else {
        return Err(Invalid::Truncation);
    };
    streams.err(&text!(
        "output_truncated: returned ",
        returned,
        " of ",
        total,
        " UTF-8 bytes\n"
    ));
    if !recovery.is_empty() {
        streams.err(&Text::from("Try:\n"));
        for invocation in recovery {
            streams.err(&text!("  ", invocation, "\n"));
        }
    }
    Ok(())
}

fn render_next_steps(result: &Object, streams: &mut Streams) -> Rendered {
    let recovery = invocations(get(result, "recovery")).ok_or(Invalid::NextSteps)?;
    streams.out(&Text::from("Next:\n"));
    for invocation in recovery {
        streams.out(&text!("  ", invocation, "\n"));
    }
    Ok(())
}

fn render_view_fallback(result: &Object, streams: &mut Streams) {
    if let Some(detail) = string(get(result, "view_fallback_detail")) {
        streams.out(&text!("view_fallback: ", detail, "\n"));
    }
}

fn render_handoff_started(result: &Object, streams: &mut Streams) -> Rendered {
    let entry = if has(result, "link") {
        "link"
    } else {
        "unavailable"
    };
    let (Some(tab_id), Some(opening), Some(ends), Some(next_step), Some(viewing)) = (
        string(get(result, "tab_id")),
        string(get(result, entry)),
        string(get(result, "ends")),
        string(get(result, "next")),
        boolean(get(result, "viewing")),
    ) else {
        return Err(Invalid::Handoff);
    };
    if is_true(get(result, "already_handed_over")) {
        streams.out(&Text::from(
            "already handed over: this is that handoff; nothing new started\n",
        ));
    }
    streams.out(&text!(
        "tab_id: ", tab_id, "\n", entry, ": ", opening, "\nends: ", ends, "\n"
    ));
    streams.out(&text!(
        "view open: ",
        if viewing { "yes" } else { "no" },
        "\n"
    ));
    if let Some(warning) = string(get(result, "view_warning")) {
        streams.out(&text!("view_warning: ", warning, "\n"));
    }
    render_view_fallback(result, streams);
    let (Some(take_back), Some(again)) = (
        string(get(result, "take_back")),
        optional_string(get(result, "handoff_again")),
    ) else {
        return Err(Invalid::NextSteps);
    };
    streams.out(&text!("Next: ", next_step, ".\n"));
    if let Some(again) = again {
        streams.out(&text!("Once they say the view is fixed: ", again, "\n"));
    }
    streams.out(&text!("Only after the person replies: ", take_back, "\n"));
    Ok(())
}

fn render_dismissed_dialogs(result: &Object, to: To, streams: &mut Streams) -> Rendered {
    for dialog in mappings(result, "dialogs_dismissed")? {
        let (Some(kind), Some(message)) =
            (string(get(dialog, "kind")), string(get(dialog, "message")))
        else {
            return Err(Invalid::DialogNotice);
        };
        streams.write(
            to,
            &text!(
                "dismissed ",
                kind,
                " ",
                json_text(message),
                ", which was left unanswered, before running the command\n"
            ),
        );
    }
    Ok(())
}

fn dialog_label(row: &Object, role: &JsonString) -> Text {
    text!(role, quoted_if_named(get(row, "name")))
}

fn active_again(closed: &Object) -> Result<Text, Invalid> {
    let onto = get(closed, "onto");
    if is_none(onto) {
        return Ok(Text::new());
    }
    let onto = mapping(onto).ok_or(Invalid::ModalNotice)?;
    let role = string(get(onto, "role")).ok_or(Invalid::ModalNotice)?;
    Ok(text!("; ", dialog_label(onto, role), " is active again"))
}

fn modal_notice(row: &Object, role: &JsonString, inert: &Int) -> Text {
    let controls = if inert.equals(1) {
        Text::from("1 control behind it is")
    } else {
        text!(inert, " controls behind it are")
    };
    let click = format!("betake {}", Operation::PageClick.command().path.join(" "));
    let dismissal = match (string(get(row, "reject")), string(get(row, "close"))) {
        (Some(reject), _) => text!("refuse consent with: ", click, " ", reject),
        (None, Some(close)) => text!("close it with: ", click, " ", close),
        (None, None) => Text::from("it has no close control"),
    };
    text!(
        role,
        quoted_if_named(get(row, "name")),
        " is open and ",
        controls,
        " inert; ",
        dismissal
    )
}

fn render_modals(result: &Object, to: To, streams: &mut Streams) -> Rendered {
    render_dismissed_dialogs(result, to, streams)?;
    for row in mappings(result, "modal_dismissed")? {
        let role = string(get(row, "role")).ok_or(Invalid::ModalNotice)?;
        let done = if equals_text(get(row, "consent"), "refused") {
            "refused consent in"
        } else {
            "dismissed"
        };
        streams.write(
            to,
            &text!(
                done,
                " ",
                role,
                quoted_if_named(get(row, "name")),
                ", which covered the page, before running the command\n"
            ),
        );
    }
    let closed = get(result, "modal_closed");
    if !is_none(closed) {
        let closed = mapping(closed).ok_or(Invalid::ModalNotice)?;
        let role = string(get(closed, "role")).ok_or(Invalid::ModalNotice)?;
        let label = dialog_label(closed, role);
        streams.write(to, &text!(label, " closed", active_again(closed)?, "\n"));
    }
    let modal = get(result, "modal");
    if is_none(modal) {
        return Ok(());
    }
    let modal = mapping(modal).ok_or(Invalid::ModalNotice)?;
    let (Some(role), Some(inert)) = (string(get(modal, "role")), integer(get(modal, "inert")))
    else {
        return Err(Invalid::ModalNotice);
    };
    streams.write(to, &text!(modal_notice(modal, role, &inert), "\n"));
    Ok(())
}

fn download_failure(error: &Value) -> Option<String> {
    let reasons = [
        (
            "too_large",
            format!("larger than {DOWNLOAD_MAX_MEBIBYTES} MiB; cancelled"),
        ),
        ("failed", "the browser could not finish it".to_owned()),
        (
            "unfinished",
            "still running when the command ended; cancelled".to_owned(),
        ),
        ("unstored", "download storage is unavailable".to_owned()),
    ];
    reasons
        .into_iter()
        .find_map(|(name, reason)| equals_text(error, name).then_some(reason))
}

fn download_line(download: &Object, kept: &Text, failed: &Text) -> Result<Text, Invalid> {
    let (Some(name), Some(kind)) = (string(get(download, "name")), string(get(download, "type")))
    else {
        return Err(Invalid::Download);
    };
    let error = get(download, "error");
    if !is_none(error) {
        let reason = download_failure(error).ok_or(Invalid::Download)?;
        return Ok(text!(
            failed,
            ":",
            quoted(Some(name)),
            " ",
            kind,
            ": ",
            reason,
            "\n"
        ));
    }
    let (Some(path), Some(size)) = (
        string(get(download, "path")),
        integer(get(download, "size")),
    ) else {
        return Err(Invalid::Download);
    };
    Ok(text!(
        kept,
        ": ",
        path,
        quoted(Some(name)),
        " ",
        kind,
        " ",
        size,
        " bytes\n"
    ))
}

fn render_downloads(result: &Object, streams: &mut Streams) -> Rendered {
    for download in mappings(result, "downloads")? {
        streams.out(&download_line(
            download,
            &Text::from("downloaded"),
            &Text::from("download failed"),
        )?);
    }
    Ok(())
}

fn shown_file(result: &Object) -> Result<Option<Text>, Invalid> {
    let shown = get(result, "file");
    if is_none(shown) {
        return Ok(None);
    }
    let shown = mapping(shown).ok_or(Invalid::ShownFile)?;
    let size = get(shown, "size");
    let (Some(name), Some(kind)) = (string(get(shown, "name")), string(get(shown, "type"))) else {
        return Err(Invalid::ShownFile);
    };
    let described = text!(json_text(name), " ", kind);
    if is_none(size) {
        return Ok(Some(described));
    }
    let size = integer(size).ok_or(Invalid::ShownFile)?;
    Ok(Some(text!(described, " ", size, " bytes")))
}

fn render_shown_file(result: &Object, streams: &mut Streams) -> Rendered {
    if let Some(shown) = shown_file(result)? {
        streams.out(&text!("file: ", shown, "\n"));
    }
    Ok(())
}

fn render_idle(result: &Object, streams: &mut Streams) -> Rendered {
    match result.get("open_requests") {
        None => {}
        Some(Value::Integer(open)) if open.as_str() == "1" => {
            streams.out(&Text::from(
                "1 request is still open after 10 seconds; what it loads may be missing\n",
            ));
        }
        Some(Value::Integer(open)) => {
            streams.out(&text!(
                Int::from_integer(open),
                " requests are still open after 10 seconds; what they load may be missing\n"
            ));
        }
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        ) => return Err(Invalid::Idle),
    }
    if result.get("changing") == Some(&Value::Bool(true)) {
        streams.out(&Text::from("the page keeps changing\n"));
    }
    Ok(())
}

fn render_late_downloads(result: &Object, to: To, streams: &mut Streams) -> Rendered {
    let default_after = Value::String(JsonString::from("command"));
    for download in mappings(result, LATE_DOWNLOADS_KEY)? {
        let (Some(tab_id), Some(after)) = (
            string(get(download, "tab_id")),
            string(get_or(download, "after", &default_after)),
        ) else {
            return Err(Invalid::LateDownload);
        };
        let arrival = text!(
            "late download on ",
            tab_id,
            ", started after an earlier ",
            after
        );
        let failed = text!(arrival, ", failed");
        streams.write(to, &download_line(download, &arrival, &failed)?);
    }
    Ok(())
}

fn page_text_notice(result: &Object) -> Result<Option<&'static str>, Invalid> {
    let value = get(result, "page_text");
    if is_none(value) {
        Ok(None)
    } else if equals_text(value, "empty") {
        Ok(Some("no text: the page shows no text"))
    } else if equals_text(value, "chrome_only") {
        Ok(Some(
            "no main text: the page shows only its header, navigation, footer or dialogs",
        ))
    } else {
        Err(Invalid::PageText)
    }
}

fn render_fields(
    result: &Object,
    fields: &[&str],
    invalid: Invalid,
    streams: &mut Streams,
) -> Rendered {
    let values: Vec<&JsonString> = fields
        .iter()
        .map(|field| string(get(result, field)))
        .collect::<Option<_>>()
        .ok_or(invalid)?;
    for (field, value) in fields.iter().zip(values) {
        streams.out(&text!(field, ": ", value, "\n"));
    }
    Ok(())
}

fn render_content(result: &Object, field: &str, streams: &mut Streams) -> Rendered {
    let truncated = get_or(result, "truncated", &Value::Bool(false));
    let (Some(content), Some(_)) = (string(get(result, field)), boolean(truncated)) else {
        return Err(Invalid::BoundedContent);
    };
    render_modals(result, To::Err, streams)?;
    streams.out(&line_terminated(content));
    if let Some(notice) = page_text_notice(result)? {
        streams.out(&text!(notice, "\n"));
    }
    render_skipped_sources(result, streams)
}

fn skipped_source(source: &Object) -> Option<Text> {
    let name = string(get(source, "url")).or_else(|| string(get(source, "script")))?;
    let mut line = Text::from(name);
    if has(source, "messages") {
        let messages = integer(get(source, "messages"))?;
        let messages = messages.to_string();
        let unit = if messages == "1" {
            " message"
        } else {
            " messages"
        };
        line.push(text!(" ", messages, unit));
    }
    if has(source, "size") {
        let size = integer(get(source, "size"))?;
        line.push(text!(" ", size.to_string(), " bytes"));
    }
    Some(line)
}

fn skipped_note(note: &Object) -> Option<Text> {
    let (count, detail, next) = (
        integer(get(note, "count"))?,
        string(get(note, "detail"))?,
        string(get(note, "next"))?,
    );
    let latest: Vec<Text> = list(get(note, "latest"))?
        .iter()
        .map(|source| mapping(source).and_then(skipped_source))
        .collect::<Option<_>>()?;
    let count = count.to_string();
    let mut line = text!("skipped ", count.as_str(), " ", detail, " (", next, ")");
    let more = latest.len().to_string() != count;
    for (index, source) in latest.into_iter().enumerate() {
        line.push(Text::from(match (index, more) {
            (0, true) => ": latest ",
            (0, false) => ": ",
            _ => ", ",
        }));
        line.push(source);
    }
    line.push(Text::from("\n"));
    Some(line)
}

fn render_skipped_sources(result: &Object, streams: &mut Streams) -> Rendered {
    let notes = mappings(result, "skipped").map_err(|_| Invalid::BoundedContent)?;
    for note in notes {
        streams.out(&skipped_note(note).ok_or(Invalid::BoundedContent)?);
    }
    Ok(())
}

fn render_handoff(result: &Object, streams: &mut Streams) -> Rendered {
    let fields: &[&str] = if equals_text(get(result, "outcome"), "closed") {
        &CLOSED_TAB_FIELDS
    } else {
        &RETURNED_TAB_FIELDS
    };
    render_fields(result, fields, Invalid::Handoff, streams)?;
    render_view_fallback(result, streams);
    render_next_steps(result, streams)
}

fn render_capture_status(result: &Object, streams: &mut Streams) -> Rendered {
    let operation = string(get(result, "operation"));
    match (boolean(get(result, "active")), operation) {
        (Some(true), Some(operation)) => {
            streams.out(&text!("active ", operation, "\n"));
            Ok(())
        }
        (Some(false), _) => {
            streams.out(&Text::from("inactive\n"));
            Ok(())
        }
        (Some(true), None) | (None, _) => Err(Invalid::CaptureStatus),
    }
}

fn render_plain(command: &ParsedCommand, result: &Object, streams: &mut Streams) -> Rendered {
    let plain = command.operation.command().plain_result;
    match plain {
        PlainResult::Content(field) => render_content(result, field, streams),
        PlainResult::Navigation => {
            render_fields(result, &NAVIGATION_FIELDS, Invalid::Navigation, streams)?;
            render_shown_file(result, streams)?;
            lab::render(result, streams)?;
            render_downloads(result, streams)
        }
        PlainResult::LateDownloads => render_downloads(result, streams),
        PlainResult::HandoffStarted => render_handoff_started(result, streams),
        PlainResult::Handoff => render_handoff(result, streams),
        PlainResult::ActionChanges => action::render(result, streams),
        PlainResult::Saved => visual::render_saved(result, streams),
        PlainResult::Image => {
            visual::render_image(result, streams)?;
            render_modals(result, To::Out, streams)
        }
        PlainResult::ImageMatches => visual::render_image_matches(result, streams),
        PlainResult::RoundTurns => visual::render_round_turns(result, streams),
        PlainResult::ImageChange => visual::render_image_change(result, streams),
        PlainResult::SearchResults => pages::render_search_results(result, streams),
        PlainResult::FetchPages => pages::render_fetch_pages(result, streams),
        PlainResult::MatchList => pages::render_match_list(command, result, streams),
        PlainResult::LogList => reports::render_log_list(result, streams),
        PlainResult::LogExport(field) => reports::render_log_export(result, field, streams),
        PlainResult::TabList => reports::render_tab_list(result, streams),
        PlainResult::UsageReport => reports::render_usage_report(result, streams),
        PlainResult::DetectionReport => reports::render_detection_report(result, streams),
        PlainResult::SecurityStatus => reports::render_security_status(result, streams),
        PlainResult::CaptureStatus => render_capture_status(result, streams),
        PlainResult::SignIn => sign_in::render(result, streams),
        PlainResult::Capture => capture::render(result, streams),
        PlainResult::Field(field) => {
            let value = string(get(result, field)).ok_or(Invalid::Field(field))?;
            streams.out(&text!(value, "\n"));
            render_shown_file(result, streams)?;
            lab::render(result, streams)?;
            render_downloads(result, streams)
        }
        PlainResult::Idle => {
            render_idle(result, streams)?;
            render_shown_file(result, streams)?;
            lab::render(result, streams)?;
            render_downloads(result, streams)
        }
        PlainResult::Nothing => {
            render_shown_file(result, streams)?;
            lab::render(result, streams)?;
            render_downloads(result, streams)
        }
    }
}

fn shows_modal_notices(plain: PlainResult) -> bool {
    matches!(
        plain,
        PlainResult::Content(_)
            | PlainResult::ActionChanges
            | PlainResult::Image
            | PlainResult::MatchList
    )
}

fn document(
    request_id: Value,
    status: &str,
    body: (&str, Object),
    warnings: &[Value],
    debug: Option<&DebugTrace>,
) -> Text {
    let mut fields = Object::new();
    fields.insert("request_id", request_id);
    fields.insert("status", Value::String(JsonString::from(status)));
    fields.insert(body.0, Value::Object(body.1));
    if !warnings.is_empty() {
        fields.insert("warnings", Value::Array(warnings.to_vec()));
    }
    if let Some(trace) = debug {
        fields.insert("debug", trace.to_value());
    }
    text!(json::dumps(&fields), "\n")
}

pub fn success(command: &ParsedCommand, response: &Succeeded, streams: &mut Streams) -> Rendered {
    let shown_debug = response.debug.as_ref().filter(|_| command.debug);
    if command.json {
        streams.out(&document(
            Value::String(JsonString::from(response.request_id.as_str())),
            "succeeded",
            ("result", response.result.clone()),
            &response.warnings,
            shown_debug,
        ));
        return Ok(());
    }
    let result = &response.result;
    let plain = command.operation.command().plain_result;
    render_warnings(&response.warnings, streams)?;
    let late_downloads_to = if plain == PlainResult::LateDownloads {
        To::Out
    } else {
        To::Err
    };
    render_late_downloads(result, late_downloads_to, streams)?;
    render_truncation(result, streams)?;
    if let Some(trace) = shown_debug {
        render_debug(trace, streams);
    }
    if !shows_modal_notices(plain) {
        render_dismissed_dialogs(result, To::Err, streams)?;
    }
    render_plain(command, result, streams)
}

pub fn failure(
    command: &ParsedCommand,
    error: &OperationFailure,
    streams: &mut Streams,
) -> Rendered {
    let shown_debug = error.debug.as_ref().filter(|_| command.debug);
    if command.json {
        let mut fields = Object::new();
        fields.insert("code", Value::String(error.code.clone()));
        fields.insert("detail", Value::String(error.detail.clone()));
        let request_id = error.request_id.as_ref().map_or(Value::Null, |id| {
            Value::String(JsonString::from(id.as_str()))
        });
        streams.out(&document(
            request_id,
            "failed",
            ("error", fields),
            &error.warnings,
            shown_debug,
        ));
        return Ok(());
    }
    render_warnings(&error.warnings, streams)?;
    streams.err(&format_recovery(
        &error.code,
        &error.detail,
        command.operation,
        error.request_id.as_ref(),
    ));
    if let Some(trace) = shown_debug {
        render_debug(trace, streams);
    }
    Ok(())
}
