use betake_adapter_protocol::types::CaptureVia;
use betake_protocol::JsonString;

use super::status::SecretKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub reference: JsonString,
    pub secret: SecretKind,
    pub item: Option<String>,
    pub purpose: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSecret {
    pub reference: Option<JsonString>,
    pub label: Option<String>,
    pub via: CaptureVia,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureReveal {
    pub reference: Option<JsonString>,
}
