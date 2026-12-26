use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use betake_adapter_protocol::types::{self, AdapterError, ErrorCode};
use betake_adapter_protocol::{DeadlineMs, ElementTarget, FiniteF64, Json, TabId, ops};
use serde_json::{Map, Value, json};

use crate::adapter::{LiveAdapter, LiveAdapterError};
use crate::clock;
use crate::harness::LiveHarness;
use crate::process_table::{descendants, process_snapshot};
use crate::registry::{CaseError, CaseOutcome};
use crate::run::run_captured;

pub const CLIPBOARD_READ_PREF: &str = "dom.events.testing.asyncClipboard";
pub const READ_CLIPBOARD: &str = "() => navigator.clipboard.readText()";
pub const OPEN_AND_SAVE_PANEL_OWNER: &str = "Open and Save Panel Service";

pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

pub fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn json_value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Int(int) => Value::from(*int),
        Json::Float(float) => {
            serde_json::Number::from_f64(float.get()).map_or(Value::Null, Value::Number)
        }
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

pub fn round_half_even(value: f64) -> f64 {
    let rounded = value.round();
    if (value - value.trunc()).abs() == 0.5 {
        2.0 * (value / 2.0).round()
    } else {
        rounded
    }
}

pub fn finite(value: f64) -> CaseOutcome<FiniteF64> {
    FiniteF64::new(value)
        .ok_or_else(|| CaseError::error("ValueError", format!("{value} is not finite")))
}

pub fn point(x: f64, y: f64) -> CaseOutcome<types::Point> {
    Ok(types::Point {
        x: finite(x)?,
        y: finite(y)?,
    })
}

pub fn deadline(milliseconds: i64) -> CaseOutcome<DeadlineMs> {
    DeadlineMs::new(milliseconds)
        .ok_or_else(|| CaseError::error("ValueError", format!("{milliseconds} is not a deadline")))
}

pub fn create_tab(driver: &mut LiveAdapter, url: Option<&str>) -> CaseOutcome<types::Tab> {
    create_tab_in(driver, url, None)
}

pub fn create_tab_in(
    driver: &mut LiveAdapter,
    url: Option<&str>,
    jar: Option<&str>,
) -> CaseOutcome<types::Tab> {
    Ok(driver.call(
        ops::CreateTab {
            url: url.map(str::to_owned),
            tab_id: None,
            jar: jar.map(str::to_owned),
        },
        None,
    )?)
}

pub fn opened_tab(driver: &mut LiveAdapter, url: &str) -> CaseOutcome<TabId> {
    Ok(create_tab(driver, Some(url))?.tab_id)
}

pub fn get_url(driver: &mut LiveAdapter, tab: &TabId) -> Result<String, LiveAdapterError> {
    driver.call(
        ops::GetUrl {
            tab_id: tab.clone(),
        },
        None,
    )
}

pub fn close_tab(driver: &mut LiveAdapter, tab: &TabId) -> CaseOutcome {
    Ok(driver.call(
        ops::CloseTab {
            tab_id: tab.clone(),
        },
        None,
    )?)
}

pub fn forward_input(
    driver: &mut LiveAdapter,
    tab: &TabId,
    event: types::ForwardedInput,
) -> Result<(), LiveAdapterError> {
    driver.call(
        ops::ForwardInput {
            tab_id: tab.clone(),
            event,
        },
        None,
    )
}

pub fn pointer_tap(at: types::Point) -> types::ForwardedInput {
    types::ForwardedInput::PointerTap(types::PointerTap {
        point: at,
        button: types::PointerButton::Left,
        clicks: 1,
    })
}

pub fn pasted_text(text: &str, chord: bool) -> types::ForwardedInput {
    types::ForwardedInput::PastedText(types::PastedText {
        text: text.to_owned(),
        chord,
    })
}

pub fn run_script(driver: &mut LiveAdapter, tab: &TabId, script: &str) -> CaseOutcome<Value> {
    let result = driver.call(
        ops::RunPageScript {
            tab_id: tab.clone(),
            script: script.to_owned(),
            argument: Json::Null,
        },
        None,
    )?;
    Ok(json_value(&result))
}

pub fn element_target(value: &Value) -> CaseOutcome<ElementTarget> {
    let marker = value.as_object().filter(|marker| {
        marker.len() == 2 && marker.contains_key("$element") && marker.contains_key("$document")
    });
    let Some(marker) = marker else {
        return Err(CaseError::Failed(format!("{value} is not an element")));
    };
    let token = format!("[0, {}, {}]", marker["$document"], marker["$element"]);
    ElementTarget::new(token).ok_or_else(|| CaseError::Failed("an empty element target".into()))
}

