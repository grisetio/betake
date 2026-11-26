use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use betake_firefox::launch::{
    MachineIdentity as LaunchIdentity, PatchGates, PrefValue, Prefs, Release, ReleaseLine,
    browser_home_beside,
};
use betake_profile_guard::ShutdownPolicy;
use serde_json::Value;

use crate::machine::parse_launch_identity;

const CONFIG_OPTION: &str = "--config";
const SCRIPTED_BROWSER_OPTION: &str = "--scripted-browser";
const CHANNEL_OPTION: &str = "--channel";
const PLAN_COMMAND: &str = "plan";
const PROFILE_NAME: &str = "firefox-profile";
const PROFILE_AUTHORITY_NAME: &str = "firefox-profile-authority.json";
const PATCHED_ENGINE: &str = "firefox-patched";
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub browser_dir: PathBuf,
    pub addon_paths: Vec<PathBuf>,
    pub disable_addons: bool,
    pub phishing_list: Option<PathBuf>,
    pub engine: String,
    pub release_line: String,
    pub expected_release: Option<Release>,
    pub firefox_prefs: Prefs,
    pub refuse_nonlocal_connections: bool,
    pub machine_identity: Option<LaunchIdentity>,
    pub browser_output: Option<PathBuf>,
    pub firefox_app_copy_dir: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
    pub profile_authority_path: Option<PathBuf>,
    pub channel_parent: Option<PathBuf>,
    pub patch_gates: PatchGates,
    pub launch_timeout: Duration,
    pub handshake_timeout: Duration,
    pub shutdown_policy: ShutdownPolicy,
    pub scripted_browser: Option<PathBuf>,
}

impl Config {
    pub fn profile_dir(&self) -> PathBuf {
        self.profile_dir
            .clone()
            .unwrap_or_else(|| self.data_dir.join(PROFILE_NAME))
    }

    pub fn browser_home(&self) -> PathBuf {
        let profile = self.profile_dir();
        browser_home_beside(&profile).unwrap_or_else(|| self.data_dir.join("firefox-profile-home"))
    }

    pub fn profile_authority_path(&self) -> PathBuf {
        self.profile_authority_path
            .clone()
            .unwrap_or_else(|| self.runtime_dir.join(PROFILE_AUTHORITY_NAME))
    }

    pub fn is_patched(&self) -> bool {
        self.engine == PATCHED_ENGINE
    }

    pub fn parsed_release_line(&self) -> ReleaseLine {
        ReleaseLine::parse(&self.release_line).unwrap_or(ReleaseLine::Rapid)
    }

    pub fn measures_machine(&self) -> bool {
        self.scripted_browser.is_none() && self.is_patched() && self.machine_identity.is_none()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "usage: betake-firefox-adapter --config <file> [--scripted-browser <executable>], \
         or betake-firefox-adapter plan --config <file> --channel <path>"
    )]
    Usage,
    #[error("cannot read {path}: {source}")]
    Unreadable {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not a JSON object")]
    NotAnObject { path: PathBuf },
    #[error("{path}: {field} must be {expected}")]
    Field {
        path: PathBuf,
        field: &'static str,
        expected: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Serve(Config),
    Plan { config: Config, channel: PathBuf },
}

#[derive(Debug, Default)]
struct Arguments {
    config: Option<PathBuf>,
    scripted_browser: Option<PathBuf>,
    channel: Option<PathBuf>,
}

impl Arguments {
    fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self, ConfigError> {
        let mut parsed = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            let argument = argument.to_str().ok_or(ConfigError::Usage)?.to_owned();
            let (name, inline) = match argument.split_once('=') {
                Some((name, value)) => (name, Some(OsString::from(value))),
                None => (argument.as_str(), None),
            };
            let slot = match name {
                CONFIG_OPTION => &mut parsed.config,
                SCRIPTED_BROWSER_OPTION => &mut parsed.scripted_browser,
                CHANNEL_OPTION => &mut parsed.channel,
                _ => return Err(ConfigError::Usage),
            };
            let value = inline
                .or_else(|| arguments.next())
                .ok_or(ConfigError::Usage)?;
            *slot = Some(PathBuf::from(value));
        }
        Ok(parsed)
    }
}

struct Fields<'a> {
    path: &'a Path,
    fields: &'a serde_json::Map<String, Value>,
}

