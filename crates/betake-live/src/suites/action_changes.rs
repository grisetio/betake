use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::slice2_helpers::{
    at_ref, content, field, first_with, items, pairs, text, write_fixture,
};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_action_changes",
    "LiveActionChangeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_navigating_click_reports_the_new_url_and_title",
            a_navigating_click_reports_the_new_url_and_title,
        ),
        LiveCaseSpec::new(
            "test_a_click_that_opens_a_dialog_reports_it_open",
            a_click_that_opens_a_dialog_reports_it_open,
        ),
        LiveCaseSpec::new(
            "test_a_click_reports_controls_it_revealed_with_usable_refs",
            a_click_reports_controls_it_revealed_with_usable_refs,
        ),
        LiveCaseSpec::new(
            "test_a_rerendered_element_is_found_again_and_clicked",
            a_rerendered_element_is_found_again_and_clicked,
        ),
        LiveCaseSpec::new(
            "test_an_ambiguous_rerender_fails_with_a_fresh_listing",
            an_ambiguous_rerender_fails_with_a_fresh_listing,
        ),
        LiveCaseSpec::new(
            "test_a_hover_reports_the_inserted_button_among_same_named_ones",
            a_hover_reports_the_inserted_button_among_same_named_ones,
        ),
        LiveCaseSpec::new(
            "test_a_hover_reports_a_toolbar_that_fades_in_over_the_tile",
            a_hover_reports_a_toolbar_that_fades_in_over_the_tile,
        ),
        LiveCaseSpec::new(
            "test_a_hover_waits_for_a_toolbar_that_starts_fading_in_late",
            a_hover_waits_for_a_toolbar_that_starts_fading_in_late,
        ),
        LiveCaseSpec::new(
            "test_a_hover_reports_a_shared_toolbar_moved_onto_the_tile",
            a_hover_reports_a_shared_toolbar_moved_onto_the_tile,
        ),
        LiveCaseSpec::new(
            "test_a_hover_reports_a_toolbar_remounted_on_the_next_tile",
            a_hover_reports_a_toolbar_remounted_on_the_next_tile,
        ),
        LiveCaseSpec::new(
            "test_a_listbox_closing_inside_a_dialog_keeps_the_dialog_refs",
            a_listbox_closing_inside_a_dialog_keeps_the_dialog_refs,
        ),
    ],
)
.shared_broker()
.weight(39.0);

