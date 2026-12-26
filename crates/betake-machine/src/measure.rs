use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::error::MachineMeasureError;
use crate::host::{Host, LinkFailure, RunFailure};
use crate::identity::{Area, ColourDepth, Size, font_name_str, language_tag};
use crate::measured::{MeasuredDisplay, MeasuredMachine};
use crate::python_text::{
    digit_run, digit_runs, is_space, rate_between, size_in, split_lines, strip, universal_newlines,
};

pub const COMMAND_LIMIT: Duration = Duration::from_secs(20);
const EXTENDED_RANGE_FLOOR: f64 = 1.0;
const LOCAL_TIME: &str = "/etc/localtime";
const ZONE_MARKER: &str = "zoneinfo/";
const UNIVERSAL_ZONE: &str = "UTC";
const DRM_CONNECTORS: &str = "/sys/class/drm";
const CONNECTOR_PREFIX: &str = "card";
const UNSEEN_CONNECTORS: [&str; 2] = ["Virtual", "Writeback"];
const MAIN_DISPLAY: &str = "spdisplays_yes";
const LOCALE_ENVIRONMENT: [&str; 3] = ["LC_ALL", "LC_MESSAGES", "LANG"];
const UNNAMED_LOCALES: [&str; 2] = ["C", "POSIX"];

struct Command {
    program: &'static str,
    arguments: &'static [&'static str],
}

const DISPLAYS_COMMAND: Command = Command {
    program: "/usr/sbin/system_profiler",
    arguments: &["SPDisplaysDataType", "-json"],
};
const LANGUAGES_COMMAND: Command = Command {
    program: "/usr/bin/defaults",
    arguments: &["read", "-g", "AppleLanguages"],
};
const SCREEN_COMMAND: Command = Command {
    program: "/usr/bin/osascript",
    arguments: &[
        "-l",
        "JavaScript",
        "-e",
        concat!(
            "ObjC.import(\"AppKit\");",
            "var s=$.NSScreen.mainScreen,v=s.visibleFrame;",
            "JSON.stringify({visible:[v.origin.x,v.origin.y,v.size.width,v.size.height],",
            "edr:s.maximumPotentialExtendedDynamicRangeColorComponentValue})",
        ),
    ],
};
const MAC_FONTS_COMMAND: Command = Command {
    program: "/usr/bin/osascript",
    arguments: &[
        "-l",
        "JavaScript",
        "-e",
        concat!(
            "ObjC.import(\"AppKit\");",
            "JSON.stringify(ObjC.deepUnwrap($.NSFontManager.sharedFontManager",
            ".availableFontFamilies))",
        ),
    ],
};
const FONTCONFIG_COMMAND: Command = Command {
    program: "fc-list",
    arguments: &["--format", "%{family[0]}\\n"],
};
const XRANDR_COMMAND: Command = Command {
    program: "xrandr",
    arguments: &["--current"],
};
const WORKAREA_COMMAND: Command = Command {
    program: "xprop",
    arguments: &["-root", "-notype", "_NET_WORKAREA"],
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

pub fn measure_machine(
    platform: Platform,
    host: &dyn Host,
) -> Result<MeasuredMachine, MachineMeasureError> {
    let (display, fonts, languages) = match platform {
        Platform::MacOs => (
            mac_display(host)?,
            mac_fonts(host)?,
            parse_languages(&run_output(host, &LANGUAGES_COMMAND)?),
        ),
        Platform::Linux => (
            linux_display(host)?,
            font_families(&run_output(host, &FONTCONFIG_COMMAND)?),
            locale_languages(host),
        ),
    };
    if languages.is_empty() {
        return Err(MachineMeasureError::NoLanguage);
    }
    Ok(MeasuredMachine {
        display,
        fonts,
        logical_cores: host.logical_cores(),
        time_zone: system_time_zone(host)?,
        languages,
    })
}

fn run_output(host: &dyn Host, command: &Command) -> Result<String, MachineMeasureError> {
    let executable = if command.program.contains('/') {
        PathBuf::from(command.program)
    } else {
        host.find(command.program)
            .ok_or(MachineMeasureError::NotInstalled(command.program))?
    };
    let unanswered = MachineMeasureError::DidNotAnswer(command.program);
    let printed = match host.run(&executable, command.arguments, COMMAND_LIMIT) {
        Ok(printed) => printed,
        Err(RunFailure::Unstartable | RunFailure::TimedOut) => return Err(unanswered),
    };
    let text = host.text_encoding().decode(printed).ok_or(unanswered)?;
    Ok(strip(&universal_newlines(&text)).to_owned())
}

fn described(
    printed: &str,
    nothing: &str,
    unreadable: MachineMeasureError,
) -> Result<Value, MachineMeasureError> {
    serde_json::from_str(if printed.is_empty() { nothing } else { printed }).map_err(|_| unreadable)
}

fn whole(digits: &str) -> u64 {
    digits.parse().unwrap_or(u64::MAX)
}

fn bounded(number: f64) -> u32 {
    number as u32
}

struct MainDisplay {
    points: (u64, u64),
    pixel_width: f64,
    refresh_hz: Option<f64>,
}

fn listed(value: Option<&Value>) -> Result<&[Value], MachineMeasureError> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(Value::String(text)) if text.is_empty() => Ok(&[]),
        Some(Value::Object(fields)) if fields.is_empty() => Ok(&[]),
        Some(
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Object(_),
        ) => Err(MachineMeasureError::MainDisplayUndescribed),
    }
}

