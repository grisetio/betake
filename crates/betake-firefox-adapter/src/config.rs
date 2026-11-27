use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use betake_firefox::launch::{
    MachineIdentity as LaunchIdentity, PatchGates, PrefValue, Prefs, Release, ReleaseLine,
    browser_home_beside,
};
use betake_private_fs::PrivateDir;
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
const SIGNED_ENGINE: &str = "firefox-signed";
const SYSTEM_TEMPORARY_DIR: &str = "/tmp";
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(90);
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_PRIVATE_IDLE_STOP: Duration = Duration::from_secs(60);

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
    pub private_idle_stop: Duration,
    pub firefox_app_copy_dir: Option<PathBuf>,
    pub isolated_test_root: Option<PathBuf>,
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

    fn nonempty_path(&self, field: &'static str) -> Result<PathBuf, ConfigError> {
        let text = self.text(field)?;
        if text.is_empty() {
            return Err(self.wrong(field, "a non-empty path"));
        }
        Ok(PathBuf::from(text))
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

    fn optional_nonempty_path(&self, field: &'static str) -> Result<Option<PathBuf>, ConfigError> {
        match self.fields.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(path)) if !path.is_empty() => Ok(Some(PathBuf::from(path))),
            Some(_) => Err(self.wrong(field, "a non-empty path or null")),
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

    fn optional_seconds(
        &self,
        field: &'static str,
        default: Duration,
    ) -> Result<Duration, ConfigError> {
        match self.fields.get(field) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value
                .as_f64()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
                .ok_or_else(|| self.wrong(field, "a non-negative finite number")),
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

fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| component == Component::ParentDir)
}

fn held_inside(root: &Path, resolved_root: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || has_parent_dir(path) || path == root {
        return None;
    }
    let below = path.strip_prefix(root).ok()?;
    let mut current = root.to_path_buf();
    for component in below.components() {
        current.push(component);
        if let Ok(metadata) = std::fs::symlink_metadata(&current)
            && metadata.file_type().is_symlink()
        {
            return None;
        }
    }
    Some(resolved_root.join(below))
}

fn account_homes() -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        let path = PathBuf::from(home);
        if let Ok(resolved) = std::fs::canonicalize(&path) {
            homes.push(resolved);
        }
        homes.push(path);
    }
    homes
}

fn temporary_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(tmpdir) = std::env::var_os("TMPDIR").filter(|dir| !dir.is_empty())
        && let Ok(resolved) = std::fs::canonicalize(PathBuf::from(tmpdir))
    {
        roots.push(resolved);
    }
    if let Ok(resolved) = std::fs::canonicalize(SYSTEM_TEMPORARY_DIR)
        && !roots.contains(&resolved)
    {
        roots.push(resolved);
    }
    roots
}

