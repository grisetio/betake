use std::path::Path;

use betake_adapter_protocol::Json;
use betake_adapter_protocol::types::MachineReport;
use betake_firefox::launch::{
    Area, Graphics as LaunchGraphics, MachineIdentity as LaunchIdentity, Size,
};
use betake_machine::{
    Graphics as MachineGraphics, MachineIdentity, MachineSetup, MachineSetupError, Platform,
    SetupReport, SystemHost, measure_machine,
};
use betake_protocol::{Value, decode_payload};

pub trait MachineSource: Send {
    fn apply(&mut self) -> Result<(), MachineSetupError>;
    fn current(&mut self) -> Result<LaunchIdentity, MachineSetupError>;
    fn observe_graphics(
        &mut self,
        graphics: Option<LaunchGraphics>,
    ) -> Result<(), MachineSetupError>;
    fn take_reports(&mut self) -> Vec<MachineReport>;
}

pub struct SystemMachine(MachineSetup);

impl SystemMachine {
    pub fn new(data_dir: &Path) -> Self {
        Self(MachineSetup::new(data_dir, None, || {
            measure_machine(Platform::current(), &SystemHost)
        }))
    }
}

impl MachineSource for SystemMachine {
    fn apply(&mut self) -> Result<(), MachineSetupError> {
        self.0.apply().map(|_| ())
    }

    fn current(&mut self) -> Result<LaunchIdentity, MachineSetupError> {
        self.0
            .current()
            .map(|identity| to_launch_identity(&identity))
    }

    fn observe_graphics(
        &mut self,
        graphics: Option<LaunchGraphics>,
    ) -> Result<(), MachineSetupError> {
        let converted = graphics
            .and_then(|graphics| MachineGraphics::new(graphics.vendor(), graphics.renderer()).ok());
        self.0.observe_graphics(converted)
    }

    fn take_reports(&mut self) -> Vec<MachineReport> {
        self.0
            .take_reports()
            .into_iter()
            .map(|report| to_machine_report(&report))
            .collect()
    }
}

pub fn to_launch_identity(identity: &MachineIdentity) -> LaunchIdentity {
    let screen = identity.screen();
    let available = identity.available();
    LaunchIdentity {
        screen: Size {
            width: u32::from(screen.width()),
            height: u32::from(screen.height()),
        },
        available: Area {
            left: u32::from(available.left()),
            top: u32::from(available.top()),
            width: u32::from(available.width()),
            height: u32::from(available.height()),
        },
        pixel_ratio: u32::from(identity.pixel_ratio().number()),
        colour_depth: u32::from(identity.colour_depth().number()),
        hdr: identity.hdr(),
        refresh_rate: u32::from(identity.refresh_rate()),
        graphics: identity.graphics().and_then(|graphics| {
            LaunchGraphics::new(
                &graphics.vendor().to_string(),
                &graphics.renderer().to_string(),
            )
        }),
        fonts: identity.fonts().iter().map(ToString::to_string).collect(),
        logical_cores: u32::from(identity.logical_cores()),
        time_zone: identity.time_zone().to_owned(),
        languages: identity.languages().to_vec(),
    }
}

pub fn to_machine_report(report: &SetupReport) -> MachineReport {
    MachineReport {
        previous: report.previous().map(identity_json),
        identity: identity_json(report.identity()),
        built_in_display: report.built_in_display(),
    }
}

fn identity_json(identity: &MachineIdentity) -> Json {
    decode_payload(&identity.encoded())
        .ok()
        .and_then(|object| Json::from_page(&Value::Object(object)).ok())
        .unwrap_or(Json::Null)
}

pub fn parse_launch_identity(record: &serde_json::Value) -> Option<LaunchIdentity> {
    let fields = record.as_object()?;
    let whole = |value: &serde_json::Value| u32::try_from(value.as_u64()?).ok();
    let screen = fields.get("screen")?.as_object()?;
    let available = fields.get("available")?.as_object()?;
    let graphics = match fields.get("graphics")? {
        serde_json::Value::Null => None,
        serde_json::Value::Object(graphics) => Some(LaunchGraphics::new(
            graphics.get("vendor")?.as_str()?,
            graphics.get("renderer")?.as_str()?,
        )?),
        serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_)
        | serde_json::Value::Array(_) => return None,
    };
    let texts = |key: &str| {
        fields
            .get(key)?
            .as_array()?
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<String>>>()
    };
    Some(LaunchIdentity {
        screen: Size {
            width: whole(screen.get("width")?)?,
            height: whole(screen.get("height")?)?,
        },
        available: Area {
            left: whole(available.get("left")?)?,
            top: whole(available.get("top")?)?,
            width: whole(available.get("width")?)?,
            height: whole(available.get("height")?)?,
        },
        pixel_ratio: whole(fields.get("pixel_ratio")?)?,
        colour_depth: whole(fields.get("colour_depth")?)?,
        hdr: fields.get("hdr")?.as_bool()?,
        refresh_rate: whole(fields.get("refresh_rate")?)?,
        graphics,
        fonts: texts("fonts")?,
        logical_cores: whole(fields.get("logical_cores")?)?,
        time_zone: fields.get("time_zone")?.as_str()?.to_owned(),
        languages: texts("languages")?,
    })
}
