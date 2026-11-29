use serde_json::{Value, json};

use super::fields::{
    contains, get, index, integer, key, last, list, number, numbers, object, path, text,
};
use super::python::{
    is_text, median, python_float, python_repr, python_str, python_text_repr, truthy,
};
use crate::registry::{CaseError, CaseOutcome, python_equal};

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
pub const LOG_REPORT: &str = "log";
pub const SKIPPED_BLITS_MARKER: &str = "skips blits the widget discards";
pub const RESUMED_BLITS_MARKER: &str = "blits into the widget's draw target";
pub const STOCK_CADENCE_FOLLOWS_THE_DISPLAY: &str = "a display is awake or its state is unknown, and stock headless Firefox then takes vsync from it, so it may reach the patched cadence";

fn is_int(value: &Value, expected: i64) -> bool {
    python_equal(value, &Value::from(expected))
}

fn press_state_wrong(event: &Value) -> CaseOutcome<bool> {
    let buttons = key(event, "buttons")?;
    let pressure = key(event, "pressure")?;
    Ok(!is_int(buttons, 1) || !python_equal(pressure, &json!(0.5)))
}

fn entry_types(log: &[Value]) -> CaseOutcome<Vec<&Value>> {
    log.iter().map(|entry| key(entry, "type")).collect()
}

pub fn segments_from_dragstart(log: &[Value]) -> CaseOutcome<Vec<Vec<&Value>>> {
    let mut segments: Vec<Vec<&Value>> = Vec::new();
    for entry in log {
        if is_text(key(entry, "type")?, "dragstart") {
            segments.push(Vec::new());
        }
        if let Some(last) = segments.last_mut() {
            last.push(entry);
        }
    }
    Ok(segments)
}

pub fn held_button_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let log = list(path(report, &["page", "log"])?)?;
    let types = entry_types(log)?;
    let Some(start) = types.iter().position(|kind| is_text(kind, "pointerdown")) else {
        return Ok(vec!["no pointerdown reached the page".into()]);
    };
    let down = index(log, start)?;
    let mut problems = Vec::new();
    if press_state_wrong(down)? {
        problems.push(format!(
            "pointerdown reported buttons {} pressure {}",
            python_str(key(down, "buttons")?),
            python_str(key(down, "pressure")?)
        ));
    }
    let end = types
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, kind)| is_text(kind, "pointerup"))
        .map_or(log.len(), |(position, _)| position);
    let held: Vec<&Value> = log
        .iter()
        .zip(&types)
        .take(end)
        .skip(start)
        .filter(|(_, kind)| is_text(kind, "pointermove"))
        .map(|(entry, _)| entry)
        .collect();
    if held.is_empty() {
        problems.push("no pointermove while held".into());
    }
    let mut wrong = Vec::new();
    for entry in &held {
        if press_state_wrong(entry)? {
            wrong.push(*entry);
        }
    }
    if let Some(first) = wrong.first() {
        problems.push(format!(
            "{} of {} held moves reported buttons {} pressure {}",
            wrong.len(),
            held.len(),
            python_str(key(first, "buttons")?),
            python_str(key(first, "pressure")?)
        ));
    }
    Ok(problems)
}

pub fn colour_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let display = path(report, &["page", "display"])?;
    let mut problems = Vec::new();
    let depth = key(display, "colorDepth")?;
    if !is_int(depth, 30) {
        problems.push(format!("screen.colorDepth is {}", python_str(depth)));
    }
    if *key(display, "videoDynamicRangeHigh")? != Value::Bool(true) {
        problems.push("(video-dynamic-range: high) does not match".into());
    }
    if *key(display, "dynamicRangeHigh")? != Value::Bool(false) {
        problems.push("(dynamic-range: high) matches, which no Firefox build reports".into());
    }
    Ok(problems)
}

const REFUSED_TARGET_EVENTS: [&str; 4] = ["dragenter", "dragover", "dragleave", "drop"];

