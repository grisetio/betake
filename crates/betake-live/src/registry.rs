use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};

use serde::Serialize;

use crate::harness::LiveHarness;
use crate::report::{SubtestOutcome, SubtestProblem};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Engine {
    FirefoxPatched,
    FirefoxSigned,
}

impl Engine {
    pub const ALL: &'static [Self] = &[Self::FirefoxPatched, Self::FirefoxSigned];
    pub const DEFAULT: Self = Self::FirefoxPatched;

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirefoxPatched => "firefox-patched",
            Self::FirefoxSigned => "firefox-signed",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|engine| engine.as_str() == name)
    }

    pub const fn browser_dir_env(self) -> &'static str {
        match self {
            Self::FirefoxPatched => "BETAKE_FIREFOX_PATCHED_BROWSER_DIR",
            Self::FirefoxSigned => "BETAKE_FIREFOX_SIGNED_BROWSER_DIR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Platform {
    Darwin,
    Linux,
}

impl Platform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Darwin => "darwin",
            Self::Linux => "linux",
        }
    }

    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else {
            Self::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineScope {
    Neutral,
    Specific {
        engines: &'static [Engine],
        covered_by: &'static str,
    },
    PublicTarget {
        opt_in_env: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Parallel,
    Serial { reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformScope {
    pub platforms: &'static [Platform],
    pub needs: &'static str,
}

impl PlatformScope {
    pub fn covers(&self, platform: Platform) -> bool {
        self.platforms.contains(&platform)
    }

    pub fn listed(&self) -> String {
        let names: BTreeSet<&str> = self.platforms.iter().map(|each| each.as_str()).collect();
        names.into_iter().collect::<Vec<_>>().join(", ")
    }

    pub fn skip_reason(&self, platform: Platform) -> Option<String> {
        if self.covers(platform) {
            return None;
        }
        Some(format!(
            "{} is outside this test's platforms ({}); it needs {}",
            platform.as_str(),
            self.listed(),
            self.needs
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quarantine {
    pub issue: u32,
    pub platforms: &'static [Platform],
}

#[derive(Debug, Clone, PartialEq)]
pub enum PrefValue {
    Bool(bool),
    Int(i64),
    Text(Cow<'static, str>),
}

impl PrefValue {
    pub const fn text(value: &'static str) -> Self {
        Self::Text(Cow::Borrowed(value))
    }

    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Bool(value) => serde_json::Value::Bool(*value),
            Self::Int(value) => serde_json::Value::from(*value),
            Self::Text(value) => serde_json::Value::from(value.as_ref()),
        }
    }
}

impl From<bool> for PrefValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for PrefValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<u16> for PrefValue {
    fn from(value: u16) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<&'static str> for PrefValue {
    fn from(value: &'static str) -> Self {
        Self::text(value)
    }
}

impl From<String> for PrefValue {
    fn from(value: String) -> Self {
        Self::Text(Cow::Owned(value))
    }
}

pub type SearchEngines = &'static [(&'static str, &'static [(&'static str, &'static str)])];

pub type SearchEngineFields = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchEngineRecords(Vec<(String, SearchEngineFields)>);

impl SearchEngineRecords {
    pub fn get_mut(&mut self, name: &str) -> Option<&mut SearchEngineFields> {
        self.0
            .iter_mut()
            .find(|(known, _)| known == name)
            .map(|(_, fields)| fields)
    }
}

impl FromIterator<(String, SearchEngineFields)> for SearchEngineRecords {
    fn from_iter<I: IntoIterator<Item = (String, SearchEngineFields)>>(records: I) -> Self {
        let mut ordered = Self::default();
        for (name, fields) in records {
            match ordered.get_mut(&name) {
                Some(known) => *known = fields,
                None => ordered.0.push((name, fields)),
            }
        }
        ordered
    }
}

impl Serialize for SearchEngineRecords {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(name, fields)| (name, fields)))
    }
}

pub fn search_engine_records(engines: SearchEngines) -> SearchEngineRecords {
    engines
        .iter()
        .map(|(name, fields)| {
            let fields = fields
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect();
            ((*name).to_owned(), fields)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HarnessConfig {
    pub disable_addons: bool,
    pub ignore_https_errors: bool,
    pub private_idle_seconds: f64,
    pub firefox_prefs: &'static [(&'static str, PrefValue)],
    pub search_engines: Option<SearchEngines>,
}

pub const PRIVATE_BROWSER_IDLE_STOP_SECONDS: f64 = 60.0;

impl HarnessConfig {
    pub const DEFAULT: Self = Self {
        disable_addons: false,
        ignore_https_errors: false,
        private_idle_seconds: PRIVATE_BROWSER_IDLE_STOP_SECONDS,
        firefox_prefs: &[],
        search_engines: None,
    };
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaseError {
    #[error("AssertionError: {0}")]
    Failed(String),
    #[error("{0}")]
    Skipped(String),
    #[error("{0}")]
    Error(String),
}

impl CaseError {
    pub fn error(kind: &str, detail: impl std::fmt::Display) -> Self {
        Self::Error(format!("{kind}: {detail}"))
    }
}

pub type CaseOutcome<T = ()> = Result<T, CaseError>;

pub type CaseBody = fn(&mut CaseContext<'_>) -> CaseOutcome;

#[derive(Debug, Clone, Copy)]
pub struct LiveCaseSpec {
    pub method: &'static str,
    pub body: CaseBody,
    pub quarantines: &'static [Quarantine],
    pub platforms: Option<PlatformScope>,
    pub alternative_to: Option<&'static str>,
    pub display_awake_only: Option<&'static str>,
}

impl LiveCaseSpec {
    pub const fn new(method: &'static str, body: CaseBody) -> Self {
        Self {
            method,
            body,
            quarantines: &[],
            platforms: None,
            alternative_to: None,
            display_awake_only: None,
        }
    }

    pub const fn quarantined(mut self, quarantines: &'static [Quarantine]) -> Self {
        self.quarantines = quarantines;
        self
    }

    pub const fn platform_specific(mut self, platforms: PlatformScope) -> Self {
        self.platforms = Some(platforms);
        self
    }

    pub const fn alternative_to(mut self, test: &'static str) -> Self {
        self.alternative_to = Some(test);
        self
    }

    pub const fn display_awake_only(mut self, asleep_reason: &'static str) -> Self {
        self.display_awake_only = Some(asleep_reason);
        self
    }

    pub fn quarantine_issue(&self, platform: Platform) -> Option<u32> {
        self.quarantines
            .iter()
            .find(|quarantine| quarantine.platforms.contains(&platform))
            .map(|quarantine| quarantine.issue)
    }
}

pub const DEFAULT_TEST_WEIGHT: f64 = 12.0;

#[derive(Debug, Clone, Copy)]
pub struct LiveSuiteSpec {
    pub module: &'static str,
    pub class: &'static str,
    pub engine_scope: EngineScope,
    pub lane: Lane,
    pub clipboard: bool,
    pub weight: Option<f64>,
    pub shared_broker: bool,
    pub shared_driver: bool,
    pub platforms: Option<PlatformScope>,
    pub harness: HarnessConfig,
    pub cases: &'static [LiveCaseSpec],
}

impl LiveSuiteSpec {
    pub const fn new(
        module: &'static str,
        class: &'static str,
        engine_scope: EngineScope,
        lane: Lane,
        cases: &'static [LiveCaseSpec],
    ) -> Self {
        Self {
            module,
            class,
            engine_scope,
            lane,
            clipboard: false,
            weight: None,
            shared_broker: false,
            shared_driver: false,
            platforms: None,
            harness: HarnessConfig::DEFAULT,
            cases,
        }
    }

    pub const fn clipboard(mut self) -> Self {
        self.clipboard = true;
        self
    }

    pub const fn weight(mut self, seconds: f64) -> Self {
        self.weight = Some(seconds);
        self
    }

    pub const fn shared_broker(mut self) -> Self {
        self.shared_broker = true;
        self
    }

    pub const fn shared_driver(mut self) -> Self {
        self.shared_driver = true;
        self
    }

    pub const fn platform_specific(mut self, platforms: PlatformScope) -> Self {
        self.platforms = Some(platforms);
        self
    }

    pub const fn harness(mut self, harness: HarnessConfig) -> Self {
        self.harness = harness;
        self
    }

    pub fn class_id(&self) -> String {
        format!("{}.{}", self.module, self.class)
    }

    pub fn file_name(&self) -> String {
        let stem = self.module.rsplit('.').next().unwrap_or(self.module);
        format!("{stem}.py")
    }

    pub fn test_id(&self, case: &LiveCaseSpec) -> String {
        format!("{}.{}.{}", self.module, self.class, case.method)
    }

    pub fn ordered_cases(&self) -> Vec<&'static LiveCaseSpec> {
        let mut cases: Vec<&'static LiveCaseSpec> = self.cases.iter().collect();
        cases.sort_by_key(|case| case.method);
        cases
    }

    pub fn test_ids(&self) -> Vec<String> {
        self.ordered_cases()
            .into_iter()
            .map(|case| self.test_id(case))
            .collect()
    }

    pub fn parallel(&self) -> bool {
        match self.lane {
            Lane::Parallel => true,
            Lane::Serial { .. } => false,
        }
    }

    pub fn is_public_target(&self) -> bool {
        match self.engine_scope {
            EngineScope::PublicTarget { .. } => true,
            EngineScope::Neutral | EngineScope::Specific { .. } => false,
        }
    }

    pub fn effective_weight(&self) -> f64 {
        match self.weight {
            Some(weight) if weight > 0.0 => weight,
            Some(_) | None => {
                let count = u32::try_from(self.cases.len().max(1)).unwrap_or(u32::MAX);
                f64::from(count) * DEFAULT_TEST_WEIGHT
            }
        }
    }

    pub fn engine_declared_skip(&self, engine: &str) -> bool {
        match self.engine_scope {
            EngineScope::Specific { engines, .. } => {
                Engine::from_name(engine).is_some_and(|known| !engines.contains(&known))
            }
            EngineScope::Neutral | EngineScope::PublicTarget { .. } => false,
        }
    }

    pub fn platform_scope_of(&self, case: &LiveCaseSpec) -> Option<PlatformScope> {
        case.platforms.or(self.platforms)
    }
}

#[macro_export]
macro_rules! live_suites {
    ($($suite:ident),* $(,)?) => {
        $(mod $suite;)*

        pub const ALL: &[&$crate::registry::LiveSuiteSpec] = &[$(&$suite::SUITE),*];
    };
}

#[derive(Debug, Clone, Copy)]
pub struct SkipPolicy {
    pub engine_declared: bool,
    pub platform_declared: bool,
    pub display_asleep_reason: Option<&'static str>,
}

impl SkipPolicy {
    pub fn is_display_skip(&self, reason: &str) -> bool {
        self.display_asleep_reason == Some(reason)
    }

    pub fn declares(&self, reason: &str) -> bool {
        self.engine_declared || self.platform_declared || self.is_display_skip(reason)
    }
}

pub struct CaseContext<'h> {
    harness: &'h mut LiveHarness,
    test_id: String,
    skips: SkipPolicy,
    subtests: Vec<SubtestProblem>,
    undeclared_subtest_skip: bool,
    display_asleep: bool,
}

pub struct CaseFindings {
    pub subtests: Vec<SubtestProblem>,
    pub undeclared_subtest_skip: bool,
    pub display_asleep: bool,
}

impl<'h> CaseContext<'h> {
    pub fn new(harness: &'h mut LiveHarness, test_id: String, skips: SkipPolicy) -> Self {
        Self {
            harness,
            test_id,
            skips,
            subtests: Vec::new(),
            undeclared_subtest_skip: false,
            display_asleep: false,
        }
    }

    pub fn test_id(&self) -> &str {
        &self.test_id
    }

    pub fn into_findings(self) -> CaseFindings {
        CaseFindings {
            subtests: self.subtests,
            undeclared_subtest_skip: self.undeclared_subtest_skip,
            display_asleep: self.display_asleep,
        }
    }

    pub fn subtest(&mut self, name: &str, body: impl FnOnce(&mut Self) -> CaseOutcome) {
        let subtest = format!("{} [{name}]", self.test_id);
        match body(self) {
            Ok(()) => {}
            Err(CaseError::Failed(detail)) => self.subtests.push(SubtestProblem {
                subtest,
                outcome: SubtestOutcome::Failed,
                detail: format!("AssertionError: {detail}"),
            }),
            Err(CaseError::Error(detail)) => self.subtests.push(SubtestProblem {
                subtest,
                outcome: SubtestOutcome::Error,
                detail,
            }),
            Err(CaseError::Skipped(reason)) => {
                if self.skips.is_display_skip(&reason) {
                    self.display_asleep = true;
                }
                if !self.skips.declares(&reason) {
                    self.undeclared_subtest_skip = true;
                    self.subtests.push(SubtestProblem {
                        subtest,
                        outcome: SubtestOutcome::Failed,
                        detail: format!("undeclared skip: {reason}"),
                    });
                }
            }
        }
    }

    pub fn skip<T>(&self, reason: impl Into<String>) -> CaseOutcome<T> {
        Err(CaseError::Skipped(reason.into()))
    }

    pub fn fail<T>(&self, message: impl Into<String>) -> CaseOutcome<T> {
        Err(CaseError::Failed(message.into()))
    }

    pub fn assert_eq(&self, expected: impl Serialize, actual: impl Serialize) -> CaseOutcome {
        self.assert_eq_msg(expected, actual, "")
    }

    pub fn assert_eq_msg(
        &self,
        expected: impl Serialize,
        actual: impl Serialize,
        message: &str,
    ) -> CaseOutcome {
        let expected = as_json(&expected)?;
        let actual = as_json(&actual)?;
        if python_equal(&expected, &actual) {
            return Ok(());
        }
        Err(CaseError::Failed(with_message(
            format!("{expected} != {actual}"),
            message,
        )))
    }

    pub fn assert_true(&self, condition: bool, message: &str) -> CaseOutcome {
        if condition {
            return Ok(());
        }
        Err(CaseError::Failed(with_message(
            "False is not true".into(),
            message,
        )))
    }

    pub fn assert_false(&self, condition: bool, message: &str) -> CaseOutcome {
        if !condition {
            return Ok(());
        }
        Err(CaseError::Failed(with_message(
            "True is not false".into(),
            message,
        )))
    }

    pub fn assert_contains(&self, needle: &str, haystack: &str) -> CaseOutcome {
        if haystack.contains(needle) {
            return Ok(());
        }
        Err(CaseError::Failed(format!(
            "{} not found in {}",
            shown(&needle),
            shown(&haystack)
        )))
    }

    pub fn assert_not_contains(&self, needle: &str, haystack: &str) -> CaseOutcome {
        if !haystack.contains(needle) {
            return Ok(());
        }
        Err(CaseError::Failed(format!(
            "{} unexpectedly found in {}",
            shown(&needle),
            shown(&haystack)
        )))
    }

    pub fn assert_no_key(&self, key: &str, object: &serde_json::Value) -> CaseOutcome {
        if object.get(key).is_none() {
            return Ok(());
        }
        Err(CaseError::Failed(format!(
            "{} unexpectedly found in {}",
            shown(&key),
            shown(object)
        )))
    }
}

fn as_json(value: &impl Serialize) -> CaseOutcome<serde_json::Value> {
    serde_json::to_value(value).map_err(|error| CaseError::error("TypeError", error))
}

pub fn python_equal(left: &serde_json::Value, right: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => match (left.as_i64(), right.as_i64()) {
            (Some(left), Some(right)) => left == right,
            _ => left.as_f64() == right.as_f64(),
        },
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| python_equal(left, right))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, value)| {
                    right
                        .get(key)
                        .is_some_and(|other| python_equal(value, other))
                })
        }
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::String(left), Value::String(right)) => left == right,
        (
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_)
            | Value::Object(_),
            _,
        ) => false,
    }
}

