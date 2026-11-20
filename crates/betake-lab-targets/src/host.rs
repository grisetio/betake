use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

const MAX_LABEL_LENGTH: usize = 63;
const MAX_HOST_LENGTH: usize = 253;
const LOCALHOST: &str = "localhost";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Host(Form);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Form {
    Name(String),
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HostProblem {
    #[error("write a host after the scheme")]
    Missing,
    #[error(
        "write the host in ASCII, with xn-- labels for a non-ASCII name as the browser's \
         address bar shows it"
    )]
    NonAscii,
    #[error(
        "write the host with only letters, digits, hyphens, underscores and dots, without \
         percent-escapes"
    )]
    Characters,
    #[error("write the host without empty parts such as a leading dot or two dots in a row")]
    EmptyLabel,
    #[error("write a host whose parts DNS allows: 63 characters each, 253 in all")]
    Long,
    #[error(
        "write an IPv4 address as four decimal numbers without leading zeros, such as 127.0.0.1"
    )]
    Numeric,
    #[error(
        "write an IPv6 address in its shortest lowercase form without a zone or dotted part, \
         such as [::1]"
    )]
    Ipv6Form,
}

impl Host {
    pub fn parse(text: &str) -> Result<Self, HostProblem> {
        match text.strip_prefix('[') {
            Some(rest) => ipv6(rest.strip_suffix(']').ok_or(HostProblem::Ipv6Form)?),
            None => name(text),
        }
        .map(Self)
    }

    pub fn is_loopback(&self) -> bool {
        match &self.0 {
            Form::Name(name) => is_localhost_name(name),
            Form::V4(address) => address.is_loopback(),
            Form::V6(address) => address.is_loopback(),
        }
    }

    pub(crate) fn form(&self) -> &Form {
        &self.0
    }

    pub(crate) fn name(&self) -> Option<&str> {
        match &self.0 {
            Form::Name(name) => Some(name),
            Form::V4(_) | Form::V6(_) => None,
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Form::Name(name) => formatter.write_str(name),
            Form::V4(address) => write!(formatter, "{address}"),
            Form::V6(address) => write!(formatter, "[{}]", shortest_ipv6(*address)),
        }
    }
}

fn is_localhost_name(name: &str) -> bool {
    name == LOCALHOST
        || name
            .strip_suffix(LOCALHOST)
            .is_some_and(|parent| parent.ends_with('.'))
}

fn name(text: &str) -> Result<Form, HostProblem> {
    if text.is_empty() {
        return Err(HostProblem::Missing);
    }
    if !text.is_ascii() {
        return Err(HostProblem::NonAscii);
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err(HostProblem::Characters);
    }
    let host = text.to_ascii_lowercase();
    let labels: Vec<&str> = host.strip_suffix('.').unwrap_or(&host).split('.').collect();
    if labels.iter().any(|label| label.is_empty()) {
        return Err(HostProblem::EmptyLabel);
    }
    if host.len() > MAX_HOST_LENGTH || labels.iter().any(|label| label.len() > MAX_LABEL_LENGTH) {
        return Err(HostProblem::Long);
    }
    if labels.last().is_some_and(|label| is_numeric_label(label)) {
        return dotted_quad(&host).map(Form::V4).ok_or(HostProblem::Numeric);
    }
    Ok(Form::Name(host))
}

fn is_numeric_label(label: &str) -> bool {
    let digits = !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit());
    let hexadecimal = label
        .strip_prefix("0x")
        .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    digits || hexadecimal
}

fn dotted_quad(host: &str) -> Option<Ipv4Addr> {
    let mut octets = [0u8; 4];
    let mut parts = host.split('.');
    for octet in &mut octets {
        let part = parts.next()?;
        if part.len() > 3 || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        *octet = part.parse().ok()?;
    }
    parts.next().is_none().then(|| Ipv4Addr::from(octets))
}

fn ipv6(text: &str) -> Result<Form, HostProblem> {
    let lowered = text.to_ascii_lowercase();
    if !lowered
        .bytes()
        .all(|byte| byte == b':' || byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(HostProblem::Ipv6Form);
    }
    let address: Ipv6Addr = lowered.parse().map_err(|_| HostProblem::Ipv6Form)?;
    if shortest_ipv6(address) != lowered {
        return Err(HostProblem::Ipv6Form);
    }
    Ok(Form::V6(address))
}

fn shortest_ipv6(address: Ipv6Addr) -> String {
    let pieces = address.segments();
    let mut longest: Option<(usize, usize)> = None;
    let mut index = 0;
    while index < pieces.len() {
        let run = pieces
            .iter()
            .skip(index)
            .take_while(|piece| **piece == 0)
            .count();
        if run > longest.map_or(1, |(_, length)| length) {
            longest = Some((index, run));
        }
        index += run.max(1);
    }
    let join = |pieces: &mut dyn Iterator<Item = &u16>| {
        pieces
            .map(|piece| format!("{piece:x}"))
            .collect::<Vec<_>>()
            .join(":")
    };
    match longest {
        None => join(&mut pieces.iter()),
        Some((start, length)) => format!(
            "{}::{}",
            join(&mut pieces.iter().take(start)),
            join(&mut pieces.iter().skip(start + length))
        ),
    }
}
