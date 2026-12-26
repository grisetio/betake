use std::sync::OnceLock;

use betake_classifier::{
    ABCK_COOKIE, ABCK_MARKERS, AbckState, BODY_PREFIX_LIMIT, CLASS_PRECEDENCE, CONFIRMING_STATUSES,
    CONTENT_RULES, ChallengeKind, ChallengeOutcome, Classification, HTML_CONTENT_TYPES,
    INTERSTITIAL_MAX_CHARS, INTERSTITIAL_MAX_CONTROLS, INTERSTITIAL_MAX_LINKS, LOOPBACK_SITE,
    LoadError, MAX_SITE_LENGTH, PRIVATE_SITE, PageClass, PageClassifier, PageSignals, PatternFlags,
    RuleName, STATUS_RULES, Statuses, interstitial_shaped, protection_cookie_names,
    protection_cookie_patterns,
};
use serde_json::{Value, json};

const PATTERN_REWRITES: [(RuleName, &str, &str); 1] = [(
    RuleName::CloudflareBlockedText,
    r"(1005|1006|1010|1012|1015|1020)\b[\s\S]*Ray",
    r"(1005|1006|1010|1012|1015|1020)\W[\s\S]*Ray",
)];

fn fixture(name: &str) -> Option<Value> {
    let path = format!(
        "{}/../../fixtures/classifier/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn classifier() -> &'static Result<PageClassifier, LoadError> {
    static CLASSIFIER: OnceLock<Result<PageClassifier, LoadError>> = OnceLock::new();
    CLASSIFIER.get_or_init(PageClassifier::load)
}

fn names<T: ToString>(values: impl IntoIterator<Item = T>) -> Value {
    values
        .into_iter()
        .map(|value| Value::String(value.to_string()))
        .collect()
}

fn sorted_names<T: ToString>(values: impl IntoIterator<Item = T>) -> Value {
    let mut sorted: Vec<String> = values.into_iter().map(|value| value.to_string()).collect();
    sorted.sort();
    sorted.dedup();
    names(sorted)
}

fn python_pattern(rule: RuleName, pattern: &str) -> String {
    PATTERN_REWRITES
        .iter()
        .filter(|(rewritten, _, _)| *rewritten == rule)
        .fold(pattern.to_owned(), |pattern, (_, python, rust)| {
            assert!(pattern.contains(rust), "{rule} carries its rewrite");
            pattern.replace(rust, python)
        })
}

fn statuses(statuses: Statuses) -> Value {
    match statuses {
        Statuses::Listed(listed) => listed.iter().copied().collect(),
        Statuses::Range(first, last) => (first..=last).collect(),
    }
}

#[test]
fn the_rules_and_constants_are_the_ones_python_records() {
    let registry = fixture("registry.json").unwrap();
    let content_rules: Vec<Value> = CONTENT_RULES
        .iter()
        .map(|rule| {
            json!({
                "name": rule.name.as_str(),
                "vendor": rule.vendor.as_str(),
                "page_class": rule.page_class.map(PageClass::as_str),
                "zone": rule.zone.as_str(),
                "pattern": python_pattern(rule.name, rule.pattern),
                "exclude": rule.exclude,
                "ignore_case": true,
                "multiline": rule.flags == PatternFlags::IgnoreCaseMultiline,
                "max_block_chars": rule.max_block_chars,
                "challenge_kind": rule.challenge_kind.map(ChallengeKind::as_str),
                "evidence": rule.evidence().as_str(),
            })
        })
        .collect();
    let status_rules: Vec<Value> = STATUS_RULES
        .iter()
        .map(|rule| {
            json!({
                "name": rule.name.as_str(),
                "vendor": rule.vendor.as_str(),
                "page_class": rule.page_class.as_str(),
                "statuses": statuses(rule.statuses),
                "cookies": names(rule.cookies),
                "abck": rule.abck.map(AbckState::as_str),
                "evidence": "vendor",
            })
        })
        .collect();
    let content_names = || CONTENT_RULES.iter();
    let expected = json!({
        "page_classes": names(PageClass::ALL),
        "challenge_kinds": names(ChallengeKind::ALL),
        "challenge_kind_severity": names(ChallengeKind::ALL),
        "challenge_outcomes": names(ChallengeOutcome::ALL),
        "cleared_outcomes": sorted_names(ChallengeOutcome::ALL.iter().filter(|outcome| outcome.is_cleared())),
        "abck_states": names(AbckState::ALL),
        "abck_cookie": ABCK_COOKIE,
        "abck_markers": ABCK_MARKERS.iter().map(|(marker, state)| json!([marker, state.as_str()])).collect::<Vec<_>>(),
        "class_precedence": names(CLASS_PRECEDENCE),
        "suspect_classes": sorted_names(PageClass::ALL.iter().filter(|class| class.is_suspect())),
        "confirming_statuses": CONFIRMING_STATUSES,
        "html_content_types": sorted_names(HTML_CONTENT_TYPES),
        "interstitial_max_links": INTERSTITIAL_MAX_LINKS,
        "interstitial_max_controls": INTERSTITIAL_MAX_CONTROLS,
        "interstitial_max_chars": INTERSTITIAL_MAX_CHARS,
        "body_prefix_limit": BODY_PREFIX_LIMIT,
        "max_site_length": MAX_SITE_LENGTH,
        "loopback_site": LOOPBACK_SITE,
        "private_site": PRIVATE_SITE,
        "content_rules": content_rules,
        "status_rules": status_rules,
        "rule_names": sorted_names(RuleName::ALL),
        "note_names": sorted_names(content_names().filter(|rule| rule.is_note()).map(|rule| rule.name)),
        "suspect_names": sorted_names(content_names().filter(|rule| rule.is_suspect()).map(|rule| rule.name)),
        "flag_names": sorted_names(content_names().filter(|rule| rule.is_flag()).map(|rule| rule.name)),
        "consent_wall_rules": sorted_names(content_names().filter(|rule| rule.is_consent_wall()).map(|rule| rule.name)),
        "protection_cookie_patterns": names(protection_cookie_patterns()),
    });
    assert_eq!(registry, expected);
    assert_eq!(
        RuleName::ALL.len(),
        CONTENT_RULES.len() + STATUS_RULES.len()
    );
}

struct Page<'record> {
    fields: &'record [&'record str],
    record: &'record [Value],
    texts: &'record [Value],
}

