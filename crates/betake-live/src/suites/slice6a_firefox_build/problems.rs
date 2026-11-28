use serde_json::{Value, json};

use super::python::{
    is_text, items, median, numbers, python_float, python_repr, python_str, truthy,
};
use crate::registry::python_equal;

pub const CLICK_COUNT_INTERVAL_MS: u32 = 500;
pub const ENCODED_REFRESH_RATE: u32 = 60;
pub const ENCODED_PATTERN_PIXELS: i64 = 256 * 128;
pub const ENCODED_MINIMUM_PSNR: f64 = 30.0;
pub const ENCODED_NEXT_UNIT_DROP: f64 = 0.9;
pub const ENCODED_TIMING_SLACK_MS: f64 = 2.0;
pub const ENCODED_SETTLED_DROP: f64 = 0.5;
pub const CAPTURE_COLOUR_TOLERANCE: f64 = 16.0;
pub const CADENCE_MOVES: usize = 71;
pub const CADENCE_INTERVAL_MS: f64 = 1000.0 / 120.0;
pub const CADENCE_MEDIAN_TOLERANCE_MS: f64 = 0.2;
pub const CADENCE_INTERVAL_TOLERANCE_MS: f64 = 1.0;
pub const CADENCE_MINIMUM_SHARE: f64 = 0.9;
pub const CADENCE_EARLY_MS: f64 = 0.4;
pub const CADENCE_MINIMUM_SHORT: usize = 3;
pub const CLICK_COUNT_DETAILS: [i64; 6] = [1, 2, 1, 1, 1, 1];
pub const CAPTURE_COLOURS: [(&str, [i64; 3]); 3] = [
    ("source", [0x99, 0xCC, 0xFF]),
    ("accept", [0x99, 0xFF, 0x99]),
    ("page", [0xFF, 0xFF, 0xFF]),
];
pub const STOCK_CADENCE_FOLLOWS_THE_DISPLAY: &str = "a display is awake or its state is unknown, and stock headless Firefox then takes vsync from it, so it may reach the patched cadence";

fn is_int(value: &Value, expected: i64) -> bool {
    python_equal(value, &Value::from(expected))
}

fn press_state_wrong(event: &Value) -> bool {
    !is_int(&event["buttons"], 1) || !python_equal(&event["pressure"], &json!(0.5))
}

pub fn segments_from_dragstart(log: &[Value]) -> Vec<Vec<&Value>> {
    let mut segments: Vec<Vec<&Value>> = Vec::new();
    for entry in log {
        if is_text(&entry["type"], "dragstart") {
            segments.push(Vec::new());
        }
        if let Some(last) = segments.last_mut() {
            last.push(entry);
        }
    }
    segments
}

pub fn held_button_problems(report: &Value) -> Vec<String> {
    let log = items(&report["page"]["log"]);
    let Some(start) = log
        .iter()
        .position(|entry| is_text(&entry["type"], "pointerdown"))
    else {
        return vec!["no pointerdown reached the page".into()];
    };
    let down = &log[start];
    let mut problems = Vec::new();
    if press_state_wrong(down) {
        problems.push(format!(
            "pointerdown reported buttons {} pressure {}",
            python_str(&down["buttons"]),
            python_str(&down["pressure"])
        ));
    }
    let end = log
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, entry)| is_text(&entry["type"], "pointerup"))
        .map_or(log.len(), |(index, _)| index);
    let held: Vec<&Value> = log[start..end]
        .iter()
        .filter(|entry| is_text(&entry["type"], "pointermove"))
        .collect();
    if held.is_empty() {
        problems.push("no pointermove while held".into());
    }
    let wrong: Vec<&&Value> = held
        .iter()
        .filter(|entry| press_state_wrong(entry))
        .collect();
    if let Some(first) = wrong.first() {
        problems.push(format!(
            "{} of {} held moves reported buttons {} pressure {}",
            wrong.len(),
            held.len(),
            python_str(&first["buttons"]),
            python_str(&first["pressure"])
        ));
    }
    problems
}

pub fn colour_problems(report: &Value) -> Vec<String> {
    let display = &report["page"]["display"];
    let mut problems = Vec::new();
    if !is_int(&display["colorDepth"], 30) {
        problems.push(format!(
            "screen.colorDepth is {}",
            python_str(&display["colorDepth"])
        ));
    }
    if display["videoDynamicRangeHigh"] != Value::Bool(true) {
        problems.push("(video-dynamic-range: high) does not match".into());
    }
    if display["dynamicRangeHigh"] != Value::Bool(false) {
        problems.push("(dynamic-range: high) matches, which no Firefox build reports".into());
    }
    problems
}

