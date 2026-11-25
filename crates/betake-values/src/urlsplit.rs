use std::net::{Ipv4Addr, Ipv6Addr};

const INTEGER_DIGIT_LIMIT: usize = 4300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Authority {
    pub(crate) hostname: Option<String>,
    pub(crate) port: Option<u16>,
    pub(crate) username: Option<String>,
}

fn is_scheme_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
}

fn partition(text: &str, separator: char) -> (&str, &str) {
    text.split_once(separator).unwrap_or((text, ""))
}

fn after_last(text: &str, separator: char) -> &str {
    text.rsplit_once(separator).map_or(text, |(_, after)| after)
}

pub(crate) fn authority(url: &str) -> Option<Authority> {
    let url: String = url
        .trim_start_matches(|character: char| character <= ' ')
        .chars()
        .filter(|character| !matches!(character, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    if let Some((scheme, after)) = rest.split_once(':')
        && scheme
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && scheme.chars().all(is_scheme_character)
    {
        rest = after;
    }
    let netloc = match rest.strip_prefix("//") {
        Some(after) => {
            after
                .split_at(after.find(['/', '?', '#']).unwrap_or(after.len()))
                .0
        }
        None => "",
    };
    let opens = netloc.contains('[');
    if opens != netloc.contains(']') {
        return None;
    }
    if opens {
        check_bracketed_netloc(netloc)?;
    }
    if !netloc.is_ascii() {
        return None;
    }
    let username = netloc
        .rsplit_once('@')
        .map(|(userinfo, _)| partition(userinfo, ':').0.to_owned());
    let hostinfo = after_last(netloc, '@');
    let (hostname, port) = match hostinfo.split_once('[') {
        Some((_, bracketed)) => {
            let (hostname, after) = partition(bracketed, ']');
            (hostname, partition(after, ':').1)
        }
        None => partition(hostinfo, ':'),
    };
    let hostname = (!hostname.is_empty()).then(|| {
        let (name, zone) = hostname.split_at(hostname.find('%').unwrap_or(hostname.len()));
        format!("{}{zone}", name.to_ascii_lowercase())
    });
    let port = if port.is_empty() {
        None
    } else {
        Some(port_number(port)?)
    };
    Some(Authority {
        hostname,
        port,
        username,
    })
}

fn port_number(port: &str) -> Option<u16> {
    if port.len() > INTEGER_DIGIT_LIMIT || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let significant = port.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    significant.parse().ok()
}

fn check_bracketed_netloc(netloc: &str) -> Option<()> {
    let hostname_and_port = after_last(netloc, '@');
    let hostname = match hostname_and_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return None;
            }
            let (hostname, port) = partition(bracketed, ']');
            if !port.is_empty() && !port.starts_with(':') {
                return None;
            }
            hostname
        }
        None => partition(hostname_and_port, ':').0,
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
    if hostname.parse::<Ipv4Addr>().is_ok() {
        return None;
    }
    let (address, scope) = match hostname.split_once('%') {
        Some((address, scope)) => (address, Some(scope)),
        None => (hostname, None),
    };
    if scope.is_some_and(|scope| scope.is_empty() || scope.contains('%')) {
        return None;
    }
    address.parse::<Ipv6Addr>().ok().map(|_| ())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use betake_protocol::{Object, Value, decode_payload};

    use super::{Authority, authority};

    fn text(entry: &Object, key: &str) -> Option<String> {
        let value = entry.get(key)?;
        if let Value::String(text) = value {
            return text.to_utf8();
        }
        assert_eq!(&Value::Null, value, "{key}");
        None
    }

    #[test]
    fn authorities_split_as_python_urlsplit_reads_them() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/values/web-addresses.json");
        let vectors = decode_payload(&std::fs::read(path).unwrap()).unwrap();
        let Some(Value::Array(entries)) = vectors.get("urlsplit") else {
            panic!("no urlsplit vectors");
        };
        assert!(!entries.is_empty());
        for entry in entries {
            let Value::Object(entry) = entry else {
                panic!("{entry:?}");
            };
            let input = text(entry, "input").unwrap();
            let expected = if entry.get("refused").is_some() {
                None
            } else {
                let port = if let Some(Value::Integer(port)) = entry.get("port") {
                    Some(port.as_str().parse().unwrap())
                } else {
                    assert_eq!(Some(&Value::Null), entry.get("port"), "{input:?}");
                    None
                };
                Some(Authority {
                    hostname: text(entry, "hostname"),
                    port,
                    username: text(entry, "username"),
                })
            };
            assert_eq!(expected, authority(&input), "{input:?}");
        }
    }
}
