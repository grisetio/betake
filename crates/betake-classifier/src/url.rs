use crate::ip::IpAddress;
use crate::unicode::{UnicodeData, UnicodeVersion};

const HTTP_SCHEMES: [&str; 2] = ["http", "https"];
const UNSAFE_URL_CHARACTERS: [char; 3] = ['\t', '\r', '\n'];
const NETLOC_DELIMITERS: [char; 3] = ['/', '?', '#'];
const NETLOC_IGNORED: [char; 4] = ['@', ':', '#', '?'];
const NETLOC_REFUSED_AFTER_NFKC: [char; 5] = ['/', '?', '#', '@', ':'];

fn is_scheme_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
}

pub fn http_hostname(data: &UnicodeData, url: &str) -> Option<String> {
    let url: String = url
        .trim_start_matches(|character| character <= ' ')
        .chars()
        .filter(|character| !UNSAFE_URL_CHARACTERS.contains(character))
        .collect();
    let (scheme, rest) = url.split_once(':')?;
    let starts_alphabetic = scheme
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic());
    if !starts_alphabetic || !scheme.chars().all(is_scheme_character) {
        return None;
    }
    if !HTTP_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
        return None;
    }
    let after_slashes = rest.strip_prefix("//")?;
    let netloc = after_slashes
        .split(NETLOC_DELIMITERS)
        .next()
        .unwrap_or_default();
    match (netloc.contains('['), netloc.contains(']')) {
        (true, true) => check_bracketed_netloc(netloc)?,
        (false, false) => {}
        (true, false) | (false, true) => return None,
    }
    check_netloc(data, netloc)?;
    hostname(data, netloc)
}

fn check_netloc(data: &UnicodeData, netloc: &str) -> Option<()> {
    if netloc.is_ascii() {
        return Some(());
    }
    let stripped: String = netloc
        .chars()
        .filter(|character| !NETLOC_IGNORED.contains(character))
        .collect();
    let normalized = data.nfkc(&stripped, UnicodeVersion::Current);
    if normalized != stripped && normalized.contains(NETLOC_REFUSED_AFTER_NFKC) {
        return None;
    }
    Some(())
}

fn host_and_port(netloc: &str) -> &str {
    netloc.rsplit_once('@').map_or(netloc, |(_, host)| host)
}

fn check_bracketed_netloc(netloc: &str) -> Option<()> {
    let host_and_port = host_and_port(netloc);
    let hostname = match host_and_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return None;
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return None;
            }
            hostname
        }
        None => host_and_port.split(':').next().unwrap_or_default(),
    };
    check_bracketed_host(hostname)
}

fn check_bracketed_host(hostname: &str) -> Option<()> {
    if let Some(future) = hostname.strip_prefix('v') {
        let (version, address) = future.split_once('.')?;
        let valid = !version.is_empty()
            && version.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !address.is_empty()
            && !address.contains('\n');
        return valid.then_some(());
    }
    match IpAddress::parse(hostname)? {
        IpAddress::V6 { .. } => Some(()),
        IpAddress::V4(_) => None,
    }
}

fn hostname(data: &UnicodeData, netloc: &str) -> Option<String> {
    let host_and_port = host_and_port(netloc);
    let hostname = match host_and_port.split_once('[') {
        Some((_, bracketed)) => bracketed.split(']').next().unwrap_or_default(),
        None => host_and_port.split(':').next().unwrap_or_default(),
    };
    if hostname.is_empty() {
        return None;
    }
    Some(match hostname.split_once('%') {
        Some((address, zone)) => format!("{}%{zone}", data.lower(address)),
        None => data.lower(hostname),
    })
}

const SCHEMES_WITH_PARAMS: [&str; 16] = [
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu",
    "sip", "sips", "mms", "sftp", "tel",
];
const SCHEMES_WITH_NETLOC: [&str; 27] = [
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
const FRAGMENT_DELIMITER: char = '#';
const PARAMS_DELIMITER: char = ';';

fn split_scheme(url: &str) -> (String, &str) {
    let Some((scheme, rest)) = url.split_once(':') else {
        return (String::new(), url);
    };
    let starts_alphabetic = scheme
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic());
    if starts_alphabetic && scheme.chars().all(is_scheme_character) {
        (scheme.to_ascii_lowercase(), rest)
    } else {
        (String::new(), url)
    }
}

fn split_params(path: &str) -> (&str, &str) {
    let last_segment = path.rfind('/').unwrap_or(0);
    let (before, segment) = path.split_at(last_segment);
    match segment.split_once(PARAMS_DELIMITER) {
        Some((kept, params)) => (path.split_at(before.len() + kept.len()).0, params),
        None => (path, ""),
    }
}

pub fn without_fragment(data: &UnicodeData, url: &str) -> Option<String> {
    if !url.contains(FRAGMENT_DELIMITER) {
        return Some(url.to_owned());
    }
    let cleaned: String = url
        .trim_start_matches(|character| character <= ' ')
        .chars()
        .filter(|character| !UNSAFE_URL_CHARACTERS.contains(character))
        .collect();
    let (scheme, rest) = split_scheme(&cleaned);
    let (netloc, rest) = match rest.strip_prefix("//") {
        Some(after_slashes) => {
            let end = after_slashes
                .find(NETLOC_DELIMITERS)
                .unwrap_or(after_slashes.len());
            let (netloc, rest) = after_slashes.split_at(end);
            match (netloc.contains('['), netloc.contains(']')) {
                (true, true) => check_bracketed_netloc(netloc)?,
                (false, false) => {}
                (true, false) | (false, true) => return None,
            }
            (netloc, rest)
        }
        None => ("", rest),
    };
    let rest = rest
        .split_once(FRAGMENT_DELIMITER)
        .map_or(rest, |(before, _)| before);
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    check_netloc(data, netloc)?;
    let (path, params) = if SCHEMES_WITH_PARAMS.contains(&scheme.as_str()) {
        split_params(path)
    } else {
        (path, "")
    };
    let mut rebuilt = path.to_owned();
    if !params.is_empty() {
        rebuilt = format!("{rebuilt}{PARAMS_DELIMITER}{params}");
    }
    if !netloc.is_empty() {
        if !rebuilt.is_empty() && !rebuilt.starts_with('/') {
            rebuilt.insert(0, '/');
        }
        rebuilt = format!("//{netloc}{rebuilt}");
    } else if rebuilt.starts_with("//")
        || (!scheme.is_empty()
            && SCHEMES_WITH_NETLOC.contains(&scheme.as_str())
            && (rebuilt.is_empty() || rebuilt.starts_with('/')))
    {
        rebuilt.insert_str(0, "//");
    }
    if !scheme.is_empty() {
        rebuilt = format!("{scheme}:{rebuilt}");
    }
    if !query.is_empty() {
        rebuilt = format!("{rebuilt}?{query}");
    }
    Some(rebuilt)
}
