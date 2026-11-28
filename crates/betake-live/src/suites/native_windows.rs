use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};
use crate::suites::slice3_helpers::host::{
    OnScreenWindow, WindowWatch, browser_processes, on_screen_windows,
};
use crate::suites::slice3_helpers::{
    assert_succeeded, at_ref, fixture_page, interactive, path_text, text, upload_file,
};

const OPEN_AND_SAVE_PANEL_OWNER: &str = "Open and Save Panel Service";
const LATE_WINDOW: Duration = Duration::from_millis(1500);
const PORTRAIT: &[u8] = b"portrait bytes";

const NATIVE_PAGE: &str = "<html><head><title>Native pickers</title></head><body><label>Portrait <input type=\"file\" id=\"portrait\"></label><input type=\"file\" id=\"cover\" hidden><button type=\"button\" id=\"choose\">Choose a cover</button><button type=\"button\" id=\"paste\">Paste the code</button><label>Accent <input type=\"color\" id=\"accent\"></label><button type=\"button\" id=\"ping\">Ping</button><p id=\"status\">pickers ready</p><p id=\"pasting\">no paste yet</p><script>const status=document.getElementById('status');const pasting=document.getElementById('pasting');for(const id of ['portrait','cover']){document.getElementById(id).addEventListener('change',(event)=>{status.textContent='Chosen: '+event.target.files[0].name;});document.getElementById(id).addEventListener('cancel',()=>{status.textContent='chooser cancelled';});}document.getElementById('choose').addEventListener('click',()=>{document.getElementById('cover').click();});document.getElementById('paste').addEventListener('click',()=>{pasting.textContent='paste pending';navigator.clipboard.readText().then(()=>{pasting.textContent='pasted';},(error)=>{pasting.textContent='paste refused: '+error.name;});});document.getElementById('accent').addEventListener('input',()=>{status.textContent='accent picked';});document.getElementById('ping').addEventListener('click',()=>{status.textContent='pinged '+Date.now();});</script></body></html>";

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_native_windows",
    "LiveNativeWindowTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "diffs host on-screen windows",
    },
    &[
        LiveCaseSpec::new(
            "test_a_file_input_click_opens_no_panel_and_upload_answers_it",
            a_file_input_click_opens_no_panel_and_upload_answers_it,
        ),
        LiveCaseSpec::new(
            "test_a_chooser_opened_from_script_opens_no_panel_and_upload_answers_it",
            a_chooser_opened_from_script_opens_no_panel_and_upload_answers_it,
        ),
        LiveCaseSpec::new(
            "test_a_clipboard_read_opens_no_popup_and_waits_like_an_unanswered_one",
            a_clipboard_read_opens_no_popup_and_waits_like_an_unanswered_one,
        ),
        LiveCaseSpec::new(
            "test_a_colour_input_opens_no_picker_window",
            a_colour_input_opens_no_picker_window,
        ),
    ],
);

fn native_url(ctx: &CaseContext<'_>) -> String {
    ctx.pages.url("native.html")
}

fn open_pickers(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    let opened = ctx.session_result(session, &["tab", "new", &native_url(ctx)])?;
    let tab = text(&opened["tab_id"]);
    ctx.session_result(session, &["wait", "--text", "pickers ready", "--tab", &tab])?;
    Ok(tab)
}

fn pickers(
    ctx: &mut CaseContext<'_>,
    body: impl FnOnce(&mut CaseContext<'_>, &str, &str) -> CaseOutcome,
) -> CaseOutcome {
    fixture_page(ctx, "native.html", NATIVE_PAGE.as_bytes())?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let tab = open_pickers(ctx, &session)?;
        body(ctx, &session, &tab)?;
        ctx.stop_broker()
    })
}

fn no_new_window<'h, T>(
    ctx: &mut CaseContext<'h>,
    body: impl FnOnce(&mut CaseContext<'h>) -> CaseOutcome<T>,
) -> CaseOutcome<T> {
    let browser = browser_processes()?;
    ctx.assert_true(
        !browser.is_empty(),
        "the browser runs under the test process",
    )?;
    let before: BTreeSet<i64> = on_screen_windows()?
        .into_iter()
        .map(|window| window.window_id)
        .collect();
    let watch = WindowWatch::start()?;
    let result = body(ctx);
    if result.is_ok() {
        clock::pause(LATE_WINDOW);
    }
    let samples = watch.stop();
    let value = result?;
    let mut appeared: Vec<OnScreenWindow> = Vec::new();
    for window in samples.into_iter().flatten() {
        let ours = i32::try_from(window.pid).is_ok_and(|pid| browser.contains(&pid))
            || window.owner == OPEN_AND_SAVE_PANEL_OWNER;
        if !before.contains(&window.window_id) && ours && !appeared.contains(&window) {
            appeared.push(window);
        }
    }
    ctx.assert_eq(Vec::<OnScreenWindow>::new(), appeared)?;
    Ok(value)
}

