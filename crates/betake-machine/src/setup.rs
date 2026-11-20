use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use betake_private_fs::PrivateDir;

use crate::error::{MachineMeasureError, MachineSetupError};
use crate::identity::{
    Area, Graphics, MACHINE_IDENTITY_FILE, MachineIdentity, PROFILE_DIRECTORY, Size, identity_path,
    load_machine_identity,
};
use crate::measured::MeasuredMachine;
use crate::repository::inside_repository;

pub const MACHINE_IDENTITY_COMMAND: &str = "betake machine identity";

const LISTED_FONT_CHANGES: usize = 8;
const VALUE_CHARACTERS: usize = 1024;
const BUILT_IN_NOTE: &str = ", with betake's built-in display as this machine has none";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityField {
    Screen,
    Available,
    PixelRatio,
    ColourDepth,
    Hdr,
    RefreshRate,
    Graphics,
    Fonts,
    LogicalCores,
    TimeZone,
    Languages,
}

impl IdentityField {
    pub const ALL: [Self; 11] = [
        Self::Screen,
        Self::Available,
        Self::PixelRatio,
        Self::ColourDepth,
        Self::Hdr,
        Self::RefreshRate,
        Self::Graphics,
        Self::Fonts,
        Self::LogicalCores,
        Self::TimeZone,
        Self::Languages,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::Available => "available",
            Self::PixelRatio => "pixel_ratio",
            Self::ColourDepth => "colour_depth",
            Self::Hdr => "hdr",
            Self::RefreshRate => "refresh_rate",
            Self::Graphics => "graphics",
            Self::Fonts => "fonts",
            Self::LogicalCores => "logical_cores",
            Self::TimeZone => "time_zone",
            Self::Languages => "languages",
        }
    }

    fn label(self) -> String {
        self.name().replace('_', " ")
    }

    fn unchanged(self, old: &MachineIdentity, new: &MachineIdentity) -> bool {
        match self {
            Self::Screen => old.screen() == new.screen(),
            Self::Available => old.available() == new.available(),
            Self::PixelRatio => old.pixel_ratio() == new.pixel_ratio(),
            Self::ColourDepth => old.colour_depth() == new.colour_depth(),
            Self::Hdr => old.hdr() == new.hdr(),
            Self::RefreshRate => old.refresh_rate() == new.refresh_rate(),
            Self::Graphics => old.graphics() == new.graphics(),
            Self::Fonts => old.fonts() == new.fonts(),
            Self::LogicalCores => old.logical_cores() == new.logical_cores(),
            Self::TimeZone => old.time_zone() == new.time_zone(),
            Self::Languages => old.languages() == new.languages(),
        }
    }

    fn value(self, identity: &MachineIdentity) -> String {
        let text = match self {
            Self::Screen => size_text(identity.screen()),
            Self::Available => area_text(identity.available()),
            Self::PixelRatio => identity.pixel_ratio_text(),
            Self::ColourDepth => identity.colour_depth_text(),
            Self::Hdr => String::from(if identity.hdr() { "on" } else { "off" }),
            Self::RefreshRate => identity.refresh_rate().to_string(),
            Self::Graphics => graphics_text(identity.graphics()),
            Self::Fonts => format!("{} fonts", identity.fonts().len()),
            Self::LogicalCores => identity.logical_cores().to_string(),
            Self::TimeZone => identity.time_zone().to_owned(),
            Self::Languages => identity.languages().join(", "),
        };
        shortened(&text)
    }
}

fn shortened(text: &str) -> String {
    text.chars().take(VALUE_CHARACTERS).collect()
}

fn size_text(size: Size) -> String {
    format!("{}x{}", size.width(), size.height())
}

fn area_text(area: Area) -> String {
    format!(
        "{},{} {}x{}",
        area.left(),
        area.top(),
        area.width(),
        area.height()
    )
}

fn graphics_text(graphics: Option<&Graphics>) -> String {
    graphics.map_or_else(
        || String::from("none"),
        |graphics| format!("{} / {}", graphics.vendor(), graphics.renderer()),
    )
}