pub fn drag_problems(report: &Value) -> Vec<String> {
    let segments = segments_from_dragstart(items(&report["page"]["log"]));
    let [accepted, refused] = segments.as_slice() else {
        return vec![format!(
            "expected 2 drags, saw {} dragstart",
            segments.len()
        )];
    };
    let mut problems = Vec::new();
    let payload_dropped = accepted
        .iter()
        .find(|entry| is_text(&entry["type"], "drop") && is_text(&entry["target"], "accept"))
        .is_some_and(|drop| is_text(&drop["data"], "payload"));
    if !payload_dropped {
        problems.push("the accepting target got no drop with the payload".into());
    }
    let accepted_end = accepted
        .iter()
        .find(|entry| is_text(&entry["type"], "dragend"));
    if !accepted_end.is_some_and(|end| is_text(&end["dropEffect"], "move")) {
        let effect =
            accepted_end.map_or_else(|| "None".into(), |end| python_str(&end["dropEffect"]));
        problems.push(format!("the accepted drag ended with dropEffect {effect}"));
    }
    let target_events: Vec<&str> = refused
        .iter()
        .filter(|entry| {
            is_text(&entry["target"], "refuse")
                && ["dragenter", "dragover", "dragleave", "drop"]
                    .iter()
                    .any(|kind| is_text(&entry["type"], kind))
        })
        .filter_map(|entry| entry["type"].as_str())
        .collect();
    if target_events.last() != Some(&"dragleave") {
        let recent: Vec<Value> = target_events
            .iter()
            .skip(target_events.len().saturating_sub(3))
            .map(|kind| Value::from(*kind))
            .collect();
        let shown = if recent.is_empty() {
            "no drag events".to_owned()
        } else {
            python_repr(&Value::Array(recent))
        };
        problems.push(format!("the refusing target saw {shown}"));
    }
    problems
}

fn details_of(log: &[Value], kind: &str) -> Value {
    Value::Array(
        log.iter()
            .filter(|entry| is_text(&entry["type"], kind))
            .map(|entry| entry["detail"].clone())
            .collect(),
    )
}

pub fn click_count_problems(report: &Value) -> Vec<String> {
    let log = items(&report["page"]["log"]);
    let expected = json!(CLICK_COUNT_DETAILS);
    let mut problems = Vec::new();
    for kind in ["mousedown", "click"] {
        let details = details_of(log, kind);
        if !python_equal(&details, &expected) {
            problems.push(format!("{kind} details {}", python_repr(&details)));
        }
    }
    let double: Vec<&Value> = log
        .iter()
        .filter(|entry| is_text(&entry["type"], "dblclick"))
        .collect();
    let single_trusted_double = matches!(
        double.as_slice(),
        [only] if only["trusted"] == Value::Bool(true) && is_int(&only["detail"], 2)
    );
    if !single_trusted_double {
        let shown: Vec<String> = double
            .iter()
            .map(|entry| {
                format!(
                    "({}, {})",
                    python_repr(&entry["trusted"]),
                    python_repr(&entry["detail"])
                )
            })
            .collect();
        problems.push(format!("dblclick events [{}]", shown.join(", ")));
    }
    problems
}

pub fn double_clicks(report: &Value) -> Vec<&Value> {
    items(&report["page"]["log"])
        .iter()
        .filter(|entry| is_text(&entry["type"], "dblclick"))
        .collect()
}

fn pixel_far_from(pixel: &Value, expected: &Value) -> bool {
    let (actual, wanted) = (items(pixel), items(expected));
    if actual.len() != wanted.len() {
        return true;
    }
    let widest = actual
        .iter()
        .zip(wanted)
        .map(|(left, right)| match (left.as_f64(), right.as_f64()) {
            (Some(left), Some(right)) => (left - right).abs(),
            (None, _) | (_, None) => f64::INFINITY,
        })
        .fold(0.0, f64::max);
    widest > CAPTURE_COLOUR_TOLERANCE
}

fn present(value: &Value) -> Option<&Value> {
    Some(value).filter(|found| !found.is_null())
}

