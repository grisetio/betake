use std::fs;

use super::slice2_helpers::{at_ref, content, items, text, write_fixture};
use super::slice5_helpers::{os_error, repository};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_keyboard_focus",
    "LiveKeyboardFocusTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_select_reaches_a_native_select_without_a_click_first",
            select_reaches_a_native_select_without_a_click_first,
        ),
        LiveCaseSpec::new(
            "test_check_reaches_a_styled_choice_without_a_click_first",
            check_reaches_a_styled_choice_without_a_click_first,
        ),
        LiveCaseSpec::new(
            "test_press_reaches_a_ref_without_a_click_first",
            press_reaches_a_ref_without_a_click_first,
        ),
        LiveCaseSpec::new(
            "test_select_gets_the_named_option_while_the_page_changes_the_select",
            select_gets_the_named_option_while_the_page_changes_the_select,
        ),
        LiveCaseSpec::new(
            "test_a_refused_control_names_the_cause_and_a_step_that_works",
            a_refused_control_names_the_cause_and_a_step_that_works,
        ),
    ],
)
.shared_broker()
.weight(240.0);

const READY: &str = "controls ready";
const LOOP: &str = "click it first";

struct Act {
    control: &'static str,
    command: &'static [&'static str],
    seen: &'static str,
}

const SELECTS: [Act; 6] = [
    Act {
        control: r#"combobox "Stray size""#,
        command: &["select", "large"],
        seen: "Stray size large",
    },
    Act {
        control: r#"combobox "Far size""#,
        command: &["select", "large"],
        seen: "far large",
    },
    Act {
        control: r#"combobox "Veiled size""#,
        command: &["select", "large"],
        seen: "veiled large",
    },
    Act {
        control: r#"combobox "Clipped size""#,
        command: &["select", "large"],
        seen: "clipped large",
    },
    Act {
        control: r#"combobox "Shadowed size""#,
        command: &["select", "large"],
        seen: "shadowed large",
    },
    Act {
        control: r#"combobox "Framed size""#,
        command: &["select", "large"],
        seen: "Framed size large",
    },
];

const CHOICES: [Act; 6] = [
    Act {
        control: r#"checkbox "Veiled box""#,
        command: &["check"],
        seen: "veiled-box true",
    },
    Act {
        control: r#"checkbox "Skipped box""#,
        command: &["check"],
        seen: "skipped-box true",
    },
    Act {
        control: r#"checkbox "Shadowed box""#,
        command: &["check"],
        seen: "shadowed-box true",
    },
    Act {
        control: r#"checkbox "Skipped box""#,
        command: &["click"],
        seen: "skipped-box false",
    },
    Act {
        control: r#"radio "Three beds""#,
        command: &["check"],
        seen: "bed-three on",
    },
    Act {
        control: r#"checkbox "Late box""#,
        command: &["check"],
        seen: "late-box click",
    },
];

const PRESSES: [Act; 5] = [
    Act {
        control: r#"button "Stray button""#,
        command: &["press", "Enter"],
        seen: "Stray button Enter",
    },
    Act {
        control: r#"button "Far button""#,
        command: &["press", "Enter"],
        seen: "far-button Enter",
    },
    Act {
        control: r#"button "Skipped button""#,
        command: &["press", "Enter"],
        seen: "skipped-button Enter",
    },
    Act {
        control: r#"button "Shadowed button""#,
        command: &["press", "Enter"],
        seen: "shadowed-button Enter",
    },
    Act {
        control: r#"button "Framed button""#,
        command: &["press", "Enter"],
        seen: "Framed button Enter",
    },
];

fn controls_page(ctx: &CaseContext<'_>) -> CaseOutcome<String> {
    let source = |name: &str| {
        fs::read_to_string(repository().join("fixtures/keyboard-focus").join(name))
            .map_err(os_error)
    };
    write_fixture(ctx, "framed.html", &source("framed.html")?)?;
    write_fixture(ctx, "controls.html", &source("controls.html")?)
}

fn open(ctx: &CaseContext<'_>, session: &str, url: &str) -> CaseOutcome<String> {
    ctx.session_result(session, &["open", url])?;
    ctx.session_result(session, &["wait", "--text", READY])?;
    Ok(content(&ctx.session_result(session, &["snapshot", "-i"])?))
}

fn seen(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    Ok(content(&ctx.session_result(session, &["snapshot"])?))
}

fn run_each(
    ctx: &mut CaseContext<'_>,
    acts: &[Act],
    after: impl FnOnce(&mut CaseContext<'_>, &str) -> CaseOutcome,
) -> CaseOutcome {
    let url = controls_page(ctx)?;
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let snapshot = open(ctx, &session, &url)?;
        for act in acts {
            let (verb, rest) = (act.command[0], &act.command[1..]);
            ctx.subtest(&format!("{verb} {}", act.control), |ctx| {
                let target = at_ref(&snapshot, act.control)?;
                let words: Vec<&str> = [verb, target.as_str()]
                    .into_iter()
                    .chain(rest.iter().copied())
                    .collect();
                ctx.session_result(&session, &words)?;
                let shown = seen(ctx, &session)?;
                ctx.assert_contains(act.seen, &shown)?;
                ctx.assert_not_contains("untrusted", &shown)
            });
        }
        after(ctx, &session)?;
        ctx.stop_broker()
    })
}

fn select_reaches_a_native_select_without_a_click_first(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    run_each(ctx, &SELECTS, |_, _| Ok(()))
}

