use std::collections::BTreeSet;
use std::time::Duration;

use serde_json::{Value, json};

use super::slice1_helpers::{
    MoreChecks, Regex, first_where, integer, rows, session_call, text_of, truthy,
};
use crate::broker::{open_command_request, receive_message};
use crate::clock;
use crate::harness::snapshot_ref;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, HarnessConfig, Lane, LiveCaseSpec,
    LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_acceptance",
    "LiveAcceptanceTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_agent_navigation_popup_frame_and_bounded_observation_workflow",
            agent_navigation_popup_frame_and_bounded_observation_workflow,
        ),
        LiveCaseSpec::new(
            "test_dogfood_s5_public_cli_workflow",
            dogfood_s5_public_cli_workflow,
        ),
        LiveCaseSpec::new(
            "test_session_isolation_and_concurrent_input_workflow",
            session_isolation_and_concurrent_input_workflow,
        ),
        LiveCaseSpec::new(
            "test_disconnected_action_is_completed_once_and_never_replayed",
            disconnected_action_is_completed_once_and_never_replayed,
        ),
    ],
)
.weight(55.0);

pub const DISABLED_ADDONS_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_acceptance",
    "LiveDisabledAddonsTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_disabled_addons_allow_repeated_local_navigation_and_tab_closure",
        disabled_addons_allow_repeated_local_navigation_and_tab_closure,
    )],
)
.harness(HarnessConfig {
    disable_addons: true,
    ..HarnessConfig::DEFAULT
});

const POPUP_WAIT: Duration = Duration::from_secs(5);
const POPUP_POLL: Duration = Duration::from_millis(50);
const INPUT_WAIT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

