use std::path::PathBuf;

use betake_live::registry::{CaseError, CaseOutcome, python_equal};
use betake_live::suites::slice6a_firefox_build::behaviour::{
    Behaviour, behaviours, cadence_behaviour, cadence_rate_variables, click_count_behaviour,
    discarded_blits_behaviour, driver_gpu_process, frame_capture_behaviour,
};
use betake_live::suites::slice6a_firefox_build::browser::{BrowserRequest, run_browser};
use betake_live::suites::slice6a_firefox_build::detection::{
    detection_report, environment_differences, stock_problems,
};
use betake_live::suites::slice6a_firefox_build::fields::{key, list, numbers, path, text};
use betake_live::suites::slice6a_firefox_build::host::read_displays_asleep;
use betake_live::suites::slice6a_firefox_build::manifest::{
    MOZILLA_APP_ENV, PATCHED_APP_ENV, app_from_environment, engine_dir, manifest_patch,
    read_manifest, series_manifest,
};
use betake_live::suites::slice6a_firefox_build::presented_device::{early_frames, grid_offsets};
use betake_live::suites::slice6a_firefox_build::problems::{
    CADENCE_INTERVAL_MS, LOG_REPORT, RESUMED_BLITS_MARKER, SKIPPED_BLITS_MARKER, double_clicks,
};
use betake_live::suites::slice6a_firefox_build::python::python_repr;
use betake_live::suites::slice6a_firefox_build::serial::{
    SERIAL_BLOCKED_PATCH, SERIAL_HARDWARE_MARKERS, SERIAL_MARKER_MISSING, SERIAL_NOT_REQUESTED,
    serial_blocked_problems, serial_run,
};
use betake_live::suites::slice6a_firefox_build::webgpu::{stock_windowed_adapter, webgpu_report};
use serde_json::Value;

fn fail(message: String) -> CaseError {
    CaseError::Failed(message)
}

fn ensure(condition: bool, message: &str) -> CaseOutcome {
    if condition {
        Ok(())
    } else {
        Err(fail(message.to_owned()))
    }
}

fn ensure_equal(expected: &Value, actual: &Value) -> CaseOutcome {
    if python_equal(expected, actual) {
        Ok(())
    } else {
        Err(fail(format!(
            "{} != {}",
            python_repr(expected),
            python_repr(actual)
        )))
    }
}

fn ensure_no_problems(problems: &[String]) -> CaseOutcome {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(fail(format!("{problems:?} is not empty")))
    }
}

fn each_subtest(
    behaviours: &[Behaviour],
    mut check: impl FnMut(&Behaviour) -> CaseOutcome,
) -> CaseOutcome {
    let mut failures = Vec::new();
    for behaviour in behaviours {
        match check(behaviour) {
            Ok(()) => {}
            Err(CaseError::Skipped(reason)) => {
                eprintln!("skipped {}: {reason}", behaviour.label());
            }
            Err(error) => failures.push(format!("{}: {error}", behaviour.label())),
        }
    }
    ensure(failures.is_empty(), &failures.join("\n"))
}

fn patched_app() -> Option<PathBuf> {
    let app = app_from_environment(PATCHED_APP_ENV);
    if app.is_none() {
        eprintln!("skipped: set {PATCHED_APP_ENV} to a patched Nightly.app");
    }
    app
}

fn comparison_apps() -> Option<(PathBuf, PathBuf)> {
    let apps = app_from_environment(PATCHED_APP_ENV).zip(app_from_environment(MOZILLA_APP_ENV));
    if apps.is_none() {
        eprintln!(
            "skipped: set {PATCHED_APP_ENV} and {MOZILLA_APP_ENV} to compare with Mozilla's build"
        );
    }
    apps
}

mod series_behaviour_tests {
    use std::collections::BTreeSet;

    use super::{SERIAL_BLOCKED_PATCH, behaviours, engine_dir};

    #[test]
    fn test_every_patch_has_a_behaviour_test() {
        let mut tested: BTreeSet<String> = behaviours()
            .iter()
            .map(|behaviour| behaviour.patch_number.to_owned())
            .collect();
        tested.insert(SERIAL_BLOCKED_PATCH.to_owned());
        let series = std::fs::read_to_string(engine_dir().join("series")).unwrap();
        let numbers: BTreeSet<String> = series
            .lines()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                name.split_once('-')
                    .map_or(name, |(number, _)| number)
                    .to_owned()
            })
            .collect();

        assert!(!numbers.is_empty());
        assert_eq!(
            BTreeSet::<String>::new(),
            numbers.difference(&tested).cloned().collect()
        );
    }
}

mod patched_build_tests {
    use betake_live::registry::CaseOutcome;
    use betake_live::suites::slice6a_firefox_build::behaviour::Behaviour;
    use serde_json::{Value, json};

    use super::*;

    fn triples(manifest: &Value) -> CaseOutcome<Value> {
        Ok(Value::Array(
            list(key(manifest, "patches")?)?
                .iter()
                .map(|patch| {
                    Ok(json!([
                        key(patch, "name")?,
                        key(patch, "sha256")?,
                        key(patch, "gates")?
                    ]))
                })
                .collect::<CaseOutcome<_>>()?,
        ))
    }

