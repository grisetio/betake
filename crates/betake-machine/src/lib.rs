mod capture;
mod encode;
mod error;
mod identity;
mod measured;
mod repository;
mod setup;
mod text;

pub use error::{MachineIdentityError, MachineMeasureError, MachineSetupError};
pub use identity::{
    Area, ColourDepth, Graphics, MACHINE_IDENTITY_FILE, MACHINE_IDENTITY_VERSION, MachineIdentity,
    PROFILE_DIRECTORY, PixelRatio, Size, identity_path, known_time_zone, known_time_zone_in,
    load_machine_identity, reset_time_zone_path,
};
pub use measured::{BUILT_IN_DISPLAY, MeasuredDisplay, MeasuredMachine};
pub use repository::source_repository;
pub use setup::{
    IdentityChange, IdentityField, MACHINE_IDENTITY_COMMAND, MachineSetup, SetupReport, describe,
};
pub use text::Text;