fn check_reaches_a_styled_choice_without_a_click_first(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    run_each(ctx, &CHOICES, |_, _| Ok(()))
}

fn press_reaches_a_ref_without_a_click_first(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    run_each(ctx, &PRESSES, |ctx, session| {
        ctx.subtest("press a heading inside a link", |ctx| {
            let found = ctx.session_result(
                session,
                &["find", "role", "heading", "--name", "Wrapped words"],
            )?;
            let heading = items(&found["matches"])
                .first()
                .map(|row| text(&row["ref"]))
                .unwrap_or_default();
            ctx.session_result(session, &["press", &heading, "Enter"])?;
            ctx.assert_contains("wrapping-link Enter", &seen(ctx, session)?)
        });
        ctx.subtest(
            "enclosing container takes focus away from a sibling button",
            |ctx| {
                let found_delete = ctx.session_result(
                    session,
                    &["find", "role", "button", "--name", "Card delete"],
                )?;
                let delete = items(&found_delete["matches"])
                    .first()
                    .map(|row| text(&row["ref"]))
                    .unwrap_or_default();
                ctx.session_result(session, &["press", &delete, "ArrowDown"])?;
                let found_title = ctx.session_result(
                    session,
                    &["find", "role", "heading", "--name", "Card title"],
                )?;
                let title = items(&found_title["matches"])
                    .first()
                    .map(|row| text(&row["ref"]))
                    .unwrap_or_default();
                ctx.session_result(session, &["press", &title, "Enter"])?;
                let shown = seen(ctx, session)?;
                ctx.assert_contains("card Enter", &shown)?;
                ctx.assert_not_contains("card-delete Enter", &shown)
            },
        );
        Ok(())
    })
}

fn select_gets_the_named_option_while_the_page_changes_the_select(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let url = format!("{}?near", controls_page(ctx)?);
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        for (control, value, shows) in [
            ("Shifting size", "large", "seen: shifting large."),
            ("Restless size", "huge", "seen: restless huge."),
            ("Redrawn size", "large", "seen: redrawn large."),
        ] {
            ctx.subtest(control, |ctx| {
                let snapshot = open(ctx, &session, &url)?;
                let target = at_ref(&snapshot, &format!(r#"combobox "{control}""#))?;
                ctx.session_result(&session, &["select", &target, value])?;
                ctx.assert_contains(shows, &seen(ctx, &session)?)
            });
        }
        ctx.subtest("Resetting size", |ctx| {
            let snapshot = open(ctx, &session, &url)?;
            let target = at_ref(&snapshot, r#"combobox "Resetting size""#)?;
            let error = ctx.session_error(&session, &["select", &target, "large"])?;
            ctx.assert_eq("invalid_target", &error["code"])?;
            ctx.assert_contains("the option was chosen", &text(&error["detail"]))
        });
        ctx.stop_broker()
    })
}

fn a_refused_control_names_the_cause_and_a_step_that_works(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let url = format!("{}?near", controls_page(ctx)?);
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let snapshot = open(ctx, &session, &url)?;
        let refused =
            |ctx: &CaseContext<'_>, words: &[&str], code: &str, cause: &str| -> CaseOutcome {
                let error = ctx.session_error(&session, words)?;
                let detail = text(&error["detail"]);
                ctx.assert_eq(code, &error["code"])?;
                ctx.assert_not_contains(LOOP, &detail)?;
                ctx.assert_contains(cause, &detail)
            };
        ctx.subtest("a drawn button without keyboard focus", |ctx| {
            let plain = at_ref(&snapshot, r#"button "Plain button""#)?;
            refused(
                ctx,
                &["press", &plain, "Enter"],
                "invalid_target",
                "betake click @REF presses it",
            )?;
            ctx.session_result(&session, &["click", &plain])?;
            ctx.assert_contains("plain-button click", &seen(ctx, &session)?)
        });
        ctx.subtest("a button that hands its focus on", |ctx| {
            let hoarded = at_ref(&snapshot, r#"button "Hoarded button""#)?;
            refused(
                ctx,
                &["press", &hoarded, "Enter"],
                "invalid_target",
                "the page moved the keyboard focus from the control to its button",
            )?;
            ctx.session_result(&session, &["press", "Enter"])?;
            ctx.assert_contains("far-button Enter", &seen(ctx, &session)?)
        });
        ctx.subtest("a combobox the page draws", |ctx| {
            let drawn = at_ref(&snapshot, r#"combobox "Drawn size""#)?;
            refused(
                ctx,
                &["select", &drawn, "large"],
                "invalid_target",
                "betake click @REF opens it",
            )?;
            ctx.session_result(&session, &["click", &drawn])?;
            ctx.assert_contains("combobox click", &seen(ctx, &session)?)
        });
        ctx.subtest("a button behind a dialog", |ctx| {
            let behind = at_ref(&snapshot, r#"button "Behind button""#)?;
            let opener = at_ref(&snapshot, r#"button "Open notice""#)?;
            ctx.session_result(&session, &["click", &opener])?;
            refused(
                ctx,
                &["press", &behind, "Enter"],
                "covered_by_modal",
                r#"dialog "Notice" is open"#,
            )?;
            let listed = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
            let close = at_ref(&listed, r#"button "Close notice""#)?;
            ctx.session_result(&session, &["click", &close])?;
            ctx.session_result(&session, &["press", &behind, "Enter"])?;
            ctx.assert_contains("behind Enter", &seen(ctx, &session)?)
        });
        ctx.stop_broker()
    })
}