fn picker_ref(
    ctx: &CaseContext<'_>,
    session: &str,
    tab: &str,
    needle: &str,
) -> CaseOutcome<String> {
    at_ref(&interactive(ctx, session, Some(tab))?, needle)
}

fn portrait_file(ctx: &CaseContext<'_>) -> CaseOutcome<PathBuf> {
    upload_file(ctx, "portrait.png", PORTRAIT)
}

fn assert_page_usable(ctx: &CaseContext<'_>, session: &str, tab: &str) -> CaseOutcome {
    let ping = picker_ref(ctx, session, tab, "button \"Ping\"")?;
    ctx.session_result(session, &["click", &ping, "--tab", tab])?;
    ctx.session_result(session, &["wait", "--text", "pinged", "--tab", tab])?;
    Ok(())
}

fn assert_paste_still_pending(ctx: &CaseContext<'_>, session: &str, tab: &str) -> CaseOutcome {
    clock::pause(LATE_WINDOW);
    let read = ctx.session_result(session, &["read", "--tab", tab])?;
    ctx.assert_contains("paste pending", &text(&read["content"]))
}

fn a_file_input_click_opens_no_panel_and_upload_answers_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    pickers(ctx, |ctx, session, tab| {
        let portrait = picker_ref(ctx, session, tab, "Portrait")?;

        let clicked = no_new_window(ctx, |ctx| {
            ctx.session_result(session, &["click", &portrait])
        })?;

        ctx.assert_eq("unanswered", &clicked["file_chooser"])?;
        assert_page_usable(ctx, session, tab)?;
        ctx.session_result(
            session,
            &["upload", &portrait, &path_text(&portrait_file(ctx)?)],
        )?;
        ctx.session_result(session, &["wait", "--text", "Chosen: portrait.png"])?;
        Ok(())
    })
}

fn a_chooser_opened_from_script_opens_no_panel_and_upload_answers_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    pickers(ctx, |ctx, session, tab| {
        let choose = picker_ref(ctx, session, tab, "button \"Choose a cover\"")?;

        let clicked = no_new_window(ctx, |ctx| ctx.cli(Some(session), &["click", &choose]))?;

        assert_succeeded(ctx, &clicked)?;
        ctx.assert_eq(
            "file chooser opened with nothing chosen; give the control that opened it a file with betake upload @REF FILE\n",
            &clicked.stdout,
        )?;
        assert_page_usable(ctx, session, tab)?;
        let uploaded = ctx.session_result(
            session,
            &["upload", &choose, &path_text(&portrait_file(ctx)?)],
        )?;
        ctx.assert_no_key("file_chooser", &uploaded)?;
        ctx.session_result(session, &["wait", "--text", "Chosen: portrait.png"])?;
        Ok(())
    })
}

fn a_clipboard_read_opens_no_popup_and_waits_like_an_unanswered_one(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    pickers(ctx, |ctx, session, first| {
        let paste = picker_ref(ctx, session, first, "button \"Paste the code\"")?;
        no_new_window(ctx, |ctx| {
            ctx.session_result(session, &["click", &paste, "--tab", first])
        })?;

        assert_paste_still_pending(ctx, session, first)?;
        assert_page_usable(ctx, session, first)?;
        assert_paste_still_pending(ctx, session, first)?;
        let second = open_pickers(ctx, session)?;
        let paste = picker_ref(ctx, session, &second, "button \"Paste the code\"")?;
        no_new_window(ctx, |ctx| {
            ctx.session_result(session, &["click", &paste, "--tab", &second])
        })?;
        ctx.session_result(
            session,
            &[
                "wait",
                "--text",
                "paste refused: NotAllowedError",
                "--tab",
                &second,
            ],
        )?;
        ctx.session_result(session, &["open", &ctx.pages.index_url(), "--tab", first])?;
        ctx.session_result(session, &["click", &paste, "--tab", &second])?;
        assert_paste_still_pending(ctx, session, &second)
    })
}

fn a_colour_input_opens_no_picker_window(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    pickers(ctx, |ctx, session, tab| {
        no_new_window(ctx, |ctx| {
            let accent = picker_ref(ctx, session, tab, "Accent")?;
            ctx.session_result(session, &["click", &accent, "--tab", tab])
        })?;

        assert_page_usable(ctx, session, tab)
    })
}