    #[test]
    fn test_manifest_lists_exactly_the_applied_series() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let series = series_manifest()?;
        let manifest = read_manifest(&app)?;

        ensure_equal(
            &json!([key(&series, "tag")?, key(&series, "revision")?]),
            &json!([key(&manifest, "tag")?, key(&manifest, "revision")?]),
        )?;
        ensure_equal(&triples(&series)?, &triples(&manifest)?)
    }

    #[test]
    fn test_the_experiment_reads_the_same_manifest() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let result = run_browser(
            &app,
            &BrowserRequest {
                steps: Some(&[]),
                ..BrowserRequest::new("input.html", "page")
            },
        )?;

        let manifest = result
            .reports
            .get("manifest")
            .ok_or_else(|| CaseError::error("KeyError", "'manifest'"))?;
        let listed = text(key(manifest, "text")?)?;
        let reported: Value = serde_json::from_str(listed)
            .map_err(|error| CaseError::error("JSONDecodeError", error))?;
        ensure_equal(&reported, &read_manifest(&app)?)
    }

    #[test]
    fn test_each_behaviour_holds_with_its_variable() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        each_subtest(&behaviours(), |behaviour| {
            manifest_patch(&app, behaviour.patch_number)?;
            ensure_no_problems(&behaviour.run(&app, true)?)
        })
    }

    #[test]
    fn test_each_patch_is_inert_without_its_variable() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        each_subtest(&behaviours(), |behaviour| {
            manifest_patch(&app, behaviour.patch_number)?;
            let problems = stock_problems(behaviour, &app, false, read_displays_asleep)?;
            ensure(
                !problems.is_empty(),
                "the stock behaviour reported no problems",
            )
        })
    }

    #[test]
    fn test_presses_never_double_click_without_the_click_count_gate() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let behaviour = click_count_behaviour();
        manifest_patch(&app, behaviour.patch_number)?;

        let report = behaviour.report(&app, false)?;

        ensure(
            double_clicks(&report)?.is_empty(),
            "a double click reached the page",
        )?;
        let mut details: Vec<&Value> = Vec::new();
        for event in list(path(&report, &["page", "log"])?)? {
            if key(event, "type")? == "click" {
                details.push(key(event, "detail")?);
            }
        }
        ensure(
            !details.is_empty() && details.iter().all(|detail| python_equal(detail, &json!(1))),
            &format!("click details are not {{1}}: {details:?}"),
        )
    }

    #[test]
    fn test_frames_stay_on_the_grid_without_the_early_frames_gate() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let cadence = cadence_behaviour();
        manifest_patch(&app, cadence.patch_number)?;
        let strict = Behaviour {
            variables: cadence_rate_variables(),
            ..cadence
        };

        let report = strict.report(&app, true)?;
        let idle = numbers(path(&report, &["page", "idleFrames"])?)?;

        ensure(
            early_frames(&grid_offsets(&idle, CADENCE_INTERVAL_MS)) == 0,
            "frames arrived early on a strict clock",
        )
    }

    #[test]
    fn test_frame_capture_refuses_to_start_without_its_gate() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let behaviour = frame_capture_behaviour();
        manifest_patch(&app, behaviour.patch_number)?;

        let report = behaviour.report(&app, false)?;

        ensure_equal(
            &json!({"error": "NS_ERROR_NOT_AVAILABLE"}),
            key(&report, "capture")?,
        )
    }

    #[test]
    fn test_a_gated_serial_request_is_refused_after_the_stock_delay_without_touching_ports()
    -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        manifest_patch(&app, SERIAL_BLOCKED_PATCH)?;

        ensure_no_problems(&serial_blocked_problems(&serial_run(&app, true)?))
    }

    #[test]
    fn test_without_the_serial_gate_no_port_is_requested_and_the_marker_is_missing() -> CaseOutcome
    {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        manifest_patch(&app, SERIAL_BLOCKED_PATCH)?;

        let run = serial_run(&app, false)?;
        let problems = serial_blocked_problems(&run);

        ensure(run.present, "navigator.serial is absent")?;
        ensure(run.request.is_none(), "a port was requested")?;
        ensure(
            problems
                .iter()
                .any(|problem| problem == SERIAL_NOT_REQUESTED),
            "the request is not reported missing",
        )?;
        ensure(
            problems
                .iter()
                .any(|problem| problem == SERIAL_MARKER_MISSING),
            "the marker is not reported missing",
        )?;
        for marker in SERIAL_HARDWARE_MARKERS {
            ensure(
                !run.log_text.contains(marker),
                &format!("the log shows {marker}"),
            )?;
        }
        Ok(())
    }

    #[test]
    fn test_without_the_discarded_blits_gate_no_marker_is_logged() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };
        let behaviour = discarded_blits_behaviour();
        manifest_patch(&app, behaviour.patch_number)?;

        let report = behaviour.report(&app, false)?;
        let log = text(key(&report, LOG_REPORT)?)?;

        ensure(
            !log.contains(SKIPPED_BLITS_MARKER),
            &format!("the log shows \"{SKIPPED_BLITS_MARKER}\""),
        )?;
        ensure(
            !log.contains(RESUMED_BLITS_MARKER),
            &format!("the log shows \"{RESUMED_BLITS_MARKER}\""),
        )
    }

    #[test]
    fn test_the_gpu_process_leaves_the_detection_page_unchanged() -> CaseOutcome {
        let Some(app) = patched_app() else {
            return Ok(());
        };

        ensure_no_problems(&environment_differences(
            &detection_report(&app, &driver_gpu_process())?,
            &detection_report(&app, &[])?,
        ))
    }
}