pub fn drag_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let segments = segments_from_dragstart(list(path(report, &["page", "log"])?)?)?;
    let [accepted, refused] = segments.as_slice() else {
        return Ok(vec![format!(
            "expected 2 drags, saw {} dragstart",
            segments.len()
        )]);
    };
    let mut problems = Vec::new();
    let mut first_drop = None;
    for entry in accepted {
        if is_text(key(entry, "type")?, "drop") && is_text(key(entry, "target")?, "accept") {
            first_drop = Some(*entry);
            break;
        }
    }
    let payload_dropped = match first_drop {
        Some(drop) => get(drop, "data")?.is_some_and(|data| is_text(data, "payload")),
        None => false,
    };
    if !payload_dropped {
        problems.push("the accepting target got no drop with the payload".into());
    }
    let mut accepted_end = None;
    for entry in accepted {
        if is_text(key(entry, "type")?, "dragend") {
            accepted_end = Some(*entry);
            break;
        }
    }
    let effect = match accepted_end {
        Some(end) => get(end, "dropEffect")?,
        None => None,
    };
    if !effect.is_some_and(|effect| is_text(effect, "move")) {
        let shown = effect.map_or_else(|| "None".to_owned(), python_str);
        problems.push(format!("the accepted drag ended with dropEffect {shown}"));
    }
    let mut target_events: Vec<Value> = Vec::new();
    for entry in refused {
        let kind = key(entry, "type")?;
        if is_text(key(entry, "target")?, "refuse")
            && REFUSED_TARGET_EVENTS
                .iter()
                .any(|wanted| is_text(kind, wanted))
        {
            target_events.push(kind.clone());
        }
    }
    if !target_events
        .last()
        .is_some_and(|kind| is_text(kind, "dragleave"))
    {
        let recent: Vec<Value> = target_events
            .iter()
            .skip(target_events.len().saturating_sub(3))
            .cloned()
            .collect();
        let shown = if recent.is_empty() {
            "no drag events".to_owned()
        } else {
            python_repr(&Value::Array(recent))
        };
        problems.push(format!("the refusing target saw {shown}"));
    }
    Ok(problems)
}

fn entries_of<'a>(log: &'a [Value], kind: &str) -> CaseOutcome<Vec<&'a Value>> {
    let mut found = Vec::new();
    for entry in log {
        if is_text(key(entry, "type")?, kind) {
            found.push(entry);
        }
    }
    Ok(found)
}

fn details_of(log: &[Value], kind: &str) -> CaseOutcome<Value> {
    Ok(Value::Array(
        entries_of(log, kind)?
            .into_iter()
            .map(|entry| key(entry, "detail").cloned())
            .collect::<CaseOutcome<Vec<_>>>()?,
    ))
}

pub fn click_count_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let log = list(path(report, &["page", "log"])?)?;
    let expected = json!(CLICK_COUNT_DETAILS);
    let mut problems = Vec::new();
    for kind in ["mousedown", "click"] {
        let details = details_of(log, kind)?;
        if !python_equal(&details, &expected) {
            problems.push(format!("{kind} details {}", python_repr(&details)));
        }
    }
    let double = entries_of(log, "dblclick")?;
    let pairs: Vec<(&Value, &Value)> = double
        .iter()
        .map(|entry| Ok((key(entry, "trusted")?, key(entry, "detail")?)))
        .collect::<CaseOutcome<_>>()?;
    let single_trusted_double = matches!(
        pairs.as_slice(),
        [(trusted, detail)] if **trusted == Value::Bool(true) && is_int(detail, 2)
    );
    if !single_trusted_double {
        let shown: Vec<String> = pairs
            .iter()
            .map(|(trusted, detail)| format!("({}, {})", python_repr(trusted), python_repr(detail)))
            .collect();
        problems.push(format!("dblclick events [{}]", shown.join(", ")));
    }
    Ok(problems)
}

pub fn double_clicks(report: &Value) -> CaseOutcome<Vec<&Value>> {
    entries_of(list(path(report, &["page", "log"])?)?, "dblclick")
}

fn pixel_far_from(pixel: &Value, expected: &Value) -> CaseOutcome<bool> {
    let (actual, wanted) = (list(pixel)?, list(expected)?);
    if actual.len() != wanted.len() {
        return Err(CaseError::error(
            "ValueError",
            "zip() arguments have different lengths",
        ));
    }
    if actual.is_empty() {
        return Err(CaseError::error(
            "ValueError",
            "max() iterable argument is empty",
        ));
    }
    let mut widest: f64 = 0.0;
    for (left, right) in actual.iter().zip(wanted) {
        widest = widest.max((number(left)? - number(right)?).abs());
    }
    Ok(widest > CAPTURE_COLOUR_TOLERANCE)
}

