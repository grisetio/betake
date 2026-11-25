use super::text::{ascii_fold, char_len, lower};

const USES_RELATIVE: &[&str] = &[
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms",
    "prospero", "rtsp", "rtsps", "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
const USES_NETLOC: &[&str] = &[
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
const USES_PARAMS: &[&str] = &[
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
    "sip", "sips", "mms", "sftp", "tel",
];
const NFKC_DELIMITERS: &[char] = &['/', '?', '#', '@', ':'];
const IPV6_MAX_CHARS: usize = 45;
const IPV6_HEXTETS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum UrlError {
    #[error("Invalid IPv6 URL")]
    InvalidIpv6,
    #[error("IPvFuture address is invalid")]
    InvalidIpvFuture,
    #[error("the bracketed host does not appear to be an IPv4 or IPv6 address")]
    NotAnAddress,
    #[error("An IPv4 address cannot be in brackets")]
    BracketedIpv4,
    #[error("the netloc contains invalid characters under NFKC normalization")]
    NfkcNetloc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub params: String,
    pub query: String,
    pub fragment: String,
}

fn is_c0_or_space(character: char) -> bool {
    character <= ' '
}

fn is_removed(character: char) -> bool {
    matches!(character, '\t' | '\r' | '\n')
}

fn is_scheme_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
}

fn host_info(netloc: &str) -> &str {
    netloc.rsplit_once('@').map_or(netloc, |(_, host)| host)
}

impl SplitUrl {
    pub fn hostname(&self) -> Option<String> {
        let host = host_info(&self.netloc);
        let hostname = match host.split_once('[') {
            Some((_, bracketed)) => bracketed
                .split_once(']')
                .map_or(bracketed, |(name, _)| name),
            None => host.split_once(':').map_or(host, |(name, _)| name),
        };
        if hostname.is_empty() {
            return None;
        }
        Some(match hostname.split_once('%') {
            Some((name, zone)) => format!("{}%{zone}", lower(name)),
            None => lower(hostname),
        })
    }
}

fn is_ipv4(address: &str) -> bool {
    if address.contains('/') {
        return false;
    }
    let octets: Vec<&str> = address.split('.').collect();
    octets.len() == 4
        && octets.iter().all(|octet| {
            !octet.is_empty()
                && octet.bytes().all(|byte| byte.is_ascii_digit())
                && octet.len() <= 3
                && (*octet == "0" || !octet.starts_with('0'))
                && octet.parse::<u16>().is_ok_and(|value| value <= 255)
        })
}

fn is_hextet(part: &str) -> bool {
    !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn ipv6_parts_fit(parts: &[&str]) -> bool {
    let inner = parts
        .get(1..parts.len().saturating_sub(1))
        .unwrap_or_default();
    let skips: Vec<usize> = inner
        .iter()
        .enumerate()
        .filter(|(_, part)| part.is_empty())
        .map(|(index, _)| index + 1)
        .collect();
    let first_empty = parts.first().is_some_and(|part| part.is_empty());
    let last_empty = parts.last().is_some_and(|part| part.is_empty());
    let (high, low) = match skips.as_slice() {
        [] => {
            if parts.len() != IPV6_HEXTETS || first_empty || last_empty {
                return false;
            }
            (parts.len(), 0)
        }
        [skip] => {
            let mut high = *skip;
            let mut low = parts.len() - skip - 1;
            if first_empty {
                high -= 1;
                if high > 0 {
                    return false;
                }
            }
            if last_empty {
                low -= 1;
                if low > 0 {
                    return false;
                }
            }
            if high + low >= IPV6_HEXTETS {
                return false;
            }
            (high, low)
        }
        [..] => return false,
    };
    let leading = parts.get(..high).unwrap_or_default();
    let trailing = parts.get(parts.len() - low..).unwrap_or_default();
    leading.iter().chain(trailing).all(|part| is_hextet(part))
}

fn is_ipv6(address: &str) -> bool {
    if address.contains('/') {
        return false;
    }
    let address = match address.split_once('%') {
        Some((address, scope)) if !scope.is_empty() && !scope.contains('%') => address,
        Some(_) => return false,
        None => address,
    };
    if address.is_empty() || char_len(address) > IPV6_MAX_CHARS {
        return false;
    }
    let mut parts: Vec<&str> = address.splitn(IPV6_HEXTETS + 2, ':').collect();
    if parts.len() < 3 {
        return false;
    }
    let mut owned_tail: Vec<&str> = Vec::new();
    if parts.last().is_some_and(|last| last.contains('.')) {
        let tail = parts.pop().unwrap_or_default();
        if !is_ipv4(tail) {
            return false;
        }
        owned_tail.extend(["0", "0"]);
    }
    parts.extend(owned_tail);
    parts.len() <= IPV6_HEXTETS + 1 && ipv6_parts_fit(&parts)
}

fn is_ipv_future(hostname: &str) -> bool {
    let Some(rest) = hostname.strip_prefix('v') else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
    digits > 0
        && rest
            .get(digits..)
            .and_then(|after| after.strip_prefix('.'))
            .is_some_and(|after| !after.is_empty() && !after.contains('\n'))
}

fn check_bracketed_host(hostname: &str) -> Result<(), UrlError> {
    if hostname.starts_with('v') {
        return if is_ipv_future(hostname) {
            Ok(())
        } else {
            Err(UrlError::InvalidIpvFuture)
        };
    }
    if is_ipv4(hostname) {
        return Err(UrlError::BracketedIpv4);
    }
    if is_ipv6(hostname) {
        Ok(())
    } else {
        Err(UrlError::NotAnAddress)
    }
}

fn check_bracketed_netloc(netloc: &str) -> Result<(), UrlError> {
    let host = host_info(netloc);
    let hostname = match host.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return Err(UrlError::InvalidIpv6);
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err(UrlError::InvalidIpv6);
            }
            hostname
        }
        None => host.split_once(':').map_or(host, |(name, _)| name),
    };
    check_bracketed_host(hostname)
}

