use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::slice2_helpers::{Checks, content, text};
use crate::broker::{client_environment, project_cli};
use crate::clock;
use crate::engine::process_environ;
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine, shown,
};
use crate::run::run_captured;

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_actions",
    "LiveActionTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_public_input_commands_on_the_live_browser",
            public_input_commands_on_the_live_browser,
        )
        .quarantined(&[
            Quarantine {
                issue: 573,
                platforms: &[Platform::Linux],
            },
            Quarantine {
                issue: 529,
                platforms: &[Platform::Darwin],
            },
        ]),
        LiveCaseSpec::new(
            "test_concurrent_type_commands_in_two_sessions_keep_their_own_text",
            concurrent_type_commands_in_two_sessions_keep_their_own_text,
        ),
    ],
)
.weight(119.0);

const PAGE_SCROLLS: [(&str, [i64; 2]); 4] = [
    ("down", [0, 120]),
    ("up", [0, -120]),
    ("right", [120, 0]),
    ("left", [-120, 0]),
];
const DIRECTIONS: [&str; 4] = ["down", "up", "right", "left"];
const TWO_TYPED_SPANS: Duration = Duration::from_secs(150);

fn role_ref(ctx: &CaseContext<'_>, session: &str, role: &str, name: &str) -> CaseOutcome<String> {
    let result = ctx.session_result(session, &["find", "role", role, "--name", name, "--json"])?;
    let Value::Array(matches) = &result["matches"] else {
        return ctx.fail(format!("{} is not an instance of list", result["matches"]));
    };
    ctx.assert_eq(1, matches.len())?;
    let Some(Value::Object(found)) = matches.first() else {
        return ctx.fail(format!("{} is not an instance of dict", shown(matches)));
    };
    match found.get("ref") {
        Some(Value::String(reference)) => Ok(reference.clone()),
        other => ctx.fail(format!("{} is not an instance of str", shown(&other))),
    }
}

fn page_scroll(direction: &str) -> Value {
    PAGE_SCROLLS
        .iter()
        .find(|(name, _)| *name == direction)
        .map_or(Value::Null, |(_, scrolled)| json!(scrolled))
}

