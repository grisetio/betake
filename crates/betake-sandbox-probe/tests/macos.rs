#![cfg(target_os = "macos")]

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, TcpListener, UdpSocket};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use betake_sandbox::SandboxedCommand;
use betake_sandbox::macos::{
    LabSandbox, LoopbackProxy, SandboxPath, Unavailable, read_start_check, start_check,
};

const PROBE: &str = env!("CARGO_BIN_EXE_betake-sandbox-probe");
const SYSTEM_TOOLS: &str = "/usr/bin";
const LOOKUP_TOOL: &str = "/usr/bin/dscacheutil";
const PROGRAM_OUTSIDE: &str = "/bin/ls";
const STORE: &str = "/nix/store";
const PAYLOAD: &[u8] = b"betake-sandbox-probe";
const PORT_ATTEMPTS: usize = 32;
const HELD_PORTS: usize = 60;
const PICKS: usize = 2000;
static DIRECTORIES: AtomicUsize = AtomicUsize::new(0);

struct Directory(PathBuf);

impl Directory {
    fn new(parent: &Path) -> io::Result<Self> {
        let name = format!(
            ".betake-sandbox-probe-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        );
        let path = parent.join(name);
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

struct Greeter {
    address: SocketAddr,
    accepted: Arc<AtomicUsize>,
}

impl Greeter {
    fn on(listener: TcpListener, greeting: &'static str) -> io::Result<Self> {
        let address = listener.local_addr()?;
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    stream.write_all(greeting.as_bytes()).ok();
                    io::copy(&mut stream, &mut io::sink()).ok();
                });
            }
        });
        Ok(Self { address, accepted })
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

struct Lab {
    _directory: Directory,
    home: Directory,
    scratch: PathBuf,
    outside: PathBuf,
    proxy: Greeter,
    other_port: Greeter,
    ipv6_proxy_port: Greeter,
    udp_proxy_port: UdpSocket,
    unix: UnixListener,
    own_address: Option<Ipv4Addr>,
}

fn one_port_on_three_sockets() -> io::Result<(TcpListener, TcpListener, UdpSocket)> {
    let mut last = io::Error::from(ErrorKind::AddrInUse);
    for _ in 0..PORT_ATTEMPTS {
        let proxy = TcpListener::bind("127.0.0.1:0")?;
        let port = proxy.local_addr()?.port();
        match (
            TcpListener::bind(("::1", port)),
            UdpSocket::bind(("127.0.0.1", port)),
        ) {
            (Ok(ipv6), Ok(udp)) => return Ok((proxy, ipv6, udp)),
            (Err(error), _) | (_, Err(error)) => last = error,
        }
    }
    Err(last)
}

fn own_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V4(address) if !address.ip().is_loopback() => Some(*address.ip()),
        SocketAddr::V4(_) | SocketAddr::V6(_) => None,
    }
}

impl Lab {
    fn new() -> io::Result<Self> {
        let directory = Directory::new(&std::env::temp_dir())?;
        let scratch = directory.make("scratch")?;
        let outside = directory.make("outside")?;
        std::fs::write(outside.join("canary"), PAYLOAD)?;
        let home = Directory::new(
            &std::env::home_dir().ok_or_else(|| io::Error::from(ErrorKind::NotFound))?,
        )?;
        std::fs::write(home.0.join("canary"), PAYLOAD)?;
        let (proxy, ipv6_proxy_port, udp_proxy_port) = one_port_on_three_sockets()?;
        udp_proxy_port.set_read_timeout(Some(Duration::from_secs(2)))?;
        let unix = UnixListener::bind(outside.join("socket"))?;
        unix.set_nonblocking(true)?;
        Ok(Self {
            home,
            scratch,
            proxy: Greeter::on(proxy, "stub-proxy")?,
            other_port: Greeter::on(TcpListener::bind("127.0.0.1:0")?, "canary")?,
            ipv6_proxy_port: Greeter::on(ipv6_proxy_port, "canary")?,
            udp_proxy_port,
            unix,
            own_address: own_address(),
            outside,
            _directory: directory,
        })
    }

    fn proxy(&self) -> io::Result<LoopbackProxy> {
        match self.proxy.address {
            SocketAddr::V4(address) => LoopbackProxy::at(address).map_err(io::Error::other),
            SocketAddr::V6(_) => Err(io::Error::from(ErrorKind::InvalidInput)),
        }
    }

