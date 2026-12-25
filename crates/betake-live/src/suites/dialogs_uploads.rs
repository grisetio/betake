use std::path::PathBuf;

use serde_json::json;

use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::downloads::DOWNLOAD_MAX_BYTES;
use crate::suites::slice3_helpers::studio::{
    COVER_NAME, COVER_PATH, Evidence, GALLERY_PATH, GALLERY_TARGET, PHOTO_PATH, PORTRAIT_NAME,
    PROJECT_TITLE, RENAME_PATH, StudioSite, TARGET_PROJECT_TITLE, assert_task_passes, known_task,
};
use crate::suites::slice3_helpers::{
    assert_succeeded, at_ref, fixture_page, interactive, os_error, path_text, text, upload_file,
};

const CHOOSERS_ACTIVATION_GRACE_MS: u32 = 100;

const WIDGETS: &str = concat!(
    "<html><head><title>Widgets</title><style>",
    ".portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}",
    ".portal>div{position:fixed;left:30%;top:20%;background:#fff;padding:20px}",
    "</style></head><body>",
    r#"<div id="app"><button type="button" id="clear">Clear widgets</button>"#,
    r#"<p id="status">widgets ready</p></div>"#,
    "<script>",
    "const app=document.getElementById('app');",
    "const status=document.getElementById('status');",
    "document.getElementById('clear').addEventListener('click',()=>{",
    "status.textContent=confirm('Clear every widget?')?'widgets cleared'",
    ":'widgets kept';});",
    "const cover=(inner,closed)=>{",
    "const portal=document.createElement('div');portal.className='portal';",
    r#"portal.innerHTML='<div role="dialog" aria-labelledby="title">'+inner"#,
    r#"+'<button type="button" aria-label="Close">×</button></div>';"#,
    "document.body.append(portal);app.setAttribute('aria-hidden','true');",
    "document.body.style.pointerEvents='none';",
    "const remove=()=>{portal.remove();app.removeAttribute('aria-hidden');",
    "document.body.style.pointerEvents='';if(closed)closed();};",
    "portal.querySelector('[aria-label=Close]').addEventListener('click',remove);",
    "return {portal,remove};};",
    "__COVER__",
    "</script></body></html>",
);
const EDITING: &str = concat!(
    r#"const editing=cover('<h2 id="title">Edit widget</h2>"#,
    r#"<label>Title <input type="text"></label> "#,
    r#"<button type="button" id="delete">Delete widget</button>');"#,
    "editing.portal.querySelector('#delete').addEventListener('click',()=>{",
    "if(confirm('Delete this widget?')){editing.remove();",
    "status.textContent='widget deleted';}});",
);
const CHOOSERS: &str = concat!(
    "<html><head><title>Choosers</title></head><body>",
    r#"<label>First file <input type="file" id="first"></label> "#,
    r#"<label>Second file <input type="file" id="second"></label>"#,
    r#"<p id="activation">activation idle</p><p id="log">events:</p>"#,
    r#"<p id="files">first: none; second: none</p>"#,
    "<script>",
    "const log=[];const note=(name)=>{log.push(name);",
    "document.getElementById('log').textContent='events: '+log.join(' ');};",
    "const names=(id)=>[...document.getElementById(id).files]",
    ".map((file)=>file.name).join(',')||'none';",
    "let pressed=-Infinity;",
    "for(const id of ['first','second']){",
    "for(const kind of ['input','change','cancel']){",
    "document.getElementById(id).addEventListener(kind,()=>{note(id+'-'+kind);",
    "pressed=performance.now();",
    "document.getElementById('files').textContent='first: '+names('first')",
    "+'; second: '+names('second');});}}",
    "for(const kind of ['pointerdown','mousedown','pointerup','mouseup','keydown']){",
    "addEventListener(kind,(event)=>{if(event.isTrusted)pressed=performance.now();},",
    "true);}",
    "let active=false;",
    "setInterval(()=>{const now=navigator.userActivation.isActive;",
    "if(now&&!active&&performance.now()-pressed>__GRACE__)",
    "note('activation-without-input');",
    "active=now;document.getElementById('activation').textContent=",
    "now?'activation live':'activation idle';},10);",
    "</script></body></html>",
);
const NEWSLETTER: &str = concat!(
    r#"const offer=(again)=>cover('<h2 id="title">Widgets has a newsletter</h2>',"#,
    "again?()=>setTimeout(()=>offer(false),400):null);",
    "setTimeout(()=>offer(true),300);",
);

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_dialogs_uploads",
    "LiveDialogUploadTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_accepting_a_confirm_lets_the_page_continue",
            accepting_a_confirm_lets_the_page_continue,
        ),
        LiveCaseSpec::new(
            "test_wait_download_leaves_a_confirm_for_the_agent",
            wait_download_leaves_a_confirm_for_the_agent,
        ),
        LiveCaseSpec::new(
            "test_a_prompt_is_answered_with_text_or_dismissed",
            a_prompt_is_answered_with_text_or_dismissed,
        ),
        LiveCaseSpec::new(
            "test_an_unanswered_dialog_is_dismissed_when_the_session_next_acts",
            an_unanswered_dialog_is_dismissed_when_the_session_next_acts,
        ),
        LiveCaseSpec::new(
            "test_the_click_report_for_a_prompt_says_the_next_command_dismisses_it",
            the_click_report_for_a_prompt_says_the_next_command_dismisses_it,
        ),
        LiveCaseSpec::new(
            "test_read_says_it_dismissed_the_prompt_a_click_left_open",
            read_says_it_dismissed_the_prompt_a_click_left_open,
        ),
        LiveCaseSpec::new("test_a_file_input_takes_a_file", a_file_input_takes_a_file),
        LiveCaseSpec::new(
            "test_upload_at_the_limit_reaches_the_page_but_one_more_byte_is_refused",
            upload_at_the_limit_reaches_the_page_but_one_more_byte_is_refused,
        ),
        LiveCaseSpec::new(
            "test_a_hidden_file_input_takes_a_file_through_its_drop_zone",
            a_hidden_file_input_takes_a_file_through_its_drop_zone,
        ),
        LiveCaseSpec::new(
            "test_an_upload_past_an_unanswered_chooser_changes_only_its_own_control",
            an_upload_past_an_unanswered_chooser_changes_only_its_own_control,
        ),
        LiveCaseSpec::new(
            "test_a_control_that_opens_no_file_chooser_is_refused",
            a_control_that_opens_no_file_chooser_is_refused,
        ),
        LiveCaseSpec::new(
            "test_a_confirm_inside_a_covering_modal_is_held_and_answered",
            a_confirm_inside_a_covering_modal_is_held_and_answered,
        ),
        LiveCaseSpec::new(
            "test_a_held_confirm_is_dismissed_before_the_modal_is_checked",
            a_held_confirm_is_dismissed_before_the_modal_is_checked,
        ),
        LiveCaseSpec::new(
            "test_a_dismissed_modal_and_the_confirm_behind_it_are_both_reported",
            a_dismissed_modal_and_the_confirm_behind_it_are_both_reported,
        ),
    ],
)
.weight(57.0)
.shared_broker();

