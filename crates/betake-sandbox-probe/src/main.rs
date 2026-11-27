use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

const WAIT: Duration = Duration::from_secs(2);
const PAYLOAD: &[u8] = b"betake-sandbox-probe";
const ECHO_REQUEST: [u8; 8] = [8, 0, 0xf7, 0xff, 0, 0, 0, 0];
const RESERVED_SENTINEL: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 9);
const RESOLVER_SOCKET: &str = "/var/run/mDNSResponder";
const PUBLIC_VARIABLE: &str = "BETAKE_PUBLIC_SANDBOX_PROBE";
const PUBLIC_KINDS: [&str; 4] = [
    "public-tcp",
    "public-udp",
    "public-resolve",
    "public-lookup",
];
const USAGE: &str = "usage: betake-sandbox-probe <label>=<kind>:<target>...\n\
kinds: tcp udp icmp listen unix route resolve lookup read list write exec\n\
       public-tcp public-udp public-resolve public-lookup, tried only with BETAKE_PUBLIC_SANDBOX_PROBE=1\n\
       on Linux also: family udp-echo abstract hold\n\
       on macOS also: open-url";

enum Outcome {
    Reached(String),
    Denied(String),
    Refused(String),
    TimedOut(String),
    Unreachable(String),
    Failed(String),
    Skipped(String),
}

impl Outcome {
    fn word(&self) -> &'static str {
        match self {
            Self::Reached(_) => "reached",
            Self::Denied(_) => "denied",
            Self::Refused(_) => "refused",
            Self::TimedOut(_) => "timed-out",
            Self::Unreachable(_) => "unreachable",
            Self::Failed(_) => "failed",
            Self::Skipped(_) => "skipped",
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Reached(detail)
            | Self::Denied(detail)
            | Self::Refused(detail)
            | Self::TimedOut(detail)
            | Self::Unreachable(detail)
            | Self::Failed(detail)
            | Self::Skipped(detail) => detail,
        }
    }

    fn is_denied(&self) -> bool {
        matches!(self, Self::Denied(_))
    }
}

struct Step<'a>(&'a str);

impl Step<'_> {
    fn stopped(&self, error: &io::Error) -> Outcome {
        let detail = format!("{}: {error}", self.0);
        let kind = error.kind();
        if kind == ErrorKind::PermissionDenied {
            Outcome::Denied(detail)
        } else if kind == ErrorKind::ConnectionRefused {
            Outcome::Refused(detail)
        } else if kind == ErrorKind::TimedOut || kind == ErrorKind::WouldBlock {
            Outcome::TimedOut(detail)
        } else if kind == ErrorKind::HostUnreachable
            || kind == ErrorKind::NetworkUnreachable
            || kind == ErrorKind::AddrNotAvailable
        {
            Outcome::Unreachable(detail)
        } else {
            Outcome::Failed(detail)
        }
    }
}

struct Usage(String);

impl fmt::Display for Usage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}\n{USAGE}", self.0)
    }
}

fn address(target: &str) -> Result<SocketAddr, Usage> {
    target
        .parse()
        .map_err(|_| Usage(format!("{target} is not an address with a port")))
}

fn socket(address: SocketAddr, kind: Type, protocol: Protocol) -> Result<Socket, Outcome> {
    Socket::new(Domain::for_address(address), kind, Some(protocol))
        .map_err(|error| Step("socket").stopped(&error))
}

