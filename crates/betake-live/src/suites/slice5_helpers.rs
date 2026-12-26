use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use betake_adapter_protocol::types::{self, AdapterError, ErrorCode};
use betake_adapter_protocol::{FiniteF64, Json, TabId, ops};
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Map, Number, Value, json};

use crate::adapter::{LiveAdapter, LiveAdapterError};
use crate::clock;
use crate::engine::{
    BrowsingSettings, Environ, LOOPBACK_ONLY_PREFS, PROXY_PORT_PREFS, Prefs, QUIET_STARTUP_PREFS,
    executable_in_app, process_environ,
};
use crate::firefox_case::{DEFAULT_PROBE, FixtureServer};
use crate::fixtures::{HttpServer, Request, Response};
use crate::harness::left_commands;
use crate::process_table::{
    ProcessRecord, descendants, kill, process_records, process_snapshot, release_tree_acls,
};
use crate::registry::{CaseContext, CaseError, CaseOutcome, PrefValue, shown};
use crate::report::ascii_escaped;
use crate::run::{Completed, run_captured, wait_until};
use crate::tempdir::{TempDir, harness_temporary_directory};

pub const PATCHED_FIREFOX_ISSUE: &str = "#289";
pub const IOREG: &str = "/usr/sbin/ioreg";
pub const OSASCRIPT: &str = "/usr/bin/osascript";
pub const DEFAULTS: &str = "/usr/bin/defaults";
pub const PLUTIL: &str = "/usr/bin/plutil";
pub const PGREP: &str = "/usr/bin/pgrep";
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
pub const LOG_TAIL_CHARS: usize = 4000;
pub const STOP_TIMEOUT: Duration = Duration::from_secs(15);
pub const HOST_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub const NANOSECONDS_PER_SECOND: f64 = 1_000_000_000.0;
pub const DISPLAY_COPROCESSORS_COMMAND: [&str; 7] =
    [IOREG, "-a", "-r", "-c", "AppleDCPExpert", "-d", "1"];
pub const HID_SYSTEM_COMMAND: [&str; 7] = [IOREG, "-a", "-r", "-c", "IOHIDSystem", "-d", "1"];
pub const DISPLAY_COPROCESSOR_OFF: f64 = 0.0;

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn firefox_fixtures() -> PathBuf {
    repository().join("fixtures").join("firefox_fixtures")
}

pub fn os_error(error: impl std::fmt::Display) -> CaseError {
    CaseError::error("OSError", error)
}

pub fn runtime_error(error: impl std::fmt::Display) -> CaseError {
    CaseError::error("RuntimeError", error)
}

pub fn json_error(error: impl std::fmt::Display) -> CaseError {
    CaseError::error("JSONDecodeError", error)
}

pub fn seconds(value: f64) -> Duration {
    Duration::from_secs_f64(value.max(0.0))
}

pub fn py_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

pub fn py_number(number: &Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    if let Some(integer) = number.as_u64() {
        return integer.to_string();
    }
    number.as_f64().map_or_else(|| number.to_string(), py_float)
}

pub fn py_repr(value: &Value) -> String {
    match value {
        Value::String(text) => format!("'{text}'"),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(py_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, item)| format!("'{key}': {}", py_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) => py_text(value),
    }
}

pub fn py_text(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(number) => py_number(number),
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => py_repr(value),
    }
}

pub fn python_dumps(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => py_number(number),
        Value::String(text) => ascii_escaped(&Value::from(text.as_str()).to_string()),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(python_dumps)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, item)| format!(
                    "{}: {}",
                    ascii_escaped(&Value::from(key.as_str()).to_string()),
                    python_dumps(item)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
    }
}

pub fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

pub fn json_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Int(integer) => Value::from(*integer),
        Json::Float(float) => Number::from_f64(float.get()).map_or(Value::Null, Value::Number),
        Json::String(text) => Value::String(text.clone()),
        Json::Array(items) => Value::Array(items.iter().map(json_value).collect()),
        Json::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, item)| (key.to_owned(), json_value(item)))
                .collect(),
        ),
    }
}

pub fn error_code(error: &LiveAdapterError) -> Option<ErrorCode> {
    match error {
        LiveAdapterError::Failed { error, .. } => match error {
            AdapterError::Failed(failure) => Some(failure.code),
            AdapterError::DriverFailure(failure) => Some(failure.code),
            AdapterError::Covered(_) => Some(ErrorCode::InvalidTarget),
            AdapterError::NavigationFailed(_)
            | AdapterError::LaunchFailed(_)
            | AdapterError::AddonRefused(_)
            | AdapterError::MachineSetupFailed(_)
            | AdapterError::ObservationFailed(_)
            | AdapterError::UnsupportedCodec
            | AdapterError::ViewerShown
            | AdapterError::DeadlineExpired
            | AdapterError::Cancelled
            | AdapterError::Unexpected(_) => None,
        },
        LiveAdapterError::Gone(_)
        | LiveAdapterError::Timeout(_)
        | LiveAdapterError::File { .. }
        | LiveAdapterError::Send(_) => None,
    }
}

pub fn is_adapter_error(error: &LiveAdapterError) -> bool {
    match error {
        LiveAdapterError::Failed { .. } => true,
        LiveAdapterError::Gone(_)
        | LiveAdapterError::Timeout(_)
        | LiveAdapterError::File { .. }
        | LiveAdapterError::Send(_) => false,
    }
}

pub fn point(x: f64, y: f64) -> CaseOutcome<types::Point> {
    match (FiniteF64::new(x), FiniteF64::new(y)) {
        (Some(x), Some(y)) => Ok(types::Point { x, y }),
        (None, _) | (_, None) => Err(CaseError::error(
            "ValueError",
            format!("{x}, {y} is not a finite point"),
        )),
    }
}

pub trait Browse {
    fn create_tab(
        &mut self,
        url: Option<&str>,
        jar: Option<&str>,
    ) -> Result<types::Tab, LiveAdapterError>;
    fn navigate(&mut self, tab_id: &TabId, url: &str) -> Result<types::Tab, LiveAdapterError>;
    fn close_tab(&mut self, tab_id: &TabId) -> Result<(), LiveAdapterError>;
    fn get_title(&mut self, tab_id: &TabId) -> Result<String, LiveAdapterError>;
    fn get_url(&mut self, tab_id: &TabId) -> Result<String, LiveAdapterError>;
    fn check_health(&mut self) -> Result<(), LiveAdapterError>;
    fn run_page_script(&mut self, tab_id: &TabId, script: &str) -> Result<Value, LiveAdapterError>;
    fn settle(
        &mut self,
        tab_id: &TabId,
        quiet_ms: i64,
        timeout_ms: i64,
    ) -> Result<(), LiveAdapterError>;
    fn capture(&mut self, tab_id: &TabId) -> Result<types::PageSnapshot, LiveAdapterError>;
    fn find(
        &mut self,
        tab_id: &TabId,
        kind: types::LookupKind,
        query: &str,
        name: Option<&str>,
    ) -> Result<Vec<types::ElementMatch>, LiveAdapterError>;
    fn page_data(&mut self, tab_id: &TabId) -> Result<types::PageData, LiveAdapterError>;
    fn received_media(
        &mut self,
        tab_id: &TabId,
        url: &str,
    ) -> Result<Option<types::MediaBody>, LiveAdapterError>;
    fn read_current_page_signals(
        &mut self,
        tab_id: &TabId,
    ) -> Result<types::PageSignals, LiveAdapterError>;
    fn read_page_signals(
        &mut self,
        tab_id: &TabId,
        load: types::PageLoad,
    ) -> Result<types::PageSignals, LiveAdapterError>;
    fn forward_input(
        &mut self,
        tab_id: &TabId,
        event: types::ForwardedInput,
    ) -> Result<(), LiveAdapterError>;
}

impl Browse for LiveAdapter {
    fn create_tab(
        &mut self,
        url: Option<&str>,
        jar: Option<&str>,
    ) -> Result<types::Tab, LiveAdapterError> {
        self.call(
            ops::CreateTab {
                url: url.map(str::to_owned),
                tab_id: None,
                jar: jar.map(str::to_owned),
            },
            None,
        )
    }

    fn navigate(&mut self, tab_id: &TabId, url: &str) -> Result<types::Tab, LiveAdapterError> {
        self.call(
            ops::Navigate {
                tab_id: tab_id.clone(),
                url: url.to_owned(),
                wait_until: types::LoadState::Domcontentloaded,
            },
            None,
        )
    }

    fn close_tab(&mut self, tab_id: &TabId) -> Result<(), LiveAdapterError> {
        self.call(
            ops::CloseTab {
                tab_id: tab_id.clone(),
            },
            None,
        )
    }

    fn get_title(&mut self, tab_id: &TabId) -> Result<String, LiveAdapterError> {
        self.call(
            ops::GetTitle {
                tab_id: tab_id.clone(),
            },
            None,
        )
    }

    fn get_url(&mut self, tab_id: &TabId) -> Result<String, LiveAdapterError> {
        self.call(
            ops::GetUrl {
                tab_id: tab_id.clone(),
            },
            None,
        )
    }

    fn check_health(&mut self) -> Result<(), LiveAdapterError> {
        self.call(ops::CheckHealth {}, None)
    }

    fn run_page_script(&mut self, tab_id: &TabId, script: &str) -> Result<Value, LiveAdapterError> {
        self.call(
            ops::RunPageScript {
                tab_id: tab_id.clone(),
                script: script.to_owned(),
                argument: Json::Null,
            },
            None,
        )
        .map(|result| json_value(&result))
    }

    fn settle(
        &mut self,
        tab_id: &TabId,
        quiet_ms: i64,
        timeout_ms: i64,
    ) -> Result<(), LiveAdapterError> {
        self.call(
            ops::Settle {
                tab_id: tab_id.clone(),
                include_frames: false,
                quiet_ms,
                timeout_ms,
            },
            None,
        )
    }

    fn capture(&mut self, tab_id: &TabId) -> Result<types::PageSnapshot, LiveAdapterError> {
        self.call(
            ops::Capture {
                tab_id: tab_id.clone(),
                target: None,
            },
            None,
        )
    }

    fn find(
        &mut self,
        tab_id: &TabId,
        kind: types::LookupKind,
        query: &str,
        name: Option<&str>,
    ) -> Result<Vec<types::ElementMatch>, LiveAdapterError> {
        self.call(
            ops::Find {
                tab_id: tab_id.clone(),
                kind,
                query: query.to_owned(),
                name: name.map(str::to_owned),
                limit: None,
            },
            None,
        )
    }

    fn page_data(&mut self, tab_id: &TabId) -> Result<types::PageData, LiveAdapterError> {
        self.call(
            ops::PageData {
                tab_id: tab_id.clone(),
                quiet_ms: 150,
                hold_ms: 1_000,
                timeout_ms: 1_000,
            },
            None,
        )
    }

    fn received_media(
        &mut self,
        tab_id: &TabId,
        url: &str,
    ) -> Result<Option<types::MediaBody>, LiveAdapterError> {
        self.call(
            ops::ReceivedMedia {
                tab_id: tab_id.clone(),
                url: url.to_owned(),
            },
            None,
        )
    }

    fn read_current_page_signals(
        &mut self,
        tab_id: &TabId,
    ) -> Result<types::PageSignals, LiveAdapterError> {
        self.call(
            ops::ReadCurrentPageSignals {
                tab_id: tab_id.clone(),
            },
            None,
        )
    }

    fn read_page_signals(
        &mut self,
        tab_id: &TabId,
        load: types::PageLoad,
    ) -> Result<types::PageSignals, LiveAdapterError> {
        self.call(
            ops::ReadPageSignals {
                tab_id: tab_id.clone(),
                load,
            },
            None,
        )
    }

    fn forward_input(
        &mut self,
        tab_id: &TabId,
        event: types::ForwardedInput,
    ) -> Result<(), LiveAdapterError> {
        self.call(
            ops::ForwardInput {
                tab_id: tab_id.clone(),
                event,
            },
            None,
        )
    }
}

pub fn profile_after_flag(command: &str) -> Option<String> {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let at = tokens.iter().position(|token| *token == "-profile")?;
    tokens.get(at + 1).map(|token| (*token).to_owned())
}

pub fn main_profiles(adapter: &LiveAdapter) -> BTreeSet<String> {
    let profile = adapter.profile_dir();
    let mut main = BTreeSet::from([profile.display().to_string()]);
    if let Ok(real) = fs::canonicalize(&profile) {
        main.insert(real.display().to_string());
    }
    main
}

pub fn private_browser(adapter: &LiveAdapter) -> Option<(i32, PathBuf)> {
    let main = main_profiles(adapter);
    adapter.browsers().into_iter().find_map(|record| {
        let profile = profile_after_flag(&record.command)?;
        (!main.contains(&profile)).then(|| (record.pid, PathBuf::from(profile)))
    })
}

pub fn private_profile(adapter: &LiveAdapter) -> CaseOutcome<PathBuf> {
    private_browser(adapter)
        .map(|(_, profile)| profile)
        .ok_or_else(|| CaseError::Failed("no private browser runs".into()))
}

pub fn browsing_profiles(adapter: &LiveAdapter) -> Vec<String> {
    adapter
        .browsers()
        .iter()
        .filter_map(|record| profile_after_flag(&record.command))
        .collect()
}