fn check_netloc(netloc: &str) -> Result<(), UrlError> {
    if netloc.is_ascii() {
        return Ok(());
    }
    let stripped: String = netloc
        .chars()
        .filter(|character| !matches!(character, '@' | ':' | '#' | '?'))
        .collect();
    if ascii_fold(&stripped).contains(NFKC_DELIMITERS) {
        Err(UrlError::NfkcNetloc)
    } else {
        Ok(())
    }
}

fn split_once_owned(text: &str, delimiter: char) -> Option<(String, String)> {
    text.split_once(delimiter)
        .map(|(before, after)| (before.to_owned(), after.to_owned()))
}

pub fn urlsplit(url: &str, default_scheme: &str) -> Result<SplitUrl, UrlError> {
    let mut url: String = url
        .trim_start_matches(is_c0_or_space)
        .chars()
        .filter(|&character| !is_removed(character))
        .collect();
    let mut scheme: String = default_scheme
        .trim_matches(is_c0_or_space)
        .chars()
        .filter(|&character| !is_removed(character))
        .collect();
    if let Some((candidate, rest)) = url.split_once(':')
        && candidate
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && candidate.chars().all(is_scheme_char)
    {
        let (candidate, rest) = (candidate.to_ascii_lowercase(), rest.to_owned());
        scheme = candidate;
        url = rest;
    }
    let mut netloc = String::new();
    if let Some(after) = url.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (host, rest) = after.split_at(end);
        netloc = host.to_owned();
        url = rest.to_owned();
        let opened = netloc.contains('[');
        let closed = netloc.contains(']');
        if opened != closed {
            return Err(UrlError::InvalidIpv6);
        }
        if opened {
            check_bracketed_netloc(&netloc)?;
        }
    }
    let mut fragment = String::new();
    if let Some((before, after)) = split_once_owned(&url, '#') {
        url = before;
        fragment = after;
    }
    let mut query = String::new();
    if let Some((before, after)) = split_once_owned(&url, '?') {
        url = before;
        query = after;
    }
    check_netloc(&netloc)?;
    Ok(SplitUrl {
        scheme,
        netloc,
        path: url,
        query,
        fragment,
    })
}

fn split_params(path: &str) -> (String, String) {
    let from = path.rfind('/').unwrap_or(0);
    match path
        .get(from..)
        .and_then(|tail| tail.find(';'))
        .map(|index| from + index)
    {
        Some(index) => (
            path.get(..index).unwrap_or_default().to_owned(),
            path.get(index + 1..).unwrap_or_default().to_owned(),
        ),
        None => (path.to_owned(), String::new()),
    }
}

pub fn urlparse(url: &str, default_scheme: &str) -> Result<ParsedUrl, UrlError> {
    let split = urlsplit(url, default_scheme)?;
    let (path, params) = if USES_PARAMS.contains(&split.scheme.as_str()) && split.path.contains(';')
    {
        split_params(&split.path)
    } else {
        (split.path, String::new())
    };
    Ok(ParsedUrl {
        scheme: split.scheme,
        netloc: split.netloc,
        path,
        params,
        query: split.query,
        fragment: split.fragment,
    })
}