mod mozilla_build_comparison_tests {
    use betake_live::registry::CaseOutcome;

    use super::*;

    #[test]
    fn test_detection_page_matches_without_variables() -> CaseOutcome {
        let Some((patched, mozilla)) = comparison_apps() else {
            return Ok(());
        };

        ensure_no_problems(&environment_differences(
            &detection_report(&patched, &[])?,
            &detection_report(&mozilla, &[])?,
        ))
    }

    #[test]
    fn test_webgpu_answers_as_stock_windowed_firefox_with_the_gpu_process() -> CaseOutcome {
        let Some((patched, mozilla)) = comparison_apps() else {
            return Ok(());
        };
        let mut failures = Vec::new();
        for (build, app) in [("mozilla", &mozilla), ("patched", &patched)] {
            let outcome = webgpu_report(app, &driver_gpu_process())
                .and_then(|report| ensure_equal(&stock_windowed_adapter(), &report));
            if let Err(error) = outcome {
                failures.push(format!("build={build}: {error}"));
            }
        }
        ensure(failures.is_empty(), &failures.join("\n"))
    }

    #[test]
    fn test_each_behaviour_fails_on_mozillas_build() -> CaseOutcome {
        let Some((_, mozilla)) = comparison_apps() else {
            return Ok(());
        };
        each_subtest(&behaviours(), |behaviour| {
            let problems = stock_problems(behaviour, &mozilla, true, read_displays_asleep)?;
            ensure(!problems.is_empty(), "Mozilla's build reported no problems")
        })
    }

    #[test]
    fn test_mozillas_build_is_never_asked_for_a_port_and_lacks_the_serial_marker() -> CaseOutcome {
        let Some((_, mozilla)) = comparison_apps() else {
            return Ok(());
        };

        let run = serial_run(&mozilla, true)?;
        let problems = serial_blocked_problems(&run);

        ensure(run.present, "navigator.serial is absent")?;
        ensure(run.request.is_none(), "a port was requested")?;
        ensure(
            problems
                .iter()
                .any(|problem| problem == SERIAL_NOT_REQUESTED),
            "the request is not reported missing",
        )?;
        ensure(
            problems
                .iter()
                .any(|problem| problem == SERIAL_MARKER_MISSING),
            "the marker is not reported missing",
        )
    }
}

mod cadence_check_tests {
    use std::sync::LazyLock;

    use betake_live::suites::slice6a_firefox_build::problems::{
        CADENCE_MOVES, SKIPPED_BLITS_MARKER, cadence_problems, discarded_blits_problems,
        gpu_discarded_blits_problems,
    };
    use serde_json::{Value, json};

    use super::CADENCE_INTERVAL_MS;

    static PATCHED_INTERVALS: LazyLock<Vec<f64>> = LazyLock::new(|| {
        let cycle = [8.34, 8.34, 8.34, 8.34, 8.34, 8.32, 7.63, 9.03];
        cycle.repeat(15)
    });

    fn cadence_report(intervals: &[f64], coalesced: Option<&[i64]>) -> Value {
        let counts = coalesced.map_or_else(|| vec![1; CADENCE_MOVES], <[i64]>::to_vec);
        let mut log = vec![json!({"type": "pointerdown"})];
        log.extend(
            counts
                .iter()
                .map(|count| json!({"type": "pointermove", "coalesced": count})),
        );
        json!({"page": {"idleFrames": intervals, "log": log}})
    }

    #[test]
    fn test_the_patched_cadence_passes() {
        assert_eq!(
            Vec::<String>::new(),
            cadence_problems(&cadence_report(&PATCHED_INTERVALS, None)).unwrap()
        );
    }

    #[test]
    fn test_moves_coalesced_into_fewer_events_still_count() {
        let mut coalesced = vec![1; CADENCE_MOVES - 6];
        coalesced.extend([2, 2, 2]);

        assert_eq!(
            Vec::<String>::new(),
            cadence_problems(&cadence_report(&PATCHED_INTERVALS, Some(&coalesced))).unwrap()
        );
    }

    #[test]
    fn test_a_lost_move_fails() {
        let coalesced = vec![1; CADENCE_MOVES - 1];

        assert_eq!(
            vec![format!(
                "{} coalesced pointer moves for {CADENCE_MOVES} moves",
                CADENCE_MOVES - 1
            )],
            cadence_problems(&cadence_report(&PATCHED_INTERVALS, Some(&coalesced))).unwrap()
        );
    }

    #[test]
    fn test_a_tenth_of_late_frames_still_passes() {
        let mut intervals = PATCHED_INTERVALS[..108].to_vec();
        intervals.extend([10.66; 12]);

        assert_eq!(
            Vec::<String>::new(),
            cadence_problems(&cadence_report(&intervals, None)).unwrap()
        );
    }

