use std::path::Path;

use serde_json::{Map, Value, json};

use super::browser::{BrowserRequest, overrides, run_browser};
use super::problems::{
    CLICK_COUNT_INTERVAL_MS, ENCODED_REFRESH_RATE, LOG_REPORT, cadence_problems, cadence_steps,
    capture_after_discarded_blits_problems, click_count_problems, click_count_steps,
    colour_problems, discarded_blits_problems, drag_problems, drag_steps, encoded_problems,
    frame_capture_problems, gpu_capture_after_discarded_blits_problems,
    gpu_discarded_blits_problems, gpu_encoded_problems, gpu_frame_capture_problems,
    held_button_problems, held_button_steps, lossless_problems,
};
use super::python::{python_repr, python_str};
use crate::registry::{CaseError, CaseOutcome, PrefValue};

pub const GPU_PROCESS_PREF: &str = "layers.gpu-process.allow-headless";
pub const EARLY_FRAMES_GATE: &str = "MOZ_HEADLESS_VSYNC_EARLY";
pub const DISPLAY_EARLY_FRAMES_GATE: &str = "0.13,0.4,0.9";
pub const DEVICE_PIXELS_PREF: &str = "layout.css.devPixelsPerPx";
pub const ENCODED_PAGE: &str = "encoded.html";
pub const ENCODED_RATIO: u32 = 2;
pub const DISCARDED_BLITS_PATCH: &str = "0008";
pub const DISCARDED_BLITS_GATE: &str = "MOZ_HEADLESS_SKIP_DISCARDED_BLITS";
pub const DISCARDED_BLITS_LOG: &str = "HeadlessDiscardedBlits:3";

pub type Variables = Vec<(String, String)>;
pub type PrefSettings = Vec<(String, PrefValue)>;

