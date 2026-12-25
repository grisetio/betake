use std::mem::take;

use crate::search_results::on_host;

const SITE_OPERATOR: &str = "site:";
const EITHER_OPERATORS: [&str; 2] = ["OR", "|"];
const EXCLUDING_WORD: &str = "NOT";
const EXCLUDING_SIGN: &str = "-";

const PUNY_BASE: u32 = 36;
const PUNY_TMIN: u32 = 1;
const PUNY_TMAX: u32 = 26;
const PUNY_SKEW: u32 = 38;
const PUNY_DAMP: u32 = 700;
const PUNY_INITIAL_BIAS: u32 = 72;
const PUNY_INITIAL_N: u32 = 128;

fn punycode_adapt(mut delta: u32, num_points: u32, first_time: bool) -> u32 {
    delta = if first_time {
        delta / PUNY_DAMP
    } else {
        delta / 2
    };
    delta += delta / num_points;
    let mut k = 0;
    while delta > ((PUNY_BASE - PUNY_TMIN) * PUNY_TMAX) / 2 {
        delta /= PUNY_BASE - PUNY_TMIN;
        k += PUNY_BASE;
    }
    k + (((PUNY_BASE - PUNY_TMIN + 1) * delta) / (delta + PUNY_SKEW))
}

fn punycode_digit(value: u32) -> Option<char> {
    match value {
        0..=25 => char::from_u32(u32::from(b'a') + value),
        26..=35 => char::from_u32(u32::from(b'0') + (value - 26)),
        _ => None,
    }
}

