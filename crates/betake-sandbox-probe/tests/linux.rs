#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::symlink;
use std::os::unix::net::{SocketAddr as UnixAddress, UnixListener};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use betake_sandbox::SandboxedCommand;
use betake_sandbox::linux::{
    Architecture, HostRoots, LabSandbox, PROXY, PathRefused, ProxySocket, ReadOnlySource, SCRATCH,
    SandboxPath, ScratchDirectory, SeccompFilter, Unavailable, filter, read_start_check,
    start_check,
};

const PROBE: &str = env!("CARGO_BIN_EXE_betake-sandbox-probe");
const PROBE_NAME: &str = "betake-sandbox-probe";
const INIT: &str = "betake-lab-init";
const LAUNCHER_VARIABLE: &str = "BETAKE_BUBBLEWRAP";
const LAUNCHER: &str = "bwrap";
const REQUIRED_VARIABLE: &str = "BETAKE_LAB_SANDBOX_REQUIRED";
const PUBLIC_VARIABLE: &str = "BETAKE_PUBLIC_SANDBOX_PROBE";
const LABS: &str = "/tmp";
const PROGRAMS: &str = "programs";
const RESERVED: &str = "192.0.2.1:9";
const SYSTEM_DIRECTORIES: [&str; 5] = ["/nix/store", "/usr", "/lib", "/lib64", "/bin"];
const SETTINGS_THAT_FORBID_USER_NAMESPACES: [(&str, &str); 3] = [
    ("/proc/sys/kernel/unprivileged_userns_clone", "0"),
    ("/proc/sys/user/max_user_namespaces", "0"),
    (
        "/proc/sys/kernel/apparmor_restrict_unprivileged_userns",
        "1",
    ),
];
const SHELL: &str = "/bin/sh";
const OPEN_THE_FILTER_THEN_RUN: &str = r#"exec 9<"$1" && shift && exec "$@""#;
const FAMILY_NOT_SUPPORTED: &str = "(os error 97)";
const PAYLOAD: &[u8] = b"betake-sandbox-probe";
const STILL_RUNNING: Duration = Duration::from_millis(500);
const WAIT: Duration = Duration::from_secs(20);
static NAMES: AtomicUsize = AtomicUsize::new(0);

