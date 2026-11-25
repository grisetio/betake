use betake_protocol::{Integer, Object, Value};

use super::json::{object, string};
use super::platform::Platform;
use super::prefs::Prefs;

pub const MACHINE_IDENTITY_VERSION: i64 = 4;
pub const WINDOW_ENV: &str = "BETAKE_FIREFOX_WINDOW";
pub const TIME_ZONE_ENV: &str = "TZ";
pub const PIXEL_RATIO_PREF: &str = "layout.css.devPixelsPerPx";
pub const LANGUAGES_PREF: &str = "intl.accept_languages";
const GRAPHICS_TEXT_LIMIT: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graphics {
    vendor: String,
    renderer: String,
}

impl Graphics {
    pub fn new(vendor: &str, renderer: &str) -> Option<Self> {
        (is_graphics_text(vendor) && is_graphics_text(renderer)).then(|| Self {
            vendor: vendor.to_owned(),
            renderer: renderer.to_owned(),
        })
    }

    pub fn vendor(&self) -> &str {
        &self.vendor
    }

    pub fn renderer(&self) -> &str {
        &self.renderer
    }
}

fn is_graphics_text(text: &str) -> bool {
    (1..=GRAPHICS_TEXT_LIMIT).contains(&text.chars().count())
        && !text
            .chars()
            .any(|character| character <= '\x1f' || character == '\x7f')
}

pub fn reported_graphics(report: &Value) -> Option<Graphics> {
    let report = object(report)?;
    let vendor = string(report.get("vendor")?)?.to_utf8()?;
    let renderer = string(report.get("renderer")?)?.to_utf8()?;
    Graphics::new(&vendor, &renderer)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineIdentity {
    pub screen: Size,
    pub available: Area,
    pub pixel_ratio: u32,
    pub colour_depth: u32,
    pub hdr: bool,
    pub refresh_rate: u32,
    pub graphics: Option<Graphics>,
    pub fonts: Vec<String>,
    pub logical_cores: u32,
    pub time_zone: String,
    pub languages: Vec<String>,
}

fn whole(value: u32) -> Value {
    Value::Integer(Integer::from(i64::from(value)))
}

fn text(value: &str) -> Value {
    Value::String(value.into())
}

fn texts(values: &[String]) -> Value {
    Value::Array(values.iter().map(|value| text(value)).collect())
}

fn record_of<const N: usize>(members: [(&str, Value); N]) -> Value {
    let mut record = Object::new();
    for (name, value) in members {
        record.insert(name, value);
    }
    Value::Object(record)
}

impl MachineIdentity {
    pub fn record(&self) -> Value {
        record_of([
            (
                "version",
                Value::Integer(Integer::from(MACHINE_IDENTITY_VERSION)),
            ),
            (
                "screen",
                record_of([
                    ("width", whole(self.screen.width)),
                    ("height", whole(self.screen.height)),
                ]),
            ),
            (
                "available",
                record_of([
                    ("left", whole(self.available.left)),
                    ("top", whole(self.available.top)),
                    ("width", whole(self.available.width)),
                    ("height", whole(self.available.height)),
                ]),
            ),
            ("pixel_ratio", whole(self.pixel_ratio)),
            ("colour_depth", whole(self.colour_depth)),
            ("hdr", Value::Bool(self.hdr)),
            ("refresh_rate", whole(self.refresh_rate)),
            (
                "graphics",
                self.graphics.as_ref().map_or(Value::Null, |graphics| {
                    record_of([
                        ("vendor", text(&graphics.vendor)),
                        ("renderer", text(&graphics.renderer)),
                    ])
                }),
            ),
            ("fonts", texts(&self.sorted_fonts())),
            ("logical_cores", whole(self.logical_cores)),
            ("time_zone", text(&self.time_zone)),
            ("languages", texts(&self.languages)),
        ])
    }

    fn sorted_fonts(&self) -> Vec<String> {
        let mut fonts = self.fonts.clone();
        fonts.sort();
        fonts
    }

    fn device_pixels(&self, logical: u32) -> u64 {
        u64::from(logical) * u64::from(self.pixel_ratio)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presentation {
    pub patch_gates: Vec<(&'static str, String)>,
    pub prefs: Prefs,
    pub environment: Vec<(&'static str, String)>,
}

pub fn firefox_presentation(identity: &MachineIdentity, platform: Platform) -> Presentation {
    let mut prefs = Prefs::new();
    prefs.set(PIXEL_RATIO_PREF, format!("{}.0", identity.pixel_ratio));
    prefs.set(LANGUAGES_PREF, identity.languages.join(", "));
    if let Some(frame_rate_pref) = platform.frame_rate_pref() {
        prefs.set(frame_rate_pref, i64::from(identity.refresh_rate));
    }
    let area = identity.available;
    let window = [area.left, area.top, area.width, area.height]
        .map(|edge| identity.device_pixels(edge).to_string())
        .join(",");
    Presentation {
        patch_gates: vec![
            (
                "MOZ_HEADLESS_WIDTH",
                identity.device_pixels(identity.screen.width).to_string(),
            ),
            (
                "MOZ_HEADLESS_HEIGHT",
                identity.device_pixels(identity.screen.height).to_string(),
            ),
            (
                "MOZ_HEADLESS_COLOR_DEPTH",
                identity.colour_depth.to_string(),
            ),
            (
                "MOZ_HEADLESS_HDR",
                if identity.hdr { "1" } else { "0" }.to_owned(),
            ),
            (
                "MOZ_HEADLESS_REFRESH_RATE",
                identity.refresh_rate.to_string(),
            ),
        ],
        prefs,
        environment: vec![
            (TIME_ZONE_ENV, identity.time_zone.clone()),
            (WINDOW_ENV, window),
        ],
    }
}