pub fn frame_capture_problems_with(report: &Value, gpu_process: bool) -> Vec<String> {
    let Some(capture) = present(&report["capture"]) else {
        return vec!["no capture report".into()];
    };
    if capture.get("error").is_some() {
        return vec![format!("capture failed: {}", python_str(&capture["error"]))];
    }
    let mut problems = Vec::new();
    if !python_equal(&capture["gpuProcess"], &Value::Bool(gpu_process)) {
        problems.push(format!(
            "GPU process running: {}",
            python_str(&capture["gpuProcess"])
        ));
    }
    if !python_equal(&capture["frame"], &capture["box"]) {
        problems.push(format!(
            "frame {} for a {} box",
            python_repr(&capture["frame"]),
            python_repr(&capture["box"])
        ));
    }
    for (name, expected) in CAPTURE_COLOURS {
        let pixel = &capture["pixels"][name];
        let wanted = json!(expected);
        if pixel_far_from(pixel, &wanted) {
            problems.push(format!(
                "{name} pixel {}, expected {}",
                python_repr(pixel),
                python_repr(&wanted)
            ));
        }
    }
    problems
}

pub fn frame_capture_problems(report: &Value) -> Vec<String> {
    frame_capture_problems_with(report, false)
}

pub fn gpu_frame_capture_problems(report: &Value) -> Vec<String> {
    frame_capture_problems_with(report, true)
}

fn still_problems(encode: &Value) -> Vec<String> {
    let Some(still) = present(&encode["still"]) else {
        return vec!["no still after the page settled".into()];
    };
    let mut problems = Vec::new();
    let reference = &still["reference"];
    if truthy(&reference["differing"]) {
        problems.push(format!(
            "still differs from drawSnapshot in {} pixels, by up to {}",
            python_str(&reference["differing"]),
            python_str(&reference["largest"])
        ));
    }
    let pattern = json!({"checked": ENCODED_PATTERN_PIXELS, "differing": 0});
    if !python_equal(&still["pattern"], &pattern) {
        problems.push(format!("still pattern {}", python_repr(&still["pattern"])));
    }
    let tail = Value::Array(items(&still["rect"]).iter().skip(2).cloned().collect());
    if !python_equal(&still["bitmap"], &tail) {
        problems.push(format!(
            "still PNG {} for a {} rect",
            python_repr(&still["bitmap"]),
            python_repr(&still["rect"])
        ));
    }
    if let Some(flat) = still["flat"].as_object() {
        for (name, colour) in flat {
            if !python_equal(&colour["pixel"], &colour["expected"]) {
                problems.push(format!(
                    "still {name} {}, not {}",
                    python_repr(&colour["pixel"]),
                    python_repr(&colour["expected"])
                ));
            }
        }
    }
    problems
}

pub fn constrained_baseline(profile: &str) -> bool {
    let mut characters = profile.chars();
    let prefix: String = characters.by_ref().take(2).collect();
    let flags: String = characters.take(2).collect();
    prefix == "42" && i64::from_str_radix(&flags, 16).is_ok_and(|value| value & 0x40 != 0)
}

fn flat_decode_far(colour: &Value) -> bool {
    pixel_far_from(&colour["pixel"], &colour["expected"])
}

fn even(dimension: &Value) -> i64 {
    dimension.as_i64().unwrap_or_default() & !1
}

fn encoded_decode_problems(decode: &Value, problems: &mut Vec<String>) {
    if decode.get("error").is_some()
        || truthy(&decode["failure"])
        || !python_equal(&decode["output"], &decode["fed"])
    {
        problems.push(format!("decoding {}", python_repr(decode)));
        return;
    }
    let against = &decode["againstStill"];
    if against["psnr"]
        .as_f64()
        .is_some_and(|psnr| psnr < ENCODED_MINIMUM_PSNR)
    {
        problems.push(format!(
            "decoded frame against the still: {}",
            python_repr(against)
        ));
    }
    if let Some(flat) = decode["flat"].as_object() {
        for (name, colour) in flat {
            if flat_decode_far(colour) {
                problems.push(format!(
                    "decoded {name} {}, not {}",
                    python_repr(&colour["pixel"]),
                    python_repr(&colour["expected"])
                ));
            }
        }
    }
}

