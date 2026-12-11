use std::cell::OnceCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use betake_classifier::PageClassifier;
use betake_core::inputs::SEARCH_ENGINES;
use betake_firefox::app_files::find_app;
use betake_firefox::launch::{Platform, Release, read_release};
use betake_firefox::python_json::{Json, loads};
use betake_installation::{
    AdapterCommand as CommandSource, DataDir, Engine, Environment, IdentitySource,
    SearchEnginePlace, Settings as Installation, SettingsError as InstallationError, Sources,
    TailnetSettings, Variable,
};
use betake_machine::{MachineIdentity, load_machine_identity};
use betake_protocol::JsonString;
use thiserror::Error;

use crate::adapter_client::AdapterCommand;
use crate::credentials::VaultSettings;
use crate::engine::{CONFIG_NAME, LaunchConfig, Launcher};
use crate::lab::LabSettings;
use crate::launch_config::adapter_config;

const CONTROLLABLE_CLOCK_FLAG: &str = "--controllable-clock";
const ADAPTER_COMMAND: &str = "BETAKE_ADAPTER_COMMAND";
const APP_COPY_DIR: &str = "BETAKE_FIREFOX_APP_COPY_DIR";
const DEFAULT_ADAPTER: &str = "betake-firefox-adapter";
const CONFIG_OPTION: &str = "--config";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error(
        "the only argument is {CONTROLLABLE_CLOCK_FLAG}; every setting is read from the environment"
    )]
    Argument,
    #[error(transparent)]
    Installation(#[from] InstallationError),
    #[error("{ADAPTER_COMMAND} must be a JSON array of strings")]
    AdapterCommand,
    #[error("{variable} must hold a patched Firefox build: {detail}")]
    FirefoxBuild { variable: Variable, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningBuild {
    pub version: String,
    pub line: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub socket_path: PathBuf,
    pub data_dir: DataDir,
    pub runtime_dir: PathBuf,
    pub controllable_clock: bool,
    pub start_browser: bool,
    pub launcher: Launcher,
    pub running: Option<RunningBuild>,
    pub account_sites: Vec<String>,
    pub tailnet: Option<TailnetSettings>,
    pub serve_view_on_loopback: bool,
    pub identity: IdentitySource,
    pub search_engines: Vec<SearchEnginePlace>,
    pub isolated_test_root: Option<PathBuf>,
    pub lab: LabSettings,
    pub vault: VaultSettings,
}

fn programs() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|broker| broker.parent().map(Path::to_owned))
        .unwrap_or_default()
}

fn default_adapter() -> OsString {
    programs().join(DEFAULT_ADAPTER).into_os_string()
}

