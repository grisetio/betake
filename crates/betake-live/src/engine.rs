use std::borrow::Cow;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::adapter::LiveAdapter;
use crate::outside_requests::outside_requests;
use crate::registry::{Engine, PrefValue};

pub type Environ = BTreeMap<String, String>;

pub const LIVE_SUITE_ENV: &str = "BETAKE_LIVE_SUITE";
pub const ENGINE_ENV: &str = "BETAKE_ENGINE";
pub const BROWSER_OUTPUT_ENV: &str = "BETAKE_TEST_BROWSER_OUTPUT_DIR";
pub const APP_COPY_HOME_ENV: &str = "BETAKE_TEST_APP_COPY_HOME";
pub const BROKER_BIN_ENV: &str = "BETAKE_BROKER_BIN";
pub const ADAPTER_COMMAND_ENV: &str = "BETAKE_ADAPTER_COMMAND";
pub const RELEASE_LINE_ENV: &str = "BETAKE_FIREFOX_RELEASE_LINE";
pub const DEFAULT_RELEASE_LINE: &str = "rapid";
pub const LAUNCH_INSTALL_DIRECTORY: &str = "install";
pub const ADAPTER_DATA_NAME: &str = "adapter-data";
pub const ADAPTER_RUNTIME_NAME: &str = "adapter-runtime";
pub const UNRESOLVABLE_DOMAIN: &str = ".invalid";
pub const PROXY_PORT_PREFS: [&str; 3] = [
    "network.proxy.http_port",
    "network.proxy.ssl_port",
    "network.proxy.socks_port",
];

pub fn process_environ() -> Environ {
    std::env::vars().collect()
}

pub fn executable_in_app() -> PathBuf {
    if cfg!(target_os = "macos") {
        Path::new("Contents").join("MacOS").join("firefox")
    } else {
        PathBuf::from("firefox")
    }
}

pub fn resources_in_app() -> PathBuf {
    if cfg!(target_os = "macos") {
        Path::new("Contents").join("Resources")
    } else {
        PathBuf::new()
    }
}

pub fn application_ini_in_app() -> PathBuf {
    resources_in_app().join("application.ini")
}

pub fn patch_manifest_in_app() -> PathBuf {
    resources_in_app().join("betake-patches.json")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub build_id: String,
}

fn ini_sections(text: &str) -> Option<BTreeMap<String, BTreeMap<String, String>>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') || stripped.starts_with(';') {
            continue;
        }
        if let Some(name) = stripped
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            if sections.insert(name.to_owned(), BTreeMap::new()).is_some() {
                return None;
            }
            current = Some(name.to_owned());
            continue;
        }
        let section = sections.get_mut(current.as_ref()?)?;
        let split = stripped.find(['=', ':'])?;
        let key = stripped.get(..split)?.trim().to_lowercase();
        let value = stripped.get(split + 1..)?.trim().to_owned();
        if section.insert(key, value).is_some() {
            return None;
        }
    }
    Some(sections)
}

pub fn read_release(app: &Path) -> Result<Release, EngineError> {
    let unreadable = || {
        EngineError::App(format!(
            "the Firefox release at {} cannot be read",
            app.display()
        ))
    };
    let text =
        std::fs::read_to_string(app.join(application_ini_in_app())).map_err(|_| unreadable())?;
    let sections = ini_sections(&text).ok_or_else(unreadable)?;
    let section = sections.get("App").ok_or_else(unreadable)?;
    match (section.get("version"), section.get("buildid")) {
        (Some(version), Some(build_id)) => Ok(Release {
            version: version.clone(),
            build_id: build_id.clone(),
        }),
        (None, _) | (_, None) => Err(unreadable()),
    }
}

