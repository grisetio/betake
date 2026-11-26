use std::net::{Ipv4Addr, Ipv6Addr};

use crate::pynum::parse_int;

const USES_RELATIVE: [&str; 20] = [
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms",
    "prospero", "rtsp", "rtsps", "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
const USES_NETLOC: [&str; 27] = [
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];
const USES_PARAMS: [&str; 16] = [
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
    "sip", "sips", "mms", "sftp", "tel",
];
const REDIRECT_SCHEMES: [&str; 4] = ["http", "https", "ftp", ""];
const UNSAFE_URL_CHARACTERS: [char; 3] = ['\t', '\r', '\n'];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUrl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redirect {
    To(String),
    SchemeRefused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub full_url: String,
    pub scheme: String,
    pub host: Option<String>,
    pub selector: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    netloc: String,
    path: String,
    params: String,
    query: String,
    fragment: String,
}

fn is_scheme_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || "+-.".contains(character)
}

fn split_netloc(url: &str) -> (&str, &str) {
    let end = url.find(['/', '?', '#']).unwrap_or(url.len());
    url.split_at(end)
}

fn checked_bracketed_host(hostname: &str) -> Result<(), InvalidUrl> {
    if let Some(rest) = hostname.strip_prefix('v') {
        let (version, address) = rest.split_once('.').ok_or(InvalidUrl)?;
        if version.is_empty()
            || !version.chars().all(|digit| digit.is_ascii_hexdigit())
            || address.is_empty()
            || address.contains('\n')
        {
            return Err(InvalidUrl);
        }
        return Ok(());
    }
    if hostname.parse::<Ipv4Addr>().is_ok() {
        return Err(InvalidUrl);
    }
    let address = match hostname.split_once('%') {
        Some((_, scope)) if scope.is_empty() || scope.contains('%') => return Err(InvalidUrl),
        Some((address, _)) => address,
        None => hostname,
    };
    address
        .parse::<Ipv6Addr>()
        .map(|_| ())
        .map_err(|_| InvalidUrl)
}

fn checked_netloc(netloc: &str) -> Result<(), InvalidUrl> {
    let opens = netloc.contains('[');
    let closes = netloc.contains(']');
    if opens != closes {
        return Err(InvalidUrl);
    }
    if !opens {
        return Ok(());
    }
    let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, rest)| rest);
    let hostname = match host_and_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return Err(InvalidUrl);
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err(InvalidUrl);
            }
            hostname
        }
        None => host_and_port
            .split_once(':')
            .map_or(host_and_port, |(hostname, _)| hostname),
    };
    checked_bracketed_host(hostname)
}

