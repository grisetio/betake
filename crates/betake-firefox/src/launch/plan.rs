use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use betake_protocol::Object;

use super::addons::{Addons, addon_policy_arguments};
use super::failure::LaunchError;
use super::identity::{MachineIdentity, firefox_presentation};
use super::json::loaded_object;
use super::platform::{Platform, find_app};
use super::policies::{PolicyArgument, policies_document};
use super::prefs::{ACCEPTED_DATE_PREF, Prefs, driver_prefs};
use super::report::carries_gate;
use super::ublock::ublock_policy_arguments;
use crate::clock::Clock;

pub const CHANNEL_ENV: &str = "BETAKE_FIREFOX_CHANNEL";
pub const EXTENSION_ID: &str = "driver@betake.invalid";
pub const PATCH_GATE_PREFIX: &str = "MOZ_HEADLESS_";
pub const NONLOCAL_CONNECTIONS_ENV: &str = "MOZ_DISABLE_NONLOCAL_CONNECTIONS";
pub const SERIAL_BLOCKED_GATE: &str = "MOZ_HEADLESS_SERIAL_BLOCKED";
pub const FRAME_CAPTURE_GATE: &str = "MOZ_HEADLESS_FRAME_CAPTURE";
pub const EARLY_FRAMES_GATE: &str = "MOZ_HEADLESS_VSYNC_EARLY";
const GATE_ON: &str = "1";
const DEFAULT_PATCH_GATES: [(&str, &str); 7] = [
    ("MOZ_HEADLESS_MOUSE_BUTTONS", GATE_ON),
    ("MOZ_HEADLESS_DRAG", GATE_ON),
    ("MOZ_HEADLESS_REFRESH_RATE", "60"),
    (EARLY_FRAMES_GATE, "0.13,0.4,0.9"),
    ("MOZ_HEADLESS_CLICK_COUNT", "500"),
    (FRAME_CAPTURE_GATE, GATE_ON),
    (SERIAL_BLOCKED_GATE, GATE_ON),
];
const STRIPPED_ENVIRONMENT_PREFIXES: [&str; 2] = ["MOZ_", "XRE_"];
const HOME_SUFFIX: &str = "-home";
const LAUNCH_INSTALL_DIRECTORY: &str = "install";
const HOME_TEMPORARY_DIRECTORY: &str = "tmp";
const SERIAL_GUARD_ASK: &str = "<integer>3</integer>";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{name} is not a {PATCH_GATE_PREFIX}* patch gate")]
pub struct NotAPatchGate {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchGates(BTreeMap<String, String>);

impl PatchGates {
    pub fn new(gates: impl IntoIterator<Item = (String, String)>) -> Result<Self, NotAPatchGate> {
        let gates: BTreeMap<String, String> = gates.into_iter().collect();
        match gates
            .keys()
            .find(|name| !name.starts_with(PATCH_GATE_PREFIX))
        {
            Some(name) => Err(NotAPatchGate { name: name.clone() }),
            None => Ok(Self(gates)),
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
    }
}

impl Default for PatchGates {
    fn default() -> Self {
        Self(
            DEFAULT_PATCH_GATES
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchedBuild {
    pub gates: PatchGates,
    pub identity: Option<MachineIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Build {
    Signed,
    Patched(PatchedBuild),
}

impl Build {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Signed => "signed",
            Self::Patched(_) => "patched",
        }
    }

    pub fn identity(&self) -> Option<&MachineIdentity> {
        match self {
            Self::Signed => None,
            Self::Patched(patched) => patched.identity.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchConfig {
    pub platform: Platform,
    pub build: Build,
    pub browser_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub browser_home: PathBuf,
    pub extra_prefs: Prefs,
    pub refuse_nonlocal_connections: bool,
}

impl LaunchConfig {
    pub fn executable(&self) -> PathBuf {
        self.platform
            .executable(&launch_install(&self.browser_home))
    }
}

#[derive(Clone, PartialEq)]
pub struct Launch {
    pub arguments: Vec<OsString>,
    pub environment: BTreeMap<OsString, OsString>,
    pub prefs: Prefs,
    pub web_serial: bool,
    pub policies: Object,
}

impl fmt::Debug for Launch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Launch")
            .field("arguments", &self.arguments)
            .field("prefs", &self.prefs)
            .field("web_serial", &self.web_serial)
            .field("policies", &self.policies)
            .finish_non_exhaustive()
    }
}

pub fn browser_home_beside(profile_dir: &Path) -> Option<PathBuf> {
    let mut name = profile_dir.file_name()?.to_os_string();
    name.push(HOME_SUFFIX);
    Some(profile_dir.with_file_name(name))
}

pub fn launch_install(browser_home: &Path) -> PathBuf {
    browser_home.join(LAUNCH_INSTALL_DIRECTORY)
}

pub fn read_patch_manifest(app: &Path, platform: Platform) -> Option<Object> {
    loaded_object(std::fs::read(platform.patch_manifest(app))).ok()
}

pub fn serial_blocked(build: &PatchedBuild, patches: Option<&Object>) -> bool {
    build.gates.get(SERIAL_BLOCKED_GATE) == Some(GATE_ON)
        && carries_gate(patches, SERIAL_BLOCKED_GATE)
}

pub fn launch_prefs(config: &LaunchConfig, clock: &dyn Clock) -> Prefs {
    let mut prefs = driver_prefs();
    prefs.set(ACCEPTED_DATE_PREF, clock.unix_millis().to_string());
    prefs.extend(&config.extra_prefs);
    if let Some(identity) = config.build.identity() {
        prefs.extend(&firefox_presentation(identity, config.platform).prefs);
    }
    prefs
}

pub fn launch_environment(
    config: &LaunchConfig,
    channel: &Path,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
) -> BTreeMap<OsString, OsString> {
    let home = &config.browser_home;
    let mut environment: BTreeMap<OsString, OsString> = inherited
        .into_iter()
        .filter(|(name, _)| {
            let name = name.as_encoded_bytes();
            name != CHANNEL_ENV.as_bytes()
                && !STRIPPED_ENVIRONMENT_PREFIXES
                    .iter()
                    .any(|prefix| name.starts_with(prefix.as_bytes()))
        })
        .collect();
    let mut set = |name: &str, value: OsString| {
        environment.insert(name.into(), value);
    };
    set("HOME", home.clone().into());
    set("CFFIXED_USER_HOME", home.clone().into());
    set("TMPDIR", home.join(HOME_TEMPORARY_DIRECTORY).into());
    set("MOZ_CRASHREPORTER_DISABLE", GATE_ON.into());
    set("MOZ_DISABLE_SAFE_MODE_KEY", GATE_ON.into());
    set(CHANNEL_ENV, channel.into());
    if let Build::Patched(patched) = &config.build {
        for (name, value) in patched.gates.iter() {
            set(name, value.into());
        }
        if let Some(identity) = &patched.identity {
            let presentation = firefox_presentation(identity, config.platform);
            for (name, value) in presentation
                .patch_gates
                .into_iter()
                .chain(presentation.environment)
            {
                set(name, value.into());
            }
        }
    }
    if config.refuse_nonlocal_connections {
        set(NONLOCAL_CONNECTIONS_ENV, GATE_ON.into());
    }
    environment
}

pub fn plan_launch(
    config: &LaunchConfig,
    addons: Result<Addons, LaunchError>,
    channel: &Path,
    inherited: impl IntoIterator<Item = (OsString, OsString)>,
    clock: &dyn Clock,
) -> Result<Launch, LaunchError> {
    let web_serial = match &config.build {
        Build::Signed => false,
        Build::Patched(patched) => {
            let app = find_app(&config.browser_dir, config.platform)?;
            serial_blocked(patched, read_patch_manifest(&app, config.platform).as_ref())
        }
    };
    let addons = addons?;
    let mut policy_arguments = vec![
        PolicyArgument::new("DisableAppUpdate", "true"),
        PolicyArgument::new(
            format!("ExtensionSettings__{EXTENSION_ID}__updates_disabled"),
            "true",
        ),
    ];
    if web_serial {
        policy_arguments.push(PolicyArgument::new(
            "DefaultSerialGuardSetting",
            SERIAL_GUARD_ASK,
        ));
    }
    policy_arguments.extend(addon_policy_arguments(addons.ids()));
    policy_arguments.extend(ublock_policy_arguments(&addons)?);
    let mut arguments: Vec<OsString> = vec![
        config.executable().into(),
        "-headless".into(),
        "-no-remote".into(),
        "-profile".into(),
        config.profile_dir.clone().into(),
    ];
    if config.platform.user_defaults_in_arguments() {
        arguments.extend(["-ASWebAuthSessionBrokerRefreshed".into(), "true".into()]);
    }
    Ok(Launch {
        arguments,
        environment: launch_environment(config, channel, inherited),
        prefs: launch_prefs(config, clock),
        web_serial,
        policies: policies_document(&policy_arguments)
            .map_err(|error| LaunchError::failed(error.to_string()))?,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{Addons, Build, LaunchConfig, plan_launch};
    use crate::clock::Clock;
    use crate::launch::{Platform, Prefs};

    struct Epoch;

    impl Clock for Epoch {
        fn unix_millis(&self) -> u64 {
            0
        }
    }

    #[test]
    fn a_launch_shown_for_debugging_keeps_its_environment_out() {
        let config = LaunchConfig {
            platform: Platform::Linux,
            build: Build::Signed,
            browser_dir: PathBuf::from("/browser"),
            profile_dir: PathBuf::from("/profile"),
            browser_home: PathBuf::from("/profile-home"),
            extra_prefs: Prefs::new(),
            refuse_nonlocal_connections: false,
        };
        let inherited = [(
            OsString::from("GITHUB_TOKEN"),
            OsString::from("ghp_inherited_secret"),
        )];

        let launch = plan_launch(
            &config,
            Ok(Addons::default()),
            &PathBuf::from("/channel"),
            inherited,
            &Epoch,
        )
        .unwrap();

        let shown = format!("{launch:?}");
        assert!(
            launch
                .environment
                .contains_key(&OsString::from("GITHUB_TOKEN"))
        );
        assert!(!shown.contains("ghp_inherited_secret"), "{shown}");
        assert!(!shown.contains("GITHUB_TOKEN"), "{shown}");
        assert!(shown.contains("/profile"), "{shown}");
    }
}
