use serde_json::{Value, json};

use super::slice1_helpers::{pages_url, rows, text_of, wrote};
use crate::registry::{
    CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform, Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_named_targets",
    "LiveNamedTargetTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_part_of_a_name_finds_what_holds_it_and_a_whole_name_only_itself",
            a_part_of_a_name_finds_what_holds_it_and_a_whole_name_only_itself,
        ),
        LiveCaseSpec::new(
            "test_an_action_by_role_and_name_reaches_the_one_match",
            an_action_by_role_and_name_reaches_the_one_match,
        ),
        LiveCaseSpec::new(
            "test_select_by_role_and_name_chooses_from_a_dropdown",
            select_by_role_and_name_chooses_from_a_dropdown,
        )
        .quarantined(&[Quarantine {
            issue: 573,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_an_action_by_role_and_name_on_several_matches_changes_nothing_and_lists_refs",
            an_action_by_role_and_name_on_several_matches_changes_nothing_and_lists_refs,
        ),
        LiveCaseSpec::new(
            "test_images_are_found_with_the_url_they_show",
            images_are_found_with_the_url_they_show,
        ),
    ],
);

fn opened(ctx: &mut CaseContext<'_>, name: &str, page: &str, ready: &str) -> CaseOutcome<String> {
    wrote(&ctx.root.join("fixture-pages").join(name), page)?;
    let url = pages_url(ctx, name);
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", ready])?;
    Ok(session)
}

fn found_names(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<Vec<Value>> {
    let found = ctx.session_result(session, &["find", "role", "button", "--name", name])?;
    Ok(rows(&found["matches"])
        .iter()
        .map(|row| row["name"].clone())
        .collect())
}

fn a_part_of_a_name_finds_what_holds_it_and_a_whole_name_only_itself(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "shop.html", SHOP, "shop ready")?;
        for (name, expected) in [
            ("ADD to  cart", vec!["Add to cart (3 left)"]),
            ("save", vec!["Save"]),
            ("save as", vec!["Save as draft", "Save as template"]),
            ("draft", vec!["Save as draft"]),
            ("MAẞE", vec!["MAẞE", "MASSE"]),
        ] {
            ctx.assert_eq(expected, found_names(ctx, &session, name)?)?;
        }
        let blank = ctx.cli(Some(&session), &["find", "role", "button", "--name", " "])?;
        ctx.assert_eq(2, blank.status)?;
        ctx.assert_contains("--name is blank", &blank.stderr)?;
        ctx.stop_broker()
    })
}

fn an_action_by_role_and_name_reaches_the_one_match(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "shop.html", SHOP, "shop ready")?;

        let clicked = ctx.session_result(
            &session,
            &["click", "--role", "button", "--name", "add to cart"],
        )?;
        ctx.assert_eq("Add to cart (3 left)", &clicked["matched"]["name"])?;
        ctx.session_result(&session, &["wait", "--text", "pressed cart"])?;

        let saved =
            ctx.session_result(&session, &["click", "--role", "button", "--name", "save"])?;
        ctx.assert_eq("Save", &saved["matched"]["name"])?;
        ctx.session_result(&session, &["wait", "--text", "pressed save"])?;

        for (action, value, role, name, whole) in [
            (
                "fill",
                "ada@example.com",
                "textbox",
                "email",
                "Email address (required)",
            ),
            (
                "select",
                "Evening",
                "listbox",
                "delivery",
                "Delivery time (2 left)",
            ),
        ] {
            sets_the_named_field(ctx, &session, [action, value, role, name], whole)?;
        }

        let missed = ctx.session_error(
            &session,
            &["click", "--role", "button", "--name", "Sav draft"],
        )?;
        ctx.assert_eq("not_found", &missed["code"])?;
        ctx.assert_contains("\"Save as draft\"", &text_of(&missed["detail"]))?;
        ctx.stop_broker()
    })
}

fn sets_the_named_field(
    ctx: &CaseContext<'_>,
    session: &str,
    [action, value, role, name]: [&str; 4],
    whole: &str,
) -> CaseOutcome {
    let acted = ctx.session_result(session, &[action, value, "--role", role, "--name", name])?;
    ctx.assert_eq(role, &acted["matched"]["role"])?;
    ctx.assert_eq(whole, &acted["matched"]["name"])?;
    let reference = text_of(&acted["matched"]["ref"]);
    let read = ctx.session_result(session, &["get", "value", &reference])?;
    ctx.assert_eq(value, &read["value"])
}

fn select_by_role_and_name_chooses_from_a_dropdown(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "shop.html", SHOP, "shop ready")?;
        sets_the_named_field(
            ctx,
            &session,
            ["select", "Large", "combobox", "shirt"],
            "Shirt size",
        )?;
        ctx.stop_broker()
    })
}