fn with_message(standard: String, message: &str) -> String {
    if message.is_empty() {
        standard
    } else {
        format!("{standard} : {message}")
    }
}

pub fn shown(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|error| format!("<unshown: {error}>"))
}

impl Deref for CaseContext<'_> {
    type Target = LiveHarness;

    fn deref(&self) -> &LiveHarness {
        self.harness
    }
}

impl DerefMut for CaseContext<'_> {
    fn deref_mut(&mut self) -> &mut LiveHarness {
        self.harness
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{
        Engine, EngineScope, Lane, Platform, PlatformScope, PrefValue, search_engine_records,
    };
    use crate::suites::ALL;

    #[test]
    fn search_engine_records_keep_their_declared_order() {
        let records = search_engine_records(&[
            ("duckduckgo", &[("host", "duckduckgo.com")]),
            ("bing", &[("host", "bing.com")]),
        ]);
        assert_eq!(
            r#"{"duckduckgo":{"host":"duckduckgo.com"},"bing":{"host":"bing.com"}}"#,
            serde_json::to_string(&records).unwrap()
        );
    }

    #[test]
    fn declared_search_engines_become_records_a_suite_can_rewrite() {
        let mut records = search_engine_records(&[(
            "duckduckgo",
            &[
                ("host", "duckduckgo.com"),
                ("url_template", "https://duckduckgo.com/?q={query}"),
            ],
        )]);
        if let Some(engine) = records.get_mut("duckduckgo") {
            engine.insert(
                "url_template".into(),
                format!("http://127.0.0.1:{}/?q={{query}}", 4100),
            );
        }
        assert_eq!(
            serde_json::json!({"duckduckgo": {"host": "duckduckgo.com", "url_template": "http://127.0.0.1:4100/?q={query}"}}),
            serde_json::to_value(&records).unwrap()
        );
        assert_eq!(
            serde_json::json!("on"),
            PrefValue::from("on".to_owned()).to_json()
        );
        assert_eq!(serde_json::json!(9), PrefValue::from(9_u16).to_json());
    }

    #[test]
    fn every_suite_and_test_has_one_id() {
        let mut classes = BTreeSet::new();
        let mut tests = BTreeSet::new();
        for suite in ALL {
            assert!(classes.insert(suite.class_id()), "{}", suite.class_id());
            assert!(!suite.cases.is_empty(), "{} has no cases", suite.class_id());
            for id in suite.test_ids() {
                assert!(id.starts_with("tests.test_live_"), "{id}");
                assert!(tests.insert(id.clone()), "{id} is declared twice");
            }
        }
    }

    #[test]
    fn no_test_is_quarantined_twice_on_one_platform() {
        for suite in ALL {
            for case in suite.cases {
                let mut seen = BTreeMap::new();
                for quarantine in case.quarantines {
                    for platform in quarantine.platforms {
                        assert_eq!(
                            None,
                            seen.insert(*platform, quarantine.issue),
                            "{} is quarantined twice on {}",
                            suite.test_id(case),
                            platform.as_str()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn alternatives_name_a_test_of_their_own_suite() {
        for suite in ALL {
            for case in suite.cases {
                if let Some(alternative) = case.alternative_to {
                    assert!(
                        suite.cases.iter().any(|each| each.method == alternative),
                        "{} names {alternative}",
                        suite.test_id(case)
                    );
                }
            }
        }
    }

    #[test]
    fn specific_suites_name_their_engines_and_coverage() {
        for suite in ALL {
            match suite.engine_scope {
                EngineScope::Specific {
                    engines,
                    covered_by,
                } => {
                    assert!(!engines.is_empty(), "{}", suite.class_id());
                    assert!(!covered_by.is_empty(), "{}", suite.class_id());
                }
                EngineScope::PublicTarget { opt_in_env } => {
                    assert!(opt_in_env.starts_with("BETAKE_"), "{}", suite.class_id());
                }
                EngineScope::Neutral => {}
            }
            match suite.lane {
                Lane::Serial { reason } => assert!(!reason.is_empty(), "{}", suite.class_id()),
                Lane::Parallel => {}
            }
        }
    }

    #[test]
    fn a_platform_scope_skips_the_platforms_it_lacks() {
        let scope = PlatformScope {
            platforms: &[Platform::Darwin],
            needs: "macOS accessibility",
        };
        assert_eq!(None, scope.skip_reason(Platform::Darwin));
        assert_eq!(
            Some(
                "linux is outside this test's platforms (darwin); it needs macOS accessibility"
                    .to_owned()
            ),
            scope.skip_reason(Platform::Linux)
        );
    }

    #[test]
    fn json_equality_follows_python() {
        use serde_json::json;

        use super::python_equal;
        assert!(python_equal(&json!(1), &json!(1.0)));
        assert!(python_equal(
            &json!({"a": [1, "x"]}),
            &json!({"a": [1.0, "x"]})
        ));
        assert!(!python_equal(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
        assert!(!python_equal(&json!("1"), &json!(1)));
        assert!(!python_equal(&json!(null), &json!(false)));
    }

    #[test]
    fn engines_read_their_names() {
        assert_eq!(
            Some(Engine::FirefoxSigned),
            Engine::from_name("firefox-signed")
        );
        assert_eq!(None, Engine::from_name("chrome"));
        assert_eq!("firefox-patched", Engine::DEFAULT.as_str());
    }
}
