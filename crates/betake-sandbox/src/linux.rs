mod check;
mod seccomp;
mod values;

use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;

pub use check::{Unavailable, read_start_check, start_check};
pub use seccomp::{Architecture, filter};
pub use values::{
    HostRoots, PathRefused, ProxySocket, ReadOnlySource, SandboxPath, ScratchDirectory,
};

use crate::SandboxedCommand;

pub const SHELL: &str = "/bin/sh";
pub const PROXY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 3128);
pub const SCRATCH: &str = "/scratch";

const OPEN_THE_FILTER_THEN_RUN: &str = r#"exec 9<"$1" && shift && exec "$@""#;
const SHELL_NAME: &str = "betake-lab-sandbox";
const WALLS: [&str; 15] = [
    "--unshare-user",
    "--unshare-pid",
    "--unshare-net",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-cgroup",
    "--hostname",
    "betake-lab",
    "--die-with-parent",
    "--new-session",
    "--cap-drop",
    "ALL",
    "--clearenv",
    "--seccomp",
    "9",
];
const EMPTY_ROOT: [&str; 8] = [
    "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/run",
];
const PROXY_SOCKET: &str = "/run/proxy.sock";
const FONTS: &str = "/etc/fonts";

fn behind_the_walls(
    launcher: &SandboxPath,
    filter: &SandboxPath,
    inside: Vec<OsString>,
) -> SandboxedCommand {
    let mut arguments = vec![
        OsString::from("-c"),
        OsString::from(OPEN_THE_FILTER_THEN_RUN),
        OsString::from(SHELL_NAME),
        filter.as_os_str().to_owned(),
        launcher.as_os_str().to_owned(),
    ];
    arguments.extend(WALLS.map(OsString::from));
    arguments.extend(inside);
    SandboxedCommand::new(SHELL, arguments)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabSandbox {
    pub launcher: SandboxPath,
    pub filter: SandboxPath,
    pub init: SandboxPath,
    pub adapter: SandboxPath,
    pub adapter_arguments: Vec<OsString>,
    pub environment: Vec<(OsString, OsString)>,
    pub engine_directory: ReadOnlySource,
    pub readable: Vec<ReadOnlySource>,
    pub fonts: Option<ReadOnlySource>,
    pub scratch: ScratchDirectory,
    pub proxy_socket: ProxySocket,
}

impl LabSandbox {
    pub fn command(&self) -> SandboxedCommand {
        let mut inside = EMPTY_ROOT.map(OsString::from).to_vec();
        let mut bind = |kind: &str, outside: &Path, inside_at: &Path| {
            inside.extend([OsString::from(kind), outside.into(), inside_at.into()]);
        };
        for source in std::iter::once(&self.engine_directory).chain(&self.readable) {
            bind("--ro-bind", source.outside(), source.inside());
        }
        if let Some(fonts) = &self.fonts {
            bind("--ro-bind", fonts.outside(), Path::new(FONTS));
        }
        bind("--bind", self.scratch.outside(), Path::new(SCRATCH));
        bind(
            "--ro-bind",
            self.proxy_socket.outside(),
            Path::new(PROXY_SOCKET),
        );
        for (name, value) in &self.environment {
            inside.extend([OsString::from("--setenv"), name.clone(), value.clone()]);
        }
        inside.extend(["--chdir", SCRATCH, "--"].map(OsString::from));
        inside.push(self.init.as_os_str().to_owned());
        inside.extend([
            OsString::from("--relay"),
            OsString::from(PROXY.to_string()),
            OsString::from(PROXY_SOCKET),
            OsString::from("--"),
        ]);
        inside.push(self.adapter.as_os_str().to_owned());
        inside.extend(self.adapter_arguments.iter().cloned());
        behind_the_walls(&self.launcher, &self.filter, inside)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{
        LabSandbox, PROXY, ProxySocket, ReadOnlySource, SCRATCH, SandboxPath, ScratchDirectory,
    };

    fn path(text: &str) -> SandboxPath {
        SandboxPath::new(text).unwrap()
    }

    fn source(text: &str) -> ReadOnlySource {
        ReadOnlySource::unchecked(text)
    }

    fn chrome() -> LabSandbox {
        LabSandbox {
            launcher: path("/nix/store/bubblewrap/bin/bwrap"),
            filter: path("/run/user/1000/betake/lab/filter"),
            init: path("/nix/store/betake/bin/betake-lab-init"),
            adapter: path("/nix/store/betake/bin/betake-chrome-adapter"),
            adapter_arguments: vec![OsString::from("--engine"), OsString::from("chrome")],
            environment: vec![(OsString::from("HOME"), OsString::from(SCRATCH))],
            engine_directory: source("/nix/store/chrome-for-testing"),
            readable: vec![source("/nix/store/betake"), source("/nix/store/glibc")],
            fonts: Some(source("/nix/store/fonts-conf")),
            scratch: ScratchDirectory::unchecked("/tmp/betake-lab-1/scratch"),
            proxy_socket: ProxySocket::unchecked("/tmp/betake-lab-1/proxy.sock"),
        }
    }

    #[test]
    fn the_command_for_a_fixed_sandbox_is_pinned() {
        let command = chrome().command();
        assert_eq!(command.program().to_str(), Some("/bin/sh"));
        assert_eq!(
            command.arguments(),
            [
                "-c",
                r#"exec 9<"$1" && shift && exec "$@""#,
                "betake-lab-sandbox",
                "/run/user/1000/betake/lab/filter",
                "/nix/store/bubblewrap/bin/bwrap",
                "--unshare-user",
                "--unshare-pid",
                "--unshare-net",
                "--unshare-ipc",
                "--unshare-uts",
                "--unshare-cgroup",
                "--hostname",
                "betake-lab",
                "--die-with-parent",
                "--new-session",
                "--cap-drop",
                "ALL",
                "--clearenv",
                "--seccomp",
                "9",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--dir",
                "/run",
                "--ro-bind",
                "/nix/store/chrome-for-testing",
                "/nix/store/chrome-for-testing",
                "--ro-bind",
                "/nix/store/betake",
                "/nix/store/betake",
                "--ro-bind",
                "/nix/store/glibc",
                "/nix/store/glibc",
                "--ro-bind",
                "/nix/store/fonts-conf",
                "/etc/fonts",
                "--bind",
                "/tmp/betake-lab-1/scratch",
                "/scratch",
                "--ro-bind",
                "/tmp/betake-lab-1/proxy.sock",
                "/run/proxy.sock",
                "--setenv",
                "HOME",
                "/scratch",
                "--chdir",
                "/scratch",
                "--",
                "/nix/store/betake/bin/betake-lab-init",
                "--relay",
                "127.0.0.1:3128",
                "/run/proxy.sock",
                "--",
                "/nix/store/betake/bin/betake-chrome-adapter",
                "--engine",
                "chrome",
            ]
        );
        assert_eq!(PROXY.to_string(), "127.0.0.1:3128");
    }

    #[test]
    fn only_the_scratch_directory_is_bound_writable() {
        let mut sandbox = chrome();
        sandbox.fonts = None;
        sandbox.readable = Vec::new();
        sandbox.environment = Vec::new();
        let command = sandbox.command();
        let arguments = command.arguments();
        let binds: Vec<(&OsString, &OsString)> = arguments
            .windows(3)
            .filter(|window| window[0] == "--bind")
            .map(|window| (&window[1], &window[2]))
            .collect();
        assert_eq!(
            binds,
            [(
                &OsString::from("/tmp/betake-lab-1/scratch"),
                &OsString::from("/scratch")
            )]
        );
        assert!(!arguments.iter().any(|argument| argument == "--setenv"));
        assert!(!arguments.iter().any(|argument| argument == "/etc/fonts"));
    }
}
