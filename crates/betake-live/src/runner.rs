use std::path::Path;
use std::time::Instant;

use crate::clock::{self, round3};
use crate::engine::{ENGINE_ENV, Environ, live_engine, live_suite_enabled};
use crate::harness::{LiveHarness, SuiteState};
use crate::outside_requests::{assert_no_outside_requests, outside_requests};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, LiveCaseSpec, LiveSuiteSpec,
    Platform, SkipPolicy,
};
use crate::report::{
    EngineResult, GateOutcome, Outcome, ReportError, SubtestProblem, python_json, write_staged,
};

pub const CLIPBOARD_NOTICE: &str =
    "live gate: running clipboard tests first (~1 min quiet window; avoid copying)";

pub fn suite_skip_reason(spec: &LiveSuiteSpec, environ: &Environ) -> Option<String> {
    if !live_suite_enabled(environ) {
        return Some(format!(
            "set {}=1 or {ENGINE_ENV} to run the live suite",
            crate::engine::LIVE_SUITE_ENV
        ));
    }
    match spec.engine_scope {
        EngineScope::PublicTarget { opt_in_env } => {
            if environ.get(opt_in_env).is_none_or(|value| value != "1") {
                return Some(format!("set {opt_in_env}=1 to load public targets"));
            }
        }
        EngineScope::Specific {
            engines,
            covered_by,
        } => {
            let selected = crate::engine::selected_engine_name(environ);
            if let Some(engine) =
                Engine::from_name(&selected).filter(|engine| !engines.contains(engine))
            {
                let mut names: Vec<&str> = engines.iter().map(|engine| engine.as_str()).collect();
                names.sort_unstable();
                return Some(format!(
                    "{} is outside this test's engines ({}); {covered_by} covers the behaviour",
                    engine.as_str(),
                    names.join(", ")
                ));
            }
        }
        EngineScope::Neutral => {}
    }
    None
}

pub fn skip_policy(
    spec: &LiveSuiteSpec,
    case: &LiveCaseSpec,
    engine: &str,
    platform: Platform,
) -> SkipPolicy {
    SkipPolicy {
        engine_declared: spec.engine_declared_skip(engine),
        platform_declared: spec
            .platform_scope_of(case)
            .is_some_and(|scope| !scope.covers(platform)),
        display_asleep_reason: case.display_awake_only,
    }
}

struct TestRecord {
    test_id: String,
    started: Instant,
    pending: Option<(Outcome, Vec<String>)>,
    skip_entry: Option<GateOutcome>,
    subtests: Vec<SubtestProblem>,
    undeclared_subtest_skip: bool,
    display_asleep: bool,
    setup_seconds: f64,
    teardown_seconds: f64,
    failed: bool,
}

impl TestRecord {
    fn new(test_id: String) -> Self {
        Self {
            test_id,
            started: clock::now(),
            pending: None,
            skip_entry: None,
            subtests: Vec::new(),
            undeclared_subtest_skip: false,
            display_asleep: false,
            setup_seconds: 0.0,
            teardown_seconds: 0.0,
            failed: false,
        }
    }

    fn record(&mut self, outcome: Outcome, detail: String) {
        if outcome != Outcome::Passed {
            self.failed = true;
        }
        match self.pending.as_mut() {
            None => {
                let details = if detail.is_empty() {
                    Vec::new()
                } else {
                    vec![detail]
                };
                self.pending = Some((outcome, details));
            }
            Some((previous, details)) => {
                if !detail.is_empty() {
                    details.push(detail);
                }
                *previous = Outcome::worse(Some(*previous), outcome);
            }
        }
    }

    fn skip(
        &mut self,
        spec: &LiveSuiteSpec,
        case: &LiveCaseSpec,
        policy: SkipPolicy,
        platform: Platform,
        reason: String,
    ) {
        let outside = spec
            .platform_scope_of(case)
            .filter(|scope| !scope.covers(platform));
        let asleep = policy.is_display_skip(&reason);
        self.skip_entry = Some(GateOutcome {
            declared_skip: policy.engine_declared || outside.is_some() || asleep,
            detail: reason,
            alternative: case
                .alternative_to
                .map(|alternative| format!("{}.{alternative}", spec.class_id()))
                .unwrap_or_default(),
            platforms: outside.map(|scope| scope.listed()).unwrap_or_default(),
            display_asleep: asleep,
            ..GateOutcome::new(self.test_id.clone(), Outcome::Skipped)
        });
    }

