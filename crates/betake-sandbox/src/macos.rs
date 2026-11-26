mod check;
mod profile;
mod values;

use std::ffi::OsString;

pub use check::{Unavailable, read_start_check, start_check};
pub use values::{
    LoopbackProxy, MachService, PathRefused, ProxyRefused, SandboxPath, ServiceRefused,
};

use crate::SandboxedCommand;

pub const LAUNCHER: &str = "/usr/bin/sandbox-exec";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyPortOnOtherAddresses {
    #[default]
    MustBeDenied,
    AcceptedOpen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabSandbox {
    pub adapter: SandboxPath,
    pub adapter_arguments: Vec<OsString>,
    pub engine_directory: SandboxPath,
    pub readable: Vec<SandboxPath>,
    pub scratch: SandboxPath,
    pub proxy: LoopbackProxy,
    pub services: Vec<MachService>,
    pub proxy_port_on_other_addresses: ProxyPortOnOtherAddresses,
}

impl LabSandbox {
    pub fn profile(&self) -> String {
        profile::text(self)
    }

    pub fn command(&self) -> Result<SandboxedCommand, Unavailable> {
        match self.proxy_port_on_other_addresses {
            ProxyPortOnOtherAddresses::MustBeDenied => {
                return Err(Unavailable::ProxyPortOpenOnOtherAddresses);
            }
            ProxyPortOnOtherAddresses::AcceptedOpen => {}
        }
        let mut arguments = vec![
            OsString::from("-p"),
            OsString::from(self.profile()),
            OsString::from(self.adapter.as_str()),
        ];
        arguments.extend(self.adapter_arguments.iter().cloned());
        Ok(SandboxedCommand::new(LAUNCHER, arguments))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::net::{Ipv4Addr, SocketAddrV4};

    use super::{
        LAUNCHER, LabSandbox, LoopbackProxy, MachService, ProxyPortOnOtherAddresses, SandboxPath,
        Unavailable,
    };

    fn path(text: &str) -> SandboxPath {
        SandboxPath::unresolved(text).unwrap()
    }

    fn chrome() -> LabSandbox {
        LabSandbox {
            adapter: path("/nix/store/adapter/bin/betake-chrome-adapter"),
            adapter_arguments: vec![OsString::from("--engine"), OsString::from("chrome")],
            engine_directory: path("/nix/store/chrome-for-testing"),
            readable: vec![path("/nix/store/adapter"), path("/nix/store/libiconv")],
            scratch: path("/private/var/run/betake/lab/1"),
            proxy: LoopbackProxy::at(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 49152)).unwrap(),
            services: Vec::new(),
            proxy_port_on_other_addresses: ProxyPortOnOtherAddresses::AcceptedOpen,
        }
    }

    const CHROME_PROFILE: &str = r#"(version 1)
(deny default)
(allow process-fork)
(allow process-exec
  (subpath "/nix/store/chrome-for-testing")
  (literal "/nix/store/adapter/bin/betake-chrome-adapter")
  (literal "/bin/sh")
  (literal "/bin/bash"))
(allow signal (target same-sandbox))
(allow file-read-metadata)
(allow file-read-data (literal "/"))
(allow file-read*
  (subpath "/System/Library")
  (subpath "/usr/lib")
  (subpath "/usr/share")
  (subpath "/Library/Fonts")
  (subpath "/private/var/db/timezone")
  (subpath "/nix/store/chrome-for-testing")
  (subpath "/nix/store/adapter")
  (subpath "/nix/store/libiconv"))
(allow file-read* file-write* (subpath "/private/var/run/betake/lab/1"))
(allow file-read* file-write-data (literal "/dev/null") (literal "/dev/urandom"))
(allow sysctl-read)
(allow network-outbound (remote tcp4 "localhost:49152"))
"#;

    #[test]
    fn the_profile_for_a_fixed_sandbox_is_pinned() {
        assert_eq!(chrome().profile(), CHROME_PROFILE);
    }

    #[test]
    fn listed_services_are_the_only_mach_lookups() {
        let mut sandbox = chrome();
        sandbox.services = vec![
            MachService::unreviewed("com.apple.fonts"),
            MachService::unreviewed("com.apple.windowserver.active"),
        ];
        let expected = format!(
            "{CHROME_PROFILE}(allow mach-lookup\n  (global-name \"com.apple.fonts\")\n  (global-name \"com.apple.windowserver.active\"))\n"
        );
        assert_eq!(sandbox.profile(), expected);
    }

    #[test]
    fn the_command_runs_the_adapter_under_the_launcher_with_the_profile() {
        let command = chrome().command().unwrap();
        assert_eq!(command.program().to_str(), Some(LAUNCHER));
        assert_eq!(
            command.arguments(),
            [
                OsString::from("-p"),
                OsString::from(CHROME_PROFILE),
                OsString::from("/nix/store/adapter/bin/betake-chrome-adapter"),
                OsString::from("--engine"),
                OsString::from("chrome"),
            ]
        );
    }

    #[test]
    fn by_default_the_sandbox_refuses_to_start_in_one_line() {
        let sandbox = LabSandbox {
            proxy_port_on_other_addresses: ProxyPortOnOtherAddresses::default(),
            ..chrome()
        };
        let refused = sandbox.command();
        assert_eq!(refused, Err(Unavailable::ProxyPortOpenOnOtherAddresses));
        let line = refused.unwrap_err().to_string();
        assert_eq!(line.lines().count(), 1);
        assert!(
            line.ends_with("use ProxyPortOnOtherAddresses::AcceptedOpen if the user accepts that")
        );
    }
}