fn fields(value: &Value) -> Result<&Map<String, Value>, MachineMeasureError> {
    value
        .as_object()
        .ok_or(MachineMeasureError::MainDisplayUndescribed)
}

fn text_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

fn main_display(profile: &Value) -> Result<Option<MainDisplay>, MachineMeasureError> {
    for adapter in listed(fields(profile)?.get("SPDisplaysDataType"))? {
        for display in listed(fields(adapter)?.get("spdisplays_ndrvs"))? {
            let display = fields(display)?;
            if display.get("spdisplays_main").and_then(Value::as_str) != Some(MAIN_DISPLAY) {
                continue;
            }
            let pixels = size_in(text_of(display.get("_spdisplays_pixels")));
            let resolution = text_of(display.get("_spdisplays_resolution"));
            let (Some(pixels), Some(points)) = (pixels, size_in(resolution)) else {
                return Ok(None);
            };
            let points = (whole(points.0), whole(points.1));
            let pixel_width: f64 = pixels
                .0
                .parse()
                .map_err(|_| MachineMeasureError::MainDisplayUndescribed)?;
            if points.0 == 0 || !(pixel_width / points.0 as f64).is_finite() {
                return Err(MachineMeasureError::MainDisplayUndescribed);
            }
            let refresh_hz = rate_between(resolution, "@ ", "Hz")
                .map(|rate| {
                    rate.parse()
                        .map_err(|_| MachineMeasureError::MainDisplayUndescribed)
                })
                .transpose()?;
            return Ok(Some(MainDisplay {
                points,
                pixel_width,
                refresh_hz,
            }));
        }
    }
    Ok(None)
}

fn rounded(value: &Value) -> Result<i64, MachineMeasureError> {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::Bool(on) => Some(f64::from(u8::from(*on))),
        Value::Null | Value::String(_) | Value::Array(_) | Value::Object(_) => None,
    };
    number
        .map(|number| number.round_ties_even() as i64)
        .ok_or(MachineMeasureError::MainDisplayUndescribed)
}

fn extended_range(value: Option<&Value>) -> Result<f64, MachineMeasureError> {
    match value {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Bool(on)) => Ok(f64::from(u8::from(*on))),
        Some(Value::Number(number)) => number
            .as_f64()
            .ok_or(MachineMeasureError::MainDisplayUndescribed),
        Some(Value::String(text)) if text.is_empty() => Ok(0.0),
        Some(Value::Array(items)) if items.is_empty() => Ok(0.0),
        Some(Value::Object(fields)) if fields.is_empty() => Ok(0.0),
        Some(Value::String(_) | Value::Array(_) | Value::Object(_)) => {
            Err(MachineMeasureError::MainDisplayUndescribed)
        }
    }
}

