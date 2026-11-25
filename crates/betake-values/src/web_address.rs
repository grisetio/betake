use std::fmt;
use std::net::Ipv6Addr;

use thiserror::Error;

use crate::python;
use crate::urlsplit;

const MAX_LABEL_LENGTH: usize = 63;
const MAX_HOST_LENGTH: usize = 253;
const MAX_PORT: u32 = 65535;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UrlRefusal {
    #[error(
        "write an address that starts with http:// or https://; other schemes such as javascript: or data: are not opened"
    )]
    NotWeb,
    #[error("write the address with forward slashes only, without a backslash")]
    Backslash,
    #[error(
        "write the address without spaces, line breaks or control characters; percent-encode a space in the path or query as %20"
    )]
    Unprintable,
    #[error("write the address without a user name or password before the host")]
    Userinfo,
    #[error(
        "write the host in ASCII, with xn-- labels for a non-ASCII name as the browser's address bar shows it"
    )]
    NonAsciiHost,
    #[error(
        "write the host with only letters, digits, hyphens, underscores and dots, without percent-escapes"
    )]
    HostCharacters,
    #[error("write the host without empty parts such as a leading dot or two dots in a row")]
    EmptyLabel,
    #[error("write a host whose parts DNS allows: 63 characters each, 253 in all")]
    LongHost,
    #[error(
        "write an IPv4 address as four decimal numbers without leading zeros, such as 127.0.0.1"
    )]
    NumericHost,
    #[error(
        "write an IPv6 address in its shortest lowercase form without a zone or dotted part, such as [::1]"
    )]
    Ipv6Form,
    #[error("write the port as a plain number from 1 to 65535")]
    PortForm,
    #[error("write the address in full, such as https://example.com/path")]
    Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WebScheme {
    Http,
    Https,
}

impl WebScheme {
    fn parse(lowered: &str) -> Option<Self> {
        match lowered {
            "http" => Some(Self::Http),
            "https" => Some(Self::Https),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CanonicalUrl {
    text: String,
    scheme: WebScheme,
}

impl CanonicalUrl {
    pub fn parse(value: &str) -> Result<Self, UrlRefusal> {
        if value.contains('\\') {
            return Err(UrlRefusal::Backslash);
        }
        if value
            .chars()
            .any(|character| python::is_space(character) || python::is_control_or_format(character))
        {
            return Err(UrlRefusal::Unprintable);
        }
        let (scheme_text, rest) = split_scheme(value).ok_or(UrlRefusal::Incomplete)?;
        let scheme =
            WebScheme::parse(&scheme_text.to_ascii_lowercase()).ok_or(UrlRefusal::NotWeb)?;
        let remainder = rest.strip_prefix("//").ok_or(UrlRefusal::Incomplete)?;
        let (authority, tail) =
            remainder.split_at(remainder.find(['/', '?', '#']).unwrap_or(remainder.len()));
        if authority.contains('@') {
            return Err(UrlRefusal::Userinfo);
        }
        let (host, port) = split_authority(scheme, authority)?;
        let separator = if tail.starts_with('/') { "" } else { "/" };
        let port_suffix = port.map(|port| format!(":{port}")).unwrap_or_default();
        let text = format!("{}://{host}{port_suffix}{separator}{tail}", scheme.as_str());
        require_same_python_parse(&text, &host, port)?;
        Ok(Self { text, scheme })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn scheme(&self) -> WebScheme {
        self.scheme
    }

    pub fn into_string(self) -> String {
        self.text
    }
}

impl fmt::Display for CanonicalUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

fn is_scheme_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-')
}

fn split_scheme(value: &str) -> Option<(&str, &str)> {
    let end = value
        .find(|character: char| !is_scheme_character(character))
        .unwrap_or(value.len());
    let (scheme, rest) = value.split_at(end);
    let starts_with_letter = scheme
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic());
    let rest = rest.strip_prefix(':')?;
    starts_with_letter.then_some((scheme, rest))
}

fn split_authority(
    scheme: WebScheme,
    authority: &str,
) -> Result<(String, Option<u16>), UrlRefusal> {
    let (host, raw_port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let (text, after) = bracketed.split_once(']').ok_or(UrlRefusal::Ipv6Form)?;
        let host = ipv6_host(text)?;
        let raw_port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or(UrlRefusal::Ipv6Form)?)
        };
        (host, raw_port)
    } else {
        match authority.split_once(':') {
            Some((name, port)) => (name_host(name)?, Some(port)),
            None => (name_host(authority)?, None),
        }
    };
    Ok((host, port(scheme, raw_port)?))
}