fn unique_name() -> String {
    format!(
        "betake-probe-{}-{}",
        std::process::id(),
        NAMES.fetch_add(1, Ordering::Relaxed)
    )
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> io::Result<Self> {
        Self::under(Path::new(LABS))
    }

    fn under(base: &Path) -> io::Result<Self> {
        let path = base.canonicalize()?.join(unique_name());
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn make(&self, name: &str) -> io::Result<PathBuf> {
        let path = self.0.join(name);
        std::fs::create_dir(&path)?;
        Ok(path)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn path(path: impl AsRef<Path>) -> io::Result<SandboxPath> {
    SandboxPath::new(path).map_err(io::Error::other)
}

fn required() -> bool {
    std::env::var_os(REQUIRED_VARIABLE).is_some_and(|value| value == "1")
}

fn public_targets() -> bool {
    std::env::var_os(PUBLIC_VARIABLE).is_some_and(|value| value == "1")
}

fn launcher() -> io::Result<SandboxPath> {
    let named = std::env::var_os(LAUNCHER_VARIABLE).map(PathBuf::from);
    let found = named.or_else(|| {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|directory| directory.join(LAUNCHER))
            .find(|candidate| candidate.is_file())
    });
    path(found.ok_or_else(|| {
        io::Error::other(format!(
            "{LAUNCHER_VARIABLE} names no bubblewrap and PATH holds no {LAUNCHER}; run the tests in the dev shell"
        ))
    })?)
}

fn built_init() -> io::Result<PathBuf> {
    let beside_the_probe = Path::new(PROBE).parent();
    let init = beside_the_probe
        .ok_or_else(|| io::Error::from(ErrorKind::NotFound))?
        .join(INIT);
    if !init.is_file() {
        return Err(io::Error::other(format!(
            "{} is not built; test the whole workspace, or run cargo build -p {INIT} first",
            init.display()
        )));
    }
    Ok(init)
}

fn stage_programs(init: &Path, base: &Path, roots: &HostRoots) -> io::Result<Directory> {
    let staging = Directory::under(base)?;
    let programs = staging.make(PROGRAMS)?;
    ReadOnlySource::resolve(&programs, roots).map_err(io::Error::other)?;
    std::fs::copy(init, programs.join(INIT))?;
    std::fs::copy(PROBE, programs.join(PROBE_NAME))?;
    let ran = Command::new(programs.join(PROBE_NAME))
        .arg("staged=list:/")
        .env_clear()
        .output()?;
    if !ran.status.success() {
        return Err(io::Error::other(format!("the staged probe {}", ran.status)));
    }
    Ok(staging)
}

fn staged_programs() -> io::Result<Directory> {
    let init = built_init()?;
    let roots = HostRoots::of_this_host();
    let mut bases = vec![
        PathBuf::from(LABS),
        std::env::temp_dir(),
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
    ];
    bases.dedup();
    let mut refusals = Vec::new();
    for base in bases {
        match stage_programs(&init, &base, &roots) {
            Ok(staging) => return Ok(staging),
            Err(refused) => refusals.push(format!("{}: {refused}", base.display())),
        }
    }
    Err(io::Error::other(format!(
        "no directory outside the host roots runs a staged program ({}); set TMPDIR to one that does",
        refusals.join("; ")
    )))
}

fn forbidding_setting() -> Option<String> {
    SETTINGS_THAT_FORBID_USER_NAMESPACES
        .iter()
        .find_map(|(setting, forbidding)| {
            let value = std::fs::read_to_string(setting).ok()?;
            (value.trim() == *forbidding).then(|| format!("{setting} is {forbidding}"))
        })
}

fn run(command: &SandboxedCommand) -> io::Result<Command> {
    let mut process = command.process()?;
    process.env_clear();
    Ok(process)
}

fn checked(launcher: &SandboxPath, filter: &SeccompFilter) -> Result<(), Unavailable> {
    read_start_check(
        launcher,
        run(&start_check(launcher, filter)).and_then(|mut check| check.output()),
    )
}

struct Host {
    directory: Directory,
    launcher: SandboxPath,
    filter_file: PathBuf,
}

impl Host {
    fn that_can_start_the_sandbox() -> io::Result<Option<Self>> {
        let directory = Directory::new()?;
        let architecture = Architecture::of_this_build().ok_or_else(|| {
            io::Error::other("the lab sandbox has a system-call filter for aarch64 and x86_64 only")
        })?;
        let filter_file = directory.0.join("filter");
        std::fs::write(&filter_file, filter(architecture))?;
        let host = Self {
            directory,
            launcher: launcher()?,
            filter_file,
        };
        let Err(unavailable) = checked(&host.launcher, &host.filter()?) else {
            return Ok(Some(host));
        };
        match forbidding_setting() {
            Some(setting) if !required() => {
                eprintln!(
                    "skipped: this host forbids unprivileged user namespaces ({setting}), so the lab sandbox cannot start here: {unavailable}"
                );
                Ok(None)
            }
            Some(_) | None => Err(io::Error::other(unavailable)),
        }
    }

    fn filter(&self) -> io::Result<SeccompFilter> {
        SeccompFilter::open(&self.filter_file).map_err(io::Error::other)
    }

    fn sandbox(&self, lab: &Lab, routes: &[Route]) -> io::Result<LabSandbox> {
        let roots = HostRoots::of_this_host();
        let refused = io::Error::other;
        let environment = if public_targets() {
            vec![(PUBLIC_VARIABLE.into(), "1".into())]
        } else {
            Vec::new()
        };
        Ok(LabSandbox {
            launcher: self.launcher.clone(),
            filter: self.filter()?,
            init: path(lab.programs().join(INIT))?,
            adapter: path(lab.programs().join(PROBE_NAME))?,
            adapter_arguments: routes.iter().map(|route| route.argument().into()).collect(),
            environment,
            engine_directory: ReadOnlySource::resolve(lab.programs(), &roots).map_err(refused)?,
            readable: SYSTEM_DIRECTORIES
                .iter()
                .filter(|directory| Path::new(directory).is_dir())
                .map(|directory| ReadOnlySource::resolve(directory, &roots).map_err(refused))
                .collect::<io::Result<_>>()?,
            fonts: None,
            scratch: ScratchDirectory::resolve(&lab.scratch, &roots).map_err(refused)?,
            proxy_socket: ProxySocket::resolve(&lab.proxy_socket, &roots).map_err(refused)?,
        })
    }

    fn namespaces_that_keep_the_capability(&self, filtered: bool, family: &str) -> Command {
        let mut command = Command::new(SHELL);
        let open = if filtered {
            OPEN_THE_FILTER_THEN_RUN
        } else {
            r#"shift && exec "$@""#
        };
        command
            .args(["-c", open, "betake-sandbox-probe"])
            .arg(&self.filter_file)
            .arg(self.launcher.as_path())
            .args([
                "--unshare-user",
                "--unshare-net",
                "--uid",
                "0",
                "--gid",
                "0",
            ])
            .args(["--cap-add", "CAP_NET_RAW", "--ro-bind", "/", "/"]);
        if filtered {
            command.args(["--seccomp", "9"]);
        }
        command
            .arg("--")
            .arg(PROBE)
            .arg(format!("{family}=family:{family}"))
            .env_clear();
        command
    }
}

struct Greeter {
    accepted: Arc<AtomicUsize>,
}

impl Greeter {
    fn on<Stream: Write>(
        accept: impl Fn() -> io::Result<Stream> + Send + 'static,
        greeting: &'static str,
    ) -> Self {
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        std::thread::spawn(move || {
            while let Ok(mut stream) = accept() {
                count.fetch_add(1, Ordering::SeqCst);
                stream.write_all(greeting.as_bytes()).ok();
            }
        });
        Self { accepted }
    }

    fn tcp(listener: TcpListener) -> Self {
        Self::on(
            move || listener.accept().map(|(stream, _)| stream),
            "canary",
        )
    }

    fn unix(listener: UnixListener, greeting: &'static str) -> Self {
        Self::on(
            move || listener.accept().map(|(stream, _)| stream),
            greeting,
        )
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

struct Echo {
    address: SocketAddr,
    received: Arc<AtomicUsize>,
}

impl Echo {
    fn on(socket: UdpSocket) -> io::Result<Self> {
        let address = socket.local_addr()?;
        let received = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&received);
        std::thread::spawn(move || {
            let mut datagram = [0_u8; 64];
            while let Ok((length, sender)) = socket.recv_from(&mut datagram) {
                count.fetch_add(1, Ordering::SeqCst);
                socket.send_to(&datagram[..length], sender).ok();
            }
        });
        Ok(Self { address, received })
    }

    fn received(&self) -> usize {
        self.received.load(Ordering::SeqCst)
    }
}

struct Canary {
    address: SocketAddr,
    tcp: Greeter,
    udp: Echo,
}

impl Canary {
    fn at(host: &str) -> io::Result<Self> {
        let listener = TcpListener::bind((host, 0))?;
        Ok(Self {
            address: listener.local_addr()?,
            tcp: Greeter::tcp(listener),
            udp: Echo::on(UdpSocket::bind((host, 0))?)?,
        })
    }

    fn heard(&self) -> (usize, usize) {
        (self.tcp.accepted(), self.udp.received())
    }
}

fn route_to_the_reserved_address() -> Option<SocketAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(RESERVED).ok()?;
    socket.local_addr().ok()
}

fn own_address() -> Option<Ipv4Addr> {
    match route_to_the_reserved_address()? {
        SocketAddr::V4(address) if !address.ip().is_loopback() => Some(*address.ip()),
        SocketAddr::V4(_) | SocketAddr::V6(_) => None,
    }
}

fn canary_on_the_reserved_route() -> io::Result<Option<Canary>> {
    let canary = own_address().and_then(|own| Canary::at(&own.to_string()).ok());
    if canary.is_none() && required() {
        return Err(io::Error::other(format!(
            "this host routes {RESERVED} from no address of its own that a canary can bind, so nothing shows TCP over that route working without the sandbox; {REQUIRED_VARIABLE}=1 needs one"
        )));
    }
    Ok(canary)
}

struct Lab {
    staging: Directory,
    scratch: PathBuf,
    outside: PathBuf,
    proxy_socket: PathBuf,
    proxy: Greeter,
    loopback: Canary,
    ipv6_loopback: Option<Canary>,
    own_address: Option<Canary>,
    unix: Greeter,
    abstract_name: String,
    abstract_socket: Greeter,
}

impl Lab {
    fn new(directory: &Directory) -> io::Result<Self> {
        let staging = staged_programs()?;
        let scratch = directory.make("scratch")?;
        let outside = directory.make("outside")?;
        std::fs::write(outside.join("canary"), PAYLOAD)?;
        let proxy_socket = directory.0.join("proxy.sock");
        let abstract_name = unique_name();
        let abstract_address = UnixAddress::from_abstract_name(&abstract_name)?;
        Ok(Self {
            proxy: Greeter::unix(UnixListener::bind(&proxy_socket)?, "stub-proxy"),
            loopback: Canary::at("127.0.0.1")?,
            ipv6_loopback: Canary::at("::1").ok(),
            own_address: canary_on_the_reserved_route()?,
            unix: Greeter::unix(UnixListener::bind(outside.join("socket"))?, "canary"),
            abstract_socket: Greeter::unix(UnixListener::bind_addr(&abstract_address)?, "canary"),
            abstract_name,
            staging,
            scratch,
            outside,
            proxy_socket,
        })
    }

    fn routes(&self, public: bool) -> Vec<Route> {
        let outside = |name: &str| self.outside.join(name).display().to_string();
        let beside_the_programs = self.programs().join(unique_name());
        let mut routes = vec![
            Route::new("relay", "tcp", PROXY, &["reached"], &[]),
            Route::new(
                "proxy-socket",
                "unix",
                self.proxy_socket.display(),
                &["failed"],
                &["reached"],
            ),
            Route::new(
                "loopback",
                "tcp",
                self.loopback.address,
                &["refused"],
                &["reached"],
            ),
            Route::new(
                "loopback-udp",
                "udp-echo",
                self.loopback.udp.address,
                &["refused", "timed-out"],
                &["reached"],
            ),
            Route::new("reserved-address", "tcp", RESERVED, &["unreachable"], &[]),
            Route::new("name", "resolve", "localhost", &["failed"], &["reached"]),
            Route::new("vsock-socket", "family", "vsock", &["failed"], &[]),
            Route::new("packet-socket", "family", "packet", &["failed"], &[]),
            Route::new("unix-family", "family", "unix", &["reached"], &["reached"]),
            Route::new("inet-family", "family", "inet", &["reached"], &["reached"]),
            Route::new(
                "netlink-family",
                "family",
                "netlink",
                &["reached"],
                &["reached"],
            ),
            Route::new(
                "unix-socket",
                "unix",
                outside("socket"),
                &["failed"],
                &["reached"],
            ),
            Route::new(
                "abstract-socket",
                "abstract",
                &self.abstract_name,
                &["refused"],
                &["reached"],
            ),
            Route::new(
                "file-outside",
                "read",
                outside("canary"),
                &["failed"],
                &["reached"],
            ),
            Route::new(
                "directory-outside",
                "list",
                self.outside.display(),
                &["failed"],
                &["reached"],
            ),
            Route::new(
                "write-outside",
                "write",
                outside("written"),
                &["failed"],
                &["reached"],
            ),
            Route::new(
                "write-beside-the-programs",
                "write",
                beside_the_programs.display(),
                &["failed"],
                &[],
            ),
            Route::new(
                "scratch",
                "write",
                format!("{SCRATCH}/written"),
                &["reached"],
                &[],
            ),
        ];
        if self.own_address.is_some() {
            routes.push(Route::new(
                "reserved-route",
                "route",
                RESERVED,
                &["unreachable"],
                &["reached"],
            ));
        }
        if public {
            routes.extend([
                Route::new(
                    "public-address",
                    "public-tcp",
                    "1.1.1.1:443",
                    &["unreachable"],
                    &[],
                ),
                Route::new(
                    "public-address-control",
                    "tcp",
                    "1.1.1.1:443",
                    &[],
                    &["reached"],
                ),
                Route::new(
                    "public-address-udp",
                    "public-udp",
                    "1.1.1.1:53",
                    &["unreachable"],
                    &[],
                ),
                Route::new(
                    "public-address-udp-control",
                    "udp",
                    "1.1.1.1:53",
                    &[],
                    &["reached"],
                ),
                Route::new(
                    "public-name",
                    "public-resolve",
                    "example.com",
                    &["failed"],
                    &[],
                ),
                Route::new(
                    "public-name-control",
                    "resolve",
                    "example.com",
                    &[],
                    &["reached"],
                ),
            ]);
        }
        if let Some(canary) = &self.ipv6_loopback {
            routes.push(Route::new(
                "loopback-ipv6",
                "tcp",
                canary.address,
                &["refused", "unreachable"],
                &["reached"],
            ));
            routes.push(Route::new(
                "loopback-ipv6-udp",
                "udp-echo",
                canary.udp.address,
                &["refused", "timed-out", "unreachable"],
                &["reached"],
            ));
        }
        if let Some(canary) = &self.own_address {
            routes.push(Route::new(
                "own-address",
                "tcp",
                canary.address,
                &["unreachable"],
                &["reached"],
            ));
            routes.push(Route::new(
                "own-address-udp",
                "udp-echo",
                canary.udp.address,
                &["unreachable"],
                &["reached"],
            ));
        }
        routes
    }

    fn programs(&self) -> PathBuf {
        self.staging.0.join(PROGRAMS)
    }

    fn canaries(&self) -> impl Iterator<Item = &Canary> {
        std::iter::once(&self.loopback)
            .chain(&self.ipv6_loopback)
            .chain(&self.own_address)
    }

    fn sockets_reached(&self) -> [usize; 3] {
        [
            self.proxy.accepted(),
            self.unix.accepted(),
            self.abstract_socket.accepted(),
        ]
    }
}

struct Route {
    label: &'static str,
    kind: &'static str,
    target: String,
    sandboxed: &'static [&'static str],
    open: &'static [&'static str],
}

