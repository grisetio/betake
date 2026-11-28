use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use super::behaviour::StockRun;
use super::browser::{BrowserRequest, overrides, run_browser};
use super::problems::STOCK_CADENCE_FOLLOWS_THE_DISPLAY;
use crate::registry::{CaseError, CaseOutcome, PrefValue, python_equal};
use crate::suites::slice6a_firefox_launch::python_dumps;

pub const TIMING_KEYS: [&str; 1] = ["rafMedianMs"];
const SHOWN_CHARACTERS: usize = 120;

pub fn detection_report(app: &Path, prefs: &[(String, PrefValue)]) -> CaseOutcome<Value> {
    let overridden = overrides(prefs);
    let result = run_browser(
        app,
        &BrowserRequest {
            prefs: &overridden,
            ..BrowserRequest::new("detect.html", "detect")
        },
    )?;
    let detected = result
        .reports
        .get("detect")
        .ok_or_else(|| CaseError::error("KeyError", "detect"))?;
    serde_json::from_str(&python_dumps(detected).replace(&result.origin, "ORIGIN"))
        .map_err(|error| CaseError::error("JSONDecodeError", error))
}

fn shown(value: &Value) -> String {
    python_dumps(value).chars().take(SHOWN_CHARACTERS).collect()
}

pub fn environment_differences_under(left: &Value, right: &Value, prefix: &str) -> Vec<String> {
    if let (Value::Object(left), Value::Object(right)) = (left, right) {
        let mut differences = Vec::new();
        let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        for key in keys {
            if prefix.is_empty() && TIMING_KEYS.contains(&key.as_str()) {
                continue;
            }
            match (left.get(key), right.get(key)) {
                (Some(left), Some(right)) => differences.extend(environment_differences_under(
                    left,
                    right,
                    &format!("{prefix}{key}."),
                )),
                (None, _) | (_, None) => {
                    differences.push(format!("{prefix}{key}: present in one build only"));
                }
            }
        }
        return differences;
    }
    if python_equal(left, right) {
        return Vec::new();
    }
    vec![format!(
        "{}: {} != {}",
        prefix.trim_end_matches('.'),
        shown(left),
        shown(right)
    )]
}

pub fn environment_differences(left: &Value, right: &Value) -> Vec<String> {
    environment_differences_under(left, right, "")
}

pub fn stock_problems(
    behaviour: &impl StockRun,
    app: &Path,
    enabled: bool,
    mut displays_asleep: impl FnMut() -> CaseOutcome<bool>,
) -> CaseOutcome<Vec<String>> {
    let skip = || CaseError::Skipped(STOCK_CADENCE_FOLLOWS_THE_DISPLAY.to_owned());
    if behaviour.stock_follows_the_display() && !displays_asleep()? {
        return Err(skip());
    }
    let problems = behaviour.run(app, enabled)?;
    if behaviour.stock_follows_the_display() && !displays_asleep()? {
        return Err(skip());
    }
    Ok(problems)
}
