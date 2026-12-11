use std::rc::Rc;

use betake_adapter_protocol::{ops, types::Cookie};
use betake_core::Deadline;
use betake_core::credentials::cookie_in_domain;
use betake_protocol::{
    ErrorCode, Failure, FiniteF64, Integer, NonEmptyText, Object, Request, StableErrorCode,
    UnstableErrorCode, Value,
};

use super::settings::VaultSettings;
use crate::broker::Broker;
use crate::engine::call;
use crate::failure::RequestFailure;
use crate::json::text;

pub const READ_DOMAIN_COOKIES: &str = "read_domain_cookies";
const COOKIE_TIMEOUT_MS: u64 = 15_000;
const LONGEST_NAME: usize = 256;
const MOST_NAMES: usize = 64;
const LATEST_EXPIRY: f64 = 1.0e15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CookieRefusal {
    #[error("the vault role serves only read_domain_cookies")]
    UnknownOperation,
    #[error("domain must be a host name")]
    Domain,
    #[error("allowed_cookie_names must list 1 to 64 cookie names")]
    Names,
    #[error("read_domain_cookies takes only domain and allowed_cookie_names")]
    UnknownArgument,
    #[error("the domain is not listed in BETAKE_COOKIE_BROKER_DOMAINS")]
    NotAllowed,
}

impl CookieRefusal {
    pub fn failure(self) -> Option<Failure> {
        let code: ErrorCode = match self {
            Self::UnknownOperation => StableErrorCode::UnsupportedOperation.into(),
            Self::Domain | Self::Names | Self::UnknownArgument => {
                UnstableErrorCode::InvalidRequest.into()
            }
            Self::NotAllowed => StableErrorCode::InvalidTarget.into(),
        };
        Some(Failure {
            code,
            detail: NonEmptyText::new(self.to_string())?,
        })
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

impl CookieAsk {
    pub fn parse(request: &Request, settings: &VaultSettings) -> Result<Self, CookieRefusal> {
        if request.operation.text().to_utf8().as_deref() != Some(READ_DOMAIN_COOKIES) {
            return Err(CookieRefusal::UnknownOperation);
        }
        let known = request.arguments.iter().all(|(name, _)| {
            matches!(
                name.to_utf8().as_deref(),
                Some("domain" | "allowed_cookie_names")
            )
        });
        if !known {
            return Err(CookieRefusal::UnknownArgument);
        }
        let domain = match request.arguments.get("domain") {
            Some(Value::String(domain)) => domain.to_utf8().and_then(|domain| host_name(&domain)),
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
        .ok_or(CookieRefusal::Domain)?;
        let names: Vec<String> = match request.arguments.get("allowed_cookie_names") {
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

fn expiry(seconds: Option<i64>) -> Value {
    seconds.map_or(Value::Null, |seconds| {
        Value::Integer(Integer::from(seconds))
    })
}

pub fn cookie_result(ask: &CookieAsk, cookies: &[Cookie]) -> Object {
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
        entry.insert("expires_at", expiry(expires));
        listed.push(Value::Object(entry));
    }
    let mut result = Object::new();
    result.insert("domain", text(ask.domain.as_str()));
    result.insert("cookies", Value::Array(listed));
    result.insert("expires_at", expiry(earliest));
    result
}

impl Broker {
    pub async fn read_domain_cookies(
        self: &Rc<Self>,
        ask: &CookieAsk,
    ) -> Result<Object, RequestFailure> {
        let (link, _in_use) = self.use_browser().await?;
        let deadline = Deadline::new(self.clock.monotonic(), COOKIE_TIMEOUT_MS);
        let cookies = call(
            &link,
            ops::ReadCookies {
                domain: ask.domain.clone(),
            },
            Some(&deadline),
        )
        .await?;
        Ok(cookie_result(ask, &cookies))
    }
}

#[cfg(test)]
mod tests {
    use betake_adapter_protocol::types::Cookie;
    use betake_core::credentials::OriginPolicy;
    use betake_protocol::{
        FiniteF64, JsonString, NonEmptyText, Request, RequestId, Value, decode_payload,
    };

    use super::{CookieAsk, CookieRefusal, cookie_result};
    use crate::credentials::VaultSettings;

    fn settings() -> VaultSettings {
        VaultSettings {
            cookie_domains: vec!["example.com".to_owned()],
            policy: OriginPolicy::default(),
            ..VaultSettings::absent()
        }
    }

    fn request(operation: &str, arguments: &[u8]) -> Request {
        Request {
            request_id: RequestId::new(&JsonString::from("c1")).expect("request id"),
            operation: NonEmptyText::new(operation).expect("operation"),
            arguments: decode_payload(arguments).expect("arguments"),
            debug: false,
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

    #[test]
    fn only_listed_domains_and_named_cookies_are_asked_for() {
        let ask = |operation: &str, arguments: &[u8]| {
            CookieAsk::parse(&request(operation, arguments), &settings())
        };
        assert!(
            ask(
                "read_domain_cookies",
                br#"{"domain":"login.example.com","allowed_cookie_names":["sid"]}"#
            )
            .is_ok()
        );
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            ask(
                "read_domain_cookies",
                br#"{"domain":"example.org","allowed_cookie_names":["sid"]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            ask(
                "read_domain_cookies",
                br#"{"domain":"badexample.com","allowed_cookie_names":["sid"]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::Names),
            ask(
                "read_domain_cookies",
                br#"{"domain":"example.com","allowed_cookie_names":[]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::Domain),
            ask(
                "read_domain_cookies",
                br#"{"domain":"exa mple.com","allowed_cookie_names":["sid"]}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::UnknownArgument),
            ask(
                "read_domain_cookies",
                br#"{"domain":"example.com","allowed_cookie_names":["sid"],"all":true}"#
            )
        );
        assert_eq!(
            Err(CookieRefusal::UnknownOperation),
            ask("page.read", br#"{}"#)
        );
        assert_eq!(
            Err(CookieRefusal::NotAllowed),
            CookieAsk::parse(
                &request(
                    "read_domain_cookies",
                    br#"{"domain":"example.com","allowed_cookie_names":["sid"]}"#
                ),
                &VaultSettings::absent()
            )
        );
    }

    #[test]
    fn the_result_keeps_named_cookies_in_the_domain_and_the_earliest_expiry() {
        let ask = CookieAsk::parse(
            &request(
                "read_domain_cookies",
                br#"{"domain":"example.com","allowed_cookie_names":["sid","csrf"]}"#,
            ),
            &settings(),
        )
        .expect("ask");
        let result = cookie_result(
            &ask,
            &[
                cookie("sid", ".example.com", Some(2_000_000_000.5)),
                cookie("csrf", "app.example.com", Some(1_900_000_000.0)),
                cookie("csrf", "example.org", Some(1_000.0)),
                cookie("tracking", "example.com", Some(1_000.0)),
                cookie("sid", "example.com", None),
            ],
        );
        let Some(Value::Array(cookies)) = result.get("cookies") else {
            panic!("cookies listed");
        };
        assert_eq!(3, cookies.len());
        assert_eq!(
            Some(&Value::Integer(1_900_000_000_i64.into())),
            result.get("expires_at")
        );
        let shown = String::from_utf8(crate::json::compact(&result).expect("json")).expect("utf8");
        assert!(shown.contains("sid-value"), "{shown}");
        assert!(!shown.contains("tracking"));
        assert!(!shown.contains("example.org"));
        let empty = cookie_result(&ask, &[]);
        assert_eq!(Some(&Value::Null), empty.get("expires_at"));
        assert_eq!(Some(&Value::Array(Vec::new())), empty.get("cookies"));
    }
}