pub fn host_command(arguments: &[&str]) -> CaseOutcome<Completed> {
    let Some((program, rest)) = arguments.split_first() else {
        return Err(runtime_error("no host command was named"));
    };
    let mut command = Command::new(program);
    command.args(rest).stdin(Stdio::null());
    Ok(run_captured(command, HOST_COMMAND_TIMEOUT)?)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlistToken {
    Open(String),
    Close(String),
    Empty(String),
    Text(String),
}

pub fn xml_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((entity, remaining)) = after.split_once(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            numeric => numeric
                .strip_prefix("#x")
                .or_else(|| numeric.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    numeric
                        .strip_prefix('#')
                        .and_then(|digits| digits.parse().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => {
                out.push(character);
                rest = remaining;
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn plist_tokens(xml: &str) -> Vec<PlistToken> {
    let mut tokens = Vec::new();
    let mut rest = xml;
    while let Some((text, after)) = rest.split_once('<') {
        if !text.is_empty() {
            tokens.push(PlistToken::Text(xml_unescape(text)));
        }
        let Some((tag, remaining)) = after.split_once('>') else {
            rest = "";
            break;
        };
        rest = remaining;
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            tokens.push(PlistToken::Close(name.trim().to_owned()));
            continue;
        }
        let (body, empty) = match tag.strip_suffix('/') {
            Some(body) => (body, true),
            None => (tag, false),
        };
        let name = body
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        tokens.push(if empty {
            PlistToken::Empty(name)
        } else {
            PlistToken::Open(name)
        });
    }
    if !rest.is_empty() {
        tokens.push(PlistToken::Text(xml_unescape(rest)));
    }
    tokens
}

struct PlistParser {
    tokens: Vec<PlistToken>,
    at: usize,
}

impl PlistParser {
    fn element(&mut self) -> Option<PlistToken> {
        loop {
            let token = self.tokens.get(self.at)?.clone();
            self.at += 1;
            match token {
                PlistToken::Text(text) if text.trim().is_empty() => {}
                other @ (PlistToken::Open(_)
                | PlistToken::Close(_)
                | PlistToken::Empty(_)
                | PlistToken::Text(_)) => return Some(other),
            }
        }
    }

    fn text_until(&mut self, name: &str) -> Result<String, String> {
        let mut text = String::new();
        loop {
            match self.tokens.get(self.at).cloned() {
                Some(PlistToken::Text(chunk)) => {
                    text.push_str(&chunk);
                    self.at += 1;
                }
                Some(PlistToken::Close(closed)) if closed == name => {
                    self.at += 1;
                    return Ok(text);
                }
                other => return Err(format!("<{name}> holds {other:?}")),
            }
        }
    }

    fn closed(&mut self, name: &str) -> Result<(), String> {
        match self.element() {
            Some(PlistToken::Close(closed)) if closed == name => Ok(()),
            other => Err(format!("<{name}> is not closed: {other:?}")),
        }
    }

    fn value(&mut self) -> Result<Value, String> {
        match self.element() {
            Some(PlistToken::Open(name)) => self.opened(&name),
            Some(PlistToken::Empty(name)) => empty_plist_value(&name),
            other => Err(format!("a plist value cannot start with {other:?}")),
        }
    }

    fn opened(&mut self, name: &str) -> Result<Value, String> {
        match name {
            "plist" => {
                let value = self.value()?;
                self.closed("plist")?;
                Ok(value)
            }
            "dict" => {
                let mut fields = Map::new();
                loop {
                    match self.element() {
                        Some(PlistToken::Close(closed)) if closed == "dict" => {
                            return Ok(Value::Object(fields));
                        }
                        Some(PlistToken::Open(key)) if key == "key" => {
                            let key = self.text_until("key")?;
                            let value = self.value()?;
                            fields.insert(key, value);
                        }
                        other => return Err(format!("a plist dict holds {other:?}")),
                    }
                }
            }
            "array" => {
                let mut items = Vec::new();
                loop {
                    match self.element() {
                        Some(PlistToken::Close(closed)) if closed == "array" => {
                            return Ok(Value::Array(items));
                        }
                        Some(_) => {
                            self.at -= 1;
                            items.push(self.value()?);
                        }
                        None => return Err("a plist array is not closed".into()),
                    }
                }
            }
            "string" => self.text_until("string").map(Value::String),
            "integer" => {
                let text = self.text_until("integer")?;
                let text = text.trim();
                Ok(text.parse::<i64>().map_or_else(
                    |_| {
                        text.parse::<u64>()
                            .map_or_else(|_| Value::String(text.to_owned()), Value::from)
                    },
                    Value::from,
                ))
            }
            "real" => {
                let text = self.text_until("real")?;
                Ok(text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .and_then(Number::from_f64)
                    .map_or(Value::Null, Value::Number))
            }
            "true" | "false" => {
                self.closed(name)?;
                Ok(Value::Bool(name == "true"))
            }
            "data" => self
                .text_until("data")
                .map(|text| Value::String(text.split_whitespace().collect())),
            "date" => self
                .text_until("date")
                .map(|text| Value::String(text.trim().to_owned())),
            other => Err(format!("<{other}> is not a plist value")),
        }
    }
}

fn empty_plist_value(name: &str) -> Result<Value, String> {
    match name {
        "dict" => Ok(Value::Object(Map::new())),
        "array" => Ok(Value::Array(Vec::new())),
        "string" | "data" | "date" => Ok(Value::String(String::new())),
        "true" => Ok(Value::Bool(true)),
        "false" => Ok(Value::Bool(false)),
        other => Err(format!("<{other}/> is not a plist value")),
    }
}

pub fn plist_value(xml: &str) -> Result<Value, String> {
    PlistParser {
        tokens: plist_tokens(xml),
        at: 0,
    }
    .value()
}

pub fn read_plist(path: &Path) -> CaseOutcome<Value> {
    let bytes = fs::read(path).map_err(os_error)?;
    let xml = if bytes.starts_with(b"bplist") {
        let path = path.display().to_string();
        let converted = host_command(&[PLUTIL, "-convert", "xml1", "-o", "-", &path])?;
        if converted.status != Some(0) {
            return Err(os_error(format!(
                "plutil could not read {path}: {}",
                converted.stderr
            )));
        }
        converted.stdout
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    plist_value(&xml).map_err(|error| CaseError::error("InvalidFileException", error))
}

pub fn displays_asleep(ioreg_plist: &str) -> bool {
    if ioreg_plist.trim().is_empty() {
        return false;
    }
    let Ok(Value::Array(coprocessors)) = plist_value(ioreg_plist) else {
        return false;
    };
    !coprocessors.is_empty()
        && coprocessors.iter().all(|coprocessor| {
            coprocessor
                .get("DCPPowerState")
                .and_then(Value::as_f64)
                .is_some_and(|state| state == DISPLAY_COPROCESSOR_OFF)
        })
}

pub fn read_displays_asleep() -> bool {
    host_command(&DISPLAY_COPROCESSORS_COMMAND)
        .is_ok_and(|completed| completed.status == Some(0) && displays_asleep(&completed.stdout))
}

pub fn input_idle_seconds(ioreg_plist: &str) -> Option<f64> {
    if ioreg_plist.trim().is_empty() {
        return None;
    }
    let Ok(Value::Array(systems)) = plist_value(ioreg_plist) else {
        return None;
    };
    systems
        .iter()
        .filter_map(|system| system.get("HIDIdleTime").and_then(Value::as_i64))
        .min()
        .map(|idle| idle as f64 / NANOSECONDS_PER_SECOND)
}

pub fn read_input_idle_seconds() -> Option<f64> {
    let completed = host_command(&HID_SYSTEM_COMMAND).ok()?;
    if completed.status != Some(0) {
        return None;
    }
    input_idle_seconds(&completed.stdout)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OnScreenWindow {
    pub owner: String,
    pub pid: i64,
    pub layer: i64,
    pub window_id: i64,
}

pub const ON_SCREEN_WINDOWS_SCRIPT: &str = concat!(
    "ObjC.import(\"CoreGraphics\");",
    "JSON.stringify(ObjC.deepUnwrap(ObjC.castRefToObject(",
    "$.CGWindowListCopyWindowInfo(17, 0))).map((w) => ({",
    "owner: typeof w.kCGWindowOwnerName === \"string\" ? w.kCGWindowOwnerName : \"\",",
    "pid: typeof w.kCGWindowOwnerPID === \"number\" ? w.kCGWindowOwnerPID : -1,",
    "layer: typeof w.kCGWindowLayer === \"number\" ? w.kCGWindowLayer : -1,",
    "window_id: typeof w.kCGWindowNumber === \"number\" ? w.kCGWindowNumber : -1",
    "})))"
);

pub fn on_screen_windows() -> CaseOutcome<Vec<OnScreenWindow>> {
    if !cfg!(target_os = "macos") {
        return Ok(Vec::new());
    }
    let listed = host_command(&[
        OSASCRIPT,
        "-l",
        "JavaScript",
        "-e",
        ON_SCREEN_WINDOWS_SCRIPT,
    ])?;
    if listed.status != Some(0) {
        return Err(os_error(format!(
            "the on-screen windows were not listed: {}",
            listed.stderr
        )));
    }
    serde_json::from_str(listed.stdout.trim()).map_err(json_error)
}

pub const SANDBOX_CHECK_SCRIPT: &str = concat!(
    "ObjC.bindFunction(\"sandbox_check\", [\"int\", [\"int\", \"void *\", \"int\"]]);",
    "function run(argv) { return String($.sandbox_check(parseInt(argv[0], 10), null, 0)); }"
);

pub fn sandbox_state(pid: i32) -> CaseOutcome<i32> {
    let pid = pid.to_string();
    let checked = host_command(&[
        OSASCRIPT,
        "-l",
        "JavaScript",
        "-e",
        SANDBOX_CHECK_SCRIPT,
        &pid,
    ])?;
    if checked.status != Some(0) {
        return Err(os_error(format!(
            "sandbox_check did not run: {}",
            checked.stderr
        )));
    }
    checked
        .stdout
        .trim()
        .parse()
        .map_err(|error| CaseError::error("ValueError", error))
}

pub fn browser_processes() -> CaseOutcome<BTreeSet<i32>> {
    let own = i32::try_from(std::process::id()).map_err(runtime_error)?;
    Ok(descendants(&process_snapshot()?, own))
}

pub fn application_executable(command: &str) -> bool {
    let rest = command.strip_prefix("/System").unwrap_or(command);
    let Some(rest) = rest.strip_prefix("/Applications/") else {
        return false;
    };
    let Some((bundle, rest)) = rest.split_once('/') else {
        return false;
    };
    let named = bundle
        .strip_suffix(".app")
        .is_some_and(|name| !name.is_empty());
    named
        && rest
            .strip_prefix("Contents/MacOS/")
            .and_then(|executable| executable.chars().next())
            .is_some_and(|first| first != '/')
}

pub fn application_processes() -> CaseOutcome<BTreeMap<i32, String>> {
    Ok(process_snapshot()?
        .into_iter()
        .filter(|record| {
            !record.defunct && record.parent_pid == 1 && application_executable(&record.command)
        })
        .map(|record| (record.pid, record.command))
        .collect())
}

pub const UBLOCK_PATH_ENV: &str = crate::gate::UBLOCK_PATH_ENV;
pub const CONSENT_O_MATIC_PATH_ENV: &str = crate::gate::CONSENT_O_MATIC_PATH_ENV;
pub const UPSTREAM_RULE_LIST: &str =
    "https://raw.githubusercontent.com/cavi-au/Consent-O-Matic/master/rules-list.json";
pub const RULES_PATH: &str = "/rules-list.json";
pub const FIXTURE_PATH: &str = "/fixtures/onetrust";
pub const CONSENT_RECORD_PATH: &str = "/consent";
pub const PHISHING_LIST_KEY: &str = "curben-phishing";
pub const PHISHING_LIST_PATH: &str = "/filters/phishing.txt";
pub const PHISHING_LIST: &[u8] = b"! Title: Loopback phishing fixture\n||phishing.invalid^\n";
pub const NON_ESSENTIAL_CATEGORIES: [&str; 5] = [
    "functional",
    "performance",
    "storage",
    "marketing",
    "targeting",
];
pub const UBLOCK_REMOTE_KEYS: [&str; 2] = ["cdnURLs", "patchURLs"];
pub const REMOTE_SCHEMES: [&str; 2] = ["http://", "https://"];
pub const UBLOCK_PROBE_SCRIPT: &str = "betake-probe.js";
pub const UBLOCK_PROBE_TEMPLATE: &str = r#"const origin = "ORIGIN";
const report = (phase, query) =>
  fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
report("start", "");
while (!self.µBlock || !self.µBlock.isReadyPromise) {
  await new Promise((resolve) => setTimeout(resolve, 50));
}
await self.µBlock.isReadyPromise;
await report("ready", `?filtering=${self.µBlock.readyToFilter === true}`);
const shipped = await (await fetch("/assets/assets.json")).json();
const { userSettings, userSettingsDefault } = self.µBlock;
await report("lists", `?${new URLSearchParams({
  selected: JSON.stringify(self.µBlock.selectedFilterLists),
  defaults: JSON.stringify(self.µBlock.autoSelectRegionalFilterLists(shipped)),
  changed: JSON.stringify(
    Object.keys(userSettingsDefault).filter(
      (name) => JSON.stringify(userSettings[name]) !== JSON.stringify(userSettingsDefault[name])
    )
  ),
})}`);
"#;
pub const UBLOCK_PROBE_REFERENCE: &str =
    "<script src=\"betake-probe.js\" type=\"module\"></script>\n";
pub const CONSENT_PROBE_TEMPLATE: &str = r#"(() => {
  const origin = "ORIGIN";
  const report = (phase, query = "") =>
    fetch(`${origin}/addon/${phase}${query}`, { cache: "no-store" }).catch(() => {});
  report("consent-start");
  const createTab = chrome.tabs.create.bind(chrome.tabs);
  chrome.tabs.create = (properties, callback) =>
    createTab(properties, (tab) => {
      report("consent-onboarding", `?rejected=${Boolean(chrome.runtime.lastError)}`);
      if (callback) callback(tab);
    });
  browser.tabs.onCreated.addListener(() => report("tab-created"));
  browser.windows.onCreated.addListener(() => report("window-created"));
  let last = "";
  setInterval(async () => {
    const [tabs, windows] = await Promise.all([
      browser.tabs.query({}),
      browser.windows.getAll(),
    ]);
    const census = `?tabs=${tabs.length}&windows=${windows.length}`;
    if (census !== last) {
      last = census;
      report("census", census);
    }
  }, 250);
})();
"#;
pub const ONETRUST_CATEGORIES: [(&str, &str); 5] = [
    ("functional", "Functional Cookies"),
    ("performance", "Performance Cookies"),
    ("storage", "Information storage and access"),
    ("marketing", "Marketing Cookies"),
    ("targeting", "Targeting Cookies"),
];
pub const ADDON_STARTUP_TIMEOUT: Duration = Duration::from_secs(120);

pub fn ublock_assets() -> PathBuf {
    Path::new("assets").join("assets.json")
}

pub fn rules_fixture() -> PathBuf {
    repository()
        .join("fixtures")
        .join("consent-o-matic")
        .join("onetrust-rules.json")
}

pub fn onetrust_page() -> String {
    let items: String = ONETRUST_CATEGORIES
        .iter()
        .map(|(key, label)| {
            format!(
                "<div class=\"category-item\" data-category=\"{key}\"><div class=\"category-header\">{label}</div><button type=\"button\" class=\"category-menu-switch-handler\">Details</button><div class=\"ot-switch\"><input type=\"checkbox\" class=\"category-switch-handler\" id=\"ot-{key}\" checked><label for=\"ot-{key}\"><span>Enabled</span></label></div></div>"
            )
        })
        .collect();
    format!(
        "{}{items}{}",
        concat!(
            "<!doctype html><html><head><title>OneTrust fixture</title></head><body>",
            "<main><h1>Loopback article</h1><p>Article text.</p></main>",
            "<div id=\"onetrust-consent-sdk\">",
            "<div id=\"onetrust-banner-sdk\" role=\"region\">",
            "<p>We use cookies to personalise content and measure traffic.</p>",
            "<button type=\"button\" id=\"onetrust-pc-btn-handler\">Cookie Settings</button>",
            "<button type=\"button\" id=\"onetrust-accept-btn-handler\">Accept All</button>",
            "<div id=\"onetrust-pc-sdk\" class=\"otPcCenter\" style=\"display:none\">",
            "<div class=\"category-item\" data-category=\"necessary\">",
            "<div class=\"category-header\">Strictly Necessary Cookies</div>",
            "<p>Always active</p></div>",
        ),
        concat!(
            "<button type=\"button\" class=\"save-preference-btn-handler\">",
            "Confirm My Choices</button>",
            "</div></div></div>",
            "<script>",
            "const categories=()=>Object.fromEntries(",
            "[...document.querySelectorAll('#onetrust-pc-sdk .category-item')].map(",
            "(item)=>{const box=item.querySelector('input');",
            "return [item.dataset.category,box===null?true:box.checked];}));",
            "const record=(phase)=>fetch('/consent',{method:'POST',",
            "headers:{'Content-Type':'application/json'},",
            "body:JSON.stringify({phase,categories:categories()})});",
            "const consentSdk=document.getElementById('onetrust-consent-sdk');",
            "const settings=document.getElementById('onetrust-pc-sdk');",
            "document.getElementById('onetrust-pc-btn-handler').addEventListener(",
            "'click',()=>{settings.style.display='block';});",
            "document.getElementById('onetrust-accept-btn-handler').addEventListener(",
            "'click',()=>{for(const box of document.querySelectorAll(",
            "'#onetrust-pc-sdk input'))box.checked=true;",
            "record('saved');consentSdk.style.display='none';});",
            "document.querySelector('.save-preference-btn-handler').addEventListener(",
            "'click',()=>{record('saved').then(()=>{",
            "document.cookie='OptanonAlertBoxClosed=1; Max-Age=86400';});",
            "consentSdk.style.display='none';});",
            "record('presented');",
            "</script></body></html>",
        )
    )
}

#[derive(Default)]
struct Recorded {
    requests: Vec<(String, Instant)>,
    consents: Vec<Value>,
}

impl Recorded {
    fn targets<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a (String, Instant)> {
        self.requests
            .iter()
            .filter(move |(target, _)| target.starts_with(prefix))
    }
}

#[derive(Default)]
struct Recording {
    recorded: Mutex<Recorded>,
    arrived: Condvar,
}

impl Recording {
    fn lock(&self) -> MutexGuard<'_, Recorded> {
        self.recorded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn answer(
        &self,
        request: &Request,
        rules: &[u8],
        page: &[u8],
        pages: &[(String, String)],
    ) -> Option<Response> {
        match request.method.as_str() {
            "GET" => {
                {
                    let mut recorded = self.lock();
                    recorded
                        .requests
                        .push((request.target.clone(), clock::now()));
                }
                self.arrived.notify_all();
                if let Some((_, markup)) = pages.iter().find(|(path, _)| *path == request.target) {
                    return Some(
                        Response::new(200, "text/html; charset=utf-8", markup.clone().into_bytes())
                            .with_header("Cache-Control", "no-store"),
                    );
                }
                Some(match request.target.as_str() {
                    RULES_PATH => Response::new(200, "application/json", rules.to_vec()),
                    FIXTURE_PATH => Response::new(200, "text/html; charset=utf-8", page.to_vec()),
                    PHISHING_LIST_PATH => {
                        Response::new(200, "text/plain; charset=utf-8", PHISHING_LIST.to_vec())
                    }
                    _ => Response::new(
                        200,
                        "text/html; charset=utf-8",
                        b"<html><body>ok</body></html>".to_vec(),
                    ),
                })
            }
            "POST" => {
                let mut recorded = self.lock();
                recorded
                    .requests
                    .push((request.target.clone(), clock::now()));
                if request.target == CONSENT_RECORD_PATH
                    && let Ok(consent) = serde_json::from_slice::<Value>(&request.body)
                {
                    recorded.consents.push(consent);
                }
                drop(recorded);
                self.arrived.notify_all();
                Some(Response::new(200, "application/json", b"{}".to_vec()))
            }
            _ => None,
        }
    }

    fn wait_until(&self, timeout: Duration, done: impl Fn(&Recorded) -> bool) -> bool {
        let deadline = clock::now() + timeout;
        let mut recorded = self.lock();
        loop {
            if done(&recorded) {
                return true;
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return false;
            }
            recorded = self
                .arrived
                .wait_timeout(recorded, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

pub struct RecordingServer {
    server: HttpServer,
    recording: Arc<Recording>,
}

impl RecordingServer {
    pub fn start() -> CaseOutcome<Self> {
        Self::serving(Vec::new())
    }

    pub fn serving(pages: Vec<(String, String)>) -> CaseOutcome<Self> {
        let rules = fs::read(rules_fixture()).map_err(os_error)?;
        let page = onetrust_page().into_bytes();
        let recording = Arc::new(Recording::default());
        let shared = Arc::clone(&recording);
        let server = HttpServer::start(
            move |request| shared.answer(request, &rules, &page, &pages),
            None,
        )
        .map_err(os_error)?;
        Ok(Self { server, recording })
    }

    pub fn origin(&self) -> String {
        self.server.base_url()
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin())
    }

    pub fn requests(&self, prefix: &str) -> Vec<String> {
        self.recording
            .lock()
            .targets(prefix)
            .map(|(target, _)| target.clone())
            .collect()
    }

    pub fn arrivals(&self, prefix: &str) -> Vec<Instant> {
        self.recording
            .lock()
            .targets(prefix)
            .map(|(_, arrived)| *arrived)
            .collect()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.requests(prefix).len()
    }

    pub fn consents(&self, phase: &str) -> Vec<Value> {
        self.recording
            .lock()
            .consents
            .iter()
            .filter(|record| record["phase"] == phase)
            .cloned()
            .collect()
    }

    pub fn wait_for_count(&self, prefix: &str, expected: usize, timeout: Duration) -> bool {
        self.recording.wait_until(timeout, |recorded| {
            recorded.targets(prefix).count() >= expected
        })
    }

    pub fn wait_for_consent(&self, phase: &str, timeout: Duration) -> bool {
        self.recording.wait_until(timeout, |recorded| {
            recorded
                .consents
                .iter()
                .any(|record| record["phase"] == phase)
        })
    }

    pub fn close(&mut self) {
        self.server.close();
    }
}

fn copy_tree(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let target = destination.join(entry.file_name());
        if fs::metadata(&path)?.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            fs::write(&target, fs::read(&path)?)?;
        }
    }
    fs::set_permissions(destination, fs::Permissions::from_mode(0o700))
}

pub fn copy_addon(source: &Path, destination: &Path) -> CaseOutcome<PathBuf> {
    copy_tree(source, destination).map_err(os_error)?;
    Ok(destination.to_path_buf())
}

pub fn local_contents(urls: &Value) -> Vec<String> {
    let listed: Vec<&str> = match urls {
        Value::String(url) => vec![url.as_str()],
        Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => Vec::new(),
    };
    listed
        .into_iter()
        .filter(|url| !REMOTE_SCHEMES.iter().any(|scheme| url.starts_with(scheme)))
        .map(str::to_owned)
        .collect()
}

pub fn offline_ublock_assets(destination: &Path, phishing_list_url: &str) -> CaseOutcome {
    let path = destination.join(ublock_assets());
    let text = fs::read_to_string(&path).map_err(os_error)?;
    let mut assets: Map<String, Value> = serde_json::from_str(&text).map_err(json_error)?;
    for asset in assets.values_mut() {
        let Value::Object(asset) = asset else {
            continue;
        };
        for key in UBLOCK_REMOTE_KEYS {
            asset.remove(key);
        }
        let local = local_contents(asset.get("contentURL").unwrap_or(&Value::Array(Vec::new())));
        if local.is_empty() {
            asset.insert("off".into(), Value::Bool(true));
        } else {
            asset.insert("contentURL".into(), json!(local));
        }
    }
    let Some(Value::Object(phishing)) = assets.get_mut(PHISHING_LIST_KEY) else {
        return Err(CaseError::error("KeyError", shown(&PHISHING_LIST_KEY)));
    };
    phishing.insert("contentURL".into(), Value::from(phishing_list_url));
    fs::write(&path, Value::Object(assets).to_string()).map_err(os_error)
}

pub fn offline_ublock(
    source: &Path,
    destination: &Path,
    phishing_list_url: &str,
) -> CaseOutcome<PathBuf> {
    copy_addon(source, destination)?;
    offline_ublock_assets(destination, phishing_list_url)?;
    Ok(destination.to_path_buf())
}

pub fn instrumented_ublock(
    source: &Path,
    destination: &Path,
    origin: &str,
) -> CaseOutcome<PathBuf> {
    offline_ublock(
        source,
        destination,
        &format!("{origin}{PHISHING_LIST_PATH}"),
    )?;
    fs::write(
        destination.join(UBLOCK_PROBE_SCRIPT),
        UBLOCK_PROBE_TEMPLATE.replace("ORIGIN", origin),
    )
    .map_err(os_error)?;
    let background = destination.join("background.html");
    let markup = fs::read_to_string(&background).map_err(os_error)?;
    fs::write(
        &background,
        markup.replace("</body>", &format!("{UBLOCK_PROBE_REFERENCE}</body>")),
    )
    .map_err(os_error)?;
    Ok(destination.to_path_buf())
}

pub fn instrumented_consent_addon(
    source: &Path,
    destination: &Path,
    origin: &str,
) -> CaseOutcome<PathBuf> {
    copy_addon(source, destination)?;
    let mut replaced = 0;
    let rules = format!("{origin}{RULES_PATH}");
    for entry in fs::read_dir(destination).map_err(os_error)? {
        let script = entry.map_err(os_error)?.path();
        let named = script
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".js"));
        if !named || !script.is_file() {
            continue;
        }
        let text = fs::read_to_string(&script).map_err(os_error)?;
        replaced += text.matches(UPSTREAM_RULE_LIST).count();
        fs::write(&script, text.replace(UPSTREAM_RULE_LIST, &rules)).map_err(os_error)?;
    }
    if replaced == 0 {
        return Err(runtime_error(
            "Consent-O-Matic no longer names its upstream rule list",
        ));
    }
    let service = destination.join("service.js");
    let text = fs::read_to_string(&service).map_err(os_error)?;
    fs::write(
        &service,
        format!("{}{text}", CONSENT_PROBE_TEMPLATE.replace("ORIGIN", origin)),
    )
    .map_err(os_error)?;
    Ok(destination.to_path_buf())
}

pub fn addon_source(name: &str) -> CaseOutcome<PathBuf> {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        Ok(_) | Err(_) => Err(runtime_error(format!("set {name}"))),
    }
}

pub fn ublock_source() -> CaseOutcome<PathBuf> {
    match std::env::var(UBLOCK_PATH_ENV) {
        Ok(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        Ok(_) | Err(_) => Err(runtime_error(format!(
            "set {UBLOCK_PATH_ENV} to an unpacked uBlock Origin"
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddonStarts {
    pub start: usize,
    pub ready: usize,
    pub consent_start: usize,
}

pub struct AddonCase {
    pub server: RecordingServer,
    pub addon_paths: Vec<PathBuf>,
}

impl AddonCase {
    pub fn new(root: &Path) -> CaseOutcome<Self> {
        Self::serving(root, Vec::new())
    }

    pub fn serving(root: &Path, pages: Vec<(String, String)>) -> CaseOutcome<Self> {
        let ublock = addon_source(UBLOCK_PATH_ENV)?;
        let consent = addon_source(CONSENT_O_MATIC_PATH_ENV)?;
        let server = RecordingServer::serving(pages)?;
        let origin = server.origin();
        let addon_paths = vec![
            instrumented_ublock(&ublock, &root.join("ublock"), &origin)?,
            instrumented_consent_addon(&consent, &root.join("consent"), &origin)?,
        ];
        Ok(Self {
            server,
            addon_paths,
        })
    }

    pub fn addon_path_texts(&self) -> Vec<String> {
        self.addon_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect()
    }

    pub fn addon_config(
        &self,
        ctx: &mut CaseContext<'_>,
        disable_addons: bool,
    ) -> CaseOutcome<Value> {
        ctx.config_with(json!({
            "addon_paths": self.addon_path_texts(),
            "disable_addons": disable_addons,
        }))
    }

    pub fn addon_starts(&self) -> AddonStarts {
        AddonStarts {
            start: self.server.count("/addon/start"),
            ready: self.server.count("/addon/ready"),
            consent_start: self.server.count("/addon/consent-start"),
        }
    }

    pub fn assert_addons_started(&self, ctx: &CaseContext<'_>, before: AddonStarts) -> CaseOutcome {
        ctx.assert_true(
            self.server
                .wait_for_count("/addon/ready", before.ready + 1, ADDON_STARTUP_TIMEOUT),
            "uBlock Origin did not finish starting",
        )?;
        ctx.assert_true(
            self.server.wait_for_count(
                "/addon/consent-start",
                before.consent_start + 1,
                ADDON_STARTUP_TIMEOUT,
            ),
            "Consent-O-Matic did not start",
        )?;
        ctx.assert_eq(before.start + 1, self.server.count("/addon/start"))?;
        ctx.assert_eq_msg(
            before.ready + 1,
            self.server.count("/addon/ready?filtering=true"),
            "inactive",
        )
    }

    pub fn launched(
        &self,
        ctx: &mut CaseContext<'_>,
        config: Value,
    ) -> CaseOutcome<crate::firefox_case::Driver> {
        let before = self.addon_starts();
        let adapter = ctx.adapter(Some(config))?;
        let driver = ctx.started(Some(adapter))?;
        self.assert_addons_started(ctx, before)?;
        Ok(driver)
    }
}

pub const USER_DEFAULTS_OF_USERS_FIREFOX: &str = "org.mozilla.firefox";
pub const APP_SUFFIX: &str = ".app";
pub const FILE_KIND_MASK: u32 = 0o170_000;
pub const DIRECTORY_KIND: u32 = 0o040_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub kind: u32,
    pub modified_ns: i128,
    pub size: u64,
}

impl std::fmt::Display for Entry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Entry(kind={}, modified_ns={}, size={})",
            self.kind, self.modified_ns, self.size
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Observed {
    Entry(Entry),
    Defaults(Value),
}

impl std::fmt::Display for Observed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Entry(entry) => entry.fmt(formatter),
            Self::Defaults(defaults) => formatter.write_str(&py_repr(defaults)),
        }
    }
}

pub type Snapshot = BTreeMap<String, Observed>;

pub fn user_home() -> CaseOutcome<PathBuf> {
    match nix::unistd::User::from_uid(nix::unistd::getuid()) {
        Ok(Some(user)) => Ok(user.dir),
        Ok(None) => Err(CaseError::error(
            "KeyError",
            "the user has no account entry",
        )),
        Err(error) => Err(os_error(error)),
    }
}

pub fn real_path(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            real_path(parent).join(name)
        }
        (Some(_) | None, Some(_) | None) => path.to_path_buf(),
    }
}

pub fn update_directories(caches: &Path, apps: &[&Path]) -> BTreeSet<PathBuf> {
    let keys: BTreeSet<String> = apps
        .iter()
        .flat_map(|app| {
            [
                app.display().to_string(),
                real_path(app).display().to_string(),
            ]
        })
        .collect();
    keys.into_iter()
        .map(|key| {
            let key = key.strip_suffix(APP_SUFFIX).unwrap_or(&key);
            caches
                .join("Mozilla")
                .join("updates")
                .join(key.trim_start_matches('/'))
        })
        .collect()
}

pub fn bundle_identifier(app: &Path) -> CaseOutcome<String> {
    let info = read_plist(&app.join("Contents").join("Info.plist"))?;
    match info.get("CFBundleIdentifier") {
        Some(Value::String(identifier)) => Ok(identifier.clone()),
        Some(other) => Ok(py_text(other)),
        None => Err(CaseError::error("KeyError", "'CFBundleIdentifier'")),
    }
}

pub fn watched_domains(app: &Path) -> CaseOutcome<BTreeSet<String>> {
    Ok(BTreeSet::from([
        USER_DEFAULTS_OF_USERS_FIREFOX.to_owned(),
        bundle_identifier(app)?,
    ]))
}

pub fn exported_defaults(domain: &str) -> CaseOutcome<Value> {
    let exported = host_command(&[DEFAULTS, "export", domain, "-"])?;
    if exported.status != Some(0) {
        return Err(CaseError::error(
            "CalledProcessError",
            format!(
                "defaults export {domain} exited {:?}: {}",
                exported.status, exported.stderr
            ),
        ));
    }
    plist_value(&exported.stdout).map_err(|error| CaseError::error("InvalidFileException", error))
}

pub fn related(path: &Path, scoped: &BTreeSet<PathBuf>) -> bool {
    scoped
        .iter()
        .any(|target| target.starts_with(path) || path.starts_with(target))
}

pub fn entries(root: &Path, keep: &dyn Fn(&Path) -> bool) -> CaseOutcome<Snapshot> {
    let info = match fs::symlink_metadata(root) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::new()),
        Err(error) => return Err(os_error(error)),
    };
    let kind = info.mode() & FILE_KIND_MASK;
    let mut found = Snapshot::from([(
        root.display().to_string(),
        Observed::Entry(Entry {
            kind,
            modified_ns: i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec()),
            size: info.size(),
        }),
    )]);
    if kind == DIRECTORY_KIND {
        for child in fs::read_dir(root).map_err(os_error)? {
            let child = child.map_err(os_error)?.path();
            if keep(&child) {
                found.extend(entries(&child, keep)?);
            }
        }
    }
    Ok(found)
}