fn urlparse(url: &str, default_scheme: &str) -> Result<ParsedUrl, InvalidUrl> {
    let url: String = url
        .trim_start_matches(|character: char| character <= ' ')
        .chars()
        .filter(|character| !UNSAFE_URL_CHARACTERS.contains(character))
        .collect();
    let mut scheme = default_scheme.to_owned();
    let mut rest = url.as_str();
    if let Some((named, after)) = rest.split_once(':')
        && named.starts_with(|character: char| character.is_ascii_alphabetic())
        && named.chars().all(is_scheme_character)
    {
        scheme = named.to_ascii_lowercase();
        rest = after;
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        (netloc, rest) = split_netloc(after);
        checked_netloc(netloc)?;
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (mut path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut params = "";
    if USES_PARAMS.contains(&scheme.as_str()) && path.contains(';') {
        let (directory, last) = path.split_at(path.rfind('/').unwrap_or(0));
        if let Some((head, tail)) = last.split_once(';') {
            params = tail;
            path = path.split_at(directory.len() + head.len()).0;
        }
    }
    Ok(ParsedUrl {
        scheme,
        netloc: netloc.to_owned(),
        path: path.to_owned(),
        params: params.to_owned(),
        query: query.to_owned(),
        fragment: fragment.to_owned(),
    })
}

fn urlunparse(parts: &ParsedUrl) -> String {
    let mut url = parts.path.clone();
    if !parts.params.is_empty() {
        url = format!("{url};{}", parts.params);
    }
    if !parts.netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{}{url}", parts.netloc);
    } else if url.starts_with("//")
        || (!parts.scheme.is_empty()
            && USES_NETLOC.contains(&parts.scheme.as_str())
            && (url.is_empty() || url.starts_with('/')))
    {
        url = format!("//{url}");
    }
    if !parts.scheme.is_empty() {
        url = format!("{}:{url}", parts.scheme);
    }
    if !parts.query.is_empty() {
        url = format!("{url}?{}", parts.query);
    }
    if !parts.fragment.is_empty() {
        url = format!("{url}#{}", parts.fragment);
    }
    url
}

fn urljoin(base: &str, url: &str) -> Result<String, InvalidUrl> {
    if base.is_empty() {
        return Ok(url.to_owned());
    }
    if url.is_empty() {
        return Ok(base.to_owned());
    }
    let base_parts = urlparse(base, "")?;
    let mut parts = urlparse(url, &base_parts.scheme)?;
    if parts.scheme != base_parts.scheme || !USES_RELATIVE.contains(&parts.scheme.as_str()) {
        return Ok(url.to_owned());
    }
    if USES_NETLOC.contains(&parts.scheme.as_str()) {
        if !parts.netloc.is_empty() {
            return Ok(urlunparse(&parts));
        }
        parts.netloc = base_parts.netloc;
    }
    if parts.path.is_empty() && parts.params.is_empty() {
        parts.path = base_parts.path;
        parts.params = base_parts.params;
        if parts.query.is_empty() {
            parts.query = base_parts.query;
        }
        return Ok(urlunparse(&parts));
    }
    let mut base_segments: Vec<&str> = base_parts.path.split('/').collect();
    if base_segments.last() != Some(&"") {
        base_segments.pop();
    }
    let segments: Vec<&str> = if parts.path.starts_with('/') {
        parts.path.split('/').collect()
    } else {
        let mut joined = base_segments;
        joined.extend(parts.path.split('/'));
        match joined.as_slice() {
            [first, middle @ .., last] => {
                let mut kept = vec![*first];
                kept.extend(middle.iter().filter(|segment| !segment.is_empty()));
                kept.push(last);
                kept
            }
            _ => joined,
        }
    };
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            _ => resolved.push(segment),
        }
    }
    if matches!(segments.last(), Some(&("." | ".."))) {
        resolved.push("");
    }
    let path = resolved.join("/");
    parts.path = if path.is_empty() {
        "/".to_owned()
    } else {
        path
    };
    Ok(urlunparse(&parts))
}

fn quote_latin1(url: &str) -> String {
    let mut quoted = String::with_capacity(url.len());
    for character in url.chars() {
        if ('!'..='~').contains(&character) {
            quoted.push(character);
        } else {
            quoted.push_str(&format!("%{:02X}", u32::from(character)));
        }
    }
    quoted
}

pub fn redirect_url(current: &str, location: &[u8]) -> Result<Redirect, InvalidUrl> {
    let location: String = location.iter().copied().map(char::from).collect();
    let mut parts = urlparse(&location, "")?;
    if !REDIRECT_SCHEMES.contains(&parts.scheme.as_str()) {
        return Ok(Redirect::SchemeRefused);
    }
    if parts.path.is_empty() && !parts.netloc.is_empty() {
        parts.path = "/".to_owned();
    }
    urljoin(current, &quote_latin1(&urlunparse(&parts))).map(Redirect::To)
}

fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .filter(|pair| pair.chars().all(|digit| digit.is_ascii_hexdigit()))
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

impl Request {
    pub fn new(url: &str) -> Result<Self, InvalidUrl> {
        let (address, fragment) = url.rsplit_once('#').unwrap_or((url, ""));
        let full_url = if fragment.is_empty() {
            address.to_owned()
        } else {
            url.to_owned()
        };
        let (scheme, rest) = address
            .split_once(':')
            .filter(|(scheme, _)| !scheme.is_empty() && !scheme.contains('/'))
            .ok_or(InvalidUrl)?;
        let (host, selector) = match rest.strip_prefix("//") {
            Some(after) => {
                let end = after.find(['/', '#', '?']).unwrap_or(after.len());
                let (host, path) = after.split_at(end);
                let selector = if path.is_empty() || path.starts_with('/') {
                    path.to_owned()
                } else {
                    format!("/{path}")
                };
                (Some(unquote(host)), selector)
            }
            None => (None, rest.to_owned()),
        };
        Ok(Self {
            full_url,
            scheme: scheme.to_lowercase(),
            host,
            selector,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonnumericPort;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    Default,
    Number(u16),
    Unreachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint<'a> {
    pub name: &'a str,
    pub port: Port,
}

pub fn connection_host(host: &str) -> Result<Endpoint<'_>, NonnumericPort> {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => {
            let port = if port.is_empty() {
                Port::Default
            } else {
                parse_int(port, 10)
                    .map_err(|_| NonnumericPort)?
                    .as_u16()
                    .map_or(Port::Unreachable, Port::Number)
            };
            (name, port)
        }
        _ => (host, Port::Default),
    };
    let name = name
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(name);
    Ok(Endpoint { name, port })
}