pub const LOOPBACK_ONLY_PREFS: &[(&str, PrefValue)] = &[
    ("network.proxy.type", PrefValue::Int(1)),
    ("network.proxy.http", PrefValue::text("127.0.0.1")),
    ("network.proxy.http_port", PrefValue::Int(9)),
    ("network.proxy.ssl", PrefValue::text("127.0.0.1")),
    ("network.proxy.ssl_port", PrefValue::Int(9)),
    ("network.proxy.socks", PrefValue::text("127.0.0.1")),
    ("network.proxy.socks_port", PrefValue::Int(9)),
    ("network.proxy.no_proxies_on", PrefValue::text("")),
    (
        "network.proxy.allow_hijacking_localhost",
        PrefValue::Bool(false),
    ),
    ("network.proxy.failover_direct", PrefValue::Bool(false)),
    ("network.trr.mode", PrefValue::Int(5)),
    (
        "network.captive-portal-service.enabled",
        PrefValue::Bool(false),
    ),
    (
        "network.connectivity-service.enabled",
        PrefValue::Bool(false),
    ),
    ("network.dns.disablePrefetch", PrefValue::Bool(true)),
    ("network.prefetch-next", PrefValue::Bool(false)),
    (
        "browser.safebrowsing.malware.enabled",
        PrefValue::Bool(false),
    ),
    (
        "browser.safebrowsing.phishing.enabled",
        PrefValue::Bool(false),
    ),
    (
        "browser.safebrowsing.downloads.enabled",
        PrefValue::Bool(false),
    ),
    (
        "services.settings.server",
        PrefValue::text("http://127.0.0.1:9/"),
    ),
    ("extensions.update.enabled", PrefValue::Bool(false)),
    ("extensions.getAddons.cache.enabled", PrefValue::Bool(false)),
    ("app.update.disabledForTesting", PrefValue::Bool(true)),
    ("app.normandy.enabled", PrefValue::Bool(false)),
    (
        "datareporting.policy.dataSubmissionEnabled",
        PrefValue::Bool(false),
    ),
    (
        "datareporting.healthreport.uploadEnabled",
        PrefValue::Bool(false),
    ),
    ("datareporting.usage.uploadEnabled", PrefValue::Bool(false)),
    ("telemetry.fog.test.localhost_port", PrefValue::Int(-1)),
    ("toolkit.telemetry.enabled", PrefValue::Bool(false)),
    (
        "toolkit.telemetry.reportingpolicy.firstRun",
        PrefValue::Bool(false),
    ),
    ("dom.push.connection.enabled", PrefValue::Bool(false)),
    (
        "media.gmp-manager.url",
        PrefValue::text("http://127.0.0.1:9/"),
    ),
    ("media.gmp-manager.updateEnabled", PrefValue::Bool(false)),
    (
        "extensions.systemAddon.update.enabled",
        PrefValue::Bool(false),
    ),
    ("media.navigator.streams.fake", PrefValue::Bool(true)),
    ("geo.provider.network.url", PrefValue::text("")),
    ("browser.region.network.url", PrefValue::text("")),
];

const QUIET_SERVICE_EXTRA_PREFS: &[(&str, PrefValue)] = &[
    ("network.http.speculative-parallel-limit", PrefValue::Int(0)),
    (
        "browser.urlbar.speculativeConnect.enabled",
        PrefValue::Bool(false),
    ),
    (
        "browser.newtabpage.activity-stream.feeds.section.topstories",
        PrefValue::Bool(false),
    ),
    (
        "browser.newtabpage.activity-stream.feeds.topsites",
        PrefValue::Bool(false),
    ),
    (
        "browser.newtabpage.activity-stream.feeds.weatherfeed",
        PrefValue::Bool(false),
    ),
    (
        "browser.newtabpage.activity-stream.newtabWallpapers.enabled",
        PrefValue::Bool(false),
    ),
    (
        "browser.newtabpage.activity-stream.showSponsoredTopSites",
        PrefValue::Bool(false),
    ),
    ("browser.topsites.contile.enabled", PrefValue::Bool(false)),
    (
        "browser.safebrowsing.provider.mozilla.updateURL",
        PrefValue::text(""),
    ),
    (
        "browser.safebrowsing.provider.google4.updateURL",
        PrefValue::text(""),
    ),
    (
        "browser.safebrowsing.provider.google5.updateURL",
        PrefValue::text(""),
    ),
    ("browser.search.update", PrefValue::Bool(false)),
    ("security.OCSP.enabled", PrefValue::Int(0)),
    (
        "security.remote_settings.crlite_filters.enabled",
        PrefValue::Bool(false),
    ),
    (
        "security.remote_settings.intermediates.enabled",
        PrefValue::Bool(false),
    ),
    ("privacy.trackingprotection.enabled", PrefValue::Bool(false)),
];

