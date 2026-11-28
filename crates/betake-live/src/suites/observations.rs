use serde_json::{Value, json};

use super::slice1_helpers::{Regex, key, rows, text_of, truthy};
use crate::harness::snapshot_ref;
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_observations",
    "LiveObservationEdgeCaseTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_observation_edge_cases_on_the_live_browser",
            observation_edge_cases_on_the_live_browser,
        ),
        LiveCaseSpec::new(
            "test_repeated_observation_without_dom_mutation_is_stable",
            repeated_observation_without_dom_mutation_is_stable,
        ),
    ],
);

const MUTATION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn names(result: &Value) -> Vec<Value> {
    rows(&result["matches"])
        .iter()
        .map(|found| found["name"].clone())
        .collect()
}

fn observation_edge_cases_on_the_live_browser(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");

        let tab = ctx.session_result(&session, &["tab", "new", &ctx.pages.delayed_url()])?;
        ctx.assert_eq_msg(
            "tab",
            text_of(&tab["tab_id"]).chars().take(3).collect::<String>(),
            "the first tab must be created",
        )?;
        ctx.assert_eq(
            json!({}),
            ctx.session_result(&session, &["wait", "--text", "after"])?,
        )?;
        let delayed_read = ctx.session_result(&session, &["read"])?;
        ctx.assert_eq(json!({"content": "after"}), &delayed_read)?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.detach_url()])?;
        let detach_snapshot = ctx.session_result(&session, &["snapshot", "-i", "--json"])?;
        let detach_content = text_of(&detach_snapshot["content"]);
        let remove_ref = snapshot_ref(&detach_content, "button \"Remove me\"")?;
        let hide_ref = snapshot_ref(&detach_content, "button \"Hide me\"")?;
        ctx.pages.release("detach");
        ctx.session_result(&session, &["wait", "--text", "changed"])?;
        ctx.assert_eq(
            json!({}),
            ctx.session_result(
                &session,
                &["wait", &format!("@{hide_ref}"), "--state", "hidden"],
            )?,
        )?;
        let detached =
            ctx.session_error(&session, &["read", &format!("@{remove_ref}"), "--json"])?;
        ctx.assert_eq("stale_ref", &detached["code"])?;
        ctx.assert_not_contains("playwright", &detached.to_string().to_lowercase())?;

        ctx.session_result(&session, &["tab", "new", &ctx.pages.frame_order_url()])?;
        ctx.session_result(&session, &["wait", "--text", "Child link"])?;
        let ordered = ctx.session_result(
            &session,
            &["find", "role", "link", "--limit", "2", "--json"],
        )?;
        ctx.assert_eq(["Before", "Child link"], names(&ordered))?;
        ctx.assert_true(truthy(&ordered["has_more"]), "")?;

        let rich_url = ctx.pages.rich_url();
        let tab = ctx.session_result(&session, &["tab", "new", &rich_url])?;
        let rich_tab = text_of(&tab["tab_id"]);
        let rich_header = format!("[tab={rich_tab} url=\"{rich_url}\"]");
        ctx.session_result(&session, &["wait", "--text", "frames ready", "--json"])?;
        let text_found =
            ctx.session_result(&session, &["find", "text", "frames ready", "--json"])?;
        let text_matches = rows(&text_found["matches"]);
        ctx.assert_eq(1, text_matches.len())?;
        let text_match = text_matches.first().cloned().unwrap_or_default();
        ctx.assert_eq("generic", &text_match["role"])?;
        ctx.assert_true(
            key(&text_match, "name")?.is_null(),
            &format!("{} is not None", text_match["name"]),
        )?;
        ctx.assert_eq("frames ready", &text_match["text"])?;
        ctx.assert_eq(
            json!({"content": "frames ready"}),
            ctx.session_result(&session, &["read", &text_of(&text_match["ref"]), "--json"])?,
        )?;
        let links_without_urls =
            ctx.session_result(&session, &["find", "role", "link", "--json"])?;
        ctx.assert_true(truthy(&links_without_urls["matches"]), "")?;
        ctx.assert_true(
            rows(&links_without_urls["matches"])
                .iter()
                .all(|found| found.get("url").is_none()),
            "",
        )?;
        let snapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        snapshot_ref(&text_of(&snapshot["content"]), "button \"Save\"")?;
        ctx.session_result(&session, &["read", "--json"])?;
        let find = ctx.session_result(&session, &["find", "role", "button", "--json"])?;
        ctx.assert_eq(2, rows(&find["matches"]).len())?;
        let resnapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        let save_ref = snapshot_ref(&text_of(&resnapshot["content"]), "button \"Save\"")?;
        let scoped =
            ctx.session_result(&session, &["snapshot", &format!("@{save_ref}"), "--json"])?;
        ctx.assert_true(
            text_of(&scoped["content"])
                .starts_with(&format!("{rich_header}\n- button \"Save\" [ref=")),
            &text_of(&scoped["content"]),
        )?;

        let interactive = ctx.session_result(&session, &["snapshot", "-i", "--json"])?;
        let password_ref = snapshot_ref(&text_of(&interactive["content"]), "textbox \"Password\"")?;
        let sensitive = ctx.session_error(
            &session,
            &["get", "value", &format!("@{password_ref}"), "--json"],
        )?;
        ctx.assert_eq("sensitive_input", &sensitive["code"])?;
        let labeled = ctx.session_result(&session, &["find", "label", "Password", "--json"])?;
        ctx.assert_eq(1, rows(&labeled["matches"]).len())?;
        for observed in [&snapshot, &resnapshot, &interactive, &find, &labeled] {
            ctx.assert_not_contains("seeded-secret", &observed.to_string())?;
        }

        ctx.session_result(&session, &["open", &ctx.pages.next_url()])?;
        let error =
            ctx.session_error(&session, &["snapshot", &format!("@{save_ref}"), "--json"])?;
        ctx.assert_eq("stale_ref", &error["code"])?;

        let url_tab = ctx.session_result(&session, &["tab", "new", &ctx.pages.url_links_url()])?;
        let url_tab = text_of(&url_tab["tab_id"]);
        ctx.session_result(
            &session,
            &["wait", "--text", "Frame relative", "--tab", &url_tab],
        )?;
        let projected = ctx.session_result(
            &session,
            &["find", "role", "link", "--with-url", "--tab", &url_tab],
        )?;
        let projected_pairs = rows(&projected["matches"])
            .iter()
            .map(|found| Ok((found["name"].clone(), key(found, "url")?.clone())))
            .collect::<CaseOutcome<Vec<_>>>()?;
        ctx.assert_eq(
            [
                ("Top relative", Some(ctx.pages.next_url())),
                ("No destination", None),
                ("Frame relative", Some(ctx.pages.frame_target_url())),
            ],
            projected_pairs,
        )?;

        let replacement_tab =
            ctx.session_result(&session, &["tab", "new", &ctx.pages.replacement_url()])?;
        let replacement_tab_id = text_of(&replacement_tab["tab_id"]);
        let before = ctx.session_result(
            &session,
            &[
                "find",
                "role",
                "link",
                "--with-url",
                "--tab",
                &replacement_tab_id,
            ],
        )?;
        let before_match = rows(&before["matches"])
            .first()
            .cloned()
            .unwrap_or_default();
        ctx.assert_eq(ctx.pages.before_target_url(), &before_match["url"])?;
        let before_ref = text_of(&before_match["ref"]);
        ctx.pages.release("replacement");
        ctx.session_result(
            &session,
            &[
                "wait",
                "--text",
                "after replacement",
                "--tab",
                &replacement_tab_id,
            ],
        )?;
        let replaced_ref = ctx.session_error(
            &session,
            &["read", &before_ref, "--tab", &replacement_tab_id],
        )?;
        ctx.assert_eq("stale_ref", &replaced_ref["code"])?;
        let after = ctx.session_result(
            &session,
            &[
                "find",
                "role",
                "link",
                "--with-url",
                "--tab",
                &replacement_tab_id,
            ],
        )?;
        ctx.assert_eq(ctx.pages.after_target_url(), &after["matches"][0]["url"])?;

        ctx.stop_broker()
    })
}

