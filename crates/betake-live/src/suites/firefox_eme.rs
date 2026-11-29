use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::adapter::LiveAdapter;
use crate::clock;
use crate::engine::process_environ;
use crate::firefox_case::{NEEDS_MOZILLA_BUILD, mozilla_app, patched_app};
use crate::outside_requests::OutsideRequestRecorder;
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    PlatformScope, Quarantine,
};
use crate::suites::slice5_helpers::{
    Browse as _, CLEAR_KEY, DECIDED_EME, EME_OFF_ANSWER, EME_RUN, GMP_SERVICE_HOSTS, GRANTED,
    IOREG, LAUNCH_TIMEOUT, LaunchSite, PATCHED_FIREFOX_ISSUE, WIDEVINE, answer_set, basic_answer,
    cdm_files, cdm_prefs, configuration_answer_map, eme_outcome, eme_page, eme_report_name,
    key_system_answers, media_plugin_prefs, openh264_download_ended, os_error, private_profile,
    read_input_idle_seconds, relative_files, run_browser, saved_prefs, seconds,
};

const SERIAL: Lane = Lane::Serial {
    reason: "checks display state and runs long EME/Mozilla parity probes",
};
const NEEDS_IOREG: PlatformScope = PlatformScope {
    platforms: &[Platform::Darwin],
    needs: IOREG,
};
const QUARANTINED_ON_DARWIN: &[Quarantine] = &[Quarantine {
    issue: 554,
    platforms: &[Platform::Darwin],
}];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_eme",
    "MozillaBuildEmeParityTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    SERIAL,
    &[LiveCaseSpec::new(
        "test_eme_answers_as_decided_and_as_on_mozillas_build",
        eme_answers_as_decided_and_as_on_mozillas_build,
    )],
)
.platform_specific(NEEDS_MOZILLA_BUILD);

pub const EME_OFF_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_eme",
    "EmeOffTests",
    EngineScope::Neutral,
    SERIAL,
    &[LiveCaseSpec::new(
        "test_neither_browser_answers_widevine_or_fetches_a_cdm",
        neither_browser_answers_widevine_or_fetches_a_cdm,
    )
    .quarantined(QUARANTINED_ON_DARWIN)],
)
.platform_specific(NEEDS_IOREG);

pub const PRIVATE_OPENH264_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_eme",
    "PrivateOpenH264Tests",
    EngineScope::Neutral,
    SERIAL,
    &[LiveCaseSpec::new(
        "test_a_private_browser_reuses_the_main_profiles_openh264",
        a_private_browser_reuses_the_main_profiles_openh264,
    )
    .quarantined(QUARANTINED_ON_DARWIN)],
)
.platform_specific(NEEDS_IOREG);

const PRIVATE_RUN: &str = "private";
const PRIVATE_JAR: &str = "eme";
const GMP_CHECK: Duration = Duration::from_secs(75);
const GMP_INSTALL_SETTLE: Duration = Duration::from_secs(3);
const PREFS_POLL: Duration = Duration::from_millis(500);
const OPENH264_HOST: &str = "ciscobinary.openh264.org";
const OPENH264_PLUGIN_ID: &str = "gmp-gmpopenh264";
const OPENH264_VERSION_PREF: &str = "media.gmp-gmpopenh264.version";
const IDLE_FETCH_SECONDS: f64 = 30.0;
const IDLE_WAIT: Duration = Duration::from_secs(150);
const PATCH_GATES: [(&str, &str); 8] = [
    ("MOZ_HEADLESS_MOUSE_BUTTONS", "1"),
    ("MOZ_HEADLESS_DRAG", "1"),
    ("MOZ_HEADLESS_REFRESH_RATE", "60"),
    ("MOZ_HEADLESS_VSYNC_EARLY", "0.13,0.4,0.9"),
    ("MOZ_HEADLESS_CLICK_COUNT", "500"),
    ("MOZ_HEADLESS_FRAME_CAPTURE", "1"),
    ("MOZ_HEADLESS_SERIAL_BLOCKED", "1"),
    ("MOZ_HEADLESS_SKIP_DISCARDED_BLITS", "1"),
];

