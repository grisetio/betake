use super::slice2_helpers::Checks;
use super::swapped_input::{TEXT, textbox_ref};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_swapped_input",
    "FirefoxSwappedInputRefusalTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_field_of_another_kind_never_stands_in_for_the_ref",
            a_field_of_another_kind_never_stands_in_for_the_ref,
        ),
        LiveCaseSpec::new(
            "test_focus_outside_the_one_popup_the_combobox_names_sends_no_keys",
            focus_outside_the_one_popup_the_combobox_names_sends_no_keys,
        ),
        LiveCaseSpec::new(
            "test_a_field_that_already_had_focus_before_the_press_takes_no_keys",
            a_field_that_already_had_focus_before_the_press_takes_no_keys,
        ),
        LiveCaseSpec::new(
            "test_focus_that_moves_on_after_the_press_takes_no_keys",
            focus_that_moves_on_after_the_press_takes_no_keys,
        ),
        LiveCaseSpec::new(
            "test_press_toward_a_field_that_took_focus_sends_no_key",
            press_toward_a_field_that_took_focus_sends_no_key,
        ),
    ],
)
.shared_broker()
.weight(27.0);

fn opened(ctx: &mut CaseContext<'_>) -> CaseOutcome<String> {
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &ctx.pages.swapped_refusals_url()])?;
    ctx.session_result(&session, &["wait", "--text", "refusals ready"])?;
    Ok(session)
}

fn refused(ctx: &CaseContext<'_>, session: &str, code: &str, command: &[&str]) -> CaseOutcome {
    let error = ctx.session_error(session, command)?;
    ctx.assert_eq_shown(code, &error["code"], &error)?;
    let key_log = textbox_ref(ctx, session, "Key log")?;
    let log = ctx.session_result(session, &["get", "value", &key_log])?;
    ctx.assert_eq_shown("", &log["value"], &log)
}

fn a_field_of_another_kind_never_stands_in_for_the_ref(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        for (name, text) in [
            ("Text to password", TEXT),
            ("Password to text", TEXT),
            ("Date to time", "2026-11-02"),
        ] {
            for command in ["type", "fill"] {
                ctx.subtest(&format!("name={name}, command={command}"), |ctx| {
                    let session = opened(ctx)?;
                    let field = textbox_ref(ctx, &session, name)?;
                    refused(ctx, &session, "stale_ref", &[command, &field, text])
                });
            }
        }
        Ok(())
    })
}

fn focus_outside_the_one_popup_the_combobox_names_sends_no_keys(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        for name in ["Wrapped field", "Several field", "Shadow field"] {
            ctx.subtest(&format!("name={name}"), |ctx| {
                let field = textbox_ref(ctx, &session, name)?;
                refused(ctx, &session, "invalid_target", &["type", &field, TEXT])
            });
        }
        Ok(())
    })
}

fn a_field_that_already_had_focus_before_the_press_takes_no_keys(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let kept = textbox_ref(ctx, &session, "Kept field")?;
        let overlay = textbox_ref(ctx, &session, "Overlay field")?;
        refused(ctx, &session, "stale_ref", &["type", &overlay, TEXT])?;
        ctx.assert_eq(
            "",
            &ctx.session_result(&session, &["get", "value", &kept])?["value"],
        )
    })
}

fn focus_that_moves_on_after_the_press_takes_no_keys(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let wandering = textbox_ref(ctx, &session, "Wandering field")?;
        refused(ctx, &session, "invalid_target", &["type", &wandering, TEXT])
    })
}

fn press_toward_a_field_that_took_focus_sends_no_key(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let press = textbox_ref(ctx, &session, "Press field")?;
        refused(ctx, &session, "stale_ref", &["press", &press, "Enter"])
    })
}