pub fn receipts(content: &str) -> Vec<String> {
    let bytes = content.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let candidate = bytes.get(index..index + 10);
        let matched = candidate.is_some_and(|candidate| {
            candidate.starts_with(b"REF-")
                && candidate.get(4..).is_some_and(|digits| {
                    digits
                        .iter()
                        .all(|each| each.is_ascii_digit() || (b'A'..=b'F').contains(each))
                })
        });
        if let (true, Some(candidate)) = (matched, candidate) {
            found.push(String::from_utf8_lossy(candidate).into_owned());
            index += 10;
        } else {
            index += 1;
        }
    }
    found
}

fn studio(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &StudioSite, &str) -> CaseOutcome,
) -> CaseOutcome {
    let server = StudioSite::start()?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        body(ctx, &server, &session)
    })
}

fn open_widgets(ctx: &CaseContext<'_>, session: &str, cover: &str, ready: &str) -> CaseOutcome {
    let url = fixture_page(
        ctx,
        "widgets.html",
        WIDGETS.replace("__COVER__", cover).as_bytes(),
    )?;
    ctx.session_result(session, &["tab", "new", &url])?;
    ctx.session_result(session, &["wait", "--text", ready])?;
    Ok(())
}

fn open_studio(
    ctx: &CaseContext<'_>,
    server: &StudioSite,
    session: &str,
    path: &str,
) -> CaseOutcome<String> {
    ctx.session_result(
        session,
        &["tab", "new", &format!("{}{path}", server.base_url())],
    )?;
    ctx.session_result(session, &["wait", "--text", "Save"])?;
    interactive(ctx, session, None)
}

