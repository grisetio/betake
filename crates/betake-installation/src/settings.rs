use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use betake_protocol::JsonString;

use crate::environment::{Environment, Variable};
use crate::python;
use betake_firefox::python_json::{self as json, Json};

const ADDON_SEPARATOR: u8 = b':';
const QUERY_PLACE: &str = "{query}";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Engine {
    #[default]
    FirefoxPatched,
}

impl Engine {
    pub const ALL: [Self; 1] = [Self::FirefoxPatched];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirefoxPatched => "firefox-patched",
        }
    }

    pub const fn browser_dir_variable(self) -> Variable {
        match self {
            Self::FirefoxPatched => Variable::FirefoxPatchedBrowserDir,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReleaseLine {
    #[default]
    Rapid,
    Esr,
}

impl ReleaseLine {
    pub const ALL: [Self; 2] = [Self::Rapid, Self::Esr];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rapid => "rapid",
            Self::Esr => "esr",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("{} is not configured", Variable::SocketPath)]
    SocketNotConfigured,
    #[error(
        "{} must be unset or one of {}",
        Variable::BrokerEngine,
        Engine::ALL.map(|engine| format!("'{}'", engine.as_str())).join(", ")
    )]
    UnknownEngine,
    #[error(
        "installation paths are not configured: {}",
        .missing.iter().map(|variable| variable.name()).collect::<Vec<_>>().join(", ")
    )]
    PathsNotConfigured { missing: Vec<Variable> },
    #[error(
        "{} must be one of {}",
        Variable::FirefoxReleaseLine,
        ReleaseLine::ALL.map(ReleaseLine::as_str).join(", ")
    )]
    UnknownReleaseLine,
    #[error("{} must not contain empty entries", Variable::AddonPaths)]
    EmptyAddonEntry,
    #[error("{} must not repeat an add-on", Variable::AddonPaths)]
    RepeatedAddon,
    #[error("{variable} must be unset, '0', or '1'")]
    NotAFlag { variable: Variable },
    #[error(
        "{} must list registrable domains separated by commas",
        Variable::AccountTierSites
    )]
    NotRegistrableDomains,
    #[error("{variable} must name a readable JSON file")]
    UnreadableJsonFile { variable: Variable },
    #[error(
        "{} must hold a JSON object of boolean, integer or string prefs",
        Variable::FirefoxPrefs
    )]
    NotPrefs,
    #[error(
        "{} must hold a JSON object of search engines",
        Variable::SearchEngines
    )]
    NotSearchEngines,
    #[error(
        "{} names {}; known engines are {}",
        Variable::SearchEngines,
        python::repr(.name),
        .known.join(", ")
    )]
    UnknownSearchEngine {
        name: JsonString,
        known: Vec<String>,
    },
    #[error(
        "{} must give {} a host and a url_template holding {QUERY_PLACE}",
        Variable::SearchEngines,
        python::repr(&JsonString::from(.name.as_str()))
    )]
    MisplacedSearchEngine { name: String },
    #[error("{} names no usable identity: {reason}", Variable::MachineIdentity)]
    UnusableIdentity { reason: String },
    #[error(
        "{} must be a positive number of seconds",
        Variable::PrivateIdleStopSeconds
    )]
    NotPositiveSeconds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(PathBuf);

impl DataDir {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn journal_dir(&self) -> PathBuf {
        python::joined(&self.0, &["journal"])
    }

    pub fn capture_dir(&self) -> PathBuf {
        python::joined(&self.0, &["capture"])
    }

    pub fn look_dir(&self) -> PathBuf {
        python::joined(&self.0, &["looks"])
    }

    pub fn download_dir(&self) -> PathBuf {
        python::joined(&self.0, &["downloads"])
    }

    pub fn firefox_profile_dir(&self) -> PathBuf {
        python::joined(&self.0, &["firefox-profile"])
    }

    pub fn machine_identity_path(&self) -> PathBuf {
        python::joined(&self.0, &["profile", "machine-identity.json"])
    }