const TILES: &str = r###"<html><head><title>Tiles</title><style>article{border:1px solid #888;margin:8px;padding:8px;width:300px}</style></head><body><article aria-label="Skills"><p>Skills</p></article><article aria-label="First question"><p>First question</p><button type="button">Edit widget</button></article><article aria-label="Second question"><p>Second question</p><button type="button">Edit widget</button></article><p id="status">tiles ready</p><script>const skills=document.querySelector('[aria-label=Skills]');skills.addEventListener('mouseenter',()=>{if(skills.querySelector('button'))return;const bar=document.createElement('div');bar.innerHTML='<button type=button>Remove from page</button><button type=button>Edit widget</button>';skills.append(bar);});document.addEventListener('click',(event)=>{const button=event.target.closest('button');if(!button||button.textContent!=='Edit widget')return;document.getElementById('status').textContent='editing '+button.closest('article').getAttribute('aria-label');});</script></body></html>"###;
const FADING_TOOLBARS: &str = r###"<html><head><meta charset="utf-8"><title>Fading</title><style>article{position:relative;border:1px solid #888;margin:48px 8px;padding:8px;width:300px;height:60px}.bar{position:absolute;left:0;top:-30px;display:flex;gap:4px}.bar{opacity:0;transition:opacity 150ms}article:hover .bar{opacity:1}[aria-label=Ask] .bar{transition-delay:400ms}</style></head><body><article aria-label="Intro"><p>Intro</p><div class="bar"><button type="button">Delete</button><button type="button">Bar (4×1)</button><button type="button">Edit widget</button></div></article><article aria-label="Quote"><p>Quote</p><div class="bar"><button type="button">Delete</button><button type="button">Bar (4×1)</button><button type="button">Edit widget</button></div></article><article aria-label="Ask"><p>Ask</p><div class="bar"><button type="button">Delete</button><button type="button">Bar (4×1)</button><button type="button">Edit widget</button></div></article><p id="status">tiles ready</p><script>document.addEventListener('click',(event)=>{const button=event.target.closest('button');if(!button||button.textContent!=='Edit widget')return;const tile=button.closest('article')||document.querySelector('[aria-label="'+button.parentElement.dataset.tile+'"]');document.getElementById('status').textContent='editing '+tile.getAttribute('aria-label');});</script></body></html>"###;
const SHARED_TOOLBAR: &str = r###"<html><head><title>Shared</title><style>article{position:relative;border:1px solid #888;margin:48px 8px;padding:8px;width:300px;height:60px}.bar{position:absolute;left:0;top:-30px;display:flex;gap:4px}#bar{display:none}</style></head><body><article aria-label="Toolkit"><p>Toolkit</p></article><article aria-label="Selected work"><p>Selected work</p></article><div id="bar" class="bar"><button type="button">Delete</button><button type="button">Edit widget</button></div><p id="status">tiles ready</p><script>const bar=document.getElementById('bar');for(const tile of document.querySelectorAll('article'))tile.addEventListener('mouseenter',()=>{const box=tile.getBoundingClientRect();bar.style.display='flex';bar.style.left=(box.left+scrollX)+'px';bar.style.top=(box.top+scrollY-30)+'px';bar.dataset.tile=tile.getAttribute('aria-label');});document.addEventListener('click',(event)=>{const button=event.target.closest('button');if(!button||button.textContent!=='Edit widget')return;const tile=button.closest('article')||document.querySelector('[aria-label="'+button.parentElement.dataset.tile+'"]');document.getElementById('status').textContent='editing '+tile.getAttribute('aria-label');});</script></body></html>"###;
const REMOUNTED_TOOLBAR: &str = r###"<html><head><meta charset="utf-8"><title>Remounted</title><style>article{position:relative;border:1px solid #888;margin:48px 8px;padding:8px;width:300px;height:60px}.bar{position:absolute;left:0;top:-30px;display:flex;gap:4px}</style></head><body><article aria-label="Toolkit" data-first="Delete"><p>Toolkit</p></article><article aria-label="Selected work" data-first="Remove from page"><p>Selected work</p></article><p id="status">tiles ready</p><script>for(const tile of document.querySelectorAll('article'))tile.addEventListener('mouseenter',()=>{for(const old of document.querySelectorAll('.bar'))old.remove();const bar=document.createElement('div');bar.className='bar';bar.innerHTML='<button type=button>'+tile.dataset.first+'</button><button type=button>Large (4×4)</button><button type=button>Edit widget</button>';tile.append(bar);});document.addEventListener('click',(event)=>{const button=event.target.closest('button');if(!button||button.textContent!=='Edit widget')return;const tile=button.closest('article')||document.querySelector('[aria-label="'+button.parentElement.dataset.tile+'"]');document.getElementById('status').textContent='editing '+tile.getAttribute('aria-label');});</script></body></html>"###;
const EXPERIENCE: &str = r###"<html><head><title>Experience</title><style>#portal{position:fixed;inset:0;background:rgba(0,0,0,.4);pointer-events:auto}#portal>div{position:fixed;left:20%;top:10%;background:#fff;padding:20px}#options{position:fixed;left:25%;top:60%;background:#fff;border:1px solid #888;pointer-events:auto}</style></head><body><div id="app"><button type="button" id="open">Edit experience</button><p id="status">editor ready</p></div><script>const app=document.getElementById('app');const status=document.getElementById('status');let portal=null;const hideOthers=(keep)=>{for(const child of document.body.children){if(child!==keep&&child.tagName!=='SCRIPT')child.setAttribute('aria-hidden','true');}};document.getElementById('open').addEventListener('click',()=>{portal=document.createElement('div');portal.id='portal';portal.innerHTML='<div role="dialog" aria-modal="true" aria-labelledby="title"><h2 id="title">Experience</h2><label>Title <input id="role"></label> <label>Company <input id="company"></label> <label id="kind-label">Employment type</label> <button type="button" role="combobox" aria-labelledby="kind-label" aria-expanded="false" id="kind">Full-time</button> <button type="button" id="cancel">Cancel</button> <button type="button" id="save">Save</button></div>';document.body.append(portal);hideOthers(portal);document.body.style.pointerEvents='none';const kind=document.getElementById('kind');kind.addEventListener('click',()=>{const options=document.createElement('div');options.id='options';options.setAttribute('role','listbox');options.innerHTML=['Full-time','Freelance','Contract'].map((name)=>'<div role="option" aria-selected="false">'+name+'</div>').join('');document.body.append(options);hideOthers(options);kind.setAttribute('aria-expanded','true');options.addEventListener('click',(event)=>{const option=event.target.closest('[role=option]');if(!option)return;kind.textContent=option.textContent;options.remove();portal.removeAttribute('aria-hidden');kind.setAttribute('aria-expanded','false');});});document.getElementById('save').addEventListener('click',()=>{status.textContent='saved '+document.getElementById('role').value+' at '+document.getElementById('company').value+' as '+kind.textContent;portal.remove();app.removeAttribute('aria-hidden');document.body.style.pointerEvents='';});});</script></body></html>"###;