impl Fields<'_> {
    fn wrong(&self, field: &'static str, expected: &'static str) -> ConfigError {
        ConfigError::Field {
            path: self.path.to_owned(),
            field,
            expected,
        }
    }

    fn text(&self, field: &'static str) -> Result<&str, ConfigError> {
        self.fields
            .get(field)
            .and_then(Value::as_str)
            .ok_or_else(|| self.wrong(field, "a string"))
    }

    fn path(&self, field: &'static str) -> Result<PathBuf, ConfigError> {
        self.text(field).map(PathBuf::from)
    }

    fn optional_path(&self, field: &'static str) -> Result<Option<PathBuf>, ConfigError> {
        match self.fields.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(path)) => Ok(Some(PathBuf::from(path))),
            Some(_) => Err(self.wrong(field, "a string or null")),
        }
    }

    fn optional_bool(&self, field: &'static str, default: bool) -> Result<bool, ConfigError> {
        match self.fields.get(field) {
            None => Ok(default),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(self.wrong(field, "true or false")),
        }
    }

    fn optional_duration_ms(
        &self,
        field: &'static str,
        default: Duration,
    ) -> Result<Duration, ConfigError> {
        match self.fields.get(field) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value
                .as_u64()
                .map(Duration::from_millis)
                .ok_or_else(|| self.wrong(field, "a non-negative integer")),
        }
    }

    fn expected_release(&self) -> Result<Option<Release>, ConfigError> {
        match self.fields.get("expected_release") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Object(fields)) => {
                let version = fields
                    .get("version")
                    .and_then(Value::as_str)
                    .ok_or_else(|| self.wrong("expected_release", "a release object"))?;
                let build_id = fields
                    .get("build_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| self.wrong("expected_release", "a release object"))?;
                Ok(Some(Release {
                    version: version.to_owned(),
                    build_id: build_id.to_owned(),
                }))
            }
            Some(_) => Err(self.wrong("expected_release", "a release object or null")),
        }
    }

    fn firefox_prefs(&self) -> Result<Prefs, ConfigError> {
        let mut prefs = Prefs::new();
        match self.fields.get("firefox_prefs") {
            None | Some(Value::Null) => Ok(prefs),
            Some(Value::Object(entries)) => {
                for (name, value) in entries {
                    let parsed = match value {
                        Value::Bool(flag) => PrefValue::Bool(*flag),
                        Value::Number(number) => {
                            PrefValue::Integer(number.as_i64().ok_or_else(|| {
                                self.wrong("firefox_prefs", "boolean, integer or string prefs")
                            })?)
                        }
                        Value::String(text) => PrefValue::Text(text.clone()),
                        Value::Null | Value::Array(_) | Value::Object(_) => {
                            return Err(
                                self.wrong("firefox_prefs", "boolean, integer or string prefs")
                            );
                        }
                    };
                    prefs.set(name, parsed);
                }
                Ok(prefs)
            }
            Some(_) => Err(self.wrong("firefox_prefs", "a JSON object")),
        }
    }

    fn machine_identity(&self) -> Result<Option<LaunchIdentity>, ConfigError> {
        match self.fields.get("machine_identity") {
            None | Some(Value::Null) => Ok(None),
            Some(value) => parse_launch_identity(value)
                .map(Some)
                .ok_or_else(|| self.wrong("machine_identity", "a machine identity object")),
        }
    }

    fn patch_gates(&self) -> Result<PatchGates, ConfigError> {
        match self.fields.get("patch_gates") {
            None | Some(Value::Null) => Ok(PatchGates::default()),
            Some(Value::Object(entries)) => {
                let mut pairs = Vec::with_capacity(entries.len());
                for (name, value) in entries {
                    let text = value
                        .as_str()
                        .ok_or_else(|| self.wrong("patch_gates", "a map of string values"))?;
                    pairs.push((name.clone(), text.to_owned()));
                }
                PatchGates::new(pairs)
                    .map_err(|_| self.wrong("patch_gates", "MOZ_HEADLESS_* patch gates"))
            }
            Some(_) => Err(self.wrong("patch_gates", "a JSON object")),
        }
    }

    fn shutdown_policy(&self) -> Result<ShutdownPolicy, ConfigError> {
        match self.fields.get("shutdown_policy") {
            None | Some(Value::Null) => Ok(ShutdownPolicy::default()),
            Some(Value::Object(fields)) => {
                let ms = |name: &'static str| {
                    fields
                        .get(name)
                        .and_then(Value::as_u64)
                        .map(Duration::from_millis)
                        .ok_or_else(|| self.wrong("shutdown_policy", "timeout milliseconds"))
                };
                ShutdownPolicy::new(
                    ms("graceful_ms")?,
                    ms("terminate_ms")?,
                    ms("kill_ms")?,
                    ms("poll_ms")?,
                )
                .map_err(|_| self.wrong("shutdown_policy", "a positive poll_ms"))
            }
            Some(_) => Err(self.wrong("shutdown_policy", "a JSON object")),
        }
    }
}

