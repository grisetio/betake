use betake_protocol::{Object, Value};

use super::failure::{LaunchError, LaunchFailureCause};
use super::json::{array, is_bool, is_text, object, python_equals_integer};
use super::plan::{Build, SERIAL_BLOCKED_GATE};
use super::release::Release;

const PATCH_MANIFEST_FORMAT: i64 = 1;

pub(crate) fn carries_gate(patches: Option<&Object>, gate: &str) -> bool {
    patches
        .and_then(|patches| patches.get("patches"))
        .and_then(array)
        .is_some_and(|listed| {
            listed.iter().any(|patch| {
                object(patch)
                    .and_then(|patch| patch.get("gates"))
                    .and_then(array)
                    .is_some_and(|gates| gates.iter().any(|named| is_text(named, gate)))
            })
        })
}

fn check(condition: bool, cause: LaunchFailureCause, detail: &str) -> Result<(), LaunchError> {
    if condition {
        Ok(())
    } else {
        Err(LaunchError::check(cause, detail))
    }
}

pub fn check_startup_report(
    report: &Value,
    build: &Build,
    release: &Release,
    expected_pid: u32,
    web_serial: bool,
) -> Result<Option<Object>, LaunchError> {
    let Some(report) = object(report) else {
        return Err(LaunchError::check(
            LaunchFailureCause::ChannelRefused,
            "the browser sent no startup report",
        ));
    };
    let is = |key: &str, expected: bool| is_bool(report.get(key), expected);
    let names = |key: &str, expected: &str| {
        report
            .get(key)
            .is_some_and(|value| is_text(value, expected))
    };
    check(
        report
            .get("pid")
            .is_some_and(|pid| python_equals_integer(pid, i64::from(expected_pid))),
        LaunchFailureCause::ChannelRefused,
        "the startup report came from another process",
    )?;
    check(
        is("experimentsEnabled", true),
        LaunchFailureCause::ExperimentsDisabled,
        "the browser has experiments disabled",
    )?;
    check(
        is("updaterDisabled", true) && is("updatesCheckable", false),
        LaunchFailureCause::UpdaterEnabled,
        "the browser's updater is enabled",
    )?;
    check(
        is("marionetteRunning", false) && is("remoteAgentRunning", false),
        LaunchFailureCause::RemoteProtocolActive,
        "the browser runs a remote protocol",
    )?;
    check(
        is("inAutomation", false),
        LaunchFailureCause::AutomationFlagged,
        "the browser reports that it is under automation",
    )?;
    check(
        is("headless", true),
        LaunchFailureCause::NotHeadless,
        "the browser is not headless",
    )?;
    check(
        names("version", &release.version) && names("buildId", &release.build_id),
        LaunchFailureCause::BrowserVersionMismatch,
        "the browser is not the expected release",
    )?;
    let patches = report.get("patches").unwrap_or(&Value::Null);
    match build {
        Build::Signed => {
            check(
                *patches == Value::Null,
                LaunchFailureCause::PatchManifestMismatch,
                "a signed build carries a patch manifest",
            )?;
            Ok(None)
        }
        Build::Patched(_) => {
            let readable = object(patches).filter(|patches| {
                patches
                    .get("format")
                    .is_some_and(|format| python_equals_integer(format, PATCH_MANIFEST_FORMAT))
                    && patches.get("patches").and_then(array).is_some()
            });
            let Some(patches) = readable else {
                return Err(LaunchError::check(
                    LaunchFailureCause::PatchManifestMismatch,
                    "the patched build has no readable patch manifest",
                ));
            };
            check(
                !web_serial || carries_gate(Some(patches), SERIAL_BLOCKED_GATE),
                LaunchFailureCause::PatchManifestMismatch,
                "Web Serial was enabled but the running build does not block port requests",
            )?;
            Ok(Some(patches.clone()))
        }
    }
}