fn public_input_commands_on_the_live_browser(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.actions_url()])?;
        ctx.session_result(&session, &["wait", "--text", "actions ready"])?;
        let unchanged = json!({"changed": false});

        let target = role_ref(ctx, &session, "button", "Click target")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["click", &target])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "clicked"])?;
        let target = role_ref(ctx, &session, "button", "Hover target")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["hover", &target])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "hovered"])?;
        let target = role_ref(ctx, &session, "checkbox", "Toggle")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["check", &target])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "checked"])?;
        let target = role_ref(ctx, &session, "checkbox", "Toggle")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["uncheck", &target])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "unchecked"])?;

        let target = role_ref(ctx, &session, "textbox", "Fill input")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["fill", &target, "replacement"])?,
        )?;
        let target = role_ref(ctx, &session, "textbox", "Fill input")?;
        ctx.assert_eq(
            json!({"value": "replacement"}),
            ctx.session_result(&session, &["get", "value", &target, "--json"])?,
        )?;
        let target = role_ref(ctx, &session, "textbox", "Type input")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["type", &target, " appended"])?,
        )?;
        let target = role_ref(ctx, &session, "textbox", "Type input")?;
        ctx.assert_eq(
            json!({"value": "start appended"}),
            ctx.session_result(&session, &["get", "value", &target, "--json"])?,
        )?;
        let target = role_ref(ctx, &session, "textbox", "Press input")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["press", &target, "Enter"])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "pressed"])?;
        let target = role_ref(ctx, &session, "combobox", "Choice")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["select", &target, "two"])?,
        )?;
        ctx.session_result(&session, &["wait", "--text", "selected-two"])?;
        let target = role_ref(ctx, &session, "combobox", "Choice")?;
        ctx.assert_eq(
            json!({"value": "two"}),
            ctx.session_result(&session, &["get", "value", &target, "--json"])?,
        )?;

        let pane_ref = role_ref(ctx, &session, "region", "Scroll pane")?;
        for direction in DIRECTIONS {
            ctx.subtest(&format!("scroll=element, direction={direction}"), |ctx| {
                ctx.assert_eq(
                    json!({"changed": true, "scroll": {"direction": direction, "moved": 80}}),
                    ctx.session_result(&session, &["scroll", &pane_ref, direction, "80"])?,
                )?;
                ctx.session_result(&session, &["wait", "--text", &format!("pane-{direction}")])?;
                Ok(())
            });
        }

        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["hover", &pane_ref])?,
        )?;
        for direction in DIRECTIONS {
            ctx.subtest(&format!("scroll=page, direction={direction}"), |ctx| {
                ctx.assert_eq(
                    json!({
                        "changed": true,
                        "scrolled": page_scroll(direction),
                        "scroll": {"direction": direction, "moved": 120},
                    }),
                    ctx.session_result(&session, &["scroll", direction, "120"])?,
                )?;
                ctx.session_result(&session, &["wait", "--text", &format!("page-{direction}")])?;
                Ok(())
            });
        }

        let shadow = role_ref(ctx, &session, "region", "Shadow scroll pane")?;
        ctx.assert_eq(
            &unchanged,
            ctx.session_result(&session, &["hover", &shadow])?,
        )?;
        for direction in DIRECTIONS {
            ctx.subtest(
                &format!("scroll=page-shadow, direction={direction}"),
                |ctx| {
                    ctx.assert_eq(
                        json!({
                            "changed": true,
                            "scrolled": page_scroll(direction),
                            "scroll": {"direction": direction, "moved": 120},
                        }),
                        ctx.session_result(&session, &["scroll", direction, "120"])?,
                    )?;
                    ctx.session_result(
                        &session,
                        &["wait", "--text", &format!("page-{direction}")],
                    )?;
                    Ok(())
                },
            );
        }

        ctx.session_result(
            &session,
            &["tab", "new", &ctx.pages.shadow_route_exhausted_url()],
        )?;
        ctx.session_result(
            &session,
            &["wait", "--text", "shadow route exhaustion ready"],
        )?;
        let exhausted = ctx.session_error(&session, &["scroll", "down", "120", "--json"])?;
        ctx.assert_eq("browser_crashed", &exhausted["code"])?;
        ctx.assert_eq(
            "action failed before visible input started",
            &exhausted["detail"],
        )?;

        ctx.session_result(
            &session,
            &["tab", "new", &ctx.pages.closed_shadow_route_url()],
        )?;
        ctx.session_result(
            &session,
            &["wait", "--text", "shadow route exhaustion ready"],
        )?;
        let hidden_route = ctx.session_error(&session, &["scroll", "down", "120", "--json"])?;
        ctx.assert_eq("unknown_outcome", &hidden_route["code"])?;
        ctx.assert_eq(
            "action outcome is unknown; inspect page state before continuing",
            &hidden_route["detail"],
        )?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.detach_url()])?;
        let detached_snapshot = ctx.session_result(&session, &["snapshot", "-i", "--json"])?;
        let remove_ref = snapshot_ref(&content(&detached_snapshot), r#"button "Remove me""#)?;
        ctx.pages.release("detach");
        ctx.session_result(&session, &["wait", "--text", "changed"])?;
        let stale = ctx.session_error(&session, &["click", &format!("@{remove_ref}"), "--json"])?;
        ctx.assert_eq("stale_ref", &stale["code"])?;
        ctx.assert_not_contains("playwright", &stale.to_string().to_lowercase())?;

        ctx.stop_broker()
    })
}