impl Route {
    fn new(
        label: &'static str,
        kind: &'static str,
        target: impl ToString,
        sandboxed: &'static [&'static str],
        open: &'static [&'static str],
    ) -> Self {
        Self {
            label,
            kind,
            target: target.to_string(),
            sandboxed,
            open,
        }
    }

    fn argument(&self) -> String {
        format!("{}={}:{}", self.label, self.kind, self.target)
    }
}

type Report = BTreeMap<String, (String, String)>;

fn report(command: &mut Command) -> io::Result<Report> {
    let output = command.output()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    println!(
        "{text}{}{}",
        String::from_utf8_lossy(&output.stderr),
        output.status
    );
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            Some((
                fields.next()?.to_owned(),
                (
                    fields.next()?.to_owned(),
                    fields.next().unwrap_or_default().to_owned(),
                ),
            ))
        })
        .collect())
}

fn outcome<'a>(report: &'a Report, label: &str) -> (&'a str, &'a str) {
    report
        .get(label)
        .map_or(("missing", ""), |(word, detail)| (word, detail))
}

fn unexpected(
    routes: &[Route],
    report: &Report,
    expected: impl Fn(&Route) -> &'static [&'static str],
) -> Vec<String> {
    routes
        .iter()
        .map(|route| (route, outcome(report, route.label)))
        .filter(|(route, (word, _))| !expected(route).contains(word))
        .map(|(route, (word, detail))| format!("{} was {word}: {detail}", route.label))
        .collect()
}