fn open_fixture(
    ctx: &mut CaseContext<'_>,
    name: &str,
    source: &str,
    ready: &str,
) -> CaseOutcome<String> {
    let url = write_fixture(ctx, name, source)?;
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", ready])?;
    Ok(session)
}

fn open_page(ctx: &mut CaseContext<'_>) -> CaseOutcome<(String, BTreeMap<&'static str, String>)> {
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &ctx.pages.action_changes_url()])?;
    ctx.session_result(&session, &["wait", "--text", "changes ready"])?;
    let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
    let mut refs = BTreeMap::new();
    for (label, needle) in [
        ("next", "Go next"),
        ("delete", r#"button "Delete""#),
        ("reveal", r#"button "Reveal""#),
        ("rerender", r#"button "Rerender""#),
        ("apply", r#"button "Apply""#),
        ("split", r#"button "Split""#),
        ("share", r#"button "Share""#),
    ] {
        refs.insert(label, at_ref(&snapshot, needle)?);
    }
    Ok((session, refs))
}

fn named<'a>(refs: &'a BTreeMap<&'static str, String>, label: &str) -> CaseOutcome<&'a str> {
    refs.get(label)
        .map(String::as_str)
        .ok_or_else(|| CaseError::error("KeyError", label))
}

fn a_navigating_click_reports_the_new_url_and_title(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, refs) = open_page(ctx)?;

        let result = ctx.session_result(&session, &["click", named(&refs, "next")?])?;

        ctx.assert_eq(
            json!({
                "changed": true,
                "navigated": {"url": ctx.pages.next_url(), "title": "Fixture Next"},
            }),
            result,
        )?;
        ctx.stop_broker()
    })
}

fn a_click_that_opens_a_dialog_reports_it_open(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, refs) = open_page(ctx)?;

        let result = ctx.session_result(&session, &["click", named(&refs, "delete")?])?;

        ctx.assert_eq(
            json!({
                "changed": true,
                "dialog": {"kind": "confirm", "message": "Delete everything?"},
            }),
            result,
        )?;
        ctx.session_result(&session, &["dialog", "dismiss"])?;
        ctx.session_result(&session, &["wait", "--text", "kept"])?;
        ctx.stop_broker()
    })
}