impl Invocation {
    pub fn from_arguments(
        arguments: impl IntoIterator<Item = OsString>,
    ) -> Result<Self, ConfigError> {
        let mut arguments = arguments.into_iter().peekable();
        let planning = arguments.next_if(|first| first == PLAN_COMMAND).is_some();
        let arguments = Arguments::parse(arguments)?;
        if !planning {
            if arguments.channel.is_some() {
                return Err(ConfigError::Usage);
            }
            return Config::read(arguments).map(Self::Serve);
        }
        if arguments.scripted_browser.is_some() {
            return Err(ConfigError::Usage);
        }
        let channel = arguments.channel.clone().ok_or(ConfigError::Usage)?;
        Ok(Self::Plan {
            config: Config::read(arguments)?,
            channel,
        })
    }
}

impl Config {
    fn read(arguments: Arguments) -> Result<Self, ConfigError> {
        let path = arguments.config.ok_or(ConfigError::Usage)?;
        let text = std::fs::read(&path).map_err(|source| ConfigError::Unreadable {
            path: path.clone(),
            source,
        })?;
        let Ok(Value::Object(fields)) = serde_json::from_slice(&text) else {
            return Err(ConfigError::NotAnObject { path });
        };
        let fields = Fields {
            path: &path,
            fields: &fields,
        };
        Ok(Self {
            data_dir: fields.path("data_dir")?,
            runtime_dir: fields.path("runtime_dir")?,
            browser_dir: fields.path("browser_dir")?,
            addon_paths: fields
                .fields
                .get("addon_paths")
                .and_then(Value::as_array)
                .and_then(|paths| {
                    paths
                        .iter()
                        .map(|path| path.as_str().map(PathBuf::from))
                        .collect()
                })
                .ok_or_else(|| fields.wrong("addon_paths", "a list of strings"))?,
            disable_addons: fields
                .fields
                .get("disable_addons")
                .and_then(Value::as_bool)
                .ok_or_else(|| fields.wrong("disable_addons", "true or false"))?,
            phishing_list: match fields.fields.get("phishing_list") {
                Some(Value::Null) => None,
                Some(Value::String(path)) => Some(PathBuf::from(path)),
                Some(_) | None => return Err(fields.wrong("phishing_list", "a string or null")),
            },
            engine: fields.text("engine")?.to_owned(),
            release_line: fields.text("release_line")?.to_owned(),
            expected_release: fields.expected_release()?,
            firefox_prefs: fields.firefox_prefs()?,
            refuse_nonlocal_connections: fields
                .optional_bool("refuse_nonlocal_connections", false)?,
            machine_identity: fields.machine_identity()?,
            browser_output: fields.optional_path("browser_output")?,
            firefox_app_copy_dir: fields.optional_path("firefox_app_copy_dir")?,
            profile_dir: fields.optional_path("profile_dir")?,
            profile_authority_path: fields.optional_path("profile_authority_path")?,
            channel_parent: fields.optional_path("channel_parent")?,
            patch_gates: fields.patch_gates()?,
            launch_timeout: fields
                .optional_duration_ms("launch_timeout_ms", DEFAULT_LAUNCH_TIMEOUT)?,
            handshake_timeout: fields
                .optional_duration_ms("handshake_timeout_ms", DEFAULT_HANDSHAKE_TIMEOUT)?,
            shutdown_policy: fields.shutdown_policy()?,
            scripted_browser: arguments.scripted_browser,
        })
    }
}
