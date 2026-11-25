use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

const CONFIG_OPTION: &str = "--config";
const SCRIPTED_BROWSER_OPTION: &str = "--scripted-browser";
const CHANNEL_OPTION: &str = "--channel";
const PLAN_COMMAND: &str = "plan";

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
    pub scripted_browser: Option<PathBuf>,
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
            scripted_browser: arguments.scripted_browser,
        })
    }
}