fn an_action_by_role_and_name_on_several_matches_changes_nothing_and_lists_refs(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "shop.html", SHOP, "shop ready")?;
        for arguments in [
            ["fill", "Ada", "--role", "textbox", "--name", "name"],
            ["select", "Large", "--role", "combobox", "--name", "size"],
        ] {
            let refused = ctx.session_error(&session, &arguments)?;
            ctx.assert_eq("invalid_target", &refused["code"])?;
            ctx.assert_contains(
                &format!("2 {} elements match", arguments[3]),
                &text_of(&refused["detail"]),
            )?;
        }
        let sharp =
            ctx.session_error(&session, &["click", "--role", "button", "--name", "MAẞE"])?;
        ctx.assert_eq("invalid_target", &sharp["code"])?;
        ctx.assert_contains(
            "2 button elements match --name \"MAẞE\"",
            &text_of(&sharp["detail"]),
        )?;
        let refused =
            ctx.session_error(&session, &["click", "--role", "button", "--name", "remove"])?;
        ctx.assert_eq("invalid_target", &refused["code"])?;
        let detail = text_of(&refused["detail"]);
        ctx.assert_contains("2 button elements match --name \"remove\"", &detail)?;
        ctx.assert_contains("Blue shirt", &detail)?;
        let read = ctx.session_result(&session, &["read"])?;
        let content = text_of(&read["content"]);
        ctx.assert_contains("shop ready", &content)?;
        ctx.assert_contains("changes: none", &content)?;

        let red = detail
            .split("; ")
            .find(|listed| listed.contains("Red shirt"))
            .and_then(|listed| listed.split(' ').next())
            .unwrap_or_default()
            .to_owned();
        ctx.session_result(&session, &["click", &red])?;
        ctx.session_result(&session, &["wait", "--text", "pressed red"])?;
        ctx.stop_broker()
    })
}

fn images_are_found_with_the_url_they_show(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "gallery.html", GALLERY, "gallery ready")?;
        let beside = |name: &str| pages_url(ctx, name);
        let expected = [
            ("Plain", json!(beside("plain.png?w=640&q=75"))),
            (
                "Signed",
                json!(beside("signed.png?X-Amz-Signature=[redacted]&w=2")),
            ),
            ("Responsive", json!(beside("large.png"))),
            ("Inline", json!("data:image/gif;base64,...")),
            ("Drawn", Value::Null),
            ("Linked", Value::Null),
        ];
        let found = ctx.session_result(&session, &["find", "role", "img", "--with-url"])?;
        ctx.assert_eq(
            expected
                .iter()
                .map(|(name, url)| json!([name, url]))
                .collect::<Vec<_>>(),
            rows(&found["matches"])
                .iter()
                .map(|row| json!([row["name"], row["url"]]))
                .collect::<Vec<_>>(),
        )?;
        let named = ctx.session_result(
            &session,
            &["find", "role", "img", "--name", "plai", "--with-url"],
        )?;
        ctx.assert_eq(1, rows(&named["matches"]).len())?;
        ctx.assert_eq(&expected[0].1, &named["matches"][0]["url"])?;
        ctx.stop_broker()
    })
}

const SHOP: &str = r#"<html><head><meta charset="utf-8"><title>Shop</title></head><body>
<p id="status">shop ready</p><p id="changes">changes: none</p>
<button type="button" data-says="cart">Add to cart (3 left)</button>
<button type="button" data-says="save">Save</button>
<button type="button" data-says="draft">Save as draft</button>
<button type="button" data-says="template">Save as template</button>
<button type="button" data-says="sharp">MAẞE</button>
<button type="button" data-says="ascii">MASSE</button>
<ul><li>Blue shirt <button type="button" data-says="blue">Remove</button></li>
<li>Red shirt <button type="button" data-says="red">Remove</button></li></ul>
<label>Email address (required) <input></label>
<label>Billing name <input></label><label>Shipping name <input></label>
<select size="3" aria-label="Delivery time (2 left)"><option>Morning</option><option>Noon</option><option>Evening</option></select>
<select aria-label="Shirt size"><option>Small</option><option>Large</option></select>
<select aria-label="Sock size"><option>Small</option><option>Large</option></select>
<script>
for (const button of document.querySelectorAll('button'))
  button.addEventListener('click', () => { document.getElementById('status').textContent = 'pressed ' + button.dataset.says; });
for (const field of document.querySelectorAll('input,select'))
  field.addEventListener('input', () => { document.getElementById('changes').textContent = 'changes: some'; });
</script></body></html>"#;

const GALLERY: &str = r#"<html><head><title>Gallery</title></head><body>
<p>gallery ready</p>
<img alt="Plain" width="20" height="20" src="plain.png?w=640&amp;q=75">
<img alt="Signed" width="20" height="20" src="signed.png?X-Amz-Signature=5f2c9e&amp;w=2#top">
<img alt="Responsive" width="20" height="20" src="small.png" srcset="large.png 1x">
<img alt="Inline" width="20" height="20" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7">
<svg role="img" aria-label="Drawn" width="20" height="20"><rect width="20" height="20"></rect></svg>
<a href="next.html" role="img" aria-label="Linked">Linked</a>
</body></html>"#;