    fn settle(
        &mut self,
        result: CaseOutcome,
        spec: &LiveSuiteSpec,
        case: &LiveCaseSpec,
        policy: SkipPolicy,
        platform: Platform,
    ) {
        match result {
            Ok(()) => {}
            Err(CaseError::Skipped(reason)) => self.skip(spec, case, policy, platform, reason),
            Err(error @ CaseError::Failed(_)) => self.record(Outcome::Failed, error.to_string()),
            Err(error @ CaseError::Error(_)) => self.record(Outcome::Error, error.to_string()),
        }
    }

    fn finish(self, quarantine: Option<u32>) -> (GateOutcome, bool) {
        let duration = round3(clock::seconds_since(self.started).max(0.0));
        let setup = round3(self.setup_seconds);
        let teardown = round3(self.teardown_seconds);
        let failed = self.failed
            || self
                .subtests
                .iter()
                .any(|problem| !problem.detail.starts_with("undeclared skip: "));
        if let (Some(entry), None, true) =
            (&self.skip_entry, &self.pending, self.subtests.is_empty())
        {
            return (
                GateOutcome {
                    display_asleep: entry.display_asleep || self.display_asleep,
                    duration_seconds: duration,
                    setup_seconds: setup,
                    teardown_seconds: teardown,
                    ..entry.clone()
                },
                failed,
            );
        }
        let (mut outcome, mut details) = match self.pending {
            Some((outcome, details)) => (Some(outcome), details),
            None => (None, Vec::new()),
        };
        for problem in &self.subtests {
            outcome = Some(Outcome::worse(outcome, problem.outcome.outcome()));
            details.push(if problem.detail.is_empty() {
                problem.subtest.clone()
            } else {
                format!("{}: {}", problem.subtest, problem.detail)
            });
        }
        let mut unique: Vec<String> = Vec::new();
        for detail in details {
            if !detail.is_empty() && !unique.contains(&detail) {
                unique.push(detail);
            }
        }
        (
            GateOutcome {
                detail: unique.join("; "),
                quarantine,
                display_asleep: self.display_asleep,
                duration_seconds: duration,
                setup_seconds: setup,
                teardown_seconds: teardown,
                subtests: self.subtests,
                undeclared_subtest_skip: self.undeclared_subtest_skip,
                ..GateOutcome::new(self.test_id, outcome.unwrap_or(Outcome::Passed))
            },
            failed,
        )
    }
}

pub struct WorkerRun {
    pub outcomes: Vec<GateOutcome>,
    pub successful: bool,
}

impl WorkerRun {
    fn emit(&mut self, entry: GateOutcome) {
        eprintln!("{}", entry.line());
        self.outcomes.push(entry);
    }

    fn fixture_error(&mut self, name: &str, spec: &LiveSuiteSpec, detail: String) {
        self.successful = false;
        self.emit(GateOutcome {
            detail,
            fixture_error: true,
            ..GateOutcome::new(format!("{name} ({})", spec.class_id()), Outcome::Error)
        });
    }
}

fn run_case(
    run: &mut WorkerRun,
    suite: &mut SuiteState,
    case: &LiveCaseSpec,
    engine: &str,
    platform: Platform,
    class_skip: Option<&str>,
) {
    let spec = suite.spec;
    let test_id = spec.test_id(case);
    let policy = skip_policy(spec, case, engine, platform);
    let mut record = TestRecord::new(test_id.clone());
    let skip = class_skip
        .map(str::to_owned)
        .or_else(|| case.platforms.and_then(|scope| scope.skip_reason(platform)));
    if let Some(reason) = skip {
        record.skip(spec, case, policy, platform, reason);
    } else {
        let setup_started = clock::now();
        let harness = LiveHarness::set_up(suite, &test_id);
        record.setup_seconds = clock::seconds_since(setup_started);
        match harness {
            Err(error) => record.settle(Err(error), spec, case, policy, platform),
            Ok(mut harness) => {
                let mut context = CaseContext::new(&mut harness, test_id.clone(), policy);
                let result = (case.body)(&mut context);
                let findings = context.into_findings();
                record.subtests = findings.subtests;
                record.undeclared_subtest_skip = findings.undeclared_subtest_skip;
                record.display_asleep = findings.display_asleep;
                record.settle(result, spec, case, policy, platform);
                let teardown_started = clock::now();
                let torn = harness.tear_down(suite);
                record.teardown_seconds = clock::seconds_since(teardown_started);
                record.settle(torn, spec, case, policy, platform);
            }
        }
    }
    let (entry, failed) = record.finish(case.quarantine_issue(platform));
    if failed {
        run.successful = false;
    }
    run.emit(entry);
}

