use std::collections::HashSet;

use betake_adapter_protocol::FiniteF64;
use betake_adapter_protocol::types::Cookie;
use betake_cdp::protocol::storage;
use betake_core::credentials::cookie_in_domain;

pub(crate) fn cookies(reads: Vec<storage::Cookies>, domain: &str) -> Vec<Cookie> {
    let mut seen = HashSet::new();
    reads
        .into_iter()
        .flat_map(|read| read.cookies)
        .filter(|cookie| cookie_in_domain(&cookie.domain, domain))
        .filter(|cookie| {
            seen.insert((
                cookie.name.clone(),
                cookie.domain.clone(),
                cookie.path.clone(),
            ))
        })
        .map(|cookie| Cookie {
            expires: (!cookie.session)
                .then(|| FiniteF64::new(cookie.expires))
                .flatten(),
            name: cookie.name,
            value: cookie.value,
            domain: cookie.domain,
            path: cookie.path,
            secure: cookie.secure,
            http_only: cookie.http_only,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use betake_cdp::protocol::storage;
    use serde_json::json;

    use super::cookies;

    #[test]
    fn only_cookies_sent_to_the_host_are_read_and_a_session_cookie_has_no_expiry() {
        let read: storage::Cookies = serde_json::from_value(json!({"cookies": [
            {"name": "a", "value": "1", "domain": ".example.com", "path": "/", "expires": 1765410300.0,
             "httpOnly": true, "secure": true, "session": false},
            {"name": "b", "value": "2", "domain": "login.example.com", "path": "/", "expires": -1.0,
             "httpOnly": false, "secure": true, "session": true},
            {"name": "c", "value": "3", "domain": "other.test", "path": "/", "expires": -1.0,
             "httpOnly": false, "secure": false, "session": true},
            {"name": "d", "value": "4", "domain": "example.com", "path": "/", "expires": -1.0,
             "httpOnly": false, "secure": false, "session": true}
        ]}))
        .unwrap();
        let read = cookies(vec![read], "login.example.com");
        assert_eq!(
            vec!["a", "b"],
            read.iter()
                .map(|cookie| cookie.name.as_str())
                .collect::<Vec<_>>()
        );
        assert!(read.first().unwrap().expires.is_some());
        assert!(read.get(1).unwrap().expires.is_none());
    }

    #[test]
    fn cookies_of_every_browser_context_are_read_once_each() {
        let context = |cookies: serde_json::Value| -> storage::Cookies {
            serde_json::from_value(json!({ "cookies": cookies })).unwrap()
        };
        let default = context(json!([
            {"name": "sid", "value": "default", "domain": ".example.com", "path": "/",
             "expires": -1.0, "httpOnly": true, "secure": true, "session": true}]));
        let dedicated = context(json!([
            {"name": "sid", "value": "dedicated", "domain": ".example.com", "path": "/",
             "expires": -1.0, "httpOnly": true, "secure": true, "session": true},
            {"name": "sid", "value": "scoped", "domain": ".example.com", "path": "/app",
             "expires": -1.0, "httpOnly": true, "secure": true, "session": true},
            {"name": "auth", "value": "agent-tab", "domain": "api.example.com", "path": "/",
             "expires": -1.0, "httpOnly": true, "secure": true, "session": true}]));
        let read = cookies(vec![default, dedicated], "api.example.com");
        assert_eq!(
            vec![("sid", "default"), ("sid", "scoped"), ("auth", "agent-tab")],
            read.iter()
                .map(|cookie| (cookie.name.as_str(), cookie.value.as_str()))
                .collect::<Vec<_>>()
        );
    }
}
