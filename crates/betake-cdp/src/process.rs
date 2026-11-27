use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};

pub(crate) use betake_pipe::{Launched, Owner};

use crate::error::Error;

pub const DIRECTORY_VARIABLE: &str = "BETAKE_CHROME_FOR_TESTING_DIR";

pub const LAB_PROXY_VARIABLE: &str = "BETAKE_LAB_PROXY";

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

const NO_PROXY: &str = "--proxy-server=127.0.0.1:0";

const THROUGH_THE_LAB_PROXY: &[&str] = &[
    "--proxy-bypass-list=<-loopback>",
    #[cfg(target_os = "macos")]
    "--no-sandbox",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabProxy(SocketAddrV4);

impl LabProxy {
    pub fn at(address: SocketAddrV4) -> Option<Self> {
        (*address.ip() == Ipv4Addr::LOCALHOST && address.port() != 0).then_some(Self(address))
    }

    pub fn from_environment() -> Result<Option<Self>, Error> {
        let Some(value) = std::env::var_os(LAB_PROXY_VARIABLE) else {
            return Ok(None);
        };
        value
            .to_str()
            .and_then(|text| text.parse().ok())
            .and_then(Self::at)
            .map(Some)
            .ok_or_else(|| Error::LabProxy {
                value: value.to_string_lossy().into_owned(),
            })
    }

    pub fn address(self) -> SocketAddrV4 {
        self.0
    }
}

pub fn launch_flags(proxy: Option<LabProxy>) -> Vec<String> {
    let mut flags: Vec<String> = LAUNCH_FLAGS
        .iter()
        .map(|flag| match (*flag, proxy) {
            (NO_PROXY, Some(proxy)) => format!("--proxy-server=http://{}", proxy.address()),
            (flag, _) => flag.to_owned(),
        })
        .collect();
    if proxy.is_some() {
        flags.extend(THROUGH_THE_LAB_PROXY.iter().map(|flag| (*flag).to_owned()));
    }
    flags
}

const PROFILE_PREFIX: &str = "betake-cdp-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable(betake_pipe::Executable);

impl Executable {
    pub fn new(path: PathBuf) -> Result<Self, Error> {
        Ok(Self(betake_pipe::Executable::new(path)?))
    }

    pub fn from_environment() -> Result<Option<Self>, Error> {
        Ok(
            betake_pipe::Executable::from_environment(DIRECTORY_VARIABLE, EXECUTABLE_IN_DIRECTORY)?
                .map(Self),
        )
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

pub(crate) fn launch(executable: &Executable) -> Result<Launched, Error> {
    let flags = launch_flags(LabProxy::from_environment()?);
    betake_pipe::launch(
        &executable.0,
        "betake-cdp",
        PROFILE_PREFIX,
        |profile, command| {
            let mut user_data_dir = OsString::from("--user-data-dir=");
            user_data_dir.push(profile);
            command.args(flags).arg(user_data_dir);
            if let Some(parent) = profile.parent() {
                command.env("MAC_CHROMIUM_TMPDIR", parent);
            }
            Ok(())
        },
    )
    .map_err(Error::Launch)
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use super::{LAUNCH_FLAGS, LabProxy, launch_flags};

    #[test]
    fn without_a_lab_proxy_the_flags_are_the_launch_flags() {
        assert_eq!(LAUNCH_FLAGS, launch_flags(None));
    }

    #[test]
    fn a_lab_proxy_carries_loopback_too() {
        let proxy = LabProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 3128));
        let flags = launch_flags(proxy);
        assert!(flags.contains(&"--proxy-server=http://127.0.0.1:3128".to_owned()));
        assert!(!flags.contains(&"--proxy-server=127.0.0.1:0".to_owned()));
        assert!(flags.contains(&"--proxy-bypass-list=<-loopback>".to_owned()));
        assert_eq!(
            cfg!(target_os = "macos"),
            flags.contains(&"--no-sandbox".to_owned())
        );
        assert_eq!(
            LAUNCH_FLAGS.len() + if cfg!(target_os = "macos") { 2 } else { 1 },
            flags.len()
        );
    }

    #[test]
    fn a_lab_proxy_is_a_port_on_127_0_0_1() {
        assert_eq!(
            None,
            LabProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        );
        assert_eq!(
            None,
            LabProxy::at(SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 2), 3128))
        );
    }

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
