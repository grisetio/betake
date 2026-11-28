use std::path::Path;

use serde_json::{Map, Value};

use super::behaviour::{Variables, probe_failure, variables};
use super::browser::{BrowserRequest, run_browser};
use super::manifest::carries_patch;
use super::problems::press_at;
use super::python::{python_repr, python_str, truthy};
use crate::registry::{CaseError, CaseOutcome};

pub const SERIAL_BLOCKED_PATCH: &str = "0007";
pub const SERIAL_BLOCKED_MARKER: &str = "blocked by MOZ_HEADLESS_SERIAL_BLOCKED";
pub const SERIAL_HARDWARE_MARKERS: [&str; 3] =
    ["InitializeMacOS", "OnDeviceAdded", "EnumeratePorts"];
pub const SERIAL_NOT_REQUESTED: &str = "no port was requested";
pub const SERIAL_MARKER_MISSING: &str = "the WebSerial log lacks the block marker";
pub const STOCK_SERIAL_DENIAL_MS: u32 = 3000;

#[derive(Debug, Clone, PartialEq)]
pub struct SerialRun {
    pub present: bool,
    pub request: Option<Value>,
    pub log_text: String,
}

fn serial_variables(gated: bool) -> Variables {
    let mut pairs = variables(&[("MOZ_LOG", "WebSerial:5")]);
    if gated {
        pairs.extend(variables(&[("MOZ_HEADLESS_SERIAL_BLOCKED", "1")]));
    }
    pairs
}

pub fn serial_run(app: &Path, gated: bool) -> CaseOutcome<SerialRun> {
    let requests = gated && carries_patch(app, SERIAL_BLOCKED_PATCH)?;
    let variables = serial_variables(gated);
    let steps = press_at(140, 90, 100);
    let result = run_browser(
        app,
        &BrowserRequest {
            variables: &variables,
            steps: requests.then_some(steps.as_slice()),
            ..BrowserRequest::new(
                "serial-blocked.html",
                if requests { "serial" } else { "ready" },
            )
        },
    )?;
    probe_failure(&result.reports)?;
    let present = result
        .reports
        .get("ready")
        .and_then(|ready| ready.get("present"))
        .ok_or_else(|| CaseError::error("KeyError", "ready"))?;
    Ok(SerialRun {
        present: truthy(present),
        request: result
            .reports
            .get("serial")
            .filter(|request| !request.is_null())
            .cloned(),
        log_text: result.log_text,
    })
}

pub fn serial_blocked_problems(run: &SerialRun) -> Vec<String> {
    let mut problems = Vec::new();
    if !run.present {
        problems.push("navigator.serial is absent".into());
    }
    match &run.request {
        None => problems.push(SERIAL_NOT_REQUESTED.into()),
        Some(request) => {
            if !request.get("activated").is_some_and(truthy) {
                problems.push("the request had no user activation".into());
            }
            if request.get("name").and_then(Value::as_str) != Some("NotFoundError") {
                let fields: Map<String, Value> = request.as_object().cloned().unwrap_or_default();
                problems.push(format!(
                    "the request settled with {}",
                    python_repr(&Value::Object(fields))
                ));
            }
            let elapsed = request.get("elapsedMs");
            if elapsed.and_then(Value::as_f64).unwrap_or_default()
                < f64::from(STOCK_SERIAL_DENIAL_MS)
            {
                problems.push(format!(
                    "the request settled after {} ms, before the stock {STOCK_SERIAL_DENIAL_MS} ms denial delay",
                    elapsed.map_or_else(|| "None".into(), python_str)
                ));
            }
        }
    }
    if !run.log_text.contains(SERIAL_BLOCKED_MARKER) {
        problems.push(SERIAL_MARKER_MISSING.into());
    }
    problems.extend(
        SERIAL_HARDWARE_MARKERS
            .iter()
            .filter(|marker| run.log_text.contains(**marker))
            .map(|marker| format!("the WebSerial log shows {marker}")),
    );
    problems
}
