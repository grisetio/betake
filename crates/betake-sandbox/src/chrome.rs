use std::ffi::OsString;
use std::path::Path;

use crate::macos::LoopbackProxy;

pub const DISABLED_FEATURES: &str = "MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled";
pub const INITIAL_URL: &str = "about:blank";
pub const PROXY_BYPASS_LIST: &str = "<-loopback>";
pub const HOST_RESOLVER_RULES: &str = "MAP * ~NOTFOUND, EXCLUDE 127.0.0.1";

const COMMON_FLAGS: &[&str] = &[
    "--headless=new",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-sync",
    "--disable-domain-reliability",
    "--disable-breakpad",
    "--no-pings",
    "--disable-quic",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-extensions",
    "--disable-component-extensions-with-background-pages",
    "--disable-default-apps",
    "--disable-popup-blocking",
    "--no-service-autorun",
    "--password-store=basic",
    "--mute-audio",
];

const MACOS_FLAGS: &[&str] = &[
    "--disable-crashpad-for-testing",
    "--use-mock-keychain",
    "--disable-frame-rate-limit",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPlatform {
    Macos,
    Linux,
}

impl HostPlatform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::Macos
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineSandbox {
    Disabled,
    Enabled,
}

pub fn launch_flags(
    proxy: LoopbackProxy,
    user_data_dir: &Path,
    platform: HostPlatform,
    engine_sandbox: EngineSandbox,
) -> Vec<OsString> {
    let mut flags: Vec<OsString> = COMMON_FLAGS.iter().map(OsString::from).collect();
    let mut data_flag = OsString::from("--user-data-dir=");
    data_flag.push(user_data_dir);
    flags.push(data_flag);
    flags.push(OsString::from(format!(
        "--proxy-server=http://{}",
        proxy.address()
    )));
    flags.push(OsString::from(format!(
        "--proxy-bypass-list={PROXY_BYPASS_LIST}"
    )));
    flags.push(OsString::from(format!(
        "--host-resolver-rules={HOST_RESOLVER_RULES}"
    )));
    flags.push(OsString::from(format!(
        "--disable-features={DISABLED_FEATURES}"
    )));
    match platform {
        HostPlatform::Macos => flags.extend(MACOS_FLAGS.iter().map(OsString::from)),
        HostPlatform::Linux => {}
    }
    match engine_sandbox {
        EngineSandbox::Disabled => flags.push(OsString::from("--no-sandbox")),
        EngineSandbox::Enabled => {}
    }
    flags.push(OsString::from(INITIAL_URL));
    flags
}

pub fn macos_lab_flags(proxy: LoopbackProxy, user_data_dir: &Path) -> Vec<OsString> {
    launch_flags(
        proxy,
        user_data_dir,
        HostPlatform::Macos,
        EngineSandbox::Disabled,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::path::Path;

    use crate::macos::LoopbackProxy;

    use super::{EngineSandbox, HostPlatform, INITIAL_URL, launch_flags, macos_lab_flags};

    fn proxy() -> LoopbackProxy {
        LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49152)).unwrap()
    }

    #[test]
    fn macos_lab_flags_pin_the_quiet_sandboxed_launch() {
        let flags = macos_lab_flags(proxy(), Path::new("/private/tmp/lab/data"));
        let expected: Vec<OsString> = [
            "--headless=new",
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-domain-reliability",
            "--disable-breakpad",
            "--no-pings",
            "--disable-quic",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--disable-extensions",
            "--disable-component-extensions-with-background-pages",
            "--disable-default-apps",
            "--disable-popup-blocking",
            "--no-service-autorun",
            "--password-store=basic",
            "--mute-audio",
            "--user-data-dir=/private/tmp/lab/data",
            "--proxy-server=http://127.0.0.1:49152",
            "--proxy-bypass-list=<-loopback>",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "--disable-features=MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled",
            "--disable-crashpad-for-testing",
            "--use-mock-keychain",
            "--disable-frame-rate-limit",
            "--no-sandbox",
            "about:blank",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        assert_eq!(flags, expected);
    }

    #[test]
    fn linux_flags_omit_macos_flags_and_honour_engine_sandbox_choice() {
        let enabled = launch_flags(
            proxy(),
            Path::new("/scratch/data"),
            HostPlatform::Linux,
            EngineSandbox::Enabled,
        );
        assert!(!enabled.contains(&OsString::from("--disable-crashpad-for-testing")));
        assert!(!enabled.contains(&OsString::from("--use-mock-keychain")));
        assert!(!enabled.contains(&OsString::from("--disable-frame-rate-limit")));
        assert!(!enabled.contains(&OsString::from("--no-sandbox")));
        assert_eq!(enabled.last(), Some(&OsString::from(INITIAL_URL)));

        let disabled = launch_flags(
            proxy(),
            Path::new("/scratch/data"),
            HostPlatform::Linux,
            EngineSandbox::Disabled,
        );
        assert!(!disabled.contains(&OsString::from("--disable-crashpad-for-testing")));
        assert!(disabled.contains(&OsString::from("--no-sandbox")));
        assert_eq!(disabled.last(), Some(&OsString::from(INITIAL_URL)));
    }
}