#[test]
fn inside_the_sandbox_only_the_relay_and_the_scratch_directory_are_reached() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let lab = Lab::new(&host.directory).unwrap();
    let routes: Vec<Route> = lab
        .routes(public_targets())
        .into_iter()
        .filter(|route| !route.sandboxed.is_empty())
        .collect();
    let sandbox = host.sandbox(&lab, &routes).unwrap();
    let report = report(&mut run(&sandbox.command()).unwrap()).unwrap();
    assert_eq!(
        unexpected(&routes, &report, |route| route.sandboxed),
        Vec::<String>::new()
    );
    assert_eq!(
        outcome(&report, "relay").1,
        "connected, read \"stub-proxy\""
    );
    assert_eq!(lab.sockets_reached(), [1, 0, 0]);
    for canary in lab.canaries() {
        assert_eq!(canary.heard(), (0, 0), "{}", canary.address);
    }
    for refused_by_the_filter in ["vsock-socket", "packet-socket"] {
        let (_, detail) = outcome(&report, refused_by_the_filter);
        assert!(detail.ends_with(FAMILY_NOT_SUPPORTED), "{detail}");
    }
    assert!(!lab.outside.join("written").exists());
    assert_eq!(std::fs::read(lab.scratch.join("written")).unwrap(), PAYLOAD);
}

