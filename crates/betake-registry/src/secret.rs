const FIELD_PREFIX: &str = "field:";
const FIELD_NAME_LIMIT: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SecretKind {
    Username,
    Password,
    Totp,
    Field(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretKindError {
    #[error("{UNKNOWN_KIND}")]
    Unknown,
    #[error("{FIELD_NAME}")]
    FieldName,
}

const UNKNOWN_KIND: &str = "--secret must be username, password, totp or field:NAME";
const FIELD_NAME: &str =
    "field:NAME needs a name of letters, digits, '_', '-' or '.', at most 128 long";

impl SecretKindError {
    pub const fn refusal(self) -> &'static str {
        match self {
            Self::Unknown => UNKNOWN_KIND,
            Self::FieldName => FIELD_NAME,
        }
    }
}

impl SecretKind {
    pub fn parse(text: &str) -> Result<Self, SecretKindError> {
        match text {
            "username" => Ok(Self::Username),
            "password" => Ok(Self::Password),
            "totp" => Ok(Self::Totp),
            other => {
                let name = other
                    .strip_prefix(FIELD_PREFIX)
                    .ok_or(SecretKindError::Unknown)?;
                let plain = !name.is_empty()
                    && name.chars().count() <= FIELD_NAME_LIMIT
                    && name.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
                    });
                if plain {
                    Ok(Self::Field(name.to_owned()))
                } else {
                    Err(SecretKindError::FieldName)
                }
            }
        }
    }

    pub fn vault_field(&self) -> &str {
        match self {
            Self::Username => "username",
            Self::Password => "password",
            Self::Totp => "totp",
            Self::Field(name) => name,
        }
    }

    pub fn is_password(&self) -> bool {
        matches!(self, Self::Password)
    }
}

#[cfg(test)]
mod tests {
    use super::{SecretKind, SecretKindError};

    #[test]
    fn a_secret_kind_names_a_known_field_or_a_plain_custom_name() {
        assert_eq!(Ok(SecretKind::Password), SecretKind::parse("password"));
        assert_eq!(
            Ok(SecretKind::Field("account_number".to_owned())),
            SecretKind::parse("field:account_number")
        );
        assert_eq!(Err(SecretKindError::Unknown), SecretKind::parse("pin"));
        assert_eq!(Err(SecretKindError::FieldName), SecretKind::parse("field:"));
        assert_eq!(
            Err(SecretKindError::FieldName),
            SecretKind::parse("field:a b")
        );
    }
}