fn wait_for_popup(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<Value> {
    let deadline = clock::now() + POPUP_WAIT;
    let target = ctx.pages.popup_target_url();
    while clock::now() < deadline {
        let tabs = ctx.session_result(session, &["tab", "list"])?["tabs"].clone();
        ctx.assert_true(
            tabs.is_array(),
            &format!("{tabs} is not an instance of list"),
        )?;
        if let Some(tab) = rows(&tabs).iter().find(|tab| tab["url"] == target.as_str()) {
            return Ok(tab.clone());
        }
        clock::pause(POPUP_POLL);
    }
    ctx.fail("popup did not enter the session tab list")
}

fn count(value: &Value) -> usize {
    rows(value).len()
}

fn agent_navigation_popup_frame_and_bounded_observation_workflow(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");

        let opener = ctx.session_result(&session, &["tab", "new", &ctx.pages.popup_url()])?;
        let opener_tab = text_of(&opener["tab_id"]);
        ctx.session_result(&session, &["wait", "--text", "popup ready"])?;
        let opener_snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;
        let popup_ref = snapshot_ref(
            &text_of(&opener_snapshot["content"]),
            "button \"Open popup\"",
        )?;
        ctx.session_result(&session, &["click", &format!("@{popup_ref}")])?;
        let popup = wait_for_popup(ctx, &session)?;
        let popup_tab = text_of(&popup["tab_id"]);

        ctx.session_result(&session, &["tab", "select", &popup_tab])?;
        ctx.assert_eq(
            json!({"url": ctx.pages.popup_target_url()}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;
        ctx.assert_eq(
            json!({"content": "popup target"}),
            ctx.session_result(&session, &["read"])?,
        )?;
        ctx.session_result(&session, &["tab", "select", &opener_tab])?;
        let listing = ctx.session_result(&session, &["tab", "list"])?;
        let current = first_where(rows(&listing["tabs"]), |tab| truthy(&tab["current"]))?;
        ctx.assert_eq(&opener_tab, &current["tab_id"])?;

        let frame_tab = ctx.session_result(&session, &["tab", "new", &ctx.pages.rich_url()])?;
        let frame_tab = text_of(&frame_tab["tab_id"]);
        ctx.session_result(&session, &["wait", "--text", "frames ready"])?;
        let frame_snapshot =
            ctx.session_result(&session, &["snapshot", "-i", "--tab", &frame_tab])?;
        let child_ref = snapshot_ref(
            &text_of(&frame_snapshot["content"]),
            "button \"Child action\"",
        )?;
        ctx.session_result(
            &session,
            &["click", &format!("@{child_ref}"), "--tab", &frame_tab],
        )?;
        ctx.session_result(
            &session,
            &["wait", "--text", "child clicked", "--tab", &frame_tab],
        )?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.bounds_url()])?;
        let bounded_read = ctx.session_result(&session, &["read"])?;
        ctx.assert_true(truthy(&bounded_read["truncated"]), "")?;
        let returned = integer(&bounded_read["returned_bytes"])?;
        ctx.assert_less_equal(returned as f64, 16_384.0)?;
        ctx.assert_greater(
            integer(&bounded_read["total_bytes"])? as f64,
            returned as f64,
        )?;
        ctx.assert_true(truthy(&bounded_read["recovery"]), "")?;
        let full_read = ctx.session_result(&session, &["read", "--full"])?;
        ctx.assert_false(full_read.get("truncated").is_some_and(truthy), "")?;
        ctx.assert_contains("bounds tail", &text_of(&full_read["content"]))?;
        ctx.assert_contains("40 more controls unmarked", &text_of(&full_read["content"]))?;

        let bounded_snapshot = ctx.session_result(&session, &["snapshot"])?;
        ctx.assert_true(truthy(&bounded_snapshot["truncated"]), "")?;
        let full_snapshot = ctx.session_result(&session, &["snapshot", "--full"])?;
        ctx.assert_false(full_snapshot.get("truncated").is_some_and(truthy), "")?;
        ctx.assert_contains(
            "button \"Bounded button 139",
            &text_of(&full_snapshot["content"]),
        )?;

        let bounded_find = ctx.session_result(&session, &["find", "role", "button"])?;
        ctx.assert_eq(100, count(&bounded_find["matches"]))?;
        ctx.assert_true(truthy(&bounded_find["has_more"]), "")?;
        let limited_find =
            ctx.session_result(&session, &["find", "role", "button", "--limit", "2"])?;
        ctx.assert_eq(2, count(&limited_find["matches"]))?;
        ctx.assert_true(truthy(&limited_find["has_more"]), "")?;
        let full_find = ctx.session_result(&session, &["find", "role", "button", "--full"])?;
        ctx.assert_eq(140, count(&full_find["matches"]))?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.hard_bounds_url()])?;
        let oversized = ctx.session_error(&session, &["read", "--full"])?;
        ctx.assert_eq("output_too_large", &oversized["code"])?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.hard_link_bounds_url()])?;
        let oversized_links =
            ctx.session_error(&session, &["find", "role", "link", "--with-url", "--full"])?;
        ctx.assert_eq("output_too_large", &oversized_links["code"])?;

        ctx.stop_broker()
    })
}

