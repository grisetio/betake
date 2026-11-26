use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) use betake_pipe::{Launched, Owner};

use crate::error::Error;

pub const DIRECTORY_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING_DIR";

#[cfg(target_os = "macos")]
pub const EXECUTABLE_IN_DIRECTORY: &str =
    "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";

#[cfg(not(target_os = "macos"))]
pub const EXECUTABLE_IN_DIRECTORY: &str = "chrome";

pub const LAUNCH_FLAGS: &[&str] = &[
    "--headless",
    "--remote-debugging-pipe",
    #[cfg(target_os = "macos")]
    "--disable-frame-rate-limit",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-sync",
    "--disable-component-update",
    "--disable-background-networking",
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-default-apps",
    "--disable-popup-blocking",
    "--disable-breakpad",
    "--disable-crashpad-for-testing",
    "--no-service-autorun",
    "--use-mock-keychain",
    "--password-store=basic",
    "--mute-audio",
    "--proxy-server=127.0.0.1:0",
    "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE ::1",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-features=MediaRouter,DialMediaRouteProvider",
];

const PROFILE_PREFIX: &str = "betake-cdp-";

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

pub(crate) fn launch(executable: &Executable) -> Result<Launched, Error> {
    betake_pipe::launch(
        &executable.0,
        "betake-cdp",
        PROFILE_PREFIX,
        |profile, command| {
            let mut user_data_dir = OsString::from("--user-data-dir=");
            user_data_dir.push(profile);
            command.args(LAUNCH_FLAGS).arg(user_data_dir);
            Ok(())
        },
    )
    .map_err(Error::Launch)
}

#[cfg(test)]
mod tests {
    use super::LAUNCH_FLAGS;

    #[test]
    fn loopback_hosts_are_excluded_from_the_resolver_block_without_brackets() {
        let rules = LAUNCH_FLAGS
            .iter()
            .find_map(|flag| flag.strip_prefix("--host-resolver-rules="))
            .unwrap();
        let excluded: Vec<&str> = rules
            .split(", ")
            .filter_map(|rule| rule.strip_prefix("EXCLUDE "))
            .collect();
        assert_eq!(vec!["localhost", "127.0.0.1", "::1"], excluded);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_flags_include_disable_frame_rate_limit() {
        assert!(LAUNCH_FLAGS.contains(&"--disable-frame-rate-limit"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_launch_flags_omit_disable_frame_rate_limit() {
        assert!(!LAUNCH_FLAGS.contains(&"--disable-frame-rate-limit"));
    }

    #[test]
    fn launch_allows_scripted_popups_for_lab_fixtures() {
        assert!(LAUNCH_FLAGS.contains(&"--disable-popup-blocking"));
    }
}
