use super::slice2_helpers::{Checks, write_fixture};
use super::swapped_input::textbox_ref;
use crate::clock;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_contenteditable",
    "LiveContenteditableTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_fill_replaces_a_focused_editor_in_one_edit_before_focus_moves",
            fill_replaces_a_focused_editor_in_one_edit_before_focus_moves,
        ),
        LiveCaseSpec::new(
            "test_fill_replaces_type_appends_and_empty_fill_clears_an_editor",
            fill_replaces_type_appends_and_empty_fill_clears_an_editor,
        ),
        LiveCaseSpec::new(
            "test_a_focused_child_field_does_not_take_a_fill_for_the_editor",
            a_focused_child_field_does_not_take_a_fill_for_the_editor,
        ),
        LiveCaseSpec::new(
            "test_fill_uses_the_editor_model_and_honors_rejection",
            fill_uses_the_editor_model_and_honors_rejection,
        ),
        LiveCaseSpec::new(
            "test_fill_waits_for_selection_and_clears_through_the_editor",
            fill_waits_for_selection_and_clears_through_the_editor,
        ),
        LiveCaseSpec::new(
            "test_fill_keeps_sibling_blocks_and_indentation",
            fill_keeps_sibling_blocks_and_indentation,
        ),
        LiveCaseSpec::new(
            "test_clear_removes_chips_and_images_and_rejects_partial_deletion",
            clear_removes_chips_and_images_and_rejects_partial_deletion,
        ),
        LiveCaseSpec::new(
            "test_multiline_fields_can_swap_on_click",
            multiline_fields_can_swap_on_click,
        ),
    ],
)
.shared_broker();

fn opened(ctx: &mut CaseContext<'_>) -> CaseOutcome<String> {
    let url = write_fixture(
        ctx,
        "contenteditable.html",
        include_str!("../../../../fixtures/contenteditable.html"),
    )?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", "Editor ready"])?;
    Ok(session)
}

fn fill_replaces_a_focused_editor_in_one_edit_before_focus_moves(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let draft = textbox_ref(ctx, &session, "Draft")?;
        let block = "Résumé 📝 <b>literal</b>\n\nAnother paragraph.\n".repeat(60) + "End.";
        let started = clock::now();
        ctx.session_result(&session, &["fill", &draft, &block])?;
        ctx.assert_less(
            clock::seconds_since(started),
            3.0,
            "bulk fill took too long",
        )?;
        for (attr, expected) in [
            (
                "data-events",
                "draft:paste:true,draft:beforeinput:true,draft:input:true",
            ),
            ("data-received", block.as_str()),
        ] {
            let result = ctx.session_result(&session, &["get", "attribute", &draft, attr])?;
            ctx.assert_eq(expected, &result["value"])?;
        }
        let other = textbox_ref(ctx, &session, "Other")?;
        ctx.assert_eq(
            "",
            &ctx.session_result(&session, &["get", "value", &other])?["value"],
        )
    })
}

fn fill_replaces_type_appends_and_empty_fill_clears_an_editor(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let subject = textbox_ref(ctx, &session, "Subject")?;
        for (command, text, expected) in [
            ("fill", "New", "New"),
            ("type", "!", "New!"),
            ("fill", "", ""),
        ] {
            ctx.session_result(&session, &[command, &subject, text])?;
            received(ctx, &session, &subject, expected)?;
        }
        Ok(())
    })
}

fn a_focused_child_field_does_not_take_a_fill_for_the_editor(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let inner = textbox_ref(ctx, &session, "Inner")?;
        ctx.session_result(&session, &["click", &inner])?;
        let outer = textbox_ref(ctx, &session, "Outer")?;
        let error = ctx.session_error(&session, &["fill", &outer, "Do not send"])?;
        ctx.assert_eq("invalid_target", &error["code"])?;
        let result = ctx.session_result(&session, &["get", "value", &inner])?;
        ctx.assert_eq("Keep", &result["value"])
    })
}

fn received(ctx: &CaseContext<'_>, session: &str, field: &str, expected: &str) -> CaseOutcome {
    let result = ctx.session_result(session, &["get", "attribute", field, "data-received"])?;
    ctx.assert_eq(expected, &result["value"])
}

fn fill_uses_the_editor_model_and_honors_rejection(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        for name in ["Paste model", "Input model"] {
            let field = textbox_ref(ctx, &session, name)?;
            ctx.session_result(&session, &["fill", &field, "One  two\n\n  indented\nEnd."])?;
            received(
                ctx,
                &session,
                &field,
                r#"["One  two","","  indented","End."]"#,
            )?;
        }
        for (name, value) in [
            ("Cancel", "New"),
            ("Refuse", "New"),
            ("Revert", "New"),
            ("Refuse", ""),
            ("Revert", ""),
        ] {
            let field = textbox_ref(ctx, &session, name)?;
            let error = ctx.session_error(&session, &["fill", &field, value])?;
            ctx.assert_eq_shown("invalid_target", &error["code"], &error)?;
            let shown = ctx.session_result(&session, &["get", "text", &field])?;
            ctx.assert_eq("Old", &shown["content"])?;
        }
        let unchanged = textbox_ref(ctx, &session, "Cancel")?;
        ctx.session_result(&session, &["fill", &unchanged, "Old"])?;
        Ok(())
    })
}

