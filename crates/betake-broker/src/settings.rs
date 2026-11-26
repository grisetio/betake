use std::cell::OnceCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use betake_classifier::PageClassifier;
use betake_core::inputs::SEARCH_ENGINES;
use betake_firefox::app_files::find_app;
use betake_firefox::launch::{Platform, read_release};
use betake_installation::{
    DataDir, Environment, SearchEnginePlace, Settings as Installation,
    SettingsError as InstallationError, Sources, Variable,
};
use betake_machine::{MachineIdentity, load_machine_identity};
use thiserror::Error;

const CONTROLLABLE_CLOCK_FLAG: &str = "--controllable-clock";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error(
        "the only argument is {CONTROLLABLE_CLOCK_FLAG}; every setting is read from the environment"
    )]
    Argument,
    #[error(transparent)]
    Installation(#[from] InstallationError),
    #[error("{variable} must hold a patched Firefox build: {detail}")]
    FirefoxBuild { variable: Variable, detail: String },
    #[error(
        "{CONTROLLABLE_CLOCK_FLAG} is not built into this broker yet; launch it without the flag"
    )]
    ControllableClock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub socket_path: PathBuf,
    pub data_dir: DataDir,
}

impl Settings {
    pub fn read(
        arguments: impl IntoIterator<Item = OsString>,
        environment: &Environment,
    ) -> Result<Self, SettingsError> {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        if arguments
            .iter()
            .any(|argument| argument != CONTROLLABLE_CLOCK_FLAG)
        {
            return Err(SettingsError::Argument);
        }
        let classifier = OnceCell::new();
        let registrable_site = |url: &str| {
            let classifier = classifier.get_or_init(|| PageClassifier::load().ok());
            let site = classifier.as_ref()?.registrable_site(url)?;
            Some(site.as_str().to_owned())
        };
        let read_file = |path: &Path| std::fs::read(path);
        let load_identity = |path: &Path| -> Result<MachineIdentity, String> {
            load_machine_identity(path).map_err(|error| error.to_string())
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
        let (broker, _) = Installation::broker_views_from_env(environment, &sources)?;
        let platform = Platform::current();
        find_app(&broker.browser_dir, platform)
            .and_then(|app| read_release(&app, platform))
            .map_err(|error| SettingsError::FirefoxBuild {
                variable: broker.engine.browser_dir_variable(),
                detail: error.to_string(),
            })?;
        if !arguments.is_empty() {
            return Err(SettingsError::ControllableClock);
        }
        Ok(Self {
            socket_path: broker.socket_path,
            data_dir: broker.data_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use betake_installation::Environment;

    use super::{Settings, SettingsError};

    fn read(variables: &[(&str, &str)], arguments: &[&str]) -> Result<Settings, SettingsError> {
        let environment: Environment = variables.iter().copied().collect();
        Settings::read(arguments.iter().map(OsString::from), &environment)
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
}