pub fn encoded_problems_with(report: &Value, gpu_process: bool) -> Vec<String> {
    let Some(encode) = present(&report["encode"]) else {
        return vec!["no encode report".into()];
    };
    if encode.get("error").is_some() {
        return vec![format!("encoding failed: {}", python_str(&encode["error"]))];
    }
    let mut problems = still_problems(encode);
    if !python_equal(&encode["gpuProcess"], &Value::Bool(gpu_process)) {
        problems.push(format!(
            "GPU process running: {}",
            python_str(&encode["gpuProcess"])
        ));
    }
    let interval_ms = 1000.0 / f64::from(ENCODED_REFRESH_RATE) + ENCODED_TIMING_SLACK_MS;
    let units = items(&encode["units"]);
    if !truthy(&encode["firstKey"]) || !truthy(&encode["parameterSets"]) {
        problems.push("a key unit lacks its leading SPS and PPS, or comes late".into());
    }
    if !truthy(&encode["timestampsIncrease"]) {
        problems.push("unit timestamps do not increase".into());
    }
    let frame = items(&encode["frame"]);
    let size = format!(
        "{}x{}",
        even(frame.first().unwrap_or(&Value::Null)),
        even(frame.get(1).unwrap_or(&Value::Null))
    );
    if !python_equal(&encode["sizes"], &json!([size])) {
        problems.push(format!(
            "unit sizes {} for frame {}",
            python_repr(&encode["sizes"]),
            python_repr(&encode["frame"])
        ));
    }
    if items(&encode["profiles"])
        .iter()
        .any(|profile| !profile.as_str().is_some_and(constrained_baseline))
    {
        problems.push(format!(
            "profiles {} are not Constrained Baseline",
            python_repr(&encode["profiles"])
        ));
    }
    let still = present(&encode["still"]);
    if let (Some(still), Some(last)) = (still, units.last())
        && !python_equal(&still["composite"], &last["composite"])
    {
        problems.push(format!(
            "still composite {}, last unit {}",
            python_str(&still["composite"]),
            python_str(&last["composite"])
        ));
    }
    encoded_decode_problems(&encode["decode"], &mut problems);
    let key = &encode["keyRequest"];
    if key["key"].is_null()
        || key["capturedAfterMs"]
            .as_f64()
            .is_some_and(|after| after > interval_ms)
    {
        problems.push(format!(
            "keyframe request took effect after {} ms",
            python_str(&key["capturedAfterMs"])
        ));
    }
    let rate = &encode["rateChange"];
    let before = numbers(&rate["before"]);
    if rate["after"].is_null()
        || rate["capturedAfterMs"]
            .as_f64()
            .is_some_and(|after| after > interval_ms)
    {
        problems.push(format!(
            "bitrate change took effect after {} ms",
            python_str(&rate["capturedAfterMs"])
        ));
    } else if rate["after"]["size"].as_f64().is_some_and(|size| {
        size > ENCODED_NEXT_UNIT_DROP * before.iter().copied().fold(f64::INFINITY, f64::min)
    }) || items(&rate["following"])
        .last()
        .and_then(Value::as_f64)
        .is_some_and(|last| {
            median(&before).is_some_and(|middle| last > ENCODED_SETTLED_DROP * middle)
        })
    {
        problems.push(format!(
            "units after the bitrate drop are {} bytes, before {}",
            python_repr(&rate["following"]),
            python_repr(&rate["before"])
        ));
    }
    if let Some(still) = still
        && !items(&encode["reencoded"]).iter().any(|unit| {
            truthy(&unit["key"]) && python_equal(&unit["composite"], &still["composite"])
        })
    {
        problems.push(format!(
            "no key re-encode of composite {}",
            python_str(&still["composite"])
        ));
    }
    problems
}

pub fn encoded_problems(report: &Value) -> Vec<String> {
    encoded_problems_with(report, false)
}

pub fn gpu_encoded_problems(report: &Value) -> Vec<String> {
    encoded_problems_with(report, true)
}

pub fn lossless_problems(report: &Value) -> Vec<String> {
    let Some(encode) = present(&report["encode"]) else {
        return vec!["no encode report".into()];
    };
    if encode.get("error").is_some() {
        return vec![format!("encoding failed: {}", python_str(&encode["error"]))];
    }
    let mut problems = still_problems(encode);
    if encode.get("units").is_some() {
        problems.push("the lossless preset sent video units".into());
    }
    let settled = encode["settledAt"].as_f64();
    if !items(&encode["stills"]).iter().any(|still| {
        matches!((still["at"].as_f64(), settled), (Some(at), Some(settled)) if at < settled)
    }) {
        problems.push("no still while the page kept changing".into());
    }
    if truthy(&encode["late"]) {
        problems.push(format!(
            "{} messages after the page settled",
            python_str(&encode["late"])
        ));
    }
    problems
}