pub const QUIET_STARTUP_PREFS: &[(&str, PrefValue)] = &[
    ("browser.shell.checkDefaultBrowser", PrefValue::Bool(false)),
    (
        "browser.startup.homepage_override.mstone",
        PrefValue::text("ignore"),
    ),
    ("startup.homepage_welcome_url", PrefValue::text("")),
    ("browser.aboutwelcome.enabled", PrefValue::Bool(false)),
    ("browser.startup.page", PrefValue::Int(0)),
    ("browser.newtabpage.enabled", PrefValue::Bool(false)),
    (
        "browser.sessionstore.resume_from_crash",
        PrefValue::Bool(false),
    ),
    ("browser.tabs.warnOnClose", PrefValue::Bool(false)),
    ("toolkit.startup.max_resumed_crashes", PrefValue::Int(-1)),
    ("termsofuse.acceptedVersion", PrefValue::Int(4)),
];

pub const PROBE_PREFS: &[(&str, PrefValue)] = &[
    ("xpinstall.signatures.required", PrefValue::Bool(false)),
    ("extensions.experiments.enabled", PrefValue::Bool(true)),
    ("extensions.autoDisableScopes", PrefValue::Int(0)),
    ("extensions.enabledScopes", PrefValue::Int(15)),
];

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Prefs(Vec<(Cow<'static, str>, PrefValue)>);

impl Prefs {
    pub fn of(prefs: &[(&'static str, PrefValue)]) -> Self {
        let mut built = Self::default();
        built.update(prefs);
        built
    }

    pub fn set(&mut self, name: impl Into<Cow<'static, str>>, value: impl Into<PrefValue>) {
        let name = name.into();
        let value = value.into();
        match self.0.iter_mut().find(|(known, _)| *known == name) {
            Some(slot) => slot.1 = value,
            None => self.0.push((name, value)),
        }
    }

    pub fn update(&mut self, prefs: &[(&'static str, PrefValue)]) {
        for (name, value) in prefs {
            self.set(*name, value.clone());
        }
    }

    pub fn merge(&mut self, prefs: &Self) {
        for (name, value) in &prefs.0 {
            self.set(name.clone(), value.clone());
        }
    }

    pub fn get(&self, name: &str) -> Option<&PrefValue> {
        self.0
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, value)| value)
    }

    pub fn entries(&self) -> &[(Cow<'static, str>, PrefValue)] {
        &self.0
    }

    pub fn to_json(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(name, value)| (name.clone().into_owned(), value.to_json()))
                .collect(),
        )
    }
}

impl Serialize for Prefs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name.as_ref(), &value.to_json())?;
        }
        map.end()
    }
}

pub fn quiet_service_prefs() -> Prefs {
    let mut prefs = Prefs::default();
    for (name, value) in LOOPBACK_ONLY_PREFS {
        if !name.starts_with("network.proxy.") {
            prefs.set(*name, value.clone());
        }
    }
    prefs.update(QUIET_SERVICE_EXTRA_PREFS);
    prefs
}

