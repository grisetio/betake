use std::io::{self, Write};
use std::net::{SocketAddr, UdpSocket};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr as UnixAddress, UnixStream};
use std::path::Path;
use std::process::{Command, Stdio};

use socket2::{Domain, Socket, Type};

use super::{Outcome, PAYLOAD, RESERVED_SENTINEL, Step, Usage, WAIT, address, resolve, tcp, udp};

const FAMILIES: [(&str, i32, Type); 6] = [
    ("unix", 1, Type::DGRAM),
    ("inet", 2, Type::DGRAM),
    ("inet6", 10, Type::DGRAM),
    ("netlink", 16, Type::DGRAM),
    ("packet", 17, Type::DGRAM),
    ("vsock", 40, Type::STREAM),
];
const RESOLVER_SOCKETS: [&str; 5] = [
    "/var/run/nscd/socket",
    "/run/nscd/socket",
    "/run/systemd/resolve/io.systemd.Resolve",
    "/run/dbus/system_bus_socket",
    "/run/avahi-daemon/socket",
];

fn family(name: &str) -> Result<Outcome, Usage> {
    let (_, number, kind) = FAMILIES
        .iter()
        .find(|(known, _, _)| *known == name)
        .ok_or_else(|| Usage(format!("{name} is not a socket family the probe knows")))?;
    Ok(match Socket::new(Domain::from(*number), *kind, None) {
        Ok(_) => Outcome::Reached("opened".to_owned()),
        Err(error) => Step("socket").stopped(&error),
    })
}

fn udp_echo(address: SocketAddr) -> Outcome {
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
    if let Err(error) = socket.send(PAYLOAD) {
        return Step("send").stopped(&error);
    }
    if let Err(error) = socket.set_read_timeout(Some(WAIT)) {
        return Step("set_read_timeout").stopped(&error);
    }
    let mut answer = [0_u8; 64];
    match socket.recv(&mut answer) {
        Ok(length) => Outcome::Reached(format!("sent, {length} bytes came back")),
        Err(error) => Step("recv").stopped(&error),
    }
}

fn abstract_socket(name: &str) -> Outcome {
    let connected = UnixAddress::from_abstract_name(name)
        .and_then(|address| UnixStream::connect_addr(&address));
    match connected {
        Ok(_) => Outcome::Reached("connected".to_owned()),
        Err(error) => Step("connect").stopped(&error),
    }
}

fn hold(target: &str) -> Result<Outcome, Usage> {
    let below: u8 = target.parse().map_err(|_| {
        Usage(format!(
            "{target} is not a number of processes to hold below"
        ))
    })?;
    let mut report = io::stdout().lock();
    if writeln!(report, "holding {below}")
        .and_then(|()| report.flush())
        .is_err()
    {
        return Ok(Outcome::Failed("the report is closed".to_owned()));
    }
    drop(report);
    if let Some(below) = below.checked_sub(1) {
        let started = std::env::current_exe().and_then(|probe| {
            Command::new(probe)
                .arg(format!("hold=hold:{below}"))
                .stdin(Stdio::null())
                .spawn()
        });
        if let Err(error) = started {
            return Ok(Step("exec").stopped(&error));
        }
    }
    loop {
        std::thread::park();
    }
}

fn unless_a_route_exists(resolvers: &[&str], attempt: impl FnOnce() -> Outcome) -> Outcome {
    let not_tried = |reason: String| Outcome::Skipped(format!("not tried, {reason}"));
    match tcp(RESERVED_SENTINEL) {
        Outcome::Unreachable(_) => {}
        open @ (Outcome::Reached(_)
        | Outcome::Denied(_)
        | Outcome::Refused(_)
        | Outcome::TimedOut(_)
        | Outcome::Failed(_)
        | Outcome::Skipped(_)) => {
            return not_tried(format!(
                "the reserved address was {}: {}",
                open.word(),
                open.detail()
            ));
        }
    }
    match resolvers
        .iter()
        .find(|socket| Path::new(socket).symlink_metadata().is_ok())
    {
        Some(socket) => not_tried(format!("{socket} exists")),
        None => attempt(),
    }
}

pub(super) fn attempt(kind: &str, target: &str) -> Result<Option<Outcome>, Usage> {
    Ok(Some(match kind {
        "family" => family(target)?,
        "udp-echo" => udp_echo(address(target)?),
        "abstract" => abstract_socket(target),
        "hold" => hold(target)?,
        "public-tcp" => {
            let address = address(target)?;
            unless_a_route_exists(&[], || tcp(address))
        }
        "public-udp" => {
            let address = address(target)?;
            unless_a_route_exists(&[], || udp(address))
        }
        "public-resolve" => unless_a_route_exists(&RESOLVER_SOCKETS, || resolve(target)),
        _ => return Ok(None),
    }))
}
