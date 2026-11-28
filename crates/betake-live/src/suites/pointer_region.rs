use std::path::Path;

use super::slice2_helpers::{Checks, integer, text, write_fixture};
use crate::image::GrayImage;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_pointer",
    "FirefoxRegionTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_region_is_rendered_at_its_enlargement_not_scaled_up",
        a_region_is_rendered_at_its_enlargement_not_scaled_up,
    )],
);

const MIDDLE_GREY: u8 = 128;

const STRIPES: &str = r###"<html><head><title>Stripes</title><style>body{margin:0}#fine{position:absolute;left:0;top:0;width:400px;height:200px;background:repeating-linear-gradient(90deg,#000 0 0.25px,#fff 0.25px 0.5px)}</style></head><body><div id="fine"></div></body></html>"###;

fn a_region_is_rendered_at_its_enlargement_not_scaled_up(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let url = write_fixture(ctx, "stripes.html", STRIPES)?;
    let (region, image) = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["look"])?;
        let region = ctx.session_result(&session, &["look", "--region", "0,0,40,20"])?;
        let image = GrayImage::open(Path::new(&text(&region["path"])))?;
        Ok((region, image))
    })?;

    let width = integer(&region["width"])?;
    ctx.assert_eq(4, &region["zoom"])?;
    ctx.assert_eq((width, &region["height"]), image.size())?;
    let mut row = Vec::new();
    for column in 0..u32::try_from(width).unwrap_or(0) {
        row.push(image.pixel(column, image.height() / 2)?);
    }
    let flips = row
        .windows(2)
        .filter(
            |pair| matches!(pair, [left, right] if (*left < MIDDLE_GREY) != (*right < MIDDLE_GREY)),
        )
        .count();
    ctx.assert_greater(
        flips as f64,
        (width / 3) as f64,
        &serde_json::to_string(&row).unwrap_or_default(),
    )
}
