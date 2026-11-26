use std::collections::HashSet;

use crate::error::LoadError;
use crate::idna;
use crate::unicode::UnicodeData;

const LIST: &str = include_str!("../data/public_suffix_list.dat");

#[derive(Debug)]
pub struct PublicSuffixList {
    suffixes: HashSet<String>,
    max_labels: usize,
}

impl PublicSuffixList {
    pub fn load(data: &UnicodeData) -> Result<Self, LoadError> {
        let mut suffixes = HashSet::new();
        let mut max_labels = 0;
        for (index, line) in LIST.split('\n').enumerate() {
            let lowered = data.lower(line);
            let first_word = lowered.split(' ').next().unwrap_or_default();
            let suffix = data.rstrip_space(first_word);
            if suffix.is_empty() || suffix.starts_with("//") {
                continue;
            }
            max_labels = max_labels.max(suffix.matches('.').count() + 1);
            let unprefixed = suffix.trim_start_matches('!');
            let encoded =
                idna::encode(data, unprefixed).map_err(|source| LoadError::SuffixList {
                    line: index + 1,
                    source,
                })?;
            suffixes.insert(if suffix.starts_with('!') {
                format!("!{encoded}")
            } else {
                encoded
            });
            suffixes.insert(suffix.to_owned());
        }
        Ok(Self {
            suffixes,
            max_labels,
        })
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.suffixes.len()
    }

    #[cfg(test)]
    pub fn max_labels(&self) -> usize {
        self.max_labels
    }

    #[cfg(test)]
    pub fn contains(&self, suffix: &str) -> bool {
        self.suffixes.contains(suffix)
    }

    pub fn private_suffix(&self, data: &UnicodeData, domain: &str) -> Option<String> {
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        let lowered = data.lower(domain);
        let labels: Vec<&str> = lowered.split('.').collect();
        if labels.contains(&"") {
            return None;
        }
        let public = self.count_public(&labels);
        let kept = labels.len().checked_sub(public + 1)?;
        if public == 0 {
            return None;
        }
        Some(labels[kept..].join("."))
    }

    fn count_public(&self, labels: &[&str]) -> usize {
        let count = labels.len();
        if count == 1 {
            return 1;
        }
        let start = count.saturating_sub(self.max_labels + 1);
        for index in start..count {
            let depth = count - index;
            let suffix = labels[index..].join(".");
            if self.suffixes.contains(&format!("!{suffix}")) {
                return depth - 1;
            }
            if self.suffixes.contains(&format!("*.{suffix}")) {
                return if index > 0 { depth + 1 } else { depth };
            }
            if self.suffixes.contains(&suffix) {
                return depth;
            }
        }
        1
    }
}