pub fn run_suite(
    run: &mut WorkerRun,
    spec: &'static LiveSuiteSpec,
    environ: &Environ,
    platform: Platform,
) {
    let engine = crate::engine::selected_engine_name(environ);
    let class_skip = suite_skip_reason(spec, environ)
        .or_else(|| spec.platforms.and_then(|scope| scope.skip_reason(platform)));
    let cases = spec.ordered_cases();
    if let Some(reason) = class_skip {
        let placeholder = crate::engine::LiveEngine {
            name: Engine::DEFAULT,
            browser_dir: std::path::PathBuf::new(),
        };
        let mut suite = SuiteState::new(spec, placeholder);
        for case in cases {
            run_case(run, &mut suite, case, &engine, platform, Some(&reason));
        }
        return;
    }
    let recorder = match outside_requests() {
        Ok(recorder) => recorder,
        Err(error) => {
            run.fixture_error("setUpClass", spec, format!("RuntimeError: {error}"));
            return;
        }
    };
    let live = match live_engine(environ) {
        Ok(live) => live,
        Err(error) => {
            run.fixture_error("setUpClass", spec, format!("LiveEngineSetupError: {error}"));
            return;
        }
    };
    recorder.take();
    let mut suite = SuiteState::new(spec, live);
    for case in cases {
        run_case(run, &mut suite, case, &engine, platform, None);
    }
    if spec.shared_broker
        && let Err(error) = suite.teardown_shared_broker()
    {
        run.fixture_error("tearDownClass", spec, error.to_string());
    }
    if spec.shared_driver
        && let Err(error) = suite.shared_driver.teardown(spec.class)
    {
        run.fixture_error("tearDownClass", spec, error.to_string());
    }
    if let Err(error) = assert_no_outside_requests(recorder, spec.class) {
        run.fixture_error("tearDownClass", spec, format!("AssertionError: {error}"));
    }
}

