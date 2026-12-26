use serde_json::{Value, json};

use super::slice1_helpers::{
    ATLAS, ATLAS_NAME, ATLAS_PATH, LANDING_PATH, NOTES_PATH, PAPER, PAPER_NAME, PAPER_PATH,
    PaperSite, REDIRECT_PATH, REVISED_PATH, mode_of, read_bytes, revision, rows, text_of,
};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shown_documents",
    "LiveShownDocumentTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_pdf_the_tab_shows_inline_is_saved_from_the_bytes_it_received",
            a_pdf_the_tab_shows_inline_is_saved_from_the_bytes_it_received,
        ),
        LiveCaseSpec::new(
            "test_a_file_restored_from_history_is_not_saved_from_a_later_load_of_its_address",
            a_file_restored_from_history_is_not_saved_from_a_later_load_of_its_address,
        ),
        LiveCaseSpec::new(
            "test_without_a_ref_a_web_page_is_refused_with_what_save_keeps",
            without_a_ref_a_web_page_is_refused_with_what_save_keeps,
        ),
        LiveCaseSpec::new(
            "test_open_tab_new_and_tab_list_name_the_file_a_tab_shows",
            open_tab_new_and_tab_list_name_the_file_a_tab_shows,
        ),
        LiveCaseSpec::new(
            "test_a_large_pdf_fetched_in_ranges_by_the_viewer_is_saved_whole",
            a_large_pdf_fetched_in_ranges_by_the_viewer_is_saved_whole,
        ),
    ],
)
.weight(16.0)
.shared_broker();

pub const PRIVATE_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_shown_documents",
    "LivePrivateShownDocumentTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "launches a private Firefox browser inside the 10 s tab.new timeout",
    },
    &[LiveCaseSpec::new(
        "test_a_private_tab_saves_the_pdf_it_shows_the_same_way",
        a_private_tab_saves_the_pdf_it_shows_the_same_way,
    )],
);

fn browsing(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &PaperSite, &str) -> CaseOutcome,
) -> CaseOutcome {
    let mut site = PaperSite::start()?;
    let outcome = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, &site, &session)
    });
    site.close();
    outcome
}

fn popped_path(saved: &mut Value) -> CaseOutcome<std::path::PathBuf> {
    let path = saved
        .as_object_mut()
        .and_then(|object| object.remove("path"))
        .ok_or_else(|| CaseError::error("KeyError", "'path'"))?;
    Ok(std::path::PathBuf::from(text_of(&path)))
}

fn assert_paper_kept(ctx: &CaseContext<'_>, mut saved: Value, final_url: &str) -> CaseOutcome {
    let path = popped_path(&mut saved)?;
    ctx.assert_eq(
        json!({
            "name": PAPER_NAME,
            "type": "application/pdf",
            "size": PAPER.len(),
            "kind": "document",
            "final_url": final_url,
        }),
        &saved,
    )?;
    ctx.assert_eq(
        ctx.data_dir.join("downloads").display().to_string(),
        path.ancestors()
            .nth(2)
            .map(|store| store.display().to_string()),
    )?;
    ctx.assert_true(
        PAPER.as_slice() == read_bytes(&path)?.as_slice(),
        "the kept bytes are not the paper",
    )?;
    ctx.assert_eq(0o600, mode_of(&path)?)
}

fn a_pdf_the_tab_shows_inline_is_saved_from_the_bytes_it_received(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        let opened = ctx.session_result(session, &["tab", "new", &site.url(REDIRECT_PATH)])?;
        let final_url = site.url(&format!("{PAPER_PATH}?from=doi"));

        let saved = ctx.session_result(session, &["save"])?;
        let again = ctx.session_result(session, &["save"])?;

        ctx.assert_eq(&final_url, &opened["url"])?;
        ctx.assert_no_key("downloads", &opened)?;
        assert_paper_kept(ctx, saved, &final_url)?;
        assert_paper_kept(ctx, again, &final_url)?;
        ctx.assert_eq(1, site.served_of(PAPER_PATH))?;
        ctx.assert_eq(1, site.served_of(REDIRECT_PATH))
    })
}