pub fn urlunsplit(parts: &SplitUrl) -> String {
    let mut url = parts.path.clone();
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

pub fn urlunparse(parts: ParsedUrl) -> String {
    let path = if parts.params.is_empty() {
        parts.path
    } else {
        format!("{};{}", parts.path, parts.params)
    };
    urlunsplit(&SplitUrl {
        scheme: parts.scheme,
        netloc: parts.netloc,
        path,
        query: parts.query,
        fragment: parts.fragment,
    })
}

pub fn urljoin(base: &str, url: &str) -> Result<String, UrlError> {
    if base.is_empty() {
        return Ok(url.to_owned());
    }
    if url.is_empty() {
        return Ok(base.to_owned());
    }
    let base = urlparse(base, "")?;
    let mut joined = urlparse(url, &base.scheme)?;
    if joined.scheme != base.scheme || !USES_RELATIVE.contains(&joined.scheme.as_str()) {
        return Ok(url.to_owned());
    }
    if USES_NETLOC.contains(&joined.scheme.as_str()) {
        if !joined.netloc.is_empty() {
            return Ok(urlunparse(joined));
        }
        joined.netloc = base.netloc;
    }
    if joined.path.is_empty() && joined.params.is_empty() {
        joined.path = base.path;
        joined.params = base.params;
        if joined.query.is_empty() {
            joined.query = base.query;
        }
        return Ok(urlunparse(joined));
    }
    let mut base_parts: Vec<&str> = base.path.split('/').collect();
    if base_parts.last().is_some_and(|last| !last.is_empty()) {
        base_parts.pop();
    }
    let segments: Vec<&str> = if joined.path.starts_with('/') {
        joined.path.split('/').collect()
    } else {
        let all: Vec<&str> = base_parts
            .into_iter()
            .chain(joined.path.split('/'))
            .collect();
        match all.as_slice() {
            [first, middle @ .., last] => std::iter::once(*first)
                .chain(middle.iter().copied().filter(|segment| !segment.is_empty()))
                .chain(std::iter::once(*last))
                .collect(),
            [..] => all,
        }
    };
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if segments
        .last()
        .is_some_and(|last| matches!(*last, "." | ".."))
    {
        resolved.push("");
    }
    let path = resolved.join("/");
    joined.path = if path.is_empty() {
        "/".to_owned()
    } else {
        path
    };
    Ok(urlunparse(joined))
}

fn hex_value(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

pub fn unquote_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut pieces = bytes.split(|&byte| byte == b'%');
    let mut unquoted = pieces.next().unwrap_or_default().to_vec();
    for piece in pieces {
        match piece {
            [high, low, rest @ ..] if hex_value(*high).is_some() && hex_value(*low).is_some() => {
                let value = hex_value(*high).unwrap_or(0) * 16 + hex_value(*low).unwrap_or(0);
                unquoted.push(value);
                unquoted.extend_from_slice(rest);
            }
            [..] => {
                unquoted.push(b'%');
                unquoted.extend_from_slice(piece);
            }
        }
    }
    unquoted
}

pub fn unquote_to_bytes(text: &str) -> Vec<u8> {
    unquote_bytes(text.as_bytes())
}

pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let mut unquoted = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let ascii = rest.bytes().take_while(u8::is_ascii).count();
        let (run, after) = rest.split_at(ascii);
        unquoted.push_str(&String::from_utf8_lossy(&unquote_bytes(run.as_bytes())));
        let other = after
            .char_indices()
            .find(|(_, character)| character.is_ascii())
            .map_or(after.len(), |(index, _)| index);
        let (run, after) = after.split_at(other);
        unquoted.push_str(run);
        rest = after;
    }
    unquoted
}

pub fn unquote_plus(text: &str) -> String {
    unquote(&text.replace('+', " "))
}

pub fn parse_qs(query: &str) -> Vec<(String, Vec<String>)> {
    let mut parsed: Vec<(String, Vec<String>)> = Vec::new();
    for field in query.split('&').filter(|field| !field.is_empty()) {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        if value.is_empty() {
            continue;
        }
        let (name, value) = (unquote_plus(name), unquote_plus(value));
        match parsed.iter_mut().find(|(known, _)| *known == name) {
            Some((_, values)) => values.push(value),
            None => parsed.push((name, vec![value])),
        }
    }
    parsed
}

fn quote_with(text: &str, safe: &[u8]) -> String {
    let mut quoted = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) || safe.contains(&byte) {
            quoted.push(char::from(byte));
        } else {
            quoted.push_str(&format!("%{byte:02X}"));
        }
    }
    quoted
}

pub fn quote_plus(text: &str) -> String {
    if text.contains(' ') {
        quote_with(text, b" ").replace(' ', "+")
    } else {
        quote_with(text, b"")
    }
}