pub fn run_engine_suite(
    suites: &[&'static LiveSuiteSpec],
    report: &Path,
    environ: &Environ,
    platform: Platform,
) -> Result<i32, ReportError> {
    let engine = crate::engine::selected_engine_name(environ);
    let expected_tests: Vec<String> = suites.iter().flat_map(|suite| suite.test_ids()).collect();
    if platform == Platform::Darwin && suites.iter().any(|suite| suite.clipboard) {
        eprintln!("{CLIPBOARD_NOTICE}");
    }
    let started = clock::now();
    let mut run = WorkerRun {
        outcomes: Vec::new(),
        successful: true,
    };
    for suite in suites {
        run_suite(&mut run, suite, environ, platform);
    }
    let duration = round3(clock::seconds_since(started).max(0.0));
    for entry in &run.outcomes {
        if matches!(entry.outcome, Outcome::Failed | Outcome::Error) {
            eprintln!("\n{}\n{}", entry.test, entry.detail);
        }
    }
    let exit_code = i32::from(!run.successful);
    let result = EngineResult {
        engine,
        outcomes: run.outcomes,
        exit_code,
        workers: 1,
        duration_seconds: duration,
        binary: reported_binary(environ),
        expected_tests,
    };
    write_staged(report, &python_json(&result.to_report())?)?;
    Ok(exit_code)
}

pub fn reported_binary(environ: &Environ) -> String {
    environ
        .get(crate::engine::BROKER_BIN_ENV)
        .cloned()
        .unwrap_or_else(|| "python".into())
}

#[cfg(test)]
mod tests {
    use super::{TestRecord, suite_skip_reason};
    use crate::engine::Environ;
    use crate::registry::{
        CaseError, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform, PlatformScope,
        SkipPolicy,
    };
    use crate::report::{Outcome, SubtestOutcome, SubtestProblem};

    fn body(_: &mut crate::registry::CaseContext<'_>) -> crate::registry::CaseOutcome {
        Ok(())
    }

    const CASES: &[LiveCaseSpec] = &[LiveCaseSpec::new("test_a", body)];
    const NEUTRAL: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_x",
        "X",
        EngineScope::Neutral,
        Lane::Parallel,
        CASES,
    );
    const SIGNED_ONLY: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_x",
        "Y",
        EngineScope::Specific {
            engines: &[Engine::FirefoxSigned],
            covered_by: "tests.test_live_z",
        },
        Lane::Parallel,
        CASES,
    );
    const PUBLIC: LiveSuiteSpec = LiveSuiteSpec::new(
        "tests.test_live_x",
        "P",
        EngineScope::PublicTarget {
            opt_in_env: "BETAKE_PUBLIC_SEARCH",
        },
        Lane::Parallel,
        CASES,
    );

    fn environ(pairs: &[(&str, &str)]) -> Environ {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn policy() -> SkipPolicy {
        SkipPolicy {
            engine_declared: false,
            platform_declared: false,
            display_asleep_reason: Some("the display sleeps"),
        }
    }

    #[test]
    fn suites_skip_unless_enabled_opted_in_and_on_their_engine() {
        let patched = environ(&[("BETAKE_ENGINE", "firefox-patched")]);
        assert_eq!(
            Some("set BETAKE_LIVE_SUITE=1 or BETAKE_ENGINE to run the live suite".to_owned()),
            suite_skip_reason(&NEUTRAL, &Environ::new())
        );
        assert_eq!(None, suite_skip_reason(&NEUTRAL, &patched));
        assert_eq!(
            Some("firefox-patched is outside this test's engines (firefox-signed); tests.test_live_z covers the behaviour".to_owned()),
            suite_skip_reason(&SIGNED_ONLY, &patched)
        );
        assert!(SIGNED_ONLY.engine_declared_skip("firefox-patched"));
        assert_eq!(
            Some("set BETAKE_PUBLIC_SEARCH=1 to load public targets".to_owned()),
            suite_skip_reason(&PUBLIC, &patched)
        );
        let opted = environ(&[
            ("BETAKE_ENGINE", "firefox-patched"),
            ("BETAKE_PUBLIC_SEARCH", "1"),
        ]);
        assert_eq!(None, suite_skip_reason(&PUBLIC, &opted));
    }

    #[test]
    fn a_failure_after_an_error_keeps_the_worse_outcome_and_both_details() {
        let mut record = TestRecord::new("t.a".into());
        record.record(Outcome::Error, "BrokerError: gone".into());
        record.record(Outcome::Failed, "AssertionError: 1 != 2".into());
        record.record(Outcome::Failed, "AssertionError: 1 != 2".into());
        let (entry, failed) = record.finish(Some(4));
        assert!(failed);
        assert_eq!(Outcome::Error, entry.outcome);
        assert_eq!("BrokerError: gone; AssertionError: 1 != 2", entry.detail);
        assert_eq!(Some(4), entry.quarantine);
    }

    #[test]
    fn subtest_problems_decide_the_outcome_and_name_themselves() {
        let mut record = TestRecord::new("t.a".into());
        record.subtests.push(SubtestProblem {
            subtest: "t.a [one]".into(),
            outcome: SubtestOutcome::Failed,
            detail: "AssertionError: x".into(),
        });
        let (entry, failed) = record.finish(None);
        assert!(failed);
        assert_eq!(Outcome::Failed, entry.outcome);
        assert_eq!("t.a [one]: AssertionError: x", entry.detail);
    }

    #[test]
    fn a_top_level_skip_is_declared_by_platform_display_or_engine() {
        let case = LiveCaseSpec::new("test_a", body).platform_specific(PlatformScope {
            platforms: &[Platform::Linux],
            needs: "xdotool",
        });
        let mut record = TestRecord::new("t.a".into());
        record.skip(
            &NEUTRAL,
            &case,
            policy(),
            Platform::Darwin,
            "darwin is outside".into(),
        );
        let (entry, failed) = record.finish(None);
        assert!(!failed);
        assert_eq!(Outcome::Skipped, entry.outcome);
        assert!(entry.declared_skip);
        assert_eq!("linux", entry.platforms);
        let plain = LiveCaseSpec::new("test_b", body).alternative_to("test_a");
        let mut record = TestRecord::new("t.b".into());
        record.settle(
            Err(CaseError::Skipped("the display sleeps".into())),
            &NEUTRAL,
            &plain,
            policy(),
            Platform::Darwin,
        );
        let (entry, _) = record.finish(None);
        assert!(entry.declared_skip);
        assert!(entry.display_asleep);
        assert_eq!("tests.test_live_x.X.test_a", entry.alternative);
        let mut record = TestRecord::new("t.c".into());
        record.settle(
            Err(CaseError::Skipped("no reason".into())),
            &NEUTRAL,
            &plain,
            policy(),
            Platform::Darwin,
        );
        let (entry, _) = record.finish(None);
        assert!(!entry.declared_skip);
    }
}
