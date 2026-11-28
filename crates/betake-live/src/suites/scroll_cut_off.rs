use serde_json::{Value, json};

use super::scroll::{
    CUT_OFF, FIXED_OUT_OF_VIEW_DETAIL, RECORDED_WHEELS, REFUSAL_SECONDS, SCROLL_QUARANTINE,
    wheeled_url, wheels,
};
use super::slice2_helpers::{Checks, items, number, text};
use super::slice2_records::{PostRecord, distinct};
use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_scroll",
    "LiveCutOffScrollerTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_scroller_cut_off_by_the_viewport_wheels_over_its_visible_part",
        a_scroller_cut_off_by_the_viewport_wheels_over_its_visible_part,
    )
    .quarantined(SCROLL_QUARANTINE)],
)
.harness(RECORDED_WHEELS);

fn pane(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let found = ctx.session_result(session, &["find", "role", "region", "--name", name])?;
    let matches = items(&found["matches"]);
    ctx.assert_eq_shown(1, matches.len(), &found["matches"])?;
    Ok(matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default())
}

fn recorded(
    ctx: &CaseContext<'_>,
    record: &PostRecord,
    session: &str,
    command: &[&str],
) -> CaseOutcome<(Value, Vec<Value>)> {
    let start = record.settled().len();
    let report = ctx.session_result(session, command)?;
    Ok((report, record.settled().into_iter().skip(start).collect()))
}

fn a_scroller_cut_off_by_the_viewport_wheels_over_its_visible_part(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let record = wheels(CUT_OFF)?;
    let (scrolled, refused, refusing, after_refusal) = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &wheeled_url(&record)])?;
        ctx.session_result(&session, &["wait", "--text", "partly ready"])?;
        let mut scrolled = Vec::new();
        for name in ["Partly", "Flowing"] {
            let reference = pane(ctx, &session, name)?;
            scrolled.push((
                name,
                recorded(
                    ctx,
                    &record,
                    &session,
                    &["scroll", &reference, "down", "300"],
                )?,
            ));
        }
        let below = pane(ctx, &session, "Below")?;
        let start = record.settled().len();
        let began = clock::now();
        let refused = ctx.session_error(&session, &["scroll", &below, "down", "300"])?;
        let refusing = clock::seconds_since(began);
        let after_refusal: Vec<Value> = record.settled().into_iter().skip(start).collect();
        Ok((scrolled, refused, refusing, after_refusal))
    })?;

    for (name, (report, events)) in &scrolled {
        ctx.subtest(&format!("pane={name}"), |ctx| {
            let lower = name.to_lowercase();
            let wheels: Vec<&Value> = events
                .iter()
                .filter(|event| event["type"] == "wheel")
                .collect();
            let last = events.last().cloned().unwrap_or_else(|| json!({}));
            ctx.assert_eq(
                json!({"direction": "down", "moved": 300}),
                &report["scroll"],
            )?;
            ctx.assert_true(!wheels.is_empty(), "")?;
            ctx.assert_eq(
                json!([lower]),
                distinct(wheels.iter().map(|wheel| wheel["pane"].clone())),
            )?;
            let total: f64 = wheels
                .iter()
                .map(|wheel| number(&wheel["dy"]))
                .sum::<CaseOutcome<f64>>()?;
            ctx.assert_eq(300, total)?;
            ctx.assert_eq(300, last.get("panes").and_then(|panes| panes.get(&lower)))?;
            ctx.assert_eq(0, last.get("page"))
        });
    }
    ctx.assert_eq_shown("invalid_target", &refused["code"], &refused)?;
    ctx.assert_eq(FIXED_OUT_OF_VIEW_DETAIL, &refused["detail"])?;
    ctx.assert_less(refusing, REFUSAL_SECONDS, "")?;
    ctx.assert_eq(Vec::<Value>::new(), after_refusal)
}
