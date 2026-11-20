use std::fmt;
use std::net::IpAddr;

use crate::entry::{Entry, MalformedEntry, Scheme};
use crate::host::{Form, Host};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetSet {
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LabTarget {
    host: Host,
    port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[error("{host}:{port} is not a lab target")]
pub struct NotATarget {
    host: Host,
    port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route<'target> {
    Address(IpAddr),
    Loopback,
    Lookup(&'target str),
}

impl TargetSet {
    pub fn from_configuration(value: Option<&str>) -> Result<Self, MalformedEntry> {
        match value {
            None | Some("") => Ok(Self {
                entries: vec![Entry::Loopback],
            }),
            Some(listed) => Self::from_entries(listed.split(',').map(str::trim)),
        }
    }

    pub fn from_entries<'entry>(
        entries: impl IntoIterator<Item = &'entry str>,
    ) -> Result<Self, MalformedEntry> {
        let entries = entries.into_iter().map(Entry::parse);
        Ok(Self {
            entries: entries.collect::<Result<_, _>>()?,
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = String> {
        self.entries.iter().map(Entry::to_string)
    }

    pub fn admit(
        &self,
        scheme: Scheme,
        host: Host,
        port: Option<u16>,
    ) -> Result<LabTarget, NotATarget> {
        self.decide(
            Some(scheme),
            host,
            port.unwrap_or_else(|| scheme.default_port()),
        )
    }

    pub fn admit_tunnel(&self, host: Host, port: u16) -> Result<LabTarget, NotATarget> {
        self.decide(None, host, port)
    }

    fn decide(
        &self,
        scheme: Option<Scheme>,
        host: Host,
        port: u16,
    ) -> Result<LabTarget, NotATarget> {
        if self
            .entries
            .iter()
            .any(|entry| entry.admits(scheme, &host, port))
        {
            Ok(LabTarget { host, port })
        } else {
            Err(NotATarget { host, port })
        }
    }
}

impl fmt::Display for TargetSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.entries().collect::<Vec<_>>().join(","))
    }
}

impl LabTarget {
    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn route(&self) -> Route<'_> {
        match self.host.form() {
            Form::Name(_) if self.host.is_loopback() => Route::Loopback,
            Form::Name(name) => Route::Lookup(name),
            Form::V4(address) => Route::Address(IpAddr::V4(*address)),
            Form::V6(address) => Route::Address(IpAddr::V6(*address)),
        }
    }
}

impl NotATarget {
    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}
