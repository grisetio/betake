use serde_json::{Value, json};

use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_smoke",
    "LiveSmokeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_public_command_surface_on_the_live_browser",
            public_command_surface_on_the_live_browser,
        ),
        LiveCaseSpec::new(
            "test_public_observations_on_the_live_browser",
            public_observations_on_the_live_browser,
        ),
    ],
);

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn public_command_surface_on_the_live_browser(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(false, |ctx| ctx.assert_eq("stopped", ctx.browser_state()?))?;

    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let index_url = ctx.pages.index_url();
        let next_url = ctx.pages.next_url();
        let profile_state_url = ctx.pages.profile_state_url();

        let tab = ctx.session_result(&session, &["tab", "new", &index_url])?;
        let tab_id = text(&tab["tab_id"]);
        ctx.assert_true(tab_id.starts_with("tab-"), "")?;
        ctx.session_result(&session, &["wait", "--text", "child frame"])?;

        let rendered = ctx.session_result(&session, &["read"])?;
        ctx.assert_eq(
            "index\nbefore frame\n[frame 1]\nchild frame\n[/frame 1]\nafter frame\nnext [@e1]",
            &rendered["content"],
        )?;

        let url = ctx.session_result(&session, &["get", "url"])?;
        ctx.assert_eq(index_url.as_str(), &url["url"])?;
        let title = ctx.session_result(&session, &["get", "title"])?;
        ctx.assert_eq("Fixture Index", &title["title"])?;

        ctx.session_result(&session, &["open", &next_url])?;
        let url = ctx.session_result(&session, &["get", "url"])?;
        ctx.assert_eq(next_url.as_str(), &url["url"])?;

        ctx.session_result(&session, &["back"])?;
        let url = ctx.session_result(&session, &["get", "url"])?;
        ctx.assert_eq(index_url.as_str(), &url["url"])?;

        ctx.session_result(&session, &["forward"])?;
        let url = ctx.session_result(&session, &["get", "url"])?;
        ctx.assert_eq(next_url.as_str(), &url["url"])?;

        ctx.session_result(&session, &["reload"])?;
        let title = ctx.session_result(&session, &["get", "title"])?;
        ctx.assert_eq("Fixture Next", &title["title"])?;

        let listing = ctx.session_result(&session, &["tab", "list"])?;
        ctx.assert_true(truthy(&listing["tabs"]), "")?;

        ctx.session_result(&session, &["tab", "close", &tab_id])?;
        ctx.session_result(&session, &["open", &profile_state_url])?;
        ctx.session_result(&session, &["wait", "--text", "profile state seeded"])?;

        ctx.assert_eq("running", ctx.browser_state()?)?;

        ctx.stop_broker()?;
        ctx.assert_eq("stopped", ctx.browser_state()?)?;

        ctx.start_broker()?;
        ctx.session_result(&session, &["open", &profile_state_url])?;
        ctx.session_result(&session, &["wait", "--text", "profile state restored"])?;

        ctx.stop_broker()
    })
}

fn lines(lines: &[&str]) -> String {
    lines.join("\n")
}