fn profile_of(config: &Value) -> PathBuf {
    config
        .get("profile_dir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn idle_past_the_fetch(started: Instant) -> bool {
    let deadline = started + IDLE_WAIT;
    while clock::now() < deadline {
        let idle = read_input_idle_seconds();
        let uptime = clock::now().duration_since(started).as_secs_f64();
        if idle.is_some_and(|idle| idle.min(uptime) >= IDLE_FETCH_SECONDS) {
            return true;
        }
        clock::pause(PREFS_POLL);
    }
    false
}

fn openh264_files(profile: &Path) -> Vec<String> {
    relative_files(profile, OPENH264_PLUGIN_ID)
}

fn widevine_answers(report: &Value) -> BTreeSet<String> {
    answer_set(&key_system_answers(report, WIDEVINE))
}

fn eme_off() -> BTreeSet<String> {
    BTreeSet::from([EME_OFF_ANSWER.to_owned()])
}

fn eme_report(app: &Path) -> CaseOutcome<Value> {
    run_browser(
        app,
        &PATCH_GATES,
        &eme_page(EME_RUN),
        &eme_report_name(EME_RUN),
        DECIDED_EME,
    )?
    .report(&eme_report_name(EME_RUN))
}

fn eme_answers_as_decided_and_as_on_mozillas_build(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let patched_build = patched_app(ctx)?;
    let mozilla_build = mozilla_app(&patched_build, &process_environ())?;
    let mozilla = eme_report(&mozilla_build)?;
    let patched = eme_report(&patched_build)?;

    for (build, report) in [("mozilla", &mozilla), ("patched", &patched)] {
        ctx.subtest(&format!("build={build}"), |ctx| {
            ctx.assert_eq(eme_off(), widevine_answers(report))?;
            ctx.assert_eq(Some(GRANTED), basic_answer(report, CLEAR_KEY))
        });
    }
    ctx.assert_eq(
        configuration_answer_map(&mozilla),
        configuration_answer_map(&patched),
    )?;
    ctx.assert_eq(eme_outcome(&mozilla), eme_outcome(&patched))
}

fn eme_answers(
    driver: &mut LiveAdapter,
    site: &LaunchSite,
    run: &str,
    jar: Option<&str>,
) -> CaseOutcome<Value> {
    driver.create_tab(Some(&format!("{}/{}", site.base_url(), eme_page(run))), jar)?;
    site.wait_for(&eme_report_name(run), LAUNCH_TIMEOUT)
}

fn media_plugins_after_gmp_check(profile: &Path) -> Value {
    let deadline = clock::now() + GMP_CHECK;
    while !openh264_download_ended(profile) && clock::now() < deadline {
        clock::pause(PREFS_POLL);
    }
    let ended = openh264_download_ended(profile);
    clock::pause(GMP_INSTALL_SETTLE);
    json!({
        "openh264_fetched": ended,
        "cdm_prefs": cdm_prefs(profile),
        "cdm_files": cdm_files(profile),
    })
}

fn gmp_hosts(extra: &[&str]) -> Vec<String> {
    GMP_SERVICE_HOSTS
        .iter()
        .chain(extra)
        .map(|host| (*host).to_owned())
        .collect()
}

type Observed = (Vec<(&'static str, Value)>, bool, Vec<Value>);

fn observe_both_browsers(
    ctx: &mut CaseContext<'_>,
    recorder: &OutsideRequestRecorder,
    site: &LaunchSite,
) -> CaseOutcome<Observed> {
    let config = ctx.config_with(json!({"firefox_prefs": media_plugin_prefs(recorder.port())}))?;
    let started = clock::now();
    let adapter = ctx.adapter(Some(config.clone()))?;
    let mut main = ctx.started(Some(adapter))?;
    let reports = vec![
        ("main", eme_answers(&mut main, site, "main", None)?),
        (
            "private",
            eme_answers(&mut main, site, PRIVATE_RUN, Some(PRIVATE_JAR))?,
        ),
    ];
    let idle = idle_past_the_fetch(started);
    let main_profile = profile_of(&config);
    let private = private_profile(&main)?;
    let plugins = std::thread::scope(|scope| {
        let main_check = scope.spawn(|| media_plugins_after_gmp_check(&main_profile));
        let private_check = scope.spawn(|| media_plugins_after_gmp_check(&private));
        [main_check, private_check]
            .map(|check| check.join().unwrap_or(Value::Null))
            .to_vec()
    });
    main.stop()?;
    Ok((reports, idle, plugins))
}

fn neither_browser_answers_widevine_or_fetches_a_cdm(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let recorder = OutsideRequestRecorder::start(gmp_hosts(&[])).map_err(os_error)?;
    let mut site = LaunchSite::start(&[])?;
    let observed = observe_both_browsers(ctx, &recorder, &site);
    site.close();
    recorder.close();
    let (reports, idle, plugins) = observed?;

    ctx.assert_true(idle, "the Mac never sat idle long enough for the fetch")?;
    for ((browser, report), plugins) in reports.iter().zip(&plugins) {
        ctx.subtest(&format!("browser={browser}"), |ctx| {
            ctx.assert_eq(eme_off(), widevine_answers(report))?;
            ctx.assert_eq(
                json!({"openh264_fetched": true, "cdm_prefs": [], "cdm_files": []}),
                plugins,
            )
        });
    }
    Ok(())
}

fn installed_openh264(profile: &Path) -> Option<String> {
    let deadline = clock::now() + GMP_CHECK;
    while clock::now() < deadline {
        if saved_prefs(profile).contains_key(OPENH264_VERSION_PREF) {
            clock::pause(GMP_INSTALL_SETTLE);
            return saved_prefs(profile).get(OPENH264_VERSION_PREF).cloned();
        }
        clock::pause(PREFS_POLL);
    }
    None
}

struct Reused {
    version: Option<String>,
    installed: Vec<String>,
    idle: bool,
    requested: Vec<String>,
    carried: Vec<String>,
    private_version: Option<String>,
}

fn reuse_openh264(
    ctx: &mut CaseContext<'_>,
    recorder: &OutsideRequestRecorder,
) -> CaseOutcome<Reused> {
    let config = ctx.config_with(json!({"firefox_prefs": media_plugin_prefs(recorder.port())}))?;
    let adapter = ctx.adapter(Some(config.clone()))?;
    let mut main = ctx.started(Some(adapter))?;
    let profile = profile_of(&config);
    let version = installed_openh264(&profile);
    let installed = openh264_files(&profile);
    recorder.take();
    let started = clock::now();
    main.create_tab(None, Some(PRIVATE_JAR))?;
    let private = private_profile(&main)?;
    let idle = idle_past_the_fetch(started);
    clock::pause(seconds(GMP_INSTALL_SETTLE.as_secs_f64()));
    let watched = gmp_hosts(&[OPENH264_HOST]);
    let requested = recorder
        .take()
        .into_iter()
        .map(|request| request.host)
        .filter(|host| {
            let name = host.split(':').next().unwrap_or_default();
            watched.iter().any(|watched| watched == name)
        })
        .collect();
    let carried = openh264_files(&private);
    let private_version = saved_prefs(&private).get(OPENH264_VERSION_PREF).cloned();
    main.stop()?;
    Ok(Reused {
        version,
        installed,
        idle,
        requested,
        carried,
        private_version,
    })
}

fn a_private_browser_reuses_the_main_profiles_openh264(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let recorder = OutsideRequestRecorder::start(gmp_hosts(&[OPENH264_HOST])).map_err(os_error)?;
    let reused = reuse_openh264(ctx, &recorder);
    recorder.close();
    let reused = reused?;

    ctx.assert_true(
        reused.version.is_some(),
        "the main browser never installed OpenH264",
    )?;
    ctx.assert_true(
        reused.idle,
        "the Mac never sat idle long enough for the fetch",
    )?;
    ctx.assert_eq(Vec::<String>::new(), reused.requested)?;
    ctx.assert_eq(reused.installed, reused.carried)?;
    ctx.assert_eq(reused.version, reused.private_version)
}
