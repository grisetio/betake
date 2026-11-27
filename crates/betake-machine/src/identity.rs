use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use betake_private_fs::PrivateDir;
use jiff::tz::TimeZone;
use serde_json::{Map, Value};

use crate::encode::encoded;
use crate::error::MachineIdentityError;
use crate::text::{Text, marked_json};

pub const MACHINE_IDENTITY_VERSION: u32 = 4;
pub const MACHINE_IDENTITY_FILE: &str = "machine-identity.json";
pub const PROFILE_DIRECTORY: &str = "profile";

const SCREEN_EDGE: RangeInclusive<u64> = 1..=16383;
const SCREEN_ORIGIN: RangeInclusive<u64> = 0..=16383;
const REFRESH_RATES: RangeInclusive<u64> = 24..=500;
const LOGICAL_CORES: RangeInclusive<u64> = 1..=256;
const LANGUAGE_LIMIT: usize = 16;
const LANGUAGE_SUBTAG_CHARACTERS: RangeInclusive<usize> = 1..=8;
const LANGUAGE_PRIMARY_CHARACTERS: RangeInclusive<usize> = 2..=8;
const FONT_LIMIT: usize = 4096;
const FONT_NAME_CHARACTERS: RangeInclusive<usize> = 1..=64;
const GRAPHICS_TEXT_CHARACTERS: RangeInclusive<usize> = 1..=256;
const PYTHON_TZPATH: &str =
    "/usr/share/zoneinfo:/usr/lib/zoneinfo:/usr/share/lib/zoneinfo:/etc/zoneinfo";
static TIME_ZONE_PATH: RwLock<Option<Vec<PathBuf>>> = RwLock::new(None);
const STORED_FIELDS: [&str; 11] = [
    "screen",
    "available",
    "pixel_ratio",
    "colour_depth",
    "hdr",
    "refresh_rate",
    "graphics",
    "fonts",
    "logical_cores",
    "time_zone",
    "languages",
];

pub(crate) fn whole(
    value: &Value,
    name: &'static str,
    allowed: RangeInclusive<u64>,
) -> Result<u16, MachineIdentityError> {
    value
        .as_u64()
        .filter(|number| allowed.contains(number))
        .and_then(|number| u16::try_from(number).ok())
        .ok_or(MachineIdentityError::NotWhole(name))
}

fn members<'a, const N: usize>(
    value: &'a Value,
    keys: [&str; N],
) -> Result<[&'a Value; N], MachineIdentityError> {
    let object = value
        .as_object()
        .filter(|object| object.len() == N)
        .ok_or(MachineIdentityError::Malformed)?;
    let mut found = [&Value::Null; N];
    for (slot, key) in found.iter_mut().zip(keys) {
        *slot = object.get(key).ok_or(MachineIdentityError::Malformed)?;
    }
    Ok(found)
}

pub(crate) fn strings(
    value: &Value,
    name: &'static str,
) -> Result<Vec<String>, MachineIdentityError> {
    value
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .ok_or(MachineIdentityError::NotNames(name))
}

fn plain(point: u32) -> bool {
    !matches!(point, 0x00..=0x1F | 0x7F)
}

