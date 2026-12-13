use alloc::string::String;
use core::fmt;

use betake_protocol::Value;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::Violation;
use crate::wire::{AttachmentsIn, AttachmentsOut, Shape, Wire, string_value, text};

#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(String);

impl SecretText {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl Zeroize for SecretText {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl Drop for SecretText {
    fn drop(&mut self) {
        self.zeroize();
    }
}

impl ZeroizeOnDrop for SecretText {}

impl Wire for SecretText {
    fn shape() -> Shape {
        String::shape()
    }

    fn to_wire(&self, _: &mut AttachmentsOut) -> Value {
        string_value(&self.0)
    }

    fn from_wire(value: &Value, _: &mut AttachmentsIn) -> Result<Self, Violation> {
        text(value).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::SecretText;
    use crate::wire::{AttachmentsIn, AttachmentsOut, Shape, Wire};
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;
    use betake_protocol::{JsonString, Value};
    use zeroize::Zeroize;

    const SECRET: &str = "sk-live-0123456789abcdef";

    #[test]
    fn debug_never_shows_the_text() {
        let secret = SecretText::new(SECRET.into());
        assert_eq!("[REDACTED]", format!("{secret:?}"));
        assert_eq!("[REDACTED]", format!("{secret:#?}"));
    }

    #[test]
    fn it_travels_as_a_plain_string() {
        assert_eq!(Shape::Named("string"), SecretText::shape());
        let secret = SecretText::new(SECRET.into());
        let value = secret.to_wire(&mut AttachmentsOut::default());
        assert_eq!(Value::String(JsonString::from(SECRET)), value);
        let read = SecretText::from_wire(&value, &mut AttachmentsIn::new(Vec::new())).unwrap();
        assert_eq!(secret, read);
        assert_eq!(SECRET, read.as_str());
        assert_eq!(SECRET.len(), read.len());
        assert!(!read.is_empty());
    }

    #[test]
    fn a_refused_value_names_no_text() {
        let violation =
            SecretText::from_wire(&Value::Bool(true), &mut AttachmentsIn::new(Vec::new()))
                .unwrap_err();
        assert!(!format!("{violation} {violation:?}").contains("true"));
    }

    #[test]
    fn zeroize_empties_the_text() {
        let mut secret = SecretText::new(String::from(SECRET));
        secret.zeroize();
        assert!(secret.is_empty());
        assert_eq!("", secret.as_str());
    }
}