pub fn loopback_only_prefs_through(proxy_port: u16) -> Prefs {
    let mut prefs = Prefs::of(LOOPBACK_ONLY_PREFS);
    for name in PROXY_PORT_PREFS {
        prefs.set(name, proxy_port);
    }
    prefs.set("network.proxy.no_proxies_on", UNRESOLVABLE_DOMAIN);
    prefs
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    Setup(String),
    #[error("{0}")]
    App(String),
    #[error("{0}")]
    Recorder(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl EngineError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

pub fn loopback_only_prefs() -> Result<Prefs, EngineError> {
    let recorder = outside_requests().map_err(EngineError::Recorder)?;
    Ok(loopback_only_prefs_through(recorder.port()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowsingSettings {
    pub profile_dir: PathBuf,
    pub profile_authority_path: PathBuf,
    pub ignore_https_errors: bool,
    pub disable_addons: bool,
    pub idle_stop_seconds: f64,
    pub firefox_prefs: Prefs,
    pub outside_network: bool,
    pub browser_output: Option<PathBuf>,
    pub addon_paths: Vec<PathBuf>,
    pub phishing_list: Option<PathBuf>,
}

impl BrowsingSettings {
    pub fn new(profile_dir: PathBuf, profile_authority_path: PathBuf) -> Self {
        Self {
            profile_dir,
            profile_authority_path,
            ignore_https_errors: false,
            disable_addons: false,
            idle_stop_seconds: crate::registry::PRIVATE_BROWSER_IDLE_STOP_SECONDS,
            firefox_prefs: Prefs::default(),
            outside_network: false,
            browser_output: None,
            addon_paths: Vec::new(),
            phishing_list: None,
        }
    }
}

pub fn launch_prefs(settings: &BrowsingSettings) -> Result<Prefs, EngineError> {
    let mut prefs = quiet_service_prefs();
    if !settings.outside_network {
        prefs.merge(&loopback_only_prefs()?);
    }
    prefs.merge(&settings.firefox_prefs);
    Ok(prefs)
}

pub fn release_line(environ: &Environ) -> String {
    environ
        .get(RELEASE_LINE_ENV)
        .filter(|line| !line.is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_RELEASE_LINE.into())
}

pub fn synthetic_identity() -> Value {
    json!({
        "version": 4,
        "screen": {"width": 1440, "height": 900},
        "available": {"left": 0, "top": 25, "width": 1440, "height": 824},
        "pixel_ratio": 2,
        "colour_depth": 30,
        "hdr": true,
        "refresh_rate": 100,
        "graphics": {
            "vendor": "Synthetic Graphics Vendor",
            "renderer": "Synthetic Renderer 0",
        },
        "fonts": ["Synthetic Mono", "Synthetic Sans"],
        "logical_cores": 10,
        "time_zone": "Pacific/Chatham",
        "languages": ["en-NZ", "mi"],
    })
}

fn path_text(path: Option<&Path>) -> Value {
    path.map_or(Value::Null, |path| Value::from(path.display().to_string()))
}

pub fn adapter_config(
    engine: Engine,
    browser_dir: &Path,
    settings: &BrowsingSettings,
    environ: &Environ,
) -> Result<Value, EngineError> {
    let scratch = settings
        .profile_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let app_copy = app_copy_home_for(&find_app(browser_dir)?, None, environ)?;
    Ok(json!({
        "data_dir": scratch.join(ADAPTER_DATA_NAME).display().to_string(),
        "runtime_dir": scratch.join(ADAPTER_RUNTIME_NAME).display().to_string(),
        "isolated_test_root": scratch.display().to_string(),
        "browser_dir": browser_dir.display().to_string(),
        "addon_paths": settings.addon_paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "disable_addons": settings.disable_addons,
        "phishing_list": path_text(settings.phishing_list.as_deref()),
        "engine": engine.as_str(),
        "release_line": release_line(environ),
        "expected_release": Value::Null,
        "firefox_prefs": launch_prefs(settings)?.to_json(),
        "refuse_nonlocal_connections": !settings.outside_network,
        "machine_identity": match engine {
            Engine::FirefoxPatched => synthetic_identity(),
            Engine::FirefoxSigned => Value::Null,
        },
        "browser_output": path_text(settings.browser_output.as_deref()),
        "private_idle_stop_seconds": settings.idle_stop_seconds,
        "firefox_app_copy_dir": path_text(app_copy.as_deref()),
        "profile_dir": settings.profile_dir.display().to_string(),
        "profile_authority_path": settings.profile_authority_path.display().to_string(),
    }))
}

pub fn adapter_config_path(settings: &BrowsingSettings) -> PathBuf {
    let name = settings
        .profile_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    settings
        .profile_dir
        .with_file_name(format!("{name}-adapter.json"))
}

pub fn find_app(browser_dir: &Path) -> Result<PathBuf, EngineError> {
    let executable = executable_in_app();
    if browser_dir.join(&executable).is_file() {
        return Ok(browser_dir.to_path_buf());
    }
    let entries =
        std::fs::read_dir(browser_dir).map_err(|error| EngineError::io(browser_dir, error))?;
    let mut apps: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|candidate| {
            let named = !cfg!(target_os = "macos")
                || candidate
                    .extension()
                    .is_some_and(|extension| extension == "app");
            named && candidate.join(&executable).is_file()
        })
        .collect();
    apps.sort();
    match apps.as_slice() {
        [app] => Ok(app.clone()),
        [] | [_, _, ..] => Err(EngineError::App(format!(
            "expected one Firefox app in {}",
            browser_dir.display()
        ))),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveEngine {
    pub name: Engine,
    pub browser_dir: PathBuf,
}

fn normal_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            Component::RootDir
            | Component::CurDir
            | Component::ParentDir
            | Component::Prefix(_) => None,
        })
        .collect()
}

impl LiveEngine {
    pub fn launched(&self, command: &str) -> bool {
        let program = command.split_whitespace().next().unwrap_or_default();
        let program = normal_parts(Path::new(program));
        let mut installed = vec![LAUNCH_INSTALL_DIRECTORY.to_owned()];
        installed.extend(normal_parts(&executable_in_app()));
        program.ends_with(&installed)
    }

    pub fn adapter_config(&self, settings: &BrowsingSettings) -> Result<Value, EngineError> {
        adapter_config(self.name, &self.browser_dir, settings, &process_environ())
    }

    pub fn browsing(&self, settings: &BrowsingSettings) -> Result<LiveAdapter, EngineError> {
        let config = self.adapter_config(settings)?;
        LiveAdapter::new(config, adapter_config_path(settings), None, None)
            .map_err(|error| EngineError::Setup(error.to_string()))
    }
}

pub fn live_suite_enabled(environ: &Environ) -> bool {
    environ
        .get(LIVE_SUITE_ENV)
        .is_some_and(|value| value == "1")
        || environ.contains_key(ENGINE_ENV)
}

pub fn selected_engine_name(environ: &Environ) -> String {
    environ
        .get(ENGINE_ENV)
        .cloned()
        .unwrap_or_else(|| Engine::DEFAULT.as_str().into())
}

fn named_directory(environ: &Environ, variable: &str) -> Result<Option<PathBuf>, EngineError> {
    let Some(value) = environ.get(variable).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let directory = PathBuf::from(value);
    if !directory.is_dir() {
        return Err(EngineError::Setup(format!(
            "{variable}={value} is not a directory"
        )));
    }
    Ok(Some(directory))
}

pub fn browser_output_dir(environ: &Environ) -> Result<Option<PathBuf>, EngineError> {
    named_directory(environ, BROWSER_OUTPUT_ENV)
}

pub fn app_copy_home_dir(environ: &Environ) -> Result<Option<PathBuf>, EngineError> {
    named_directory(environ, APP_COPY_HOME_ENV)
}

pub fn app_copy_home_for(
    app: &Path,
    base: Option<&Path>,
    environ: &Environ,
) -> Result<Option<PathBuf>, EngineError> {
    let root = match base {
        Some(base) => base.to_path_buf(),
        None => match app_copy_home_dir(environ)? {
            Some(root) => root,
            None => return Ok(None),
        },
    };
    let resolved = std::fs::canonicalize(app).unwrap_or_else(|_| app.to_path_buf());
    let digest = Sha256::digest(resolved.display().to_string().as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let directory = root.join(hex.chars().take(12).collect::<String>());
    std::fs::create_dir_all(&directory).map_err(|error| EngineError::io(&directory, error))?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
        .map_err(|error| EngineError::io(&directory, error))?;
    Ok(Some(directory))
}

pub fn shared_app_copy_for(
    browser_dir: &Path,
    environ: &Environ,
) -> Result<Option<PathBuf>, EngineError> {
    if app_copy_home_dir(environ)?.is_none() {
        return Ok(None);
    }
    app_copy_home_for(&find_app(browser_dir)?, None, environ)
}

pub fn live_engine(environ: &Environ) -> Result<LiveEngine, EngineError> {
    let name = selected_engine_name(environ);
    let Some(engine) = Engine::from_name(&name) else {
        let choices: Vec<&str> = Engine::ALL.iter().map(|engine| engine.as_str()).collect();
        return Err(EngineError::Setup(format!(
            "{ENGINE_ENV}={name:?} names no engine; choose one of {}",
            choices.join(", ")
        )));
    };
    let variable = engine.browser_dir_env();
    let Some(value) = environ.get(variable).filter(|value| !value.is_empty()) else {
        return Err(EngineError::Setup(format!(
            "set {variable} to the {} browser directory",
            engine.as_str()
        )));
    };
    let browser_dir = PathBuf::from(value);
    if !browser_dir.is_dir() {
        return Err(EngineError::Setup(format!(
            "{variable}={value} is not a directory"
        )));
    }
    Ok(LiveEngine {
        name: engine,
        browser_dir,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        BrowsingSettings, Environ, LOOPBACK_ONLY_PREFS, LiveEngine, Prefs, Release,
        adapter_config_path, application_ini_in_app, launch_prefs, live_engine, live_suite_enabled,
        loopback_only_prefs_through, patch_manifest_in_app, quiet_service_prefs, read_release,
        resources_in_app,
    };
    use crate::outside_requests::outside_requests;
    use crate::registry::{Engine, PrefValue};

    fn environ(pairs: &[(&str, &str)]) -> Environ {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_live_profile_proxies_everything_off_loopback_to_the_recorder() {
        let settings =
            BrowsingSettings::new(PathBuf::from("/r/profile"), PathBuf::from("/r/a.json"));
        let prefs = launch_prefs(&settings).unwrap();
        let port = i64::from(outside_requests().unwrap().port());
        assert_eq!(Some(&PrefValue::Int(1)), prefs.get("network.proxy.type"));
        for name in ["http", "ssl", "socks"] {
            let host = format!("network.proxy.{name}");
            let port_name = format!("network.proxy.{name}_port");
            assert_eq!(Some(&PrefValue::text("127.0.0.1")), prefs.get(&host));
            assert_eq!(Some(&PrefValue::Int(port)), prefs.get(&port_name));
        }
        assert_eq!(
            Some(&PrefValue::text(".invalid")),
            prefs.get("network.proxy.no_proxies_on")
        );
        assert_eq!(
            Some(&PrefValue::Bool(false)),
            prefs.get("network.proxy.allow_hijacking_localhost")
        );
        for (name, value) in quiet_service_prefs().entries() {
            assert_eq!(Some(value), prefs.get(name), "{name}");
        }
    }

    #[test]
    fn the_release_comes_from_the_app_section_of_application_ini() {
        let app = crate::tempdir::TempDir::new("betake-live-test-", None).unwrap();
        let ini = app.path().join(application_ini_in_app());
        std::fs::create_dir_all(ini.parent().unwrap()).unwrap();
        std::fs::write(
            &ini,
            "; generated\n[App]\nVendor=Mozilla\nVersion = 160.0\nBuildID=20261101000000\n\n[Gecko]\nMinVersion=160.0\n",
        )
        .unwrap();
        assert_eq!(
            Release {
                version: "160.0".into(),
                build_id: "20261101000000".into(),
            },
            read_release(app.path()).unwrap()
        );
        assert_eq!(
            app.path()
                .join(resources_in_app())
                .join("betake-patches.json"),
            app.path().join(patch_manifest_in_app())
        );
        std::fs::write(&ini, "[App]\nVersion=160.0\n").unwrap();
        assert_eq!(
            format!(
                "the Firefox release at {} cannot be read",
                app.path().display()
            ),
            read_release(app.path()).unwrap_err().to_string()
        );
        std::fs::write(&ini, "Version=160.0\n[App]\nBuildID=1\n").unwrap();
        assert!(read_release(app.path()).is_err());
    }

    #[test]
    fn a_runtime_pref_override_replaces_the_launch_value_and_keeps_its_order() {
        let port: u16 = 41234;
        let mut overrides = Prefs::default();
        overrides.set(
            "media.gmp-manager.url",
            format!("http://127.0.0.1:{port}/update"),
        );
        overrides.set(format!("test.port.{port}"), port);
        let settings = BrowsingSettings {
            firefox_prefs: overrides,
            ..BrowsingSettings::new(PathBuf::from("/r/profile"), PathBuf::from("/r/a.json"))
        };
        let prefs = launch_prefs(&settings).unwrap();
        assert_eq!(
            Some(&PrefValue::from("http://127.0.0.1:41234/update".to_owned())),
            prefs.get("media.gmp-manager.url")
        );
        assert_eq!(Some(&PrefValue::Int(41234)), prefs.get("test.port.41234"));
        let last = prefs.entries().last().map(|(name, _)| name.as_ref());
        assert_eq!(Some("test.port.41234"), last);
    }

    #[test]
    fn a_public_target_keeps_the_network_but_not_the_services() {
        let settings = BrowsingSettings {
            outside_network: true,
            ..BrowsingSettings::new(PathBuf::from("/r/profile"), PathBuf::from("/r/a.json"))
        };
        let prefs = launch_prefs(&settings).unwrap();
        assert_eq!(None, prefs.get("network.proxy.type"));
        assert_eq!(quiet_service_prefs(), prefs);
    }

    #[test]
    fn the_patched_build_probes_keep_the_same_services_off() {
        let loopback = loopback_only_prefs_through(9);
        for (name, value) in LOOPBACK_ONLY_PREFS {
            if !name.starts_with("network.proxy.") {
                assert_eq!(Some(value), loopback.get(name), "{name}");
            }
        }
        assert_eq!(
            Some(&PrefValue::Int(0)),
            quiet_service_prefs().get("security.OCSP.enabled")
        );
    }

    #[test]
    fn the_engine_comes_from_its_variable_and_needs_its_browser() {
        let error = live_engine(&environ(&[("BETAKE_ENGINE", "chrome")])).unwrap_err();
        assert_eq!(
            "BETAKE_ENGINE=\"chrome\" names no engine; choose one of firefox-patched, firefox-signed",
            error.to_string()
        );
        let error = live_engine(&environ(&[])).unwrap_err();
        assert_eq!(
            "set BETAKE_FIREFOX_PATCHED_BROWSER_DIR to the firefox-patched browser directory",
            error.to_string()
        );
        let engine = live_engine(&environ(&[
            ("BETAKE_ENGINE", "firefox-signed"),
            ("BETAKE_FIREFOX_SIGNED_BROWSER_DIR", "/"),
        ]))
        .unwrap();
        assert_eq!(Engine::FirefoxSigned, engine.name);
        assert!(live_suite_enabled(&environ(&[("BETAKE_ENGINE", "x")])));
        assert!(live_suite_enabled(&environ(&[("BETAKE_LIVE_SUITE", "1")])));
        assert!(!live_suite_enabled(&environ(&[("BETAKE_LIVE_SUITE", "0")])));
    }

    #[test]
    fn a_launched_browser_runs_from_the_install_copy() {
        let engine = LiveEngine {
            name: Engine::FirefoxPatched,
            browser_dir: PathBuf::from("/b"),
        };
        let installed = Path::new("/tmp/root/install").join(super::executable_in_app());
        assert!(engine.launched(&format!("{} -profile /p", installed.display())));
        assert!(!engine.launched("/Applications/Firefox.app/Contents/MacOS/firefox -profile /p"));
    }

    #[test]
    fn the_adapter_config_sits_beside_the_profile() {
        let settings =
            BrowsingSettings::new(PathBuf::from("/r/profile"), PathBuf::from("/r/a.json"));
        assert_eq!(
            PathBuf::from("/r/profile-adapter.json"),
            adapter_config_path(&settings)
        );
    }
}