fn public_observations_on_the_live_browser(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let rich_url = ctx.pages.rich_url();
        let next_url = ctx.pages.next_url();
        let markers_url = ctx.pages.markers_url();

        let tab = ctx.session_result(&session, &["tab", "new", &rich_url])?;
        let rich_tab = text(&tab["tab_id"]);
        let rich_header = format!("[tab={rich_tab} url=\"{rich_url}\"]");

        ctx.session_result(&session, &["wait", "--text", "frames ready", "--json"])?;

        let snapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        ctx.assert_eq(
            lines(&[
                &rich_header,
                "- document",
                "  - generic",
                "    - text \"frames ready\"",
                "  - navigation",
                "    - paragraph",
                "      - link \"Docs\" [ref=e1]",
                "    - paragraph",
                "      - link \"Home\" [ref=e2]",
                "  - heading \"Fixture Controls\" [ref=e3] [level=1]",
                "  - generic",
                "    - text \"Email\"",
                "    - textbox \"Email\" [ref=e4]",
                "  - generic",
                "    - text \"Password\"",
                "    - textbox \"Password\" [ref=e5]",
                "  - button \"Save\" [ref=e6]",
                "  - list",
                "    - listitem",
                "      - text \"first item\"",
                "    - listitem",
                "      - text \"second item\"",
                "  - article \"Profile\" [ref=e7]",
                "    - paragraph",
                "      - text \"Profile body text\"",
                "  - table",
                "    - rowgroup",
                "      - row",
                "        - cell \"R1C1\" [ref=e8]",
                "  [frame 1]",
                "    - button \"Child action\" [ref=e9]",
                "    - paragraph",
                "      - link \"Child link\" [ref=e10]",
                "  [/frame 1]",
                "  [frame 2]",
                "    [frame 3]",
                "    [/frame 3]",
                "  [/frame 2]",
            ]),
            &snapshot["content"],
        )?;
        ctx.assert_no_key("truncated", &snapshot)?;

        let interactive = ctx.session_result(&session, &["snapshot", "-i", "--json"])?;
        ctx.assert_eq(
            lines(&[
                &rich_header,
                "- link \"Docs\" [ref=e1]",
                "- link \"Home\" [ref=e2]",
                "- heading \"Fixture Controls\" [ref=e3] [level=1]",
                "- textbox \"Email\" [ref=e4]",
                "- textbox \"Password\" [ref=e5]",
                "- button \"Save\" [ref=e6]",
                "- article \"Profile\" [ref=e7]",
                "- cell \"R1C1\" [ref=e8]",
                "[frame 1]",
                "  - button \"Child action\" [ref=e9]",
                "  - link \"Child link\" [ref=e10]",
                "[/frame 1]",
                "[frame 2]",
                "  [frame 3]",
                "  [/frame 3]",
                "[/frame 2]",
            ]),
            &interactive["content"],
        )?;

        ctx.assert_eq(
            json!({}),
            ctx.session_result(&session, &["wait", "@e6", "--json"])?,
        )?;
        let error = ctx.session_error(
            &session,
            &["wait", "@e6", "--state", "hidden", "--timeout", "100ms"],
        )?;
        ctx.assert_eq("wait_timeout", &error["code"])?;

        ctx.assert_eq(
            json!({"value": "seeded@example.test"}),
            ctx.session_result(&session, &["get", "value", "@e4", "--json"])?,
        )?;
        ctx.assert_eq(
            json!({"value": "text"}),
            ctx.session_result(&session, &["get", "attribute", "@e4", "type", "--json"])?,
        )?;
        ctx.assert_eq(
            "not_found",
            &ctx.session_error(&session, &["get", "attribute", "@e4", "data-missing"])?["code"],
        )?;
        ctx.assert_eq(
            json!({"content": "Save"}),
            ctx.session_result(&session, &["get", "text", "@e6", "--json"])?,
        )?;

        let sensitive = ctx.session_error(&session, &["get", "value", "@e5", "--json"])?;
        ctx.assert_eq("sensitive_input", &sensitive["code"])?;

        let scoped = ctx.session_result(&session, &["snapshot", "@e6", "--json"])?;
        ctx.assert_eq(
            format!("{rich_header}\n- button \"Save\" [ref=e6]"),
            &scoped["content"],
        )?;

        let links = ctx.session_result(&session, &["find", "role", "link", "--json"])?;
        ctx.assert_eq(
            json!([
                {"ref": "@e1", "role": "link", "name": "Docs"},
                {"ref": "@e2", "role": "link", "name": "Home"},
                {"ref": "@e10", "role": "link", "name": "Child link"},
            ]),
            &links["matches"],
        )?;
        ctx.assert_eq(
            json!({"content": "Docs"}),
            ctx.session_result(&session, &["read", "@e1", "--json"])?,
        )?;
        let buttons = ctx.session_result(
            &session,
            &["find", "role", "button", "--name", "Save", "--json"],
        )?;
        ctx.assert_eq(
            json!([{"ref": "@e6", "role": "button", "name": "Save"}]),
            &buttons["matches"],
        )?;
        let labeled = ctx.session_result(&session, &["find", "label", "Email", "--json"])?;
        ctx.assert_eq(
            json!([{"ref": "@e4", "role": "textbox", "name": "Email"}]),
            &labeled["matches"],
        )?;
        let items = ctx.session_result(&session, &["find", "text", "first item", "--json"])?;
        ctx.assert_eq(
            json!([{"ref": "@e11", "role": "listitem", "name": null, "text": "first item"}]),
            &items["matches"],
        )?;
        ctx.assert_eq(
            json!({"content": "first item"}),
            ctx.session_result(&session, &["read", "@e11", "--json"])?,
        )?;

        ctx.assert_eq(
            json!({}),
            ctx.session_result(&session, &["wait", "--url", "*rich.html", "--json"])?,
        )?;
        ctx.assert_eq(
            "wait_timeout",
            &ctx.session_error(
                &session,
                &["wait", "--url", "*no-such-path*", "--timeout", "100ms"],
            )?["code"],
        )?;
        ctx.assert_eq(
            json!({}),
            ctx.session_result(&session, &["wait", "--text", "Fixture Controls"])?,
        )?;
        ctx.assert_eq(
            "wait_timeout",
            &ctx.session_error(
                &session,
                &["wait", "--text", "never-appears", "--timeout", "100ms"],
            )?["code"],
        )?;

        let read = ctx.session_result(&session, &["read"])?;
        ctx.assert_eq(
            "frames ready\nDocs [@e1]\nHome [@e2]\nFixture Controls\n\
             Email [@e4 textbox value \"seeded@example.test\"]\n\
             Password [@e5 textbox]\nSave [@e6]\n\
             first item\nsecond item\nProfile body text\nR1C1\n\
             [frame 1]\nChild action [@e9]\nChild link [@e10]\n[/frame 1]\n\
             [frame 2 unavailable]\n",
            &read["content"],
        )?;
        ctx.assert_not_contains("seeded-secret", &text(&read["content"]))?;

        ctx.session_result(&session, &["open", &next_url])?;
        ctx.assert_eq(
            "stale_ref",
            &ctx.session_error(&session, &["read", "@e11", "--json"])?["code"],
        )?;

        let tab = ctx.session_result(&session, &["tab", "new", &markers_url])?;
        let markers_tab = text(&tab["tab_id"]);
        let markers_header = format!("[tab={markers_tab} url=\"{markers_url}\"]");
        let before = ctx.session_result(&session, &["read", "--json"])?;
        ctx.assert_eq(json!({"content": "Marker Check\nstable"}), &before)?;
        let markers_snapshot = ctx.session_result(&session, &["snapshot", "--json"])?;
        ctx.assert_eq(
            lines(&[
                &markers_header,
                "- document",
                "  - heading \"Marker Check\" [ref=e12] [level=1]",
                "  - list",
                "    - listitem",
                "      - text \"stable\"",
            ]),
            &markers_snapshot["content"],
        )?;
        let markers_interactive = ctx.session_result(&session, &["snapshot", "-i", "--json"])?;
        ctx.assert_eq(
            format!("{markers_header}\n- heading \"Marker Check\" [ref=e12] [level=1]"),
            &markers_interactive["content"],
        )?;
        let found = ctx.session_result(&session, &["find", "text", "stable", "--json"])?;
        ctx.assert_eq(
            json!([{"ref": "@e13", "role": "listitem", "name": null, "text": "stable"}]),
            &found["matches"],
        )?;
        let by_role = ctx.session_result(
            &session,
            &["find", "role", "heading", "--name", "marker check"],
        )?;
        ctx.assert_eq(
            json!([{"ref": "@e12", "role": "heading", "name": "Marker Check"}]),
            &by_role["matches"],
        )?;
        let absent = ctx.session_error(&session, &["find", "text", "absent-text", "--json"])?;
        ctx.assert_eq(
            json!({"code": "not_found", "detail": "no matches"}),
            &absent,
        )?;
        ctx.assert_eq(&before, &ctx.session_result(&session, &["read", "--json"])?)?;

        ctx.assert_not_contains(
            "seeded-secret",
            &json!([snapshot, interactive, scoped, links, buttons, labeled]).to_string(),
        )?;

        ctx.stop_broker()
    })
}