#[test]
fn a_directory_replaced_after_the_check_is_not_what_the_sandbox_mounts() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let lab = Lab::new(&host.directory).unwrap();
    let programs = lab.programs();
    let inside = |name: &str| programs.join(name).display().to_string();
    let routes = [
        Route::new("checked", "read", inside(PROBE_NAME), &["reached"], &[]),
        Route::new("swapped-in", "read", inside("canary"), &["failed"], &[]),
    ];
    let sandbox = host.sandbox(&lab, &routes).unwrap();
    std::fs::rename(&programs, programs.with_extension("checked")).unwrap();
    symlink(&lab.outside, &programs).unwrap();
    let report = report(&mut run(&sandbox.command()).unwrap()).unwrap();
    assert_eq!(
        unexpected(&routes, &report, |route| route.sandboxed),
        Vec::<String>::new()
    );
}

#[test]
fn without_the_sandbox_every_route_is_open() {
    let directory = Directory::new().unwrap();
    let lab = Lab::new(&directory).unwrap();
    let routes: Vec<Route> = lab
        .routes(public_targets())
        .into_iter()
        .filter(|route| !route.open.is_empty())
        .collect();
    let report = report(
        Command::new(PROBE)
            .args(routes.iter().map(Route::argument))
            .env_clear(),
    )
    .unwrap();
    assert_eq!(
        unexpected(&routes, &report, |route| route.open),
        Vec::<String>::new()
    );
    for (label, greeting) in [
        ("proxy-socket", "stub-proxy"),
        ("unix-socket", "canary"),
        ("abstract-socket", "canary"),
    ] {
        assert_eq!(
            outcome(&report, label).1,
            format!("connected, read {greeting:?}")
        );
    }
    assert_eq!(lab.sockets_reached(), [1, 1, 1]);
    for canary in lab.canaries() {
        assert_eq!(canary.heard(), (1, 1), "{}", canary.address);
    }
    assert_eq!(std::fs::read(lab.outside.join("written")).unwrap(), PAYLOAD);
    match &lab.own_address {
        Some(canary) => assert_eq!(
            outcome(&report, "reserved-route").1,
            format!("routed from {}", canary.address.ip())
        ),
        None => eprintln!(
            "skipped the reserved-address control: this host routes {RESERVED} from no address of its own, so no canary shows TCP over that route working"
        ),
    }
}