fn mac_display(host: &dyn Host) -> Result<Option<MeasuredDisplay>, MachineMeasureError> {
    let undescribed = MachineMeasureError::MainDisplayUndescribed;
    let profile = described(
        &run_output(host, &DISPLAYS_COMMAND)?,
        "{}",
        undescribed.clone(),
    )?;
    let Some(display) = main_display(&profile)? else {
        return Ok(None);
    };
    let screen = described(&run_output(host, &SCREEN_COMMAND)?, "{}", undescribed)?;
    let visible = fields(&screen)?
        .get("visible")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    let (Some(refresh_hz), Some([left, bottom, visible_width, visible_height])) =
        (display.refresh_hz, visible)
    else {
        return Err(MachineMeasureError::MainDisplayIncomplete);
    };
    let (left, bottom) = (rounded(left)?, rounded(bottom)?);
    let (visible_width, visible_height) = (rounded(visible_width)?, rounded(visible_height)?);
    let hdr = extended_range(fields(&screen)?.get("edr"))? > EXTENDED_RANGE_FLOOR;
    let (width, height) = display.points;
    let screen = Size::new(width, height)?;
    let top = i128::from(height) - i128::from(bottom) - i128::from(visible_height);
    let available = Area::from_values([
        &left.into(),
        &i64::try_from(top).unwrap_or(-1).into(),
        &visible_width.into(),
        &visible_height.into(),
    ])?;
    let pixel_ratio = (display.pixel_width / width as f64).round_ties_even();
    let refresh_rate = refresh_hz.round_ties_even();
    if !refresh_rate.is_finite() {
        return Err(MachineMeasureError::MainDisplayUndescribed);
    }
    Ok(Some(MeasuredDisplay {
        screen,
        available,
        pixel_ratio: pixel_ratio as u64,
        colour_depth: if hdr {
            ColourDepth::Deep
        } else {
            ColourDepth::Standard
        },
        hdr,
        refresh_rate: bounded(refresh_rate),
    }))
}

fn mac_fonts(host: &dyn Host) -> Result<Vec<String>, MachineMeasureError> {
    let families = described(
        &run_output(host, &MAC_FONTS_COMMAND)?,
        "[]",
        MachineMeasureError::FontsUnlisted,
    )?;
    let names = families
        .as_array()
        .ok_or(MachineMeasureError::FontsUnlisted)?
        .iter()
        .map(|family| family.as_str().ok_or(MachineMeasureError::FontsUnlisted))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(font_families(&names.join("\n")))
}