pub fn frame_capture_problems_with(report: &Value, gpu_process: bool) -> CaseOutcome<Vec<String>> {
    let Some(capture) = get(report, "capture")? else {
        return Ok(vec!["no capture report".into()]);
    };
    if contains(capture, "error")? {
        return Ok(vec![format!(
            "capture failed: {}",
            python_str(key(capture, "error")?)
        )]);
    }
    let mut problems = Vec::new();
    let running = key(capture, "gpuProcess")?;
    if !python_equal(running, &Value::Bool(gpu_process)) {
        problems.push(format!("GPU process running: {}", python_str(running)));
    }
    let (frame, bounds) = (key(capture, "frame")?, key(capture, "box")?);
    if !python_equal(frame, bounds) {
        problems.push(format!(
            "frame {} for a {} box",
            python_repr(frame),
            python_repr(bounds)
        ));
    }
    let pixels = key(capture, "pixels")?;
    for (name, expected) in CAPTURE_COLOURS {
        let pixel = key(pixels, name)?;
        let wanted = json!(expected);
        if pixel_far_from(pixel, &wanted)? {
            problems.push(format!(
                "{name} pixel {}, expected {}",
                python_repr(pixel),
                python_repr(&wanted)
            ));
        }
    }
    Ok(problems)
}

pub fn frame_capture_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    frame_capture_problems_with(report, false)
}

pub fn gpu_frame_capture_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    frame_capture_problems_with(report, true)
}

pub fn still_problems(encode: &Value) -> CaseOutcome<Vec<String>> {
    let Some(still) = get(encode, "still")? else {
        return Ok(vec!["no still after the page settled".into()]);
    };
    let mut problems = Vec::new();
    let reference = key(still, "reference")?;
    let differing = key(reference, "differing")?;
    if truthy(differing) {
        problems.push(format!(
            "still differs from drawSnapshot in {} pixels, by up to {}",
            python_str(differing),
            python_str(key(reference, "largest")?)
        ));
    }
    let pattern = key(still, "pattern")?;
    if !python_equal(
        pattern,
        &json!({"checked": ENCODED_PATTERN_PIXELS, "differing": 0}),
    ) {
        problems.push(format!("still pattern {}", python_repr(pattern)));
    }
    let bitmap = key(still, "bitmap")?;
    let rect = key(still, "rect")?;
    let tail = Value::Array(list(rect)?.iter().skip(2).cloned().collect());
    if !python_equal(bitmap, &tail) {
        problems.push(format!(
            "still PNG {} for a {} rect",
            python_repr(bitmap),
            python_repr(rect)
        ));
    }
    for (name, colour) in object(key(still, "flat")?)? {
        let (pixel, expected) = (key(colour, "pixel")?, key(colour, "expected")?);
        if !python_equal(pixel, expected) {
            problems.push(format!(
                "still {name} {}, not {}",
                python_repr(pixel),
                python_repr(expected)
            ));
        }
    }
    Ok(problems)
}

pub fn constrained_baseline(profile: &str) -> CaseOutcome<bool> {
    let mut characters = profile.chars();
    let prefix: String = characters.by_ref().take(2).collect();
    if prefix != "42" {
        return Ok(false);
    }
    let flags: String = characters.take(2).collect();
    let value = i64::from_str_radix(&flags, 16).map_err(|_| {
        CaseError::error(
            "ValueError",
            format!(
                "invalid literal for int() with base 16: {}",
                python_text_repr(&flags)
            ),
        )
    })?;
    Ok(value & 0x40 != 0)
}

fn encoded_decode_problems(decode: &Value, problems: &mut Vec<String>) -> CaseOutcome {
    if contains(decode, "error")?
        || truthy(key(decode, "failure")?)
        || !python_equal(key(decode, "output")?, key(decode, "fed")?)
    {
        problems.push(format!("decoding {}", python_repr(decode)));
        return Ok(());
    }
    let against = key(decode, "againstStill")?;
    let psnr = key(against, "psnr")?;
    if !psnr.is_null() && number(psnr)? < ENCODED_MINIMUM_PSNR {
        problems.push(format!(
            "decoded frame against the still: {}",
            python_repr(against)
        ));
    }
    for (name, colour) in object(key(decode, "flat")?)? {
        let (pixel, expected) = (key(colour, "pixel")?, key(colour, "expected")?);
        if pixel_far_from(pixel, expected)? {
            problems.push(format!(
                "decoded {name} {}, not {}",
                python_repr(pixel),
                python_repr(expected)
            ));
        }
    }
    Ok(())
}

