use serde_json::{Value, json};

use crate::broker::write_private_file;
use crate::clock;
use crate::engine::{find_app, read_release};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
    shown,
};
use crate::suites::slice3_helpers::{assert_has_key, assert_succeeded, items, truthy};

const EXPLOITED_FLAW: &str = "CVE-2026-0001";
const WATCH_STATE_NAME: &str = "security-watch.json";
const DAY_SECONDS: i64 = 86_400;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_security_warning",
    "PatchedFirefoxSecurityWarningTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: "boundary/broker/cases/security-update-warns-when-tolerance-is-spent",
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_an_exploited_release_warns_without_stopping_the_patched_build",
        an_exploited_release_warns_without_stopping_the_patched_build,
    )],
);

pub fn firefox_version(text: &str) -> CaseOutcome<String> {
    let refused = || {
        CaseError::error(
            "ValueError",
            format!("{} is not a Firefox release version", shown(&text)),
        )
    };
    let stripped = text.trim();
    let numbers = stripped.strip_suffix("esr").unwrap_or(stripped);
    let mut parsed = numbers
        .split('.')
        .map(|part| {
            if part.is_empty() || !part.chars().all(|each| each.is_ascii_digit()) {
                return Err(refused());
            }
            part.parse::<u128>().map_err(|_| refused())
        })
        .collect::<CaseOutcome<Vec<u128>>>()?;
    while parsed.len() > 1 && parsed.last() == Some(&0) {
        parsed.pop();
    }
    if parsed.len() == 1 {
        parsed.push(0);
    }
    Ok(parsed
        .iter()
        .map(u128::to_string)
        .collect::<Vec<_>>()
        .join("."))
}

fn running_version(ctx: &CaseContext<'_>) -> CaseOutcome<String> {
    firefox_version(&read_release(&find_app(&ctx.engine.browser_dir)?)?.version)
}

fn write_state(ctx: &CaseContext<'_>, releases: &[Value]) -> CaseOutcome {
    let state = json!({
        "advisories_failed_at": null,
        "format": 1,
        "line": "rapid",
        "releases": releases,
        "releases_checked_at": iso_instant(unix_now()?),
        "releases_failed_at": null,
    });
    let mut encoded = serde_json::to_string_pretty(&state)
        .map_err(|error| CaseError::error("TypeError", error))?;
    encoded.push('\n');
    write_private_file(&ctx.data_dir.join(WATCH_STATE_NAME), encoded.as_bytes())?;
    Ok(())
}

fn release(version: &str, days_ago: i64, exploited: &[&str]) -> CaseOutcome<Value> {
    Ok(json!({
        "advisory": "mfsa2026-121",
        "exploited": exploited,
        "published_on": iso_date(unix_now()? - days_ago * DAY_SECONDS),
        "verdict": if exploited.is_empty() { "not_exploited" } else { "exploited" },
        "version": version,
    }))
}

fn session_payload(ctx: &CaseContext<'_>, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
    let mut arguments = arguments.to_vec();
    arguments.push("--json");
    let completed = ctx.cli(Some(session), &arguments)?;
    assert_succeeded(ctx, &completed)?;
    serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", error))
}