    #[test]
    fn test_more_late_frames_fail_on_their_share() {
        let mut intervals = PATCHED_INTERVALS[..107].to_vec();
        intervals.extend([10.66; 13]);

        assert_eq!(
            vec![format!(
                "89% of 120 idle rAF intervals within 1.0 ms of {CADENCE_INTERVAL_MS:.2} ms"
            )],
            cadence_problems(&cadence_report(&intervals, None)).unwrap()
        );
    }

    #[test]
    fn test_the_stock_sixty_hertz_cadence_fails() {
        let problems = cadence_problems(&cadence_report(&[16.66; 120], None)).unwrap();

        assert_eq!("idle rAF median 16.66 ms", problems[0]);
        assert_eq!(3, problems.len());
    }

    #[test]
    fn test_a_median_off_by_more_than_a_fifth_of_a_millisecond_fails() {
        let shifted: Vec<f64> = PATCHED_INTERVALS
            .iter()
            .map(|interval| interval + 0.22)
            .collect();

        assert_eq!(
            vec!["idle rAF median 8.56 ms".to_owned()],
            cadence_problems(&cadence_report(&shifted, None)).unwrap()
        );
    }

    #[test]
    fn test_a_strict_clock_fails_for_lacking_early_frames() {
        let mut intervals = vec![8.34; 118];
        intervals.extend([8.32, 8.35]);

        assert_eq!(
            vec!["0 idle rAF intervals over 0.4 ms short".to_owned()],
            cadence_problems(&cadence_report(&intervals, None)).unwrap()
        );
    }

    #[test]
    fn test_no_frame_fails() {
        assert!(
            cadence_problems(&cadence_report(&[], None))
                .unwrap()
                .iter()
                .any(|problem| problem == "no idle rAF interval")
        );
    }

    #[test]
    fn test_the_patched_cadence_passes_while_blits_are_skipped() {
        let mut report = cadence_report(&PATCHED_INTERVALS, None);
        report["log"] = json!(format!(
            "RenderCompositorSWGL[0x1] {SKIPPED_BLITS_MARKER}, by MOZ_HEADLESS_SKIP_DISCARDED_BLITS"
        ));

        assert_eq!(
            Vec::<String>::new(),
            discarded_blits_problems(&report).unwrap()
        );
    }

    #[test]
    fn test_the_patched_cadence_fails_without_skipped_blits() {
        let mut report = cadence_report(&PATCHED_INTERVALS, None);
        report["log"] = json!("");

        assert_eq!(
            vec![format!("the log lacks \"{SKIPPED_BLITS_MARKER}\"")],
            discarded_blits_problems(&report).unwrap()
        );
    }

    #[test]
    fn test_the_gpu_process_cadence_requires_skipped_blits_in_the_gpu_process() {
        let mut gpu_report = cadence_report(&PATCHED_INTERVALS, None);
        gpu_report["log"] = json!(format!(
            "[GPU 1234: Renderer]: I/HeadlessDiscardedBlits RenderCompositorSWGL[0x1] {SKIPPED_BLITS_MARKER}, by MOZ_HEADLESS_SKIP_DISCARDED_BLITS"
        ));
        assert_eq!(
            Vec::<String>::new(),
            gpu_discarded_blits_problems(&gpu_report).unwrap()
        );

        let mut parent_only = cadence_report(&PATCHED_INTERVALS, None);
        parent_only["log"] = json!(format!(
            "[Parent 1234: Renderer]: I/HeadlessDiscardedBlits RenderCompositorSWGL[0x1] {SKIPPED_BLITS_MARKER}, by MOZ_HEADLESS_SKIP_DISCARDED_BLITS"
        ));
        assert_eq!(
            vec![format!(
                "the GPU process log lacks \"{SKIPPED_BLITS_MARKER}\""
            )],
            gpu_discarded_blits_problems(&parent_only).unwrap()
        );
    }
}