fn task_file(ctx: &CaseContext<'_>, task_id: &str, name: &str) -> CaseOutcome<PathBuf> {
    let task = known_task(task_id)?;
    upload_file(ctx, name, &task.file(name)?)
}

fn studio_task_passes(
    ctx: &CaseContext<'_>,
    server: &StudioSite,
    session: &str,
    task_id: &str,
    save: &str,
) -> CaseOutcome {
    ctx.session_result(
        session,
        &["click", &at_ref(&interactive(ctx, session, None)?, save)?],
    )?;
    ctx.session_result(session, &["wait", "--text", "REF-"])?;
    let content = text(&ctx.session_result(session, &["read"])?["content"]);
    let (submissions, requests) = server.snapshot();
    let evidence = Evidence {
        answer: receipts(&content).join(" "),
        submissions,
        requests,
    };
    assert_task_passes(ctx, task_id, &evidence)
}

fn accepting_a_confirm_lets_the_page_continue(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, GALLERY_PATH)?;

        let result = ctx.session_result(
            session,
            &[
                "click",
                &at_ref(&content, &format!("Delete {GALLERY_TARGET}"))?,
            ],
        )?;

        ctx.assert_eq(
            json!({
                "kind": "confirm",
                "message": format!("Delete \"{GALLERY_TARGET}\"? This cannot be undone."),
            }),
            &result["dialog"],
        )?;
        let accepted = ctx.session_result(session, &["dialog", "accept"])?;
        ctx.assert_eq(json!(true), &accepted["changed"])?;
        ctx.assert_not_contains(GALLERY_TARGET, &interactive(ctx, session, None)?)?;
        studio_task_passes(ctx, server, session, "studio-delete", "Save gallery")
    })
}

fn wait_download_leaves_a_confirm_for_the_agent(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        let url = fixture_page(
            ctx,
            "confirm-download.html",
            br#"<button onclick="if(confirm('Export?')) document.querySelector('a').click()">Export</button>
                <a download="items.csv" href="data:text/csv,item%0Aone"></a>"#,
        )?;
        ctx.session_result(session, &["tab", "new", &url])?;
        let button = at_ref(&interactive(ctx, session, None)?, "Export")?;
        let clicked = ctx.session_result(session, &["click", &button])?;
        ctx.assert_eq("confirm", &clicked["dialog"]["kind"])?;
        let waited = ctx.cli(Some(session), &["wait", "--download", "--timeout", "500ms"])?;
        let accepted = ctx.session_result(session, &["dialog", "accept"])?;
        ctx.assert_eq("items.csv", &accepted["downloads"][0]["name"])?;
        ctx.assert_eq_msg(1, waited.status, &waited.stdout)?;
        ctx.assert_contains("betake dialog accept", &waited.stderr)?;
        ctx.assert_contains("betake dialog dismiss", &waited.stderr)
    })
}

fn a_prompt_is_answered_with_text_or_dismissed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, RENAME_PATH)?;
        let rename = at_ref(&content, "Rename project")?;

        let opened = ctx.session_result(session, &["click", &rename])?;
        ctx.assert_eq(
            json!({"kind": "prompt", "message": "New project name", "default": PROJECT_TITLE}),
            &opened["dialog"],
        )?;
        ctx.session_result(session, &["dialog", "dismiss"])?;
        ctx.session_result(session, &["wait", "--text", PROJECT_TITLE])?;
        ctx.session_result(session, &["click", &rename])?;
        ctx.session_result(session, &["dialog", "accept", TARGET_PROJECT_TITLE])?;
        ctx.session_result(session, &["wait", "--text", TARGET_PROJECT_TITLE])?;
        studio_task_passes(ctx, server, session, "studio-rename", "Save project")
    })
}

fn an_unanswered_dialog_is_dismissed_when_the_session_next_acts(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, GALLERY_PATH)?;
        ctx.session_result(
            session,
            &[
                "click",
                &at_ref(&content, &format!("Delete {GALLERY_TARGET}"))?,
            ],
        )?;

        ctx.assert_contains(GALLERY_TARGET, &interactive(ctx, session, None)?)?;
        let error = ctx.session_error(session, &["dialog", "accept"])?;
        ctx.assert_eq("not_found", &error["code"])?;
        ctx.assert_contains(GALLERY_TARGET, &interactive(ctx, session, None)?)
    })
}