pub fn outside_state(
    home: &Path,
    app: &Path,
    read_defaults: &dyn Fn(&str) -> CaseOutcome<Value>,
    installs: &[PathBuf],
) -> CaseOutcome<Snapshot> {
    let library = home.join("Library");
    let caches = library.join("Caches");
    let updates = caches.join("Mozilla").join("updates");
    let mut scoped: Vec<&Path> = vec![app];
    scoped.extend(installs.iter().map(PathBuf::as_path));
    let ours = update_directories(&caches, &scoped);
    let everything = |_: &Path| true;
    let ours_in_updates = |path: &Path| !path.starts_with(&updates) || related(path, &ours);
    let preferences = library.join("Preferences");
    let domains = watched_domains(app)?;
    let mut snapshot = Snapshot::new();
    for domain in &domains {
        snapshot.insert(
            format!("defaults {domain}"),
            Observed::Defaults(read_defaults(domain)?),
        );
    }
    let mut roots = vec![
        library.join("Application Support").join("Firefox"),
        library.join("Application Support").join("Mozilla"),
        caches.join("Firefox"),
        app.to_path_buf(),
    ];
    roots.extend(
        domains
            .iter()
            .map(|domain| preferences.join(format!("{domain}.plist"))),
    );
    for root in roots {
        snapshot.extend(entries(&root, &everything)?);
    }
    snapshot.extend(entries(&caches.join("Mozilla"), &ours_in_updates)?);
    Ok(snapshot)
}