pub fn at(driver: &mut LiveAdapter, tab: &TabId, selector: &str) -> CaseOutcome<ElementTarget> {
    let selector =
        serde_json::to_string(selector).map_err(|error| CaseError::error("TypeError", error))?;
    found(
        driver,
        tab,
        &format!("() => document.querySelector({selector})"),
    )
}

pub fn found(driver: &mut LiveAdapter, tab: &TabId, script: &str) -> CaseOutcome<ElementTarget> {
    element_target(&run_script(driver, tab, script)?)
}

pub fn clipboard_text(driver: &mut LiveAdapter, tab: &TabId) -> CaseOutcome<Value> {
    run_script(driver, tab, READ_CLIPBOARD)
}

pub fn clipboard_config(harness: &mut LiveHarness, prefs: Value) -> CaseOutcome<Value> {
    let mut merged = Map::new();
    merged.insert(CLIPBOARD_READ_PREF.into(), Value::Bool(true));
    if let Value::Object(prefs) = prefs {
        merged.extend(prefs);
    }
    harness.config_with(json!({"firefox_prefs": merged}))
}

pub fn adapter_error<T>(result: Result<T, LiveAdapterError>) -> CaseOutcome<AdapterError> {
    match result {
        Ok(_) => Err(CaseError::Failed("AdapterError not raised".into())),
        Err(LiveAdapterError::Failed { error, .. }) => Ok(error),
        Err(other) => Err(other.into()),
    }
}

pub fn raised<T>(result: Result<T, LiveAdapterError>) -> CaseOutcome<(AdapterError, String)> {
    match result {
        Ok(_) => Err(CaseError::Failed("AdapterError not raised".into())),
        Err(LiveAdapterError::Failed { operation, error }) => {
            let shown = format!("{operation} failed: {error:?}");
            Ok((error, shown))
        }
        Err(other) => Err(other.into()),
    }
}

pub fn code_of(error: &AdapterError) -> Option<&'static str> {
    match error {
        AdapterError::Failed(failure) => Some(failure.code.as_str()),
        AdapterError::DriverFailure(failure) => Some(failure.code.as_str()),
        AdapterError::Covered(_) => Some(ErrorCode::InvalidTarget.as_str()),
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
    }
}

pub fn kind_of(error: &AdapterError) -> &'static str {
    error.tag()
}

pub fn pump_for(driver: &mut LiveAdapter, length: Duration) -> CaseOutcome {
    let deadline = clock::now() + length;
    loop {
        let left = deadline.saturating_duration_since(clock::now());
        if left.is_zero() {
            return Ok(());
        }
        driver.pump_once(left)?;
    }
}

pub fn eventually(
    driver: &mut LiveAdapter,
    timeout: Duration,
    poll: Duration,
    mut condition: impl FnMut(&mut LiveAdapter) -> CaseOutcome<bool>,
    what: &str,
) -> CaseOutcome {
    let deadline = clock::now() + timeout;
    loop {
        if condition(driver)? {
            return Ok(());
        }
        if clock::now() > deadline {
            return Err(CaseError::Failed(what.to_owned()));
        }
        driver.pump_once(poll)?;
    }
}

pub fn own_descendants() -> CaseOutcome<BTreeSet<i32>> {
    let own = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
    Ok(descendants(&process_snapshot()?, own))
}

pub fn tree_of(root: i32) -> CaseOutcome<BTreeSet<i32>> {
    let mut tree = descendants(&process_snapshot()?, root);
    tree.insert(root);
    Ok(tree)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OnScreenWindow {
    pub owner: String,
    pub pid: i64,
    pub layer: i64,
    pub window_id: i64,
}

const WINDOW_SAMPLE: &str = "ObjC.import('CoreGraphics');function sample(){const raw=ObjC.castRefToObject($.CGWindowListCopyWindowInfo(17,0));const list=ObjC.deepUnwrap(raw)||[];return JSON.stringify(list.map(w=>[w.kCGWindowOwnerName??'',w.kCGWindowOwnerPID??-1,w.kCGWindowLayer??-1,w.kCGWindowNumber??-1]));}";
const OSASCRIPT: &str = "/usr/bin/osascript";
const WINDOW_LIST_TIMEOUT: Duration = Duration::from_secs(30);
const FIRST_SAMPLE: Duration = Duration::from_secs(10);

fn parsed_windows(line: &str) -> Vec<OnScreenWindow> {
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let [owner, pid, layer, window_id] = entry.as_array()?.as_slice() else {
                return None;
            };
            Some(OnScreenWindow {
                owner: owner.as_str().unwrap_or_default().to_owned(),
                pid: pid.as_i64().unwrap_or(-1),
                layer: layer.as_i64().unwrap_or(-1),
                window_id: window_id.as_i64().unwrap_or(-1),
            })
        })
        .collect()
}