fn the_click_report_for_a_prompt_says_the_next_command_dismisses_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, RENAME_PATH)?;

        let clicked = ctx.cli(
            Some(session),
            &["click", &at_ref(&content, "Rename project")?],
        )?;

        assert_succeeded(ctx, &clicked)?;
        ctx.assert_eq(
            format!(
                "dialog open: prompt \"New project name\" default \"{PROJECT_TITLE}\"\nanswer with betake dialog accept [TEXT] or betake dialog dismiss; wait --download leaves it open but other browser commands dismiss it\n"
            ),
            &clicked.stdout,
        )
    })
}

fn read_says_it_dismissed_the_prompt_a_click_left_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, RENAME_PATH)?;
        ctx.session_result(session, &["click", &at_ref(&content, "Rename project")?])?;

        let read = ctx.cli(Some(session), &["read"])?;

        assert_succeeded(ctx, &read)?;
        ctx.assert_eq(
            "dismissed prompt \"New project name\", which was left unanswered, before running the command\n",
            &read.stderr,
        )?;
        ctx.assert_contains(PROJECT_TITLE, &read.stdout)?;
        ctx.assert_contains("Rename project", &read.stdout)?;
        let error = ctx.session_error(session, &["dialog", "accept"])?;
        ctx.assert_eq("not_found", &error["code"])
    })
}

fn a_file_input_takes_a_file(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, PHOTO_PATH)?;
        let portrait = task_file(ctx, "studio-photo", PORTRAIT_NAME)?;

        ctx.session_result(
            session,
            &[
                "upload",
                &at_ref(&content, "Profile photo")?,
                &path_text(&portrait),
            ],
        )?;

        ctx.session_result(
            session,
            &["wait", "--text", &format!("Chosen: {PORTRAIT_NAME}")],
        )?;
        studio_task_passes(ctx, server, session, "studio-photo", "Save photo")
    })
}

fn upload_at_the_limit_reaches_the_page_but_one_more_byte_is_refused(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        let url = fixture_page(
            ctx,
            "upload-size.html",
            br#"<label>Archive <input type="file"></label><p></p><script>
                document.querySelector("input").onchange = async event => {
                    const file = event.target.files[0];
                    const end = await file.slice(-1).text();
                    document.querySelector("p").textContent = file.size + " bytes ending in " + end;
                };
                </script>"#,
        )?;
        ctx.session_result(session, &["tab", "new", &url])?;
        let input = at_ref(&interactive(ctx, session, None)?, "Archive")?;
        let path = upload_file(ctx, "full.bin", &vec![b'Z'; DOWNLOAD_MAX_BYTES])?;
        let file = path_text(&path);
        let upload = ["upload", &input, &file];
        ctx.session_result(session, &upload)?;
        let received = format!("{DOWNLOAD_MAX_BYTES} bytes ending in Z");
        ctx.session_result(session, &["wait", "--text", &received])?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len(DOWNLOAD_MAX_BYTES as u64 + 1))
            .map_err(|error| os_error(&path, &error))?;
        let refused = ctx.cli(Some(session), &upload)?;
        ctx.assert_eq_msg(2, refused.status, &refused.stdout)?;
        ctx.assert_contains("FILE must not exceed 45 MiB", &refused.stderr)
    })
}

fn a_hidden_file_input_takes_a_file_through_its_drop_zone(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, COVER_PATH)?;
        let cover = task_file(ctx, "studio-cover", COVER_NAME)?;

        ctx.session_result(
            session,
            &[
                "upload",
                &at_ref(&content, "Drop a cover image")?,
                &path_text(&cover),
            ],
        )?;

        ctx.session_result(
            session,
            &["wait", "--text", &format!("Chosen: {COVER_NAME}")],
        )?;
        studio_task_passes(ctx, server, session, "studio-cover", "Save cover")
    })
}