fn repeated_observation_without_dom_mutation_is_stable(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        ctx.session_result(&session, &["tab", "new", &ctx.pages.rich_url()])?;
        ctx.session_result(&session, &["wait", "--text", "frames ready"])?;
        ctx.assert_true(
            ctx.pages
                .wait_for_mutation_event("observer-ready", MUTATION_WAIT),
            "fixture observer did not report readiness",
        )?;
        ctx.assert_eq(["observer-ready"], ctx.pages.mutation_events())?;
        ctx.pages.clear_mutation_events();

        let first_snapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        let first_find = ctx.session_result(&session, &["find", "role", "link", "--json"])?;
        let first_read = ctx.session_result(&session, &["read", "--json"])?;
        let second_snapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        let second_find = ctx.session_result(&session, &["find", "role", "link", "--json"])?;
        let second_read = ctx.session_result(&session, &["read", "--json"])?;

        let refs = Regex::new(r" \[ref=e\d+\]")?;
        let read_refs = Regex::new(r" \[@e\d+[^\]]*\]")?;
        let without_refs = |content: &Value| refs.sub("", &text_of(content));
        let without_read_refs = |content: &Value| read_refs.sub("", &text_of(content));
        let roles_and_names = |found: &Value| {
            rows(&found["matches"])
                .iter()
                .map(|found| (found["role"].clone(), found.get("name").cloned()))
                .collect::<Vec<_>>()
        };

        ctx.assert_eq(
            without_refs(&first_snapshot["content"]),
            without_refs(&second_snapshot["content"]),
        )?;
        ctx.assert_eq(roles_and_names(&first_find), roles_and_names(&second_find))?;
        ctx.assert_eq(
            without_read_refs(&first_read["content"]),
            without_read_refs(&second_read["content"]),
        )?;
        ctx.assert_eq(Vec::<String>::new(), ctx.pages.mutation_events())?;

        ctx.stop_broker()
    })
}
