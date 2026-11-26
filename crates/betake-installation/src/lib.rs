mod environment;
mod leftover;
mod patched;
mod prepare;
mod python;
mod settings;
mod version;

pub use betake_firefox::python_json::JsonContainer;
pub use environment::{Environment, Variable};
pub use leftover::{LEFTOVER_CREDENTIAL_FILES, LeftoverError, remove_leftover_credentials};
pub use patched::{PatchedBuildError, PatchedRelease, check_patched_build};
pub use prepare::{LaunchPermit, PrepareError, prepare};
pub use settings::{
    AdapterCommand, AddonDir, BrokerSettings, DataDir, Engine, FirefoxSettings, IdentitySource,
    PositiveSeconds, Pref, PrefInteger, Prefs, RegistrableDomain, ReleaseLine, RuntimeDir,
    SearchEnginePlace, Settings, SettingsError, Sources, TailnetSettings,
};
pub use version::{FirefoxVersion, VersionError};
