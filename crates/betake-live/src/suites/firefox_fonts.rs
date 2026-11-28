use serde_json::{Map, Value};

use crate::adapter::LiveAdapter;
use crate::engine::process_environ;
use crate::firefox_case::{NEEDS_MOZILLA_BUILD, mozilla_app, patched_app};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice5_helpers::{
    Browse as _, LAUNCH_TIMEOUT, LaunchSite, PATCHED_FIREFOX_ISSUE, run_browser,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_fonts",
    "FontParityTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Serial {
        reason: "compares font parity against Mozilla build",
    },
    &[LiveCaseSpec::new(
        "test_driven_browsers_show_the_fonts_mozillas_build_shows",
        driven_browsers_show_the_fonts_mozillas_build_shows,
    )],
)
.platform_specific(NEEDS_MOZILLA_BUILD);

const FONTS_PAGE: &str = "fonts.html";
const FONTS_REPORT: &str = "fonts";
const PRIVATE_JAR: &str = "fonts";
const MACOS_FONTS_OFF_THE_BASE_LIST: [&str; 5] = [
    "Herculanum",
    "Party LET",
    "Academy Engraved LET",
    "Kefa III",
    "STIX Two Text",
];

fn stock_report(ctx: &CaseContext<'_>) -> CaseOutcome<Value> {
    let app = mozilla_app(&patched_app(ctx)?, &process_environ())?;
    run_browser(&app, &[], FONTS_PAGE, FONTS_REPORT, &[])?.report(FONTS_REPORT)
}

pub fn driven_report(
    driver: &mut LiveAdapter,
    page: &str,
    report: &str,
    jar: Option<&str>,
) -> CaseOutcome<Value> {
    let mut site = LaunchSite::start(&[])?;
    let reported = (|| -> CaseOutcome<Value> {
        driver.create_tab(Some(&format!("{}/{page}", site.base_url())), jar)?;
        site.wait_for(report, LAUNCH_TIMEOUT)
    })();
    site.close();
    reported
}

fn driven_browsers_show_the_fonts_mozillas_build_shows(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let stock = stock_report(ctx)?;
    let mut driver = ctx.started(None)?;
    let driven = [
        (
            "main",
            driven_report(&mut driver, FONTS_PAGE, FONTS_REPORT, None)?,
        ),
        (
            "private",
            driven_report(&mut driver, FONTS_PAGE, FONTS_REPORT, Some(PRIVATE_JAR))?,
        ),
    ];
    driver.stop()?;
    drop(driver);

    let shown: Map<String, Value> = MACOS_FONTS_OFF_THE_BASE_LIST
        .iter()
        .map(|font| ((*font).to_owned(), Value::Bool(true)))
        .collect();
    ctx.assert_eq(Value::Object(shown), &stock)?;
    for (browser, report) in driven {
        ctx.subtest(&format!("browser={browser}"), |ctx| {
            ctx.assert_eq(&stock, &report)
        });
    }
    Ok(())
}