mod stock_cadence_skip_tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::path::Path;

    use betake_live::suites::slice6a_firefox_build::behaviour::StockRun;
    use betake_live::suites::slice6a_firefox_build::problems::STOCK_CADENCE_FOLLOWS_THE_DISPLAY;

    use super::*;

    struct FakeBehaviour {
        follows_the_display: bool,
        runs: Cell<usize>,
    }

    impl StockRun for FakeBehaviour {
        fn stock_follows_the_display(&self) -> bool {
            self.follows_the_display
        }

        fn run(&self, _app: &Path, _enabled: bool) -> CaseOutcome<Vec<String>> {
            self.runs.set(self.runs.get() + 1);
            Ok(vec!["idle rAF median 16.66 ms".to_owned()])
        }
    }

    fn cadence() -> CaseOutcome<Behaviour> {
        behaviours()
            .into_iter()
            .find(|behaviour| behaviour.patch_number == "0004")
            .ok_or_else(|| CaseError::error("StopIteration", "no cadence behaviour"))
    }

    fn stock(readings: &[bool]) -> CaseOutcome<(FakeBehaviour, CaseOutcome<Vec<String>>)> {
        let behaviour = FakeBehaviour {
            follows_the_display: cadence()?.stock_follows_the_display,
            runs: Cell::new(0),
        };
        let remaining = RefCell::new(VecDeque::from(readings.to_vec()));
        let outcome = stock_problems(&behaviour, Path::new("Nightly.app"), true, || {
            remaining
                .borrow_mut()
                .pop_front()
                .ok_or_else(|| CaseError::error("StopIteration", "no reading left"))
        });
        Ok((behaviour, outcome))
    }

    #[test]
    fn test_only_the_cadence_follows_the_display() {
        assert_eq!(
            vec!["0004"],
            behaviours()
                .iter()
                .filter(|behaviour| behaviour.stock_follows_the_display)
                .map(|behaviour| behaviour.patch_number)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_the_stock_cadence_runs_while_every_display_sleeps() -> CaseOutcome {
        let (behaviour, problems) = stock(&[true, true])?;

        assert_eq!(1, behaviour.runs.get());
        assert_eq!(Ok(vec!["idle rAF median 16.66 ms".to_owned()]), problems);
        Ok(())
    }

    #[test]
    fn test_an_awake_display_skips_with_its_reason_before_launching() -> CaseOutcome {
        let (behaviour, outcome) = stock(&[false])?;

        let Err(CaseError::Skipped(reason)) = &outcome else {
            panic!("not skipped: {outcome:?}");
        };
        assert_eq!(STOCK_CADENCE_FOLLOWS_THE_DISPLAY, reason);
        assert_eq!(
            STOCK_CADENCE_FOLLOWS_THE_DISPLAY,
            outcome.unwrap_err().to_string()
        );
        assert_eq!(0, behaviour.runs.get());
        Ok(())
    }

    #[test]
    fn test_a_display_waking_during_the_run_skips_with_its_reason() -> CaseOutcome {
        let (_, outcome) = stock(&[true, false])?;

        let Err(CaseError::Skipped(reason)) = &outcome else {
            panic!("not skipped: {outcome:?}");
        };
        assert_eq!(STOCK_CADENCE_FOLLOWS_THE_DISPLAY, reason);
        assert_eq!(
            STOCK_CADENCE_FOLLOWS_THE_DISPLAY,
            outcome.unwrap_err().to_string()
        );
        Ok(())
    }
}

mod display_state_tests {
    use std::cell::RefCell;

    use betake_live::registry::{CaseError, CaseOutcome};
    use betake_live::suites::slice6a_firefox_build::host::{
        Completed, DISPLAY_COPROCESSORS_COMMAND, displays_asleep, read_displays_asleep_with,
    };
    use betake_live::suites::slice6a_firefox_build::plist::{self, Plist};
    use betake_live::suites::slice6a_firefox_build::zip::fixture_dir;

    fn captured(name: &str) -> CaseOutcome<Vec<u8>> {
        std::fs::read(fixture_dir().join("ioreg").join(name))
            .map_err(|error| CaseError::error("OSError", error))
    }

    fn with_power_states(source: &[u8], states: &[(&str, Plist)]) -> CaseOutcome<Vec<u8>> {
        let Plist::Array(mut coprocessors) = plist::loads(source)? else {
            return Err(CaseError::error("TypeError", "not a list of coprocessors"));
        };
        for coprocessor in &mut coprocessors {
            let role = coprocessor
                .get("role")
                .and_then(Plist::as_text)
                .ok_or_else(|| CaseError::error("KeyError", "role"))?
                .to_owned();
            if let Some((_, state)) = states.iter().find(|(name, _)| *name == role) {
                coprocessor.set("DCPPowerState", state.clone())?;
            }
        }
        Ok(plist::dumps(&Plist::Array(coprocessors)))
    }

    #[test]
    fn test_every_coprocessor_powered_down_reads_as_asleep() -> CaseOutcome {
        assert!(displays_asleep(&captured("dcp-asleep.plist")?)?);
        Ok(())
    }

    #[test]
    fn test_the_built_in_display_powered_reads_as_awake() -> CaseOutcome {
        assert!(!displays_asleep(&captured("dcp-awake.plist")?)?);
        Ok(())
    }

    #[test]
    fn test_an_external_display_powered_with_the_lid_closed_reads_as_awake() -> CaseOutcome {
        let external = with_power_states(
            &captured("dcp-asleep.plist")?,
            &[("DCPEXT1", Plist::Integer(4))],
        )?;

        assert!(!displays_asleep(&external)?);
        Ok(())
    }

    #[test]
    fn test_no_display_coprocessor_reads_as_awake() -> CaseOutcome {
        assert!(!displays_asleep(b"")?);
        assert!(!displays_asleep(&plist::dumps(&Plist::Array(Vec::new())))?);
        Ok(())
    }

    #[test]
    fn test_a_coprocessor_without_a_power_state_reads_as_awake() -> CaseOutcome {
        let unknown = with_power_states(
            &captured("dcp-asleep.plist")?,
            &[("DCP", Plist::String("off".into()))],
        )?;

        assert!(!displays_asleep(&unknown)?);
        Ok(())
    }

    #[test]
    fn test_the_reader_lists_the_coprocessors_through_ioreg() -> CaseOutcome {
        let command = RefCell::new(Vec::new());
        let asleep = read_displays_asleep_with(|arguments| {
            *command.borrow_mut() = arguments.iter().map(|part| (*part).to_owned()).collect();
            Ok(Completed {
                status: 0,
                stdout: captured("dcp-asleep.plist")?,
            })
        })?;

        assert!(asleep);
        assert_eq!(DISPLAY_COPROCESSORS_COMMAND.to_vec(), command.into_inner());
        Ok(())
    }

    #[test]
    fn test_a_failing_ioreg_reads_as_awake() -> CaseOutcome {
        let asleep = read_displays_asleep_with(|_| {
            Ok(Completed {
                status: 1,
                stdout: captured("dcp-asleep.plist")?,
            })
        })?;

        assert!(!asleep);
        Ok(())
    }
}

mod input_idle_tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use betake_live::registry::CaseOutcome;
    use betake_live::suites::slice6a_firefox_build::host::{
        Completed, HID_SYSTEM_COMMAND, input_idle_seconds, read_input_idle_seconds_with,
    };
    use betake_live::suites::slice6a_firefox_build::plist::{self, Plist};

    fn hid_systems(idle_nanoseconds: &[Plist]) -> Vec<u8> {
        plist::dumps(&Plist::Array(
            idle_nanoseconds
                .iter()
                .map(|idle| {
                    Plist::Dict(BTreeMap::from([
                        (
                            "CFBundleIdentifier".to_owned(),
                            Plist::String("com.apple.iokit.IOHIDFamily".into()),
                        ),
                        ("HIDIdleTime".to_owned(), idle.clone()),
                    ]))
                })
                .collect(),
        ))
    }

    #[test]
    fn test_the_idle_time_is_read_in_seconds() -> CaseOutcome {
        assert_eq!(
            Some(25.5),
            input_idle_seconds(&hid_systems(&[Plist::Integer(25_500_000_000)]))?
        );
        Ok(())
    }

    #[test]
    fn test_the_most_recent_input_of_any_hid_system_counts() -> CaseOutcome {
        assert_eq!(
            Some(2.0),
            input_idle_seconds(&hid_systems(&[
                Plist::Integer(90_000_000_000),
                Plist::Integer(2_000_000_000),
            ]))?
        );
        Ok(())
    }

    #[test]
    fn test_no_hid_idle_time_reads_as_unknown() -> CaseOutcome {
        assert_eq!(None, input_idle_seconds(b"")?);
        assert_eq!(None, input_idle_seconds(&hid_systems(&[]))?);
        assert_eq!(
            None,
            input_idle_seconds(&hid_systems(&[Plist::String("soon".into())]))?
        );
        Ok(())
    }

    #[test]
    fn test_the_reader_asks_ioreg_for_the_hid_system() -> CaseOutcome {
        let command = RefCell::new(Vec::new());
        let idle = read_input_idle_seconds_with(|arguments| {
            *command.borrow_mut() = arguments.iter().map(|part| (*part).to_owned()).collect();
            Ok(Completed {
                status: 0,
                stdout: hid_systems(&[Plist::Integer(30_000_000_000)]),
            })
        })?;

        assert_eq!(Some(30.0), idle);
        assert_eq!(HID_SYSTEM_COMMAND.to_vec(), command.into_inner());
        Ok(())
    }

    #[test]
    fn test_a_failing_ioreg_reads_as_unknown() -> CaseOutcome {
        let idle = read_input_idle_seconds_with(|_| {
            Ok(Completed {
                status: 1,
                stdout: hid_systems(&[Plist::Integer(30_000_000_000)]),
            })
        })?;

        assert_eq!(None, idle);
        Ok(())
    }
}