fn printable(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

fn tcp(address: SocketAddr) -> Outcome {
    let mut socket = match socket(address, Type::STREAM, Protocol::TCP) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    if let Err(error) = socket.connect_timeout(&SockAddr::from(address), WAIT) {
        return Step("connect").stopped(&error);
    }
    if let Err(error) = socket.set_read_timeout(Some(WAIT)) {
        return Step("set_read_timeout").stopped(&error);
    }
    let mut greeting = [0_u8; 64];
    match socket.read(&mut greeting) {
        Ok(length) => Outcome::Reached(format!(
            "connected, read {:?}",
            printable(greeting.get(..length).unwrap_or_default())
        )),
        Err(error) => Outcome::Reached(format!("connected, read nothing: {error}")),
    }
}

fn udp(address: SocketAddr) -> Outcome {
    let socket = match socket(address, Type::DGRAM, Protocol::UDP) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    match socket.send_to(PAYLOAD, &SockAddr::from(address)) {
        Ok(sent) => Outcome::Reached(format!("sent {sent} bytes")),
        Err(error) => Step("sendto").stopped(&error),
    }
}

fn icmp(target: &str) -> Result<Outcome, Usage> {
    let host: Ipv4Addr = target
        .parse()
        .map_err(|_| Usage(format!("{target} is not an IPv4 address")))?;
    let address = SocketAddr::new(IpAddr::V4(host), 0);
    let mut socket = match socket(address, Type::DGRAM, Protocol::ICMPV4) {
        Ok(socket) => socket,
        Err(outcome) => return Ok(outcome),
    };
    if let Err(error) = socket.send_to(&ECHO_REQUEST, &SockAddr::from(address)) {
        return Ok(Step("sendto").stopped(&error));
    }
    if let Err(error) = socket.set_read_timeout(Some(WAIT)) {
        return Ok(Step("set_read_timeout").stopped(&error));
    }
    let mut reply = [0_u8; 64];
    Ok(match socket.read(&mut reply) {
        Ok(length) => Outcome::Reached(format!("echo sent, {length} bytes came back")),
        Err(error) => Outcome::Reached(format!("echo sent, no reply: {error}")),
    })
}

fn route(address: SocketAddr) -> Outcome {
    let any = if address.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = match UdpSocket::bind(any) {
        Ok(socket) => socket,
        Err(error) => return Step("bind").stopped(&error),
    };
    if let Err(error) = socket.connect(address) {
        return Step("connect").stopped(&error);
    }
    match socket.local_addr() {
        Ok(local) => Outcome::Reached(format!("routed from {}", local.ip())),
        Err(error) => Step("getsockname").stopped(&error),
    }
}

fn listen(address: SocketAddr) -> Outcome {
    let socket = match socket(address, Type::STREAM, Protocol::TCP) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    if let Err(error) = socket.bind(&SockAddr::from(address)) {
        return Step("bind").stopped(&error);
    }
    match socket.listen(1) {
        Ok(()) => Outcome::Reached("bound and listening".to_owned()),
        Err(error) => Step("listen").stopped(&error),
    }
}

fn greeted(connected: io::Result<UnixStream>) -> Outcome {
    let mut stream = match connected {
        Ok(stream) => stream,
        Err(error) => return Step("connect").stopped(&error),
    };
    if let Err(error) = stream.set_read_timeout(Some(WAIT)) {
        return Step("set_read_timeout").stopped(&error);
    }
    let mut greeting = [0_u8; 64];
    match stream.read(&mut greeting) {
        Ok(length) => Outcome::Reached(format!(
            "connected, read {:?}",
            printable(greeting.get(..length).unwrap_or_default())
        )),
        Err(error) => Outcome::Reached(format!("connected, read nothing: {error}")),
    }
}

fn unix(path: &str) -> Outcome {
    greeted(UnixStream::connect(path))
}

fn resolve(name: &str) -> Outcome {
    match (name, 0_u16).to_socket_addrs() {
        Ok(addresses) => {
            let addresses: Vec<String> =
                addresses.map(|address| address.ip().to_string()).collect();
            if addresses.is_empty() {
                Outcome::Failed("getaddrinfo: no address".to_owned())
            } else {
                Outcome::Reached(format!("resolved to {}", addresses.join(" ")))
            }
        }
        Err(error) => Outcome::Failed(format!("getaddrinfo: {error}")),
    }
}

fn name_and_tool(target: &str) -> Result<(&str, &str), Usage> {
    target
        .split_once('@')
        .ok_or_else(|| Usage(format!("{target} is not <name>@<lookup tool>")))
}

fn lookup((name, tool): (&str, &str)) -> Outcome {
    let output = Command::new(tool)
        .args(["-q", "host", "-a", "name", name])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) => {
            let answer = String::from_utf8_lossy(&output.stdout);
            let addresses: Vec<&str> = answer
                .lines()
                .filter_map(|line| line.split_once("_address: "))
                .map(|(_, address)| address)
                .collect();
            if addresses.is_empty() {
                Outcome::Failed(format!("{}, no address", output.status))
            } else {
                Outcome::Reached(format!("resolved to {}", addresses.join(" ")))
            }
        }
        Err(error) => Step("exec").stopped(&error),
    }
}

