use serde_json::Value;

use super::slice2_helpers::{Checks, items, text};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_swapped_input",
    "LiveSwappedInputTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_typing_into_a_field_replaced_on_focus_types_into_the_replacement",
            typing_into_a_field_replaced_on_focus_types_into_the_replacement,
        ),
        LiveCaseSpec::new(
            "test_typing_where_the_combobox_hands_focus_on_types_into_its_field",
            typing_where_the_combobox_hands_focus_on_types_into_its_field,
        ),
        LiveCaseSpec::new(
            "test_typing_where_focus_moves_to_another_field_or_frame_sends_no_keys",
            typing_where_focus_moves_to_another_field_or_frame_sends_no_keys,
        ),
    ],
)
.shared_broker()
.weight(18.0);

pub const TEXT: &str = "Psychiatre";

fn opened(ctx: &mut CaseContext<'_>) -> CaseOutcome<String> {
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &ctx.pages.swapped_input_url()])?;
    ctx.session_result(&session, &["wait", "--text", "swap ready"])?;
    Ok(session)
}

pub fn textbox_ref(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<String> {
    let result = ctx.session_result(session, &["find", "role", "textbox", "--name", name])?;
    let matches = items(&result["matches"]);
    ctx.assert_eq_shown(1, matches.len(), &result)?;
    Ok(matches
        .first()
        .map(|found| text(&found["ref"]))
        .unwrap_or_default())
}

fn value(ctx: &CaseContext<'_>, session: &str, reference: &str) -> CaseOutcome<Value> {
    Ok(ctx.session_result(session, &["get", "value", reference])?["value"].clone())
}

fn typing_into_a_field_replaced_on_focus_types_into_the_replacement(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let replaced = textbox_ref(ctx, &session, "Replaced field")?;
        let typed = ctx.session_result(&session, &["type", &replaced, TEXT])?;
        let replacement = textbox_ref(ctx, &session, "Replacement field")?;
        ctx.assert_eq_shown(&replacement, &typed["typed_into"], &typed)?;
        ctx.assert_eq(TEXT, value(ctx, &session, &replacement)?)
    })
}

fn typing_where_the_combobox_hands_focus_on_types_into_its_field(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let handed = textbox_ref(ctx, &session, "Handed field")?;
        let filled = ctx.session_result(&session, &["fill", &handed, TEXT])?;
        let search = textbox_ref(ctx, &session, "Handed search")?;
        ctx.assert_eq_shown(&search, &filled["typed_into"], &filled)?;
        ctx.assert_eq(TEXT, value(ctx, &session, &search)?)?;
        ctx.assert_eq("", value(ctx, &session, &handed)?)
    })
}

fn typing_where_focus_moves_to_another_field_or_frame_sends_no_keys(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        for name in ["Leaving field", "Framing field"] {
            ctx.subtest(&format!("name={name}"), |ctx| {
                let field = textbox_ref(ctx, &session, name)?;
                let error = ctx.session_error(&session, &["type", &field, TEXT])?;
                ctx.assert_eq_shown("invalid_target", &error["code"], &error)
            });
        }
        for name in ["Unrelated field", "Inner"] {
            let field = textbox_ref(ctx, &session, name)?;
            ctx.assert_eq("", value(ctx, &session, &field)?)?;
        }
        Ok(())
    })
}