fn encode_punycode_label(label: &str) -> Option<String> {
    let chars: Vec<u32> = label.chars().map(u32::from).collect();
    let mut output = String::from("xn--");
    let mut basic_count: u32 = 0;
    for &cp in &chars {
        if cp < 0x80 {
            let byte = u8::try_from(cp).ok()?;
            output.push(char::from(byte));
            basic_count += 1;
        }
    }
    if basic_count > 0 {
        output.push('-');
    }
    let total = u32::try_from(chars.len()).ok()?;
    let mut handled = basic_count;
    let mut n = PUNY_INITIAL_N;
    let mut delta: u32 = 0;
    let mut bias = PUNY_INITIAL_BIAS;
    while handled < total {
        let min_cp = chars.iter().copied().filter(|&cp| cp >= n).min()?;
        delta = delta.checked_add((min_cp - n).checked_mul(handled + 1)?)?;
        n = min_cp;
        for &cp in &chars {
            if cp < n {
                delta = delta.checked_add(1)?;
            } else if cp == n {
                let mut q = delta;
                let mut k = PUNY_BASE;
                loop {
                    let t = if k <= bias {
                        PUNY_TMIN
                    } else if k >= bias + PUNY_TMAX {
                        PUNY_TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    let digit = t + ((q - t) % (PUNY_BASE - t));
                    output.push(punycode_digit(digit)?);
                    q = (q - t) / (PUNY_BASE - t);
                    k += PUNY_BASE;
                }
                output.push(punycode_digit(q)?);
                bias = punycode_adapt(delta, handled + 1, handled == basic_count);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

fn is_valid_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
}

fn normalize_label(label: &str) -> Option<String> {
    if label.is_empty() {
        return None;
    }
    if label.is_ascii() {
        let lowered = label.to_ascii_lowercase();
        let ok = lowered
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte));
        return ok.then_some(lowered);
    }
    let lowered = label.to_lowercase();
    let ok = lowered.chars().all(|ch| {
        if ch.is_ascii() {
            ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')
        } else {
            !ch.is_whitespace() && !ch.is_control()
        }
    });
    if !ok {
        return None;
    }
    encode_punycode_label(&lowered)
}

fn normalize_host(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim_start_matches("*.")
        .trim_matches(|ch: char| matches!(ch, '.' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}'));
    if trimmed.is_empty() {
        return None;
    }
    let mut labels = Vec::new();
    for part in trimmed.split(['.', '\u{3002}', '\u{ff0e}', '\u{ff61}']) {
        labels.push(normalize_label(part)?);
    }
    Some(labels.join("."))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteHost(String);

impl SiteHost {
    pub fn parse(operand: &str) -> Option<Self> {
        let operand = operand.trim_matches(['"', ',']);
        let address = match operand.split_once("://") {
            Some((scheme, rest)) if is_valid_scheme(scheme) => rest,
            _ => operand,
        };
        let host = address
            .split(['/', '?', '#', ':'])
            .next()
            .unwrap_or_default();
        normalize_host(host).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn covers(&self, hostname: &str) -> bool {
        let normalized = normalize_host(hostname);
        on_host(normalized.as_deref(), &self.0)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    Open { excluding: bool },
    Close,
    Word(&'a str),
}

fn tokens(query: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut word_start = 0;
    let mut in_phrase = false;
    for (index, character) in query.char_indices() {
        let after = index + character.len_utf8();
        if character == '"' {
            in_phrase = !in_phrase && query.get(after..).is_some_and(|rest| rest.contains('"'));
            continue;
        }
        if in_phrase || !(character.is_whitespace() || matches!(character, '(' | ')' | '|')) {
            continue;
        }
        let word = query.get(word_start..index).unwrap_or_default();
        let excluding = character == '(' && word == EXCLUDING_SIGN;
        if !word.is_empty() && !excluding {
            tokens.push(Token::Word(word));
        }
        match character {
            '(' => tokens.push(Token::Open { excluding }),
            ')' => tokens.push(Token::Close),
            '|' => tokens.push(Token::Word("|")),
            _ => {}
        }
        word_start = after;
    }
    let last = query.get(word_start..).unwrap_or_default();
    if !last.is_empty() {
        tokens.push(Token::Word(last));
    }
    tokens
}

fn site_term(word: &str) -> Option<SiteHost> {
    let (operator, operand) = word.split_at_checked(SITE_OPERATOR.len())?;
    operator
        .eq_ignore_ascii_case(SITE_OPERATOR)
        .then(|| SiteHost::parse(operand))
        .flatten()
}

#[derive(Debug, Default)]
struct Group {
    excluded: bool,
    limited: bool,
    alternatives_limited: bool,
    next_is_alternative: bool,
    next_is_excluded: bool,
}

impl Group {
    fn excludes_next(&mut self, signed: bool) -> bool {
        let next_is_excluded = take(&mut self.next_is_excluded);
        self.excluded || next_is_excluded || signed
    }

    fn add(&mut self, limited: bool) {
        if take(&mut self.next_is_alternative) {
            self.alternatives_limited &= limited;
        } else {
            self.limited |= self.alternatives_limited;
            self.alternatives_limited = limited;
        }
    }

    fn is_limited(&self) -> bool {
        self.limited || self.alternatives_limited
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchSites {
    wanted: Vec<SiteHost>,
    unwanted: Vec<SiteHost>,
}

impl SearchSites {
    pub fn of_query(query: &str) -> Self {
        let mut sites = Self::default();
        let mut enclosing: Vec<Group> = Vec::new();
        let mut group = Group::default();
        for token in tokens(query) {
            match token {
                Token::Open { excluding } => {
                    let excluded = group.excludes_next(excluding);
                    enclosing.push(group);
                    group = Group {
                        excluded,
                        ..Group::default()
                    };
                }
                Token::Close => {
                    if let Some(mut outer) = enclosing.pop() {
                        outer.add(group.is_limited());
                        group = outer;
                    }
                }
                Token::Word(word) if EITHER_OPERATORS.contains(&word) => {
                    group.next_is_alternative = true;
                }
                Token::Word(EXCLUDING_WORD) => group.next_is_excluded = true,
                Token::Word(word) => {
                    let unsigned = word.strip_prefix(EXCLUDING_SIGN);
                    let excluded = group.excludes_next(unsigned.is_some());
                    let site = site_term(unsigned.unwrap_or(word));
                    group.add(site.is_some() && !excluded);
                    if let Some(site) = site {
                        let named = if excluded {
                            &mut sites.unwanted
                        } else {
                            &mut sites.wanted
                        };
                        if !named.contains(&site) {
                            named.push(site);
                        }
                    }
                }
            }
        }
        while let Some(mut outer) = enclosing.pop() {
            outer.add(group.is_limited());
            group = outer;
        }
        if !group.is_limited() {
            sites.wanted.clear();
        }
        sites
    }

    pub fn wanted(&self) -> &[SiteHost] {
        &self.wanted
    }

    pub fn admits(&self, hostname: &str) -> bool {
        let named_in = |sites: &[SiteHost]| sites.iter().any(|site| site.covers(hostname));
        (self.wanted.is_empty() || named_in(&self.wanted)) && !named_in(&self.unwanted)
    }
}

#[cfg(test)]
mod tests {
    use super::{SearchSites, SiteHost};

    fn wanted(query: &str) -> Vec<String> {
        SearchSites::of_query(query)
            .wanted()
            .iter()
            .map(|site| site.as_str().to_owned())
            .collect()
    }

    #[test]
    fn a_site_term_names_its_host_however_it_is_written() {
        for (query, host) in [
            ("site:example.com rust", "example.com"),
            ("rust site:sub.example.com", "sub.example.com"),
            ("SITE:Example.COM rust", "example.com"),
            ("site:example.com/docs/guide rust", "example.com"),
            ("site:https://example.com/docs rust", "example.com"),
            ("site:example.com:8443 rust", "example.com"),
            ("site:*.example.com rust", "example.com"),
            ("site:.gov rust", "gov"),
            ("site:\"example.com\" rust", "example.com"),
            ("(site:example.com) rust", "example.com"),
            ("rust site:example.com, 2026", "example.com"),
            ("site:example.com/Foo_(bar) rust", "example.com"),
            ("site:x.com \"open source\" \"paper.design\"", "x.com"),
            ("5\" display site:example.com", "example.com"),
            (
                "site:web.archive.org/web/2020/https://example.com rust",
                "web.archive.org",
            ),
            ("site:münchen.de tourism", "xn--mnchen-3ya.de"),
            ("site:MÜNCHEN.DE tourism", "xn--mnchen-3ya.de"),
            ("site:xn--mnchen-3ya.de tourism", "xn--mnchen-3ya.de"),
        ] {
            assert_eq!([host], *wanted(query), "{query}");
        }
    }

    #[test]
    fn several_site_terms_are_each_wanted() {
        for query in [
            "site:a.example OR site:b.example rust",
            "(site:a.example OR site:b.example) rust",
            "(site:a.example|site:b.example) rust",
            "rust (site:a.example)OR(site:b.example)",
            "(site:a.example rust) OR (site:b.example go)",
            "site:a.example rust OR site:b.example go",
            "site:a.example site:b.example site:A.example rust",
        ] {
            assert_eq!(["a.example", "b.example"], *wanted(query), "{query}");
        }
    }

    #[test]
    fn a_query_that_also_accepts_other_sites_is_not_limited() {
        for query in [
            "rust",
            "",
            "rust OR site:a.example",
            "site:a.example OR site:b.example OR rust",
            "(site:a.example rust) OR (go tutorial)",
            "\"add site:a.example to the query\"",
            "website:a.example rust",
            "site: a.example rust",
            "site:a.* rust",
            "site:a.example OR site:b.*",
        ] {
            assert_eq!(
                SearchSites::default(),
                SearchSites::of_query(query),
                "{query}"
            );
        }
    }

    #[test]
    fn alternatives_between_words_leave_a_site_term_in_force() {
        assert_eq!(["a.example"], *wanted("site:a.example rust OR go"));
        assert_eq!(["a.example"], *wanted("site:a.example (rust OR go)"));
        assert_eq!(["a.example"], *wanted("((((site:a.example rust"));
        assert_eq!(["a.example"], *wanted("site:a.example)))) rust"));
    }

    #[test]
    fn a_wanted_site_admits_its_own_host_and_subdomains_only() {
        let sites = SearchSites::of_query("site:example.com/docs rust");
        assert!(sites.admits("example.com"));
        assert!(sites.admits("docs.example.com"));
        assert!(!sites.admits("other.com"));

        let idna_unicode = SearchSites::of_query("site:münchen.de tourism");
        assert!(idna_unicode.admits("xn--mnchen-3ya.de"));
        assert!(idna_unicode.admits("www.xn--mnchen-3ya.de"));
        assert!(idna_unicode.admits("münchen.de"));
        assert!(idna_unicode.admits("www.münchen.de"));
        assert!(!idna_unicode.admits("unrelated.de"));

        let idna_punycode = SearchSites::of_query("site:xn--mnchen-3ya.de tourism");
        assert!(idna_punycode.admits("münchen.de"));
        assert!(idna_punycode.admits("xn--mnchen-3ya.de"));
        assert!(!idna_punycode.admits("unrelated.de"));

        assert!(!sites.admits("notexample.com"));
        assert!(!sites.admits("example.com.evil.example"));
        assert!(!sites.admits("com"));

        let narrower = SearchSites::of_query("site:docs.example.com rust");
        assert!(narrower.admits("docs.example.com"));
        assert!(!narrower.admits("example.com"));
    }

    #[test]
    fn an_excluded_site_is_refused_and_limits_nothing_else() {
        for query in [
            "rust -site:a.example -site:b.example",
            "rust NOT site:a.example NOT site:b.example",
            "rust -(site:a.example OR site:b.example)",
            "rust NOT (site:a.example OR site:b.example)",
        ] {
            let sites = SearchSites::of_query(query);
            assert!(sites.wanted().is_empty(), "{query}");
            assert!(!sites.admits("www.a.example"), "{query}");
            assert!(!sites.admits("b.example"), "{query}");
            assert!(sites.admits("c.example"), "{query}");
        }

        let within = SearchSites::of_query("site:example.com -site:docs.example.com rust");
        assert!(within.admits("www.example.com"));
        assert!(!within.admits("docs.example.com"));
        assert!(!within.admits("other.example"));

        let dashed = SearchSites::of_query("Guide - site:example.com");
        assert!(dashed.admits("example.com"));
        assert!(!dashed.admits("other.example"));
    }

    #[test]
    fn an_operand_that_names_no_host_is_refused() {
        for operand in ["", "\"\"", "/docs", "*.", "a.*", "a,b", "[::1]"] {
            assert_eq!(None, SiteHost::parse(operand), "{operand}");
        }
    }
}
