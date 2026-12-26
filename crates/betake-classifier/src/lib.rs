mod classify;
mod error;
mod idna;
mod ip;
mod python_re;
mod rules;
mod site;
mod suffixes;
mod unicode;
mod url;

pub use classify::{
    Classification, PageClassifier, PageSignals, interstitial_shaped, protection_cookie_names,
};
pub use error::LoadError;
pub use idna::{IdnaError, encode_host, encode_host_uts46};
pub use python_re::{PatternError, PatternFlags};
pub use rules::{
    ABCK_COOKIE, ABCK_MARKERS, AbckState, BODY_PREFIX_LIMIT, CLASS_PRECEDENCE, CONFIRMING_STATUSES,
    CONTENT_RULES, ChallengeKind, ChallengeOutcome, ContentRule, CookiePattern, Evidence,
    HTML_CONTENT_TYPES, INTERSTITIAL_MAX_CHARS, INTERSTITIAL_MAX_CONTROLS, INTERSTITIAL_MAX_LINKS,
    LOOPBACK_SITE, MAX_SITE_LENGTH, PRIVATE_SITE, PRIVATE_SUFFIXES, PageClass, RuleName,
    STATUS_RULES, StatusRule, Statuses, Vendor, Zone, protection_cookie_patterns,
};
pub use site::Site;
pub use unicode::UnicodeVersion;

#[cfg(test)]
mod unicode_vectors;
