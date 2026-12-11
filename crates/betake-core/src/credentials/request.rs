use betake_protocol::JsonString;

use super::status::SecretKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub reference: JsonString,
    pub secret: SecretKind,
    pub item: Option<String>,
    pub purpose: Option<String>,
}
