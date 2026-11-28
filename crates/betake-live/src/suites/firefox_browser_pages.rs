use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

const BROWSER_PAGE: &str = "browser_page";
const NEW_TAB_PAGE: &str = "about:newtab";
const PAGE_COMMANDS: &[&[&str]] = &[&["scroll", "down", "600"], &["snapshot", "-i"], &["look"]];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_browser_pages",
    "FirefoxBrowserPageTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_page_commands_on_the_new_tab_page_say_it_is_a_browser_page",
        page_commands_on_the_new_tab_page_say_it_is_a_browser_page,
    )],
);

fn page_commands_on_the_new_tab_page_say_it_is_a_browser_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index_url = ctx.pages.index_url();
        ctx.session_result(&session, &["tab", "new", &index_url])?;
        ctx.session_result(&session, &["open", &index_url])?;

        ctx.session_result(&session, &["back"])?;

        ctx.assert_eq(
            NEW_TAB_PAGE,
            &ctx.session_result(&session, &["get", "url"])?["url"],
        )?;
        for command in PAGE_COMMANDS {
            let name = command.first().copied().unwrap_or_default();
            ctx.subtest(name, |ctx| {
                ctx.assert_eq(BROWSER_PAGE, &ctx.session_error(&session, command)?["code"])
            });
        }
        ctx.session_result(&session, &["forward"])?;
        ctx.session_result(&session, &["snapshot", "-i"])?;
        ctx.stop_broker()
    })
}