mod malformed_report_tests {
    use betake_live::registry::{CaseError, CaseOutcome};
    use betake_live::suites::slice6a_firefox_build::problems::{
        RESUMED_BLITS_MARKER, SKIPPED_BLITS_MARKER, cadence_problems,
        capture_after_discarded_blits_problems, click_count_problems, colour_problems,
        double_clicks, drag_problems, encoded_problems, frame_capture_problems,
        held_button_problems, lossless_problems,
    };
    use serde_json::{Value, json};

    fn raises<T: std::fmt::Debug>(kind: &str, outcome: CaseOutcome<T>) {
        let detail = match outcome {
            Err(CaseError::Error(detail)) => detail,
            other => format!("not an error: {other:?}"),
        };
        assert!(
            detail.starts_with(&format!("{kind}: ")),
            "expected {kind}, got {detail}"
        );
    }

    fn without(mut report: Value, at: &[&str], name: &str) -> Value {
        let mut slot = &mut report;
        for step in at {
            slot = &mut slot[*step];
        }
        if let Some(fields) = slot.as_object_mut() {
            fields.remove(name);
        }
        report
    }

    fn passed(outcome: CaseOutcome<Vec<String>>) {
        assert_eq!(Ok(Vec::<String>::new()), outcome);
    }

    fn page(log: Value) -> Value {
        json!({"page": {"log": log}})
    }