fn an_upload_past_an_unanswered_chooser_changes_only_its_own_control(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        let url = fixture_page(
            ctx,
            "choosers.html",
            CHOOSERS
                .replace("__GRACE__", &CHOOSERS_ACTIVATION_GRACE_MS.to_string())
                .as_bytes(),
        )?;
        ctx.session_result(session, &["tab", "new", &url])?;
        let content = interactive(ctx, session, None)?;
        let first = at_ref(&content, "First file")?;
        let second = at_ref(&content, "Second file")?;
        let mut files = Vec::new();
        for name in ["one.txt", "two.txt", "three.txt"] {
            files.push(path_text(&upload_file(ctx, name, name.as_bytes())?));
        }
        let [one, two, three] = files.as_slice() else {
            return ctx.fail("the upload files were not written");
        };

        ctx.session_result(session, &["upload", &first, one])?;
        ctx.session_result(session, &["wait", "--text", "first: one.txt"])?;
        ctx.session_result(session, &["click", &first])?;
        ctx.session_result(session, &["wait", "--text", "activation idle"])?;
        ctx.session_result(session, &["upload", &second, two])?;
        ctx.session_result(session, &["wait", "--text", "second: two.txt"])?;
        ctx.session_result(session, &["click", &second])?;
        ctx.session_result(session, &["wait", "--text", "activation idle"])?;
        ctx.session_result(session, &["upload", &second, three])?;
        ctx.session_result(session, &["wait", "--text", "second: three.txt"])?;

        let read = text(&ctx.session_result(session, &["read"])?["content"]);
        ctx.assert_contains(
            "events: first-input first-change second-input second-change second-input second-change\n",
            &read,
        )?;
        ctx.assert_contains("first: one.txt; second: three.txt", &read)
    })
}

fn a_control_that_opens_no_file_chooser_is_refused(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    studio(ctx, |ctx, server, session| {
        let content = open_studio(ctx, server, session, GALLERY_PATH)?;
        let cover = task_file(ctx, "studio-cover", COVER_NAME)?;

        let error = ctx.session_error(
            session,
            &[
                "upload",
                &at_ref(&content, "Save gallery")?,
                &path_text(&cover),
            ],
        )?;

        ctx.assert_eq("invalid_target", &error["code"])
    })
}

fn a_confirm_inside_a_covering_modal_is_held_and_answered(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        open_widgets(ctx, session, EDITING, "Edit widget")?;
        let content = interactive(ctx, session, None)?;

        let clicked = ctx.session_result(
            session,
            &["click", &at_ref(&content, "button \"Delete widget\"")?],
        )?;

        ctx.assert_eq(
            json!({"kind": "confirm", "message": "Delete this widget?"}),
            &clicked["dialog"],
        )?;
        ctx.assert_eq("Edit widget", &clicked["modal"]["name"])?;
        let answered = ctx.session_result(session, &["dialog", "accept"])?;
        ctx.assert_eq(
            json!({"role": "dialog", "name": "Edit widget"}),
            &answered["modal_closed"],
        )?;
        ctx.session_result(session, &["wait", "--text", "widget deleted"])?;
        Ok(())
    })
}

fn a_held_confirm_is_dismissed_before_the_modal_is_checked(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        open_widgets(ctx, session, EDITING, "Edit widget")?;
        let content = interactive(ctx, session, None)?;
        ctx.session_result(
            session,
            &["click", &at_ref(&content, "button \"Delete widget\"")?],
        )?;

        let shown = ctx.session_result(session, &["snapshot", "-i"])?;

        ctx.assert_eq("Edit widget", &shown["modal"]["name"])?;
        ctx.assert_not_contains("widget deleted", &text(&shown["content"]))?;
        let error = ctx.session_error(session, &["dialog", "accept"])?;
        ctx.assert_eq("not_found", &error["code"])
    })
}

fn a_dismissed_modal_and_the_confirm_behind_it_are_both_reported(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    studio(ctx, |ctx, _server, session| {
        open_widgets(ctx, session, NEWSLETTER, "Widgets has a newsletter")?;
        let first = ctx.session_result(session, &["snapshot", "-i"])?;
        ctx.assert_eq(
            json!([{"role": "dialog", "name": "Widgets has a newsletter"}]),
            &first["modal_dismissed"],
        )?;
        let clear = at_ref(&text(&first["content"]), "button \"Clear widgets\"")?;
        ctx.session_result(session, &["wait", "--text", "Widgets has a newsletter"])?;

        let clicked = ctx.session_result(session, &["click", &clear])?;

        ctx.assert_eq(
            json!([{"role": "dialog", "name": "Widgets has a newsletter"}]),
            &clicked["modal_dismissed"],
        )?;
        ctx.assert_eq(
            json!({"kind": "confirm", "message": "Clear every widget?"}),
            &clicked["dialog"],
        )?;
        ctx.session_result(session, &["dialog", "accept"])?;
        ctx.session_result(session, &["wait", "--text", "widgets cleared"])?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::receipts;

    #[test]
    fn receipts_are_found_left_to_right_without_overlap() {
        assert_eq!(
            vec!["REF-0A1B2C".to_owned(), "REF-FFFFFF".to_owned()],
            receipts("Your reference is REF-0A1B2C. Also REF-0a1b2c and REF-FFFFFFF")
        );
    }
}