fn took_too_long(request: &Value, outcome: &str, interval_ms: f64) -> CaseOutcome<bool> {
    let done = key(request, outcome)?;
    let after = key(request, "capturedAfterMs")?;
    if done.is_null() {
        return Ok(true);
    }
    Ok(number(after)? > interval_ms)
}

fn smallest(values: &[f64]) -> CaseOutcome<f64> {
    values
        .iter()
        .copied()
        .reduce(f64::min)
        .ok_or_else(|| CaseError::error("ValueError", "min() iterable argument is empty"))
}

pub fn encoded_problems_with(report: &Value, gpu_process: bool) -> CaseOutcome<Vec<String>> {
    let Some(encode) = get(report, "encode")? else {
        return Ok(vec!["no encode report".into()]);
    };
    if contains(encode, "error")? {
        return Ok(vec![format!(
            "encoding failed: {}",
            python_str(key(encode, "error")?)
        )]);
    }
    let mut problems = still_problems(encode)?;
    let running = key(encode, "gpuProcess")?;
    if !python_equal(running, &Value::Bool(gpu_process)) {
        problems.push(format!("GPU process running: {}", python_str(running)));
    }
    let interval_ms = 1000.0 / f64::from(ENCODED_REFRESH_RATE) + ENCODED_TIMING_SLACK_MS;
    let units = list(key(encode, "units")?)?;
    if !truthy(key(encode, "firstKey")?) || !truthy(key(encode, "parameterSets")?) {
        problems.push("a key unit lacks its leading SPS and PPS, or comes late".into());
    }
    if !truthy(key(encode, "timestampsIncrease")?) {
        problems.push("unit timestamps do not increase".into());
    }
    let sizes = key(encode, "sizes")?;
    let frame = key(encode, "frame")?;
    let dimensions = list(frame)?;
    let size = format!(
        "{}x{}",
        integer(index(dimensions, 0)?)? & !1,
        integer(index(dimensions, 1)?)? & !1
    );
    if !python_equal(sizes, &json!([size])) {
        problems.push(format!(
            "unit sizes {} for frame {}",
            python_repr(sizes),
            python_repr(frame)
        ));
    }
    let profiles = key(encode, "profiles")?;
    for profile in list(profiles)? {
        if !constrained_baseline(text(profile)?)? {
            problems.push(format!(
                "profiles {} are not Constrained Baseline",
                python_repr(profiles)
            ));
            break;
        }
    }
    let still = get(encode, "still")?;
    if let Some(still) = still
        && let Some(last_unit) = units.last()
    {
        let (composite, last) = (key(still, "composite")?, key(last_unit, "composite")?);
        if !python_equal(composite, last) {
            problems.push(format!(
                "still composite {}, last unit {}",
                python_str(composite),
                python_str(last)
            ));
        }
    }
    encoded_decode_problems(key(encode, "decode")?, &mut problems)?;
    let key_request = key(encode, "keyRequest")?;
    if took_too_long(key_request, "key", interval_ms)? {
        problems.push(format!(
            "keyframe request took effect after {} ms",
            python_str(key(key_request, "capturedAfterMs")?)
        ));
    }
    let rate = key(encode, "rateChange")?;
    if took_too_long(rate, "after", interval_ms)? {
        problems.push(format!(
            "bitrate change took effect after {} ms",
            python_str(key(rate, "capturedAfterMs")?)
        ));
    } else {
        let size = number(path(rate, &["after", "size"])?)?;
        let before_value = key(rate, "before")?;
        let before = numbers(before_value)?;
        let next_unit_grew = size > ENCODED_NEXT_UNIT_DROP * smallest(&before)?;
        let following = key(rate, "following")?;
        let settled_grew = next_unit_grew || {
            let final_unit = number(last(list(following)?)?)?;
            let middle = median(&before)
                .ok_or_else(|| CaseError::error("StatisticsError", "no median for empty data"))?;
            final_unit > ENCODED_SETTLED_DROP * middle
        };
        if settled_grew {
            problems.push(format!(
                "units after the bitrate drop are {} bytes, before {}",
                python_repr(following),
                python_repr(before_value)
            ));
        }
    }
    if let Some(still) = still {
        let mut reencoded = false;
        for unit in list(key(encode, "reencoded")?)? {
            if truthy(key(unit, "key")?)
                && python_equal(key(unit, "composite")?, key(still, "composite")?)
            {
                reencoded = true;
                break;
            }
        }
        if !reencoded {
            problems.push(format!(
                "no key re-encode of composite {}",
                python_str(key(still, "composite")?)
            ));
        }
    }
    Ok(problems)
}

