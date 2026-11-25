use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

const SOCKET_PATH: &str = "BETAKE_SOCKET_PATH";
const DATA_DIR: &str = "BETAKE_DATA_DIR";
const REQUIRED_PATHS: [&str; 3] = [
    DATA_DIR,
    "BETAKE_RUNTIME_DIR",
    "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
];
const CONTROLLABLE_CLOCK_FLAG: &str = "--controllable-clock";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingsError {
    #[error(
        "the only argument is {CONTROLLABLE_CLOCK_FLAG}; every setting is read from the environment"
    )]
    Argument,
    #[error("{SOCKET_PATH} is not configured")]
    SocketPath,
    #[error("installation paths are not configured: {}", .0.join(", "))]
    Paths(Vec<&'static str>),
    #[error(
        "{CONTROLLABLE_CLOCK_FLAG} is not built into this broker yet; launch it without the flag"
    )]
    ControllableClock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub socket_path: PathBuf,
    pub data_dir: PathBuf,
}

impl Settings {
    pub fn read(
        arguments: impl IntoIterator<Item = OsString>,
        variable: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, SettingsError> {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        if arguments
            .iter()
            .any(|argument| argument != CONTROLLABLE_CLOCK_FLAG)
        {
            return Err(SettingsError::Argument);
        }
        let configured = |name: &str| variable(name).filter(|value| !value.is_empty());
        let socket_path = configured(SOCKET_PATH).ok_or(SettingsError::SocketPath)?;
        let missing: Vec<&'static str> = REQUIRED_PATHS
            .into_iter()
            .filter(|name| configured(name).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(SettingsError::Paths(missing));
        }
        let data_dir = configured(DATA_DIR).ok_or(SettingsError::Paths(vec![DATA_DIR]))?;
        if !arguments.is_empty() {
            return Err(SettingsError::ControllableClock);
        }
        Ok(Self {
            socket_path: PathBuf::from(socket_path),
            data_dir: PathBuf::from(data_dir),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{Settings, SettingsError};

    fn read(variables: &[(&str, &str)], arguments: &[&str]) -> Result<Settings, SettingsError> {
        Settings::read(arguments.iter().map(OsString::from), |name| {
            variables
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, value)| OsString::from(value))
        })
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
    fn the_clock_flag_is_refused_until_the_clock_role_exists() {
        let variables = [
            ("BETAKE_SOCKET_PATH", "/run/s"),
            ("BETAKE_DATA_DIR", "/data"),
            ("BETAKE_RUNTIME_DIR", "/runtime"),
            ("BETAKE_FIREFOX_PATCHED_BROWSER_DIR", "/browser"),
        ];
        assert!(read(&variables, &[]).is_ok());
        assert_eq!(
            Err(SettingsError::ControllableClock),
            read(&variables, &["--controllable-clock"])
        );
    }
}
