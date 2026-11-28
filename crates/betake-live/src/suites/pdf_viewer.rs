use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::image::GrayImage;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};
use crate::suites::slice3_helpers::paper::{CORRUPT_PATH, PLATE_TEXTS, PLATES_PATH, PaperSite};
use crate::suites::slice3_helpers::{assert_above, assert_below, count_f64, items, picked, text};

const VIEWER_DETAIL: &str =
    "the tab shows a PDF in the browser's viewer; use betake read, betake look or betake save";
const DARK: usize = 96;
const VIEWER_HISTORY: Duration = Duration::from_millis(1500);

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_pdf_viewer",
    "LivePdfViewerTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_read_and_wait_take_the_text_of_a_pdf_from_the_viewer",
            read_and_wait_take_the_text_of_a_pdf_from_the_viewer,
        ),
        LiveCaseSpec::new(
            "test_fetch_finds_lines_in_a_pdf",
            fetch_finds_lines_in_a_pdf,
        ),
        LiveCaseSpec::new(
            "test_look_images_the_viewer_and_a_region_of_it",
            look_images_the_viewer_and_a_region_of_it,
        ),
        LiveCaseSpec::new(
            "test_look_images_a_malformed_pdf_promptly",
            look_images_a_malformed_pdf_promptly,
        ),
        LiveCaseSpec::new(
            "test_commands_that_need_the_page_name_those_that_work_on_a_pdf",
            commands_that_need_the_page_name_those_that_work_on_a_pdf,
        ),
    ],
)
.weight(11.0)
.shared_broker();

pub const PRIVATE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_pdf_viewer",
    "LivePrivatePdfViewerTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "launches a private Firefox browser inside the 10 s tab.new timeout",
    },
    &[LiveCaseSpec::new(
        "test_a_private_tab_reads_the_pdf_it_shows",
        a_private_tab_reads_the_pdf_it_shows,
    )],
);

fn dark_pixels(path: &Path) -> CaseOutcome<usize> {
    Ok(GrayImage::open(path)?.histogram().iter().take(DARK).sum())
}

fn showing_plates(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &PaperSite, &str) -> CaseOutcome,
) -> CaseOutcome {
    let site = PaperSite::start()?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &site.url(PLATES_PATH)])?;
        body(ctx, &site, &session)
    })
}

fn plates_text() -> String {
    PLATE_TEXTS.join("\n\n")
}

fn assert_looked_dark(ctx: &CaseContext<'_>, looked: &Value) -> CaseOutcome {
    let path = text(&looked["path"]);
    assert_above(
        ctx,
        count_f64(dark_pixels(Path::new(&path))?),
        0.0,
        &looked.to_string(),
    )?;
    ctx.assert_eq(json!([]), &looked["refs"])
}

fn read_and_wait_take_the_text_of_a_pdf_from_the_viewer(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    showing_plates(ctx, |ctx, site, session| {
        let read = ctx.session_result(session, &["read"])?;
        let last = PLATE_TEXTS.last().copied().unwrap_or_default();
        ctx.session_result(session, &["wait", "--text", last])?;

        ctx.assert_eq(plates_text(), &read["content"])?;
        ctx.assert_eq(1, site.served(PLATES_PATH))
    })
}

fn fetch_finds_lines_in_a_pdf(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    showing_plates(ctx, |ctx, site, session| {
        let fetched = ctx.session_result(
            session,
            &["fetch", &site.url(PLATES_PATH), "--find", "northern"],
        )?;

        let [page] = items(&fetched["pages"]) else {
            return Err(CaseError::error("ValueError", "expected one fetched page"));
        };
        ctx.assert_eq(1, &page["matches"])?;
        ctx.assert_contains(
            PLATE_TEXTS.get(1).copied().unwrap_or_default(),
            &text(&page["content"]),
        )?;
        ctx.assert_eq(2, site.served(PLATES_PATH))
    })
}

fn look_images_the_viewer_and_a_region_of_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    showing_plates(ctx, |ctx, site, session| {
        let plain = ctx.session_result(session, &["look"])?;
        clock::pause(VIEWER_HISTORY);
        let region = ctx.session_result(session, &["look", "--region", "0,0,640,320"])?;

        for looked in [&plain, &region] {
            assert_looked_dark(ctx, looked)?;
        }
        ctx.assert_eq(json!([0, 0, 640, 320]), &region["region"])?;
        ctx.assert_eq(1, site.served(PLATES_PATH))
    })
}

fn look_images_a_malformed_pdf_promptly(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let site = PaperSite::start()?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &site.url(CORRUPT_PATH)])?;
        let started = clock::now();
        let looked = ctx.session_result(&session, &["look"])?;
        let elapsed = clock::seconds_since(started);

        assert_looked_dark(ctx, &looked)?;
        assert_below(ctx, elapsed, 5.0, "")?;
        ctx.assert_eq(1, site.served(CORRUPT_PATH))
    })
}

fn commands_that_need_the_page_name_those_that_work_on_a_pdf(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    showing_plates(ctx, |ctx, _site, session| {
        let commands: [&[&str]; 4] = [
            &["snapshot"],
            &["find", "text", "Atlas"],
            &["press", "End"],
            &["scroll", "down", "300"],
        ];
        for command in commands {
            let error = ctx.session_error(session, command)?;

            ctx.assert_eq_msg(
                json!({"code": "observation_failed", "detail": VIEWER_DETAIL}),
                picked(&error, &["code", "detail"]),
                &shown(&command),
            )?;
        }
        Ok(())
    })
}

fn a_private_tab_reads_the_pdf_it_shows(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    showing_plates(ctx, |ctx, site, session| {
        ctx.session_result(
            session,
            &["tab", "new", "--private", &site.url(PLATES_PATH)],
        )?;

        let read = ctx.session_result(session, &["read"])?;

        ctx.assert_eq(plates_text(), &read["content"])
    })
}
