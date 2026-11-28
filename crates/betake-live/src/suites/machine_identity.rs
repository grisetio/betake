use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    PlatformScope, Quarantine,
};
use crate::suites::slice5_helpers::{
    DeviceSample, IOREG, MOVES, batching_problems, device_sample, display_problems,
    locale_problems, offset_problems, press_problems, sample_frames, synthetic_capture,
    window_problems,
};

const ASLEEP_TEST: &str = "test_frames_keep_the_claimed_rate_with_the_display_asleep";
const AWAKE_TEST: &str = "test_frames_keep_the_claimed_rate_with_the_display_awake";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_machine_identity",
    CLASS,
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: MACHINE_IDENTITY,
    },
    Lane::Serial {
        reason: "measures machine identity timing and display properties",
    },
    &[
        LiveCaseSpec::new(
            ASLEEP_TEST,
            frames_keep_the_claimed_rate_with_the_display_asleep,
        )
        .alternative_to(AWAKE_TEST),
        LiveCaseSpec::new(
            AWAKE_TEST,
            frames_keep_the_claimed_rate_with_the_display_awake,
        )
        .alternative_to(ASLEEP_TEST)
        .quarantined(&[Quarantine {
            issue: 557,
            platforms: &[Platform::Darwin],
        }]),
        LiveCaseSpec::new(
            "test_moves_sent_faster_than_frames_reach_the_page_once_a_frame",
            moves_sent_faster_than_frames_reach_the_page_once_a_frame,
        ),
        LiveCaseSpec::new(
            "test_event_screen_offsets_match_the_window_and_its_chrome",
            event_screen_offsets_match_the_window_and_its_chrome,
        ),
        LiveCaseSpec::new(
            "test_the_window_lies_inside_the_available_screen",
            the_window_lies_inside_the_available_screen,
        ),
        LiveCaseSpec::new(
            "test_presses_report_the_buttons_and_pressure_of_a_mouse",
            presses_report_the_buttons_and_pressure_of_a_mouse,
        ),
        LiveCaseSpec::new(
            "test_the_display_matches_the_capture",
            the_display_matches_the_capture,
        ),
        LiveCaseSpec::new(
            "test_the_time_zone_and_languages_match_the_capture",
            the_time_zone_and_languages_match_the_capture,
        ),
    ],
)
.platform_specific(PlatformScope {
    platforms: &[Platform::Darwin],
    needs: IOREG,
});

const CLASS: &str = "FirefoxMachineIdentityTests";
const DISPLAY_AWAKE: &str =
    "the display is awake, so this run cannot show the claimed rate holding while it sleeps";
const DISPLAY_ASLEEP: &str = "the display is asleep, and the suite never wakes it to show the claimed rate holding while it is awake";
const DISPLAY_CHANGED: &str = "the display woke or slept during the sample";
const MACHINE_IDENTITY: &str = "#260";
const SYNTHETIC_REFRESH_RATE: i64 = 100;

fn sample(ctx: &mut CaseContext<'_>) -> CaseOutcome<DeviceSample> {
    device_sample(ctx, CLASS)
}

fn no_problems(ctx: &CaseContext<'_>, problems: Vec<String>) -> CaseOutcome {
    ctx.assert_eq(Vec::<String>::new(), problems)
}

fn frames_keep_the_claimed_rate_with_the_display_asleep(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    match sample.displays_asleep {
        None => ctx.skip(DISPLAY_CHANGED),
        Some(false) => ctx.skip(DISPLAY_AWAKE),
        Some(true) => no_problems(ctx, sample_frames(&sample, SYNTHETIC_REFRESH_RATE)),
    }
}

fn frames_keep_the_claimed_rate_with_the_display_awake(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    match sample.displays_asleep {
        None => ctx.skip(DISPLAY_CHANGED),
        Some(true) => ctx.skip(DISPLAY_ASLEEP),
        Some(false) => no_problems(ctx, sample_frames(&sample, SYNTHETIC_REFRESH_RATE)),
    }
}

fn moves_sent_faster_than_frames_reach_the_page_once_a_frame(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, batching_problems(&sample.report, MOVES))
}

fn event_screen_offsets_match_the_window_and_its_chrome(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, offset_problems(&sample.report))
}

fn the_window_lies_inside_the_available_screen(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, window_problems(&sample.report))
}

fn presses_report_the_buttons_and_pressure_of_a_mouse(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, press_problems(&sample.report))
}

fn the_display_matches_the_capture(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, display_problems(&sample.report, &synthetic_capture()))
}

fn the_time_zone_and_languages_match_the_capture(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let sample = sample(ctx)?;
    no_problems(ctx, locale_problems(&sample.report, &synthetic_capture()))
}
