use std::time::Duration;

use serde_json::{Value, json};

use crate::clock;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};
use crate::suites::slice3_helpers::{
    assert_succeeded, at_ref, deadline_after, fixture_page, interactive, items, tab_list, text,
};

const POLL: Duration = Duration::from_millis(50);
const POP_UP_TIMEOUT: Duration = Duration::from_secs(10);
const OPENER_PAGE: &str = "opens.html";
const OPENED: &[(&str, &str)] = &[
    ("link \"Linked\"", "linked.html"),
    ("button \"Tabbed\"", "tabbed.html"),
    ("button \"Windowed\"", "windowed.html"),
];
const OPENER_SOURCE: &str = "<!doctype html><title>Opens</title><a href=\"linked.html\" target=\"_blank\">Linked</a><button type=\"button\" onclick=\"window.open('tabbed.html', '_blank')\">Tabbed</button><button type=\"button\" onclick=\"window.open('windowed.html', 'signin', 'popup,width=320,height=240')\">Windowed</button>";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_popup_loads",
    "PopUpPageLoadTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "asserts page-load classification completes within the 250 ms budget",
    },
    &[LiveCaseSpec::new(
        "test_each_pop_up_records_its_first_page_load",
        each_pop_up_records_its_first_page_load,
    )],
);

fn tab_urls(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Vec<String>> {
    Ok(tab_list(ctx, session)?
        .iter()
        .map(|tab| text(&tab["url"]))
        .collect())
}

fn wait_for_tab(ctx: &CaseContext<'_>, session: &str, url: &str) -> CaseOutcome {
    let deadline = deadline_after(POP_UP_TIMEOUT);
    while !tab_urls(ctx, session)?.iter().any(|known| known == url) {
        if clock::now() > deadline {
            return ctx.fail(format!("{url} never entered the session's tab list"));
        }
        clock::pause(POLL);
    }
    Ok(())
}

fn page_loads(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let completed = ctx.cli(Some(session), &["logs", "--full", "--json"])?;
    assert_succeeded(ctx, &completed)?;
    let payload: Value = serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", error))?;
    Ok(Value::Array(
        items(&payload["result"]["records"])
            .iter()
            .filter(|record| record["event_type"] == "page.load")
            .map(|record| json!([record["page_class"], record["http_status"]]))
            .collect(),
    ))
}

fn each_pop_up_records_its_first_page_load(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    fixture_page(ctx, OPENER_PAGE, OPENER_SOURCE.as_bytes())?;
    for (_, page) in OPENED {
        fixture_page(
            ctx,
            page,
            format!("<!doctype html><title>{page}</title><p>{page}</p>").as_bytes(),
        )?;
    }
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let opener = text(
            &ctx.session_result(&session, &["tab", "new", &ctx.pages.url(OPENER_PAGE)])?["tab_id"],
        );
        for (count, (control, page)) in OPENED.iter().enumerate() {
            let count = count + 2;
            ctx.subtest(control, |ctx| {
                let content = interactive(ctx, &session, Some(&opener))?;
                ctx.session_result(
                    &session,
                    &["click", &at_ref(&content, control)?, "--tab", &opener],
                )?;
                wait_for_tab(ctx, &session, &ctx.pages.url(page))?;
                ctx.assert_eq(
                    Value::Array(vec![json!(["ok", 200]); count]),
                    page_loads(ctx, &session)?,
                )
            });
        }
        ctx.stop_broker()
    })
}
