use crate::unicode::is_netloc_breaker;

const SCHEME_PUNCTUATION: &str = "+-.";
const UNSAFE_BYTES: [char; 3] = ['\t', '\r', '\n'];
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
const IPV6_MAX_CHARS: usize = 45;
const HEXTETS: usize = 8;
const MAX_PORT: u32 = 65_535;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the URL is not one Python's urlsplit accepts")]
pub(crate) struct InvalidUrl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SplitUrl {
    pub(crate) scheme: String,
    pub(crate) netloc: String,
    pub(crate) path: String,
    pub(crate) query: String,
}

fn is_c0_or_space(character: char) -> bool {
    character <= ' '
}

fn is_scheme_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || SCHEME_PUNCTUATION.contains(character)
}

fn partition(text: &str, separator: char) -> (&str, bool, &str) {
    match text.split_once(separator) {
        Some((before, after)) => (before, true, after),
        None => (text, false, ""),
    }
}

fn rpartition_tail(text: &str, separator: char) -> &str {
    text.rsplit_once(separator).map_or(text, |(_, after)| after)
}

pub(crate) fn urlsplit(url: &str) -> Result<SplitUrl, InvalidUrl> {
    let url: String = url
        .trim_start_matches(is_c0_or_space)
        .chars()
        .filter(|character| !UNSAFE_BYTES.contains(character))
        .collect();
    let mut scheme = String::new();
    let mut rest = url.as_str();
    if let Some(colon) = rest.find(':')
        && colon > 0
        && rest
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
        && let Some((name, after)) = rest.split_at_checked(colon)
        && name.chars().all(is_scheme_char)
    {
        scheme = name.to_ascii_lowercase();
        rest = after.get(1..).unwrap_or("");
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (found, tail) = after.split_at_checked(end).unwrap_or((after, ""));
        netloc = found;
        rest = tail;
        let opens = netloc.contains('[');
        let closes = netloc.contains(']');
        if opens != closes {
            return Err(InvalidUrl);
        }
        if opens {
            check_bracketed_netloc(netloc)?;
        }
    }
    let (rest, _, _) = partition(rest, '#');
    let (path, _, query) = partition(rest, '?');
    check_netloc(netloc)?;
    Ok(SplitUrl {
        scheme,
        netloc: netloc.to_owned(),
        path: path.to_owned(),
        query: query.to_owned(),
    })
}

fn check_netloc(netloc: &str) -> Result<(), InvalidUrl> {
    if netloc
        .chars()
        .any(|character| is_netloc_breaker(u32::from(character)))
    {
        return Err(InvalidUrl);
    }
    Ok(())
}

fn check_bracketed_netloc(netloc: &str) -> Result<(), InvalidUrl> {
    let host_and_port = rpartition_tail(netloc, '@');
    let (before, opened, bracketed) = partition(host_and_port, '[');
    let host = if opened {
        if !before.is_empty() {
            return Err(InvalidUrl);
        }
        let (host, _, port) = partition(bracketed, ']');
        if !port.is_empty() && !port.starts_with(':') {
            return Err(InvalidUrl);
        }
        host
    } else {
        partition(host_and_port, ':').0
    };
    check_bracketed_host(host)
}

fn check_bracketed_host(host: &str) -> Result<(), InvalidUrl> {
    let valid = match host.strip_prefix('v') {
        Some(future) => is_ip_future(future),
        None => !is_ipv4(host) && is_ipv6(host),
    };
    if valid { Ok(()) } else { Err(InvalidUrl) }
}

fn is_ip_future(after_v: &str) -> bool {
    let digits = after_v
        .find(|character: char| !character.is_ascii_hexdigit())
        .unwrap_or(after_v.len());
    let rest = after_v.get(digits..).unwrap_or("");
    digits > 0
        && rest
            .strip_prefix('.')
            .is_some_and(|tail| !tail.is_empty() && !tail.contains('\n'))
}

fn is_ipv4(text: &str) -> bool {
    !text.contains('/') && ipv4_octets(text).is_some()
}

fn ipv4_octets(text: &str) -> Option<[u8; 4]> {
    let octets: Vec<&str> = text.split('.').collect();
    let [first, second, third, fourth] = octets.as_slice() else {
        return None;
    };
    Some([octet(first)?, octet(second)?, octet(third)?, octet(fourth)?])
}

fn octet(text: &str) -> Option<u8> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) || text.len() > 3 {
        return None;
    }
    if text != "0" && text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

fn is_ipv6(text: &str) -> bool {
    if text.contains('/') {
        return false;
    }
    let (address, scoped, scope) = partition(text, '%');
    if scoped && (scope.is_empty() || scope.contains('%')) {
        return false;
    }
    ipv6_hextets(address).is_some()
}