pub fn has_control_character(host: &str) -> bool {
    host.chars()
        .any(|character| character <= ' ' || character == '\u{7f}')
}

#[cfg(test)]
mod tests {
    use super::{Endpoint, Port, Redirect, Request, connection_host, redirect_url};

    fn resolve(base: &str, location: &[u8]) -> String {
        match redirect_url(base, location) {
            Ok(Redirect::To(url)) => url,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn locations_resolve_as_http_redirect_handler_resolves_them() {
        let base = "https://a.example/x/y.json?q";
        let cases: [(&[u8], &str); 16] = [
            (b"https://b.example/z", "https://b.example/z"),
            (b"//b.example/z", "https://b.example/z"),
            (b"/z?r#f", "https://a.example/z?r#f"),
            (b"z", "https://a.example/x/z"),
            (b"../../z", "https://a.example/z"),
            (b"?r", "https://a.example/x/y.json?r"),
            (b"", "https://a.example/x/y.json?q"),
            (b"a//caf\xe9 here", "https://a.example/x/a/caf%E9%20here"),
            (b"a//caf\xc3\xa9", "https://a.example/x/a/caf%C3%A9"),
            (b"  /lead\t\r", "https://a.example/lead"),
            (b"/x  ", "https://a.example/x%20%20"),
            (b"/a?", "https://a.example/a"),
            (b"/a;p?q", "https://a.example/a;p?q"),
            (b"HTTPS://B.example", "https://B.example/"),
            (b"https:other", "https://a.example/x/other"),
            (b"http://b.example/z", "http://b.example/z"),
        ];
        for (location, expected) in cases {
            assert_eq!(expected, resolve(base, location), "{location:?}");
        }
        assert_eq!(
            "https://a.example/base/a/caf%E9%20here",
            resolve("https://a.example/base/relative", b"a//caf\xe9 here")
        );
    }

    #[test]
    fn locations_urllib_refuses_are_refused() {
        let base = "https://a.example/x";
        assert_eq!(
            Ok(Redirect::SchemeRefused),
            redirect_url(base, b"javascript:alert(1)")
        );
        assert!(redirect_url(base, b"https://[::1/x").is_err());
        assert!(redirect_url(base, b"https://[127.0.0.1]/x").is_err());
        assert!(redirect_url(base, b"https://[::1]:443/x").is_ok());
    }

    #[test]
    fn requests_split_their_url_as_urllib_does() {
        let request = Request::new("https://127.0.0.%31:8443/a#b#c").unwrap();
        assert_eq!("https://127.0.0.%31:8443/a#b#c", request.full_url);
        assert_eq!(Some("127.0.0.1:8443"), request.host.as_deref());
        assert_eq!("/a#b", request.selector);
        assert_eq!("https", request.scheme);
        let trailing = Request::new("https://h/a#b#").unwrap();
        assert_eq!("https://h/a#b", trailing.full_url);
        assert!(connection_host("h:abc").is_err());
    }

    #[test]
    fn hosts_connect_to_the_port_int_reads() {
        let endpoint = |name, port| Ok(Endpoint { name, port });
        assert_eq!(endpoint("h", Port::Default), connection_host("h"));
        assert_eq!(endpoint("h", Port::Default), connection_host("h:"));
        assert_eq!(
            endpoint("::1", Port::Number(443)),
            connection_host("[::1]:+443")
        );
        assert_eq!(endpoint("::1", Port::Default), connection_host("[::1]"));
        assert_eq!(
            endpoint("h", Port::Number(41234)),
            connection_host("h:4_1234")
        );
        assert_eq!(
            endpoint("h", Port::Number(8443)),
            connection_host("h: 8443 ")
        );
        assert_eq!(endpoint("h", Port::Number(0)), connection_host("h:0"));
        for unreachable in ["h:65536", "h:-1", "h:18446744073709551616"] {
            assert_eq!(
                endpoint("h", Port::Unreachable),
                connection_host(unreachable),
                "{unreachable}"
            );
        }
    }
}