fn fill_waits_for_selection_and_clears_through_the_editor(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let field = textbox_ref(ctx, &session, "Delayed selection")?;
        for (value, expected) in [
            ("Some **bold** text", "Some bold text"),
            ("Some **bold** text", "Some bold text"),
            ("", "cleared"),
            ("", "cleared"),
        ] {
            ctx.session_result(&session, &["fill", &field, value])?;
            received(ctx, &session, &field, expected)?;
        }
        Ok(())
    })
}

fn clear_removes_chips_and_images_and_rejects_partial_deletion(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        for name in ["Chips", "Image", "Placeholder widget"] {
            let field = textbox_ref(ctx, &session, name)?;
            ctx.session_result(&session, &["fill", &field, ""])?;
            received(ctx, &session, &field, "cleared")?;
            if name == "Placeholder widget" {
                ctx.session_result(&session, &["fill", &field, ""])?;
                received(ctx, &session, &field, "cleared")?;
            }
        }
        let field = textbox_ref(ctx, &session, "Partial")?;
        let error = ctx.session_error(&session, &["fill", &field, ""])?;
        ctx.assert_eq("invalid_target", &error["code"])
    })
}

fn fill_keeps_sibling_blocks_and_indentation(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx)?;
        let block = textbox_ref(ctx, &session, "Block")?;
        ctx.session_result(&session, &["fill", &block, "New"])?;
        received(ctx, &session, &block, "Title\nKeep\nNew")?;
        ctx.session_result(&session, &["fill", &block, ""])?;
        received(ctx, &session, &block, "Title\nKeep\n")?;
        let paragraphs = textbox_ref(ctx, &session, "Paragraphs")?;
        let indented = "First.  Second.\n\n  - nested\n    - deeper\n";
        ctx.session_result(&session, &["fill", &paragraphs, indented])?;
        received(ctx, &session, &paragraphs, indented)?;
        let collapsed = textbox_ref(ctx, &session, "Collapsed paste")?;
        for (value, expected) in [
            ("if x:\n\treturn 1", r#"["if x:","    return 1"]"#),
            ("One\ttwo\nThree", r#"["One    two","Three"]"#),
            ("One\ttwo", r#"["One    two"]"#),
            ("First.  Second.", r#"["First.  Second."]"#),
        ] {
            ctx.session_result(&session, &["fill", &collapsed, value])?;
            received(ctx, &session, &collapsed, expected)?;
        }
        let list = textbox_ref(ctx, &session, "Collapsed list")?;
        ctx.session_result(&session, &["fill", &list, "if x:\n\treturn 1\n"])?;
        received(ctx, &session, &list, r#"["if x:","    return 1",""]"#)?;
        let heading = textbox_ref(ctx, &session, "Collapsed heading")?;
        ctx.session_result(
            &session,
            &["fill", &heading, "Hi team,\n\nFirst.  Second.\nBye"],
        )?;
        received(
            ctx,
            &session,
            &heading,
            r#"["Hi team,","","First.  Second.","Bye"]"#,
        )?;
        for name in ["Draft blocks", "Trix blocks"] {
            let field = textbox_ref(ctx, &session, name)?;
            ctx.session_result(&session, &["fill", &field, "if x:\n\treturn 1\n"])?;
            received(ctx, &session, &field, r#"["if x:","\treturn 1",""]"#)?;
            ctx.session_result(
                &session,
                &["fill", &field, "Hi team,\n\nFirst.  Second.\nBye"],
            )?;
            received(
                ctx,
                &session,
                &field,
                r#"["Hi team,","","First.  Second.","Bye"]"#,
            )?;
        }
        let text = "a  b\n    indented\n\ttab\n";
        for name in ["Spaces", "Wrapped"] {
            let field = textbox_ref(ctx, &session, name)?;
            ctx.session_result(&session, &["fill", &field, text])?;
            received(ctx, &session, &field, text)?;
            ctx.session_result(&session, &["fill", &field, ""])?;
            received(ctx, &session, &field, "")?;
        }
        Ok(())
    })
}

fn multiline_fields_can_swap_on_click(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        for (command, text, expected) in [("fill", "One\nTwo", "One\nTwo"), ("type", "!", "Start!")]
        {
            let session = opened(ctx)?;
            for (name, replacement) in [("To area", "Area"), ("To editor", "Editor")] {
                let field = textbox_ref(ctx, &session, name)?;
                let result = ctx.session_result(&session, &[command, &field, text])?;
                let actual = textbox_ref(ctx, &session, replacement)?;
                ctx.assert_eq_shown(&actual, &result["typed_into"], &result)?;
                received(ctx, &session, &actual, expected)?;
            }
        }
        Ok(())
    })
}
