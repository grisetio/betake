use serde_json::{Map, Value};

use crate::error::MachineIdentityError;
use crate::identity::{Area, Draft, Graphics, MachineIdentity, Size, strings, whole};
use crate::text::Text;

const CAPTURE_SCHEMA: f64 = 1.0;
const HUMAN_CAPTURE: &str = "human";
const HDR_QUERY: &str = "(video-dynamic-range: high)";
const FRAME_SPREAD_MS: f64 = 2.0;
const REFRESH_RATES: std::ops::RangeInclusive<u64> = 24..=500;
const NULL: Value = Value::Null;

type Mapping = Map<String, Value>;

fn mapping<'a>(
    container: &'a Mapping,
    key: &'static str,
) -> Result<&'a Mapping, MachineIdentityError> {
    container
        .get(key)
        .and_then(Value::as_object)
        .ok_or(MachineIdentityError::CaptureLacks(key))
}

fn member<'a>(container: &'a Mapping, key: &str) -> &'a Value {
    container.get(key).unwrap_or(&NULL)
}

fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        (_, _) => left == right,
    }
}

fn whole_ratio(value: &Value) -> Value {
    match value.as_f64() {
        Some(ratio) if value.is_f64() && ratio.fract() == 0.0 => {
            serde_json::Number::from_i128(ratio as i128).map_or(NULL, Value::Number)
        }
        Some(_) | None => value.clone(),
    }
}

fn interval(frames: &Mapping, key: &str) -> Result<f64, MachineIdentityError> {
    member(frames, key)
        .as_f64()
        .filter(|interval| *interval > 0.0)
        .ok_or(MachineIdentityError::NoFrameIntervals)
}

fn refresh_rate(frames: &Mapping) -> Result<Value, MachineIdentityError> {
    let median = interval(frames, "medianMs")?;
    if interval(frames, "p90Ms")? - interval(frames, "p10Ms")? > FRAME_SPREAD_MS {
        return Err(MachineIdentityError::UnevenFrames);
    }
    let rate = serde_json::Number::from_i128((1000.0 / median).round_ties_even() as i128)
        .map_or(NULL, Value::Number);
    whole(&rate, "refresh rate", REFRESH_RATES).map(Value::from)
}

fn graphics(webgl: &Value) -> Result<Option<Graphics>, MachineIdentityError> {
    match (
        webgl.get("unmaskedVendor").and_then(Value::as_str),
        webgl.get("unmaskedRenderer").and_then(Value::as_str),
    ) {
        (Some(vendor), Some(renderer)) => Graphics::new(vendor, renderer).map(Some),
        (_, _) => Ok(None),
    }
}

impl MachineIdentity {
    pub fn from_capture(record: &Mapping) -> Result<Self, MachineIdentityError> {
        if member(record, "schema").as_f64() != Some(CAPTURE_SCHEMA) {
            return Err(MachineIdentityError::NotACapture);
        }
        let mode = member(record, "config").get("mode").and_then(Value::as_str);
        if mode != Some(HUMAN_CAPTURE) {
            return Err(MachineIdentityError::NotTakenByAPerson);
        }
        let device = mapping(record, "device")?;
        let screen = mapping(device, "screen")?;
        let window = mapping(device, "window")?;
        let frames = mapping(device, "frames")?;
        let intl = mapping(device, "intl")?;
        let navigator = mapping(device, "navigator")?;
        let media = mapping(device, "media")?;
        if !same(member(screen, "colorDepth"), member(screen, "pixelDepth")) {
            return Err(MachineIdentityError::DepthsDisagree);
        }
        let hdr = member(media, HDR_QUERY);
        if !hdr.is_boolean() {
            return Err(MachineIdentityError::HdrNotStated);
        }
        Self::assemble(Draft {
            screen: Size::from_values(member(screen, "width"), member(screen, "height"))?,
            available: Area::from_values([
                member(screen, "availLeft"),
                member(screen, "availTop"),
                member(screen, "availWidth"),
                member(screen, "availHeight"),
            ])?,
            pixel_ratio: whole_ratio(member(window, "devicePixelRatio")),
            colour_depth: member(screen, "colorDepth").clone(),
            hdr: hdr.clone(),
            refresh_rate: refresh_rate(frames)?,
            graphics: graphics(member(device, "webgl"))?,
            fonts: strings(member(device, "fonts"), "fonts")?
                .into_iter()
                .map(Text::from)
                .collect(),
            logical_cores: member(navigator, "hardwareConcurrency").clone(),
            time_zone: member(intl, "timeZone").clone(),
            languages: strings(member(navigator, "languages"), "languages")?,
        })
    }
}
