mod check;
mod seccomp;
mod values;

use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsFd, BorrowedFd, RawFd};
use std::path::Path;

pub use check::{Unavailable, read_start_check, start_check};
pub use seccomp::{Architecture, filter};
pub use values::{
    HostRoots, PathRefused, ProxySocket, ReadOnlySource, SandboxPath, ScratchDirectory,
    SeccompFilter,
};

use crate::{Descriptor, SandboxedCommand};

pub const PROXY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 3128);
pub const SCRATCH: &str = "/scratch";

const WALLS: [&str; 13] = [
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
];
const SECCOMP: &str = "--seccomp";
const FILTER_DESCRIPTOR: RawFd = 9;
const EMPTY_ROOT: [&str; 8] = [
    "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/run",
];
const PROXY_SOCKET: &str = "/run/proxy.sock";
const FONTS: &str = "/etc/fonts";
const READ_ONLY_MOUNT: &str = "--ro-bind-fd";
const WRITABLE_MOUNT: &str = "--bind-fd";
const FIRST_MOUNT_DESCRIPTOR: RawFd = 10;

fn behind_the_walls<'a>(
    launcher: &SandboxPath,
    filter: &'a SeccompFilter,
    inside: Vec<OsString>,
    mounts: Vec<(RawFd, BorrowedFd<'a>)>,
) -> SandboxedCommand<'a> {
    let mut arguments: Vec<OsString> = WALLS.map(OsString::from).to_vec();
    arguments.extend([
        OsString::from(SECCOMP),
        OsString::from(FILTER_DESCRIPTOR.to_string()),
    ]);
    arguments.extend(inside);
    let descriptors =
        std::iter::once((FILTER_DESCRIPTOR, Descriptor::ReadFromStart(filter.as_fd())))
            .chain(
                mounts
                    .into_iter()
                    .map(|(number, mount)| (number, Descriptor::Shared(mount))),
            )
            .collect();
    SandboxedCommand::with_descriptors(launcher.as_path(), arguments, descriptors)
}

#[derive(Debug)]
pub struct LabSandbox {
    pub launcher: SandboxPath,
    pub filter: SeccompFilter,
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
    pub fn command(&self) -> SandboxedCommand<'_> {
        let read_only = std::iter::once(&self.engine_directory)
            .chain(&self.readable)
            .map(|source| (READ_ONLY_MOUNT, source.as_fd(), source.inside()))
            .chain(
                self.fonts
                    .iter()
                    .map(|fonts| (READ_ONLY_MOUNT, fonts.as_fd(), Path::new(FONTS))),
            );
        let mounts = read_only.chain([
            (WRITABLE_MOUNT, self.scratch.as_fd(), Path::new(SCRATCH)),
            (
                READ_ONLY_MOUNT,
                self.proxy_socket.as_fd(),
                Path::new(PROXY_SOCKET),
            ),
        ]);
        let mut inside = EMPTY_ROOT.map(OsString::from).to_vec();
        let mut descriptors = Vec::new();
        for ((kind, source, inside_at), number) in mounts.zip(FIRST_MOUNT_DESCRIPTOR..) {
            inside.extend([
                OsString::from(kind),
                OsString::from(number.to_string()),
                inside_at.into(),
            ]);
            descriptors.push((number, source));
        }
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
        behind_the_walls(&self.launcher, &self.filter, inside, descriptors)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::fd::{AsFd, AsRawFd, RawFd};

    use crate::Descriptor;

    use super::{
        LabSandbox, PROXY, ProxySocket, ReadOnlySource, SCRATCH, SandboxPath, ScratchDirectory,
        SeccompFilter,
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
            filter: SeccompFilter::unchecked(),
            init: path("/nix/store/betake/bin/betake-lab-init"),
            adapter: path("/nix/store/betake/bin/betake-chrome-adapter"),
            adapter_arguments: vec![OsString::from("--engine"), OsString::from("chrome")],
            environment: vec![(OsString::from("HOME"), OsString::from(SCRATCH))],
            engine_directory: source("/nix/store/chrome-for-testing"),
            readable: vec![source("/nix/store/betake"), source("/nix/store/glibc")],
            fonts: Some(source("/nix/store/fonts-conf")),
            scratch: ScratchDirectory::unchecked(),
            proxy_socket: ProxySocket::unchecked(),
        }
    }

    #[test]
    fn the_command_for_a_fixed_sandbox_is_pinned() {
        let sandbox = chrome();
        let command = sandbox.command();
        assert_eq!(
            command.program().to_str(),
            Some("/nix/store/bubblewrap/bin/bwrap")
        );
        assert_eq!(
            command.arguments(),
            [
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
                "--ro-bind-fd",
                "10",
                "/nix/store/chrome-for-testing",
                "--ro-bind-fd",
                "11",
                "/nix/store/betake",
                "--ro-bind-fd",
                "12",
                "/nix/store/glibc",
                "--ro-bind-fd",
                "13",
                "/etc/fonts",
                "--bind-fd",
                "14",
                "/scratch",
                "--ro-bind-fd",
                "15",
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
    fn every_mount_is_the_descriptor_of_its_checked_source() {
        let sandbox = chrome();
        let command = sandbox.command();
        let raw = |source: &dyn AsFd| source.as_fd().as_raw_fd();
        let fonts = sandbox.fonts.as_ref().unwrap();
        let sources = [
            raw(&sandbox.filter),
            raw(&sandbox.engine_directory),
            raw(&sandbox.readable[0]),
            raw(&sandbox.readable[1]),
            raw(fonts),
            raw(&sandbox.scratch),
            raw(&sandbox.proxy_socket),
        ];
        let mapped: Vec<(RawFd, RawFd)> = command
            .descriptors()
            .iter()
            .map(|(child, parent)| (*child, parent.as_fd().as_raw_fd()))
            .collect();
        assert_eq!(mapped, (9..).zip(sources).collect::<Vec<_>>());
        assert!(matches!(
            command.descriptors()[0].1,
            Descriptor::ReadFromStart(_)
        ));
        assert!(
            command.descriptors()[1..]
                .iter()
                .all(|(_, mount)| matches!(mount, Descriptor::Shared(_)))
        );
        let named: Vec<String> = command
            .arguments()
            .windows(2)
            .filter(|window| {
                ["--seccomp", "--ro-bind-fd", "--bind-fd"].contains(&window[0].to_str().unwrap())
            })
            .map(|window| window[1].to_string_lossy().into_owned())
            .collect();
        let children: Vec<String> = mapped.iter().map(|(child, _)| child.to_string()).collect();
        assert_eq!(named, children);
        assert!(
            !command
                .arguments()
                .iter()
                .any(|argument| argument == "--bind" || argument == "--ro-bind")
        );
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
            .filter(|window| window[0] == "--bind-fd")
            .map(|window| (&window[1], &window[2]))
            .collect();
        assert_eq!(
            binds,
            [(&OsString::from("11"), &OsString::from("/scratch"))]
        );
        assert!(!arguments.iter().any(|argument| argument == "--setenv"));
        assert!(!arguments.iter().any(|argument| argument == "/etc/fonts"));
    }
}