pub fn variables(pairs: &[(&str, &str)]) -> Variables {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

pub fn driver_gpu_process() -> PrefSettings {
    vec![(GPU_PROCESS_PREF.to_owned(), PrefValue::Bool(true))]
}

pub fn cadence_rate_variables() -> Variables {
    variables(&[("MOZ_HEADLESS_REFRESH_RATE", "120")])
}

fn encoded_plan() -> Value {
    json!({
        "codec": "h264",
        "stills": true,
        "profile": "constrained-baseline",
        "bitrate": 20_000_000,
        "lowBitrate": 300_000,
        "warmupMs": 300,
        "keyAtMs": 800,
        "rateAtMs": 1300,
        "durationMs": 1500,
    })
}

fn lossless_plan() -> Value {
    json!({
        "codec": "png",
        "stills": true,
        "warmupMs": 0,
        "durationMs": 1500,
    })
}

fn probe_of(encode: Value) -> Map<String, Value> {
    Map::from_iter([("encode".to_owned(), encode)])
}

pub trait StockRun {
    fn stock_follows_the_display(&self) -> bool;

    fn run(&self, app: &Path, enabled: bool) -> CaseOutcome<Vec<String>>;
}

#[derive(Debug, Clone)]
pub struct Behaviour {
    pub patch_number: &'static str,
    pub variables: Variables,
    pub steps: fn() -> Vec<Value>,
    pub problems: fn(&Value) -> CaseOutcome<Vec<String>>,
    pub stock_follows_the_display: bool,
    pub capture: bool,
    pub prefs: PrefSettings,
    pub page: &'static str,
    pub wait_for: &'static str,
    pub probe: Map<String, Value>,
    pub log_module: Option<&'static str>,
}

impl Behaviour {
    pub fn new(
        patch_number: &'static str,
        variables: Variables,
        steps: fn() -> Vec<Value>,
        problems: fn(&Value) -> CaseOutcome<Vec<String>>,
    ) -> Self {
        Self {
            patch_number,
            variables,
            steps,
            problems,
            stock_follows_the_display: false,
            capture: false,
            prefs: Vec::new(),
            page: "input.html",
            wait_for: "page",
            probe: Map::new(),
            log_module: None,
        }
    }

    pub fn prefs_repr(&self) -> String {
        python_repr(&Value::Object(
            self.prefs
                .iter()
                .map(|(name, value)| (name.clone(), value.to_json()))
                .collect(),
        ))
    }

    pub fn label(&self) -> String {
        format!("patch={} prefs={}", self.patch_number, self.prefs_repr())
    }

    pub fn report(&self, app: &Path, enabled: bool) -> CaseOutcome<Value> {
        let steps = (self.steps)();
        let prefs = overrides(&self.prefs);
        let mut request_variables = if enabled {
            self.variables.clone()
        } else {
            Vec::new()
        };
        if let Some(module) = self.log_module {
            request_variables.push(("MOZ_LOG".to_owned(), module.to_owned()));
        }
        let run = run_browser(
            app,
            &BrowserRequest {
                variables: &request_variables,
                page: self.page,
                wait_for: self.wait_for,
                steps: Some(&steps),
                capture: self.capture,
                prefs: &prefs,
                probe: Some(&self.probe),
            },
        )?;
        probe_failure(&run.reports)?;
        let mut reports = run.reports;
        if self.log_module.is_some() {
            reports.insert(LOG_REPORT.to_owned(), Value::String(run.log_text));
        }
        Ok(Value::Object(reports))
    }

    pub fn run(&self, app: &Path, enabled: bool) -> CaseOutcome<Vec<String>> {
        (self.problems)(&self.report(app, enabled)?)
    }
}

impl StockRun for Behaviour {
    fn stock_follows_the_display(&self) -> bool {
        self.stock_follows_the_display
    }

    fn run(&self, app: &Path, enabled: bool) -> CaseOutcome<Vec<String>> {
        Self::run(self, app, enabled)
    }
}

pub fn probe_failure(reports: &Map<String, Value>) -> CaseOutcome {
    match reports.get("driver").and_then(|driver| driver.get("error")) {
        Some(error) => Err(CaseError::Failed(format!(
            "probe failed: {}",
            python_str(error)
        ))),
        None => Ok(()),
    }
}

pub fn cadence_behaviour() -> Behaviour {
    let mut gates = cadence_rate_variables();
    gates.push((
        EARLY_FRAMES_GATE.to_owned(),
        DISPLAY_EARLY_FRAMES_GATE.to_owned(),
    ));
    Behaviour {
        stock_follows_the_display: true,
        ..Behaviour::new("0004", gates, cadence_steps, cadence_problems)
    }
}

pub fn click_count_behaviour() -> Behaviour {
    Behaviour::new(
        "0005",
        variables(&[(
            "MOZ_HEADLESS_CLICK_COUNT",
            &CLICK_COUNT_INTERVAL_MS.to_string(),
        )]),
        click_count_steps,
        click_count_problems,
    )
}

pub fn frame_capture_behaviour() -> Behaviour {
    Behaviour {
        capture: true,
        ..Behaviour::new(
            "0006",
            variables(&[("MOZ_HEADLESS_FRAME_CAPTURE", "1")]),
            Vec::new,
            frame_capture_problems,
        )
    }
}

pub fn gpu_process_frame_capture_behaviour() -> Behaviour {
    Behaviour {
        problems: gpu_frame_capture_problems,
        prefs: driver_gpu_process(),
        ..frame_capture_behaviour()
    }
}

pub fn encoded_behaviour() -> Behaviour {
    Behaviour {
        prefs: vec![(
            DEVICE_PIXELS_PREF.to_owned(),
            PrefValue::from(ENCODED_RATIO.to_string()),
        )],
        page: ENCODED_PAGE,
        wait_for: "driver",
        probe: probe_of(encoded_plan()),
        ..Behaviour::new(
            "0006",
            variables(&[
                ("MOZ_HEADLESS_FRAME_CAPTURE", "1"),
                (
                    "MOZ_HEADLESS_REFRESH_RATE",
                    &ENCODED_REFRESH_RATE.to_string(),
                ),
            ]),
            Vec::new,
            encoded_problems,
        )
    }
}

pub fn gpu_process_encoded_behaviour() -> Behaviour {
    let encoded = encoded_behaviour();
    let mut prefs = encoded.prefs.clone();
    prefs.extend(driver_gpu_process());
    Behaviour {
        problems: gpu_encoded_problems,
        prefs,
        ..encoded
    }
}

pub fn lossless_behaviour() -> Behaviour {
    Behaviour {
        problems: lossless_problems,
        probe: probe_of(lossless_plan()),
        ..encoded_behaviour()
    }
}

fn with_discarded_blits(mut gates: Variables) -> Variables {
    gates.extend(variables(&[(DISCARDED_BLITS_GATE, "1")]));
    gates
}

pub fn discarded_blits_behaviour() -> Behaviour {
    let cadence = cadence_behaviour();
    Behaviour {
        log_module: Some(DISCARDED_BLITS_LOG),
        ..Behaviour::new(
            DISCARDED_BLITS_PATCH,
            with_discarded_blits(cadence.variables),
            cadence_steps,
            discarded_blits_problems,
        )
    }
}

pub fn gpu_process_discarded_blits_behaviour() -> Behaviour {
    Behaviour {
        problems: gpu_discarded_blits_problems,
        prefs: driver_gpu_process(),
        ..discarded_blits_behaviour()
    }
}

pub fn capture_after_discarded_blits_behaviour() -> Behaviour {
    let capture = frame_capture_behaviour();
    Behaviour {
        patch_number: DISCARDED_BLITS_PATCH,
        variables: with_discarded_blits(capture.variables),
        problems: capture_after_discarded_blits_problems,
        log_module: Some(DISCARDED_BLITS_LOG),
        ..capture
    }
}

pub fn gpu_process_capture_after_discarded_blits_behaviour() -> Behaviour {
    Behaviour {
        problems: gpu_capture_after_discarded_blits_problems,
        prefs: driver_gpu_process(),
        ..capture_after_discarded_blits_behaviour()
    }
}

pub fn behaviours() -> Vec<Behaviour> {
    vec![
        Behaviour::new(
            "0001",
            variables(&[("MOZ_HEADLESS_MOUSE_BUTTONS", "1")]),
            held_button_steps,
            held_button_problems,
        ),
        Behaviour::new(
            "0002",
            variables(&[
                ("MOZ_HEADLESS_COLOR_DEPTH", "30"),
                ("MOZ_HEADLESS_HDR", "1"),
            ]),
            Vec::new,
            colour_problems,
        ),
        Behaviour::new(
            "0003",
            variables(&[("MOZ_HEADLESS_DRAG", "1")]),
            drag_steps,
            drag_problems,
        ),
        cadence_behaviour(),
        click_count_behaviour(),
        frame_capture_behaviour(),
        gpu_process_frame_capture_behaviour(),
        encoded_behaviour(),
        gpu_process_encoded_behaviour(),
        lossless_behaviour(),
        discarded_blits_behaviour(),
        gpu_process_discarded_blits_behaviour(),
        capture_after_discarded_blits_behaviour(),
        gpu_process_capture_after_discarded_blits_behaviour(),
    ]
}
