use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SplitError {
    #[error("No closing quotation")]
    Unclosed,
    #[error("No escaped character")]
    Unescaped,
}

fn is_safe(character: char) -> bool {
    character.is_ascii_alphanumeric() || "_@%+=:,./-".contains(character)
}

pub fn quote(word: &str) -> String {
    if word.is_empty() {
        return "''".to_owned();
    }
    if word.chars().all(is_safe) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\"'\"'"))
}

pub fn join<S: AsRef<str>>(words: &[S]) -> String {
    words
        .iter()
        .map(|word| quote(word.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn split(text: &str) -> Result<Vec<String>, SplitError> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            ' ' | '\t' | '\r' | '\n' => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '\\' => {
                word.push(characters.next().ok_or(SplitError::Unescaped)?);
                started = true;
            }
            '\'' => {
                started = true;
                loop {
                    match characters.next().ok_or(SplitError::Unclosed)? {
                        '\'' => break,
                        other => word.push(other),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match characters.next().ok_or(SplitError::Unclosed)? {
                        '"' => break,
                        '\\' => match characters.next().ok_or(SplitError::Unescaped)? {
                            escaped @ ('"' | '\\') => word.push(escaped),
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                }
            }
            other => {
                word.push(other);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::{SplitError, join, quote, split};

    #[test]
    fn quoting_follows_python_shlex() {
        assert_eq!("''", quote(""));
        assert_eq!("a/b.c-d_e@f%g+h=i:j,k", quote("a/b.c-d_e@f%g+h=i:j,k"));
        assert_eq!("'a b'", quote("a b"));
        assert_eq!("'it'\"'\"'s'", quote("it's"));
        assert_eq!("ci/tier1 package", join(&["ci/tier1", "package"]));
    }

    #[test]
    fn splitting_follows_python_shlex() {
        assert_eq!(
            Ok(vec![
                "a".to_owned(),
                "b c".to_owned(),
                "d\"e".to_owned(),
                "\\f".to_owned(),
                String::new()
            ]),
            split("a 'b c' \"d\\\"e\" \"\\f\" ''")
        );
        assert_eq!(Ok(vec!["#x".to_owned()]), split("#x"));
        assert_eq!(Err(SplitError::Unclosed), split("'open"));
        assert_eq!(Err(SplitError::Unescaped), split("end\\"));
    }
}