pub fn cadence_problems(report: &Value) -> Vec<String> {
    let idle = numbers(&report["page"]["idleFrames"]);
    let moves: i64 = items(&report["page"]["log"])
        .iter()
        .filter(|entry| is_text(&entry["type"], "pointermove"))
        .map(|entry| entry["coalesced"].as_i64().unwrap_or_default())
        .sum();
    let mut problems = Vec::new();
    match median(&idle) {
        None => problems.push("no idle rAF interval".into()),
        Some(median) => {
            let near = idle
                .iter()
                .filter(|interval| {
                    (**interval - CADENCE_INTERVAL_MS).abs() <= CADENCE_INTERVAL_TOLERANCE_MS
                })
                .count();
            let share = near as f64 / idle.len() as f64;
            if (median - CADENCE_INTERVAL_MS).abs() > CADENCE_MEDIAN_TOLERANCE_MS {
                problems.push(format!("idle rAF median {median:.2} ms"));
            }
            if share < CADENCE_MINIMUM_SHARE {
                problems.push(format!(
                    "{:.0}% of {} idle rAF intervals within {} ms of {CADENCE_INTERVAL_MS:.2} ms",
                    share * 100.0,
                    idle.len(),
                    python_float(CADENCE_INTERVAL_TOLERANCE_MS)
                ));
            }
            let short = idle
                .iter()
                .filter(|interval| **interval < CADENCE_INTERVAL_MS - CADENCE_EARLY_MS)
                .count();
            if short < CADENCE_MINIMUM_SHORT {
                problems.push(format!(
                    "{short} idle rAF intervals over {} ms short",
                    python_float(CADENCE_EARLY_MS)
                ));
            }
        }
    }
    if i64::try_from(CADENCE_MOVES).ok() != Some(moves) {
        problems.push(format!(
            "{moves} coalesced pointer moves for {CADENCE_MOVES} moves"
        ));
    }
    problems
}

pub fn held_button_steps() -> Vec<Value> {
    let mut steps = vec![
        json!({"type": "move", "x": 100, "y": 450, "delayMs": 30}),
        json!({"type": "down", "x": 100, "y": 450, "delayMs": 30}),
    ];
    steps.extend((1..=10).map(
        |index| json!({"type": "move", "x": 100 + 8 * index, "y": 450 + 2 * index, "delayMs": 16}),
    ));
    steps.push(json!({"type": "up", "x": 180, "y": 470, "delayMs": 16}));
    steps
}

pub fn drag_to(x: i64, y: i64, pause_ms: i64) -> Vec<Value> {
    let (start_x, start_y) = (100_i64, 70_i64);
    let count = 20_i64;
    let mut steps = vec![
        json!({"type": "move", "x": start_x, "y": start_y, "delayMs": pause_ms}),
        json!({"type": "down", "x": start_x, "y": start_y, "delayMs": 30}),
    ];
    steps.extend((1..=count).map(|index| {
        json!({
            "type": "move",
            "x": start_x + ((x - start_x) * index).div_euclid(count),
            "y": start_y + ((y - start_y) * index).div_euclid(count),
            "delayMs": 16,
        })
    }));
    steps.push(json!({"type": "up", "x": x, "y": y, "delayMs": 30}));
    steps
}

pub fn drag_steps() -> Vec<Value> {
    let mut steps = drag_to(400, 100, 30);
    steps.extend(drag_to(400, 300, 800));
    steps
}

pub fn press_at(x: i64, y: i64, pause_ms: i64) -> Vec<Value> {
    vec![
        json!({"type": "down", "x": x, "y": y, "delayMs": pause_ms}),
        json!({"type": "up", "x": x, "y": y, "delayMs": 30}),
    ]
}

pub fn click_count_steps() -> Vec<Value> {
    let settle = i64::from(CLICK_COUNT_INTERVAL_MS) + 300;
    let mut steps = vec![json!({"type": "move", "x": 100, "y": 450, "delayMs": 30})];
    steps.extend(press_at(100, 450, 30));
    steps.extend(press_at(100, 450, 120));
    steps.push(json!({"type": "move", "x": 300, "y": 450, "delayMs": settle}));
    steps.extend(press_at(300, 450, 30));
    steps.extend(press_at(300, 450, 670));
    steps.push(json!({"type": "move", "x": 500, "y": 450, "delayMs": settle}));
    steps.extend(press_at(500, 450, 30));
    steps.push(json!({"type": "move", "x": 510, "y": 450, "delayMs": 60}));
    steps.extend(press_at(510, 450, 60));
    steps
}

pub fn cadence_steps() -> Vec<Value> {
    (0..CADENCE_MOVES)
        .map(|index| {
            let index = i64::try_from(index).unwrap_or_default();
            json!({"type": "move", "x": 60 + 8 * index, "y": 420 + (index % 20) * 4, "delayMs": 8})
        })
        .collect()
}