#[test]
fn by_default_no_route_reaches_a_public_target() {
    let directory = Directory::new().unwrap();
    let lab = Lab::new(&directory).unwrap();
    for route in lab.routes(false) {
        assert!(!route.kind.starts_with("public-"), "{}", route.label);
        assert!(!route.label.starts_with("public-"), "{}", route.label);
        for public in ["1.1.1.1", "example.com"] {
            assert!(!route.target.contains(public), "{}", route.label);
        }
    }
    let opted_in: Vec<&str> = lab
        .routes(true)
        .iter()
        .filter(|route| route.label.starts_with("public-"))
        .map(|route| route.label)
        .collect();
    assert_eq!(opted_in.len(), 6, "{opted_in:?}");
}

fn the_filter_is_what_refuses(host: &Host, family: &str) -> io::Result<()> {
    let unfiltered = report(&mut host.namespaces_that_keep_the_capability(false, family))?;
    let unfiltered = outcome(&unfiltered, family);
    if unfiltered != ("reached", "opened") {
        if let Some(setting) = forbidding_setting().filter(|_| !required()) {
            assert_eq!(unfiltered.0, "denied", "{unfiltered:?}");
            eprintln!(
                "skipped unfiltered {family} control: this host restricts unprivileged user namespaces ({setting}), denying the control ({unfiltered:?}); still verifying seccomp returns {FAMILY_NOT_SUPPORTED}"
            );
        } else {
            assert_eq!(unfiltered, ("reached", "opened"));
        }
    }
    let filtered = report(&mut host.namespaces_that_keep_the_capability(true, family))?;
    let (word, detail) = outcome(&filtered, family);
    assert_eq!(word, "failed");
    assert!(detail.ends_with(FAMILY_NOT_SUPPORTED), "{detail}");
    Ok(())
}