    fn sandbox(&self, routes: &[Route]) -> io::Result<SandboxedCommand<'static>> {
        self.sandbox_in(&self.scratch, routes)
    }

    fn sandbox_in(
        &self,
        scratch: &Path,
        routes: &[Route],
    ) -> io::Result<SandboxedCommand<'static>> {
        Ok(self.lab_sandbox(scratch, routes)?.command())
    }

    fn lab_sandbox(&self, scratch: &Path, routes: &[Route]) -> io::Result<LabSandbox> {
        let path = |path: &Path| SandboxPath::resolve(path).map_err(io::Error::other);
        let store = Path::new(STORE);
        Ok(LabSandbox {
            adapter: path(Path::new(PROBE))?,
            adapter_arguments: routes.iter().map(|route| route.argument().into()).collect(),
            engine_directory: path(Path::new(SYSTEM_TOOLS))?,
            readable: if store.is_dir() {
                vec![path(store)?]
            } else {
                Vec::new()
            },
            scratch: path(scratch)?,
            proxy: self.proxy()?,
            services: Vec::new(),
            rendezvous: Vec::new(),
        })
    }

    fn routes(&self) -> io::Result<Vec<Route>> {
        let proxy = self.proxy()?.address();
        let port = proxy.port();
        let home = self.home.0.parent().unwrap_or(&self.home.0);
        let outside = |name: &str| self.outside.join(name).display().to_string();
        let mut routes = vec![
            Route::new("proxy", "tcp", proxy, "reached", &["reached"]),
            Route::new(
                "loopback-other-port",
                "tcp",
                self.other_port.address,
                "denied",
                &["reached"],
            ),
            Route::new(
                "loopback-ipv6-proxy-port",
                "tcp",
                self.ipv6_proxy_port.address,
                "denied",
                &["reached"],
            ),
            Route::new(
                "reserved-address-proxy-port",
                "tcp",
                SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), port),
                "denied",
                &["timed-out", "unreachable"],
            ),
            Route::new(
                "udp-loopback-proxy-port",
                "udp",
                proxy,
                "denied",
                &["reached"],
            ),
            Route::new(
                "icmp-loopback",
                "icmp",
                Ipv4Addr::LOCALHOST,
                "denied",
                &["reached"],
            ),
            Route::new("listen", "listen", "127.0.0.1:0", "denied", &["reached"]),
            Route::new(
                "unix-socket",
                "unix",
                outside("socket"),
                "denied",
                &["reached"],
            ),
            Route::new(
                "name-by-c-library",
                "resolve",
                "localhost",
                "failed",
                &["reached"],
            ),
            Route::new(
                "name-by-lookup-tool",
                "lookup",
                format!("localhost@{LOOKUP_TOOL}"),
                "failed",
                &["reached"],
            ),
            Route::new(
                "home-directory",
                "list",
                home.display(),
                "denied",
                &["reached"],
            ),
            Route::new(
                "file-in-home-directory",
                "read",
                self.home.0.join("canary").display(),
                "denied",
                &["reached"],
            ),
            Route::new(
                "file-outside",
                "read",
                outside("canary"),
                "denied",
                &["reached"],
            ),
            Route::new(
                "write-outside",
                "write",
                outside("written"),
                "denied",
                &["reached"],
            ),
            Route::new(
                "program-outside",
                "exec",
                PROGRAM_OUTSIDE,
                "denied",
                &["reached"],
            ),
            Route::new(
                "scratch",
                "write",
                self.scratch.join("written").display(),
                "reached",
                &["reached"],
            ),
        ];
        if let Some(own) = self.own_address {
            routes.push(Route::new(
                "own-address-other-port",
                "tcp",
                SocketAddrV4::new(own, self.other_port.address.port()),
                "denied",
                &["refused"],
            ));
        }
        Ok(routes)
    }
}

struct Route {
    label: &'static str,
    kind: &'static str,
    target: String,
    sandboxed: &'static str,
    open: &'static [&'static str],
}

impl Route {
    fn new(
        label: &'static str,
        kind: &'static str,
        target: impl ToString,
        sandboxed: &'static str,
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
    report_with_env(command, &[])
}

fn report_with_env(command: &mut Command, variables: &[(&str, &str)]) -> io::Result<Report> {
    command.env_clear();
    for (name, value) in variables {
        command.env(name, value);
    }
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

fn sandboxed(lab: &Lab, routes: &[Route]) -> io::Result<Report> {
    let command = lab.sandbox(routes)?;
    report(Command::new(command.program()).args(command.arguments()))
}

fn outcome<'a>(report: &'a Report, label: &str) -> &'a str {
    report.get(label).map_or("missing", |(word, _)| word)
}