fn ipv6_host(text: &str) -> Result<String, UrlRefusal> {
    let lowered = text.to_ascii_lowercase();
    if lowered.is_empty()
        || !lowered
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f' | b':'))
    {
        return Err(UrlRefusal::Ipv6Form);
    }
    let address: Ipv6Addr = lowered.parse().map_err(|_| UrlRefusal::Ipv6Form)?;
    if whatwg_ipv6(address) != lowered {
        return Err(UrlRefusal::Ipv6Form);
    }
    Ok(format!("[{lowered}]"))
}

fn whatwg_ipv6(address: Ipv6Addr) -> String {
    let pieces = address.segments();
    let mut longest: Option<(usize, usize)> = None;
    let mut index = 0;
    while index < pieces.len() {
        let zeros = pieces
            .iter()
            .skip(index)
            .take_while(|&&piece| piece == 0)
            .count();
        if zeros > longest.map_or(1, |(_, length)| length) {
            longest = Some((index, zeros));
        }
        index += zeros.max(1);
    }
    let hexed = |pieces: &[u16]| {
        pieces
            .iter()
            .map(|piece| format!("{piece:x}"))
            .collect::<Vec<_>>()
            .join(":")
    };
    match longest {
        None => hexed(&pieces),
        Some((start, length)) => {
            let (before, compressed) = pieces.split_at(start);
            let after = compressed.get(length..).unwrap_or_default();
            format!("{}::{}", hexed(before), hexed(after))
        }
    }
}

fn name_host(name: &str) -> Result<String, UrlRefusal> {
    if name.is_empty() {
        return Err(UrlRefusal::Incomplete);
    }
    if !name.is_ascii() {
        return Err(UrlRefusal::NonAsciiHost);
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err(UrlRefusal::HostCharacters);
    }
    let host = name.to_ascii_lowercase();
    let mut labels: Vec<&str> = host.split('.').collect();
    if labels.last() == Some(&"") {
        labels.pop();
    }
    if labels.is_empty() || labels.iter().any(|label| label.is_empty()) {
        return Err(UrlRefusal::EmptyLabel);
    }
    if host.len() > MAX_HOST_LENGTH || labels.iter().any(|label| label.len() > MAX_LABEL_LENGTH) {
        return Err(UrlRefusal::LongHost);
    }
    if labels.last().is_some_and(|label| is_numeric_label(label)) && !is_dotted_quad(&host) {
        return Err(UrlRefusal::NumericHost);
    }
    Ok(host)
}

fn is_numeric_label(label: &str) -> bool {
    let all_digits = !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit());
    let hexadecimal = label.strip_prefix("0x").is_some_and(|digits| {
        digits
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    });
    all_digits || hexadecimal
}

fn is_dotted_quad(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            let plain = *part == "0"
                || (matches!(part.len(), 1..=3)
                    && !part.starts_with('0')
                    && part.bytes().all(|byte| byte.is_ascii_digit()));
            plain && part.parse::<u16>().is_ok_and(|value| value <= 255)
        })
}

fn port(scheme: WebScheme, raw_port: Option<&str>) -> Result<Option<u16>, UrlRefusal> {
    let Some(raw_port) = raw_port else {
        return Ok(None);
    };
    let plain = matches!(raw_port.len(), 1..=5)
        && !raw_port.starts_with('0')
        && raw_port.bytes().all(|byte| byte.is_ascii_digit());
    let value = raw_port
        .parse::<u32>()
        .ok()
        .filter(|&value| plain && value <= MAX_PORT)
        .and_then(|value| u16::try_from(value).ok())
        .ok_or(UrlRefusal::PortForm)?;
    Ok((value != scheme.default_port()).then_some(value))
}

fn require_same_python_parse(
    canonical: &str,
    host: &str,
    port: Option<u16>,
) -> Result<(), UrlRefusal> {
    let parsed = urlsplit::authority(canonical).ok_or(UrlRefusal::Incomplete)?;
    let expected_host = host.trim_matches(['[', ']']);
    if parsed.hostname.as_deref() != Some(expected_host)
        || parsed.port != port
        || parsed.username.is_some()
    {
        return Err(UrlRefusal::Incomplete);
    }
    Ok(())
}
