use std::rc::Rc;

use betake_adapter_protocol::{ops, types::Cookie};
use betake_core::Deadline;
use betake_core::credentials::cookie_in_domain;
use betake_protocol::{FiniteF64, Integer, Object, Value, decode_payload};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::settings::VaultSettings;
use super::vault::VAULT_LINE_LIMIT;
use crate::broker::Broker;
use crate::engine::call;
use crate::json::{compact, text};
use crate::race::{First, first};

pub const SESSION_READ_COOKIES: &str = "session.read_cookies";
pub const READ_DOMAIN_COOKIES: &str = "read_domain_cookies";
const COOKIE_VERSION: i64 = 1;
const COOKIE_TIMEOUT_MS: u64 = 15_000;
const LONGEST_NAME: usize = 256;
const MOST_NAMES: usize = 64;
const LATEST_EXPIRY: f64 = 1.0e15;
const READ_CHUNK: usize = 4096;
const KNOWN_KEYS: [&str; 5] = ["v", "id", "op", "domain", "allowed_cookie_names"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CookieRefusal {
    #[error("the request is not one JSON object line")]
    Malformed,
    #[error("the request line is longer than 65536 bytes")]
    TooLong,
    #[error("the cookie socket speaks version 1")]
    Version,
    #[error("the cookie socket serves only session.read_cookies or read_domain_cookies")]
    UnknownOperation,
    #[error("domain must be a host name")]
    Domain,
    #[error("allowed_cookie_names must list 1 to 64 cookie names")]
    Names,
    #[error("session.read_cookies takes only v, id, op, domain and allowed_cookie_names")]
    UnknownArgument,
    #[error("the domain is not listed in BETAKE_COOKIE_BROKER_DOMAINS")]
    NotAllowed,
    #[error("the browser could not read its cookies")]
    Browser,
}

impl CookieRefusal {
    pub const fn code(self) -> &'static str {
        match self {
            Self::UnknownOperation | Self::NotAllowed => "forbidden",
            Self::Malformed
            | Self::TooLong
            | Self::Version
            | Self::Domain
            | Self::Names
            | Self::UnknownArgument
            | Self::Browser => "broker_error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieAsk {
    domain: String,
    names: Vec<String>,
}

fn host_name(domain: &str) -> Option<String> {
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    let plain = !domain.is_empty()
        && domain.len() <= 253
        && domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    plain.then_some(domain)
}

fn cookie_name(name: &Value) -> Option<String> {
    let Value::String(name) = name else {
        return None;
    };
    let name = name.to_utf8()?;
    let plain = !name.is_empty()
        && name.len() <= LONGEST_NAME
        && name.bytes().all(|byte| byte.is_ascii_graphic());
    plain.then_some(name)
}

fn word(line: &Object, key: &str) -> Option<String> {
    match line.get(key) {
        Some(Value::String(found)) => found.to_utf8(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::Float(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

fn version(line: &Object) -> Option<i64> {
    match line.get("v") {
        Some(Value::Integer(found)) => found.as_i64(),
        Some(
            Value::Null
            | Value::Bool(_)
            | Value::Float(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
        )
        | None => None,
    }
}

pub fn request_id(line: &[u8]) -> String {
    decode_payload(line)
        .ok()
        .and_then(|request| word(&request, "id"))
        .unwrap_or_default()
}

impl CookieAsk {
    pub fn parse(line: &[u8], settings: &VaultSettings) -> Result<Self, CookieRefusal> {
        let request = decode_payload(line).map_err(|_| CookieRefusal::Malformed)?;
        if word(&request, "id").is_none() {
            return Err(CookieRefusal::Malformed);
        }
        if version(&request) != Some(COOKIE_VERSION) {
            return Err(CookieRefusal::Version);
        }
        if !matches!(
            word(&request, "op").as_deref(),
            Some(SESSION_READ_COOKIES | READ_DOMAIN_COOKIES)
        ) {
            return Err(CookieRefusal::UnknownOperation);
        }
        let known = request.iter().all(|(name, _)| {
            KNOWN_KEYS
                .iter()
                .any(|known| name.to_utf8().as_deref() == Some(*known))
        });
        if !known {
            return Err(CookieRefusal::UnknownArgument);
        }
        let domain = word(&request, "domain")
            .and_then(|domain| host_name(&domain))
            .ok_or(CookieRefusal::Domain)?;
        let names: Vec<String> = match request.get("allowed_cookie_names") {
            Some(Value::Array(names)) => names.iter().map(cookie_name).collect::<Option<_>>(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Integer(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Object(_),
            )
            | None => None,
        }
        .filter(|names: &Vec<String>| !names.is_empty() && names.len() <= MOST_NAMES)
        .ok_or(CookieRefusal::Names)?;
        if !settings.cookie_domain_allowed(&domain) {
            return Err(CookieRefusal::NotAllowed);
        }
        Ok(Self { domain, names })
    }

    fn admits(&self, cookie: &Cookie) -> bool {
        cookie_in_domain(&cookie.domain, &self.domain) && self.names.contains(&cookie.name)
    }
}

fn whole_seconds(expires: Option<FiniteF64>) -> Option<i64> {
    let seconds = expires?.get().floor();
    (1.0..LATEST_EXPIRY)
        .contains(&seconds)
        .then_some(seconds as i64)
}

fn heading(id: &str, ok: bool) -> Object {
    let mut line = Object::new();
    line.insert("v", Value::Integer(Integer::from(COOKIE_VERSION)));
    line.insert("id", text(id));
    line.insert("ok", Value::Bool(ok));
    line
}

pub fn refused_line(id: &str, refusal: CookieRefusal) -> Object {
    let mut line = heading(id, false);
    line.insert("code", text(refusal.code()));
    line.insert("message", text(refusal.to_string()));
    line
}

pub fn cookie_line(id: &str, ask: &CookieAsk, cookies: &[Cookie]) -> Object {
    let mut earliest: Option<i64> = None;
    let mut listed = Vec::new();
    for cookie in cookies.iter().filter(|cookie| ask.admits(cookie)) {
        let expires = whole_seconds(cookie.expires);
        earliest = match (earliest, expires) {
            (Some(known), Some(found)) => Some(known.min(found)),
            (known, found) => known.or(found),
        };
        let mut entry = Object::new();
        entry.insert("name", text(cookie.name.as_str()));
        entry.insert("value", text(cookie.value.as_str()));
        entry.insert("domain", text(cookie.domain.as_str()));
        entry.insert("path", text(cookie.path.as_str()));
        if let Some(expires) = expires {
            entry.insert("expires_at", Value::Integer(Integer::from(expires)));
        }
        entry.insert("secure", Value::Bool(cookie.secure));
        entry.insert("http_only", Value::Bool(cookie.http_only));
        listed.push(Value::Object(entry));
    }
    let mut line = heading(id, true);
    line.insert("domain", text(ask.domain.as_str()));
    line.insert("cookies", Value::Array(listed));
    if let Some(earliest) = earliest {
        line.insert(
            "earliest_expires_at",
            Value::Integer(Integer::from(earliest)),
        );
    }
    line
}

enum Received {
    Line(Vec<u8>),
    TooLong,
    Ended,
}

struct LineReader {
    stream: UnixStream,
    pending: Vec<u8>,
}

impl LineReader {
    async fn next(&mut self) -> Received {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).take(end).collect();
                return if line.len() > VAULT_LINE_LIMIT {
                    Received::TooLong
                } else {
                    Received::Line(line)
                };
            }
            if self.pending.len() > VAULT_LINE_LIMIT {
                return Received::TooLong;
            }
            let mut chunk = [0_u8; READ_CHUNK];
            match self.stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return Received::Ended,
                Ok(read) => self
                    .pending
                    .extend_from_slice(chunk.get(..read).unwrap_or_default()),
            }
        }
    }
}

impl Broker {
    async fn read_domain_cookies(self: &Rc<Self>, id: &str, ask: &CookieAsk) -> Object {
        let read = async {
            let (link, _in_use) = self.use_browser().await.ok()?;
            let deadline = Deadline::new(self.clock.monotonic(), COOKIE_TIMEOUT_MS);
            call(
                &link,
                ops::ReadCookies {
                    domain: ask.domain.clone(),
                },
                Some(&deadline),
            )
            .await
            .ok()
        };
        match read.await {
            Some(cookies) => cookie_line(id, ask, &cookies),
            None => refused_line(id, CookieRefusal::Browser),
        }
    }

    async fn answer_cookie_line(self: &Rc<Self>, line: &[u8]) -> Object {
        let id = request_id(line);
        match CookieAsk::parse(line, &self.vault_settings) {
            Ok(ask) => self.read_domain_cookies(&id, &ask).await,
            Err(refusal) => refused_line(&id, refusal),
        }
    }

    async fn serve_cookies(self: Rc<Self>, stream: UnixStream) {
        let trusted = stream
            .peer_cred()
            .is_ok_and(|credentials| credentials.uid() == self.effective_uid);
        if !trusted {
            return;
        }
        let mut closing = self.closing.subscribe();
        let mut reader = LineReader {
            stream,
            pending: Vec::new(),
        };
        loop {
            let received = match first(reader.next(), closing.wait_for(|closing| *closing)).await {
                First::Left(received) => received,
                First::Right(_) => return,
            };
            let (answer, last) = match received {
                Received::Ended => return,
                Received::TooLong => (refused_line("", CookieRefusal::TooLong), true),
                Received::Line(line) => (self.answer_cookie_line(&line).await, false),
            };
            let Some(mut written) = compact(&answer) else {
                return;
            };
            written.push(b'\n');
            if reader.stream.write_all(&written).await.is_err() || last {
                return;
            }
        }
    }
}

pub async fn accept_cookies(broker: &Rc<Broker>, listener: &UnixListener) {
    loop {
        let Some(slot) = broker.connection_slot().await else {
            return;
        };
        if let Ok((stream, _)) = listener.accept().await {
            let served = Rc::clone(broker).serve_cookies(stream);
            broker.connections.spawn(async move {
                served.await;
                drop(slot);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::Cookie;
    use betake_core::credentials::OriginPolicy;
    use betake_protocol::FiniteF64;

    use super::{CookieAsk, CookieRefusal, cookie_line, refused_line, request_id};
    use crate::credentials::VaultSettings;

    fn settings() -> VaultSettings {
        VaultSettings {
            cookie_domains: vec!["example.com".to_owned()],
            policy: OriginPolicy::default(),
            ..VaultSettings::absent()
        }
    }

    fn cookie(name: &str, domain: &str, expires: Option<f64>) -> Cookie {
        Cookie {
            name: name.to_owned(),
            value: format!("{name}-value"),
            domain: domain.to_owned(),
            path: "/".to_owned(),
            expires: expires.and_then(FiniteF64::new),
            secure: true,
            http_only: true,
        }
    }

    fn shown(line: &betake_protocol::Object) -> String {
        String::from_utf8(crate::json::compact(line).expect("json")).expect("utf8")
    }

    #[test]
    fn only_listed_domains_and_named_cookies_are_asked_for() {
        let ask = |line: &str| CookieAsk::parse(line.as_bytes(), &settings());
        let wanted = |domain: &str, rest: &str| {
            format!(
                r#"{{"v":1,"id":"k1","op":"session.read_cookies","domain":"{domain}","allowed_cookie_names":["sid"]{rest}}}"#
            )
        };
        assert!(ask(&wanted("login.example.com", "")).is_ok());
        assert!(
            ask(r#"{"op":"session.read_cookies","v":1,"id":"k","allowed_cookie_names":["a"],"domain":"example.com"}"#)
                .is_ok()
        );
        assert_eq!(
            ask(&wanted("login.example.com", "")),
            ask(
                r#"{"v":1,"id":"k1","op":"read_domain_cookies","domain":"login.example.com","allowed_cookie_names":["sid"]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            ask(&wanted("example.org", ""))
        );
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            ask(&wanted("badexample.com", ""))
        );
        assert_eq!(Err(CookieRefusal::Domain), ask(&wanted("exa mple.com", "")));
        assert_eq!(
            Err(CookieRefusal::UnknownArgument),
            ask(&wanted("example.com", r#","all":true"#))
        );
        assert_eq!(
            Err(CookieRefusal::Names),
            ask(
                r#"{"v":1,"id":"k","op":"session.read_cookies","domain":"example.com","allowed_cookie_names":[]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::UnknownOperation),
            ask(r#"{"v":1,"id":"k","op":"fill.resolve"}"#)
        );
        assert_eq!(
            Err(CookieRefusal::Version),
            ask(r#"{"v":2,"id":"k","op":"session.read_cookies"}"#)
        );
        assert_eq!(Err(CookieRefusal::Malformed), ask("not json"));
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            CookieAsk::parse(
                wanted("example.com", "").as_bytes(),
                &VaultSettings::absent()
            )
        );
        assert_eq!("k1", request_id(wanted("x", "").as_bytes()));
        assert_eq!("", request_id(b"[1]"));
    }

    #[test]
    fn the_answer_is_latchs_ndjson_with_named_cookies_sent_to_the_host_and_the_earliest_expiry() {
        let ask = CookieAsk::parse(
            br#"{"v":1,"id":"k1","op":"session.read_cookies","domain":"app.example.com","allowed_cookie_names":["sid","csrf"]}"#,
            &settings(),
        )
        .expect("ask");
        let line = cookie_line(
            "k1",
            &ask,
            &[
                cookie("sid", ".example.com", Some(2_000_000_000.5)),
                cookie("csrf", "app.example.com", Some(1_900_000_000.0)),
                cookie("csrf", "other.example.com", Some(1_000.0)),
                cookie("csrf", "example.org", Some(1_000.0)),
                cookie("tracking", "app.example.com", Some(1_000.0)),
                cookie("sid", "app.example.com", None),
            ],
        );
        assert_eq!(
            concat!(
                r#"{"v":1,"id":"k1","ok":true,"domain":"app.example.com","cookies":["#,
                r#"{"name":"sid","value":"sid-value","domain":".example.com","path":"/","expires_at":2000000000,"secure":true,"http_only":true},"#,
                r#"{"name":"csrf","value":"csrf-value","domain":"app.example.com","path":"/","expires_at":1900000000,"secure":true,"http_only":true},"#,
                r#"{"name":"sid","value":"sid-value","domain":"app.example.com","path":"/","secure":true,"http_only":true}],"#,
                r#""earliest_expires_at":1900000000}"#
            ),
            shown(&line)
        );
        assert_eq!(
            r#"{"v":1,"id":"k1","ok":true,"domain":"app.example.com","cookies":[]}"#,
            shown(&cookie_line("k1", &ask, &[]))
        );
        assert_eq!(
            r#"{"v":1,"id":"k2","ok":false,"code":"forbidden","message":"the domain is not listed in BETAKE_COOKIE_BROKER_DOMAINS"}"#,
            shown(&refused_line("k2", CookieRefusal::NotAllowed))
        );
    }
}