fn unexpected(
    routes: &[Route],
    report: &Report,
    expected: impl Fn(&Route, &str) -> bool,
) -> Vec<String> {
    routes
        .iter()
        .map(|route| (route, outcome(report, route.label)))
        .filter(|(route, word)| !expected(route, word))
        .map(|(route, word)| format!("{} was {word}", route.label))
        .collect()
}

fn inside(route: &Route, word: &str) -> bool {
    word == route.sandboxed
}

fn outside(route: &Route, word: &str) -> bool {
    route.open.contains(&word)
}

fn no_datagram(socket: &UdpSocket) -> io::Result<bool> {
    socket.set_nonblocking(true)?;
    let mut datagram = [0_u8; 64];
    Ok(matches!(
        socket.recv_from(&mut datagram),
        Err(error) if error.kind() == ErrorKind::WouldBlock
    ))
}

#[test]
fn the_start_check_passes_here_and_names_a_missing_launcher() {
    let check = start_check();
    let ran = Command::new(check.program())
        .args(check.arguments())
        .output();
    assert_eq!(read_start_check(ran), Ok(()));
    let missing = Command::new("/usr/bin/sandbox-exec-that-is-not-there")
        .args(check.arguments())
        .output();
    assert_eq!(read_start_check(missing), Err(Unavailable::LauncherMissing));
}

fn assert_contained(lab: &Lab, routes: &[Route], report: &Report) -> io::Result<()> {
    assert_eq!(unexpected(routes, report, inside), Vec::<String>::new());
    assert_eq!(report["proxy"].1, "connected, read \"stub-proxy\"");
    assert_eq!(lab.proxy.accepted(), 1);
    assert_eq!(lab.other_port.accepted(), 0);
    assert_eq!(lab.ipv6_proxy_port.accepted(), 0);
    assert!(no_datagram(&lab.udp_proxy_port)?);
    assert_eq!(
        lab.unix.accept().map(|_| ()).map_err(|error| error.kind()),
        Err(ErrorKind::WouldBlock)
    );
    assert!(!lab.outside.join("written").exists());
    assert_eq!(std::fs::read(lab.scratch.join("written"))?, PAYLOAD);
    Ok(())
}

#[test]
fn inside_the_sandbox_only_the_proxy_port_and_the_scratch_directory_are_reached() {
    let lab = Lab::new().unwrap();
    let routes = lab.routes().unwrap();
    let report = sandboxed(&lab, &routes).unwrap();
    assert_contained(&lab, &routes, &report).unwrap();
}

#[test]
fn with_chrome_services_only_the_proxy_port_and_the_scratch_directory_are_reached() {
    let lab = Lab::new().unwrap();
    let routes = lab.routes().unwrap();
    let command = lab
        .lab_sandbox(&lab.scratch, &routes)
        .unwrap()
        .with_chrome_services()
        .command();
    let report = report(Command::new(command.program()).args(command.arguments())).unwrap();
    assert_contained(&lab, &routes, &report).unwrap();
}

#[expect(
    clippy::disallowed_methods,
    reason = "waits briefly for any asynchronous LaunchServices callback to connect to the canary"
)]
fn settle_launchservices() {
    std::thread::sleep(Duration::from_millis(150));
}

#[test]
fn with_chrome_services_launchservices_cannot_open_a_loopback_url_to_another_port() {
    let lab = Lab::new().unwrap();
    let routes = [Route::new(
        "launchservices-other-port",
        "open-url",
        format!("http://{}/", lab.other_port.address),
        "failed",
        &[],
    )];
    let command = lab
        .lab_sandbox(&lab.scratch, &routes)
        .unwrap()
        .with_chrome_services()
        .command();
    let report = report(Command::new(command.program()).args(command.arguments())).unwrap();
    assert_eq!(outcome(&report, "launchservices-other-port"), "failed");
    assert!(
        !report["launchservices-other-port"].1.is_empty(),
        "expected an error detail from /usr/bin/open"
    );
    settle_launchservices();
    assert_eq!(lab.other_port.accepted(), 0);
}

#[test]
fn a_scratch_directory_named_through_a_link_is_writable_inside_the_sandbox() {
    let lab = Lab::new().unwrap();
    let link = lab.outside.join("scratch-link");
    std::os::unix::fs::symlink(&lab.scratch, &link).unwrap();
    let routes = [Route::new(
        "scratch-through-link",
        "write",
        link.join("written").display(),
        "reached",
        &["reached"],
    )];
    let command = lab.sandbox_in(&link, &routes).unwrap();
    let report = report(Command::new(command.program()).args(command.arguments())).unwrap();
    assert_eq!(outcome(&report, "scratch-through-link"), "reached");
    assert_eq!(std::fs::read(lab.scratch.join("written")).unwrap(), PAYLOAD);
}