pub fn describe(identity: &MachineIdentity) -> String {
    format!(
        "screen {} at pixel ratio {}, colour depth {}{}, {} Hz, {} cores, {}, {}, {} fonts",
        size_text(identity.screen()),
        identity.pixel_ratio_text(),
        identity.colour_depth_text(),
        if identity.hdr() { " with HDR" } else { "" },
        identity.refresh_rate(),
        identity.logical_cores(),
        identity.time_zone(),
        identity.languages().join(", "),
        identity.fonts().len(),
    )
}

fn fonts_change(old: &[String], new: &[String]) -> String {
    let (old, new): (BTreeSet<&String>, BTreeSet<&String>) =
        (old.iter().collect(), new.iter().collect());
    let mut parts = vec![format!("{} fonts", new.len())];
    for (label, names) in [
        ("added", new.difference(&old).collect::<Vec<_>>()),
        ("removed", old.difference(&new).collect::<Vec<_>>()),
    ] {
        if names.is_empty() {
            continue;
        }
        let shown: Vec<&str> = names
            .iter()
            .take(LISTED_FONT_CHANGES)
            .map(|name| name.as_str())
            .collect();
        let more = match names.len().saturating_sub(LISTED_FONT_CHANGES) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        parts.push(format!("{label} {}{more}", shown.join(", ")));
    }
    parts.join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityChange {
    pub field: IdentityField,
    pub old: Option<String>,
    pub new: String,
}

fn identity_changes(old: Option<&MachineIdentity>, new: &MachineIdentity) -> Vec<IdentityChange> {
    IdentityField::ALL
        .into_iter()
        .filter(|field| !old.is_some_and(|old| field.unchanged(old, new)))
        .map(|field| IdentityChange {
            field,
            old: old.map(|old| field.value(old)),
            new: match (old, field) {
                (Some(old), IdentityField::Fonts) => {
                    shortened(&fonts_change(old.fonts(), new.fonts()))
                }
                (_, _) => field.value(new),
            },
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetupReport {
    previous: Option<MachineIdentity>,
    identity: MachineIdentity,
    built_in_display: bool,
}

impl SetupReport {
    pub fn previous(&self) -> Option<&MachineIdentity> {
        self.previous.as_ref()
    }

    pub fn identity(&self) -> &MachineIdentity {
        &self.identity
    }

    pub fn built_in_display(&self) -> bool {
        self.built_in_display
    }

    pub fn changes(&self) -> Vec<IdentityChange> {
        identity_changes(self.previous.as_ref(), &self.identity)
    }

    pub fn set_up(&self) -> bool {
        self.previous.is_none()
    }

    fn built_in_note(&self) -> &'static str {
        if self.built_in_display {
            BUILT_IN_NOTE
        } else {
            ""
        }
    }

    fn listed(&self) -> String {
        let listed: Vec<String> = self
            .changes()
            .into_iter()
            .map(|change| match change.old {
                Some(old) => format!("{} {old} -> {}", change.field.label(), change.new),
                None => format!("{} {}", change.field.label(), change.new),
            })
            .collect();
        listed.join("; ")
    }

    pub fn notice(&self) -> Option<String> {
        if self.changes().is_empty() {
            return None;
        }
        Some(if self.set_up() {
            format!(
                "betake set up this machine's identity: {}{}; {MACHINE_IDENTITY_COMMAND} shows it",
                describe(&self.identity),
                self.built_in_note(),
            )
        } else {
            format!(
                "this machine changed, so the browser now presents it: {}; {MACHINE_IDENTITY_COMMAND} shows it",
                self.listed(),
            )
        })
    }

    pub fn text(&self, applied: bool) -> String {
        let mut lines = vec![
            format!("{}{}", describe(&self.identity), self.built_in_note()),
            match self.identity.graphics() {
                None => String::from("graphics: measured when the browser starts"),
                graphics @ Some(_) => format!("graphics: {}", graphics_text(graphics)),
            },
        ];
        if self.changes().is_empty() {
            lines.push(String::from("this machine is unchanged"));
        } else {
            lines.push(format!("changed: {}", self.listed()));
            lines.push(String::from(if applied {
                "applied; the browser presents it from its next start"
            } else {
                "the browser is running, so this applies at its next start; running sessions keep the current identity"
            }));
        }
        lines.join("\n")
    }
}

type Measure = Box<dyn Fn() -> Result<MeasuredMachine, MachineMeasureError> + Send>;

pub struct MachineSetup {
    data_dir: PathBuf,
    repository: Option<PathBuf>,
    measure: Measure,
    current: Option<MachineIdentity>,
    built_in_display: bool,
    reports: Vec<SetupReport>,
}

impl MachineSetup {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        repository: Option<PathBuf>,
        measure: impl Fn() -> Result<MeasuredMachine, MachineMeasureError> + Send + 'static,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            repository,
            measure: Box::new(measure),
            current: None,
            built_in_display: false,
            reports: Vec::new(),
        }
    }

    pub fn path(&self) -> PathBuf {
        identity_path(&self.data_dir)
    }

    pub fn stored(&self) -> Result<Option<MachineIdentity>, MachineSetupError> {
        let path = self.path();
        if !path.exists() {
            return Ok(None);
        }
        match load_machine_identity(&path) {
            Ok(identity) => Ok(Some(identity)),
            Err(reason) => Err(MachineSetupError::StoredUnusable { path, reason }),
        }
    }

    pub fn pending(&self) -> Result<SetupReport, MachineSetupError> {
        let previous = self.stored()?;
        let measured = (self.measure)()?;
        let graphics = previous
            .as_ref()
            .and_then(|stored| stored.graphics().cloned());
        Ok(SetupReport {
            identity: measured.identity(graphics)?,
            previous,
            built_in_display: measured.display.is_none(),
        })
    }

    pub fn apply(&mut self) -> Result<SetupReport, MachineSetupError> {
        let report = self.pending()?;
        if !report.changes().is_empty() {
            self.store(&report.identity)?;
            self.reports.push(report.clone());
        }
        self.current = Some(report.identity.clone());
        self.built_in_display = report.built_in_display;
        Ok(report)
    }

    pub fn current(&mut self) -> Result<MachineIdentity, MachineSetupError> {
        match &self.current {
            Some(current) => Ok(current.clone()),
            None => self.apply().map(|report| report.identity),
        }
    }

    pub fn observe_graphics(
        &mut self,
        graphics: Option<Graphics>,
    ) -> Result<(), MachineSetupError> {
        let Some(current) = self.current.clone() else {
            return Ok(());
        };
        if current.graphics() == graphics.as_ref() {
            return Ok(());
        }
        let identity = current.with_graphics(graphics);
        self.store(&identity)?;
        self.current = Some(identity.clone());
        match self.reports.last_mut() {
            Some(pending) if pending.identity == current => pending.identity = identity,
            Some(_) | None => self.reports.push(SetupReport {
                previous: Some(current),
                identity,
                built_in_display: self.built_in_display,
            }),
        }
        Ok(())
    }

    pub fn take_reports(&mut self) -> Vec<SetupReport> {
        std::mem::take(&mut self.reports)
    }

    fn store(&self, identity: &MachineIdentity) -> Result<(), MachineSetupError> {
        if inside_repository(&self.data_dir, self.repository.as_deref()) {
            return Err(MachineSetupError::InsideRepository);
        }
        PrivateDir::ensure(&self.data_dir)
            .and_then(|_| PrivateDir::ensure(self.data_dir.join(PROFILE_DIRECTORY)))
            .and_then(|profile| {
                profile.replace(Path::new(MACHINE_IDENTITY_FILE), &identity.encoded())
            })
            .map_err(|reason| MachineSetupError::CannotStore {
                path: self.path(),
                reason,
            })
    }
}