impl<'record> Page<'record> {
    fn field(&self, name: &str) -> Option<&'record Value> {
        let index = self.fields.iter().position(|field| *field == name)?;
        self.record.get(index)
    }

    fn text(&self, value: &Value) -> Option<String> {
        let index = usize::try_from(value.as_u64()?).ok()?;
        Some(self.texts.get(index)?.as_str()?.to_owned())
    }

    fn texts(&self, name: &str) -> Option<Vec<String>> {
        self.list(name)?
            .iter()
            .map(|value| self.text(value))
            .collect()
    }

    fn list(&self, name: &str) -> Option<&'record [Value]> {
        self.field(name)?.as_array().map(Vec::as_slice)
    }

    fn count(&self, name: &str) -> Option<usize> {
        usize::try_from(self.field(name)?.as_u64()?).ok()
    }

    fn string(&self, name: &str) -> Option<String> {
        Some(self.field(name)?.as_str()?.to_owned())
    }

    fn signals(&self) -> Option<PageSignals> {
        let abck = self.string("abck_state")?;
        let status = self.field("status")?;
        Some(PageSignals {
            url: self.text(self.field("url")?)?,
            title: self.text(self.field("title")?)?,
            status: match status.as_u64() {
                Some(status) => Some(u16::try_from(status).ok()?),
                None => status.is_null().then_some(None)?,
            },
            frame_urls: self.texts("frame_urls")?,
            shown_frame_urls: self.texts("frame_urls")?,
            cookie_names: self
                .list("cookie_names")?
                .iter()
                .map(|name| name.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            abck_state: *AbckState::ALL.iter().find(|state| state.as_str() == abck)?,
            body_prefix: self.texts("body_lines")?.join("\n"),
            body_length: self.count("body_length")?,
            link_count: self.count("link_count")?,
            control_count: self.count("control_count")?,
            content_type: self.string("content_type")?,
        })
    }

    fn expected(&self) -> Option<Value> {
        Some(json!({
            "page_class": self.field("page_class")?,
            "vendor": self.field("vendor")?,
            "rule": self.field("rule")?,
            "flags": self.field("flags")?,
            "challenge_kind": self.field("challenge_kind")?,
            "interstitial_shaped": self.field("interstitial_shaped")?,
        }))
    }
}