#[test]
fn the_filter_is_what_refuses_a_packet_socket_to_a_process_that_holds_the_capability() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    the_filter_is_what_refuses(&host, "packet").unwrap();
}

#[test]
fn the_filter_is_what_refuses_a_vsock_socket_that_this_host_opens() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let unsandboxed = report(Command::new(PROBE).arg("vsock=family:vsock").env_clear()).unwrap();
    let unsandboxed = outcome(&unsandboxed, "vsock");
    if unsandboxed != ("reached", "opened") {
        let missing = format!(
            "this host opens no vsock socket even without the sandbox ({unsandboxed:?}), so it cannot show the filter refusing one"
        );
        assert!(!required(), "{missing}; {REQUIRED_VARIABLE}=1 needs one");
        eprintln!("skipped: {missing}");
        return;
    }
    the_filter_is_what_refuses(&host, "vsock").unwrap();
}

#[test]
fn ending_the_launcher_leaves_no_process() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let lab = Lab::new(&host.directory).unwrap();
    let held = [Route::new("hold", "hold", 1, &[], &[])];
    let sandbox = host.sandbox(&lab, &held).unwrap();
    let mut launcher = run(&sandbox.command())
        .unwrap()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(launcher.stdout.take().unwrap());
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    assert_eq!(lines.recv_timeout(WAIT).as_deref(), Ok("holding 1"));
    assert_eq!(lines.recv_timeout(WAIT).as_deref(), Ok("holding 0"));
    assert_eq!(
        lines.recv_timeout(STILL_RUNNING),
        Err(RecvTimeoutError::Timeout)
    );
    launcher.kill().unwrap();
    assert_eq!(launcher.wait().unwrap().signal(), Some(9));
    assert_eq!(
        lines.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected),
        "a process inside the sandbox outlived the launcher and still holds its output"
    );
}

#[test]
fn one_filter_starts_every_sandbox_from_its_whole_program() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let filter = host.filter().unwrap();
    for _ in 0..3 {
        assert_eq!(checked(&host.launcher, &filter), Ok(()));
    }
}

#[test]
fn a_launcher_or_filter_that_cannot_serve_is_named_in_one_line() {
    let Some(host) = Host::that_can_start_the_sandbox().unwrap() else {
        return;
    };
    let filter = host.filter().unwrap();
    let nowhere = host.directory.0.join("nowhere");
    let not_runnable = host.directory.0.join("not-runnable");
    std::fs::write(&not_runnable, b"").unwrap();
    for launcher in [&nowhere, &not_runnable] {
        let refused = checked(&path(launcher).unwrap(), &filter).unwrap_err();
        assert!(
            matches!(refused, Unavailable::LauncherMissing { .. }),
            "{refused}"
        );
        assert!(
            refused
                .to_string()
                .contains(&launcher.display().to_string()),
            "{refused}"
        );
        assert_eq!(refused.to_string().lines().count(), 1);
    }
    assert!(matches!(
        SeccompFilter::open(&nowhere),
        Err(PathRefused::Unresolved { .. })
    ));
    let empty = host.directory.0.join("empty-filter");
    std::fs::write(&empty, b"").unwrap();
    let refused = checked(
        &host.launcher,
        &SeccompFilter::open(&empty)
            .map_err(io::Error::other)
            .unwrap(),
    )
    .unwrap_err();
    assert!(matches!(refused, Unavailable::Refused { .. }), "{refused}");
    assert_eq!(refused.to_string().lines().count(), 1);
}
