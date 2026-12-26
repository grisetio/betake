use super::slice1_helpers::{pages_url, rows, text_of, wrote};
use crate::harness::snapshot_ref;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_find_misses",
    "LiveFindMissTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_a_misspelled_name_misses_names_the_button_and_keeps_earlier_refs",
        a_misspelled_name_misses_names_the_button_and_keeps_earlier_refs,
    )],
);

fn a_misspelled_name_misses_names_the_button_and_keeps_earlier_refs(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    wrote(
        &ctx.root.join("fixture-pages").join("toolbar.html"),
        TOOLBAR,
    )?;
    let url = pages_url(ctx, "toolbar.html");
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &url])?;
        ctx.session_result(&session, &["wait", "--text", "toolbar ready"])?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;
        let publish = snapshot_ref(&text_of(&snapshot["content"]), "button \"Publish\"")?;

        let plain = ctx.cli(Some(&session), &["find", "role", "button", "--name", "Teme Custom"])?;
        let missed = ctx.session_error(&session, &["find", "role", "button", "--name", "Teme Custom"])?;
        ctx.session_result(&session, &["click", &format!("@{publish}")])?;
        ctx.session_result(&session, &["wait", "--text", "published"])?;
        let found = ctx.session_result(
            &session,
            &["find", "role", "button", "--name", "Theme Custom"],
        )?;

        ctx.assert_eq(1, plain.status)?;
        ctx.assert_eq("", &plain.stdout)?;
        ctx.assert_eq(
            "not_found: no matches: --name matches a whole name or part of one, ignoring case; closest names: \"Theme Custom\"",
            plain.stderr.lines().next().unwrap_or_default(),
        )?;
        ctx.assert_eq("not_found", &missed["code"])?;
        ctx.assert_eq(
            ["Theme Custom"],
            rows(&found["matches"])
                .iter()
                .map(|found| found["name"].clone())
                .collect::<Vec<_>>(),
        )?;
        ctx.stop_broker()
    })
}

const TOOLBAR: &str = r#"<html><head><title>Toolbar</title></head><body><button type="button">Theme <span>Custom</span></button><button type="button" id="publish">Publish</button><p id="status">toolbar ready</p><script>document.getElementById('publish').addEventListener('click',()=>{document.getElementById('status').textContent='published';});</script></body></html>"#;