pub fn changed_keys(before: Option<&Observed>, after: Option<&Observed>) -> Option<Vec<String>> {
    let (
        Some(Observed::Defaults(Value::Object(earlier))),
        Some(Observed::Defaults(Value::Object(later))),
    ) = (before, after)
    else {
        return None;
    };
    let keys: BTreeSet<&String> = earlier.keys().chain(later.keys()).collect();
    Some(
        keys.into_iter()
            .filter(|key| earlier.get(*key) != later.get(*key))
            .cloned()
            .collect(),
    )
}

fn observed_text(observed: Option<&Observed>) -> String {
    observed.map_or_else(|| "None".to_owned(), ToString::to_string)
}

pub fn described_change(name: &str, before: Option<&Observed>, after: Option<&Observed>) -> String {
    match changed_keys(before, after) {
        Some(keys) => format!("{name}: keys changed: {}", keys.join(", ")),
        None => format!(
            "{name}: {} -> {}",
            observed_text(before),
            observed_text(after)
        ),
    }
}

pub fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut changed: Vec<String> = names
        .into_iter()
        .filter(|name| before.get(*name) != after.get(*name))
        .map(|name| described_change(name, before.get(name), after.get(name)))
        .collect();
    changed.sort();
    changed
}

pub const GMP_DEFAULT_URL: &str = "https://aus5.mozilla.org/update/3/GMP/%VERSION%/%BUILD_ID%/%BUILD_TARGET%/%LOCALE%/%CHANNEL%/%OS_VERSION%/%DISTRIBUTION%/%DISTRIBUTION_VERSION%/update.xml";
pub const GMP_SERVICE_HOSTS: [&str; 3] = [
    "aus5.mozilla.org",
    "content-signature-2.cdn.mozilla.net",
    "update.googleapis.com",
];
pub const CDM_DIRECTORY: &str = "gmp-widevinecdm";
pub const CDM_PREF_PREFIX: &str = "media.gmp-widevinecdm.";
pub const OPENH264_DOWNLOAD_ENDED: [&str; 2] = [
    "media.gmp-gmpopenh264.lastDownload",
    "media.gmp-gmpopenh264.lastDownloadFailed",
];
pub const WIDEVINE: &str = "com.widevine.alpha";
pub const CLEAR_KEY: &str = "org.w3.clearkey";
pub const BASIC_CONFIGURATION: &str = "mp4";
pub const EME_PREF: &str = "media.eme.enabled";
pub const DRIVER_EME_ENABLED: bool = false;
pub const DECIDED_EME: &[(&str, PrefValue)] = &[(EME_PREF, PrefValue::Bool(DRIVER_EME_ENABLED))];
pub const EME_OFF_ANSWER: &str = "NotSupportedError: EME has been preffed off";
pub const GRANTED: &str = "granted";
pub const EME_RUN: &str = "eme";
pub const EME_BUDGET_MS: i64 = 75000;
pub const EME_REPORT_FIELDS: [&str; 5] = ["api", "systems", "session", "capabilities", "notes"];
pub const TIMING_FIELDS: [&str; 1] = ["ms"];
#[cfg(test)]
pub const TIMING_KEYS: [&str; 1] = ["rafMedianMs"];
pub const PREFS_FILE: &str = "prefs.js";

#[cfg(test)]
pub fn driver_prefs_source() -> PathBuf {
    repository()
        .join("crates")
        .join("betake-firefox")
        .join("src")
        .join("launch")
        .join("prefs.rs")
}

pub fn eme_page(run: &str) -> String {
    format!("eme.html?run={run}&budget={EME_BUDGET_MS}")
}

pub fn eme_report_name(run: &str) -> String {
    format!("{run}-eme")
}

pub fn media_plugin_prefs(proxy_port: u16) -> Value {
    let mut prefs = Map::new();
    prefs.insert("media.gmp-manager.url".into(), Value::from(GMP_DEFAULT_URL));
    prefs.insert("media.gmp-manager.updateEnabled".into(), Value::Bool(true));
    for name in PROXY_PORT_PREFS {
        prefs.insert(name.into(), Value::from(proxy_port));
    }
    Value::Object(prefs)
}

