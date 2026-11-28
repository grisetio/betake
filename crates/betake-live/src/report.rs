use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::clock::round3;
use crate::registry::Platform;

pub const REPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Passed,
    Failed,
    Error,
    Skipped,
}

impl Outcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Passed, Self::Failed, Self::Error, Self::Skipped]
            .into_iter()
            .find(|outcome| outcome.as_str() == name)
    }

    const fn severity(self) -> u8 {
        match self {
            Self::Passed | Self::Skipped => 0,
            Self::Failed => 1,
            Self::Error => 2,
        }
    }

    pub fn worse(current: Option<Self>, incoming: Self) -> Self {
        match current {
            Some(current) if incoming.severity() < current.severity() => current,
            Some(_) | None => incoming,
        }
    }

    const fn is_failure(self) -> bool {
        match self {
            Self::Failed | Self::Error => true,
            Self::Passed | Self::Skipped => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtestOutcome {
    Failed,
    Error,
}

impl SubtestOutcome {
    pub const fn outcome(self) -> Outcome {
        match self {
            Self::Failed => Outcome::Failed,
            Self::Error => Outcome::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubtestProblem {
    pub subtest: String,
    pub outcome: SubtestOutcome,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GateOutcome {
    pub test: String,
    pub outcome: Outcome,
    pub declared_skip: bool,
    pub detail: String,
    pub quarantine: Option<u32>,
    pub alternative: String,
    pub platforms: String,
    pub display_asleep: bool,
    pub duration_seconds: f64,
    pub setup_seconds: f64,
    pub teardown_seconds: f64,
    pub subtests: Vec<SubtestProblem>,
    pub fixture_error: bool,
    pub undeclared_subtest_skip: bool,
}

impl GateOutcome {
    pub fn new(test: impl Into<String>, outcome: Outcome) -> Self {
        Self {
            test: test.into(),
            outcome,
            declared_skip: false,
            detail: String::new(),
            quarantine: None,
            alternative: String::new(),
            platforms: String::new(),
            display_asleep: false,
            duration_seconds: 0.0,
            setup_seconds: 0.0,
            teardown_seconds: 0.0,
            subtests: Vec::new(),
            fixture_error: false,
            undeclared_subtest_skip: false,
        }
    }

    pub fn line(&self) -> String {
        let mut line = format!("{} ... {}", self.test, self.outcome.as_str());
        if self.duration_seconds > 0.0 {
            let _ = write!(line, " ({:.2}s)", self.duration_seconds);
        }
        if let Some(issue) = self.quarantine {
            let _ = write!(line, " (quarantined #{issue})");
        }
        if self.detail.is_empty() {
            line
        } else {
            format!("{line}: {}", self.detail)
        }
    }

    pub fn from_value(raw: &Value) -> Result<Self, ReportError> {
        let object = raw
            .as_object()
            .ok_or(ReportError::Shape("gate outcome must be an object"))?;
        let test = text(object.get("test"), "test")?;
        if test.is_empty() {
            return Err(ReportError::Shape(
                "outcome test must be a non-empty string",
            ));
        }
        let outcome = object
            .get("outcome")
            .and_then(Value::as_str)
            .and_then(Outcome::from_name)
            .ok_or_else(|| {
                ReportError::Invalid(format!("invalid outcome: {:?}", object.get("outcome")))
            })?;
        let subtests = match object.get("subtests") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(subtest_problem)
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(ReportError::Shape("subtests must be a list")),
        };
        let quarantine = match object.get("quarantine") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => Some(
                number
                    .as_u64()
                    .and_then(|issue| u32::try_from(issue).ok())
                    .ok_or(ReportError::Shape("quarantine must be an integer or null"))?,
            ),
            Some(_) => return Err(ReportError::Shape("quarantine must be an integer or null")),
        };
        Ok(Self {
            test,
            outcome,
            declared_skip: flag(object.get("declared_skip"), "declared_skip")?,
            detail: optional_text(object.get("detail"), "detail")?,
            quarantine,
            alternative: optional_text(object.get("alternative"), "alternative")?,
            platforms: optional_text(object.get("platforms"), "platforms")?,
            display_asleep: flag(object.get("display_asleep"), "display_asleep")?,
            duration_seconds: number(object.get("duration_seconds"), "duration_seconds")?,
            setup_seconds: number(object.get("setup_seconds"), "setup_seconds")?,
            teardown_seconds: number(object.get("teardown_seconds"), "teardown_seconds")?,
            subtests,
            fixture_error: flag(object.get("fixture_error"), "fixture_error")?,
            undeclared_subtest_skip: flag(
                object.get("undeclared_subtest_skip"),
                "undeclared_subtest_skip",
            )?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReportError {
    #[error("{0}")]
    Shape(&'static str),
    #[error("{0}")]
    Invalid(String),
    #[error("{0} must be a string")]
    NotText(&'static str),
    #[error("{0} must be a boolean")]
    NotFlag(&'static str),
    #[error("{0} must be a finite number")]
    NotNumber(&'static str),
    #[error("the report is not JSON: {0}")]
    Json(String),
    #[error("the report cannot be written: {0}")]
    Write(String),
}

fn subtest_problem(raw: &Value) -> Result<SubtestProblem, ReportError> {
    let object = raw
        .as_object()
        .ok_or(ReportError::Shape("subtest problem must be an object"))?;
    let subtest = text(object.get("subtest"), "subtest")?;
    if subtest.is_empty() {
        return Err(ReportError::Shape(
            "subtest name must be a non-empty string",
        ));
    }
    let outcome = match object.get("outcome").and_then(Value::as_str) {
        Some("failed") => SubtestOutcome::Failed,
        Some("error") => SubtestOutcome::Error,
        Some(_) | None => {
            return Err(ReportError::Invalid(format!(
                "invalid subtest outcome: {:?}",
                object.get("outcome")
            )));
        }
    };
    Ok(SubtestProblem {
        subtest,
        outcome,
        detail: optional_text(object.get("detail"), "detail")?,
    })
}

fn text(value: Option<&Value>, field: &'static str) -> Result<String, ReportError> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(ReportError::NotText(field))
}

fn optional_text(value: Option<&Value>, field: &'static str) -> Result<String, ReportError> {
    match value {
        None => Ok(String::new()),
        Some(value) => text(Some(value), field),
    }
}

fn flag(value: Option<&Value>, field: &'static str) -> Result<bool, ReportError> {
    match value {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(ReportError::NotFlag(field)),
    }
}

fn number(value: Option<&Value>, field: &'static str) -> Result<f64, ReportError> {
    match value {
        None => Ok(0.0),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .ok_or(ReportError::NotNumber(field)),
        Some(_) => Err(ReportError::NotNumber(field)),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Counts {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub declared_skips: usize,
    pub undeclared_skips: usize,
    pub quarantined: usize,
    pub display_skips: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuarantinedEntry {
    pub test: String,
    pub issue: Option<u32>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EngineReport {
    pub engine: String,
    pub exit_code: i32,
    pub workers: usize,
    pub duration_seconds: f64,
    pub binary: String,
    pub passed: bool,
    pub summary: String,
    pub counts: Counts,
    pub display_skips: Vec<String>,
    pub quarantined: Vec<QuarantinedEntry>,
    pub expected_tests: Vec<String>,
    pub missing_tests: Vec<String>,
    pub duplicate_tests: Vec<String>,
    pub unexpected_tests: Vec<String>,
    pub fixture_errors: Vec<String>,
    pub outcomes: Vec<GateOutcome>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EngineResult {
    pub engine: String,
    pub outcomes: Vec<GateOutcome>,
    pub exit_code: i32,
    pub workers: usize,
    pub duration_seconds: f64,
    pub binary: String,
    pub expected_tests: Vec<String>,
}

impl EngineResult {
    pub fn new(engine: impl Into<String>, outcomes: Vec<GateOutcome>) -> Self {
        Self {
            engine: engine.into(),
            outcomes,
            exit_code: 0,
            workers: 1,
            duration_seconds: 0.0,
            binary: String::new(),
            expected_tests: Vec::new(),
        }
    }

    pub fn fixture_errors(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| entry.fixture_error)
            .collect()
    }

    fn parent_outcomes(&self) -> impl Iterator<Item = &GateOutcome> {
        self.outcomes.iter().filter(|entry| !entry.fixture_error)
    }

    pub fn duplicate_tests(&self) -> Vec<String> {
        let mut counted: BTreeMap<&str, usize> = BTreeMap::new();
        for entry in self.parent_outcomes() {
            *counted.entry(entry.test.as_str()).or_default() += 1;
        }
        counted
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(test, _)| test.to_owned())
            .collect()
    }

    pub fn missing_tests(&self) -> Vec<String> {
        let seen: BTreeSet<&str> = self
            .parent_outcomes()
            .map(|entry| entry.test.as_str())
            .collect();
        self.expected_tests
            .iter()
            .filter(|test| !seen.contains(test.as_str()))
            .cloned()
            .collect()
    }

    pub fn unexpected_tests(&self) -> Vec<String> {
        if self.expected_tests.is_empty() {
            return Vec::new();
        }
        let expected: BTreeSet<&str> = self.expected_tests.iter().map(String::as_str).collect();
        let unexpected: BTreeSet<String> = self
            .parent_outcomes()
            .filter(|entry| !expected.contains(entry.test.as_str()))
            .map(|entry| entry.test.clone())
            .collect();
        unexpected.into_iter().collect()
    }

    pub fn count(&self, outcome: Outcome) -> usize {
        self.outcomes
            .iter()
            .filter(|entry| entry.outcome == outcome && entry.quarantine.is_none())
            .count()
    }

    pub fn skip_declared(&self, skip: &GateOutcome) -> bool {
        skip.declared_skip
            || self
                .outcomes
                .iter()
                .any(|entry| entry.test == skip.alternative && entry.outcome != Outcome::Skipped)
    }

    pub fn undeclared_skips(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| entry.outcome == Outcome::Skipped && !self.skip_declared(entry))
            .collect()
    }

    pub fn quarantined(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| entry.quarantine.is_some() && entry.outcome != Outcome::Skipped)
            .collect()
    }

    pub fn platform_skips(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| !entry.platforms.is_empty())
            .collect()
    }

    pub fn alternative_skips(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| {
                entry.outcome == Outcome::Skipped
                    && !entry.declared_skip
                    && self.skip_declared(entry)
            })
            .collect()
    }

    pub fn display_skips(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| entry.display_asleep)
            .collect()
    }

    pub fn problems(&self) -> Vec<&GateOutcome> {
        self.outcomes
            .iter()
            .filter(|entry| {
                (entry.outcome.is_failure() && entry.quarantine.is_none())
                    || (entry.outcome == Outcome::Skipped && !self.skip_declared(entry))
                    || entry.undeclared_subtest_skip
            })
            .collect()
    }

    pub fn passed_gate(&self) -> bool {
        let expected_exit = self.exit_code == 0
            || (self.exit_code == 1
                && self
                    .outcomes
                    .iter()
                    .any(|entry| entry.quarantine.is_some() && entry.outcome.is_failure()));
        expected_exit
            && self.problems().is_empty()
            && self.fixture_errors().is_empty()
            && self.missing_tests().is_empty()
            && self.duplicate_tests().is_empty()
            && self.unexpected_tests().is_empty()
            && self
                .parent_outcomes()
                .any(|entry| entry.outcome != Outcome::Skipped)
    }

    fn skipped(&self) -> usize {
        self.outcomes
            .iter()
            .filter(|entry| entry.outcome == Outcome::Skipped)
            .count()
    }

    pub fn summary(&self) -> String {
        let skipped = self.skipped();
        let undeclared = self.undeclared_skips().len();
        let failed = self.count(Outcome::Failed) + self.count(Outcome::Error);
        format!(
            "{}: {} passed, {failed} failed, {skipped} skipped ({} declared, {undeclared} undeclared), {} quarantined",
            self.engine,
            self.count(Outcome::Passed),
            skipped.saturating_sub(undeclared),
            self.quarantined().len()
        )
    }

    pub fn counts(&self) -> Counts {
        let skipped = self.skipped();
        let undeclared = self.undeclared_skips().len();
        Counts {
            passed: self.count(Outcome::Passed),
            failed: self.count(Outcome::Failed) + self.count(Outcome::Error),
            skipped,
            declared_skips: skipped.saturating_sub(undeclared),
            undeclared_skips: undeclared,
            quarantined: self.quarantined().len(),
            display_skips: self.display_skips().len(),
        }
    }

    pub fn to_report(&self) -> EngineReport {
        EngineReport {
            engine: self.engine.clone(),
            exit_code: self.exit_code,
            workers: self.workers,
            duration_seconds: round3(self.duration_seconds),
            binary: self.binary.clone(),
            passed: self.passed_gate(),
            summary: self.summary(),
            counts: self.counts(),
            display_skips: self
                .display_skips()
                .into_iter()
                .map(|entry| entry.test.clone())
                .collect(),
            quarantined: self
                .quarantined()
                .into_iter()
                .map(|entry| QuarantinedEntry {
                    test: entry.test.clone(),
                    issue: entry.quarantine,
                    outcome: entry.outcome,
                })
                .collect(),
            expected_tests: self.expected_tests.clone(),
            missing_tests: self.missing_tests(),
            duplicate_tests: self.duplicate_tests(),
            unexpected_tests: self.unexpected_tests(),
            fixture_errors: self
                .fixture_errors()
                .into_iter()
                .map(|entry| entry.test.clone())
                .collect(),
            outcomes: self.outcomes.clone(),
        }
    }

    pub fn print_lines(&self) -> Vec<String> {
        let mut lines = vec![self.summary()];
        for entry in self.problems() {
            let label = if entry.outcome == Outcome::Skipped {
                "undeclared skip"
            } else {
                entry.outcome.as_str()
            };
            lines.push(format!("  {label}: {}", entry.test));
        }
        lines.extend(
            self.missing_tests()
                .iter()
                .map(|test| format!("  missing: {test}")),
        );
        lines.extend(
            self.duplicate_tests()
                .iter()
                .map(|test| format!("  duplicate: {test}")),
        );
        lines.extend(
            self.unexpected_tests()
                .iter()
                .map(|test| format!("  unexpected: {test}")),
        );
        for entry in self.quarantined() {
            lines.push(format!(
                "  quarantined #{}, {}: {}",
                entry.quarantine.unwrap_or_default(),
                entry.outcome.as_str(),
                entry.test
            ));
        }
        for entry in self.platform_skips() {
            lines.push(format!(
                "  declared for {}: {}",
                entry.platforms, entry.test
            ));
        }
        for entry in self.alternative_skips() {
            lines.push(format!(
                "  skipped while {} ran: {}",
                entry.alternative, entry.test
            ));
        }
        for entry in self.display_skips() {
            lines.push(format!(
                "  skipped while the display sleeps: {}",
                entry.test
            ));
        }
        if self.outcomes.is_empty() {
            lines.push(format!(
                "  the suite reported nothing (exit {})",
                self.exit_code
            ));
        }
        lines
    }

    pub fn from_report_payload(
        engine: &str,
        payload: &Value,
        exit_code: i32,
        expected_tests: &[String],
    ) -> Result<Self, ReportError> {
        if let Value::Array(items) = payload {
            return Ok(Self {
                outcomes: items
                    .iter()
                    .map(GateOutcome::from_value)
                    .collect::<Result<_, _>>()?,
                exit_code,
                expected_tests: expected_tests.to_vec(),
                ..Self::new(engine, Vec::new())
            });
        }
        let data = payload.as_object().ok_or(ReportError::Shape(
            "engine report payload must be an object or list",
        ))?;
        let outcomes = match data.get("outcomes") {
            Some(Value::Array(items)) => items
                .iter()
                .map(GateOutcome::from_value)
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) | None => {
                return Err(ReportError::Shape("engine report outcomes must be a list"));
            }
        };
        let reported = match data.get("expected_tests") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .ok_or(ReportError::Shape(
                        "expected_tests must be a list of strings",
                    ))?,
            ),
            Some(_) => {
                return Err(ReportError::Shape(
                    "expected_tests must be a list of strings",
                ));
            }
        };
        let expected = match reported {
            Some(reported) if expected_tests.is_empty() => reported,
            Some(_) | None => expected_tests.to_vec(),
        };
        let workers = match data.get("workers") {
            None => 1,
            Some(Value::Number(number)) => number
                .as_u64()
                .and_then(|workers| usize::try_from(workers).ok())
                .ok_or(ReportError::Shape("workers must be an integer"))?,
            Some(_) => return Err(ReportError::Shape("workers must be an integer")),
        };
        Ok(Self {
            engine: match data.get("engine") {
                None => engine.to_owned(),
                Some(value) => text(Some(value), "engine")?,
            },
            outcomes,
            exit_code,
            workers,
            duration_seconds: number(data.get("duration_seconds"), "duration_seconds")?,
            binary: optional_text(data.get("binary"), "binary")?,
            expected_tests: expected,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueState {
    Read(String),
    Unread(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuarantineCheck {
    pub closed: Vec<(u32, Vec<String>)>,
    pub unread: Vec<(u32, String)>,
}

impl QuarantineCheck {
    pub fn check(
        declared: &BTreeMap<u32, Vec<String>>,
        mut state: impl FnMut(u32) -> IssueState,
    ) -> Self {
        let mut check = Self::default();
        for (issue, tests) in declared {
            match state(*issue) {
                IssueState::Read(value) if value != "OPEN" => {
                    check.closed.push((*issue, tests.clone()));
                }
                IssueState::Read(_) => {}
                IssueState::Unread(reason) => check.unread.push((*issue, reason)),
            }
        }
        check
    }

    pub fn passed(&self) -> bool {
        self.closed.is_empty()
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .closed
            .iter()
            .map(|(issue, tests)| {
                format!(
                    "quarantine #{issue} is closed; remove it from {}",
                    tests.join(", ")
                )
            })
            .collect();
        let mut reasons: Vec<(&str, Vec<u32>)> = Vec::new();
        for (issue, reason) in &self.unread {
            match reasons.iter_mut().find(|(known, _)| known == reason) {
                Some((_, issues)) => issues.push(*issue),
                None => reasons.push((reason, vec![*issue])),
            }
        }
        for (reason, issues) in reasons {
            let listed: Vec<String> = issues.iter().map(|issue| format!("#{issue}")).collect();
            lines.push(format!(
                "quarantine issues unchecked ({reason}): {}",
                listed.join(", ")
            ));
        }
        lines
    }
}

pub struct Ordered<'a, V>(pub &'a [(String, V)]);

impl<V: Serialize> Serialize for Ordered<'_, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct QuarantinePayload<'a> {
    passed: bool,
    closed: Ordered<'a, Vec<String>>,
    unread: Ordered<'a, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    declared: Option<Ordered<'a, Vec<String>>>,
}

#[derive(Serialize)]
struct GatePayload<'a> {
    schema_version: u32,
    platform: &'static str,
    duration_seconds: f64,
    passed: bool,
    verdict: String,
    engines: Vec<EngineReport>,
    quarantines: QuarantinePayload<'a>,
}

pub fn failing(results: &[EngineResult], quarantines: &QuarantineCheck) -> Vec<String> {
    let mut failed: Vec<String> = results
        .iter()
        .filter(|result| !result.passed_gate())
        .map(|result| result.engine.clone())
        .collect();
    if !quarantines.passed() {
        failed.push("closed quarantines".into());
    }
    failed
}

pub fn verdict(results: &[EngineResult], quarantines: &QuarantineCheck) -> String {
    let failed = failing(results, quarantines);
    if failed.is_empty() {
        let engines: Vec<&str> = results
            .iter()
            .map(|result| result.engine.as_str())
            .collect();
        format!("live gate passed: {}", engines.join(", "))
    } else {
        format!("live gate failed: {}", failed.join(", "))
    }
}

pub fn python_json(value: &impl Serialize) -> Result<String, ReportError> {
    let pretty = serde_json::to_string_pretty(value)
        .map_err(|error| ReportError::Json(error.to_string()))?;
    Ok(ascii_escaped(&pretty))
}

pub fn ascii_escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_ascii() {
            out.push(character);
            continue;
        }
        let mut units = [0_u16; 2];
        for unit in character.encode_utf16(&mut units) {
            let _ = write!(out, "\\u{unit:04x}");
        }
    }
    out
}

pub fn gate_report_text(
    results: &[EngineResult],
    quarantines: &QuarantineCheck,
    duration_seconds: f64,
    declared: Option<&BTreeMap<u32, Vec<String>>>,
    platform: Platform,
) -> Result<String, ReportError> {
    let closed: Vec<(String, Vec<String>)> = quarantines
        .closed
        .iter()
        .map(|(issue, tests)| (issue.to_string(), tests.clone()))
        .collect();
    let unread: Vec<(String, String)> = quarantines
        .unread
        .iter()
        .map(|(issue, reason)| (issue.to_string(), reason.clone()))
        .collect();
    let declared: Option<Vec<(String, Vec<String>)>> = declared.map(|declared| {
        declared
            .iter()
            .map(|(issue, tests)| (issue.to_string(), tests.clone()))
            .collect()
    });
    let payload = GatePayload {
        schema_version: REPORT_SCHEMA_VERSION,
        platform: platform.as_str(),
        duration_seconds: round3(duration_seconds),
        passed: failing(results, quarantines).is_empty(),
        verdict: verdict(results, quarantines),
        engines: results.iter().map(EngineResult::to_report).collect(),
        quarantines: QuarantinePayload {
            passed: quarantines.passed(),
            closed: Ordered(&closed),
            unread: Ordered(&unread),
            declared: declared.as_deref().map(Ordered),
        },
    };
    Ok(format!("{}\n", python_json(&payload)?))
}

pub fn write_staged(path: &Path, text: &str) -> Result<(), ReportError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| ReportError::Write(error.to_string()))?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let staged = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&staged, text).map_err(|error| ReportError::Write(error.to_string()))?;
    std::fs::rename(&staged, path).map_err(|error| ReportError::Write(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::{
        EngineResult, GateOutcome, IssueState, Outcome, QuarantineCheck, SubtestOutcome,
        SubtestProblem, ascii_escaped, gate_report_text, python_json, verdict,
    };
    use crate::registry::Platform;

    fn outcome(test: &str, outcome: Outcome) -> GateOutcome {
        GateOutcome::new(test, outcome)
    }

    fn no_quarantines() -> QuarantineCheck {
        QuarantineCheck::default()
    }

    #[test]
    fn the_last_line_names_the_engines_that_passed_or_failed() {
        let patched = EngineResult::new("firefox-patched", vec![outcome("a", Outcome::Passed)]);
        let signed = EngineResult::new("firefox-signed", vec![outcome("b", Outcome::Failed)]);
        assert_eq!(
            "live gate passed: firefox-patched",
            verdict(std::slice::from_ref(&patched), &no_quarantines())
        );
        assert_eq!(
            "live gate failed: firefox-signed",
            verdict(&[patched.clone(), signed], &no_quarantines())
        );
        let closed = QuarantineCheck {
            closed: vec![(528, vec!["a".into()])],
            unread: Vec::new(),
        };
        assert_eq!(
            "live gate failed: closed quarantines",
            verdict(&[patched], &closed)
        );
    }

    #[test]
    fn counts_split_declared_undeclared_alternative_and_quarantined() {
        let declared = GateOutcome {
            declared_skip: true,
            platforms: "darwin".into(),
            ..outcome("t.declared", Outcome::Skipped)
        };
        let alternative = GateOutcome {
            alternative: "t.ran".into(),
            ..outcome("t.alternative", Outcome::Skipped)
        };
        let undeclared = outcome("t.undeclared", Outcome::Skipped);
        let quarantined = GateOutcome {
            quarantine: Some(812),
            ..outcome("t.flaky", Outcome::Failed)
        };
        let asleep = GateOutcome {
            display_asleep: true,
            ..outcome("t.asleep", Outcome::Passed)
        };
        let result = EngineResult::new(
            "firefox-patched",
            vec![
                outcome("t.ran", Outcome::Passed),
                declared,
                alternative,
                undeclared,
                quarantined,
                asleep,
            ],
        );
        let counts = result.counts();
        assert_eq!(2, counts.passed);
        assert_eq!(0, counts.failed);
        assert_eq!(3, counts.skipped);
        assert_eq!(2, counts.declared_skips);
        assert_eq!(1, counts.undeclared_skips);
        assert_eq!(1, counts.quarantined);
        assert_eq!(1, counts.display_skips);
        let problems: Vec<&str> = result
            .problems()
            .iter()
            .map(|entry| entry.test.as_str())
            .collect();
        assert_eq!(vec!["t.undeclared"], problems);
        assert_eq!(
            "firefox-patched: 2 passed, 0 failed, 3 skipped (2 declared, 1 undeclared), 1 quarantined",
            result.summary()
        );
        assert!(!result.passed_gate());
        assert_eq!(
            vec![
                "firefox-patched: 2 passed, 0 failed, 3 skipped (2 declared, 1 undeclared), 1 quarantined",
                "  undeclared skip: t.undeclared",
                "  quarantined #812, failed: t.flaky",
                "  declared for darwin: t.declared",
                "  skipped while t.ran ran: t.alternative",
                "  skipped while the display sleeps: t.asleep",
            ],
            result.print_lines()
        );
    }

    #[test]
    fn a_quarantined_failure_keeps_the_gate_passing_with_its_exit_status() {
        let mut result = EngineResult::new(
            "firefox-patched",
            vec![
                outcome("t.a", Outcome::Passed),
                GateOutcome {
                    quarantine: Some(9),
                    ..outcome("t.b", Outcome::Error)
                },
            ],
        );
        result.exit_code = 1;
        assert!(result.passed_gate());
        result.exit_code = 2;
        assert!(!result.passed_gate());
    }

    #[test]
    fn missing_duplicate_unexpected_and_fixture_errors_fail_the_gate() {
        let mut result = EngineResult::new(
            "firefox-patched",
            vec![
                outcome("t.a", Outcome::Passed),
                outcome("t.a", Outcome::Passed),
            ],
        );
        result.expected_tests = vec!["t.a".into(), "t.b".into()];
        assert_eq!(vec!["t.b".to_owned()], result.missing_tests());
        assert_eq!(vec!["t.a".to_owned()], result.duplicate_tests());
        assert!(!result.passed_gate());
        let mut unexpected = EngineResult::new("e", vec![outcome("t.c", Outcome::Passed)]);
        unexpected.expected_tests = vec!["t.c".into(), "t.c2".into()];
        unexpected.outcomes.push(outcome("t.z", Outcome::Passed));
        assert_eq!(vec!["t.z".to_owned()], unexpected.unexpected_tests());
        let fixture = EngineResult::new(
            "e",
            vec![
                outcome("t.a", Outcome::Passed),
                GateOutcome {
                    fixture_error: true,
                    ..outcome("setUpClass (t.A)", Outcome::Error)
                },
            ],
        );
        assert!(!fixture.passed_gate());
        let only_skips = EngineResult::new(
            "e",
            vec![GateOutcome {
                declared_skip: true,
                ..outcome("t.a", Outcome::Skipped)
            }],
        );
        assert!(!only_skips.passed_gate());
    }

    #[test]
    fn an_undeclared_subtest_skip_is_a_problem() {
        let result = EngineResult::new(
            "e",
            vec![GateOutcome {
                undeclared_subtest_skip: true,
                ..outcome("t.a", Outcome::Passed)
            }],
        );
        assert_eq!(1, result.problems().len());
        assert!(!result.passed_gate());
    }

    #[test]
    fn worker_reports_round_trip() {
        let mut result = EngineResult::new(
            "firefox-patched",
            vec![
                GateOutcome {
                    duration_seconds: 1.5,
                    setup_seconds: 0.25,
                    teardown_seconds: 0.125,
                    subtests: vec![SubtestProblem {
                        subtest: "t.a [x]".into(),
                        outcome: SubtestOutcome::Failed,
                        detail: "AssertionError: 1 != 2".into(),
                    }],
                    detail: "t.a [x]: AssertionError: 1 != 2".into(),
                    ..outcome("t.a", Outcome::Failed)
                },
                GateOutcome {
                    quarantine: Some(12),
                    ..outcome("t.b", Outcome::Passed)
                },
            ],
        );
        result.expected_tests = vec!["t.a".into(), "t.b".into()];
        result.binary = "/bin/betake-broker".into();
        result.duration_seconds = 3.0;
        let text = python_json(&result.to_report()).unwrap();
        let payload: Value = serde_json::from_str(&text).unwrap();
        let parsed = EngineResult::from_report_payload("other", &payload, 1, &[]).unwrap();
        assert_eq!(
            EngineResult {
                exit_code: 1,
                ..result
            },
            parsed
        );
        let keys: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("  \""))
            .filter_map(|line| line.trim_start().split('"').nth(1))
            .collect();
        assert_eq!(
            vec![
                "engine",
                "exit_code",
                "workers",
                "duration_seconds",
                "binary",
                "passed",
                "summary",
                "counts",
                "display_skips",
                "quarantined",
                "expected_tests",
                "missing_tests",
                "duplicate_tests",
                "unexpected_tests",
                "fixture_errors",
                "outcomes",
            ],
            keys
        );
    }

    #[test]
    fn malformed_worker_reports_are_refused() {
        for payload in [
            json!("text"),
            json!({"outcomes": "no"}),
            json!([{"test": "", "outcome": "passed"}]),
            json!([{"test": "t", "outcome": "maybe"}]),
            json!([{"test": "t", "outcome": "passed", "declared_skip": 1}]),
            json!([{"test": "t", "outcome": "passed", "quarantine": true}]),
            json!([{"test": "t", "outcome": "passed", "subtests": [{"subtest": "s", "outcome": "skipped"}]}]),
            json!({"outcomes": [], "workers": "2"}),
            json!({"outcomes": [], "expected_tests": [1]}),
        ] {
            assert!(
                EngineResult::from_report_payload("e", &payload, 0, &[]).is_err(),
                "{payload}"
            );
        }
        let listed = EngineResult::from_report_payload(
            "e",
            &json!([{"test": "t", "outcome": "passed"}]),
            0,
            &["t".to_owned()],
        )
        .unwrap();
        assert_eq!(vec!["t".to_owned()], listed.expected_tests);
    }

    #[test]
    fn quarantines_are_closed_open_or_unread() {
        let declared = BTreeMap::from([
            (5, vec!["t.five".to_owned()]),
            (3, vec!["t.three".to_owned(), "t.three2".to_owned()]),
            (7, vec!["t.seven".to_owned()]),
            (8, vec!["t.eight".to_owned()]),
        ]);
        let check = QuarantineCheck::check(&declared, |issue| match issue {
            3 => IssueState::Read("CLOSED".into()),
            5 => IssueState::Read("OPEN".into()),
            _ => IssueState::Unread("gh is not on PATH".into()),
        });
        assert!(!check.passed());
        assert_eq!(
            vec![(3, vec!["t.three".to_owned(), "t.three2".to_owned()])],
            check.closed
        );
        assert_eq!(
            vec![
                "quarantine #3 is closed; remove it from t.three, t.three2".to_owned(),
                "quarantine issues unchecked (gh is not on PATH): #7, #8".to_owned(),
            ],
            check.lines()
        );
        let open = QuarantineCheck::check(&declared, |_| IssueState::Read("OPEN".into()));
        assert!(open.passed());
        assert!(open.lines().is_empty());
    }

    #[test]
    fn the_gate_report_keeps_schema_one_and_its_key_order() {
        let result = EngineResult::new("firefox-patched", vec![outcome("t.a", Outcome::Passed)]);
        let check = QuarantineCheck {
            closed: Vec::new(),
            unread: vec![(4, "gh gave no answer in 30 s".into())],
        };
        let declared = BTreeMap::from([(4, vec!["t.a".to_owned()])]);
        let text =
            gate_report_text(&[result], &check, 2.0004, Some(&declared), Platform::Darwin).unwrap();
        assert!(text.ends_with("}\n"));
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json!(1), payload["schema_version"]);
        assert_eq!(json!("darwin"), payload["platform"]);
        assert_eq!(json!(2.0), payload["duration_seconds"]);
        assert_eq!(json!(true), payload["passed"]);
        assert_eq!(
            json!("live gate passed: firefox-patched"),
            payload["verdict"]
        );
        assert_eq!(
            json!({"passed": true, "closed": {}, "unread": {"4": "gh gave no answer in 30 s"}, "declared": {"4": ["t.a"]}}),
            payload["quarantines"]
        );
        let top: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("  \""))
            .filter_map(|line| line.trim_start().split('"').nth(1))
            .collect();
        assert_eq!(
            vec![
                "schema_version",
                "platform",
                "duration_seconds",
                "passed",
                "verdict",
                "engines",
                "quarantines"
            ],
            top
        );
    }

    #[test]
    fn reports_escape_text_beyond_ascii_as_python_does() {
        assert_eq!("caf\\u00e9 \\ud83d\\ude00", ascii_escaped("café 😀"));
    }

    #[test]
    fn outcome_lines_carry_duration_quarantine_and_detail() {
        let entry = GateOutcome {
            duration_seconds: 1.234,
            quarantine: Some(5),
            detail: "AssertionError: no".into(),
            ..outcome("t.a", Outcome::Failed)
        };
        assert_eq!(
            "t.a ... failed (1.23s) (quarantined #5): AssertionError: no",
            entry.line()
        );
        assert_eq!("t.b ... passed", outcome("t.b", Outcome::Passed).line());
    }
}
