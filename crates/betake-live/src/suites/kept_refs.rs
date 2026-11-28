use super::slice1_helpers::{Regex, first_ref, pages_url, rows, text_of, wrote};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_kept_refs",
    "LiveKeptRefTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_save_ref_still_clicks_after_a_find_that_lists_other_elements",
            a_save_ref_still_clicks_after_a_find_that_lists_other_elements,
        ),
        LiveCaseSpec::new(
            "test_reading_the_same_open_form_twice_keeps_each_field_ref",
            reading_the_same_open_form_twice_keeps_each_field_ref,
        ),
    ],
);

fn read_refs(content: &str) -> CaseOutcome<Vec<String>> {
    Ok(Regex::new(r"\[(@e\d+)")?
        .find_all(content)
        .iter()
        .filter_map(|found| found.group(1).map(str::to_owned))
        .collect())
}

fn open_sheet(ctx: &mut CaseContext<'_>) -> CaseOutcome<String> {
    wrote(&ctx.root.join("fixture-pages").join("sheet.html"), SHEET)?;
    let url = pages_url(ctx, "sheet.html");
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", "sheet ready"])?;
    Ok(session)
}

fn a_save_ref_still_clicks_after_a_find_that_lists_other_elements(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (dialogs, again, save) = ctx.with_broker(true, |ctx| {
        let session = open_sheet(ctx)?;
        let saves = ctx.session_result(&session, &["find", "role", "button", "--name", "Save"])?;
        let dialogs = ctx.session_result(&session, &["find", "role", "dialog"])?;
        let save = first_ref(&saves);
        let clicked = ctx.cli(Some(&session), &["click", &save])?;
        ctx.assert_eq_msg(
            0,
            clicked.status,
            &format!("{}{}", clicked.stdout, clicked.stderr),
        )?;
        ctx.session_result(&session, &["wait", "--text", "saved"])?;
        let again = ctx.session_result(&session, &["find", "role", "button", "--name", "Save"])?;
        ctx.stop_broker()?;
        Ok((dialogs, again, save))
    })?;

    ctx.assert_eq(
        ["Edit Tidewater"],
        rows(&dialogs["matches"])
            .iter()
            .map(|found| found["name"].clone())
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(
        [save],
        rows(&again["matches"])
            .iter()
            .map(|found| found["ref"].clone())
            .collect::<Vec<_>>(),
    )
}

fn reading_the_same_open_form_twice_keeps_each_field_ref(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let (first, second, scoped) = ctx.with_broker(true, |ctx| {
        let session = open_sheet(ctx)?;
        let first = ctx.session_result(&session, &["read"])?;
        let second = ctx.session_result(&session, &["read"])?;
        let dialog = ctx.session_result(&session, &["find", "role", "dialog"])?;
        let scoped = ctx.session_result(&session, &["read", &first_ref(&dialog)])?;
        ctx.stop_broker()?;
        Ok((first, second, scoped))
    })?;

    let first_refs = read_refs(&text_of(&first["content"]))?;
    ctx.assert_eq_msg(7, first_refs.len(), &text_of(&first["content"]))?;
    ctx.assert_eq(&first_refs, read_refs(&text_of(&second["content"]))?)?;
    ctx.assert_eq(
        first_refs.get(2..).unwrap_or_default(),
        read_refs(&text_of(&scoped["content"]))?,
    )
}

const SHEET: &str = r#"<html><head><title>Sheet</title></head><body><h1>Projects</h1><ul><li>Tidewater <button type="button">Edit project</button></li><li>Kelp <button type="button">Edit project</button></li></ul><div role="dialog" aria-label="Edit Tidewater"><p><label for="title">Title</label><input id="title" value="Tidewater"></p><p><label for="tagline">Tagline</label><input id="tagline"></p><p><label for="notes">Notes</label><textarea id="notes"></textarea></p><button type="button" id="cancel">Cancel</button><button type="button" id="save">Save</button></div><p id="status">sheet ready</p><script>document.getElementById('save').addEventListener('click',()=>{document.getElementById('status').textContent='saved';});</script></body></html>"#;
