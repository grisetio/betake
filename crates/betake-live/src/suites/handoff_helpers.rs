use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::slice2_helpers::{Checks as _, text, write_fixture};
use super::slice4_helpers::{create_tab, forward_input, run_script};
use crate::broker::{error_of, open_command_request, receive_message, result_of};
use crate::clock;
use crate::firefox_case::Driver;
use crate::handoff_viewer::{ScriptedViewer, StreamedFrame};
use crate::registry::{CaseContext, CaseError, CaseOutcome};
use betake_adapter_protocol::TabId;
use betake_adapter_protocol::types;

pub const EVENT_TIMEOUT: Duration = Duration::from_secs(10);
pub const REASON: &str = "Enter the code we texted you";
pub const TAKEN_BACK: &str = "The agent took the tab back. You can close this tab.";
pub const READY_PREFIX: &str = "ready:";
pub const VIEWER_GONE: Duration = Duration::from_millis(500);
const STATUS: &str = "() => document.getElementById('status').textContent";
const ENDING_CONTROLS: &str =
    "() => ['done', 'cancel'].some((id) => document.getElementById(id) !== null)";
const TAKE_BACK_DEADLINE: Duration = Duration::from_secs(10);
const LANDING_POLL: Duration = Duration::from_millis(50);
const WAIT_POLL: Duration = Duration::from_millis(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const TAB_HANDED_OVER: &str = "tab_handed_over";

static REQUESTS: AtomicU64 = AtomicU64::new(1);

pub fn io_failure(error: io::Error) -> CaseError {
    CaseError::error("OSError", error)
}

pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = clock::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if clock::now() >= deadline {
            return false;
        }
        clock::pause(WAIT_POLL);
    }
}

pub fn waited(ctx: &CaseContext<'_>, what: &str, condition: impl FnMut() -> bool) -> CaseOutcome {
    if wait_until(EVENT_TIMEOUT, condition) {
        return Ok(());
    }
    ctx.fail(format!(
        "{what} did not happen in time; the page reported {:?}",
        ctx.pages.input_events()
    ))
}

pub fn has_prefix(ctx: &CaseContext<'_>, prefix: &str) -> bool {
    ctx.pages
        .input_events()
        .iter()
        .any(|event| event.starts_with(prefix))
}

pub fn first_with_prefix(ctx: &CaseContext<'_>, prefix: &str) -> CaseOutcome<String> {
    match ctx
        .pages
        .input_events()
        .into_iter()
        .find_map(|event| event.strip_prefix(prefix).map(str::to_owned))
    {
        Some(rest) => Ok(rest),
        None => ctx.fail(format!("the page reported nothing starting {prefix:?}")),
    }
}

pub fn opened(
    ctx: &mut CaseContext<'_>,
    name: &str,
    html: &str,
    loaded_prefix: &str,
) -> CaseOutcome<(String, String)> {
    let url = write_fixture(ctx, name, html)?;
    let session = ctx.session_name("agent");
    let opened = ctx.session_result(&session, &["tab", "new", &url])?;
    waited(ctx, &format!("a {loaded_prefix:?} report"), || {
        has_prefix(ctx, loaded_prefix)
    })?;
    Ok((session, text(&opened["tab_id"])))
}

pub fn terminal(
    ctx: &CaseContext<'_>,
    session: &str,
    operation: &str,
    arguments: Value,
) -> CaseOutcome<Value> {
    let request_id = format!("{operation}-{}", REQUESTS.fetch_add(1, Ordering::Relaxed));
    let mut connection = open_command_request(
        &ctx.socket_path(),
        Some(session),
        &request_id,
        operation,
        arguments,
        REQUEST_TIMEOUT,
        false,
    )?;
    let accepted = receive_message(&mut connection)?;
    ctx.assert_eq_shown("accepted", &accepted["type"], &accepted)?;
    Ok(receive_message(&mut connection)?)
}

pub fn command(
    ctx: &CaseContext<'_>,
    session: &str,
    operation: &str,
    arguments: Value,
) -> CaseOutcome<Value> {
    let message = terminal(ctx, session, operation, arguments)?;
    if message.get("result").is_none() {
        return ctx.fail(format!("{operation} failed: {}", error_of(&message)));
    }
    Ok(result_of(&message))
}

