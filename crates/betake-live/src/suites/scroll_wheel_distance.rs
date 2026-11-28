use serde_json::{Value, json};

use super::scroll::{
    PIXEL_DELTAS, RECORDED_WHEELS, SCROLL_QUARANTINE, WHEELED, turned, wheeled_url, wheels,
};
use super::slice2_helpers::{items, text};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_scroll",
    "LiveWheelDistanceTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_wheel_of_n_css_pixels_moves_its_scroller_n_pixels",
        a_wheel_of_n_css_pixels_moves_its_scroller_n_pixels,
    )
    .quarantined(SCROLL_QUARANTINE)],
)
.harness(RECORDED_WHEELS);

fn a_wheel_of_n_css_pixels_moves_its_scroller_n_pixels(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let record = wheels(WHEELED)?;
    let (in_pane, on_page) = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &wheeled_url(&record)])?;
        ctx.session_result(&session, &["wait", "--text", "pane ready"])?;
        let found = ctx.session_result(&session, &["find", "role", "region"])?;
        let pane = items(&found["matches"])
            .first()
            .map(|found| text(&found["ref"]))
            .unwrap_or_default();

        let in_pane = turned(ctx, &record, &session, &["scroll", &pane, "down", "300"])?;
        let on_page = turned(ctx, &record, &session, &["scroll", "down", "600"])?;
        Ok((in_pane, on_page))
    })?;

    for (name, turned, scroller, asked) in [
        ("pane", &in_pane, in_pane.pane, 300.0),
        ("page", &on_page, on_page.page, 600.0),
    ] {
        ctx.subtest(&format!("scroller={name}"), |ctx| {
            ctx.assert_eq(
                json!({"direction": "down", "moved": asked}),
                &turned.report["scroll"],
            )?;
            ctx.assert_eq(asked, scroller)?;
            ctx.assert_true(!turned.wheels.is_empty(), "")?;
            let strays: Vec<&Value> = turned
                .wheels
                .iter()
                .filter(|wheel| wheel["inPane"] != json!(name == "pane"))
                .collect();
            ctx.assert_eq(Vec::<Value>::new(), strays)?;
            ctx.assert_eq(json!([PIXEL_DELTAS]), turned.modes())?;
            ctx.assert_eq(json!([2]), turned.ratios())?;
            ctx.assert_eq(asked, turned.wheeled()?)
        });
    }
    Ok(())
}