fn dogfood_s5_public_cli_workflow(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");

        let original = ctx.session_result(&session, &["tab", "new", &ctx.pages.rich_url()])?;
        let original_tab = text_of(&original["tab_id"]);
        ctx.session_result(&session, &["wait", "--text", "frames ready"])?;
        let email = ctx.session_result(&session, &["find", "label", "Email"])?;
        let email_matches = rows(&email["matches"]);
        ctx.assert_eq(1, email_matches.len())?;
        let email_ref = email_matches
            .first()
            .map(|found| text_of(&found["ref"]))
            .unwrap_or_default();
        ctx.session_result(&session, &["fill", &email_ref, "dogfood@example.test"])?;

        let interactive = ctx.session_result(&session, &["snapshot", "-i"])?;
        let child_ref = snapshot_ref(&text_of(&interactive["content"]), "button \"Child action\"")?;
        ctx.session_result(&session, &["click", &format!("@{child_ref}")])?;
        ctx.session_result(&session, &["wait", "--text", "child clicked"])?;
        let clicked = ctx.session_result(&session, &["find", "text", "child clicked"])?;
        let clicked_matches = rows(&clicked["matches"]);
        ctx.assert_eq(1, clicked_matches.len())?;
        let clicked_match = clicked_matches.first().cloned().unwrap_or_default();
        ctx.assert_eq("child clicked", &clicked_match["text"])?;
        ctx.assert_eq(
            json!({"content": "child clicked"}),
            ctx.session_result(&session, &["read", &text_of(&clicked_match["ref"])])?,
        )?;

        let second = ctx.session_result(&session, &["tab", "new", &ctx.pages.next_url()])?;
        let second_tab = text_of(&second["tab_id"]);
        ctx.session_result(&session, &["tab", "select", &original_tab])?;

        let listing = ctx.session_result(&session, &["tab", "list"])?;
        let tabs = rows(&listing["tabs"]);
        ctx.assert_eq(
            BTreeSet::from([original_tab.clone(), second_tab]),
            tabs.iter()
                .map(|tab| text_of(&tab["tab_id"]))
                .collect::<BTreeSet<_>>(),
        )?;
        let current = first_where(tabs, |tab| truthy(&tab["current"]))?;
        ctx.assert_eq(&original_tab, &current["tab_id"])?;
        ctx.assert_eq(
            json!({"url": ctx.pages.rich_url()}),
            ctx.session_result(&session, &["get", "url"])?,
        )?;

        let final_email = ctx.session_result(&session, &["find", "label", "Email"])?;
        let final_email_matches = rows(&final_email["matches"]);
        ctx.assert_eq(1, final_email_matches.len())?;
        let final_ref = final_email_matches
            .first()
            .map(|found| text_of(&found["ref"]))
            .unwrap_or_default();
        ctx.assert_eq(
            json!({"value": "dogfood@example.test"}),
            ctx.session_result(&session, &["get", "value", &final_ref])?,
        )?;

        ctx.stop_broker()
    })
}

fn joined(handle: std::thread::ScopedJoinHandle<'_, CaseOutcome<Value>>) -> CaseOutcome<Value> {
    handle
        .join()
        .map_err(|_| CaseError::error("RuntimeError", "a concurrent click panicked"))?
}

fn session_isolation_and_concurrent_input_workflow(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let first_session = ctx.session_name("first");
        let second_session = ctx.session_name("second");

        ctx.session_result(
            &first_session,
            &["tab", "new", &ctx.pages.input_sequence_url("first")],
        )?;
        let second_tab = text_of(
            &ctx.session_result(
                &second_session,
                &["tab", "new", &ctx.pages.input_sequence_url("second")],
            )?["tab_id"],
        );
        ctx.session_result(&first_session, &["wait", "--text", "sequence ready"])?;
        ctx.session_result(&second_session, &["wait", "--text", "sequence ready"])?;

        let foreign_tab =
            ctx.session_error(&first_session, &["get", "url", "--tab", &second_tab])?;
        ctx.assert_eq("not_found", &foreign_tab["code"])?;
        let first_snapshot = ctx.session_result(&first_session, &["snapshot", "-i"])?;
        let first_ref = format!(
            "@{}",
            snapshot_ref(
                &text_of(&first_snapshot["content"]),
                "button \"Record input\""
            )?
        );
        let foreign_ref = ctx.session_error(&second_session, &["click", &first_ref])?;
        ctx.assert_eq("not_found", &foreign_ref["code"])?;
        let second_snapshot = ctx.session_result(&second_session, &["snapshot", "-i"])?;
        let second_ref = format!(
            "@{}",
            snapshot_ref(
                &text_of(&second_snapshot["content"]),
                "button \"Record input\""
            )?
        );

        ctx.pages.clear_input_events();
        let socket = ctx.socket_path();
        let (started, first_action, second_action) = std::thread::scope(|scope| {
            let first_action =
                scope.spawn(|| session_call(&socket, &first_session, &["click", &first_ref]));
            let started = ctx.pages.wait_for_input_event("first:start", INPUT_WAIT);
            if !started {
                return (started, joined(first_action), Ok(Value::Null));
            }
            let second_action =
                scope.spawn(|| session_call(&socket, &second_session, &["click", &second_ref]));
            (started, joined(first_action), joined(second_action))
        });
        ctx.assert_true(started, "")?;
        ctx.assert_eq(json!({"changed": false}), first_action?)?;
        ctx.assert_eq(json!({"changed": false}), second_action?)?;
        let mut events = ctx.pages.input_events();
        events.sort();
        ctx.assert_eq(
            ["first:end", "first:start", "second:end", "second:start"],
            events,
        )?;
        ctx.session_result(&first_session, &["wait", "--text", "clicks 1"])?;
        ctx.session_result(&second_session, &["wait", "--text", "clicks 1"])?;

        ctx.stop_broker()
    })
}

