use std::collections::BTreeMap;
use std::ffi::OsString;
use std::net::Ipv4Addr;

use crate::pytext::decimal_value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxySettings {
    Environment {
        http: Option<String>,
        https: Option<String>,
        no_proxy: Option<String>,
    },
    System(SystemProxies),
}

impl ProxySettings {
    pub fn for_scheme(&self, scheme: Scheme) -> Option<&str> {
        let (http, https) = match self {
            Self::Environment { http, https, .. } => (http, https),
            Self::System(system) => (&system.http, &system.https),
        };
        match scheme {
            Scheme::Http => http.as_deref(),
            Scheme::Https => https.as_deref(),
        }
    }
}

const REQUEST_METHOD: &str = "REQUEST_METHOD";
const PROXY_SUFFIX: &str = "_proxy";

pub fn environment_proxies(variables: &[(OsString, OsString)]) -> BTreeMap<String, String> {
    let mut proxies = BTreeMap::new();
    let mut screened = Vec::new();
    for (name, value) in variables {
        let name = name.to_string_lossy();
        let characters: Vec<char> = name.chars().collect();
        let Some(split) = characters.len().checked_sub(PROXY_SUFFIX.len()) else {
            continue;
        };
        if characters[split] != '_'
            || characters[split + 1..]
                .iter()
                .collect::<String>()
                .to_lowercase()
                != "proxy"
        {
            continue;
        }
        let proxy_name = characters[..split]
            .iter()
            .collect::<String>()
            .to_lowercase();
        let value = value.to_string_lossy().into_owned();
        if !value.is_empty() {
            proxies.insert(proxy_name.clone(), value.clone());
        }
        screened.push((name.ends_with(PROXY_SUFFIX), value, proxy_name));
    }
    if variables.iter().any(|(name, _)| name == REQUEST_METHOD) {
        proxies.remove("http");
    }
    for (lowercase_suffix, value, proxy_name) in screened {
        if lowercase_suffix {
            if value.is_empty() {
                proxies.remove(&proxy_name);
            } else {
                proxies.insert(proxy_name, value);
            }
        }
    }
    proxies
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxies {
    pub http: Option<String>,
    pub https: Option<String>,
    pub exclude_simple: bool,
    pub exceptions: Vec<String>,
}

fn opens_block(text: &str) -> bool {
    let text = text.trim_end();
    text.starts_with('<') && text.ends_with("> {")
}

fn number(value: Option<&str>) -> Option<i64> {
    value?.trim().parse().ok()
}

impl SystemProxies {
    pub fn from_scutil(output: &str) -> Self {
        let mut fields: BTreeMap<&str, &str> = BTreeMap::new();
        let mut exceptions = Vec::new();
        let mut depth = 0_usize;
        let mut in_exceptions = false;
        for line in output.lines() {
            let line = line.trim_start();
            if line.trim_end() == "}" {
                depth = depth.saturating_sub(1);
                in_exceptions = false;
                continue;
            }
            let entry = line.split_once(" : ");
            let opens = opens_block(entry.map_or(line, |(_, value)| value));
            match (depth, entry) {
                (1, Some((key, value))) if opens => {
                    in_exceptions = key == "ExceptionsList" && value.starts_with("<array>");
                }
                (1, Some((key, value))) => {
                    fields.insert(key, value);
                }
                (2, Some((_, value))) if in_exceptions && !opens => {
                    exceptions.push(value.to_owned());
                }
                _ => {}
            }
            if opens {
                depth += 1;
            }
        }
        let proxy = |prefix: &str| {
            let enabled = number(fields.get(format!("{prefix}Enable").as_str()).copied())
                .is_some_and(|flag| flag != 0);
            let host = fields
                .get(format!("{prefix}Proxy").as_str())
                .filter(|_| enabled)?;
            Some(
                match number(fields.get(format!("{prefix}Port").as_str()).copied()) {
                    Some(port) => format!("http://{host}:{port}"),
                    None => format!("http://{host}"),
                },
            )
        };
        Self {
            http: proxy("HTTP"),
            https: proxy("HTTPS"),
            exclude_simple: number(fields.get("ExcludeSimpleHostnames").copied())
                .is_some_and(|flag| flag != 0),
            exceptions,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn read() -> Self {
        match std::process::Command::new("/usr/sbin/scutil")
            .arg("--proxy")
            .output()
        {
            Ok(output) if output.status.success() => {
                Self::from_scutil(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(_) | Err(_) => Self::default(),
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn read() -> Self {
        Self::default()
    }

    pub fn bypasses(&self, host: &str) -> bool {
        if !host.contains('.') && self.exclude_simple {
            return true;
        }
        let host_ip = host_only(host)
            .parse::<Ipv4Addr>()
            .ok()
            .map(|address| u128::from(u32::from(address)));
        for exception in &self.exceptions {
            if exception.is_empty() {
                continue;
            }
            match (address_prefix(exception), host_ip) {
                (Some((base, mask)), Some(host_ip)) => {
                    let Some(shift) = mask.and_then(|mask| 32_u32.checked_sub(mask)) else {
                        continue;
                    };
                    if host_ip >> shift == base >> shift {
                        return true;
                    }
                }
                _ => {
                    if fnmatch(host, exception) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

fn host_only(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        Some(_) | None => host,
    }
}

const SATURATED_PART: u128 = 1 << 64;

fn digit_run(characters: &[char], from: usize) -> Option<(u128, usize)> {
    let mut value = 0_u128;
    let mut end = from;
    while let Some(digit) = characters.get(end).copied().and_then(decimal_value) {
        value = (value * 10 + u128::from(digit)).min(SATURATED_PART);
        end += 1;
    }
    (end > from).then_some((value, end))
}

fn address_prefix(exception: &str) -> Option<(u128, Option<u32>)> {
    let characters: Vec<char> = exception.chars().collect();
    let (first, mut end) = digit_run(&characters, 0)?;
    let mut parts = vec![first];
    while characters.get(end) == Some(&'.') {
        let Some((part, next)) = digit_run(&characters, end + 1) else {
            break;
        };
        parts.push(part);
        end = next;
    }
    let mask = if characters.get(end) == Some(&'/') {
        digit_run(&characters, end + 1)
            .map(|(mask, _)| u32::try_from(mask).ok())
            .unwrap_or_else(|| u32::try_from(8 * parts.len()).ok())
    } else {
        u32::try_from(8 * parts.len()).ok()
    };
    parts.resize(4, 0);
    let base = (parts[0] << 24) | (parts[1] << 16) | (parts[2] << 8) | parts[3];
    Some((base, mask))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Glob {
    Star,
    Any,
    Never,
    Literal(char),
    Set {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Glob {
    fn matches(&self, character: char) -> bool {
        match self {
            Self::Star | Self::Any => true,
            Self::Never => false,
            Self::Literal(literal) => *literal == character,
            Self::Set { negated, ranges } => {
                ranges
                    .iter()
                    .any(|(first, last)| (*first..=*last).contains(&character))
                    != *negated
            }
        }
    }
}

fn bracket_chunks(pattern: &[char], start: usize, end: usize) -> Vec<Vec<char>> {
    let stuff = &pattern[start..end];
    if !stuff.contains(&'-') {
        return vec![stuff.to_vec()];
    }
    let mut chunks: Vec<Vec<char>> = Vec::new();
    let mut from = start;
    let mut search = if pattern[start] == '!' {
        start + 2
    } else {
        start + 1
    };
    while let Some(hyphen) = (search..end).find(|&index| pattern[index] == '-') {
        chunks.push(pattern[from..hyphen].to_vec());
        from = hyphen + 1;
        search = hyphen + 3;
    }
    let chunk = pattern[from..end].to_vec();
    if !chunk.is_empty() {
        chunks.push(chunk);
    } else if let Some(last) = chunks.last_mut() {
        last.push('-');
    }
    for index in (1..chunks.len()).rev() {
        if let (Some(&last), Some(&first)) = (chunks[index - 1].last(), chunks[index].first())
            && last > first
        {
            let following = chunks.remove(index);
            let previous = &mut chunks[index - 1];
            previous.pop();
            previous.extend_from_slice(&following[1..]);
        }
    }
    chunks
}

fn bracket(pattern: &[char], start: usize, end: usize) -> Glob {
    let chunks = bracket_chunks(pattern, start, end);
    let mut members: Vec<Option<char>> = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if index > 0 {
            members.push(None);
        }
        members.extend(chunk.iter().copied().map(Some));
    }
    let negated = members.first() == Some(&Some('!'));
    if negated {
        members.remove(0);
    }
    if members.is_empty() {
        return if negated { Glob::Any } else { Glob::Never };
    }
    let mut ranges = Vec::new();
    let mut position = 0;
    while let Some(&member) = members.get(position) {
        let first = member.unwrap_or('-');
        match (member, members.get(position + 1), members.get(position + 2)) {
            (Some(_), Some(None), Some(&Some(last))) => {
                ranges.push((first, last));
                position += 3;
            }
            _ => {
                ranges.push((first, first));
                position += 1;
            }
        }
    }
    Glob::Set { negated, ranges }
}

fn globs(pattern: &str) -> Vec<Glob> {
    let pattern: Vec<char> = pattern.chars().collect();
    let mut items = Vec::new();
    let mut index = 0;
    while let Some(&character) = pattern.get(index) {
        index += 1;
        match character {
            '*' => {
                if items.last() != Some(&Glob::Star) {
                    items.push(Glob::Star);
                }
            }
            '?' => items.push(Glob::Any),
            '[' => {
                let mut end = index;
                if pattern.get(end) == Some(&'!') {
                    end += 1;
                }
                if pattern.get(end) == Some(&']') {
                    end += 1;
                }
                while pattern.get(end).is_some_and(|&next| next != ']') {
                    end += 1;
                }
                if end >= pattern.len() {
                    items.push(Glob::Literal('['));
                } else {
                    items.push(bracket(&pattern, index, end));
                    index = end + 1;
                }
            }
            _ => items.push(Glob::Literal(character)),
        }
    }
    items
}

fn fnmatch(name: &str, pattern: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let items = globs(pattern);
    let (mut at_name, mut at_item) = (0, 0);
    let mut resume: Option<(usize, usize)> = None;
    loop {
        match items.get(at_item) {
            Some(Glob::Star) => {
                resume = Some((at_item, at_name));
                at_item += 1;
                continue;
            }
            Some(item) if name.get(at_name).is_some_and(|&next| item.matches(next)) => {
                at_name += 1;
                at_item += 1;
                continue;
            }
            None if at_name == name.len() => return true,
            Some(_) | None => {}
        }
        match resume {
            Some((star, from)) if from < name.len() => {
                resume = Some((star, from + 1));
                at_item = star + 1;
                at_name = from + 1;
            }
            Some(_) | None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SystemProxies, environment_proxies, fnmatch};
    use std::ffi::OsString;

    const SCUTIL: &str = "<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : 10.1
    3 : api.github.co?
  }
  ExcludeSimpleHostnames : 1
  HTTPEnable : 1
  HTTPPort : 3128
  HTTPProxy : web.example
  HTTPSEnable : 1
  HTTPSPort : 8443
  HTTPSProxy : proxy.example
  __SCOPED__ : <dictionary> {
    en0 : <dictionary> {
      HTTPSProxy : scoped.example
    }
  }
}
";

    fn variables(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect()
    }

    #[test]
    fn any_proxy_variable_keeps_urllib_off_the_system_settings() {
        let only_no_proxy = environment_proxies(&variables(&[("NO_PROXY", "x"), ("HOME", "/")]));
        assert_eq!(Some(&"x".to_owned()), only_no_proxy.get("no"));
        let lowercase_wins = environment_proxies(&variables(&[
            ("HTTPS_PROXY", "http://upper"),
            ("https_proxy", ""),
            ("http_proxy", "http://web"),
        ]));
        assert_eq!(None, lowercase_wins.get("https"));
        assert_eq!(Some(&"http://web".to_owned()), lowercase_wins.get("http"));
        let cgi = environment_proxies(&variables(&[
            ("HTTP_PROXY", "http://header"),
            ("REQUEST_METHOD", "GET"),
        ]));
        assert!(cgi.is_empty());
        let bare = environment_proxies(&variables(&[("_proxy", "x"), ("PROXY", "x")]));
        assert_eq!(
            vec![("", "x")],
            bare.iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn scutil_settings_become_the_proxy_urllib_reads() {
        let system = SystemProxies::from_scutil(SCUTIL);
        assert_eq!(Some("http://proxy.example:8443"), system.https.as_deref());
        assert_eq!(Some("http://web.example:3128"), system.http.as_deref());
        assert!(system.exclude_simple);
        assert_eq!(
            vec!["*.local", "169.254/16", "10.1", "api.github.co?"],
            system.exceptions
        );
        assert_eq!(
            SystemProxies::default(),
            SystemProxies::from_scutil("<dictionary> {\n}\n")
        );
        let disabled =
            SystemProxies::from_scutil(&SCUTIL.replace("HTTPSEnable : 1", "HTTPSEnable : 0"));
        assert_eq!(None, disabled.https);
    }

    #[test]
    fn system_exceptions_bypass_like_urllib_on_macos() {
        let system = SystemProxies::from_scutil(SCUTIL);
        assert!(system.bypasses("printer"));
        assert!(system.bypasses("box.local"));
        assert!(system.bypasses("169.254.3.4"));
        assert!(system.bypasses("10.1.200.1:443"));
        assert!(!system.bypasses("10.2.0.1"));
        assert!(system.bypasses("api.github.com"));
        assert!(!system.bypasses("archive.mozilla.org"));
        assert!(!system.bypasses("010.1.0.1"));
        let wide = SystemProxies {
            exceptions: vec![
                "10/99".to_owned(),
                "1.2.3.4.5".to_owned(),
                "99999999999999999999999.0".to_owned(),
            ],
            ..SystemProxies::default()
        };
        assert!(!wide.bypasses("10.0.0.1"));
        assert!(!wide.bypasses("1.2.3.4"));
        assert!(!wide.bypasses("printer"));
    }

    #[test]
    fn exception_patterns_match_like_fnmatch() {
        assert!(fnmatch("a.mozilla.org", "*.mozilla.org"));
        assert!(!fnmatch("mozilla.org", "*.mozilla.org"));
        assert!(fnmatch("x1", "x[0-9]"));
        assert!(!fnmatch("x1", "x[!0-9]"));
        assert!(fnmatch("x-", "x[a-]"));
        assert!(fnmatch("x[", "x["));
        assert!(fnmatch("x]", "x[]]"));
        assert!(fnmatch("xb", "x[!]a]"));
        assert!(!fnmatch("xc", "x[z-a]"));
        assert!(fnmatch("xA", "x[A]"));
        assert!(!fnmatch("xa", "x[A]"));
        assert!(fnmatch("a.b.c", "a*c"));
        assert!(!fnmatch("abc", "a*b"));
    }
}
