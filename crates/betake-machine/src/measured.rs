use crate::error::MachineIdentityError;
use crate::identity::{Area, ColourDepth, Draft, Graphics, MachineIdentity, PixelRatio, Size};
use crate::text::Text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredDisplay {
    pub screen: Size,
    pub available: Area,
    pub pixel_ratio: PixelRatio,
    pub colour_depth: ColourDepth,
    pub hdr: bool,
    pub refresh_rate: u32,
}

pub const BUILT_IN_DISPLAY: MeasuredDisplay = MeasuredDisplay {
    screen: Size {
        width: 1920,
        height: 1080,
    },
    available: Area {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    },
    pixel_ratio: PixelRatio::One,
    colour_depth: ColourDepth::Standard,
    hdr: false,
    refresh_rate: 60,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasuredMachine {
    pub display: Option<MeasuredDisplay>,
    pub fonts: Vec<String>,
    pub logical_cores: u32,
    pub time_zone: String,
    pub languages: Vec<String>,
}

impl MeasuredMachine {
    pub fn presented_display(&self) -> MeasuredDisplay {
        self.display.unwrap_or(BUILT_IN_DISPLAY)
    }

    pub fn identity(
        &self,
        graphics: Option<Graphics>,
    ) -> Result<MachineIdentity, MachineIdentityError> {
        let display = self.presented_display();
        MachineIdentity::assemble(Draft {
            screen: display.screen,
            available: display.available,
            pixel_ratio: display.pixel_ratio.number().into(),
            colour_depth: display.colour_depth.number().into(),
            hdr: display.hdr.into(),
            refresh_rate: display.refresh_rate.into(),
            graphics,
            fonts: self
                .fonts
                .iter()
                .map(|name| Text::from(name.as_str()))
                .collect(),
            logical_cores: self.logical_cores.into(),
            time_zone: self.time_zone.as_str().into(),
            languages: self.languages.clone(),
        })
    }
}