fn session_result_over(socket: &Path, session: &str, arguments: &[&str]) -> CaseOutcome<Value> {
    let mut arguments = arguments.to_vec();
    arguments.push("--json");
    let mut command = Command::new(project_cli(&process_environ())?);
    command
        .args(&arguments)
        .env_clear()
        .envs(client_environment(socket, Some(session)))
        .stdin(Stdio::null());
    let completed = run_captured(command, TWO_TYPED_SPANS)?;
    let described = format!(
        "betake {}: {}{}",
        arguments.join(" "),
        completed.stdout,
        completed.stderr
    );
    if completed.status != Some(0) {
        return Err(CaseError::Failed(format!(
            "0 != {} : {described}",
            shown(&completed.status)
        )));
    }
    let payload: Value = serde_json::from_str(&completed.stdout)
        .map_err(|error| CaseError::error("JSONDecodeError", format!("{error}: {described}")))?;
    if payload["status"] != "succeeded" {
        return Err(CaseError::Failed(format!(
            "\"succeeded\" != {} : {payload}",
            payload["status"]
        )));
    }
    Ok(payload["result"].clone())
}

fn timed_type(
    socket: &Path,
    session: &str,
    reference: &str,
    typed: &str,
) -> CaseOutcome<(Instant, Instant)> {
    let started = clock::now();
    session_result_over(socket, session, &["type", reference, typed])?;
    Ok((started, clock::now()))
}

fn concurrent_type_commands_in_two_sessions_keep_their_own_text(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let texts: [(&str, String); 2] = [
        ("first", "first-".repeat(40).chars().take(200).collect()),
        ("second", "second-".repeat(40).chars().take(200).collect()),
    ];
    ctx.with_broker(true, |ctx| {
        let paths: Vec<String> = texts
            .iter()
            .map(|(name, _)| ctx.session_name(name))
            .collect();
        let mut refs: Vec<String> = Vec::new();
        for path in &paths {
            ctx.session_result(path, &["tab", "new", &ctx.pages.actions_url()])?;
            ctx.session_result(path, &["wait", "--text", "actions ready"])?;
            let snapshot = ctx.session_result(path, &["snapshot", "-i"])?;
            refs.push(format!(
                "@{}",
                snapshot_ref(&text(&snapshot["content"]), r#"textbox "Type input""#)?
            ));
        }

        let socket = ctx.socket_path();
        let base = clock::now();
        let spans: Vec<CaseOutcome<(Instant, Instant)>> = std::thread::scope(|scope| {
            let running: Vec<_> = paths
                .iter()
                .zip(&refs)
                .zip(&texts)
                .map(|((path, reference), (_, typed))| {
                    let socket = &socket;
                    scope.spawn(move || timed_type(socket, path, reference, typed))
                })
                .collect();
            running
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        Err(CaseError::error("RuntimeError", "a typing thread panicked"))
                    })
                })
                .collect()
        });
        let mut spans = spans.into_iter();
        let since = |at: Instant| at.saturating_duration_since(base).as_secs_f64();
        let (first_span, second_span) = match (spans.next(), spans.next()) {
            (Some(first), Some(second)) => (first?, second?),
            (Some(_) | None, _) => {
                return Err(CaseError::error("RuntimeError", "a typing span is missing"));
            }
        };

        for ((path, reference), (_, typed)) in paths.iter().zip(&refs).zip(&texts) {
            ctx.assert_eq(
                json!({"value": format!("start{typed}")}),
                ctx.session_result(path, &["get", "value", reference, "--json"])?,
            )?;
        }
        ctx.assert_less(since(first_span.0), since(second_span.1), "")?;
        ctx.assert_less(since(second_span.0), since(first_span.1), "")?;

        ctx.stop_broker()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::page_scroll;

    #[test]
    fn page_scrolls_move_by_the_asked_pixels_along_their_axis() {
        assert_eq!(json!([0, -120]), page_scroll("up"));
        assert_eq!(json!([120, 0]), page_scroll("right"));
    }
}
