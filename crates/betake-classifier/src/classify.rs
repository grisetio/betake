use std::borrow::Cow;

use regex::{Regex, RegexBuilder};

use crate::error::LoadError;
use crate::python_re::translate;
use crate::rules::{
    AbckState, CLASS_PRECEDENCE, CONFIRMING_STATUSES, CONTENT_RULES, ChallengeKind, ContentRule,
    Evidence, HTML_CONTENT_TYPES, INTERSTITIAL_MAX_CHARS, INTERSTITIAL_MAX_CONTROLS,
    INTERSTITIAL_MAX_LINKS, PageClass, RuleName, STATUS_RULES, StatusRule, Vendor, Zone,
    protection_cookie_patterns,
};
use crate::site::{Site, registrable_site};
use crate::suffixes::PublicSuffixList;
use crate::unicode::UnicodeData;
use crate::url::without_fragment;

const REGEX_SIZE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSignals {
    pub url: String,
    pub title: String,
    pub status: Option<u16>,
    pub frame_urls: Vec<String>,
    pub shown_frame_urls: Vec<String>,
    pub cookie_names: Vec<String>,
    pub abck_state: AbckState,
    pub body_prefix: String,
    pub body_length: usize,
    pub link_count: usize,
    pub control_count: usize,
    pub content_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classification {
    pub page_class: PageClass,
    pub vendor: Option<Vendor>,
    pub rule: Option<RuleName>,
    pub flags: Vec<RuleName>,
    pub challenge_kind: Option<ChallengeKind>,
}

impl Classification {
    pub fn unclassified() -> Self {
        Self {
            page_class: PageClass::Unclassified,
            vendor: None,
            rule: None,
            flags: Vec::new(),
            challenge_kind: None,
        }
    }
}

#[derive(Debug)]
struct CompiledRule {
    rule: ContentRule,
    pattern: Regex,
    exclude: Option<Regex>,
}

#[derive(Debug)]
pub struct PageClassifier {
    rules: Vec<CompiledRule>,
    unicode: UnicodeData,
    suffixes: PublicSuffixList,
}

fn compile(data: &UnicodeData, rule: &ContentRule, pattern: &str) -> Result<Regex, LoadError> {
    let source = translate(data, pattern, rule.flags).map_err(|source| LoadError::Pattern {
        rule: rule.name,
        source,
    })?;
    RegexBuilder::new(&source)
        .unicode(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|source| LoadError::Regex {
            rule: rule.name,
            source: Box::new(source),
        })
}

impl PageClassifier {
    pub fn load() -> Result<Self, LoadError> {
        let unicode = UnicodeData::load()?;
        let suffixes = PublicSuffixList::load(&unicode)?;
        let rules = CONTENT_RULES
            .iter()
            .map(|rule| {
                Ok(CompiledRule {
                    rule: *rule,
                    pattern: compile(&unicode, rule, rule.pattern)?,
                    exclude: rule
                        .exclude
                        .map(|exclude| compile(&unicode, rule, exclude))
                        .transpose()?,
                })
            })
            .collect::<Result<_, LoadError>>()?;
        Ok(Self {
            rules,
            unicode,
            suffixes,
        })
    }

    pub fn classify(&self, signals: &PageSignals) -> Classification {
        let matched: Vec<&CompiledRule> = self
            .rules
            .iter()
            .filter(|compiled| content_matches(compiled, signals))
            .collect();
        let decisive: Vec<&ContentRule> = matched
            .iter()
            .filter(|compiled| compiled.rule.page_class.is_some() && confirmed(compiled, signals))
            .map(|compiled| &compiled.rule)
            .collect();
        let flags: Vec<RuleName> = matched
            .iter()
            .map(|compiled| compiled.rule.name)
            .filter(|name| !decisive.iter().any(|rule| rule.name == *name))
            .collect();
        for page_class in CLASS_PRECEDENCE {
            if let Some(rule) = decisive
                .iter()
                .find(|rule| rule.page_class == Some(page_class))
            {
                return Classification {
                    page_class,
                    vendor: Some(rule.vendor),
                    rule: Some(rule.name),
                    flags,
                    challenge_kind: (page_class == PageClass::Challenge)
                        .then(|| challenge_kind(rule, &decisive)),
                };
            }
        }
        if let Some(rule) = STATUS_RULES
            .iter()
            .find(|rule| status_matches(rule, signals))
        {
            return Classification {
                page_class: rule.page_class,
                vendor: Some(rule.vendor),
                rule: Some(rule.name),
                flags,
                challenge_kind: None,
            };
        }
        Classification {
            page_class: PageClass::Ok,
            vendor: None,
            rule: None,
            flags,
            challenge_kind: None,
        }
    }

    pub fn challenge_frame_vendor(&self, frame_url: &str) -> Option<Vendor> {
        self.rules
            .iter()
            .find(|compiled| {
                compiled.rule.page_class == Some(PageClass::Challenge)
                    && compiled.rule.zone == Zone::Frame
                    && compiled.pattern.is_match(frame_url)
            })
            .map(|compiled| compiled.rule.vendor)
    }

    pub fn registrable_site(&self, url: &str) -> Option<Site> {
        registrable_site(&self.unicode, &self.suffixes, url)
    }

    pub fn document_key(&self, url: &str) -> Option<String> {
        without_fragment(&self.unicode, url)
    }
}

fn python_len(text: &str) -> usize {
    text.chars().count()
}

fn zone_text(zone: Zone, signals: &PageSignals) -> (Cow<'_, str>, usize) {
    match zone {
        Zone::Title => (Cow::Borrowed(&signals.title), python_len(&signals.title)),
        Zone::Url => (Cow::Borrowed(&signals.url), python_len(&signals.url)),
        Zone::Body => (Cow::Borrowed(&signals.body_prefix), signals.body_length),
        Zone::Frame => {
            let parts: Vec<&str> = [signals.title.as_str(), signals.url.as_str()]
                .into_iter()
                .chain(signals.frame_urls.iter().map(String::as_str))
                .chain([signals.body_prefix.as_str()])
                .collect();
            let length = python_len(&signals.title)
                + python_len(&signals.url)
                + signals
                    .frame_urls
                    .iter()
                    .map(|frame| python_len(frame))
                    .sum::<usize>()
                + signals.body_length;
            (Cow::Owned(parts.join("\n")), length)
        }
    }
}

fn content_matches(compiled: &CompiledRule, signals: &PageSignals) -> bool {
    let rule = &compiled.rule;
    let (text, length) = zone_text(rule.zone, signals);
    let bounded_zone = match rule.zone {
        Zone::Body | Zone::Frame => true,
        Zone::Title | Zone::Url => false,
    };
    if bounded_zone && rule.max_block_chars.is_some_and(|limit| length > limit) {
        return false;
    }
    let found = match rule.zone {
        Zone::Frame => signals
            .frame_urls
            .iter()
            .filter(|url| **url != signals.url)
            .any(|url| compiled.pattern.is_match(url)),
        Zone::Title | Zone::Url | Zone::Body => compiled.pattern.is_match(&text),
    };
    found
        && compiled
            .exclude
            .as_ref()
            .is_none_or(|exclude| !exclude.is_match(&text))
}

fn status_matches(rule: &StatusRule, signals: &PageSignals) -> bool {
    if !signals
        .status
        .is_some_and(|status| rule.statuses.contains(status))
    {
        return false;
    }
    if !rule.cookies.is_empty()
        && !signals
            .cookie_names
            .iter()
            .any(|name| rule.cookies.iter().any(|pattern| pattern.matches(name)))
    {
        return false;
    }
    rule.abck.is_none_or(|abck| signals.abck_state == abck)
}

pub fn interstitial_shaped(signals: &PageSignals) -> bool {
    signals.link_count <= INTERSTITIAL_MAX_LINKS
        && signals.control_count <= INTERSTITIAL_MAX_CONTROLS
        && signals.body_length <= INTERSTITIAL_MAX_CHARS
        && HTML_CONTENT_TYPES.contains(&signals.content_type.as_str())
}

fn shows_frame(compiled: &CompiledRule, signals: &PageSignals) -> bool {
    signals
        .shown_frame_urls
        .iter()
        .filter(|url| **url != signals.url)
        .any(|url| compiled.pattern.is_match(url))
}

fn confirmed(compiled: &CompiledRule, signals: &PageSignals) -> bool {
    let rule = &compiled.rule;
    if rule.zone == Zone::Frame && !shows_frame(compiled, signals) {
        return false;
    }
    if rule.evidence() == Evidence::Vendor || !rule.page_class.is_some_and(PageClass::is_suspect) {
        return true;
    }
    signals
        .status
        .is_some_and(|status| CONFIRMING_STATUSES.contains(&status))
        || interstitial_shaped(signals)
}

fn challenge_kind(first: &ContentRule, decisive: &[&ContentRule]) -> ChallengeKind {
    decisive
        .iter()
        .filter(|rule| rule.page_class == Some(PageClass::Challenge) && rule.vendor == first.vendor)
        .map(|rule| rule.challenge_kind.unwrap_or(ChallengeKind::Puzzle))
        .max()
        .unwrap_or(ChallengeKind::Puzzle)
}

pub fn protection_cookie_names(names: &[String]) -> Vec<String> {
    let patterns = protection_cookie_patterns();
    let mut kept: Vec<String> = names
        .iter()
        .filter(|name| patterns.iter().any(|pattern| pattern.matches(name)))
        .cloned()
        .collect();
    kept.sort();
    kept.dedup();
    kept
}