impl Settings {
    pub fn read(
        arguments: impl IntoIterator<Item = OsString>,
        variables: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Result<Self, SettingsError> {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        if arguments
            .iter()
            .any(|argument| argument != CONTROLLABLE_CLOCK_FLAG)
        {
            return Err(SettingsError::Argument);
        }
        let variables: HashMap<OsString, OsString> = variables.into_iter().collect();
        let filled = |name: &str| {
            variables
                .get(&OsString::from(name))
                .filter(|value| !value.is_empty())
        };
        if filled(Variable::SocketPath.name()).is_none() {
            return Err(InstallationError::SocketNotConfigured.into());
        }
        let parts = match filled(ADAPTER_COMMAND) {
            Some(command) => Some(adapter_command(command.as_bytes())?),
            None => None,
        };
        let source = match parts {
            Some(_) => CommandSource::Override,
            None => CommandSource::Default,
        };
        let app_copy_dir = filled(APP_COPY_DIR).map(PathBuf::from);
        let lab = LabSettings::read(
            |name| variables.get(&OsString::from(name)).cloned(),
            programs(),
        );
        let vault_variables = variables.clone();
        let environment: Environment = variables.into_iter().collect();
        let classifier = OnceCell::new();
        let registrable_site = |url: &str| {
            let classifier = classifier.get_or_init(|| PageClassifier::load().ok());
            let site = classifier.as_ref()?.registrable_site(url)?;
            Some(site.as_str().to_owned())
        };
        let read_file = |path: &Path| std::fs::read(path);
        let load_identity = |path: &Path| -> Result<Json, String> {
            let identity = load_machine_identity(path).map_err(|error| error.to_string())?;
            identity_record(&identity).ok_or_else(|| "the identity does not encode".to_owned())
        };
        let search_engines: Vec<SearchEnginePlace> = SEARCH_ENGINES
            .iter()
            .filter_map(|engine| {
                SearchEnginePlace::new(engine.name, engine.host, engine.url_template)
            })
            .collect();
        let sources = Sources {
            registrable_site: &registrable_site,
            read_file: &read_file,
            load_identity: &load_identity,
            search_engines: &search_engines,
        };
        let installation = Installation::from_env_with(&environment, &sources, source)?;
        let broker = installation.broker_view()?;
        let release: Option<Release> = match &broker.browser_dir {
            Some(browser_dir) => {
                let platform = Platform::current();
                Some(
                    find_app(browser_dir, platform)
                        .and_then(|app| read_release(&app, platform))
                        .map_err(|error| SettingsError::FirefoxBuild {
                            variable: broker.engine.browser_dir_variable(),
                            detail: error.to_string(),
                        })?,
                )
            }
            None => None,
        };
        let runtime_dir = broker.runtime_dir.path().to_owned();
        let vault = VaultSettings::read(
            |name| vault_variables.get(&OsString::from(name)).cloned(),
            broker.data_dir.path(),
        );
        let config_path = runtime_dir.join(CONFIG_NAME);
        let (program, mut adapter_arguments) = match parts {
            Some(mut parts) => {
                let program = parts.remove(0);
                (program, parts)
            }
            None => (default_adapter(), Vec::new()),
        };
        adapter_arguments.push(OsString::from(CONFIG_OPTION));
        adapter_arguments.push(config_path.into_os_string());
        let config = adapter_config(&installation, release.as_ref(), app_copy_dir.as_deref()).map(
            |contents| LaunchConfig {
                directory: runtime_dir.clone(),
                contents,
            },
        );
        Ok(Self {
            account_sites: broker
                .account_sites
                .iter()
                .map(|site| site.as_str().to_owned())
                .collect(),
            socket_path: broker.socket_path,
            runtime_dir,
            data_dir: broker.data_dir,
            controllable_clock: !arguments.is_empty(),
            start_browser: broker.start_browser,
            launcher: Launcher {
                command: AdapterCommand::new(program, adapter_arguments),
                config,
            },
            running: match broker.engine {
                Engine::FirefoxPatched => release.map(|release| RunningBuild {
                    version: release.version,
                    line: broker.release_line.as_str(),
                }),
                Engine::FirefoxSigned => None,
            },
            tailnet: broker.tailnet,
            serve_view_on_loopback: broker.serve_view_on_loopback,
            identity: broker.identity,
            search_engines: broker.search_engines,
            isolated_test_root: broker.isolated_test_root,
            lab,
            vault,
        })
    }
}

const IDENTITY_RECORD: [(&str, &[&str]); 12] = [
    ("version", &[]),
    ("screen", &["width", "height"]),
    ("available", &["left", "top", "width", "height"]),
    ("pixel_ratio", &[]),
    ("colour_depth", &[]),
    ("hdr", &[]),
    ("refresh_rate", &[]),
    ("graphics", &["vendor", "renderer"]),
    ("fonts", &[]),
    ("logical_cores", &[]),
    ("time_zone", &[]),
    ("languages", &[]),
];

fn take(members: &mut Vec<(JsonString, Json)>, name: &str) -> Option<(JsonString, Json)> {
    let name = JsonString::from(name);
    let index = members.iter().position(|(key, _)| *key == name)?;
    Some(members.remove(index))
}

fn ordered(json: Json, order: &[&str]) -> Json {
    let Json::Object(mut members) = json else {
        return json;
    };
    let mut kept: Vec<(JsonString, Json)> = order
        .iter()
        .filter_map(|name| take(&mut members, name))
        .collect();
    kept.extend(members);
    Json::Object(kept)
}

fn identity_record(identity: &MachineIdentity) -> Option<Json> {
    let Json::Object(mut members) = loads(&identity.encoded())? else {
        return None;
    };
    let mut record = Vec::with_capacity(members.len());
    for (name, nested) in IDENTITY_RECORD {
        if let Some((key, value)) = take(&mut members, name) {
            record.push((key, ordered(value, nested)));
        }
    }
    record.extend(members);
    Some(Json::Object(record))
}

fn adapter_command(command: &[u8]) -> Result<Vec<OsString>, SettingsError> {
    let Some(Json::Array(parts)) = loads(command) else {
        return Err(SettingsError::AdapterCommand);
    };
    let parts: Option<Vec<OsString>> = parts
        .iter()
        .map(|part| {
            let Json::Text(text) = part else {
                return None;
            };
            text.to_utf8()
                .filter(|text| !text.is_empty())
                .map(OsString::from)
        })
        .collect();
    parts
        .filter(|parts| !parts.is_empty())
        .ok_or(SettingsError::AdapterCommand)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{Settings, SettingsError};
    use crate::adapter_client::AdapterCommand;

    fn read(variables: &[(&str, &str)], arguments: &[&str]) -> Result<Settings, SettingsError> {
        Settings::read(
            arguments.iter().map(OsString::from),
            variables
                .iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value))),
        )
    }

    #[test]
    fn an_adapter_command_is_read_after_the_socket_path_and_before_the_installation_paths() {
        let socket = ("BETAKE_SOCKET_PATH", "/run/s");
        for command in [
            "notjson",
            "[]",
            "[\"\"]",
            "\"betake\"",
            "[\"betake\", 1]",
            "{}",
        ] {
            assert_eq!(
                Err(SettingsError::AdapterCommand),
                read(&[socket, ("BETAKE_ADAPTER_COMMAND", command)], &[]),
                "{command}"
            );
        }
        assert_eq!(
            "BETAKE_ADAPTER_COMMAND must be a JSON array of strings",
            SettingsError::AdapterCommand.to_string()
        );
        assert_eq!(
            "BETAKE_SOCKET_PATH is not configured",
            read(&[("BETAKE_ADAPTER_COMMAND", "notjson")], &[])
                .expect_err("no socket")
                .to_string()
        );
        for (command, missing) in [
            (
                "",
                "BETAKE_DATA_DIR, BETAKE_RUNTIME_DIR, BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            ),
            (
                " [\"betake\", \"--serve\"] ",
                "BETAKE_DATA_DIR, BETAKE_RUNTIME_DIR",
            ),
        ] {
            assert_eq!(
                format!("installation paths are not configured: {missing}"),
                read(&[socket, ("BETAKE_ADAPTER_COMMAND", command)], &[])
                    .expect_err("no installation paths")
                    .to_string(),
                "{command:?}"
            );
        }
    }

    #[test]
    fn an_adapter_override_starts_without_a_browser_directory_and_checks_one_it_is_given() {
        let paths = [
            ("BETAKE_SOCKET_PATH", "/run/s"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_RUNTIME_DIR", "/runtime"),
            ("BETAKE_ADAPTER_COMMAND", "[\"betake-other-adapter\"]"),
        ];
        assert!(read(&paths, &[]).is_ok());
        let mut given = paths.to_vec();
        given.push((
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            "/nonexistent/betake/browser",
        ));
        assert_eq!(
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR must hold a patched Firefox build: \
             expected one Firefox app in /nonexistent/betake/browser",
            read(&given, &[]).expect_err("no Firefox app").to_string()
        );
    }

    #[test]
    fn a_missing_path_is_named_in_the_words_of_the_python_broker() {
        assert_eq!(
            "BETAKE_SOCKET_PATH is not configured",
            read(&[], &[]).expect_err("no socket").to_string()
        );
        assert_eq!(
            "installation paths are not configured: BETAKE_RUNTIME_DIR, BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            read(
                &[
                    ("BETAKE_SOCKET_PATH", "/run/s"),
                    ("BETAKE_DATA_DIR", "/data")
                ],
                &[]
            )
            .expect_err("no runtime directory")
            .to_string()
        );
    }

    #[test]
    fn any_other_argument_is_refused_before_the_environment_is_read() {
        let refusal =
            "the only argument is --controllable-clock; every setting is read from the environment";
        assert_eq!(
            refusal,
            read(&[], &["--help"]).expect_err("an argument").to_string()
        );
        assert_eq!(
            Err(SettingsError::Argument),
            read(&[], &["--controllable-clock", "serve"])
        );
    }

    #[test]
    fn a_browser_directory_without_a_firefox_app_is_named_with_its_variable() {
        let variables = [
            ("BETAKE_SOCKET_PATH", "/run/s"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_RUNTIME_DIR", "/runtime"),
            (
                "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
                "/nonexistent/betake/browser",
            ),
        ];
        assert_eq!(
            "BETAKE_FIREFOX_PATCHED_BROWSER_DIR must hold a patched Firefox build: \
             expected one Firefox app in /nonexistent/betake/browser",
            read(&variables, &["--controllable-clock"])
                .expect_err("no Firefox app")
                .to_string()
        );
    }

    #[test]
    fn an_adapter_override_keeps_its_arguments_and_reads_the_launch_config_beside_the_runtime() {
        let settings = read(
            &[
                ("BETAKE_SOCKET_PATH", "/run/s"),
                ("BETAKE_DATA_DIR", "/data"),
                ("BETAKE_RUNTIME_DIR", "/runtime"),
                ("BETAKE_ADAPTER_COMMAND", "[\"fake-adapter\", \"--quiet\"]"),
                ("BETAKE_START_BROWSER", "1"),
            ],
            &[],
        )
        .expect("settings");
        assert_eq!(
            AdapterCommand::new(
                "fake-adapter",
                ["--quiet", "--config", "/runtime/adapter-firefox.json"]
            ),
            settings.launcher.command
        );
        assert!(settings.start_browser);
        assert_eq!(None, settings.running);
        let config = settings.launcher.config.expect("a launch config");
        assert_eq!(std::path::Path::new("/runtime"), config.directory);
        let written: serde_json::Value = serde_json::from_slice(&config.contents).expect("JSON");
        let raw = String::from_utf8(config.contents.clone()).expect("UTF-8");
        let positions: Vec<Option<usize>> = [
            "data_dir",
            "runtime_dir",
            "browser_dir",
            "addon_paths",
            "disable_addons",
            "phishing_list",
            "engine",
            "release_line",
            "expected_release",
            "firefox_prefs",
            "refuse_nonlocal_connections",
            "machine_identity",
            "browser_output",
            "private_idle_stop_seconds",
            "firefox_app_copy_dir",
            "isolated_test_root",
        ]
        .iter()
        .map(|key| raw.find(&format!("\"{key}\":")))
        .collect();
        assert!(positions.iter().all(Option::is_some));
        assert!(positions.is_sorted());
        assert_eq!(16, written.as_object().expect("an object").len());
        assert_eq!(
            serde_json::json!(["/data", "firefox-patched", "rapid", 60.0]),
            serde_json::json!([
                written["data_dir"],
                written["engine"],
                written["release_line"],
                written["private_idle_stop_seconds"]
            ])
        );
    }

    #[test]
    fn the_launch_config_carries_the_checked_identity_in_the_order_python_records_it() {
        use std::os::unix::fs::PermissionsExt;

        struct ResetZonePath;
        impl Drop for ResetZonePath {
            fn drop(&mut self) {
                betake_machine::reset_time_zone_path(None);
            }
        }

        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/machine");
        betake_machine::reset_time_zone_path(Some(vec![fixtures.join("zoneinfo")]));
        let _reset = ResetZonePath;
        let vectors: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fixtures.join("identity.json")).expect("identity vectors"),
        )
        .expect("JSON");
        let stored = vectors["stored"][0]["file"]
            .as_str()
            .expect("a stored file");
        let directory =
            std::env::temp_dir().join(format!("betake-settings-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
            .expect("private directory");
        let path = directory.join("identity.json");
        std::fs::write(&path, stored).expect("identity");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("private file");
        let settings = read(
            &[
                ("BETAKE_SOCKET_PATH", "/run/s"),
                ("BETAKE_DATA_DIR", "/data"),
                ("BETAKE_RUNTIME_DIR", "/runtime"),
                ("BETAKE_ADAPTER_COMMAND", "[\"fake-adapter\"]"),
                (
                    "BETAKE_MACHINE_IDENTITY",
                    path.to_str().expect("a UTF-8 path"),
                ),
            ],
            &[],
        );
        std::fs::remove_dir_all(&directory).expect("cleanup");
        let config = settings
            .expect("settings")
            .launcher
            .config
            .expect("a launch config");
        let raw = String::from_utf8(config.contents).expect("UTF-8");
        let identity = raw
            .split_once("\"machine_identity\":")
            .map(|(_, identity)| identity)
            .expect("an identity");
        let positions: Vec<Option<usize>> = [
            "{\"version\":",
            "\"screen\":{\"width\":",
            "\"available\":{\"left\":",
            "\"pixel_ratio\":",
            "\"colour_depth\":",
            "\"hdr\":",
            "\"refresh_rate\":",
            "\"graphics\":{\"vendor\":",
            "\"fonts\":",
            "\"logical_cores\":",
            "\"time_zone\":",
            "\"languages\":",
            "\"browser_output\":",
        ]
        .iter()
        .map(|key| identity.find(key))
        .collect();
        assert!(positions.iter().all(Option::is_some), "{identity}");
        assert!(positions.is_sorted(), "{identity}");
    }

    #[test]
    fn an_isolated_test_root_flows_into_launch_config_and_leaves_signed_firefox_without_security_build()
     {
        use std::os::unix::fs::PermissionsExt;

        let raw_root = std::path::PathBuf::from("/tmp")
            .join(format!("betake-settings-isolated-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw_root);
        std::fs::create_dir_all(&raw_root).expect("isolated root");
        std::fs::set_permissions(&raw_root, std::fs::Permissions::from_mode(0o700))
            .expect("private root");
        let root = std::fs::canonicalize(&raw_root).expect("canonical root");
        let tmp = root.parent().expect("parent");
        let root_str = root.to_str().expect("UTF-8");
        let socket = root.join("broker.sock");
        let data = root.join("data");
        let runtime = root.join("runtime");
        let tmp_str = tmp.to_str().expect("UTF-8");
        let settings = read(
            &[
                ("TMPDIR", tmp_str),
                ("BETAKE_ISOLATED_TEST_ROOT", root_str),
                ("BETAKE_BROKER_ENGINE", "firefox-signed"),
                ("BETAKE_SOCKET_PATH", socket.to_str().expect("UTF-8")),
                ("BETAKE_DATA_DIR", data.to_str().expect("UTF-8")),
                ("BETAKE_RUNTIME_DIR", runtime.to_str().expect("UTF-8")),
                ("BETAKE_ADAPTER_COMMAND", "[\"fake-adapter\"]"),
            ],
            &[],
        );
        let _ = std::fs::remove_dir_all(&root);
        let settings = settings.expect("settings");
        assert_eq!(Some(root.clone()), settings.isolated_test_root);
        assert_eq!(None, settings.running);
        let config = settings.launcher.config.expect("launch config");
        let written: serde_json::Value = serde_json::from_slice(&config.contents).expect("JSON");
        assert_eq!("firefox-signed", written["engine"]);
        assert_eq!(
            serde_json::json!(root.to_string_lossy()),
            written["isolated_test_root"]
        );
    }
}