pub fn begin_handoff(ctx: &CaseContext<'_>, session: &str, extra: Value) -> CaseOutcome<String> {
    let mut arguments = Map::new();
    arguments.insert("reason".into(), Value::from(REASON));
    if let Value::Object(extra) = extra {
        arguments.extend(extra);
    }
    let started = command(ctx, session, "tab.handoff", Value::Object(arguments))?;
    Ok(text(&started["link"]))
}

pub fn take_back(ctx: &CaseContext<'_>, session: &str, tab_id: Option<&str>) -> CaseOutcome<Value> {
    let arguments = tab_id.map_or_else(|| json!({}), |tab_id| json!({"tab_id": tab_id}));
    let deadline = clock::now() + TAKE_BACK_DEADLINE;
    loop {
        let message = terminal(ctx, session, "tab.take_back", arguments.clone())?;
        let still_landing =
            message["status"] == "failed" && error_of(&message)["code"] == TAB_HANDED_OVER;
        if !still_landing || clock::now() > deadline {
            if message.get("result").is_none() {
                return ctx.fail(format!("tab.take_back failed: {}", error_of(&message)));
            }
            return Ok(result_of(&message));
        }
        clock::pause(LANDING_POLL);
    }
}

pub fn take_back_watching(
    ctx: &CaseContext<'_>,
    session: &str,
    viewer: &mut ScriptedViewer,
    tab_id: Option<&str>,
) -> CaseOutcome<(Value, Value)> {
    let taken_back = take_back(ctx, session, tab_id)?;
    let ended = viewer
        .receive_message("ended", EVENT_TIMEOUT)
        .map_err(io_failure)?;
    Ok((taken_back, ended))
}

pub fn take_back_from(
    ctx: &CaseContext<'_>,
    session: &str,
    viewer: &mut ScriptedViewer,
) -> CaseOutcome {
    let (taken_back, _) = take_back_watching(ctx, session, viewer, None)?;
    ctx.assert_eq_shown("taken_back", &taken_back["outcome"], &taken_back)
}

pub fn viewer(url: &str) -> CaseOutcome<ScriptedViewer> {
    ScriptedViewer::open(url).map_err(io_failure)
}

pub fn assert_event(ctx: &CaseContext<'_>, event: &str) -> CaseOutcome {
    if ctx.pages.wait_for_input_event(event, EVENT_TIMEOUT) {
        return Ok(());
    }
    ctx.fail(format!(
        "{event:?} did not arrive; the page reported {:?}",
        ctx.pages.input_events()
    ))
}

pub fn events_since(ctx: &CaseContext<'_>, start: usize) -> Vec<String> {
    ctx.pages.input_events().split_off(start)
}

pub fn idle_for(ctx: &CaseContext<'_>, length: Duration) -> Vec<String> {
    let start = ctx.pages.input_events().len();
    clock::pause(length);
    events_since(ctx, start)
}

pub fn watch_stream(
    ctx: &CaseContext<'_>,
    viewer: &mut ScriptedViewer,
    length: Duration,
) -> CaseOutcome<(Vec<String>, Vec<StreamedFrame>)> {
    let start = ctx.pages.input_events().len();
    let mut received = Vec::new();
    let deadline = clock::now() + length;
    while clock::now() < deadline {
        received.push(viewer.receive_frame().map_err(io_failure)?);
    }
    Ok((events_since(ctx, start), received))
}

pub fn end_stream(mut viewer: ScriptedViewer) {
    viewer.close();
    clock::pause(VIEWER_GONE);
}

pub struct ViewerBrowser {
    driver: Driver,
    tab: TabId,
}

impl ViewerBrowser {
    pub fn open(ctx: &mut CaseContext<'_>, url: &str) -> CaseOutcome<Self> {
        let mut driver = ctx.started(None)?;
        let tab = create_tab(&mut driver, Some(url))?.tab_id;
        Ok(Self { driver, tab })
    }

    pub fn forward(&mut self, event: types::ForwardedInput) -> CaseOutcome {
        Ok(forward_input(&mut self.driver, &self.tab, event)?)
    }

    pub fn script(&mut self, script: &str) -> CaseOutcome<Value> {
        run_script(&mut self.driver, &self.tab, script)
    }

    pub fn status(&mut self) -> CaseOutcome<String> {
        Ok(text(&self.script(STATUS)?))
    }

    pub fn has_ending_controls(&mut self) -> CaseOutcome<bool> {
        Ok(self.script(ENDING_CONTROLS)? == Value::Bool(true))
    }

    pub fn close(self) {
        drop(self.driver);
        clock::pause(VIEWER_GONE);
    }
}