fn a_click_reports_controls_it_revealed_with_usable_refs(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, refs) = open_page(ctx)?;

        let result = ctx.session_result(&session, &["click", named(&refs, "reveal")?])?;

        let appeared = &result["appeared"];
        ctx.assert_eq(true, &result["changed"])?;
        ctx.assert_eq(
            json!([["button", "Confirm"], ["button", "Dismiss"]]),
            pairs(appeared, "role", "name"),
        )?;
        let first = items(appeared)
            .first()
            .map(|row| text(&row["ref"]))
            .unwrap_or_default();
        ctx.session_result(&session, &["click", &first])?;
        ctx.session_result(&session, &["wait", "--text", "confirm"])?;
        ctx.stop_broker()
    })
}

fn a_rerendered_element_is_found_again_and_clicked(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, refs) = open_page(ctx)?;
        ctx.session_result(&session, &["click", named(&refs, "rerender")?])?;

        let result = ctx.session_result(&session, &["click", named(&refs, "apply")?])?;

        ctx.assert_eq(json!({"changed": false}), result)?;
        ctx.session_result(&session, &["wait", "--text", "applied"])?;
        ctx.stop_broker()
    })
}

fn an_ambiguous_rerender_fails_with_a_fresh_listing(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let (session, refs) = open_page(ctx)?;
        ctx.session_result(&session, &["click", named(&refs, "split")?])?;

        let error = ctx.session_error(&session, &["click", named(&refs, "share")?])?;

        ctx.assert_eq("stale_ref", &error["code"])?;
        ctx.assert_eq(
            2,
            text(&error["detail"]).matches(r#"button "Share""#).count(),
        )?;
        ctx.stop_broker()
    })
}

fn a_hover_reports_the_inserted_button_among_same_named_ones(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "tiles.html", TILES, "tiles ready")?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot"])?);
        let skills = at_ref(&snapshot, r#"article "Skills""#)?;

        let hovered = ctx.session_result(&session, &["hover", &skills])?;

        let appeared = &hovered["appeared"];
        ctx.assert_eq(
            json!([["button", "Remove from page"], ["button", "Edit widget"]]),
            pairs(appeared, "role", "name"),
        )?;
        let second = items(appeared)
            .get(1)
            .map(|row| text(&row["ref"]))
            .unwrap_or_default();
        ctx.session_result(&session, &["click", &second])?;
        ctx.session_result(&session, &["wait", "--text", "editing Skills"])?;
        ctx.stop_broker()
    })
}

fn hover_tile(ctx: &CaseContext<'_>, session: &str, name: &str) -> CaseOutcome<Value> {
    let snapshot = content(&ctx.session_result(session, &["snapshot"])?);
    let tile = at_ref(&snapshot, &format!("article \"{name}\""))?;
    ctx.session_result(session, &["hover", &tile])
}

fn edit_with(ctx: &CaseContext<'_>, session: &str, rows: &Value, name: &str) -> CaseOutcome {
    let edit = text(&first_with(rows, "name", "Edit widget")?["ref"]);
    ctx.session_result(session, &["click", &edit])?;
    ctx.session_result(session, &["wait", "--text", &format!("editing {name}")])?;
    Ok(())
}

fn a_hover_reports_a_toolbar_that_fades_in_over_the_tile(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "fading.html", FADING_TOOLBARS, "tiles ready")?;

        let hovered = hover_tile(ctx, &session, "Quote")?;

        let appeared = &hovered["appeared"];
        ctx.assert_eq(
            json!([
                ["button", "Delete"],
                ["button", "Bar (4×1)"],
                ["button", "Edit widget"]
            ]),
            pairs(appeared, "role", "name"),
        )?;
        edit_with(ctx, &session, appeared, "Quote")?;
        ctx.stop_broker()
    })
}

fn a_hover_waits_for_a_toolbar_that_starts_fading_in_late(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "fading.html", FADING_TOOLBARS, "tiles ready")?;

        let hovered = hover_tile(ctx, &session, "Ask")?;

        let appeared = &hovered["appeared"];
        ctx.assert_eq(
            json!(["Delete", "Bar (4×1)", "Edit widget"]),
            field(appeared, "name"),
        )?;
        ctx.assert_no_key("unobserved_near", &hovered)?;
        edit_with(ctx, &session, appeared, "Ask")?;
        ctx.stop_broker()
    })
}