fn validate_isolated_test_root(
    root: &Path,
    data_dir: &Path,
    runtime_dir: &Path,
) -> Option<(PathBuf, PathBuf, PathBuf)> {
    if !root.is_absolute() || has_parent_dir(root) || PrivateDir::verify(root).is_err() {
        return None;
    }
    let resolved_root = std::fs::canonicalize(root).ok()?;
    let inside_temporary = temporary_roots()
        .iter()
        .any(|temp| resolved_root != *temp && resolved_root.starts_with(temp));
    if !inside_temporary {
        return None;
    }
    let touches_home = account_homes().iter().any(|home| {
        [root, resolved_root.as_path()]
            .iter()
            .any(|form| form.starts_with(home) || home.starts_with(form))
    });
    if touches_home {
        return None;
    }
    let resolved_data = held_inside(root, &resolved_root, data_dir)?;
    let resolved_runtime = held_inside(root, &resolved_root, runtime_dir)?;
    Some((resolved_root, resolved_data, resolved_runtime))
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
        let raw_data_dir = fields.nonempty_path("data_dir")?;
        let raw_runtime_dir = fields.nonempty_path("runtime_dir")?;
        let raw_isolated_root = fields.optional_nonempty_path("isolated_test_root")?;
        let (isolated_test_root, data_dir, runtime_dir) = match raw_isolated_root {
            None => (None, raw_data_dir, raw_runtime_dir),
            Some(root) => {
                let (resolved_root, resolved_data, resolved_runtime) =
                    validate_isolated_test_root(&root, &raw_data_dir, &raw_runtime_dir)
                        .ok_or_else(|| {
                            fields.wrong(
                                "isolated_test_root",
                                "an owner-only temporary directory holding data_dir and runtime_dir without links or ..",
                            )
                        })?;
                (Some(resolved_root), resolved_data, resolved_runtime)
            }
        };
        let engine = fields.text("engine")?.to_owned();
        let allowed_engine =
            engine == PATCHED_ENGINE || (isolated_test_root.is_some() && engine == SIGNED_ENGINE);
        if !allowed_engine {
            return Err(fields.wrong(
                "engine",
                if isolated_test_root.is_some() {
                    "'firefox-patched' or 'firefox-signed'"
                } else {
                    "'firefox-patched'"
                },
            ));
        }
        Ok(Self {
            data_dir,
            runtime_dir,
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
            engine,
            release_line: fields.text("release_line")?.to_owned(),
            expected_release: fields.expected_release()?,
            firefox_prefs: fields.firefox_prefs()?,
            refuse_nonlocal_connections: fields
                .optional_bool("refuse_nonlocal_connections", false)?,
            machine_identity: fields.machine_identity()?,
            browser_output: fields.optional_path("browser_output")?,
            private_idle_stop: fields
                .optional_seconds("private_idle_stop_seconds", DEFAULT_PRIVATE_IDLE_STOP)?,
            firefox_app_copy_dir: fields.optional_path("firefox_app_copy_dir")?,
            isolated_test_root,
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

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;

    fn unique_tmp(name: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = PathBuf::from(SYSTEM_TEMPORARY_DIR)
            .join(format!("betake-cfg-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        root
    }

    fn read_json(root: &Path, body: Value) -> Result<Config, ConfigError> {
        let path = root.join("adapter-firefox.json");
        std::fs::write(&path, body.to_string()).unwrap();
        match Invocation::from_arguments([OsString::from("--config"), path.into_os_string()])? {
            Invocation::Serve(config) => Ok(config),
            Invocation::Plan { config, .. } => Ok(config),
        }
    }

    #[test]
    fn isolated_test_root_contains_data_and_runtime_and_unlocks_signed_engine() {
        let root = unique_tmp("iso");
        let base = json!({
            "data_dir": root.join("data"),
            "runtime_dir": root.join("runtime"),
            "browser_dir": root.join("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-signed",
            "release_line": "rapid",
            "isolated_test_root": root,
        });
        let config = read_json(&root, base).unwrap();
        assert_eq!(config.engine, "firefox-signed");
        assert!(config.isolated_test_root.is_some());

        let unisolated_signed = json!({
            "data_dir": root.join("data"),
            "runtime_dir": root.join("runtime"),
            "browser_dir": root.join("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-signed",
            "release_line": "rapid",
        });
        assert!(read_json(&root, unisolated_signed).is_err());

        let escaped = json!({
            "data_dir": PathBuf::from(SYSTEM_TEMPORARY_DIR).join("outside-data"),
            "runtime_dir": root.join("runtime"),
            "browser_dir": root.join("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "rapid",
            "isolated_test_root": root,
        });
        assert!(read_json(&root, escaped).is_err());

        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let non_private = json!({
            "data_dir": root.join("data"),
            "runtime_dir": root.join("runtime"),
            "browser_dir": root.join("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "rapid",
            "isolated_test_root": root,
        });
        assert!(read_json(&root, non_private).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn private_idle_stop_seconds_defaults_and_validates() {
        let root = unique_tmp("idle");
        let base = json!({
            "data_dir": root.join("data"),
            "runtime_dir": root.join("runtime"),
            "browser_dir": root.join("browser"),
            "addon_paths": [],
            "disable_addons": true,
            "phishing_list": null,
            "engine": "firefox-patched",
            "release_line": "rapid",
        });
        assert_eq!(
            read_json(&root, base.clone()).unwrap().private_idle_stop,
            DEFAULT_PRIVATE_IDLE_STOP
        );

        let mut custom = base.clone();
        custom["private_idle_stop_seconds"] = json!(1.5);
        assert_eq!(
            read_json(&root, custom).unwrap().private_idle_stop,
            Duration::from_millis(1500)
        );

        let mut negative = base.clone();
        negative["private_idle_stop_seconds"] = json!(-1.0);
        assert!(read_json(&root, negative).is_err());

        let mut invalid = base;
        invalid["private_idle_stop_seconds"] = json!("60");
        assert!(read_json(&root, invalid).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