    pub fn tailnet_state_dir(&self) -> PathBuf {
        python::joined(&self.0, &["tailnet"])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDir(PathBuf);

impl RuntimeDir {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn firefox_profile_authority_path(&self) -> PathBuf {
        python::joined(&self.0, &["firefox-profile-authority.json"])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonDir(PathBuf);

impl AddonDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrableDomain(String);

impl RegistrableDomain {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailnetSettings {
    pub helper: PathBuf,
    pub state_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrefInteger(String);

impl PrefInteger {
    pub fn digits(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pref {
    Bool(bool),
    Integer(PrefInteger),
    Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prefs(Vec<(String, Pref)>);

impl Prefs {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Pref)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositiveSeconds(f64);

impl PositiveSeconds {
    pub const PRIVATE_IDLE_STOP: Self = Self(60.0);

    pub fn get(self) -> f64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEnginePlace {
    name: String,
    host: String,
    url_template: String,
}

impl SearchEnginePlace {
    pub fn new(name: &str, host: &str, url_template: &str) -> Option<Self> {
        (!host.is_empty() && url_template.contains(QUERY_PLACE)).then(|| Self {
            name: name.to_owned(),
            host: host.to_owned(),
            url_template: url_template.to_owned(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn url_template(&self) -> &str {
        &self.url_template
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentitySource {
    Measured,
    Pinned,
}

pub struct Sources<'a, Identity> {
    pub registrable_site: &'a dyn Fn(&str) -> Option<String>,
    pub read_file: &'a dyn Fn(&Path) -> io::Result<Vec<u8>>,
    pub load_identity: &'a dyn Fn(&Path) -> Result<Identity, String>,
    pub search_engines: &'a [SearchEnginePlace],
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AdapterCommand {
    #[default]
    Default,
    Override,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings<Identity> {
    pub socket_path: Option<PathBuf>,
    pub data_dir: DataDir,
    pub runtime_dir: RuntimeDir,
    pub browser_dir: Option<PathBuf>,
    pub engine: Engine,
    pub release_line: ReleaseLine,
    pub addons: Vec<AddonDir>,
    pub disable_addons: bool,
    pub phishing_list: Option<PathBuf>,
    pub account_sites: Vec<RegistrableDomain>,
    pub tailnet_helper: Option<PathBuf>,
    pub serve_view_on_loopback: bool,
    pub firefox_prefs: Prefs,
    pub refuse_nonlocal_connections: bool,
    pub machine_identity: Option<Identity>,
    pub browser_output: Option<PathBuf>,
    pub private_idle_stop: PositiveSeconds,
    pub start_browser: bool,
    pub search_engines: Vec<SearchEnginePlace>,
}

impl<Identity> Settings<Identity> {
    pub fn from_env(
        environment: &Environment,
        sources: &Sources<'_, Identity>,
    ) -> Result<Self, SettingsError> {
        Self::from_env_with(environment, sources, AdapterCommand::Default)
    }

    pub fn from_env_with(
        environment: &Environment,
        sources: &Sources<'_, Identity>,
        adapter: AdapterCommand,
    ) -> Result<Self, SettingsError> {
        let engine = engine(environment)?;
        let browser = engine.browser_dir_variable();
        let required = match adapter {
            AdapterCommand::Default => &[Variable::DataDir, Variable::RuntimeDir, browser][..],
            AdapterCommand::Override => &[Variable::DataDir, Variable::RuntimeDir][..],
        };
        let missing: Vec<Variable> = required
            .iter()
            .copied()
            .filter(|variable| environment.filled(*variable).is_none())
            .collect();
        let (true, Some(data_dir), Some(runtime_dir)) = (
            missing.is_empty(),
            environment.filled(Variable::DataDir),
            environment.filled(Variable::RuntimeDir),
        ) else {
            return Err(SettingsError::PathsNotConfigured { missing });
        };
        Ok(Self {
            socket_path: path(environment, Variable::SocketPath),
            data_dir: DataDir(python::pure_path(data_dir)),
            runtime_dir: RuntimeDir(python::pure_path(runtime_dir)),
            browser_dir: path(environment, browser),
            engine,
            release_line: release_line(environment)?,
            addons: addons(environment)?,
            disable_addons: flag(environment, Variable::DisableAddons)?,
            phishing_list: path(environment, Variable::UblockPhishingList),
            account_sites: account_sites(environment, sources.registrable_site)?,
            tailnet_helper: path(environment, Variable::TailnetHelper),
            serve_view_on_loopback: flag(environment, Variable::ServeViewOnLoopback)?,
            firefox_prefs: prefs(environment, sources.read_file)?,
            refuse_nonlocal_connections: flag(environment, Variable::RefuseNonlocalConnections)?,
            machine_identity: identity(environment, sources.load_identity)?,
            browser_output: path(environment, Variable::BrowserOutput),
            private_idle_stop: seconds(environment)?,
            start_browser: flag(environment, Variable::StartBrowser)?,
            search_engines: search_engines(environment, sources)?,
        })
    }

    pub fn broker_views_from_env(
        environment: &Environment,
        sources: &Sources<'_, Identity>,
    ) -> Result<(BrokerSettings, FirefoxSettings<Identity>), SettingsError> {
        if environment.filled(Variable::SocketPath).is_none() {
            return Err(SettingsError::SocketNotConfigured);
        }
        Self::from_env(environment, sources)?.into_views()
    }

    pub fn broker_from_env(
        environment: &Environment,
        sources: &Sources<'_, Identity>,
        adapter: AdapterCommand,
    ) -> Result<BrokerSettings, SettingsError> {
        if environment.filled(Variable::SocketPath).is_none() {
            return Err(SettingsError::SocketNotConfigured);
        }
        Self::from_env_with(environment, sources, adapter)?.broker_view()
    }

    pub fn into_views(self) -> Result<(BrokerSettings, FirefoxSettings<Identity>), SettingsError> {
        let broker = self.broker_view()?;
        Ok((broker, FirefoxSettings::try_from(self)?))
    }

    pub fn broker_view(&self) -> Result<BrokerSettings, SettingsError> {
        let Some(socket_path) = self.socket_path.clone() else {
            return Err(SettingsError::SocketNotConfigured);
        };
        Ok(BrokerSettings {
            socket_path,
            data_dir: self.data_dir.clone(),
            runtime_dir: self.runtime_dir.clone(),
            browser_dir: self.browser_dir.clone(),
            engine: self.engine,
            release_line: self.release_line,
            account_sites: self.account_sites.clone(),
            tailnet: self.tailnet(),
            serve_view_on_loopback: self.serve_view_on_loopback,
            identity: match self.machine_identity {
                Some(_) => IdentitySource::Pinned,
                None => IdentitySource::Measured,
            },
            start_browser: self.start_browser,
            search_engines: self.search_engines.clone(),
        })
    }

    pub fn tailnet(&self) -> Option<TailnetSettings> {
        self.tailnet_helper.as_ref().map(|helper| TailnetSettings {
            helper: helper.clone(),
            state_dir: self.data_dir.tailnet_state_dir(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerSettings {
    pub socket_path: PathBuf,
    pub data_dir: DataDir,
    pub runtime_dir: RuntimeDir,
    pub browser_dir: Option<PathBuf>,
    pub engine: Engine,
    pub release_line: ReleaseLine,
    pub account_sites: Vec<RegistrableDomain>,
    pub tailnet: Option<TailnetSettings>,
    pub serve_view_on_loopback: bool,
    pub identity: IdentitySource,
    pub start_browser: bool,
    pub search_engines: Vec<SearchEnginePlace>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FirefoxSettings<Identity> {
    pub data_dir: DataDir,
    pub runtime_dir: RuntimeDir,
    pub browser_dir: PathBuf,
    pub engine: Engine,
    pub release_line: ReleaseLine,
    pub addons: Vec<AddonDir>,
    pub disable_addons: bool,
    pub phishing_list: Option<PathBuf>,
    pub prefs: Prefs,
    pub refuse_nonlocal_connections: bool,
    pub machine_identity: Option<Identity>,
    pub browser_output: Option<PathBuf>,
    pub private_idle_stop: PositiveSeconds,
}

impl<Identity> FirefoxSettings<Identity> {
    pub fn from_env(
        environment: &Environment,
        sources: &Sources<'_, Identity>,
    ) -> Result<Self, SettingsError> {
        Settings::from_env(environment, sources).and_then(Self::try_from)
    }
}

impl<Identity> TryFrom<Settings<Identity>> for FirefoxSettings<Identity> {
    type Error = SettingsError;

    fn try_from(settings: Settings<Identity>) -> Result<Self, SettingsError> {
        let Some(browser_dir) = settings.browser_dir else {
            return Err(SettingsError::PathsNotConfigured {
                missing: vec![settings.engine.browser_dir_variable()],
            });
        };
        Ok(Self {
            data_dir: settings.data_dir,
            runtime_dir: settings.runtime_dir,
            browser_dir,
            engine: settings.engine,
            release_line: settings.release_line,
            addons: settings.addons,
            disable_addons: settings.disable_addons,
            phishing_list: settings.phishing_list,
            prefs: settings.firefox_prefs,
            refuse_nonlocal_connections: settings.refuse_nonlocal_connections,
            machine_identity: settings.machine_identity,
            browser_output: settings.browser_output,
            private_idle_stop: settings.private_idle_stop,
        })
    }
}

fn engine(environment: &Environment) -> Result<Engine, SettingsError> {
    let Some(value) = environment.filled(Variable::BrokerEngine) else {
        return Ok(Engine::default());
    };
    Engine::ALL
        .into_iter()
        .find(|engine| value == engine.as_str())
        .ok_or(SettingsError::UnknownEngine)
}

fn release_line(environment: &Environment) -> Result<ReleaseLine, SettingsError> {
    let Some(value) = environment.filled(Variable::FirefoxReleaseLine) else {
        return Ok(ReleaseLine::default());
    };
    ReleaseLine::ALL
        .into_iter()
        .find(|line| value == line.as_str())
        .ok_or(SettingsError::UnknownReleaseLine)
}

fn path(environment: &Environment, variable: Variable) -> Option<PathBuf> {
    environment.filled(variable).map(python::pure_path)
}

fn flag(environment: &Environment, variable: Variable) -> Result<bool, SettingsError> {
    match environment.get(variable).map(OsStr::as_bytes) {
        None | Some(b"0") => Ok(false),
        Some(b"1") => Ok(true),
        Some(_) => Err(SettingsError::NotAFlag { variable }),
    }
}

fn addons(environment: &Environment) -> Result<Vec<AddonDir>, SettingsError> {
    let Some(value) = environment.filled(Variable::AddonPaths) else {
        return Ok(Vec::new());
    };
    let entries: Vec<&[u8]> = value
        .as_bytes()
        .split(|byte| *byte == ADDON_SEPARATOR)
        .collect();
    if entries.iter().any(|entry| entry.is_empty()) {
        return Err(SettingsError::EmptyAddonEntry);
    }
    let mut addons: Vec<AddonDir> = Vec::with_capacity(entries.len());
    for entry in entries {
        let addon = python::pure_path(OsStr::from_bytes(entry));
        if addons
            .iter()
            .any(|known| known.0.as_os_str() == addon.as_os_str())
        {
            return Err(SettingsError::RepeatedAddon);
        }
        addons.push(AddonDir(addon));
    }
    Ok(addons)
}

fn account_sites(
    environment: &Environment,
    registrable_site: &dyn Fn(&str) -> Option<String>,
) -> Result<Vec<RegistrableDomain>, SettingsError> {
    let Some(value) = environment.filled(Variable::AccountTierSites) else {
        return Ok(Vec::new());
    };
    let listed = value.to_str().ok_or(SettingsError::NotRegistrableDomains)?;
    listed
        .split(',')
        .map(|entry| {
            let site = python::strip(entry).to_lowercase();
            if registrable_site(&format!("https://{site}/")).as_deref() == Some(site.as_str()) {
                Ok(RegistrableDomain(site))
            } else {
                Err(SettingsError::NotRegistrableDomains)
            }
        })
        .collect()
}

fn json_file(
    environment: &Environment,
    variable: Variable,
    read_file: &dyn Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<Option<Json>, SettingsError> {
    let Some(value) = environment.filled(variable) else {
        return Ok(None);
    };
    read_file(&python::pure_path(value))
        .ok()
        .and_then(|bytes| json::loads(&bytes))
        .map(Some)
        .ok_or(SettingsError::UnreadableJsonFile { variable })
}

fn prefs(
    environment: &Environment,
    read_file: &dyn Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<Prefs, SettingsError> {
    let Some(document) = json_file(environment, Variable::FirefoxPrefs, read_file)? else {
        return Ok(Prefs::default());
    };
    let Json::Object(members) = document else {
        return Err(SettingsError::NotPrefs);
    };
    members
        .into_iter()
        .map(|(name, value)| {
            let pref = match value {
                Json::Bool(held) => Pref::Bool(held),
                Json::Integer(digits) => Pref::Integer(PrefInteger(digits)),
                Json::Text(text) => Pref::Text(text.to_utf8().ok_or(SettingsError::NotPrefs)?),
                Json::Null | Json::Float(_) | Json::Array(_) | Json::Object(_) => {
                    return Err(SettingsError::NotPrefs);
                }
            };
            Ok((name.to_utf8().ok_or(SettingsError::NotPrefs)?, pref))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Prefs)
}

fn identity<Identity>(
    environment: &Environment,
    load_identity: &dyn Fn(&Path) -> Result<Identity, String>,
) -> Result<Option<Identity>, SettingsError> {
    environment
        .filled(Variable::MachineIdentity)
        .map(|value| {
            load_identity(&python::pure_path(value))
                .map_err(|reason| SettingsError::UnusableIdentity { reason })
        })
        .transpose()
}

fn seconds(environment: &Environment) -> Result<PositiveSeconds, SettingsError> {
    let Some(value) = environment.filled(Variable::PrivateIdleStopSeconds) else {
        return Ok(PositiveSeconds::PRIVATE_IDLE_STOP);
    };
    value
        .to_str()
        .and_then(python::float)
        .filter(|seconds| *seconds > 0.0 && *seconds < f64::INFINITY)
        .map(PositiveSeconds)
        .ok_or(SettingsError::NotPositiveSeconds)
}

fn text_part(parts: &[(JsonString, Json)], name: &str) -> Option<String> {
    let name = JsonString::from(name);
    let (_, value) = parts.iter().find(|(part, _)| *part == name)?;
    if let Json::Text(text) = value {
        text.to_utf8()
    } else {
        None
    }
}

fn place(name: &str, place: &Json) -> Option<SearchEnginePlace> {
    let Json::Object(parts) = place else {
        return None;
    };
    let host = text_part(parts, "host")?;
    let url_template = text_part(parts, "url_template")?;
    if parts.len() != 2 {
        return None;
    }
    SearchEnginePlace::new(name, &host, &url_template)
}

fn search_engines<Identity>(
    environment: &Environment,
    sources: &Sources<'_, Identity>,
) -> Result<Vec<SearchEnginePlace>, SettingsError> {
    let Some(document) = json_file(environment, Variable::SearchEngines, sources.read_file)? else {
        return Ok(sources.search_engines.to_vec());
    };
    let Json::Object(chosen) = document else {
        return Err(SettingsError::NotSearchEngines);
    };
    if chosen.is_empty() {
        return Err(SettingsError::NotSearchEngines);
    }
    chosen
        .into_iter()
        .map(|(name, held)| {
            let mut known = sources.search_engines.iter().map(SearchEnginePlace::name);
            let Some(engine) = known.find(|engine| JsonString::from(*engine) == name) else {
                let known = sources.search_engines.iter();
                return Err(SettingsError::UnknownSearchEngine {
                    name,
                    known: known.map(|engine| engine.name().to_owned()).collect(),
                });
            };
            place(engine, &held).ok_or_else(|| SettingsError::MisplacedSearchEngine {
                name: engine.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, _>>()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{AdapterCommand, Environment, FirefoxSettings, Settings, Sources};

    fn sources() -> Sources<'static, ()> {
        Sources {
            registrable_site: &|_| None,
            read_file: &|path| std::fs::read(path),
            load_identity: &|_| Err(String::new()),
            search_engines: &[],
        }
    }

    #[test]
    fn an_adapter_override_needs_no_browser_directory() {
        let environment: Environment = [
            ("BETAKE_SOCKET_PATH", "/run/broker.sock"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_RUNTIME_DIR", "/runtime"),
        ]
        .into_iter()
        .collect();

        let broker =
            Settings::broker_from_env(&environment, &sources(), AdapterCommand::Override).unwrap();
        assert_eq!(None, broker.browser_dir);
        assert_eq!(
            "installation paths are not configured: BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            Settings::broker_from_env(&environment, &sources(), AdapterCommand::Default)
                .unwrap_err()
                .to_string()
        );
        let settings =
            Settings::from_env_with(&environment, &sources(), AdapterCommand::Override).unwrap();
        assert_eq!(
            "installation paths are not configured: BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            FirefoxSettings::try_from(settings).unwrap_err().to_string()
        );
    }

    #[test]
    fn an_adapter_override_keeps_a_browser_directory_it_is_given() {
        let environment: Environment = [
            ("BETAKE_SOCKET_PATH", "/run/broker.sock"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_FIREFOX_PATCHED_BROWSER_DIR", "/browser"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            "installation paths are not configured: BETAKE_RUNTIME_DIR",
            Settings::broker_from_env(&environment, &sources(), AdapterCommand::Override)
                .unwrap_err()
                .to_string()
        );
        let environment: Environment = [
            ("BETAKE_SOCKET_PATH", "/run/broker.sock"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_RUNTIME_DIR", "/runtime"),
            ("BETAKE_FIREFOX_PATCHED_BROWSER_DIR", "/browser"),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            Some(PathBuf::from("/browser")),
            Settings::broker_from_env(&environment, &sources(), AdapterCommand::Override)
                .unwrap()
                .browser_dir
        );
    }
}
