use serde::{Deserialize, Serialize};

use crate::command::{BrowserScope, command};
use crate::protocol::target::BrowserContextId;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCookies {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_context_id: Option<BrowserContextId>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub expires: f64,
    pub http_only: bool,
    pub secure: bool,
    pub session: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Cookies {
    pub cookies: Vec<Cookie>,
}

command!(GetCookies => "Storage.getCookies", BrowserScope, Cookies);

#[cfg(test)]
mod tests {
    use super::Cookies;
    use serde_json::json;

    #[test]
    fn a_cookie_reads_its_camel_case_fields() {
        let read: Cookies = serde_json::from_value(json!({"cookies": [{
            "name": "sid", "value": "v", "domain": ".example.com", "path": "/", "expires": -1.0,
            "size": 4, "httpOnly": true, "secure": true, "session": true, "priority": "Medium"
        }]}))
        .unwrap();
        let cookie = read.cookies.first().unwrap();
        assert!(cookie.session && cookie.http_only);
    }
}