fn a_hover_reports_a_shared_toolbar_moved_onto_the_tile(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "shared.html", SHARED_TOOLBAR, "tiles ready")?;
        let first = hover_tile(ctx, &session, "Toolkit")?;
        ctx.assert_eq(
            json!(["Delete", "Edit widget"]),
            field(&first["appeared"], "name"),
        )?;

        let snapshot = content(&ctx.session_result(&session, &["snapshot"])?);
        let tile = at_ref(&snapshot, r#"article "Selected work""#)?;
        let hovered = ctx.session_result(&session, &["hover", &tile])?;

        let moved = &hovered["moved"];
        ctx.assert_eq(
            json!([["button", "Delete", tile], ["button", "Edit widget", tile]]),
            Value::Array(
                items(moved)
                    .iter()
                    .map(|row| json!([row["role"], row["name"], row["onto"]]))
                    .collect(),
            ),
        )?;
        ctx.assert_no_key("appeared", &hovered)?;
        edit_with(ctx, &session, moved, "Selected work")?;
        ctx.stop_broker()
    })
}

fn a_hover_reports_a_toolbar_remounted_on_the_next_tile(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "remounted.html", REMOUNTED_TOOLBAR, "tiles ready")?;
        hover_tile(ctx, &session, "Toolkit")?;

        let hovered = hover_tile(ctx, &session, "Selected work")?;

        let appeared = &hovered["appeared"];
        ctx.assert_eq(
            json!(["Remove from page", "Large (4×4)", "Edit widget"]),
            field(appeared, "name"),
        )?;
        ctx.assert_eq(
            json!([["button", "Delete"]]),
            pairs(&hovered["disappeared"], "role", "name"),
        )?;
        edit_with(ctx, &session, appeared, "Selected work")?;
        ctx.stop_broker()
    })
}

fn a_listbox_closing_inside_a_dialog_keeps_the_dialog_refs(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_fixture(ctx, "experience.html", EXPERIENCE, "editor ready")?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        ctx.session_result(&session, &["click", &at_ref(&snapshot, "Edit experience")?])?;
        let snapshot = content(&ctx.session_result(&session, &["snapshot", "-i"])?);
        let title = at_ref(&snapshot, r#"textbox "Title""#)?;
        let company = at_ref(&snapshot, r#"textbox "Company""#)?;
        let kind = at_ref(&snapshot, r#"combobox "Employment type""#)?;
        let save = at_ref(&snapshot, r#"button "Save""#)?;

        let opened = ctx.session_result(&session, &["click", &kind])?;
        let options: BTreeMap<String, String> = items(&opened["appeared"])
            .iter()
            .map(|row| (text(&row["name"]), text(&row["ref"])))
            .collect();
        let freelance = options
            .get("Freelance")
            .ok_or_else(|| CaseError::error("KeyError", "Freelance"))?;
        let chosen = ctx.session_result(&session, &["click", freelance])?;

        let listbox = json!([
            ["listbox", null],
            ["option", "Full-time"],
            ["option", "Freelance"],
            ["option", "Contract"],
        ]);
        ctx.assert_eq(&listbox, pairs(&opened["appeared"], "role", "name"))?;
        ctx.assert_eq(&listbox, pairs(&chosen["disappeared"], "role", "name"))?;
        for report in [&opened, &chosen] {
            ctx.assert_no_key("modal_closed", report)?;
        }
        ctx.assert_no_key("disappeared", &opened)?;
        ctx.assert_no_key("appeared", &chosen)?;
        ctx.session_result(&session, &["fill", &title, "Designer"])?;
        ctx.session_result(&session, &["fill", &company, "Acme"])?;
        ctx.session_result(&session, &["find", "role", "heading"])?;
        ctx.session_result(&session, &["click", &save])?;
        ctx.session_result(
            &session,
            &["wait", "--text", "saved Designer at Acme as Freelance"],
        )?;
        ctx.stop_broker()
    })
}