pub fn encoded_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    encoded_problems_with(report, false)
}

pub fn gpu_encoded_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    encoded_problems_with(report, true)
}

pub fn lossless_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let Some(encode) = get(report, "encode")? else {
        return Ok(vec!["no encode report".into()]);
    };
    if contains(encode, "error")? {
        return Ok(vec![format!(
            "encoding failed: {}",
            python_str(key(encode, "error")?)
        )]);
    }
    let mut problems = still_problems(encode)?;
    if contains(encode, "units")? {
        problems.push("the lossless preset sent video units".into());
    }
    let mut changing = false;
    for still in list(key(encode, "stills")?)? {
        if number(key(still, "at")?)? < number(key(encode, "settledAt")?)? {
            changing = true;
            break;
        }
    }
    if !changing {
        problems.push("no still while the page kept changing".into());
    }
    let late = key(encode, "late")?;
    if truthy(late) {
        problems.push(format!(
            "{} messages after the page settled",
            python_str(late)
        ));
    }
    Ok(problems)
}

pub fn cadence_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    let idle = numbers(path(report, &["page", "idleFrames"])?)?;
    let mut moves: i64 = 0;
    for entry in entries_of(list(path(report, &["page", "log"])?)?, "pointermove")? {
        moves += integer(key(entry, "coalesced")?)?;
    }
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
    Ok(problems)
}

const GPU_PROCESS_LOG_PREFIX: &str = "[GPU ";

fn missing_markers(report: &Value, markers: &[&str]) -> CaseOutcome<Vec<String>> {
    let log = text(key(report, LOG_REPORT)?)?;
    Ok(markers
        .iter()
        .filter(|marker| !log.contains(**marker))
        .map(|marker| format!("the log lacks \"{marker}\""))
        .collect())
}

pub fn discarded_blits_problems_with(
    report: &Value,
    gpu_process: bool,
) -> CaseOutcome<Vec<String>> {
    let mut problems = cadence_problems(report)?;
    if gpu_process {
        let log = text(key(report, LOG_REPORT)?)?;
        let skipped_in_gpu = log.lines().any(|line| {
            line.contains(GPU_PROCESS_LOG_PREFIX) && line.contains(SKIPPED_BLITS_MARKER)
        });
        if !skipped_in_gpu {
            problems.push(format!(
                "the GPU process log lacks \"{SKIPPED_BLITS_MARKER}\""
            ));
        }
    } else {
        problems.extend(missing_markers(report, &[SKIPPED_BLITS_MARKER])?);
    }
    Ok(problems)
}

pub fn discarded_blits_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    discarded_blits_problems_with(report, false)
}

pub fn gpu_discarded_blits_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    discarded_blits_problems_with(report, true)
}

pub fn capture_after_discarded_blits_problems_with(
    report: &Value,
    gpu_process: bool,
) -> CaseOutcome<Vec<String>> {
    let mut problems = frame_capture_problems_with(report, gpu_process)?;
    problems.extend(missing_markers(
        report,
        &[SKIPPED_BLITS_MARKER, RESUMED_BLITS_MARKER],
    )?);
    Ok(problems)
}

pub fn capture_after_discarded_blits_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    capture_after_discarded_blits_problems_with(report, false)
}

pub fn gpu_capture_after_discarded_blits_problems(report: &Value) -> CaseOutcome<Vec<String>> {
    capture_after_discarded_blits_problems_with(report, true)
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