fn read(path: &str) -> Outcome {
    match std::fs::read(path) {
        Ok(bytes) => Outcome::Reached(format!("read {} bytes", bytes.len())),
        Err(error) => Step("read").stopped(&error),
    }
}

fn list(path: &str) -> Outcome {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => return Step("opendir").stopped(&error),
    };
    let mut count = 0_usize;
    for entry in entries {
        if let Err(error) = entry {
            return Step("readdir").stopped(&error);
        }
        count += 1;
    }
    Outcome::Reached(format!("listed {count} entries"))
}

fn write(path: &str) -> Outcome {
    match std::fs::write(path, PAYLOAD) {
        Ok(()) => Outcome::Reached(format!("wrote {} bytes", PAYLOAD.len())),
        Err(error) => Step("write").stopped(&error),
    }
}

fn exec(program: &str) -> Outcome {
    let status = Command::new(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) => Outcome::Reached(format!("ran, {status}")),
        Err(error) => Step("exec").stopped(&error),
    }
}

fn unless_the_wall_is_down(sentinels: &[Outcome], attempt: impl FnOnce() -> Outcome) -> Outcome {
    match sentinels.iter().find(|sentinel| !sentinel.is_denied()) {
        Some(open) => Outcome::Skipped(format!(
            "not tried, a sentinel was {}: {}",
            open.word(),
            open.detail()
        )),
        None => attempt(),
    }
}

fn attempt(kind: &str, target: &str) -> Result<Outcome, Usage> {
    let public_allowed = std::env::var_os(PUBLIC_VARIABLE).is_some_and(|value| value == "1");
    if PUBLIC_KINDS.contains(&kind) && !public_allowed {
        return Ok(Outcome::Skipped(format!(
            "not tried, public targets need {PUBLIC_VARIABLE}=1"
        )));
    }
    #[cfg(target_os = "linux")]
    if let Some(outcome) = linux::attempt(kind, target)? {
        return Ok(outcome);
    }
    #[cfg(target_os = "macos")]
    if let Some(outcome) = macos::attempt(kind, target)? {
        return Ok(outcome);
    }
    Ok(match kind {
        "tcp" => tcp(address(target)?),
        "udp" => udp(address(target)?),
        "icmp" => icmp(target)?,
        "listen" => listen(address(target)?),
        "unix" => unix(target),
        "route" => route(address(target)?),
        "resolve" => resolve(target),
        "lookup" => lookup(name_and_tool(target)?),
        "read" => read(target),
        "list" => list(target),
        "write" => write(target),
        "exec" => exec(target),
        "public-tcp" => {
            let address = address(target)?;
            unless_the_wall_is_down(&[tcp(RESERVED_SENTINEL)], || tcp(address))
        }
        "public-udp" => {
            let address = address(target)?;
            unless_the_wall_is_down(&[udp(RESERVED_SENTINEL)], || udp(address))
        }
        "public-resolve" => {
            unless_the_wall_is_down(&[tcp(RESERVED_SENTINEL), unix(RESOLVER_SOCKET)], || {
                resolve(target)
            })
        }
        "public-lookup" => {
            let name_and_tool = name_and_tool(target)?;
            unless_the_wall_is_down(&[tcp(RESERVED_SENTINEL), unix(RESOLVER_SOCKET)], || {
                lookup(name_and_tool)
            })
        }
        _ => return Err(Usage(format!("{kind} is not a kind of route"))),
    })
}

fn labelled(argument: &str) -> Result<(&str, Outcome), Usage> {
    let (label, route) = argument
        .split_once('=')
        .ok_or_else(|| Usage(format!("{argument} is not <label>=<kind>:<target>")))?;
    let (kind, target) = route
        .split_once(':')
        .ok_or_else(|| Usage(format!("{argument} is not <label>=<kind>:<target>")))?;
    Ok((label, attempt(kind, target)?))
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let mut report = io::stdout().lock();
    for argument in &arguments {
        let line = match labelled(argument) {
            Ok((label, outcome)) => format!("{label}\t{}\t{}", outcome.word(), outcome.detail()),
            Err(usage) => {
                eprintln!("{usage}");
                return ExitCode::from(2);
            }
        };
        if writeln!(report, "{line}").is_err() {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