fn ipv6_hextets(address: &str) -> Option<()> {
    if address.is_empty() || address.chars().count() > IPV6_MAX_CHARS {
        return None;
    }
    let mut parts: Vec<String> = address
        .splitn(HEXTETS + 2, ':')
        .map(str::to_owned)
        .collect();
    if parts.len() < 3 {
        return None;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let octets = ipv4_octets(&parts.pop()?)?;
        let [a, b, c, d] = octets.map(u16::from);
        parts.push(format!("{:x}", (a << 8) | b));
        parts.push(format!("{:x}", (c << 8) | d));
    }
    if parts.len() > HEXTETS + 1 {
        return None;
    }
    let inner = parts.get(1..parts.len() - 1).unwrap_or(&[]);
    let mut skip = None;
    for (offset, part) in inner.iter().enumerate() {
        if part.is_empty() {
            if skip.is_some() {
                return None;
            }
            skip = Some(offset + 1);
        }
    }
    let first_empty = parts.first().is_some_and(String::is_empty);
    let last_empty = parts.last().is_some_and(String::is_empty);
    let (high, low) = match skip {
        Some(skip) => {
            let mut high = skip;
            let mut low = parts.len() - skip - 1;
            if first_empty {
                high -= 1;
                if high > 0 {
                    return None;
                }
            }
            if last_empty {
                low -= 1;
                if low > 0 {
                    return None;
                }
            }
            if HEXTETS < high + low + 1 {
                return None;
            }
            (high, low)
        }
        None => {
            if parts.len() != HEXTETS || first_empty || last_empty {
                return None;
            }
            (parts.len(), 0)
        }
    };
    let leading = parts.get(..high).unwrap_or(&[]);
    let trailing = parts.get(parts.len() - low..).unwrap_or(&[]);
    leading
        .iter()
        .chain(trailing)
        .all(|part| is_hextet(part))
        .then_some(())
}

fn is_hextet(part: &str) -> bool {
    !part.is_empty() && part.len() <= 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl SplitUrl {
    fn host_info(&self) -> (&str, &str) {
        let host_info = rpartition_tail(&self.netloc, '@');
        let (_, opened, bracketed) = partition(host_info, '[');
        if opened {
            let (host, _, after) = partition(bracketed, ']');
            (host, partition(after, ':').2)
        } else {
            let (host, _, port) = partition(host_info, ':');
            (host, port)
        }
    }

    pub(crate) fn hostname(&self) -> String {
        let (host, _) = self.host_info();
        match host.split_once('%') {
            Some((name, zone)) => format!("{}%{zone}", name.to_lowercase()),
            None => host.to_lowercase(),
        }
    }

    pub(crate) fn port(&self) -> Result<Option<u32>, InvalidUrl> {
        let (_, port) = self.host_info();
        if port.is_empty() {
            return Ok(None);
        }
        if !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(InvalidUrl);
        }
        let significant = port.trim_start_matches('0');
        if significant.len() > 5 {
            return Err(InvalidUrl);
        }
        let number = if significant.is_empty() {
            0
        } else {
            significant.parse().map_err(|_| InvalidUrl)?
        };
        if number > MAX_PORT {
            return Err(InvalidUrl);
        }
        Ok(Some(number))
    }
}

pub(crate) fn parse_qsl(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|field| !field.is_empty())
        .map(|field| {
            let (name, _, value) = partition(field, '=');
            (unquote_plus(name), unquote_plus(value))
        })
        .collect()
}

fn unquote_plus(text: &str) -> String {
    let text = text.replace('+', " ");
    if !text.contains('%') {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let ascii = rest
            .find(|character: char| !character.is_ascii())
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at_checked(ascii).unwrap_or((rest, ""));
        out.push_str(&String::from_utf8_lossy(&unquote_bytes(run.as_bytes())));
        let other = tail
            .find(|character: char| character.is_ascii())
            .unwrap_or(tail.len());
        let (kept, tail) = tail.split_at_checked(other).unwrap_or((tail, ""));
        out.push_str(kept);
        rest = tail;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

fn unquote_bytes(run: &[u8]) -> Vec<u8> {
    let mut bits = run.split(|&byte| byte == b'%');
    let mut out = bits.next().unwrap_or(&[]).to_vec();
    for bit in bits {
        let escaped = match bit {
            [high, low, rest @ ..] => hex_value(*high)
                .zip(hex_value(*low))
                .map(|(high, low)| ((high << 4) | low, rest)),
            _ => None,
        };
        match escaped {
            Some((value, rest)) => {
                out.push(value);
                out.extend_from_slice(rest);
            }
            None => {
                out.push(b'%');
                out.extend_from_slice(bit);
            }
        }
    }
    out
}

pub(crate) fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str) -> String {
    let mut url = if !netloc.is_empty() {
        let slash = if path.is_empty() || path.starts_with('/') {
            ""
        } else {
            "/"
        };
        format!("//{netloc}{slash}{path}")
    } else if path.starts_with("//")
        || (!scheme.is_empty()
            && USES_NETLOC.contains(&scheme)
            && (path.is_empty() || path.starts_with('/')))
    {
        format!("//{path}")
    } else {
        path.to_owned()
    };
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    url
}
