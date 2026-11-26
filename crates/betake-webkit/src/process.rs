use std::ffi::OsString;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

pub(crate) use betake_pipe::{Launched, Owner};

use crate::error::Error;

pub const DIRECTORY_VARIABLE: &str = "BETAKE_WEBKIT_DIR";

const EXECUTABLE_IN_DIRECTORY: &str = "minibrowser-wpe/bin/MiniBrowser";

pub const LAUNCH_FLAGS: &[&str] = &["--inspector-pipe", "--headless", "--no-startup-window"];

const PROFILE_PREFIX: &str = "betake-webkit-";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub proxy: Option<String>,
    pub ignore_hosts: Vec<String>,
}

impl LaunchOptions {
    pub fn with_proxy(proxy: impl Into<String>) -> Self {
        Self {
            proxy: Some(proxy.into()),
            ignore_hosts: Vec::new(),
        }
    }

    pub(crate) fn arguments(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = LAUNCH_FLAGS.iter().map(OsString::from).collect();
        if let Some(proxy) = &self.proxy {
            args.push(OsString::from(format!("--proxy={proxy}")));
            for host in &self.ignore_hosts {
                args.push(OsString::from(format!("--ignore-host={host}")));
            }
        }
        args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable(betake_pipe::Executable);

impl Executable {
    pub fn new(path: PathBuf) -> Result<Self, Error> {
        betake_pipe::Executable::new(path)
            .map(Self)
            .map_err(|(path, problem)| Error::Executable { path, problem })
    }

    pub fn from_environment() -> Result<Option<Self>, Error> {
        betake_pipe::Executable::from_environment(DIRECTORY_VARIABLE, EXECUTABLE_IN_DIRECTORY)
            .map(|executable| executable.map(Self))
            .map_err(|(path, problem)| Error::Executable { path, problem })
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

pub(crate) fn launch(executable: &Executable, options: &LaunchOptions) -> Result<Launched, Error> {
    let args = options.arguments();
    betake_pipe::launch(
        &executable.0,
        "betake-webkit",
        PROFILE_PREFIX,
        |profile, command| {
            let runtime = profile.join("runtime");
            let cache = profile.join("cache");
            let config = profile.join("config");
            let data = profile.join("data");
            let tmp = profile.join("tmp");
            for dir in [&runtime, &cache, &config, &data, &tmp] {
                DirBuilder::new().mode(0o700).create(dir)?;
            }
            command
                .args(&args)
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("XDG_CACHE_HOME", &cache)
                .env("XDG_CONFIG_HOME", &config)
                .env("XDG_DATA_HOME", &data)
                .env("TMPDIR", &tmp);
            Ok(())
        },
    )
    .map_err(Error::Launch)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{LAUNCH_FLAGS, LaunchOptions};

    #[test]
    fn launch_options_include_inspector_pipe_and_optional_proxy_arguments() {
        assert_eq!(
            vec!["--inspector-pipe", "--headless", "--no-startup-window"],
            LAUNCH_FLAGS
        );
        let mut options = LaunchOptions::with_proxy("http://127.0.0.1:3128");
        options.ignore_hosts = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        assert_eq!(
            vec![
                OsString::from("--inspector-pipe"),
                OsString::from("--headless"),
                OsString::from("--no-startup-window"),
                OsString::from("--proxy=http://127.0.0.1:3128"),
                OsString::from("--ignore-host=localhost"),
                OsString::from("--ignore-host=127.0.0.1"),
            ],
            options.arguments()
        );
    }
}