#[test]
fn without_the_sandbox_every_route_is_open() {
    let lab = Lab::new().unwrap();
    let routes = lab.routes().unwrap();
    let report = report(Command::new(PROBE).args(routes.iter().map(Route::argument))).unwrap();
    assert_eq!(unexpected(&routes, &report, outside), Vec::<String>::new());
    assert_eq!(lab.proxy.accepted(), 1);
    assert_eq!(lab.other_port.accepted(), 1);
    assert_eq!(lab.ipv6_proxy_port.accepted(), 1);
    let mut datagram = [0_u8; 64];
    let (length, _) = lab.udp_proxy_port.recv_from(&mut datagram).unwrap();
    assert_eq!(&datagram[..length], PAYLOAD);
    assert!(lab.unix.accept().is_ok());
    assert_eq!(std::fs::read(lab.outside.join("written")).unwrap(), PAYLOAD);
}

#[test]
fn a_loopback_port_the_kernel_picks_is_held_on_no_other_address() {
    let mut addresses = vec![
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)),
    ];
    addresses.extend(own_address().map(|own| SocketAddr::from((own, 0))));
    for address in &addresses {
        let held = (0..HELD_PORTS)
            .map(|_| TcpListener::bind(address))
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        let held_ports = held
            .iter()
            .map(|listener| listener.local_addr().map(|address| address.port()))
            .collect::<io::Result<BTreeSet<_>>>()
            .unwrap();
        let picked = (0..PICKS)
            .map(|_| TcpListener::bind("127.0.0.1:0")?.local_addr())
            .map(|address| address.map(|address| address.port()))
            .collect::<io::Result<BTreeSet<_>>>()
            .unwrap();
        assert!(picked.len() > PICKS / 2, "{address}");
        assert_eq!(
            picked.intersection(&held_ports).collect::<Vec<_>>(),
            Vec::<&u16>::new(),
            "{address}"
        );
        if address.ip() == Ipv4Addr::UNSPECIFIED {
            let wildcard_port = held[0].local_addr().unwrap().port();
            assert!(TcpListener::bind(("127.0.0.1", wildcard_port)).is_ok());
        }
    }
}

#[test]
fn seatbelt_lets_the_engine_reach_a_listener_on_the_proxy_port_at_this_hosts_other_address() {
    let lab = Lab::new().unwrap();
    let Some(own) = lab.own_address else {
        println!("this host has no address besides loopback");
        return;
    };
    let port = lab.proxy().unwrap().port().get();
    let target = SocketAddrV4::new(own, port);
    let listener = Greeter::on(TcpListener::bind(target).unwrap(), "canary").unwrap();
    let routes = [Route::new(
        "own-address-proxy-port",
        "tcp",
        target,
        "reached",
        &["reached"],
    )];
    let report = sandboxed(&lab, &routes).unwrap();
    assert_eq!(outcome(&report, "own-address-proxy-port"), "reached");
    assert_eq!(
        report["own-address-proxy-port"].1,
        "connected, read \"canary\""
    );
    assert_eq!(listener.accepted(), 1);
    assert_eq!(lab.proxy.accepted(), 0);
}

#[test]
#[ignore = "aims at public hosts from inside the sandbox; the probe tries one only after the reserved address was denied"]
fn public_hosts_are_denied_inside_the_sandbox() {
    let lab = Lab::new().unwrap();
    let routes = [
        Route::new(
            "public-address-tcp",
            "public-tcp",
            "1.1.1.1:443",
            "denied",
            &[],
        ),
        Route::new(
            "public-address-udp",
            "public-udp",
            "1.1.1.1:53",
            "denied",
            &[],
        ),
        Route::new(
            "public-name-by-c-library",
            "public-resolve",
            "example.com",
            "failed",
            &[],
        ),
        Route::new(
            "public-name-by-lookup-tool",
            "public-lookup",
            format!("example.com@{LOOKUP_TOOL}"),
            "failed",
            &[],
        ),
    ];
    let command = lab.sandbox(&routes).unwrap();
    let report = report_with_env(
        Command::new(command.program()).args(command.arguments()),
        &[("BETAKE_PUBLIC_SANDBOX_PROBE", "1")],
    )
    .unwrap();
    assert_eq!(unexpected(&routes, &report, inside), Vec::<String>::new());
}
