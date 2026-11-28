#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UsageError {
    #[error("{option} needs a value; usage: {usage}")]
    MissingValue { option: String, usage: &'static str },
    #[error("unknown option {option}; usage: {usage}")]
    UnknownOption { option: String, usage: &'static str },
    #[error("{option} is required; usage: {usage}")]
    Required {
        option: &'static str,
        usage: &'static str,
    },
    #[error("{problem}; usage: {usage}")]
    Positionals {
        problem: &'static str,
        usage: &'static str,
    },
    #[error("{option} {value:?} is not {kind}; usage: {usage}")]
    Invalid {
        option: &'static str,
        value: String,
        kind: &'static str,
        usage: &'static str,
    },
}

pub struct Spec {
    pub usage: &'static str,
    pub options: &'static [&'static str],
    pub least: usize,
    pub most: Option<usize>,
}

pub struct Parsed {
    usage: &'static str,
    positional: Vec<String>,
    values: Vec<(&'static str, String)>,
}

pub enum Outcome {
    Help(&'static str),
    Parsed(Parsed),
}

impl Spec {
    pub fn parse(&self, arguments: &[String]) -> Result<Outcome, UsageError> {
        let mut positional = Vec::new();
        let mut values = Vec::new();
        let mut words = arguments.iter();
        let mut options_end = false;
        while let Some(word) = words.next() {
            if options_end || !word.starts_with("--") && word != "-h" {
                positional.push(word.clone());
                continue;
            }
            if word == "--" {
                options_end = true;
                continue;
            }
            if word == "--help" || word == "-h" {
                return Ok(Outcome::Help(self.usage));
            }
            let (name, inline) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            let Some(option) = self.options.iter().copied().find(|known| *known == name) else {
                return Err(UsageError::UnknownOption {
                    option: name.to_owned(),
                    usage: self.usage,
                });
            };
            let value = match inline {
                Some(value) => value,
                None => words
                    .next()
                    .cloned()
                    .ok_or_else(|| UsageError::MissingValue {
                        option: option.to_owned(),
                        usage: self.usage,
                    })?,
            };
            values.push((option, value));
        }
        if positional.len() < self.least {
            return Err(UsageError::Positionals {
                problem: "too few arguments",
                usage: self.usage,
            });
        }
        if self.most.is_some_and(|most| positional.len() > most) {
            return Err(UsageError::Positionals {
                problem: "too many arguments",
                usage: self.usage,
            });
        }
        Ok(Outcome::Parsed(Parsed {
            usage: self.usage,
            positional,
            values,
        }))
    }
}

impl Parsed {
    pub fn positional(&self) -> &[String] {
        &self.positional
    }

    pub fn optional(&self, option: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| *name == option)
            .map(|(_, value)| value.as_str())
    }

    pub fn required(&self, option: &'static str) -> Result<&str, UsageError> {
        self.optional(option).ok_or(UsageError::Required {
            option,
            usage: self.usage,
        })
    }

    pub fn repeated(&self, option: &'static str) -> Result<Vec<&str>, UsageError> {
        let found: Vec<&str> = self
            .values
            .iter()
            .filter(|(name, _)| *name == option)
            .map(|(_, value)| value.as_str())
            .collect();
        if found.is_empty() {
            return Err(UsageError::Required {
                option,
                usage: self.usage,
            });
        }
        Ok(found)
    }

    pub fn invalid(&self, option: &'static str, value: &str, kind: &'static str) -> UsageError {
        UsageError::Invalid {
            option,
            value: value.to_owned(),
            kind,
            usage: self.usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Outcome, Parsed, Spec, UsageError};

    const SPEC: Spec = Spec {
        usage: "demo [--name NAME] REF",
        options: &["--name"],
        least: 1,
        most: Some(1),
    };

    fn parsed(words: &[&str]) -> Result<Parsed, UsageError> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        match SPEC.parse(&words)? {
            Outcome::Parsed(parsed) => Ok(parsed),
            Outcome::Help(_) => panic!("asked for help"),
        }
    }

    #[test]
    fn options_take_the_next_word_or_an_inline_value() {
        let spaced = parsed(&["--name", "a", "ref"]).unwrap();
        let inline = parsed(&["ref", "--name=b"]).unwrap();
        assert_eq!(Some("a"), spaced.optional("--name"));
        assert_eq!(Some("b"), inline.optional("--name"));
        assert_eq!(["ref".to_owned()], inline.positional());
    }

    #[test]
    fn mistakes_name_the_usage() {
        let unknown = parsed(&["--other", "x", "ref"]).err().unwrap();
        assert_eq!(
            "unknown option --other; usage: demo [--name NAME] REF",
            unknown.to_string()
        );
        assert!(matches!(
            parsed(&["ref", "--name"]),
            Err(UsageError::MissingValue { .. })
        ));
        assert!(matches!(parsed(&[]), Err(UsageError::Positionals { .. })));
        assert!(matches!(
            parsed(&["a", "b"]),
            Err(UsageError::Positionals { .. })
        ));
    }

    #[test]
    fn a_double_dash_ends_the_options() {
        let parsed = parsed(&["--", "--name"]).unwrap();
        assert_eq!(["--name".to_owned()], parsed.positional());
    }
}