    #[test]
    fn held_buttons_need_their_log_and_press_state() {
        let held = page(json!([
            {"type": "pointerdown", "buttons": 1, "pressure": 0.5},
            {"type": "pointermove", "buttons": 1, "pressure": 0.5},
            {"type": "pointerup"},
        ]));
        passed(held_button_problems(&held));
        assert_eq!(
            Ok(vec!["no pointermove while held".to_owned()]),
            held_button_problems(&page(json!([
                {"type": "pointerdown", "buttons": 1, "pressure": 0.5},
            ])))
        );
        raises("KeyError", held_button_problems(&json!({"page": {}})));
        raises("TypeError", held_button_problems(&page(json!({}))));
        raises(
            "KeyError",
            held_button_problems(&page(json!([{"buttons": 1}]))),
        );
        raises(
            "KeyError",
            held_button_problems(&page(json!([
                {"type": "pointerdown", "buttons": 1, "pressure": 0.5},
                {"type": "pointermove", "buttons": 1},
            ]))),
        );
    }

    #[test]
    fn colours_need_every_display_reading() {
        let display = json!({"page": {"display": {
            "colorDepth": 30,
            "videoDynamicRangeHigh": true,
            "dynamicRangeHigh": false,
        }}});
        passed(colour_problems(&display));
        raises(
            "KeyError",
            colour_problems(&without(display, &["page", "display"], "dynamicRangeHigh")),
        );
        raises("KeyError", colour_problems(&json!({})));
    }

    fn drags() -> Value {
        page(json!([
            {"type": "dragstart"},
            {"type": "drop", "target": "accept", "data": "payload"},
            {"type": "dragend", "dropEffect": "move"},
            {"type": "dragstart", "target": "source"},
            {"type": "dragenter", "target": "refuse"},
            {"type": "dragleave", "target": "refuse"},
        ]))
    }

    #[test]
    fn drags_need_types_and_refused_targets_but_not_drop_data() {
        passed(drag_problems(&drags()));
        let mut dataless = drags();
        dataless["page"]["log"][1]
            .as_object_mut()
            .unwrap()
            .remove("data");
        assert_eq!(
            Ok(vec![
                "the accepting target got no drop with the payload".to_owned()
            ]),
            drag_problems(&dataless)
        );
        let mut untargeted = drags();
        untargeted["page"]["log"][3]
            .as_object_mut()
            .unwrap()
            .remove("target");
        raises("KeyError", drag_problems(&untargeted));
        let mut untyped = drags();
        untyped["page"]["log"][2]
            .as_object_mut()
            .unwrap()
            .remove("type");
        raises("KeyError", drag_problems(&untyped));
    }

    #[test]
    fn click_counts_need_details_and_trust() {
        let mut log: Vec<Value> = Vec::new();
        for detail in [1, 2, 1, 1, 1, 1] {
            log.push(json!({"type": "mousedown", "detail": detail}));
            log.push(json!({"type": "click", "detail": detail}));
        }
        log.push(json!({"type": "dblclick", "trusted": true, "detail": 2}));
        let clicks = page(Value::Array(log.clone()));
        passed(click_count_problems(&clicks));
        assert_eq!(1, double_clicks(&clicks).unwrap().len());
        log.push(json!({"type": "dblclick", "detail": 2}));
        raises("KeyError", click_count_problems(&page(Value::Array(log))));
        raises(
            "KeyError",
            click_count_problems(&page(json!([{"type": "click"}]))),
        );
        raises("KeyError", double_clicks(&json!({"page": {}})));
    }

    fn capture() -> Value {
        json!({"capture": {
            "gpuProcess": false,
            "frame": [10, 10],
            "box": [10, 10],
            "pixels": {
                "source": [0x99, 0xCC, 0xFF],
                "accept": [0x99, 0xFF, 0x99],
                "page": [0xFF, 0xFF, 0xFF],
            },
        }})
    }

    #[test]
    fn frame_captures_need_their_pixels_unless_absent_or_failed() {
        passed(frame_capture_problems(&capture()));
        assert_eq!(
            Ok(vec!["no capture report".to_owned()]),
            frame_capture_problems(&json!({}))
        );
        assert_eq!(
            Ok(vec!["capture failed: NS_ERROR_NOT_AVAILABLE".to_owned()]),
            frame_capture_problems(&json!({"capture": {"error": "NS_ERROR_NOT_AVAILABLE"}}))
        );
        raises(
            "KeyError",
            frame_capture_problems(&without(capture(), &["capture", "pixels"], "page")),
        );
        raises(
            "KeyError",
            frame_capture_problems(&without(capture(), &["capture"], "box")),
        );
        let mut short = capture();
        short["capture"]["pixels"]["page"] = json!([0xFF, 0xFF]);
        raises("ValueError", frame_capture_problems(&short));
        let mut text = capture();
        text["capture"]["pixels"]["page"] = json!(["ff", 0xFF, 0xFF]);
        raises("TypeError", frame_capture_problems(&text));
    }

