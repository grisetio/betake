use crate::idna;
use crate::ip::IpAddress;
use crate::rules::{LOOPBACK_SITE, MAX_SITE_LENGTH, PRIVATE_SITE, PRIVATE_SUFFIXES};
use crate::suffixes::PublicSuffixList;
use crate::unicode::UnicodeData;
use crate::url::http_hostname;

const LOOPBACK_NAME: &str = "localhost";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    Loopback,
    Private,
    Host(String),
}

impl Site {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Loopback => LOOPBACK_SITE,
            Self::Private => PRIVATE_SITE,
            Self::Host(host) => host,
        }
    }
}

pub fn registrable_site(
    data: &UnicodeData,
    suffixes: &PublicSuffixList,
    url: &str,
) -> Option<Site> {
    let hostname = http_hostname(data, url)?;
    let host = data.lower(hostname.trim_end_matches('.'));
    let Some(address) = IpAddress::parse(&host) else {
        return registrable_name(data, suffixes, &host);
    };
    if address.is_loopback() {
        Some(Site::Loopback)
    } else if address.is_private() || address.is_link_local() || address.is_unspecified() {
        Some(Site::Private)
    } else {
        Some(Site::Host(address.compressed()))
    }
}

fn registrable_name(data: &UnicodeData, suffixes: &PublicSuffixList, host: &str) -> Option<Site> {
    let host = idna::encode(data, host).ok()?;
    if host.is_empty() {
        return None;
    }
    if host == LOOPBACK_NAME || host.ends_with(&format!(".{LOOPBACK_NAME}")) {
        return Some(Site::Loopback);
    }
    let private = PRIVATE_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")));
    if !host.contains('.') || private {
        return Some(Site::Private);
    }
    let site = suffixes
        .private_suffix(data, &host)
        .filter(|site| !site.is_empty())
        .unwrap_or(host);
    (site.chars().count() <= MAX_SITE_LENGTH).then_some(Site::Host(site))
}
