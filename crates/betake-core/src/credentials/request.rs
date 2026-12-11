use betake_protocol::JsonString;
use betake_registry::Operation;

use super::status::SecretKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInGoal {
    Login,
    Fill {
        reference: JsonString,
        secret: SecretKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub goal: SignInGoal,
    pub item: Option<String>,
    pub purpose: Option<String>,
}

impl SignIn {
    pub const fn operation(&self) -> Operation {
        match self.goal {
            SignInGoal::Login => Operation::PageLogin,
            SignInGoal::Fill { .. } => Operation::PageFillSecret,
        }
    }

    pub fn reference(&self) -> Option<&JsonString> {
        match &self.goal {
            SignInGoal::Login => None,
            SignInGoal::Fill { reference, .. } => Some(reference),
        }
    }
}
