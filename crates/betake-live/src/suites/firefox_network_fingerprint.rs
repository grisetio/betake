use betake_adapter_protocol::ops;
use serde_json::Value;

use super::slice6a_network_fingerprint::addons::FirefoxAddonCase;
use super::slice6a_network_fingerprint::differences_json;
use super::slice6a_network_fingerprint::server::{
    PAGE, ensure_private_directory, fingerprint_server, settle, sorted_resources, undriven_capture,
};
use super::slice6a_network_fingerprint::tls::Record;
use crate::engine::process_environ;
use crate::firefox_case::{NEEDS_MOZILLA_BUILD, mozilla_app, patched_app};
use crate::registry::{
    CaseContext, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const PATCHED_FIREFOX_ISSUE: &str = "#289";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_network_fingerprint",
    "NetworkFingerprintTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: PATCHED_FIREFOX_ISSUE,
    },
    Lane::Serial {
        reason: "compares network fingerprint against Mozilla build",
    },
    &[LiveCaseSpec::new(
        "test_the_patched_build_shows_mozillas_network_fingerprint",
        the_patched_build_shows_mozillas_network_fingerprint,
    )],
)
.platform_specific(NEEDS_MOZILLA_BUILD);

fn driven_capture(ctx: &mut CaseContext<'_>, addons: &FirefoxAddonCase) -> CaseOutcome<Record> {
    let server = fingerprint_server()?;
    let config = addons.addon_config(ctx, false)?;
    let profile = config["profile_dir"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    ensure_private_directory(profile.as_ref())?;
    server.trust_in(profile.as_ref())?;
    let mut driver = addons.launched(ctx, config)?;
    driver.call(
        ops::CreateTab {
            url: Some(server.url(PAGE)),
            tab_id: None,
            jar: None,
        },
        None,
    )?;
    settle(&server)?;
    server.capture()
}

fn assert_complete(ctx: &CaseContext<'_>, record: &Value) -> CaseOutcome {
    ctx.assert_eq(sorted_resources(), &record["served"])?;
    let connections = record["connections"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    ctx.assert_true(!connections.is_empty(), "")?;
    for connection in &connections {
        ctx.assert_eq("h2", &connection["alpn"])?;
        ctx.assert_true(!connection["tls"].is_null(), "unexpectedly None")?;
    }
    let quic = &record["quic"];
    ctx.assert_true(!quic.is_null(), "unexpectedly None")?;
    ctx.assert_true(!quic["tls"].is_null(), "unexpectedly None")
}

fn the_patched_build_shows_mozillas_network_fingerprint(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let patched = patched_app(ctx)?;
    let mozilla = mozilla_app(&patched, &process_environ())?;
    let addons = FirefoxAddonCase::set_up(ctx)?;

    let reference = undriven_capture(&mozilla, None)?;
    let undriven = undriven_capture(&patched, None)?;
    let driven = driven_capture(ctx, &addons)?;

    assert_complete(ctx, &reference)?;
    for (run, record) in [("undriven", &undriven), ("driven", &driven)] {
        ctx.subtest(&format!("run='{run}'"), |ctx| {
            ctx.assert_eq(
                Value::Array(Vec::new()),
                differences_json(&reference, record),
            )
        });
    }
    Ok(())
}