fn an_exploited_release_warns_without_stopping_the_patched_build(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let session = ctx.session_name("security");
    let (running, newer, opened, current, warned, repeated, status, after_list, after) = ctx
        .with_broker(true, |ctx| {
            let running = running_version(ctx)?;
            let newer = firefox_version(&format!("{running}.1"))?;
            write_state(ctx, &[release(&running, 3, &[])?])?;
            let opened = ctx.session_result(&session, &["tab", "new", &ctx.pages.index_url()])?;
            let current = ctx.session_result(&session, &["security", "status"])?;

            write_state(
                ctx,
                &[
                    release(&running, 3, &[])?,
                    release(&newer, 1, &[EXPLOITED_FLAW])?,
                ],
            )?;
            let warned = session_payload(ctx, &session, &["tab", "list"])?;
            let repeated = session_payload(ctx, &session, &["tab", "list"])?;
            let status = ctx.session_result(&session, &["security", "status"])?;

            write_state(ctx, &[release(&running, 3, &[])?])?;
            let after_list = session_payload(ctx, &session, &["tab", "list"])?;
            let after = ctx.session_result(&session, &["security", "status"])?;
            ctx.stop_broker()?;
            Ok((
                running, newer, opened, current, warned, repeated, status, after_list, after,
            ))
        })?;

    assert_has_key(ctx, "tab_id", &opened)?;
    ctx.assert_eq(&running, &current["running_version"])?;
    ctx.assert_false(truthy(&current["warning"]), "")?;
    ctx.assert_eq(json!([]), &current["unknown"])?;
    ctx.assert_eq("succeeded", &warned["status"])?;
    ctx.assert_eq(
        json!([{
            "code": "security_update_pending",
            "detail": format!(
                "a security update to Firefox {newer} is pending (running {running}) because Mozilla reports a flaw it fixes as exploited in the wild; betake security status shows it"
            ),
        }]),
        &warned["warnings"],
    )?;
    ctx.assert_eq("succeeded", &repeated["status"])?;
    ctx.assert_no_key("warnings", &repeated)?;
    let tabs: Vec<Value> = items(&warned["result"]["tabs"])
        .iter()
        .map(|tab| {
            json!({
                "tab_id": tab["tab_id"],
                "loaded": tab.get("loaded").cloned().unwrap_or(Value::Bool(true)),
            })
        })
        .collect();
    ctx.assert_eq(json!([{"tab_id": opened["tab_id"], "loaded": true}]), tabs)?;
    ctx.assert_true(truthy(&status["warning"]), "")?;
    ctx.assert_eq("exploited_in_the_wild", &status["warning_reason"])?;
    ctx.assert_eq(&newer, &status["newest_version"])?;
    ctx.assert_eq(json!([EXPLOITED_FLAW]), &status["exploited"])?;
    ctx.assert_eq("succeeded", &after_list["status"])?;
    ctx.assert_no_key("warnings", &after_list)?;
    ctx.assert_false(truthy(&after["warning"]), "")
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn stamp_field(stamp: &str, range: std::ops::Range<usize>) -> CaseOutcome<i64> {
    stamp
        .get(range)
        .and_then(|digits| digits.parse().ok())
        .ok_or_else(|| CaseError::error("ValueError", format!("{stamp} is not a clock stamp")))
}

fn unix_now() -> CaseOutcome<i64> {
    let stamp = clock::stamp();
    let days = days_from_civil(
        stamp_field(&stamp, 0..4)?,
        stamp_field(&stamp, 4..6)?,
        stamp_field(&stamp, 6..8)?,
    );
    Ok(days * 86_400
        + stamp_field(&stamp, 9..11)? * 3600
        + stamp_field(&stamp, 11..13)? * 60
        + stamp_field(&stamp, 13..15)?)
}

fn iso_date(seconds: i64) -> String {
    let stamp = clock::civil_stamp(seconds);
    format!(
        "{}-{}-{}",
        stamp.get(0..4).unwrap_or_default(),
        stamp.get(4..6).unwrap_or_default(),
        stamp.get(6..8).unwrap_or_default()
    )
}

fn iso_instant(seconds: i64) -> String {
    let stamp = clock::civil_stamp(seconds);
    format!(
        "{}T{}:{}:{}+00:00",
        iso_date(seconds),
        stamp.get(9..11).unwrap_or_default(),
        stamp.get(11..13).unwrap_or_default(),
        stamp.get(13..15).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::firefox_version;

    #[test]
    fn firefox_versions_drop_trailing_zeros_but_keep_a_minor() {
        assert_eq!(Some("146.0"), firefox_version("146.0").ok().as_deref());
        assert_eq!(Some("146.0"), firefox_version(" 146 ").ok().as_deref());
        assert_eq!(Some("146.0.1"), firefox_version("146.0.1").ok().as_deref());
        assert_eq!(Some("140.2"), firefox_version("140.2.0esr").ok().as_deref());
        assert_eq!(
            Some("146.0.1"),
            firefox_version("146.0.1.0").ok().as_deref()
        );
        assert!(firefox_version("146.0b1").is_err());
        assert!(firefox_version("esr").is_err());
    }
}
