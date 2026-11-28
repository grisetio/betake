use serde_json::{Value, json};

use crate::engine::process_environ;
use crate::firefox_case::{NEEDS_MOZILLA_BUILD, mozilla_app, patched_app};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::firefox_fonts::driven_report;
use crate::suites::slice5_helpers::{PATCHED_FIREFOX_ISSUE, carries_gate, run_browser};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_web_serial",
    "WebSerialParityTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Serial {
        reason: "compares Web Serial parity against Mozilla build",
    },
    &[LiveCaseSpec::new(
        "test_driven_browsers_expose_web_serial_only_where_port_requests_are_blocked",
        driven_browsers_expose_web_serial_only_where_port_requests_are_blocked,
    )],
)
.platform_specific(NEEDS_MOZILLA_BUILD);

const SERIAL_BLOCKED_GATE: &str = "MOZ_HEADLESS_SERIAL_BLOCKED";
const WEB_SERIAL_PAGE: &str = "web-serial.html";
const WEB_SERIAL_REPORT: &str = "web-serial";
const PRIVATE_JAR: &str = "web-serial";

fn exposed() -> Value {
    json!({
        "secure": true,
        "navigatorSerial": true,
        "navigatorPrototypeSerial": true,
        "serialType": "function",
        "serialPortType": "function",
        "serialInstance": true,
    })
}

fn absent() -> Value {
    json!({
        "secure": true,
        "navigatorSerial": false,
        "navigatorPrototypeSerial": false,
        "serialType": "undefined",
        "serialPortType": "undefined",
        "serialInstance": false,
    })
}

fn stock_report(ctx: &CaseContext<'_>) -> CaseOutcome<Value> {
    let app = mozilla_app(&patched_app(ctx)?, &process_environ())?;
    run_browser(&app, &[], WEB_SERIAL_PAGE, WEB_SERIAL_REPORT, &[])?.report(WEB_SERIAL_REPORT)
}

fn driven_reports(ctx: &mut CaseContext<'_>) -> CaseOutcome<[(&'static str, Value); 2]> {
    let mut driver = ctx.started(None)?;
    let driven = [
        (
            "main",
            driven_report(&mut driver, WEB_SERIAL_PAGE, WEB_SERIAL_REPORT, None)?,
        ),
        (
            "private",
            driven_report(
                &mut driver,
                WEB_SERIAL_PAGE,
                WEB_SERIAL_REPORT,
                Some(PRIVATE_JAR),
            )?,
        ),
    ];
    driver.stop()?;
    Ok(driven)
}

fn driven_browsers_expose_web_serial_only_where_port_requests_are_blocked(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let expected = if carries_gate(&patched_app(ctx)?, SERIAL_BLOCKED_GATE) {
        let expected = stock_report(ctx)?;
        ctx.assert_eq(json!({"window": exposed(), "worker": exposed()}), &expected)?;
        expected
    } else {
        json!({"window": absent(), "worker": absent()})
    };
    let driven = driven_reports(ctx)?;
    for (browser, report) in driven {
        ctx.subtest(&format!("browser={browser}"), |ctx| {
            ctx.assert_eq(&expected, &report)
        });
    }
    Ok(())
}