fn a_file_restored_from_history_is_not_saved_from_a_later_load_of_its_address(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        let address = site.url(REVISED_PATH);
        ctx.session_result(session, &["tab", "new", &address])?;
        ctx.session_result(session, &["open", &site.url(NOTES_PATH)])?;
        ctx.session_result(session, &["open", &address])?;
        let later = ctx.session_result(session, &["save"])?;
        ctx.session_result(session, &["back"])?;
        ctx.session_result(session, &["back"])?;

        let shown = ctx.session_result(session, &["read"])?;
        let error = ctx.session_error(session, &["save"])?;

        ctx.assert_true(
            revision(2) == read_bytes(std::path::Path::new(&text_of(&later["path"])))?,
            "the later save does not hold revision 2",
        )?;
        let first = String::from_utf8_lossy(&revision(1)).trim().to_owned();
        ctx.assert_contains(&first, &text_of(&shown["content"]))?;
        ctx.assert_eq(2, site.served_of(REVISED_PATH))?;
        ctx.assert_eq(1, site.served_of(NOTES_PATH))?;
        ctx.assert_eq("not_found", &error["code"])?;
        ctx.assert_contains("did not keep the bytes", &text_of(&error["detail"]))
    })
}

fn without_a_ref_a_web_page_is_refused_with_what_save_keeps(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        ctx.session_result(session, &["tab", "new", &site.url(PAPER_PATH)])?;
        ctx.session_result(session, &["open", &site.url(LANDING_PATH)])?;

        let error = ctx.session_error(session, &["save"])?;

        ctx.assert_eq("not_found", &error["code"])?;
        let detail = text_of(&error["detail"]);
        ctx.assert_contains("the tab shows a web page", &detail)?;
        ctx.assert_contains("such as a PDF", &detail)?;
        ctx.assert_contains("save @REF keeps an image", &detail)?;
        ctx.assert_eq(
            Vec::<String>::new(),
            ctx.stored_files("downloads")?
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
        )
    })
}

fn open_tab_new_and_tab_list_name_the_file_a_tab_shows(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        let created = ctx.session_result(session, &["tab", "new", &site.url(PAPER_PATH)])?;
        let listed = ctx.session_result(session, &["tab", "list"])?;
        let page = ctx.session_result(session, &["open", &site.url(LANDING_PATH)])?;
        let reopened = ctx.session_result(session, &["back"])?;
        let plain = ctx.cli(Some(session), &["tab", "new", &site.url(REVISED_PATH)])?;

        let shown = json!({"name": PAPER_NAME, "type": "application/pdf", "size": PAPER.len()});
        ctx.assert_eq(&shown, &created["file"])?;
        ctx.assert_eq(
            [&shown],
            rows(&listed["tabs"])
                .iter()
                .map(|tab| tab["file"].clone())
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_no_key("file", &page)?;
        ctx.assert_eq(&shown["type"], &reopened["file"]["type"])?;
        ctx.assert_eq(
            format!(
                "file: \"revised.txt\" text/plain {} bytes",
                revision(1).len()
            ),
            plain.stdout.lines().last().unwrap_or_default(),
        )?;
        ctx.assert_eq(1, site.served_of(REVISED_PATH))
    })
}

fn a_large_pdf_fetched_in_ranges_by_the_viewer_is_saved_whole(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        let created = ctx.session_result(session, &["tab", "new", &site.url(ATLAS_PATH)])?;

        let mut saved = ctx.session_result(session, &["save"])?;

        let path = popped_path(&mut saved)?;
        ctx.assert_true(
            ATLAS.as_slice() == read_bytes(&path)?.as_slice(),
            "the kept bytes are not the atlas",
        )?;
        ctx.assert_eq(
            json!({
                "name": ATLAS_NAME,
                "type": "application/pdf",
                "size": ATLAS.len(),
                "kind": "document",
                "final_url": site.url(ATLAS_PATH),
            }),
            &saved,
        )?;
        ctx.assert_eq(ATLAS.len(), &created["file"]["size"])?;
        let ranges = site.ranges();
        ctx.assert_true(!ranges.is_empty(), "the viewer asked for no byte range")?;
        ctx.assert_eq(1 + ranges.len(), site.served_of(ATLAS_PATH))
    })
}

fn a_private_tab_saves_the_pdf_it_shows_the_same_way(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    browsing(ctx, |ctx, site, session| {
        ctx.session_result(session, &["tab", "new", "--private", &site.url(PAPER_PATH)])?;

        let saved = ctx.session_result(session, &["save"])?;

        assert_paper_kept(ctx, saved, &site.url(PAPER_PATH))?;
        ctx.assert_eq(1, site.served_of(PAPER_PATH))
    })
}