fn font_families(text: &str) -> Vec<String> {
    split_lines(text)
        .into_iter()
        .filter(|name| font_name_str(name))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn distinct(tags: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for tag in tags {
        if language_tag(&tag) && !found.iter().any(|seen| seen.eq_ignore_ascii_case(&tag)) {
            found.push(tag);
        }
    }
    found
}

fn language_entry(line: &str) -> Option<&str> {
    let entry = line.strip_prefix('"').unwrap_or(line);
    let (tag, rest) = entry.split_at(
        entry
            .find(|character: char| !(character.is_ascii_alphanumeric() || character == '-'))
            .unwrap_or(entry.len()),
    );
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let rest = rest.trim_start_matches(is_space);
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    (rest.is_empty() && language_tag(tag)).then_some(tag)
}

fn parse_languages(text: &str) -> Vec<String> {
    let body = strip(text);
    let body = body.strip_prefix('(').unwrap_or(body);
    let body = body.strip_suffix(')').unwrap_or(body);
    distinct(
        split_lines(body)
            .iter()
            .filter_map(|line| language_entry(strip(line)))
            .map(str::to_owned),
    )
}

fn before(text: &str, separator: char) -> &str {
    text.split_once(separator).map_or(text, |(head, _)| head)
}

fn locale_languages(host: &dyn Host) -> Vec<String> {
    let listed = host.variable("LANGUAGE").unwrap_or_default();
    let named = LOCALE_ENVIRONMENT
        .iter()
        .find_map(|name| host.variable(name).filter(|value| !value.is_empty()))
        .unwrap_or_default();
    distinct(
        listed
            .split(':')
            .chain([named.as_str()])
            .filter(|locale| !locale.is_empty() && !UNNAMED_LOCALES.contains(&before(locale, '.')))
            .map(|locale| before(before(locale, '.'), '@').replace('_', "-")),
    )
}

fn system_time_zone(host: &dyn Host) -> Result<String, MachineMeasureError> {
    match host.local_time_link(Path::new(LOCAL_TIME)) {
        Err(LinkFailure::Missing) => Ok(UNIVERSAL_ZONE.to_owned()),
        Err(LinkFailure::Unreadable) => Err(MachineMeasureError::TimeZoneUnreadable),
        Ok(target) => target
            .split_once(ZONE_MARKER)
            .map(|(_, zone)| zone)
            .filter(|zone| !zone.is_empty())
            .map(str::to_owned)
            .ok_or(MachineMeasureError::NoTimeZone),
    }
}

struct XOutput {
    primary: bool,
    screen: Size,
    refresh_rate: Option<u32>,
}

fn x_output(line: &str) -> Option<(bool, &str, &str)> {
    let (name, rest) = line.split_at(line.find(is_space)?);
    let rest = rest.strip_prefix(" connected ")?;
    let (primary, rest) = match rest.strip_prefix("primary ") {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let (width, rest) = digit_run(rest);
    let (height, rest) = digit_run(rest.strip_prefix('x')?);
    let (left, rest) = digit_run(rest.strip_prefix('+')?);
    let (top, _) = digit_run(rest.strip_prefix('+')?);
    [name, width, height, left, top]
        .iter()
        .all(|part| !part.is_empty())
        .then_some((primary, width, height))
}

fn xrandr_display(
    text: &str,
    workarea: &str,
) -> Result<Option<MeasuredDisplay>, MachineMeasureError> {
    let mut outputs: Vec<XOutput> = Vec::new();
    let mut inside_output = false;
    for line in split_lines(text) {
        if !line.starts_with(' ') {
            inside_output = false;
            if let Some((primary, width, height)) = x_output(&line) {
                outputs.push(XOutput {
                    primary,
                    screen: Size::new(whole(width), whole(height))?,
                    refresh_rate: None,
                });
                inside_output = true;
            }
            continue;
        }
        let current = outputs
            .last_mut()
            .filter(|output| inside_output && output.refresh_rate.is_none());
        if let (Some(current), Some(rate)) = (current, rate_between(&line, "", "*")) {
            let rate = rate
                .parse::<f64>()
                .ok()
                .map(f64::round_ties_even)
                .filter(|rate| rate.is_finite())
                .ok_or(MachineMeasureError::NoRefreshRate)?;
            current.refresh_rate = Some(bounded(rate));
        }
    }
    let Some(main) = outputs
        .iter()
        .find(|output| output.primary)
        .or(outputs.first())
    else {
        return Ok(None);
    };
    let refresh_rate = main
        .refresh_rate
        .ok_or(MachineMeasureError::NoRefreshRate)?;
    let screen = main.screen;
    let values = digit_runs(workarea.split_once('=').map_or("", |(_, values)| values));
    let area = match values.as_slice() {
        [left, top, width, height, ..] => Some(Area::new(
            whole(left),
            whole(top),
            whole(width),
            whole(height),
        )?),
        _ => None,
    };
    let fits = |area: &Area| {
        u32::from(area.left()) + u32::from(area.width()) <= u32::from(screen.width())
            && u32::from(area.top()) + u32::from(area.height()) <= u32::from(screen.height())
    };
    let whole_screen = Area::new(0, 0, screen.width().into(), screen.height().into())?;
    Ok(Some(MeasuredDisplay {
        screen,
        available: area.filter(fits).unwrap_or(whole_screen),
        pixel_ratio: 1,
        colour_depth: ColourDepth::Standard,
        hdr: false,
        refresh_rate,
    }))
}

fn connected_displays(host: &dyn Host) -> Vec<String> {
    let mut connectors: Vec<_> = host
        .connectors(Path::new(DRM_CONNECTORS))
        .into_iter()
        .filter(|connector| {
            connector
                .name
                .strip_prefix(CONNECTOR_PREFIX)
                .is_some_and(|rest| rest.contains('-'))
        })
        .collect();
    connectors.sort_by(|first, second| first.name.cmp(&second.name));
    connectors
        .iter()
        .filter_map(|connector| {
            let name = connector.name.split_once('-').map_or("", |(_, name)| name);
            let kind = name.rsplit_once('-').map_or("", |(kind, _)| kind);
            let connected = connector
                .status
                .as_deref()
                .is_some_and(|status| strip(status) == "connected");
            (connected && !UNSEEN_CONNECTORS.contains(&kind)).then(|| name.to_owned())
        })
        .collect()
}

fn is_set(host: &dyn Host, name: &str) -> bool {
    host.variable(name).is_some_and(|value| !value.is_empty())
}

fn linux_display(host: &dyn Host) -> Result<Option<MeasuredDisplay>, MachineMeasureError> {
    if is_set(host, "DISPLAY") {
        let workarea = if host.find(WORKAREA_COMMAND.program).is_some() {
            run_output(host, &WORKAREA_COMMAND)?
        } else {
            String::new()
        };
        let xrandr = run_output(host, &XRANDR_COMMAND)?;
        let display = xrandr_display(&xrandr, &workarea)?;
        if display.is_some() {
            return Ok(display);
        }
        if xrandr.is_empty() || !connected_displays(host).is_empty() {
            return Err(MachineMeasureError::DisplayNeedsX);
        }
    }
    if is_set(host, "WAYLAND_DISPLAY") {
        return Err(MachineMeasureError::DisplayNeedsX);
    }
    Ok(None)
}
