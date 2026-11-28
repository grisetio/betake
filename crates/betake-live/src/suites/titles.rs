use crate::fixtures::{DEFERRED_TITLE, MARKUP_TITLE};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_titles",
    "LiveTitleTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_every_navigation_returns_the_title_its_document_loaded_with",
        every_navigation_returns_the_title_its_document_loaded_with,
    )],
);

fn every_navigation_returns_the_title_its_document_loaded_with(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let created =
            ctx.session_result(&session, &["tab", "new", &ctx.pages.title_url("markup")])?;
        ctx.assert_eq(MARKUP_TITLE, &created["title"])?;
        for (name, title) in [
            ("untitled", ""),
            ("empty", ""),
            ("deferred", DEFERRED_TITLE),
            ("markup", MARKUP_TITLE),
        ] {
            ctx.subtest(name, |ctx| {
                let opened = ctx.session_result(&session, &["open", &ctx.pages.title_url(name)])?;
                ctx.assert_eq(title, &opened["title"])
            });
        }
        ctx.assert_eq(
            DEFERRED_TITLE,
            &ctx.session_result(&session, &["back"])?["title"],
        )?;
        ctx.assert_eq(
            DEFERRED_TITLE,
            &ctx.session_result(&session, &["reload"])?["title"],
        )?;
        ctx.assert_eq(
            MARKUP_TITLE,
            &ctx.session_result(&session, &["forward"])?["title"],
        )?;
        ctx.stop_broker()
    })
}
