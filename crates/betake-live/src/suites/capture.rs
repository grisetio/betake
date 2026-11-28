use serde_json::Value;

use super::slice1_helpers::{listed, mode_of, read_text, truthy};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_capture",
    "LiveCaptureTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_failed_read_persists_real_accessibility_artifact",
        failed_read_persists_real_accessibility_artifact,
    )],
);

fn failed_read_persists_real_accessibility_artifact(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let workspace = ctx.session_name("agent");
        ctx.session_result(&workspace, &["tab", "new", &ctx.pages.rich_url()])?;
        let started = ctx.cli(
            Some(&workspace),
            &[
                "diagnostics",
                "capture",
                "start",
                "--operation",
                "page.read",
                "--duration",
                "2m",
                "--next-failure",
                "--json",
            ],
        )?;
        ctx.assert_eq_msg(
            0,
            started.status,
            &format!("{}{}", started.stdout, started.stderr),
        )?;
        ctx.assert_contains("authenticated page data", &started.stdout)?;
        let error = ctx.session_error(&workspace, &["read", "@e999999"])?;
        ctx.assert_eq("not_found", &error["code"])?;
        let artifacts = listed(&ctx.data_dir.join("capture"))?;
        ctx.assert_eq(1, artifacts.len())?;
        for artifact in artifacts.iter().take(1) {
            ctx.assert_eq(0o600, mode_of(artifact)?)?;
            ctx.assert_contains("Fixture Controls", &read_text(artifact)?)?;
        }
        let exported = ctx.cli(Some(&workspace), &["logs", "export", "--json"])?;
        ctx.assert_not_contains("Fixture Controls", &exported.stdout)?;
        let status = ctx.cli(
            Some(&workspace),
            &["diagnostics", "capture", "status", "--json"],
        )?;
        let payload: Value = serde_json::from_str(&status.stdout)
            .map_err(|error| CaseError::error("JSONDecodeError", error))?;
        ctx.assert_false(truthy(&payload["result"]["active"]), "")?;
        ctx.stop_broker()
    })
}