fn disconnected_action_is_completed_once_and_never_replayed(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let tab_id = text_of(
            &ctx.session_result(
                &session,
                &["tab", "new", &ctx.pages.input_sequence_url("disconnect")],
            )?["tab_id"],
        );
        ctx.session_result(&session, &["wait", "--text", "sequence ready"])?;
        let snapshot = ctx.session_result(&session, &["snapshot", "-i"])?;
        let button_ref = snapshot_ref(&text_of(&snapshot["content"]), "button \"Record input\"")?;
        let arguments = json!({"tab_id": tab_id, "ref": format!("@{button_ref}")});

        ctx.pages.clear_input_events();
        let socket = ctx.root.join("broker.sock");
        let mut disconnected = open_command_request(
            &socket,
            Some(&session),
            "disconnect-after-live-input",
            "page.click",
            arguments.clone(),
            REQUEST_TIMEOUT,
            false,
        )?;
        ctx.assert_eq("accepted", &receive_message(&mut disconnected)?["type"])?;
        ctx.assert_true(
            ctx.pages
                .wait_for_input_event("disconnect:start", INPUT_WAIT),
            "the client must disconnect only after visible input started",
        )?;
        drop(disconnected);

        let mut repeated = open_command_request(
            &socket,
            Some(&session),
            "disconnect-after-live-input",
            "page.click",
            arguments,
            REQUEST_TIMEOUT,
            false,
        )?;
        ctx.assert_eq("accepted", &receive_message(&mut repeated)?["type"])?;
        let terminal = receive_message(&mut repeated)?;
        drop(repeated);
        ctx.assert_eq("succeeded", &terminal["status"])?;
        ctx.assert_true(
            ctx.pages.wait_for_input_event("disconnect:end", INPUT_WAIT),
            "",
        )?;
        ctx.assert_eq(
            ["disconnect:start", "disconnect:end"],
            ctx.pages.input_events(),
        )?;
        ctx.assert_eq(
            "sequence ready\nRecord input\nclicks 1",
            Regex::new(r" \[@e\d+\]")?.sub(
                "",
                &text_of(&ctx.session_result(&session, &["read", "--tab", &tab_id])?["content"]),
            ),
        )?;

        ctx.stop_broker()
    })
}

fn disabled_addons_allow_repeated_local_navigation_and_tab_closure(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let tab_id = text_of(&ctx.session_result(&session, &["tab", "new"])?["tab_id"]);

        for (url, expected_text) in [
            (ctx.pages.index_url(), "index"),
            (ctx.pages.next_url(), "next"),
            (ctx.pages.index_url(), "index"),
        ] {
            ctx.session_result(&session, &["open", &url])?;
            ctx.assert_eq(
                json!({"url": url}),
                ctx.session_result(&session, &["get", "url"])?,
            )?;
            ctx.assert_contains(
                expected_text,
                &text_of(&ctx.session_result(&session, &["read"])?["content"]),
            )?;
        }

        ctx.session_result(&session, &["tab", "close", &tab_id])?;
        let tabs = ctx.session_result(&session, &["tab", "list"])?["tabs"].clone();
        ctx.assert_true(
            tabs.is_array(),
            &format!("{tabs} is not an instance of list"),
        )?;
        ctx.assert_eq(1, count(&tabs))?;
        let current = rows(&tabs).first().cloned().unwrap_or_default();
        ctx.assert_true(truthy(&current["current"]), "")?;
        ctx.assert_eq("about:blank", &current["url"])?;
        ctx.session_result(&session, &["open", &ctx.pages.next_url()])?;
        ctx.assert_eq("next", &ctx.session_result(&session, &["read"])?["content"])?;
        ctx.stop_broker()
    })
}