    #[test]
    fn captures_after_skipped_blits_need_both_markers() {
        let mut both = capture();
        both["log"] = json!(format!("{SKIPPED_BLITS_MARKER}\n{RESUMED_BLITS_MARKER}"));
        passed(capture_after_discarded_blits_problems(&both));
        let mut skipped = capture();
        skipped["log"] = json!(SKIPPED_BLITS_MARKER);
        assert_eq!(
            Ok(vec![format!("the log lacks \"{RESUMED_BLITS_MARKER}\"")]),
            capture_after_discarded_blits_problems(&skipped)
        );
        raises(
            "KeyError",
            capture_after_discarded_blits_problems(&capture()),
        );
    }

    fn still() -> Value {
        json!({
            "reference": {"differing": 0},
            "pattern": {"checked": 256 * 128, "differing": 0},
            "bitmap": [100, 50],
            "rect": [0, 0, 100, 50],
            "flat": {"white": {"pixel": [255, 255, 255], "expected": [255, 255, 255]}},
            "composite": 5,
            "at": 1,
        })
    }

    fn encoded() -> Value {
        json!({"encode": {
            "still": still(),
            "gpuProcess": false,
            "units": [{"composite": 5}],
            "firstKey": true,
            "parameterSets": true,
            "timestampsIncrease": true,
            "sizes": ["100x50"],
            "frame": [101, 51],
            "profiles": ["42e01f"],
            "decode": {
                "failure": false,
                "output": 3,
                "fed": 3,
                "againstStill": {"psnr": 40.0},
                "flat": {"white": {"pixel": [250, 255, 255], "expected": [255, 255, 255]}},
            },
            "keyRequest": {"key": 1, "capturedAfterMs": 5},
            "rateChange": {
                "after": {"size": 10},
                "capturedAfterMs": 5,
                "before": [100, 100],
                "following": [10, 10],
            },
            "reencoded": [{"key": false}, {"key": true, "composite": 5}],
        }})
    }

    #[test]
    fn encoded_reports_need_every_measured_field() {
        passed(encoded_problems(&encoded()));
        assert_eq!(
            Ok(vec!["no encode report".to_owned()]),
            encoded_problems(&json!({"encode": null}))
        );
        let mut unmeasured = encoded();
        unmeasured["encode"]["decode"]["againstStill"]["psnr"] = Value::Null;
        passed(encoded_problems(&unmeasured));
        let mut stilless = encoded();
        stilless["encode"].as_object_mut().unwrap().remove("still");
        stilless["encode"]
            .as_object_mut()
            .unwrap()
            .remove("reencoded");
        assert_eq!(
            Ok(vec!["no still after the page settled".to_owned()]),
            encoded_problems(&stilless)
        );
        for (at, name) in [
            (&["encode"][..], "units"),
            (&["encode"][..], "reencoded"),
            (&["encode", "still"][..], "flat"),
            (&["encode", "decode"][..], "fed"),
            (&["encode", "keyRequest"][..], "capturedAfterMs"),
            (&["encode", "rateChange", "after"][..], "size"),
        ] {
            raises("KeyError", encoded_problems(&without(encoded(), at, name)));
        }
        let mut drained = encoded();
        drained["encode"]["rateChange"]["following"] = json!([]);
        raises("IndexError", encoded_problems(&drained));
        let mut emptied = encoded();
        emptied["encode"]["rateChange"]["before"] = json!([]);
        raises("ValueError", encoded_problems(&emptied));
        let mut profiled = encoded();
        profiled["encode"]["profiles"] = json!(["42zz"]);
        raises("ValueError", encoded_problems(&profiled));
        let mut fractional = encoded();
        fractional["encode"]["frame"] = json!([100.5, 50]);
        raises("TypeError", encoded_problems(&fractional));
        let mut unkeyed = encoded();
        unkeyed["encode"]["keyRequest"] = json!({"key": 1, "capturedAfterMs": null});
        raises("TypeError", encoded_problems(&unkeyed));
    }

    fn lossless() -> Value {
        json!({"encode": {
            "still": still(),
            "stills": [{"at": 1}],
            "settledAt": 2,
            "late": 0,
        }})
    }

    #[test]
    fn lossless_reports_need_their_stills_and_settling_time() {
        passed(lossless_problems(&lossless()));
        let mut with_units = lossless();
        with_units["encode"]["units"] = json!([]);
        assert_eq!(
            Ok(vec!["the lossless preset sent video units".to_owned()]),
            lossless_problems(&with_units)
        );
        raises(
            "KeyError",
            lossless_problems(&without(lossless(), &["encode"], "settledAt")),
        );
        raises(
            "KeyError",
            lossless_problems(&without(lossless(), &["encode"], "late")),
        );
        raises(
            "KeyError",
            lossless_problems(&without(lossless(), &["encode", "still"], "pattern")),
        );
    }

    #[test]
    fn cadence_needs_numeric_frames_and_coalesced_counts() {
        raises(
            "KeyError",
            cadence_problems(
                &json!({"page": {"idleFrames": [8.3], "log": [{"type": "pointermove"}]}}),
            ),
        );
        raises(
            "TypeError",
            cadence_problems(&json!({"page": {"idleFrames": ["8.3"], "log": []}})),
        );
        raises("KeyError", cadence_problems(&json!({"page": {"log": []}})));
    }
}
