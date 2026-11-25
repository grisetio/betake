use std::fmt;
use std::num::NonZeroU16;

use crate::authority::{parse_port, split_authority};
use crate::host::{Host, HostProblem};

const LOOPBACK: &str = "loopback";
const ANY: &str = "*";
const SUBDOMAINS: &str = "*.";
const HTTP_PORT: NonZeroU16 = match NonZeroU16::new(80) {
    Some(port) => port,
    None => unreachable!(),
};
const HTTPS_PORT: NonZeroU16 = match NonZeroU16::new(443) {
    Some(port) => port,
    None => unreachable!(),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scheme {
    Http,
    Https,
    Ws,
    Wss,
}

impl Scheme {
    pub fn default_port(self) -> NonZeroU16 {
        match self {
            Self::Http | Self::Ws => HTTP_PORT,
            Self::Https | Self::Wss => HTTPS_PORT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listed {
    Http,
    Https,
}

impl Listed {
    fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    fn default_port(self) -> NonZeroU16 {
        match self {
            Self::Http => Scheme::Http.default_port(),
            Self::Https => Scheme::Https.default_port(),
        }
    }

    fn admits(self, scheme: Scheme) -> bool {
        match self {
            Self::Http => matches!(scheme, Scheme::Http | Scheme::Ws),
            Self::Https => matches!(scheme, Scheme::Https | Scheme::Wss),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hosts {
    Exactly(Host),
    Under(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ports {
    Any,
    Exactly(NonZeroU16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Loopback,
    Origin {
        scheme: Listed,
        hosts: Hosts,
        ports: Ports,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
enum EntryProblem {
    #[error("remove the empty entry between commas")]
    Empty,
    #[error(
        "write loopback, or an origin such as https://example.com, https://example.com:8443, \
         https://example.com:* or https://*.example.com"
    )]
    Form,
    #[error("write http or https; http also admits ws, and https wss")]
    Scheme,
    #[error("write only the scheme, host and port, without a path, query, fragment or user name")]
    NotAnOrigin,
    #[error("write a wildcard only as *. before a domain name, such as https://*.example.com")]
    Wildcard,
    #[error("write the port as a plain number from 1 to 65535, or * for any port")]
    Port,
    #[error(transparent)]
    Host(#[from] HostProblem),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("lab target {entry:?}: {problem}")]
pub struct MalformedEntry {
    entry: String,
    problem: EntryProblem,
}

impl MalformedEntry {
    pub fn entry(&self) -> &str {
        &self.entry
    }
}

impl Entry {
    pub(crate) fn parse(text: &str) -> Result<Self, MalformedEntry> {
        parse(text).map_err(|problem| MalformedEntry {
            entry: text.to_owned(),
            problem,
        })
    }

    pub(crate) fn admits(&self, scheme: Option<Scheme>, host: &Host, port: NonZeroU16) -> bool {
        match self {
            Self::Loopback => host.is_loopback(),
            Self::Origin {
                scheme: listed,
                hosts,
                ports,
            } => {
                scheme.is_none_or(|scheme| listed.admits(scheme))
                    && hosts.admit(host)
                    && ports.admit(port)
            }
        }
    }
}

impl Hosts {
    fn admit(&self, host: &Host) -> bool {
        match self {
            Self::Exactly(listed) => listed == host,
            Self::Under(parent) => host
                .name()
                .and_then(|name| name.strip_suffix(parent.as_str()))
                .is_some_and(|subdomain| subdomain.len() > 1 && subdomain.ends_with('.')),
        }
    }
}

impl Ports {
    fn admit(self, port: NonZeroU16) -> bool {
        match self {
            Self::Any => true,
            Self::Exactly(listed) => listed == port,
        }
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Origin {
            scheme,
            hosts,
            ports,
        } = self
        else {
            return formatter.write_str(LOOPBACK);
        };
        write!(formatter, "{}://", scheme.name())?;
        match hosts {
            Hosts::Exactly(host) => write!(formatter, "{host}")?,
            Hosts::Under(parent) => write!(formatter, "{SUBDOMAINS}{parent}")?,
        }
        match ports {
            Ports::Any => write!(formatter, ":{ANY}"),
            Ports::Exactly(port) if *port == scheme.default_port() => Ok(()),
            Ports::Exactly(port) => write!(formatter, ":{port}"),
        }
    }
}

fn parse(text: &str) -> Result<Entry, EntryProblem> {
    if text.is_empty() {
        return Err(EntryProblem::Empty);
    }
    if text == LOOPBACK {
        return Ok(Entry::Loopback);
    }
    let (scheme, authority) = text.split_once("://").ok_or(EntryProblem::Form)?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "http" => Listed::Http,
        "https" => Listed::Https,
        _ => return Err(EntryProblem::Scheme),
    };
    if authority.contains(['/', '?', '#', '@', '\\']) {
        return Err(EntryProblem::NotAnOrigin);
    }
    let (host, port) =
        split_authority(authority).ok_or(EntryProblem::Host(HostProblem::Ipv6Form))?;
    let hosts = hosts(host)?;
    let ports = match port {
        None => Ports::Exactly(scheme.default_port()),
        Some(ANY) => Ports::Any,
        Some(port) => Ports::Exactly(parse_port(port).ok_or(EntryProblem::Port)?),
    };
    Ok(Entry::Origin {
        scheme,
        hosts,
        ports,
    })
}

fn hosts(text: &str) -> Result<Hosts, EntryProblem> {
    let Some(parent) = text.strip_prefix(SUBDOMAINS) else {
        if text.contains('*') {
            return Err(EntryProblem::Wildcard);
        }
        return Ok(Hosts::Exactly(Host::parse(text)?));
    };
    if parent.contains(['*', '[']) {
        return Err(EntryProblem::Wildcard);
    }
    let parent = Host::parse(parent)?;
    match parent.name() {
        Some(name) => Ok(Hosts::Under(name.to_owned())),
        None => Err(EntryProblem::Wildcard),
    }
}