fn recorded(classification: &Classification, signals: &PageSignals) -> Value {
    json!({
        "page_class": classification.page_class.as_str(),
        "vendor": classification.vendor.map(|vendor| vendor.as_str()),
        "rule": classification.rule.map(RuleName::as_str),
        "flags": names(&classification.flags),
        "challenge_kind": classification.challenge_kind.map(ChallengeKind::as_str),
        "interstitial_shaped": interstitial_shaped(signals),
    })
}

#[test]
fn every_recorded_page_gets_the_class_and_rule_python_gives_it() {
    let classifier = classifier().as_ref().unwrap();
    let vectors = fixture("pages.json").unwrap();
    let fields: Vec<&str> = vectors["page_fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|field| field.as_str().unwrap())
        .collect();
    let texts = vectors["texts"].as_array().unwrap();
    let pages = vectors["pages"].as_array().unwrap();
    assert!(!pages.is_empty());
    for record in pages {
        let page = Page {
            fields: &fields,
            record: record.as_array().unwrap(),
            texts,
        };
        let signals = page.signals().unwrap_or_else(|| panic!("{record}"));
        assert!(!classifier.requires_sign_in(&signals), "{signals:?}");
        assert_eq!(
            recorded(&classifier.classify(&signals), &signals),
            page.expected().unwrap(),
            "{signals:?}"
        );
    }
}

#[test]
fn every_recorded_frame_gets_the_vendor_python_gives_it() {
    let classifier = classifier().as_ref().unwrap();
    let vectors = fixture("pages.json").unwrap();
    let frames = vectors["frame_vendors"].as_array().unwrap();
    assert!(!frames.is_empty());
    for entry in frames {
        let url = entry["url"].as_str().unwrap();
        assert_eq!(
            classifier
                .challenge_frame_vendor(url)
                .map(|vendor| vendor.as_str()),
            entry["vendor"].as_str(),
            "{url}"
        );
    }
    let cookies = vectors["protection_cookies"].as_array().unwrap();
    assert!(!cookies.is_empty());
    for entry in cookies {
        let given: Vec<String> = serde_json::from_value(entry["names"].clone()).unwrap();
        let kept: Vec<String> = serde_json::from_value(entry["kept"].clone()).unwrap();
        assert_eq!(protection_cookie_names(&given), kept, "{given:?}");
    }
}

#[test]
fn every_recorded_url_gets_the_site_python_gives_it() {
    let classifier = classifier().as_ref().unwrap();
    let vectors = fixture("sites.json").unwrap();
    let sites = vectors["sites"].as_array().unwrap();
    assert!(!sites.is_empty());
    for entry in sites {
        let url = entry["url"].as_str().unwrap();
        assert_eq!(
            classifier
                .registrable_site(url)
                .as_ref()
                .map(|site| site.as_str()),
            entry["site"].as_str(),
            "{url:?}"
        );
    }
}

#[test]
fn every_recorded_url_gets_the_document_key_python_gives_it() {
    let classifier = classifier().as_ref().unwrap();
    let vectors = fixture("keys.json").unwrap();
    let keys = vectors["keys"].as_array().unwrap();
    assert!(!keys.is_empty());
    for entry in keys {
        let url = entry["url"].as_str().unwrap();
        assert_eq!(
            classifier.document_key(url).as_deref(),
            entry["key"].as_str(),
            "{url:?}"
        );
    }
}
