use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use betake_adapter_protocol::FiniteF64;
use betake_adapter_protocol::types::{Cookie, PasskeyCredential};
use betake_cdp::Page as CdpPage;
use betake_cdp::protocol::storage;
use betake_cdp::protocol::webauthn::{
    AddCredential, AddVirtualAuthenticator, AuthenticatorId, AuthenticatorProtocol,
    AuthenticatorTransport, Credential, Disable, Enable, GetCredentials,
    RemoveVirtualAuthenticator, VirtualAuthenticatorOptions,
};
use betake_core::credentials::cookie_in_domain;
use betake_lab_adapter::Failure;

use crate::error::map_failure;

const MALFORMED_KEY: &str = "the passkey is not base64url";

fn standard(base64url: &str) -> Result<String, Failure> {
    URL_SAFE_NO_PAD
        .decode(base64url.trim_end_matches('='))
        .map(|bytes| STANDARD.encode(bytes))
        .map_err(|_| Failure::Engine(MALFORMED_KEY.to_owned()))
}

pub(crate) async fn add(
    cdp: &CdpPage,
    credential: &PasskeyCredential,
) -> Result<AuthenticatorId, Failure> {
    let stored = Credential {
        credential_id: standard(&credential.credential_id)?,
        is_resident_credential: true,
        rp_id: Some(credential.rp_id.clone()),
        private_key: Some(standard(&credential.private_key)?),
        user_handle: Some(standard(&credential.user_handle)?),
        sign_count: credential.sign_count,
    };
    cdp.call(Enable { enable_ui: false })
        .await
        .map_err(map_failure)?;
    let added = cdp
        .call(AddVirtualAuthenticator {
            options: VirtualAuthenticatorOptions {
                protocol: AuthenticatorProtocol::Ctap2,
                transport: AuthenticatorTransport::Internal,
                has_resident_key: true,
                has_user_verification: true,
                is_user_verified: true,
                automatic_presence_simulation: true,
            },
        })
        .await
        .map_err(map_failure);
    let id = match added {
        Ok(added) => added.authenticator_id,
        Err(failure) => {
            drop(cdp.call(Disable {}).await);
            return Err(failure);
        }
    };
    let stored = cdp
        .call(AddCredential {
            authenticator_id: id.clone(),
            credential: stored,
        })
        .await
        .map_err(map_failure);
    if let Err(failure) = stored {
        drop(remove(cdp, id).await);
        return Err(failure);
    }
    Ok(id)
}

pub(crate) async fn used(
    cdp: &CdpPage,
    id: &AuthenticatorId,
    sign_count: i64,
) -> Result<bool, Failure> {
    let held = cdp
        .call(GetCredentials {
            authenticator_id: id.clone(),
        })
        .await
        .map_err(map_failure)?;
    Ok(held
        .credentials
        .iter()
        .any(|credential| credential.sign_count > sign_count))
}

pub(crate) async fn remove(cdp: &CdpPage, id: AuthenticatorId) -> Result<(), Failure> {
    let removed = cdp
        .call(RemoveVirtualAuthenticator {
            authenticator_id: id,
        })
        .await
        .map_err(map_failure);
    let disabled = cdp.call(Disable {}).await.map_err(map_failure);
    removed?;
    disabled?;
    Ok(())
}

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

    use super::{cookies, standard};

    #[test]
    fn base64url_keys_reach_chrome_as_standard_base64() {
        assert_eq!("+/8=", standard("-_8").unwrap());
        assert!(standard("not base64!").is_err());
    }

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
