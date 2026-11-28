use serde_json::json;

use super::slice1_helpers::{pages_url, wrote};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_wait_text",
    "LiveWaitTextTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_text_wait_follows_a_page_that_navigates_itself_to_the_text",
        a_text_wait_follows_a_page_that_navigates_itself_to_the_text,
    )],
);

const HOPS: usize = 12;
const HOP_DELAY_MS: u32 = 40;
const ROUNDS: usize = 3;
const ARRIVED: &str =
    "<html><head><title>Arrived</title></head><body><p>arrived ready</p></body></html>";

fn filler() -> String {
    (0..1500)
        .map(|line| format!("<p>passing paragraph {line}</p>"))
        .collect()
}

fn hop_page(index: usize, filler: &str) -> String {
    let following = if index + 1 == HOPS {
        "arrived.html".to_owned()
    } else {
        format!("hop-{}.html", index + 1)
    };
    format!(
        "<html><head><title>Hop {index}</title></head><body>{filler}<script>setTimeout(()=>{{location.replace('{following}');}},{HOP_DELAY_MS});</script></body></html>"
    )
}

fn pages() -> Vec<(String, String)> {
    let filler = filler();
    let mut pages: Vec<(String, String)> = (0..HOPS)
        .map(|index| (format!("hop-{index}.html"), hop_page(index, &filler)))
        .collect();
    pages.push(("arrived.html".to_owned(), ARRIVED.to_owned()));
    pages
}

fn a_text_wait_follows_a_page_that_navigates_itself_to_the_text(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    for (name, source) in pages() {
        wrote(&ctx.root.join("fixture-pages").join(name), source)?;
    }
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        for _ in 0..ROUNDS {
            ctx.session_result(&session, &["tab", "new", &pages_url(ctx, "hop-0.html")])?;
            ctx.assert_eq(
                json!({}),
                ctx.session_result(
                    &session,
                    &["wait", "--text", "arrived ready", "--timeout", "30s"],
                )?,
            )?;
            ctx.assert_eq(
                pages_url(ctx, "arrived.html"),
                &ctx.session_result(&session, &["get", "url"])?["url"],
            )?;
        }
        ctx.stop_broker()
    })
}