fn plain_text(text: &Text, characters: RangeInclusive<usize>) -> bool {
    characters.contains(&text.code_points().len())
        && text.code_points().iter().all(|point| plain(*point))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Size {
    pub fn new(width: u64, height: u64) -> Result<Self, MachineIdentityError> {
        Self::from_values(&width.into(), &height.into())
    }

    pub(crate) fn from_values(width: &Value, height: &Value) -> Result<Self, MachineIdentityError> {
        Ok(Self {
            width: whole(width, "screen width", SCREEN_EDGE)?,
            height: whole(height, "screen height", SCREEN_EDGE)?,
        })
    }

    pub fn width(self) -> u16 {
        self.width
    }

    pub fn height(self) -> u16 {
        self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub(crate) left: u16,
    pub(crate) top: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Area {
    pub fn new(left: u64, top: u64, width: u64, height: u64) -> Result<Self, MachineIdentityError> {
        Self::from_values([&left.into(), &top.into(), &width.into(), &height.into()])
    }

    pub(crate) fn from_values(
        [left, top, width, height]: [&Value; 4],
    ) -> Result<Self, MachineIdentityError> {
        Ok(Self {
            left: whole(left, "available screen left", SCREEN_ORIGIN)?,
            top: whole(top, "available screen top", SCREEN_ORIGIN)?,
            width: whole(width, "available screen width", SCREEN_EDGE)?,
            height: whole(height, "available screen height", SCREEN_EDGE)?,
        })
    }

    pub fn left(self) -> u16 {
        self.left
    }

    pub fn top(self) -> u16 {
        self.top
    }

    pub fn width(self) -> u16 {
        self.width
    }

    pub fn height(self) -> u16 {
        self.height
    }

    fn inside(self, screen: Size) -> bool {
        u32::from(self.left) + u32::from(self.width) <= u32::from(screen.width)
            && u32::from(self.top) + u32::from(self.height) <= u32::from(screen.height)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graphics {
    vendor: Text,
    renderer: Text,
}

impl Graphics {
    pub fn new(
        vendor: impl Into<Text>,
        renderer: impl Into<Text>,
    ) -> Result<Self, MachineIdentityError> {
        let graphics = Self {
            vendor: vendor.into(),
            renderer: renderer.into(),
        };
        if plain_text(&graphics.vendor, GRAPHICS_TEXT_CHARACTERS)
            && plain_text(&graphics.renderer, GRAPHICS_TEXT_CHARACTERS)
        {
            Ok(graphics)
        } else {
            Err(MachineIdentityError::GraphicsNotPlainText)
        }
    }

    fn from_record(value: &Value) -> Result<Self, MachineIdentityError> {
        match members(value, ["vendor", "renderer"])? {
            [Value::String(vendor), Value::String(renderer)] => {
                Self::new(Text::unmarked(vendor), Text::unmarked(renderer))
            }
            [_, _] => Err(MachineIdentityError::GraphicsNotPlainText),
        }
    }

    pub fn vendor(&self) -> &Text {
        &self.vendor
    }

    pub fn renderer(&self) -> &Text {
        &self.renderer
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelRatio {
    One,
    Two,
}

impl PixelRatio {
    pub fn new(ratio: u64) -> Result<Self, MachineIdentityError> {
        presented(&ratio.into()).map(|ratio: Spelled<Self>| ratio.value)
    }

    pub fn number(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourDepth {
    Standard,
    Deep,
}

impl ColourDepth {
    pub fn new(depth: u64) -> Result<Self, MachineIdentityError> {
        presented(&depth.into()).map(|depth: Spelled<Self>| depth.value)
    }

    pub fn number(self) -> u8 {
        match self {
            Self::Standard => 24,
            Self::Deep => 30,
        }
    }
}

trait Presented: Copy + Sized + 'static {
    const CHOICES: &'static [Self];
    const REFUSAL: MachineIdentityError;
    fn presented_number(self) -> u8;
}

impl Presented for PixelRatio {
    const CHOICES: &'static [Self] = &[Self::One, Self::Two];
    const REFUSAL: MachineIdentityError = MachineIdentityError::PixelRatio;

    fn presented_number(self) -> u8 {
        self.number()
    }
}

impl Presented for ColourDepth {
    const CHOICES: &'static [Self] = &[Self::Standard, Self::Deep];
    const REFUSAL: MachineIdentityError = MachineIdentityError::ColourDepth;

    fn presented_number(self) -> u8 {
        self.number()
    }
}

#[derive(Debug, Clone, Copy)]
struct Spelled<T> {
    value: T,
    as_fraction: bool,
}

impl<T: PartialEq> PartialEq for Spelled<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<T: Presented> Spelled<T> {
    fn text(self) -> String {
        let number = self.value.presented_number();
        if self.as_fraction {
            format!("{number}.0")
        } else {
            number.to_string()
        }
    }
}

fn presented<T: Presented>(value: &Value) -> Result<Spelled<T>, MachineIdentityError> {
    let number = match value {
        Value::Number(number) => number,
        Value::Array(_) | Value::Object(_) => return Err(MachineIdentityError::Malformed),
        Value::Null | Value::Bool(_) | Value::String(_) => return Err(T::REFUSAL),
    };
    T::CHOICES
        .iter()
        .find(|choice| number.as_f64() == Some(f64::from(choice.presented_number())))
        .map(|choice| Spelled {
            value: *choice,
            as_fraction: number.is_f64(),
        })
        .ok_or(T::REFUSAL)
}

pub fn reset_time_zone_path(to: Option<Vec<PathBuf>>) {
    *TIME_ZONE_PATH
        .write()
        .unwrap_or_else(PoisonError::into_inner) = to;
}

pub fn known_time_zone(name: &str) -> bool {
    match &*TIME_ZONE_PATH
        .read()
        .unwrap_or_else(PoisonError::into_inner)
    {
        Some(directories) => known_time_zone_in(name, directories.iter().map(PathBuf::as_path)),
        None => {
            let runtime = std::env::var("BETAKE_TZPATH").ok();
            let path = runtime
                .as_deref()
                .filter(|value| !value.is_empty())
                .or_else(|| option_env!("BETAKE_TZPATH").filter(|value| !value.is_empty()))
                .unwrap_or(PYTHON_TZPATH);
            known_time_zone_in(name, path.split(':').map(Path::new))
        }
    }
}

pub fn known_time_zone_in<'a>(name: &str, directories: impl IntoIterator<Item = &'a Path>) -> bool {
    name.split('/')
        .all(|component| !["", ".", ".."].contains(&component))
        && directories
            .into_iter()
            .filter(|directory| directory.is_absolute())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
            .and_then(|path| std::fs::read(path).ok())
            .is_some_and(|content| TimeZone::tzif(name, &content).is_ok())
}

pub(crate) fn language_tag(tag: &str) -> bool {
    let mut subtags = tag.split('-');
    let primary = subtags.next().is_some_and(|primary| {
        LANGUAGE_PRIMARY_CHARACTERS.contains(&primary.len())
            && primary.bytes().all(|byte| byte.is_ascii_alphabetic())
    });
    primary
        && subtags.all(|subtag| {
            LANGUAGE_SUBTAG_CHARACTERS.contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

pub(crate) fn font_name(name: &Text) -> bool {
    plain_text(name, FONT_NAME_CHARACTERS)
        && !name
            .code_points()
            .iter()
            .any(|point| [u32::from('"'), u32::from('\\')].contains(point))
}

pub(crate) fn font_name_str(name: &str) -> bool {
    font_name(&Text::from(name))
}

fn distinct<T: std::hash::Hash + Eq>(items: impl Iterator<Item = T>) -> bool {
    let mut seen = HashSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

pub(crate) struct Draft {
    pub(crate) screen: Size,
    pub(crate) available: Area,
    pub(crate) pixel_ratio: Value,
    pub(crate) colour_depth: Value,
    pub(crate) hdr: Value,
    pub(crate) refresh_rate: Value,
    pub(crate) graphics: Option<Graphics>,
    pub(crate) fonts: Vec<Text>,
    pub(crate) logical_cores: Value,
    pub(crate) time_zone: Value,
    pub(crate) languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MachineIdentity {
    screen: Size,
    available: Area,
    pixel_ratio: Spelled<PixelRatio>,
    colour_depth: Spelled<ColourDepth>,
    hdr: bool,
    refresh_rate: u16,
    graphics: Option<Graphics>,
    fonts: Vec<Text>,
    logical_cores: u16,
    time_zone: String,
    languages: Vec<String>,
}

impl MachineIdentity {
    pub(crate) fn assemble(draft: Draft) -> Result<Self, MachineIdentityError> {
        if !draft.available.inside(draft.screen) {
            return Err(MachineIdentityError::AvailableOutsideScreen);
        }
        let pixel_ratio: Spelled<PixelRatio> = presented(&draft.pixel_ratio)?;
        let colour_depth: Spelled<ColourDepth> = presented(&draft.colour_depth)?;
        let hdr = draft
            .hdr
            .as_bool()
            .filter(|hdr| !(*hdr && colour_depth.value == ColourDepth::Standard))
            .ok_or(MachineIdentityError::Hdr)?;
        let refresh_rate = whole(&draft.refresh_rate, "refresh rate", REFRESH_RATES)?;
        let logical_cores = whole(&draft.logical_cores, "logical core count", LOGICAL_CORES)?;
        let time_zone = draft
            .time_zone
            .as_str()
            .filter(|name| known_time_zone(name))
            .ok_or(MachineIdentityError::TimeZone)?
            .to_owned();
        let languages = draft.languages;
        if !(1..=LANGUAGE_LIMIT).contains(&languages.len())
            || !languages.iter().all(|tag| language_tag(tag))
            || !distinct(languages.iter().map(|tag| tag.to_ascii_lowercase()))
        {
            return Err(MachineIdentityError::Languages);
        }
        let mut fonts = draft.fonts;
        if fonts.len() > FONT_LIMIT || !fonts.iter().all(font_name) || !distinct(fonts.iter()) {
            return Err(MachineIdentityError::Fonts);
        }
        fonts.sort();
        Ok(Self {
            screen: draft.screen,
            available: draft.available,
            pixel_ratio,
            colour_depth,
            hdr,
            refresh_rate,
            graphics: draft.graphics,
            fonts,
            logical_cores,
            time_zone,
            languages,
        })
    }

    pub fn from_record(record: &Map<String, Value>) -> Result<Self, MachineIdentityError> {
        let version = record.get("version").and_then(Value::as_f64);
        if version != Some(f64::from(MACHINE_IDENTITY_VERSION)) {
            return Err(MachineIdentityError::AnotherVersion);
        }
        let mut fields = [&Value::Null; STORED_FIELDS.len()];
        for (slot, key) in fields.iter_mut().zip(STORED_FIELDS) {
            *slot = record.get(key).ok_or(MachineIdentityError::OtherFields)?;
        }
        if record.len() != STORED_FIELDS.len() + 1 {
            return Err(MachineIdentityError::OtherFields);
        }
        let [
            screen,
            available,
            pixel_ratio,
            colour_depth,
            hdr,
            refresh_rate,
            graphics,
            fonts,
            logical_cores,
            time_zone,
            languages,
        ] = fields;
        let [width, height] = members(screen, ["width", "height"])?;
        let screen = Size::from_values(width, height)?;
        let available = Area::from_values(members(available, ["left", "top", "width", "height"])?)?;
        let graphics = if graphics.is_null() {
            None
        } else {
            Some(Graphics::from_record(graphics)?)
        };
        Self::assemble(Draft {
            screen,
            available,
            pixel_ratio: pixel_ratio.clone(),
            colour_depth: colour_depth.clone(),
            hdr: hdr.clone(),
            refresh_rate: refresh_rate.clone(),
            graphics,
            fonts: strings(fonts, "fonts")?
                .iter()
                .map(|name| Text::unmarked(name))
                .collect(),
            logical_cores: logical_cores.clone(),
            time_zone: time_zone.clone(),
            languages: strings(languages, "languages")?,
        })
    }

    pub fn from_json_bytes(content: &[u8]) -> Result<Self, MachineIdentityError> {
        let record: Value = serde_json::from_slice(&marked_json(content))
            .map_err(|_| MachineIdentityError::Unreadable)?;
        Self::from_record(record.as_object().ok_or(MachineIdentityError::Malformed)?)
    }

    pub fn encoded(&self) -> Vec<u8> {
        encoded(self)
    }

    pub fn with_graphics(&self, graphics: Option<Graphics>) -> Self {
        Self {
            graphics,
            ..self.clone()
        }
    }

    pub fn screen(&self) -> Size {
        self.screen
    }

    pub fn available(&self) -> Area {
        self.available
    }

    pub fn pixel_ratio(&self) -> PixelRatio {
        self.pixel_ratio.value
    }

    pub fn colour_depth(&self) -> ColourDepth {
        self.colour_depth.value
    }

    pub fn hdr(&self) -> bool {
        self.hdr
    }

    pub fn refresh_rate(&self) -> u16 {
        self.refresh_rate
    }

    pub fn graphics(&self) -> Option<&Graphics> {
        self.graphics.as_ref()
    }

    pub fn fonts(&self) -> &[Text] {
        &self.fonts
    }

    pub fn logical_cores(&self) -> u16 {
        self.logical_cores
    }

    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }

    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    pub fn device_screen(&self) -> Result<Size, MachineIdentityError> {
        let ratio = u64::from(self.pixel_ratio().number());
        Size::new(
            u64::from(self.screen.width) * ratio,
            u64::from(self.screen.height) * ratio,
        )
    }

    pub fn colour_bits(&self) -> u8 {
        self.colour_depth().number() / 3
    }

    pub(crate) fn pixel_ratio_text(&self) -> String {
        self.pixel_ratio.text()
    }

    pub(crate) fn colour_depth_text(&self) -> String {
        self.colour_depth.text()
    }
}

pub fn identity_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PROFILE_DIRECTORY).join(MACHINE_IDENTITY_FILE)
}

pub fn load_machine_identity(path: &Path) -> Result<MachineIdentity, MachineIdentityError> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(MachineIdentityError::Unreadable);
    };
    let directory = if directory.as_os_str().is_empty() {
        Path::new(".")
    } else {
        directory
    };
    let content = PrivateDir::verify(directory)
        .and_then(|directory| directory.read(name))
        .map_err(|_| MachineIdentityError::Unreadable)?;
    let record: Value = serde_json::from_slice(&marked_json(&content))
        .map_err(|_| MachineIdentityError::Unreadable)?;
    MachineIdentity::from_record(record.as_object().ok_or(MachineIdentityError::Malformed)?)
}

#[cfg(test)]
pub(crate) fn fixture_zones() {
    reset_time_zone_path(Some(vec![
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine/zoneinfo"),
    ]));
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::{MACHINE_IDENTITY_FILE, fixture_zones, load_machine_identity};
    use crate::measured::MeasuredMachine;

    #[test]
    fn an_identity_in_the_working_directory_loads_by_its_bare_name() {
        fixture_zones();
        let identity = MeasuredMachine {
            display: None,
            fonts: vec![String::from("Arial")],
            logical_cores: 8,
            time_zone: String::from("Europe/Paris"),
            languages: vec![String::from("en-US")],
        }
        .identity(None)
        .unwrap();
        let root = std::env::temp_dir().join(format!("betake-bare-name-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join(MACHINE_IDENTITY_FILE);
        fs::write(&path, identity.encoded()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let working = std::env::current_dir().unwrap();

        std::env::set_current_dir(&root).unwrap();
        let loaded = load_machine_identity(Path::new(MACHINE_IDENTITY_FILE));
        std::env::set_current_dir(working).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(Ok(identity), loaded);
    }
}