pub fn without_timing(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| !TIMING_FIELDS.contains(&key.as_str()))
                .map(|(key, entry)| (key.clone(), without_timing(entry)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_timing).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

pub fn eme_outcome(report: &Value) -> Value {
    without_timing(&Value::Object(
        EME_REPORT_FIELDS
            .iter()
            .map(|field| {
                (
                    (*field).to_owned(),
                    report.get(*field).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    ))
}

pub fn configuration_answers(report: &Value) -> Vec<(String, String)> {
    let mut answers: Vec<(String, String)> = Vec::new();
    let systems = report["systems"].as_array().cloned().unwrap_or_default();
    for entry in systems {
        let name = format!(
            "{} {}",
            py_text(&entry["keySystem"]),
            py_text(&entry["case"])
        );
        let answer = if truthy(&entry["ok"]) {
            GRANTED.to_owned()
        } else {
            format!(
                "{}: {}",
                py_text(&entry["name"]),
                py_text(&entry["message"])
            )
        };
        match answers.iter_mut().find(|(known, _)| *known == name) {
            Some(slot) => slot.1 = answer,
            None => answers.push((name, answer)),
        }
    }
    answers
}

pub fn configuration_answer_map(report: &Value) -> BTreeMap<String, String> {
    configuration_answers(report).into_iter().collect()
}

pub fn key_system_answers(report: &Value, key_system: &str) -> Vec<(String, String)> {
    configuration_answers(report)
        .into_iter()
        .filter(|(name, _)| name.split(' ').next() == Some(key_system))
        .collect()
}

pub fn answer_set(answers: &[(String, String)]) -> BTreeSet<String> {
    answers.iter().map(|(_, answer)| answer.clone()).collect()
}

pub fn basic_answer(report: &Value, key_system: &str) -> Option<String> {
    let wanted = format!("{key_system} {BASIC_CONFIGURATION}");
    configuration_answers(report)
        .into_iter()
        .find(|(name, _)| *name == wanted)
        .map(|(_, answer)| answer)
}

fn files_under(directory: &Path, found: &mut Vec<PathBuf>) {
    let Ok(listed) = fs::read_dir(directory) else {
        return;
    };
    for entry in listed.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, found);
        } else if path.is_file() {
            found.push(path);
        }
    }
}

pub fn relative_files(profile: &Path, directory: &str) -> Vec<String> {
    let mut found = Vec::new();
    files_under(&profile.join(directory), &mut found);
    let mut relative: Vec<String> = found
        .iter()
        .filter_map(|path| path.strip_prefix(profile).ok())
        .map(|path| {
            path.components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect();
    relative.sort();
    relative
}

pub fn cdm_files(profile: &Path) -> Vec<String> {
    relative_files(profile, CDM_DIRECTORY)
}

pub fn pref_line(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("user_pref(\"")?;
    let (name, rest) = rest.split_once('"')?;
    if name.is_empty() || name.contains('\\') {
        return None;
    }
    let value = rest.strip_prefix(", ")?.strip_suffix(");")?;
    Some((name.to_owned(), value.to_owned()))
}

pub fn saved_prefs(profile: &Path) -> BTreeMap<String, String> {
    let Ok(text) = fs::read_to_string(profile.join(PREFS_FILE)) else {
        return BTreeMap::new();
    };
    text.lines()
        .filter_map(|line| pref_line(line.trim()))
        .collect()
}

pub fn cdm_prefs(profile: &Path) -> Vec<String> {
    saved_prefs(profile)
        .into_keys()
        .filter(|name| name.starts_with(CDM_PREF_PREFIX))
        .collect()
}

pub fn openh264_download_ended(profile: &Path) -> bool {
    let saved = saved_prefs(profile);
    OPENH264_DOWNLOAD_ENDED
        .iter()
        .any(|name| saved.contains_key(*name))
}

#[cfg(test)]
fn shown_prefix(value: &Value) -> String {
    python_dumps(value).chars().take(120).collect()
}

#[cfg(test)]
pub fn environment_differences(left: &Value, right: &Value, prefix: &str) -> Vec<String> {
    if let (Value::Object(left), Value::Object(right)) = (left, right) {
        let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        let mut differences = Vec::new();
        for key in keys {
            if prefix.is_empty() && TIMING_KEYS.contains(&key.as_str()) {
                continue;
            }
            match (left.get(key), right.get(key)) {
                (Some(left), Some(right)) => differences.extend(environment_differences(
                    left,
                    right,
                    &format!("{prefix}{key}."),
                )),
                (Some(_) | None, Some(_) | None) => {
                    differences.push(format!("{prefix}{key}: present in one build only"));
                }
            }
        }
        return differences;
    }
    if left != right {
        return vec![format!(
            "{}: {} != {}",
            prefix.trim_end_matches('.'),
            shown_prefix(left),
            shown_prefix(right)
        )];
    }
    Vec::new()
}

pub const WEBGPU_PAGE: &str = "webgpu.html";
pub const WEBGPU_REPORT: &str = "webgpu";

pub fn stock_windowed_adapter() -> Value {
    json!({
        "info": {
            "vendor": "",
            "architecture": "",
            "device": "",
            "description": "",
            "subgroupMinSize": 4,
            "subgroupMaxSize": 128,
            "isFallbackAdapter": false,
        },
        "preferredFormat": "bgra8unorm",
        "wgslLanguageFeatures": [
            "packed_4x8_integer_dot_product",
            "pointer_composite_access",
            "readonly_and_readwrite_storage_textures",
        ],
        "features": [
            "bgra8unorm-storage",
            "clip-distances",
            "core-features-and-limits",
            "depth-clip-control",
            "depth32float-stencil8",
            "dual-source-blending",
            "float32-blendable",
            "float32-filterable",
            "indirect-first-instance",
            "rg11b10ufloat-renderable",
            "shader-f16",
            "texture-compression-astc",
            "texture-compression-astc-sliced-3d",
            "texture-compression-bc",
            "texture-compression-bc-sliced-3d",
            "texture-compression-etc2",
            "timestamp-query",
        ],
        "limits": {
            "maxBindGroups": 8,
            "maxBindGroupsPlusVertexBuffers": 24,
            "maxBindingsPerBindGroup": 4_294_967_295_u64,
            "maxBufferSize": 2_147_483_644_u64,
            "maxColorAttachmentBytesPerSample": 64,
            "maxColorAttachments": 8,
            "maxComputeInvocationsPerWorkgroup": 1024,
            "maxComputeWorkgroupSizeX": 1024,
            "maxComputeWorkgroupSizeY": 1024,
            "maxComputeWorkgroupSizeZ": 1024,
            "maxComputeWorkgroupStorageSize": 32768,
            "maxComputeWorkgroupsPerDimension": 65535,
            "maxDynamicStorageBuffersPerPipelineLayout": 9,
            "maxDynamicUniformBuffersPerPipelineLayout": 12,
            "maxInterStageShaderVariables": 31,
            "maxSampledTexturesPerShaderStage": 64,
            "maxSamplersPerShaderStage": 16,
            "maxStorageBufferBindingSize": 2_147_483_644_u64,
            "maxStorageBuffersInFragmentStage": 9,
            "maxStorageBuffersInVertexStage": 9,
            "maxStorageBuffersPerShaderStage": 9,
            "maxStorageTexturesInFragmentStage": 32,
            "maxStorageTexturesInVertexStage": 32,
            "maxStorageTexturesPerShaderStage": 32,
            "maxTextureArrayLayers": 2048,
            "maxTextureDimension1D": 16384,
            "maxTextureDimension2D": 16384,
            "maxTextureDimension3D": 2048,
            "maxUniformBufferBindingSize": 2_147_483_644_u64,
            "maxUniformBuffersPerShaderStage": 12,
            "maxVertexAttributes": 31,
            "maxVertexBufferArrayStride": 2048,
            "maxVertexBuffers": 8,
            "minStorageBufferOffsetAlignment": 32,
            "minUniformBufferOffsetAlignment": 256,
        },
    })
}

#[derive(Default)]
struct LaunchReports {
    reports: Mutex<BTreeMap<String, Vec<Value>>>,
    arrived: Condvar,
}

impl LaunchReports {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Vec<Value>>> {
        self.reports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn latest(&self, name: &str) -> Option<Value> {
        self.lock()
            .get(name)
            .and_then(|values| values.first())
            .cloned()
    }
}

fn no_store(response: Response) -> Response {
    response.with_header("Cache-Control", "no-store")
}

fn launch_route(
    request: &Request,
    reports: &LaunchReports,
    pages: &BTreeMap<String, String>,
) -> Option<Response> {
    let path = request.target.split('?').next().unwrap_or_default();
    match request.method.as_str() {
        "GET" => {
            if let Some(name) = path.strip_prefix("/await/") {
                return Some(no_store(match reports.latest(name) {
                    None => Response::new(204, "text/plain", Vec::new()),
                    Some(value) => Response::new(200, "application/json", value.to_string()),
                }));
            }
            let page = path.trim_start_matches('/');
            if let Some(served) = pages.get(page) {
                return Some(no_store(Response::new(
                    200,
                    "text/html; charset=utf-8",
                    served.clone(),
                )));
            }
            let fixture = firefox_fixtures().join(page);
            if path.ends_with(".html")
                && fixture.is_file()
                && let Ok(body) = fs::read(&fixture)
            {
                return Some(no_store(Response::new(
                    200,
                    "text/html; charset=utf-8",
                    body,
                )));
            }
            Some(no_store(Response::new(404, "text/plain", "not found")))
        }
        "POST" => {
            if let Some(name) = path.strip_prefix("/report/") {
                let value = if request.body.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
                };
                reports
                    .lock()
                    .entry(name.to_owned())
                    .or_default()
                    .push(value);
                reports.arrived.notify_all();
            }
            Some(no_store(Response::new(204, "text/plain", Vec::new())))
        }
        _ => None,
    }
}

pub struct LaunchSite {
    server: HttpServer,
    reports: Arc<LaunchReports>,
}

impl LaunchSite {
    pub fn start(pages: &[(&str, &str)]) -> CaseOutcome<Self> {
        let pages: BTreeMap<String, String> = pages
            .iter()
            .map(|(path, page)| ((*path).to_owned(), (*page).to_owned()))
            .collect();
        let reports = Arc::new(LaunchReports::default());
        let shared = Arc::clone(&reports);
        let server = HttpServer::start(move |request| launch_route(request, &shared, &pages), None)
            .map_err(os_error)?;
        Ok(Self { server, reports })
    }

    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    pub fn wait_for(&self, name: &str, timeout: Duration) -> CaseOutcome<Value> {
        let deadline = clock::now() + timeout;
        let mut reports = self.reports.lock();
        loop {
            if let Some(first) = reports.get(name).and_then(|values| values.first()) {
                return Ok(first.clone());
            }
            let left = deadline.saturating_duration_since(clock::now());
            if left.is_zero() {
                return Err(CaseError::error(
                    "TimeoutError",
                    format!("no {name} report within {:.0} s", timeout.as_secs_f64()),
                ));
            }
            reports = self
                .reports
                .arrived
                .wait_timeout(reports, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn received(&self) -> Vec<String> {
        self.reports
            .lock()
            .iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn first_reports(&self) -> BTreeMap<String, Value> {
        self.reports
            .lock()
            .iter()
            .filter_map(|(name, values)| values.first().map(|first| (name.clone(), first.clone())))
            .collect()
    }

    pub fn close(&mut self) {
        self.server.close();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserRun {
    pub reports: BTreeMap<String, Value>,
    pub origin: String,
    pub log_text: String,
}

impl BrowserRun {
    pub fn report(&self, name: &str) -> CaseOutcome<Value> {
        self.reports
            .get(name)
            .cloned()
            .ok_or_else(|| CaseError::error("KeyError", shown(&name)))
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "Firefox's terms-of-use pref takes the wall clock in milliseconds"
)]
fn unix_milliseconds() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

pub fn browser_launch_prefs(overrides: &[(&'static str, PrefValue)]) -> Prefs {
    let mut prefs = Prefs::of(LOOPBACK_ONLY_PREFS);
    prefs.update(QUIET_STARTUP_PREFS);
    prefs.set("termsofuse.acceptedDate", unix_milliseconds().to_string());
    prefs.update(overrides);
    prefs
}

pub fn user_js(prefs: &Prefs) -> String {
    let mut text: String = prefs
        .entries()
        .iter()
        .map(|(name, value)| {
            format!(
                "user_pref({}, {});",
                Value::from(name.as_ref()),
                value.to_json()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    text
}

pub fn browser_launch_environment(
    scratch: &Path,
    variables: &[(&str, &str)],
) -> CaseOutcome<Environ> {
    let home = scratch.join("home");
    let temporary = scratch.join("tmp");
    fs::create_dir(&home).map_err(os_error)?;
    fs::create_dir(&temporary).map_err(os_error)?;
    let mut environment: Environ = process_environ()
        .into_iter()
        .filter(|(key, _)| !key.starts_with("MOZ_"))
        .collect();
    for (key, value) in [
        ("HOME", home.display().to_string()),
        ("CFFIXED_USER_HOME", home.display().to_string()),
        ("TMPDIR", temporary.display().to_string()),
        ("MOZ_CRASHREPORTER_DISABLE", "1".to_owned()),
        ("MOZ_DISABLE_SAFE_MODE_KEY", "1".to_owned()),
    ] {
        environment.insert(key.to_owned(), value);
    }
    for (key, value) in variables {
        environment.insert((*key).to_owned(), (*value).to_owned());
    }
    Ok(environment)
}

pub fn process_group_members(group: u32) -> Vec<i32> {
    host_command(&[PGREP, "-g", &group.to_string()])
        .map(|listed| {
            listed
                .stdout
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

pub fn stop_process_group(process: &mut Child) -> CaseOutcome {
    let group = process.id();
    if let Some(pid) = i32::try_from(group).ok().and_then(Pid::from_raw) {
        let _ = kill_process_group(pid, Signal::TERM);
    }
    let waited = wait_until(process, clock::now() + STOP_TIMEOUT).map_err(os_error)?;
    if waited.is_none() {
        let _ = process.kill();
        wait_until(process, clock::now() + STOP_TIMEOUT).map_err(os_error)?;
    }
    let deadline = clock::now() + STOP_TIMEOUT;
    loop {
        let members = process_group_members(group);
        if members.is_empty() {
            return Ok(());
        }
        if clock::now() > deadline {
            return Err(CaseError::Failed(format!(
                "browser processes {} outlived their launch",
                shown(&members)
            )));
        }
        for pid in members {
            kill(pid, Signal::KILL);
        }
        clock::pause(Duration::from_millis(200));
    }
}

fn log_tail(text: &str) -> String {
    let count = text.chars().count();
    text.chars()
        .skip(count.saturating_sub(LOG_TAIL_CHARS))
        .collect()
}

pub fn run_browser(
    app: &Path,
    variables: &[(&str, &str)],
    page: &str,
    wait_for: &str,
    prefs: &[(&'static str, PrefValue)],
) -> CaseOutcome<BrowserRun> {
    let mut scratch = TempDir::new("betake-firefox-", None).map_err(os_error)?;
    let ran = launch_and_wait(scratch.path(), app, variables, page, wait_for, prefs);
    scratch.cleanup();
    ran
}

fn launch_and_wait(
    scratch: &Path,
    app: &Path,
    variables: &[(&str, &str)],
    page: &str,
    wait_for: &str,
    overrides: &[(&'static str, PrefValue)],
) -> CaseOutcome<BrowserRun> {
    let mut server = LaunchSite::start(&[])?;
    let profile = scratch.join("profile");
    fs::create_dir_all(&profile).map_err(os_error)?;
    let url = format!("{}/{page}", server.base_url());
    fs::write(
        profile.join("user.js"),
        user_js(&browser_launch_prefs(overrides)),
    )
    .map_err(os_error)?;
    let log_path = scratch.join("browser.log");
    let log = fs::File::create(&log_path).map_err(os_error)?;
    let output = log.try_clone().map_err(os_error)?;
    let environment = browser_launch_environment(scratch, variables)?;
    let mut process = Command::new(app.join(executable_in_app()))
        .args(["-headless", "-no-remote", "-profile"])
        .arg(&profile)
        .arg(&url)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::from(output))
        .stderr(Stdio::from(log))
        .process_group(0)
        .spawn()
        .map_err(os_error)?;
    let waited = server.wait_for(wait_for, LAUNCH_TIMEOUT);
    let waited = match waited {
        Ok(_) => Ok(()),
        Err(timeout) => {
            let exit = match process.try_wait() {
                Ok(Some(status)) => crate::run::exit_code(status)
                    .map_or_else(|| "None".to_owned(), |code| code.to_string()),
                Ok(None) | Err(_) => "None".to_owned(),
            };
            let text =
                String::from_utf8_lossy(&fs::read(&log_path).unwrap_or_default()).into_owned();
            Err(CaseError::Error(format!(
                "{timeout}; received {}; exit {exit}; log tail:\n{}",
                shown(&server.received()),
                log_tail(&text)
            )))
        }
    };
    let stopped = stop_process_group(&mut process);
    waited?;
    stopped?;
    let reports = server.first_reports();
    let origin = server.base_url();
    server.close();
    Ok(BrowserRun {
        reports,
        origin,
        log_text: String::from_utf8_lossy(&fs::read(&log_path).unwrap_or_default()).into_owned(),
    })
}

pub fn carries_gate(app: &Path, gate: &str) -> bool {
    let Ok(text) = fs::read_to_string(app.join(crate::engine::patch_manifest_in_app())) else {
        return false;
    };
    let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    manifest
        .get("patches")
        .and_then(Value::as_array)
        .is_some_and(|patches| {
            patches.iter().any(|patch| {
                patch
                    .get("gates")
                    .and_then(Value::as_array)
                    .is_some_and(|gates| gates.iter().any(|listed| listed == gate))
            })
        })
}

pub const IDLE_SECONDS: f64 = 10.0;
pub const MOVES: usize = 60;
pub const MOVE_INTERVAL_SECONDS: f64 = 0.008;
pub const SETTLE_SECONDS: f64 = 0.5;
pub const PRESS_FROM: (f64, f64) = (400.0, 400.0);
pub const PRESS_TO: (f64, f64) = (430.0, 410.0);
pub const MINIMUM_IDLE_FRAMES: usize = 500;
pub const FRAME_MEDIAN_TOLERANCE_MS: f64 = 0.05;
pub const OFF_GRID_MS: f64 = 0.4;
pub const EARLIEST_FRAME_MS: f64 = 1.2;
pub const STRAY_FRAME_LIMIT: f64 = 0.01;
pub const GRID_DRIFT_LIMIT_MS: f64 = 0.5;
pub const DRIFT_SPAN: f64 = 0.2;
pub const SHORT_QUANTILE: f64 = 0.05;
pub const LONG_QUANTILE: f64 = 0.95;
pub const HELD_BUTTONS: f64 = 1.0;
pub const HELD_PRESSURE: f64 = 0.5;
pub const OFFSET_TOLERANCE: f64 = 0.01;
pub const CHROME_TOLERANCE: f64 = 1.0;
pub const CAPTURED_QUERIES: [&str; 2] = ["(dynamic-range: high)", "(video-dynamic-range: high)"];
pub const DEVICE_PAGE: &str = concat!(
    "<!doctype html><title>device</title>",
    "<body style=\"margin:0;height:2000px\"><script>(() => {",
    "const log = { frames: [], events: [], phase: 'moves' };",
    "let frame = 0;",
    "const tick = (at) => { frame += 1; log.frames.push(at);",
    " requestAnimationFrame(tick); };",
    "requestAnimationFrame(tick);",
    "for (const type of ['pointermove', 'pointerdown', 'pointerup']) {",
    " addEventListener(type, (event) => log.events.push({ type, frame,",
    " phase: log.phase, at: event.timeStamp,",
    " offsetX: event.screenX - event.clientX,",
    " offsetY: event.screenY - event.clientY,",
    " buttons: event.buttons, pressure: event.pressure,",
    " coalesced: event.getCoalescedEvents ? event.getCoalescedEvents().length : 0",
    " }), { capture: true, passive: true }); }",
    "document.addEventListener('betake-device-presses', () => {",
    " log.phase = 'presses'; });",
    "const matches = (query) => matchMedia(query).matches;",
    "document.addEventListener('betake-device-dump', () => {",
    " const ratio = devicePixelRatio;",
    " document.documentElement.dataset.device = JSON.stringify({ ...log,",
    " now: performance.now(),",
    " screen: { width: screen.width, height: screen.height,",
    " availLeft: screen.availLeft, availTop: screen.availTop,",
    " availWidth: screen.availWidth, availHeight: screen.availHeight,",
    " colorDepth: screen.colorDepth, pixelDepth: screen.pixelDepth },",
    " window: { screenX, screenY, outerWidth, outerHeight, innerWidth,",
    " innerHeight, mozInnerScreenX, mozInnerScreenY, devicePixelRatio: ratio },",
    " media: Object.fromEntries([",
    "'(dynamic-range: high)', '(video-dynamic-range: high)'",
    ", `(resolution: ${ratio}dppx)`,",
    " `(color: ${screen.colorDepth / 3})`].map((query) => [query, matches(query)])),",
    " timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,",
    " languages: [...navigator.languages] }); });",
    "})();</script></body>",
);
pub const DUMP_SCRIPT: &str = "() => { document.dispatchEvent(new Event('betake-device-dump')); return JSON.parse(document.documentElement.dataset.device); }";
pub const PRESS_PHASE_SCRIPT: &str =
    "() => { document.dispatchEvent(new Event('betake-device-presses')); }";

pub fn move_points() -> Vec<(f64, f64)> {
    (0..MOVES)
        .map(|index| {
            let index = index as f64;
            (120.0 + 7.0 * index, 300.0 + 3.0 * (index % 20.0))
        })
        .collect()
}

pub fn idle_intervals(report: &Value, before: f64) -> Vec<f64> {
    let frames: Vec<f64> = report["frames"]
        .as_array()
        .map(|frames| {
            frames
                .iter()
                .map(number)
                .filter(|at| *at <= before)
                .collect()
        })
        .unwrap_or_default();
    frames
        .windows(2)
        .filter_map(|pair| match pair {
            [earlier, later] => Some(later - earlier),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub low: f64,
    pub high: f64,
}

impl Span {
    pub fn holds(self, value: f64) -> bool {
        self.low <= value && value <= self.high
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayFrames {
    pub early_share: Span,
    pub short_interval_ms: Span,
    pub long_interval_ms: Span,
    pub lag_one: Span,
}

pub const MEASURED_DISPLAY_FRAMES: DisplayFrames = DisplayFrames {
    early_share: Span {
        low: 0.06,
        high: 0.28,
    },
    short_interval_ms: Span {
        low: -1.0,
        high: -0.35,
    },
    long_interval_ms: Span {
        low: 0.35,
        high: 1.0,
    },
    lag_one: Span {
        low: -0.65,
        high: -0.4,
    },
};

pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted.get(middle).copied().unwrap_or(f64::NAN)
    } else {
        match (sorted.get(middle.wrapping_sub(1)), sorted.get(middle)) {
            (Some(low), Some(high)) => (low + high) / 2.0,
            (Some(_) | None, Some(_) | None) => f64::NAN,
        }
    }
}

pub fn frame_steps(interval: f64, period: f64) -> f64 {
    (interval / period).round_ties_even().max(1.0)
}

pub fn grid_offsets(intervals: &[f64], period: f64) -> Vec<f64> {
    let mut frames = vec![0.0];
    let mut times = vec![0.0];
    for span in intervals {
        frames.push(frames.last().copied().unwrap_or(0.0) + frame_steps(*span, period));
        times.push(times.last().copied().unwrap_or(0.0) + span);
    }
    let residuals: Vec<f64> = times
        .iter()
        .zip(&frames)
        .map(|(at, frame)| at - frame * period)
        .collect();
    let grid = median(&residuals);
    residuals.iter().map(|residual| residual - grid).collect()
}

pub fn early_frames(offsets: &[f64]) -> usize {
    offsets
        .iter()
        .filter(|offset| **offset < -OFF_GRID_MS)
        .count()
}

pub fn lag_one(values: &[f64]) -> f64 {
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let centred: Vec<f64> = values.iter().map(|value| value - mean).collect();
    let spread: f64 = centred.iter().map(|value| value * value).sum();
    if spread == 0.0 {
        return 0.0;
    }
    centred
        .windows(2)
        .filter_map(|pair| match pair {
            [a, b] => Some(a * b),
            _ => None,
        })
        .sum::<f64>()
        / spread
}

pub fn quantile(values: &[f64], share: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (values.len() as f64 * share).ceil() as usize;
    sorted
        .get(rank.saturating_sub(1))
        .copied()
        .unwrap_or(f64::NAN)
}

fn percent(share: f64, places: usize) -> String {
    format!("{:.places$}%", share * 100.0)
}

pub fn frame_problems(intervals: &[f64], refresh_rate: i64, display: DisplayFrames) -> Vec<String> {
    let period = 1000.0 / refresh_rate as f64;
    if intervals.len() < MINIMUM_IDLE_FRAMES {
        return vec![format!("{} idle rAF intervals", intervals.len())];
    }
    let mut problems = Vec::new();
    let median_interval = median(intervals);
    if (median_interval - period).abs() > FRAME_MEDIAN_TOLERANCE_MS {
        problems.push(format!(
            "idle rAF median {median_interval:.2} ms, not {period:.2} ms"
        ));
    }
    let offsets = grid_offsets(intervals, period);
    let span = ((offsets.len() as f64 * DRIFT_SPAN) as usize).max(1);
    let first = offsets.get(..span).unwrap_or_default();
    let last = offsets
        .get(offsets.len().saturating_sub(span)..)
        .unwrap_or_default();
    let drift = median(last) - median(first);
    if drift.abs() > GRID_DRIFT_LIMIT_MS {
        problems.push(format!(
            "frames drift {drift:+.2} ms off the {period:.2} ms grid"
        ));
    }
    let early = early_frames(&offsets) as f64 / offsets.len() as f64;
    if !display.early_share.holds(early) {
        problems.push(format!(
            "{} of frames come over {} ms early",
            percent(early, 1),
            py_float(OFF_GRID_MS)
        ));
    }
    let stray = offsets
        .iter()
        .filter(|offset| **offset > OFF_GRID_MS || **offset < -EARLIEST_FRAME_MS)
        .count() as f64
        / offsets.len() as f64;
    if stray > STRAY_FRAME_LIMIT {
        problems.push(format!(
            "{} of frames come late or over {} ms early",
            percent(stray, 1),
            py_float(EARLIEST_FRAME_MS)
        ));
    }
    let deviations: Vec<f64> = intervals
        .iter()
        .map(|interval| interval - frame_steps(*interval, period) * period)
        .collect();
    for (name, share, expected) in [
        ("short", SHORT_QUANTILE, display.short_interval_ms),
        ("long", LONG_QUANTILE, display.long_interval_ms),
    ] {
        let found = quantile(&deviations, share);
        if !expected.holds(found) {
            problems.push(format!(
                "{} interval deviation {found:+.2} ms ({name})",
                percent(share, 0)
            ));
        }
    }
    let lag = lag_one(&deviations);
    if !display.lag_one.holds(lag) {
        problems.push(format!("interval lag-1 autocorrelation {lag:.2}"));
    }
    problems
}

fn events_of<'a>(report: &'a Value, phase: &str, kinds: &[&str]) -> Vec<&'a Value> {
    report["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter(|event| {
                    event["phase"] == phase
                        && event["type"]
                            .as_str()
                            .is_some_and(|kind| kinds.contains(&kind))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn batching_problems(report: &Value, sent: usize) -> Vec<String> {
    let moves = events_of(report, "moves", &["pointermove"]);
    if moves.is_empty() {
        return vec!["no pointermove reached the page".into()];
    }
    let mut problems = Vec::new();
    let mut frames: BTreeMap<String, usize> = BTreeMap::new();
    for event in &moves {
        *frames.entry(event["frame"].to_string()).or_default() += 1;
    }
    let worst = frames.values().copied().max().unwrap_or(0);
    if worst > 1 {
        problems.push(format!("{worst} pointermove events in one frame"));
    }
    let delivered: i64 = moves
        .iter()
        .map(|event| event["coalesced"].as_i64().unwrap_or(0).max(1))
        .sum();
    if usize::try_from(delivered).ok() != Some(sent) {
        problems.push(format!("{delivered} coalesced moves for {sent} sent"));
    }
    problems
}

pub fn offset_problems(report: &Value) -> Vec<String> {
    let window = &report["window"];
    let inner = (&window["mozInnerScreenX"], &window["mozInnerScreenY"]);
    let events = report["events"].as_array().cloned().unwrap_or_default();
    let shifted: BTreeSet<String> = events
        .iter()
        .filter(|event| {
            (number(&event["offsetX"]) - number(inner.0)).abs() > OFFSET_TOLERANCE
                || (number(&event["offsetY"]) - number(inner.1)).abs() > OFFSET_TOLERANCE
        })
        .map(|event| {
            format!(
                "event offset {}, {} against inner screen {}, {}",
                py_text(&event["offsetX"]),
                py_text(&event["offsetY"]),
                py_text(inner.0),
                py_text(inner.1)
            )
        })
        .collect();
    let mut problems: Vec<String> = shifted.into_iter().collect();
    if events.is_empty() {
        problems.push("no pointer event reached the page".into());
    }
    let border = (number(&window["outerWidth"]) - number(&window["innerWidth"])) / 2.0;
    let chrome = number(&window["outerHeight"]) - number(&window["innerHeight"]) - border;
    if (number(inner.0) - (number(&window["screenX"]) + border)).abs() >= CHROME_TOLERANCE {
        problems.push(format!(
            "inner screen x {} against window x {} and border {}",
            py_text(inner.0),
            py_text(&window["screenX"]),
            py_float(border)
        ));
    }
    if (number(inner.1) - (number(&window["screenY"]) + chrome)).abs() >= CHROME_TOLERANCE {
        problems.push(format!(
            "inner screen y {} against window y {} and chrome {}",
            py_text(inner.1),
            py_text(&window["screenY"]),
            py_float(chrome)
        ));
    }
    problems
}

pub fn window_problems(report: &Value) -> Vec<String> {
    let window = &report["window"];
    let screen = &report["screen"];
    let value = |object: &Value, name: &str| number(&object[name]);
    let inside = value(window, "screenX") >= value(screen, "availLeft")
        && value(window, "screenY") >= value(screen, "availTop")
        && value(window, "screenX") + value(window, "outerWidth")
            <= value(screen, "availLeft") + value(screen, "availWidth")
        && value(window, "screenY") + value(window, "outerHeight")
            <= value(screen, "availTop") + value(screen, "availHeight");
    if inside {
        return Vec::new();
    }
    vec![format!(
        "window {}, {} {}x{} leaves the available screen {}, {} {}x{}",
        py_text(&window["screenX"]),
        py_text(&window["screenY"]),
        py_text(&window["outerWidth"]),
        py_text(&window["outerHeight"]),
        py_text(&screen["availLeft"]),
        py_text(&screen["availTop"]),
        py_text(&screen["availWidth"]),
        py_text(&screen["availHeight"])
    )]
}

pub fn press_problems(report: &Value) -> Vec<String> {
    let mut pressed = events_of(report, "presses", &["pointerdown"]);
    pressed.extend(
        events_of(report, "presses", &["pointermove"])
            .into_iter()
            .filter(|event| number(&event["buttons"]) != 0.0),
    );
    let released = events_of(report, "presses", &["pointerup"]);
    if pressed.is_empty() || released.is_empty() {
        return vec!["no press reached the page".into()];
    }
    let mut found: BTreeSet<String> = pressed
        .iter()
        .filter(|event| {
            number(&event["buttons"]) != HELD_BUTTONS || number(&event["pressure"]) != HELD_PRESSURE
        })
        .map(|event| {
            format!(
                "{} reported buttons {} pressure {}",
                py_text(&event["type"]),
                py_text(&event["buttons"]),
                py_text(&event["pressure"])
            )
        })
        .collect();
    found.extend(
        released
            .iter()
            .filter(|event| number(&event["buttons"]) != 0.0 || number(&event["pressure"]) != 0.0)
            .map(|event| {
                format!(
                    "pointerup reported buttons {} pressure {}",
                    py_text(&event["buttons"]),
                    py_text(&event["pressure"])
                )
            }),
    );
    let mut problems: Vec<String> = found.into_iter().collect();
    if pressed.len() < 2 {
        problems.push("no pointermove while held".into());
    }
    problems
}

pub fn display_problems(report: &Value, capture: &Value) -> Vec<String> {
    let device = &capture["device"];
    let captured = &device["screen"];
    let ratio = &device["window"]["devicePixelRatio"];
    let mut expected: Vec<(String, Value)> = Vec::new();
    if let (Some(captured), Some(reported)) = (captured.as_object(), report["screen"].as_object()) {
        expected.extend(
            captured
                .iter()
                .filter(|(name, _)| reported.contains_key(*name))
                .map(|(name, value)| (format!("screen.{name}"), value.clone())),
        );
    }
    expected.push(("window.devicePixelRatio".into(), ratio.clone()));
    for query in CAPTURED_QUERIES {
        expected.push((format!("media {query}"), device["media"][query].clone()));
    }
    expected.push((
        format!("media (resolution: {}dppx)", py_text(ratio)),
        Value::Bool(true),
    ));
    expected.push((
        format!(
            "media (color: {})",
            captured["colorDepth"].as_i64().unwrap_or(0).div_euclid(3)
        ),
        Value::Bool(true),
    ));
    let mut presented: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(screen) = report["screen"].as_object() {
        presented.extend(
            screen
                .iter()
                .map(|(name, value)| (format!("screen.{name}"), value.clone())),
        );
    }
    presented.insert(
        "window.devicePixelRatio".into(),
        report["window"]["devicePixelRatio"].clone(),
    );
    if let Some(media) = report["media"].as_object() {
        presented.extend(
            media
                .iter()
                .map(|(query, value)| (format!("media {query}"), value.clone())),
        );
    }
    expected
        .into_iter()
        .filter_map(|(name, value)| {
            let shown_value = presented.get(&name).cloned().unwrap_or(Value::Null);
            (!crate::registry::python_equal(&shown_value, &value)).then(|| {
                format!(
                    "{name} is {}, the capture says {}",
                    py_text(&shown_value),
                    py_text(&value)
                )
            })
        })
        .collect()
}

pub fn locale_problems(report: &Value, capture: &Value) -> Vec<String> {
    let device = &capture["device"];
    let mut problems = Vec::new();
    if report["timeZone"] != device["intl"]["timeZone"] {
        problems.push(format!("time zone {}", py_text(&report["timeZone"])));
    }
    if report["languages"] != device["navigator"]["languages"] {
        problems.push(format!("languages {}", py_text(&report["languages"])));
    }
    problems
}

pub fn synthetic_capture() -> Value {
    json!({
        "schema": 1,
        "device": {
            "screen": {
                "width": 1440,
                "height": 900,
                "availWidth": 1440,
                "availHeight": 824,
                "availLeft": 0,
                "availTop": 25,
                "colorDepth": 30,
                "pixelDepth": 30,
                "orientation": "landscape-primary",
            },
            "window": {
                "screenX": 37,
                "screenY": 41,
                "outerWidth": 1001,
                "outerHeight": 701,
                "innerWidth": 1001,
                "innerHeight": 616,
                "devicePixelRatio": 2,
                "visualViewport": {"width": 1001, "height": 616, "scale": 1},
            },
            "intl": {
                "timeZone": "Pacific/Chatham",
                "locale": "SYNTHETIC-LOCALE",
                "offsetMinutes": -825,
            },
            "navigator": {
                "languages": ["en-NZ", "mi"],
                "language": "en-NZ",
            },
            "media": {
                "(prefers-color-scheme: dark)": true,
                "(color-gamut: p3)": true,
                "(dynamic-range: high)": false,
                "(video-dynamic-range: high)": true,
                "(min-resolution: 2dppx)": true,
                "(-moz-platform: macos)": true,
            },
        },
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceSample {
    pub report: Value,
    pub idle_until: f64,
    pub displays_asleep: Option<bool>,
}

thread_local! {
    static DEVICE_SAMPLES: RefCell<BTreeMap<&'static str, DeviceSample>> =
        const { RefCell::new(BTreeMap::new()) };
}

pub fn device_sample(ctx: &mut CaseContext<'_>, class: &'static str) -> CaseOutcome<DeviceSample> {
    if let Some(sample) = DEVICE_SAMPLES.with_borrow(|samples| samples.get(class).cloned()) {
        return Ok(sample);
    }
    let sample = take_sample(ctx)?;
    DEVICE_SAMPLES.with_borrow_mut(|samples| samples.insert(class, sample.clone()));
    Ok(sample)
}

fn take_sample(ctx: &mut CaseContext<'_>) -> CaseOutcome<DeviceSample> {
    let mut temporary = harness_temporary_directory(&process_environ()).map_err(runtime_error)?;
    let root = temporary.resolved();
    let asleep_before = read_displays_asleep();
    let sampled = sample_in(ctx, &root);
    let asleep_after = sampled.is_ok().then(read_displays_asleep);
    release_tree_acls(&root);
    let left = left_commands(&root);
    temporary.cleanup();
    let left = left?;
    if !left.is_empty() {
        return Err(CaseError::Failed(format!(
            "[] != {} : the test left browsers from its own launch running",
            shown(&left)
        )));
    }
    let (report, idle_until) = sampled?;
    Ok(DeviceSample {
        report,
        idle_until,
        displays_asleep: (asleep_after == Some(asleep_before)).then_some(asleep_before),
    })
}

fn sample_in(ctx: &mut CaseContext<'_>, root: &Path) -> CaseOutcome<(Value, f64)> {
    let settings = BrowsingSettings {
        disable_addons: true,
        idle_stop_seconds: 0.0,
        ..BrowsingSettings::new(root.join("profile"), root.join("profile-authority.json"))
    };
    let adapter = ctx.engine.browsing(&settings)?;
    let mut server = FixtureServer::new(DEFAULT_PROBE, &[("/device", DEVICE_PAGE)])?;
    let mut driver = ctx.started(Some(adapter))?;
    let sampled = sample_device(&mut driver, &format!("{}device", server.url()));
    let stopped = driver.stop();
    drop(driver);
    server.close();
    let sampled = sampled?;
    stopped?;
    Ok(sampled)
}

pub fn pointer_move(position: (f64, f64)) -> CaseOutcome<types::ForwardedInput> {
    Ok(types::ForwardedInput::PointerMove(types::PointerMove {
        point: point(position.0, position.1)?,
    }))
}

pub fn pointer_press(position: (f64, f64), pressed: bool) -> CaseOutcome<types::ForwardedInput> {
    Ok(types::ForwardedInput::PointerPress(types::PointerPress {
        point: point(position.0, position.1)?,
        button: types::PointerButton::Left,
        pressed,
        clicks: 1,
    }))
}

fn sample_device(driver: &mut LiveAdapter, url: &str) -> CaseOutcome<(Value, f64)> {
    let tab = driver.create_tab(Some(url), None)?.tab_id;
    clock::pause(seconds(SETTLE_SECONDS + IDLE_SECONDS));
    let idle = driver.run_page_script(&tab, DUMP_SCRIPT)?;
    move_pointer(driver, &tab)?;
    clock::pause(seconds(SETTLE_SECONDS));
    driver.run_page_script(&tab, PRESS_PHASE_SCRIPT)?;
    press(driver, &tab)?;
    clock::pause(seconds(SETTLE_SECONDS));
    let report = driver.run_page_script(&tab, DUMP_SCRIPT)?;
    let idle_until = idle["now"]
        .as_f64()
        .ok_or_else(|| CaseError::error("TypeError", "the idle dump has no time"))?;
    Ok((report, idle_until))
}

fn move_pointer(driver: &mut LiveAdapter, tab: &TabId) -> CaseOutcome {
    let start = clock::now();
    for (index, position) in move_points().into_iter().enumerate() {
        driver.forward_input(tab, pointer_move(position)?)?;
        let due = start + seconds((index + 1) as f64 * MOVE_INTERVAL_SECONDS);
        let delay = due.saturating_duration_since(clock::now());
        if !delay.is_zero() {
            clock::pause(delay);
        }
    }
    Ok(())
}

fn press(driver: &mut LiveAdapter, tab: &TabId) -> CaseOutcome {
    driver.forward_input(tab, pointer_move(PRESS_FROM)?)?;
    driver.forward_input(tab, pointer_press(PRESS_FROM, true)?)?;
    clock::pause(seconds(MOVE_INTERVAL_SECONDS));
    driver.forward_input(tab, pointer_move(PRESS_TO)?)?;
    clock::pause(seconds(MOVE_INTERVAL_SECONDS));
    driver.forward_input(tab, pointer_press(PRESS_TO, false)?)?;
    Ok(())
}

pub fn sample_frames(sample: &DeviceSample, refresh_rate: i64) -> Vec<String> {
    let intervals = idle_intervals(&sample.report, sample.idle_until);
    let keep = (IDLE_SECONDS * refresh_rate as f64) as usize;
    let tail = intervals
        .get(intervals.len().saturating_sub(keep)..)
        .unwrap_or_default();
    frame_problems(tail, refresh_rate, MEASURED_DISPLAY_FRAMES)
}

pub fn content_processes(browser_pid: i32, records: &[ProcessRecord]) -> BTreeSet<i32> {
    let live: Vec<ProcessRecord> = records
        .iter()
        .filter(|record| !record.defunct)
        .cloned()
        .collect();
    let mut below = descendants(&live, browser_pid);
    below.insert(browser_pid);
    live.iter()
        .filter(|record| below.contains(&record.pid) && record.command.contains("-isForBrowser"))
        .map(|record| record.pid)
        .collect()
}

pub fn gpu_processes(browser_pid: i32) -> CaseOutcome<Vec<i32>> {
    Ok(process_records()?
        .into_iter()
        .filter(|record| {
            record.parent_pid == browser_pid
                && record.command.split_whitespace().last() == Some("gpu")
        })
        .map(|record| record.pid)
        .collect())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, UNIX_EPOCH};

    use serde_json::{Value, json};

    use super::*;
    use crate::tempdir::TempDir;

    fn scratch() -> TempDir {
        TempDir::new("slice5-", None).unwrap()
    }

    const ASSETS_IN_ADDON: &str = "assets/assets.json";
    const PHISHING_FILTER_LIST: &str = "curben-phishing";
    const USER_FILTERS: &str = "user-filters";
    const PHISHING_URL: &str = "http://127.0.0.1:9/phishing-filter.txt";

    fn ublock_fixture_assets() -> Value {
        json!({
            "assets.json": {
                "content": "internal",
                "contentURL": [
                    "https://raw.githubusercontent.com/gorhill/uBlock/master/assets/assets.json",
                    "assets/assets.json",
                ],
                "cdnURLs": ["https://ublockorigin.github.io/uAssetsCDN/filters/assets.json"],
            },
            "ublock-filters": {
                "content": "filters",
                "contentURL": [
                    "https://ublockorigin.github.io/uAssets/filters/filters.txt",
                    "assets/ublock/filters.min.txt",
                ],
                "cdnURLs": ["https://ublockorigin.pages.dev/filters/filters.min.txt"],
                "patchURLs": ["https://ublockorigin.pages.dev/filters/"],
            },
            "plowe-0": {
                "content": "filters",
                "updateAfter": 13,
                "contentURL": [
                    "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=hosts",
                    "assets/thirdparties/pgl.yoyo.org/as/serverlist.txt",
                ],
            },
            PHISHING_FILTER_LIST: {
                "content": "filters",
                "off": true,
                "contentURL": "https://malware-filter.gitlab.io/phishing-filter/phishing-filter.txt",
                "cdnURLs": ["https://curbengh.github.io/phishing-filter/phishing-filter.txt"],
            },
            "dpollock-0": {
                "content": "filters",
                "off": true,
                "contentURL": "https://someonewhocares.org/hosts/hosts",
            },
        })
    }

    fn shipped_filter_lists(ublock: &Path) -> Vec<String> {
        let assets: Value =
            serde_json::from_str(&fs::read_to_string(ublock.join(ASSETS_IN_ADDON)).unwrap())
                .unwrap();
        let mut lists = vec![USER_FILTERS.to_owned()];
        lists.extend(
            assets
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, asset)| {
                    asset["content"] == "filters" && asset.get("off") != Some(&Value::Bool(true))
                })
                .map(|(key, _)| key.clone()),
        );
        lists
    }

    fn sources(asset: &Value) -> Vec<String> {
        match &asset["contentURL"] {
            Value::String(url) => vec![url.clone()],
            Value::Array(urls) => urls
                .iter()
                .map(|url| url.as_str().unwrap().to_owned())
                .collect(),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => Vec::new(),
        }
    }

    fn offline_copy() -> (TempDir, PathBuf, Value) {
        let directory = scratch();
        let source = directory.path().join("source");
        fs::create_dir_all(source.join("assets")).unwrap();
        fs::write(
            source.join(ASSETS_IN_ADDON),
            ublock_fixture_assets().to_string(),
        )
        .unwrap();
        let copy = offline_ublock(&source, &directory.path().join("copy"), PHISHING_URL).unwrap();
        let assets =
            serde_json::from_str(&fs::read_to_string(copy.join(ASSETS_IN_ADDON)).unwrap()).unwrap();
        (directory, source, assets)
    }

    #[test]
    fn ublock_can_update_only_the_phishing_list_and_only_from_its_given_url() {
        let (_directory, _source, assets) = offline_copy();
        let updatable: BTreeMap<String, Vec<String>> = assets
            .as_object()
            .unwrap()
            .iter()
            .filter(|(key, asset)| {
                asset.get("off") != Some(&Value::Bool(true)) || *key == PHISHING_FILTER_LIST
            })
            .map(|(key, asset)| {
                (
                    key.clone(),
                    sources(asset)
                        .into_iter()
                        .filter(|url| REMOTE_SCHEMES.iter().any(|scheme| url.starts_with(scheme)))
                        .collect(),
                )
            })
            .collect();
        let expected: BTreeMap<String, Vec<String>> = updatable
            .keys()
            .map(|key| {
                (
                    key.clone(),
                    if key == PHISHING_FILTER_LIST {
                        vec![PHISHING_URL.to_owned()]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        assert_eq!(expected, updatable);
        let remote: Vec<(String, &str)> = assets
            .as_object()
            .unwrap()
            .iter()
            .flat_map(|(key, asset)| {
                UBLOCK_REMOTE_KEYS
                    .iter()
                    .filter(|name| asset.get(**name).is_some())
                    .map(|name| (key.clone(), *name))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(Vec::<(String, &str)>::new(), remote);
    }

    #[test]
    fn the_offline_copy_selects_the_lists_ublock_ships_on() {
        let (directory, source, _assets) = offline_copy();
        let mut shipped = shipped_filter_lists(&source);
        let mut copied = shipped_filter_lists(&directory.path().join("copy"));
        shipped.sort();
        copied.sort();
        assert_eq!(shipped, copied);
    }

    #[test]
    fn the_onetrust_page_lists_every_category_switched_on() {
        let page = onetrust_page();
        for (key, label) in ONETRUST_CATEGORIES {
            assert!(page.contains(&format!("id=\"ot-{key}\" checked")), "{key}");
            assert!(page.contains(label), "{label}");
        }
        assert!(page.ends_with("record('presented');</script></body></html>"));
        assert_eq!(
            vec!["assets/a.txt".to_owned()],
            local_contents(&json!(["https://x.test/a", "assets/a.txt"]))
        );
        assert_eq!(
            Vec::<String>::new(),
            local_contents(&json!("http://x.test/a"))
        );
    }

    const BUNDLE_ID: &str = "org.mozilla.nightlyunofficial";

    struct OutsideFixture {
        _directory: TempDir,
        root: PathBuf,
        home: PathBuf,
        library: PathBuf,
        app: PathBuf,
        updates: PathBuf,
        defaults: RefCell<BTreeMap<String, Value>>,
    }

    fn info_plist(identifier: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>{identifier}</string>\n</dict>\n</plist>\n"
        )
    }

    impl OutsideFixture {
        fn new() -> Self {
            let directory = scratch();
            let root = directory.path().to_path_buf();
            let home = root.join("home");
            let library = home.join("Library");
            let app = root.join("build").join("dist").join("Nightly.app");
            fs::create_dir_all(app.join("Contents")).unwrap();
            fs::write(
                app.join("Contents").join("Info.plist"),
                info_plist(BUNDLE_ID),
            )
            .unwrap();
            let updates = library.join("Caches").join("Mozilla").join("updates");
            fs::create_dir_all(updates.join("Applications").join("Zen")).unwrap();
            fs::create_dir_all(library.join("Preferences")).unwrap();
            Self {
                _directory: directory,
                root,
                home,
                library,
                app,
                updates,
                defaults: RefCell::new(BTreeMap::new()),
            }
        }

        fn snapshot(&self) -> Snapshot {
            let read = |domain: &str| {
                Ok(self
                    .defaults
                    .borrow()
                    .get(domain)
                    .cloned()
                    .unwrap_or_else(|| json!({})))
            };
            outside_state(&self.home, &self.app, &read, &[]).unwrap()
        }

        fn changed_by(&self, path: &Path) -> Vec<String> {
            let before = self.snapshot();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
            changes(&before, &self.snapshot())
        }
    }

    #[test]
    fn the_launched_bundles_update_directory_drops_the_app_suffix() {
        let fixture = OutsideFixture::new();
        let app = fixture.app.display().to_string();
        let expected = fixture
            .updates
            .join(app.strip_suffix(".app").unwrap().trim_start_matches('/'));
        assert!(
            update_directories(&fixture.library.join("Caches"), &[&fixture.app])
                .contains(&expected)
        );
    }

    #[test]
    fn an_update_directory_for_the_launched_bundle_is_a_change() {
        let fixture = OutsideFixture::new();
        let real = fs::canonicalize(&fixture.app).unwrap();
        let ours: Vec<PathBuf> = update_directories(&fixture.library.join("Caches"), &[&real])
            .into_iter()
            .collect();
        let [ours] = ours.as_slice() else {
            panic!("{ours:?}")
        };
        let changed = fixture.changed_by(&ours.join(".parentlock")).join("\n");
        assert!(
            changed.contains(&format!("{}: None", ours.join(".parentlock").display())),
            "{changed}"
        );
        assert!(
            changed.contains(&format!("{}: Entry", fixture.updates.display())),
            "{changed}"
        );
    }

    #[test]
    fn the_update_directory_of_the_install_firefox_runs_from_is_a_change() {
        let fixture = OutsideFixture::new();
        let install = fs::canonicalize(&fixture.root)
            .unwrap()
            .join("profile-home")
            .join("install");
        let ours: Vec<PathBuf> = update_directories(&fixture.library.join("Caches"), &[&install])
            .into_iter()
            .collect();
        let [ours] = ours.as_slice() else {
            panic!("{ours:?}")
        };
        let read = |_: &str| Ok(json!({}));
        let installs = [install.clone()];
        let before = outside_state(&fixture.home, &fixture.app, &read, &installs).unwrap();
        fs::create_dir_all(ours).unwrap();
        fs::write(ours.join(".parentlock"), b"x").unwrap();
        let after = outside_state(&fixture.home, &fixture.app, &read, &installs).unwrap();
        let changed = changes(&before, &after).join("\n");
        assert!(
            changed.contains(&format!("{}: None", ours.join(".parentlock").display())),
            "{changed}"
        );
    }

    #[test]
    fn another_apps_update_directory_is_not_a_change() {
        let fixture = OutsideFixture::new();
        let zen = fixture.updates.join("Applications").join("Zen");
        assert_eq!(
            Vec::<String>::new(),
            fixture.changed_by(&zen.join("active-update.xml"))
        );
    }

    #[test]
    fn firefox_named_folders_and_the_bundle_are_watched_in_full() {
        let fixture = OutsideFixture::new();
        for path in [
            fixture
                .library
                .join("Application Support")
                .join("Firefox")
                .join("Crash Reports")
                .join("a"),
            fixture
                .library
                .join("Application Support")
                .join("Mozilla")
                .join("b"),
            fixture.library.join("Caches").join("Firefox").join("c"),
            fixture.app.join("Contents").join("Resources").join("d"),
        ] {
            assert!(!fixture.changed_by(&path).is_empty(), "{}", path.display());
        }
    }

    #[test]
    fn only_the_users_firefox_and_the_bundles_defaults_are_watched() {
        let fixture = OutsideFixture::new();
        let preferences = fixture.library.join("Preferences");
        for (domain, watched) in [
            ("org.mozilla.firefox", true),
            (BUNDLE_ID, true),
            ("org.mozilla.camoufox", false),
        ] {
            let changed = fixture.changed_by(&preferences.join(format!("{domain}.plist")));
            assert_eq!(watched, !changed.is_empty(), "{domain}");
        }
    }

    #[test]
    fn a_rewritten_file_of_the_same_size_is_a_change() {
        let fixture = OutsideFixture::new();
        let log = fixture
            .library
            .join("Application Support")
            .join("Firefox")
            .join("log");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, b"x").unwrap();
        let before = fixture.snapshot();
        fs::File::options()
            .write(true)
            .open(&log)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_nanos(1))
            .unwrap();
        assert!(!changes(&before, &fixture.snapshot()).is_empty());
    }

    #[test]
    fn a_defaults_write_not_yet_on_disk_is_a_change() {
        let fixture = OutsideFixture::new();
        for (domain, watched) in [
            ("org.mozilla.firefox", true),
            (BUNDLE_ID, true),
            ("org.mozilla.camoufox", false),
        ] {
            let before = fixture.snapshot();
            fixture.defaults.borrow_mut().insert(
                domain.to_owned(),
                json!({"NSTreatUnknownArgumentsAsOpen": "NO"}),
            );
            assert_eq!(
                watched,
                !changes(&before, &fixture.snapshot()).is_empty(),
                "{domain}"
            );
        }
    }

    #[test]
    fn a_changed_defaults_domain_names_only_the_keys_that_changed() {
        let fixture = OutsideFixture::new();
        fixture.defaults.borrow_mut().insert(
            "org.mozilla.firefox".into(),
            json!({
                "NSTreatUnknownArgumentsAsOpen": "NO",
                "NSWindow Frame NSColorPanel": "1 2 3 4",
            }),
        );
        let before = fixture.snapshot();
        fixture.defaults.borrow_mut().insert(
            "org.mozilla.firefox".into(),
            json!({
                "NSTreatUnknownArgumentsAsOpen": "NO",
                "NSWindow Frame NSColorPanel": "5 6 7 8",
                "ASWebAuthSessionBrokerRefreshed": true,
            }),
        );
        assert_eq!(
            vec![
                "defaults org.mozilla.firefox: keys changed: ASWebAuthSessionBrokerRefreshed, NSWindow Frame NSColorPanel"
                    .to_owned()
            ],
            changes(&before, &fixture.snapshot())
        );
    }

    fn eme_report(changes: Value) -> Value {
        let mut report = json!({
            "run": EME_RUN,
            "ua": "Mozilla/5.0",
            "elapsedMs": 1203,
            "api": {"requestMediaKeySystemAccess": true},
            "systems": [
                {
                    "keySystem": "com.widevine.alpha",
                    "case": "mp4",
                    "ms": 1128,
                    "ok": true,
                    "name": null,
                    "message": null,
                },
                {
                    "keySystem": "com.widevine.alpha",
                    "case": "hw-all",
                    "ms": 0,
                    "ok": false,
                    "name": "NotSupportedError",
                    "message": "Key system configuration is not supported",
                },
            ],
            "session": [
                {
                    "keySystem": "com.widevine.alpha",
                    "createMediaKeys": {"ms": 337, "ok": true},
                    "message": {"type": "license-request", "bytes": 2},
                }
            ],
            "capabilities": [],
            "notes": [],
        });
        if let (Value::Object(fields), Value::Object(changed)) = (&mut report, changes) {
            fields.extend(changed);
        }
        report
    }

    #[test]
    fn timings_and_the_build_line_never_differ() {
        let mut later = eme_report(json!({"ua": "Mozilla/5.0 other", "elapsedMs": 9}));
        later["systems"][0]["ms"] = json!(3);
        later["session"][0]["createMediaKeys"]["ms"] = json!(20);
        assert_eq!(
            Vec::<String>::new(),
            environment_differences(
                &eme_outcome(&eme_report(json!({}))),
                &eme_outcome(&later),
                ""
            )
        );
    }

    #[test]
    fn a_different_answer_names_its_key_system_and_configuration() {
        let mut rejected = eme_report(json!({}));
        rejected["systems"][0]["ok"] = json!(false);
        rejected["systems"][0]["name"] = json!("NotSupportedError");
        rejected["systems"][0]["message"] = json!("Widevine EME disabled");
        let differences = environment_differences(
            &eme_outcome(&eme_report(json!({}))),
            &eme_outcome(&rejected),
            "",
        );
        assert_eq!(
            vec!["systems"],
            differences
                .iter()
                .map(|difference| difference.split(':').next().unwrap())
                .collect::<Vec<_>>()
        );
        assert_ne!(
            configuration_answer_map(&eme_report(json!({}))),
            configuration_answer_map(&rejected)
        );
    }

    #[test]
    fn answers_are_keyed_by_key_system_and_configuration() {
        assert_eq!(
            BTreeMap::from([
                ("com.widevine.alpha mp4".to_owned(), "granted".to_owned()),
                (
                    "com.widevine.alpha hw-all".to_owned(),
                    "NotSupportedError: Key system configuration is not supported".to_owned()
                ),
            ]),
            configuration_answer_map(&eme_report(json!({})))
        );
        assert_eq!(
            Some("granted".to_owned()),
            basic_answer(&eme_report(json!({})), WIDEVINE)
        );
    }

    #[test]
    fn a_key_systems_answers_leave_out_its_namesakes() {
        let mut experiment = eme_report(json!({}));
        experiment["systems"].as_array_mut().unwrap().push(json!({
            "keySystem": "com.widevine.alpha.experiment",
            "case": "mp4",
            "ok": false,
            "name": "NotSupportedError",
            "message": "Key system is unsupported",
        }));
        assert_eq!(
            vec!["com.widevine.alpha mp4", "com.widevine.alpha hw-all"],
            key_system_answers(&experiment, WIDEVINE)
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_spent_budget_is_an_outcome() {
        assert_ne!(
            eme_outcome(&eme_report(json!({}))),
            eme_outcome(&eme_report(
                json!({"notes": ["budget spent before org.w3.clearkey mp4"]})
            ))
        );
    }

    #[test]
    fn the_profile_reaches_mozillas_service_through_the_recorder() {
        let prefs = media_plugin_prefs(4321);
        assert!(
            prefs["media.gmp-manager.url"]
                .as_str()
                .unwrap()
                .contains("aus5.mozilla.org")
        );
        assert_eq!(json!(true), prefs["media.gmp-manager.updateEnabled"]);
        for name in crate::engine::PROXY_PORT_PREFS {
            assert_eq!(json!(4321), prefs[name]);
        }
    }

    #[test]
    fn the_parity_test_runs_the_drivers_own_eme_setting() {
        assert_eq!(
            vec![("media.eme.enabled", json!(false))],
            DECIDED_EME
                .iter()
                .map(|(name, value)| (*name, value.to_json()))
                .collect::<Vec<_>>()
        );
        assert!(
            fs::read_to_string(driver_prefs_source())
                .unwrap()
                .contains("prefs.set(\"media.eme.enabled\", false);")
        );
    }

    #[test]
    fn the_fixture_page_is_served_from_the_fixture_directory() {
        let page = eme_page(EME_RUN);
        let (name, _) = page.split_once('?').unwrap();
        assert!(firefox_fixtures().join(name).is_file());
    }

    #[test]
    fn any_file_under_the_widevine_directory_counts_as_a_cdm() {
        let directory = scratch();
        let profile = directory.path();
        assert_eq!(Vec::<String>::new(), cdm_files(profile));
        let version = profile.join("gmp-widevinecdm").join("4.10.3112.0");
        fs::create_dir_all(&version).unwrap();
        fs::write(version.join("manifest.json"), "{}").unwrap();
        fs::create_dir(profile.join("gmp-gmpopenh264")).unwrap();
        assert_eq!(
            vec!["gmp-widevinecdm/4.10.3112.0/manifest.json".to_owned()],
            cdm_files(profile)
        );
    }

    #[test]
    fn only_saved_widevine_prefs_count_as_a_cdm_install() {
        let directory = scratch();
        let profile = directory.path();
        fs::write(
            profile.join("prefs.js"),
            "user_pref(\"media.gmp-gmpopenh264.lastInstallStart\", 1793000000);\nuser_pref(\"media.gmp-manager.lastCheck\", 1793000000);\nuser_pref(\"media.gmp-widevinecdm.lastInstallStart\", 1793000001);\n",
        )
        .unwrap();
        assert_eq!(
            vec!["media.gmp-widevinecdm.lastInstallStart".to_owned()],
            cdm_prefs(profile)
        );
    }

    #[test]
    fn openh264s_download_ends_in_success_or_a_recorded_failure() {
        let directory = scratch();
        let profile = directory.path();
        let prefs = profile.join("prefs.js");
        assert!(!openh264_download_ended(profile));
        fs::write(
            &prefs,
            "user_pref(\"media.gmp-gmpopenh264.lastInstallStart\", 1);\n",
        )
        .unwrap();
        assert!(!openh264_download_ended(profile));
        for line in [
            "user_pref(\"media.gmp-gmpopenh264.lastDownloadFailed\", 2);\n",
            "user_pref(\"media.gmp-gmpopenh264.lastDownload\", 2);\n",
        ] {
            fs::write(&prefs, line).unwrap();
            assert!(openh264_download_ended(profile), "{line}");
        }
    }

    fn display_intervals(
        count: usize,
        period: f64,
        offset_ms: f64,
        every: usize,
        skipped: &[usize],
    ) -> Vec<f64> {
        let times: Vec<f64> = (0..=count)
            .filter(|frame| !skipped.contains(frame))
            .map(|frame| frame as f64 * period + if frame % every == 0 { offset_ms } else { 0.0 })
            .collect();
        times.windows(2).map(|pair| pair[1] - pair[0]).collect()
    }

    fn intervals() -> Vec<f64> {
        display_intervals(1000, 10.0, -0.7, 8, &[])
    }

    fn device_move(frame: i64, coalesced: i64, phase: &str) -> Value {
        json!({
            "type": "pointermove",
            "frame": frame,
            "phase": phase,
            "offsetX": 0,
            "offsetY": 110,
            "buttons": 0,
            "pressure": 0,
            "coalesced": coalesced,
        })
    }

    fn device_report(changes: Value) -> Value {
        let mut report = json!({
            "frames": [],
            "events": [device_move(1, 1, "moves")],
            "screen": {
                "width": 1440,
                "height": 900,
                "availLeft": 0,
                "availTop": 25,
                "availWidth": 1440,
                "availHeight": 824,
                "colorDepth": 30,
                "pixelDepth": 30,
            },
            "window": {
                "screenX": 0,
                "screenY": 25,
                "outerWidth": 1440,
                "outerHeight": 824,
                "innerWidth": 1440,
                "innerHeight": 739,
                "mozInnerScreenX": 0,
                "mozInnerScreenY": 110,
                "devicePixelRatio": 2,
            },
            "media": {
                "(dynamic-range: high)": false,
                "(video-dynamic-range: high)": true,
                "(resolution: 2dppx)": true,
                "(color: 10)": true,
            },
            "timeZone": "Pacific/Chatham",
            "languages": ["en-NZ", "mi"],
        });
        if let (Value::Object(fields), Value::Object(changed)) = (&mut report, changes) {
            fields.extend(changed);
        }
        report
    }

    fn with(base: &Value, changes: Value) -> Value {
        let mut changed = base.clone();
        if let (Value::Object(fields), Value::Object(extra)) = (&mut changed, changes) {
            fields.extend(extra);
        }
        changed
    }

    #[test]
    fn frames_on_the_grid_with_some_early_like_the_display_pass() {
        assert_eq!(
            Vec::<String>::new(),
            frame_problems(&intervals(), 100, MEASURED_DISPLAY_FRAMES)
        );
    }

    #[test]
    fn a_missed_frame_keeps_the_grid() {
        assert_eq!(
            Vec::<String>::new(),
            frame_problems(
                &display_intervals(1000, 10.0, -0.7, 8, &[501]),
                100,
                MEASURED_DISPLAY_FRAMES
            )
        );
    }

    #[test]
    fn a_strict_clock_fails_for_lacking_early_frames() {
        assert!(
            frame_problems(&[10.0; 1000], 100, MEASURED_DISPLAY_FRAMES)
                .contains(&"0.0% of frames come over 0.4 ms early".to_owned())
        );
    }

    #[test]
    fn late_frames_fail() {
        let problems = frame_problems(
            &display_intervals(1000, 10.0, 0.7, 8, &[]),
            100,
            MEASURED_DISPLAY_FRAMES,
        );
        assert!(
            problems.contains(&"12.6% of frames come late or over 1.2 ms early".to_owned()),
            "{problems:?}"
        );
    }

    #[test]
    fn frames_that_drift_off_the_grid_fail() {
        let problems = frame_problems(
            &display_intervals(1000, 10.002, -0.7, 8, &[]),
            100,
            MEASURED_DISPLAY_FRAMES,
        );
        assert!(
            problems.contains(&"frames drift +1.60 ms off the 10.00 ms grid".to_owned()),
            "{problems:?}"
        );
    }

    #[test]
    fn slow_or_too_few_frames_fail() {
        assert!(
            frame_problems(&[16.7; 1000], 100, MEASURED_DISPLAY_FRAMES)
                .contains(&"idle rAF median 16.70 ms, not 10.00 ms".to_owned())
        );
        assert_eq!(
            vec!["100 idle rAF intervals".to_owned()],
            frame_problems(
                &display_intervals(100, 10.0, -0.7, 8, &[]),
                100,
                MEASURED_DISPLAY_FRAMES
            )
        );
    }

    #[test]
    fn idle_intervals_stop_before_the_input() {
        let sample = device_report(json!({"frames": [0.0, 10.0, 20.0, 30.0]}));
        assert_eq!(vec![10.0, 10.0], idle_intervals(&sample, 20.0));
    }

    #[test]
    fn two_moves_in_a_frame_or_lost_moves_fail() {
        assert_eq!(
            Vec::<String>::new(),
            batching_problems(
                &device_report(json!({"events": [device_move(1, 2, "moves")]})),
                2
            )
        );
        assert!(
            !batching_problems(
                &device_report(
                    json!({"events": [device_move(1, 1, "moves"), device_move(1, 1, "moves")]})
                ),
                2
            )
            .is_empty()
        );
        assert!(
            !batching_problems(
                &device_report(json!({"events": [device_move(1, 1, "moves")]})),
                2
            )
            .is_empty()
        );
    }

    #[test]
    fn offsets_must_match_the_inner_screen_and_the_window() {
        assert_eq!(
            Vec::<String>::new(),
            offset_problems(&device_report(json!({})))
        );
        let shifted = with(&device_move(1, 1, "moves"), json!({"offsetX": 4}));
        assert!(!offset_problems(&device_report(json!({"events": [shifted]}))).is_empty());
        let moved = with(&device_report(json!({}))["window"], json!({"screenX": 240}));
        assert!(!offset_problems(&device_report(json!({"window": moved}))).is_empty());
    }

    #[test]
    fn a_window_past_the_available_screen_fails() {
        assert_eq!(
            Vec::<String>::new(),
            window_problems(&device_report(json!({})))
        );
        let tall = with(
            &device_report(json!({}))["window"],
            json!({"outerHeight": 900}),
        );
        assert!(!window_problems(&device_report(json!({"window": tall}))).is_empty());
    }

    #[test]
    fn presses_need_the_buttons_and_pressure_of_a_mouse() {
        let held = with(
            &device_move(2, 1, "presses"),
            json!({"buttons": 1, "pressure": 0.5}),
        );
        let down = with(&held, json!({"type": "pointerdown"}));
        let up = with(&device_move(3, 1, "presses"), json!({"type": "pointerup"}));
        assert_eq!(
            Vec::<String>::new(),
            press_problems(&device_report(
                json!({"events": [down.clone(), held.clone(), up.clone()]})
            ))
        );
        let light = with(&held, json!({"pressure": 0}));
        assert!(!press_problems(&device_report(json!({"events": [down, light, up]}))).is_empty());
    }

    #[test]
    fn the_display_and_locale_must_match_the_capture() {
        let capture = synthetic_capture();
        assert_eq!(
            Vec::<String>::new(),
            display_problems(&device_report(json!({})), &capture)
        );
        assert_eq!(
            Vec::<String>::new(),
            locale_problems(&device_report(json!({})), &capture)
        );
        let flat = with(
            &device_report(json!({}))["screen"],
            json!({"colorDepth": 24}),
        );
        assert!(!display_problems(&device_report(json!({"screen": flat})), &capture).is_empty());
        assert!(
            !locale_problems(
                &device_report(json!({"timeZone": "Europe/Paris"})),
                &capture
            )
            .is_empty()
        );
    }

    fn ioreg_fixture(name: &str) -> String {
        fs::read_to_string(firefox_fixtures().join("ioreg").join(name)).unwrap()
    }

    #[test]
    fn every_coprocessor_powered_down_reads_as_asleep() {
        assert!(displays_asleep(&ioreg_fixture("dcp-asleep.plist")));
    }

    #[test]
    fn the_built_in_display_powered_reads_as_awake() {
        assert!(!displays_asleep(&ioreg_fixture("dcp-awake.plist")));
    }

    #[test]
    fn no_display_coprocessor_reads_as_awake() {
        assert!(!displays_asleep(""));
        assert!(!displays_asleep(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\">\n<array/>\n</plist>\n"
        ));
    }

    #[test]
    fn the_idle_time_is_the_most_recent_input_of_any_hid_system_in_seconds() {
        let systems = "<plist version=\"1.0\"><array><dict><key>HIDIdleTime</key><integer>3000000000</integer></dict><dict><key>HIDIdleTime</key><integer>1500000000</integer></dict><dict><key>Other</key><string>x &amp; y</string></dict></array></plist>";
        assert_eq!(Some(1.5), input_idle_seconds(systems));
        assert_eq!(None, input_idle_seconds(""));
        assert_eq!(
            None,
            input_idle_seconds("<plist version=\"1.0\"><array><dict/></array></plist>")
        );
    }

    #[test]
    fn a_plist_reads_as_json() {
        assert_eq!(
            Ok(json!({
                "name": "a < b",
                "count": 3,
                "ratio": 0.5,
                "on": true,
                "off": false,
                "list": ["x", ""],
                "blob": "AAEC",
                "nested": {},
            })),
            plist_value(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"x\">\n<plist version=\"1.0\">\n<dict>\n\t<key>name</key>\n\t<string>a &lt; b</string>\n\t<key>count</key>\n\t<integer>3</integer>\n\t<key>ratio</key>\n\t<real>0.5</real>\n\t<key>on</key>\n\t<true/>\n\t<key>off</key>\n\t<false/>\n\t<key>list</key>\n\t<array>\n\t\t<string>x</string>\n\t\t<string/>\n\t</array>\n\t<key>blob</key>\n\t<data>\n\tAAEC\n\t</data>\n\t<key>nested</key>\n\t<dict/>\n</dict>\n</plist>\n"
            )
        );
    }

    #[test]
    fn only_app_bundle_executables_count_as_applications() {
        assert!(application_executable(
            "/Applications/Mail.app/Contents/MacOS/Mail -psn_0"
        ));
        assert!(application_executable(
            "/System/Applications/Notes.app/Contents/MacOS/Notes"
        ));
        assert!(!application_executable(
            "/Applications/Mail/Contents/MacOS/Mail"
        ));
        assert!(!application_executable(
            "/usr/libexec/Applications/Mail.app/Contents/MacOS/Mail"
        ));
        assert!(!application_executable(
            "/Applications/Mail.app/Contents/MacOS/"
        ));
    }

    #[test]
    fn python_text_matches_its_formatting() {
        assert_eq!("0.0", py_float(0.0));
        assert_eq!("0.4", py_float(0.4));
        assert_eq!("None", py_text(&Value::Null));
        assert_eq!("True", py_text(&json!(true)));
        assert_eq!("['en-NZ', 'mi']", py_text(&json!(["en-NZ", "mi"])));
        assert_eq!(
            "{\"a\": [1, 2.5], \"b\": \"\\u00e9\"}",
            python_dumps(&json!({"a": [1, 2.5], "b": "é"}))
        );
        assert_eq!("12.6%", percent(0.126, 1));
    }

    #[test]
    fn a_pref_line_holds_a_name_and_a_raw_value() {
        assert_eq!(
            Some(("a.b".to_owned(), "\"x\"".to_owned())),
            pref_line("user_pref(\"a.b\", \"x\");")
        );
        assert_eq!(None, pref_line("user_pref(\"a\\b\", 1);"));
        assert_eq!(None, pref_line("pref(\"a\", 1);"));
    }
}
