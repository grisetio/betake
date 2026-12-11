use serde::{Deserialize, Serialize};

use crate::command::{PageScope, command};
use crate::protocol::Empty;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuthenticatorId(String);

impl AuthenticatorId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enable {
    #[serde(rename = "enableUI")]
    pub enable_ui: bool,
}

command!(Enable => "WebAuthn.enable", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Disable {}

command!(Disable => "WebAuthn.disable", PageScope, Empty);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthenticatorProtocol {
    Ctap2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthenticatorTransport {
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualAuthenticatorOptions {
    pub protocol: AuthenticatorProtocol,
    pub transport: AuthenticatorTransport,
    pub has_resident_key: bool,
    pub has_user_verification: bool,
    pub is_user_verified: bool,
    pub automatic_presence_simulation: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AddVirtualAuthenticator {
    pub options: VirtualAuthenticatorOptions,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedAuthenticator {
    pub authenticator_id: AuthenticatorId,
}

command!(AddVirtualAuthenticator => "WebAuthn.addVirtualAuthenticator", PageScope, AddedAuthenticator);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    pub credential_id: String,
    pub is_resident_credential: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rp_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_handle: Option<String>,
    pub sign_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCredential {
    pub authenticator_id: AuthenticatorId,
    pub credential: Credential,
}

command!(AddCredential => "WebAuthn.addCredential", PageScope, Empty);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCredentials {
    pub authenticator_id: AuthenticatorId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Credentials {
    pub credentials: Vec<Credential>,
}

command!(GetCredentials => "WebAuthn.getCredentials", PageScope, Credentials);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveVirtualAuthenticator {
    pub authenticator_id: AuthenticatorId,
}

command!(RemoveVirtualAuthenticator => "WebAuthn.removeVirtualAuthenticator", PageScope, Empty);

#[cfg(test)]
mod tests {
    use super::{
        AddCredential, AddVirtualAuthenticator, AuthenticatorId, AuthenticatorProtocol,
        AuthenticatorTransport, Credential, Credentials, Enable, VirtualAuthenticatorOptions,
    };
    use serde_json::json;

    #[test]
    fn commands_carry_the_names_chrome_reads() {
        assert_eq!(
            json!({"enableUI": false}),
            serde_json::to_value(Enable { enable_ui: false }).unwrap()
        );
        assert_eq!(
            json!({"options": {"protocol": "ctap2", "transport": "internal", "hasResidentKey": true,
                "hasUserVerification": true, "isUserVerified": true, "automaticPresenceSimulation": true}}),
            serde_json::to_value(AddVirtualAuthenticator {
                options: VirtualAuthenticatorOptions {
                    protocol: AuthenticatorProtocol::Ctap2,
                    transport: AuthenticatorTransport::Internal,
                    has_resident_key: true,
                    has_user_verification: true,
                    is_user_verified: true,
                    automatic_presence_simulation: true,
                },
            })
            .unwrap()
        );
        assert_eq!(
            json!({"authenticatorId": "a1", "credential": {"credentialId": "Y3JlZA==",
                "isResidentCredential": true, "rpId": "example.com", "privateKey": "a2V5",
                "userHandle": "dXNlcg==", "signCount": 0}}),
            serde_json::to_value(AddCredential {
                authenticator_id: AuthenticatorId::new("a1"),
                credential: Credential {
                    credential_id: "Y3JlZA==".to_owned(),
                    is_resident_credential: true,
                    rp_id: Some("example.com".to_owned()),
                    private_key: Some("a2V5".to_owned()),
                    user_handle: Some("dXNlcg==".to_owned()),
                    sign_count: 0,
                },
            })
            .unwrap()
        );
        let read: Credentials = serde_json::from_value(json!({"credentials": [
            {"credentialId": "Y3JlZA==", "isResidentCredential": true, "signCount": 1}
        ]}))
        .unwrap();
        assert_eq!(1, read.credentials.first().unwrap().sign_count);
    }
}