pub fn on_screen_windows() -> CaseOutcome<Vec<OnScreenWindow>> {
    if !cfg!(target_os = "macos") {
        return Ok(Vec::new());
    }
    let mut command = Command::new(OSASCRIPT);
    command
        .args(["-l", "JavaScript", "-e"])
        .arg(format!("{WINDOW_SAMPLE}function run(){{return sample();}}"))
        .stdin(Stdio::null());
    let completed = run_captured(command, WINDOW_LIST_TIMEOUT)?;
    if completed.status != Some(0) {
        return Err(CaseError::error(
            "OSError",
            format!(
                "the on-screen windows were not listed: {}",
                completed.stderr
            ),
        ));
    }
    Ok(parsed_windows(&completed.stdout))
}

pub struct WindowWatch {
    child: Option<Child>,
    reader: Option<JoinHandle<Vec<Vec<OnScreenWindow>>>>,
}

impl WindowWatch {
    pub fn start() -> CaseOutcome<Self> {
        if !cfg!(target_os = "macos") {
            return Ok(Self {
                child: None,
                reader: None,
            });
        }
        let mut child = Command::new(OSASCRIPT)
            .args(["-l", "JavaScript", "-e"])
            .arg(format!(
                "{WINDOW_SAMPLE}function run(){{for(;;){{console.log(sample());delay(0.05);}}}}"
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| CaseError::error("OSError", error))?;
        let stderr = child.stderr.take();
        let (first, sampled) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut samples = Vec::new();
            let Some(stderr) = stderr else {
                return samples;
            };
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else {
                    break;
                };
                samples.push(parsed_windows(&line));
                let _ = first.send(());
            }
            samples
        });
        let watch = Self {
            child: Some(child),
            reader: Some(reader),
        };
        sampled
            .recv_timeout(FIRST_SAMPLE)
            .map_err(|_| CaseError::error("OSError", "the window watch never sampled"))?;
        Ok(watch)
    }

    pub fn stop(mut self) -> Vec<Vec<OnScreenWindow>> {
        self.halt()
    }

    fn halt(&mut self) -> Vec<Vec<OnScreenWindow>> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.reader
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for WindowWatch {
    fn drop(&mut self) {
        self.halt();
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

const DOS_DATE_1980: u16 = 0x21;

fn short(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

fn long(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

pub fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = long(archive.len());
        let crc = crc32(data);
        let size = long(data.len());
        let name_length = short(name.len());
        archive.extend(0x0403_4b50_u32.to_le_bytes());
        archive.extend(20_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(DOS_DATE_1980.to_le_bytes());
        archive.extend(crc.to_le_bytes());
        archive.extend(size.to_le_bytes());
        archive.extend(size.to_le_bytes());
        archive.extend(name_length.to_le_bytes());
        archive.extend(0_u16.to_le_bytes());
        archive.extend(name.as_bytes());
        archive.extend(*data);
        central.extend(0x0201_4b50_u32.to_le_bytes());
        central.extend(20_u16.to_le_bytes());
        central.extend(20_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(DOS_DATE_1980.to_le_bytes());
        central.extend(crc.to_le_bytes());
        central.extend(size.to_le_bytes());
        central.extend(size.to_le_bytes());
        central.extend(name_length.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u16.to_le_bytes());
        central.extend(0_u32.to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let central_offset = long(archive.len());
    let central_size = long(central.len());
    let count = short(entries.len());
    archive.extend(central);
    archive.extend(0x0605_4b50_u32.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(count.to_le_bytes());
    archive.extend(central_size.to_le_bytes());
    archive.extend(central_offset.to_le_bytes());
    archive.extend(0_u16.to_le_bytes());
    archive
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{CaseOutcome, crc32, element_target, stored_zip, text, truthy};

    #[test]
    fn crc32_matches_the_zip_check_value() {
        assert_eq!(0xCBF4_3926, crc32(b"123456789"));
    }

    #[test]
    fn a_stored_zip_lists_each_entry_once() {
        let archive = stored_zip(&[("a.txt", b"one"), ("b.txt", b"two")]);
        assert!(archive.starts_with(b"PK\x03\x04"));
        let tail = archive.len() - 22;
        assert_eq!(Some(&b"PK\x05\x06"[..]), archive.get(tail..tail + 4));
        assert_eq!(Some(&[2_u8, 0][..]), archive.get(tail + 10..tail + 12));
    }

    #[test]
    fn an_element_marker_becomes_a_python_shaped_target() -> CaseOutcome {
        let target = element_target(&json!({"$element": 7, "$document": "d1"}))?;
        assert_eq!("[0, \"d1\", 7]", target.as_str());
        assert!(element_target(&json!({"$element": 7})).is_err());
        assert_eq!("x", text(&json!("x")));
        assert!(!truthy(&json!([])));
        Ok(())
    }
}
