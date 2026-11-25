use crate::idna::IdnaError;
use crate::python_re::PatternError;
use crate::rules::RuleName;

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("line {line} of the recorded Unicode data is malformed")]
    UnicodeData { line: usize },
    #[error("line {line} of the public suffix list does not encode as IDNA: {source}")]
    SuffixList { line: usize, source: IdnaError },
    #[error("the pattern of {rule} does not translate from Python's re: {source}")]
    Pattern {
        rule: RuleName,
        source: PatternError,
    },
    #[error("the pattern of {rule} does not compile: {source}")]
    Regex {
        rule: RuleName,
        source: Box<regex::Error>,
    },
}
