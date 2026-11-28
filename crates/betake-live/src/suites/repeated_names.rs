use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::slice1_helpers::{
    MoreChecks, Regex, first_ref, first_where, integer, pages_url, rows, text_of, wrote,
};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, shown,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_repeated_names",
    "LiveRepeatedNameTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_find_for_repeated_buttons_gives_each_line_its_row_text",
            a_find_for_repeated_buttons_gives_each_line_its_row_text,
        ),
        LiveCaseSpec::new(
            "test_repeated_buttons_without_row_text_are_told_apart_by_their_boxes",
            repeated_buttons_without_row_text_are_told_apart_by_their_boxes,
        ),
        LiveCaseSpec::new(
            "test_a_sheet_over_a_hidden_sheet_reports_its_save_and_cancel",
            a_sheet_over_a_hidden_sheet_reports_its_save_and_cancel,
        ),
        LiveCaseSpec::new(
            "test_a_sheet_over_a_rerendered_sheet_reports_its_save_and_cancel",
            a_sheet_over_a_rerendered_sheet_reports_its_save_and_cancel,
        ),
        LiveCaseSpec::new(
            "test_cancelling_a_sheet_over_a_list_sheet_returns_to_it_in_one_line",
            cancelling_a_sheet_over_a_list_sheet_returns_to_it_in_one_line,
        ),
        LiveCaseSpec::new(
            "test_a_control_added_beneath_a_cancelled_sheet_is_still_listed",
            a_control_added_beneath_a_cancelled_sheet_is_still_listed,
        ),
    ],
)
.weight(19.0)
.shared_broker();

fn open_page(
    ctx: &mut CaseContext<'_>,
    name: &str,
    html: &str,
    ready: &str,
) -> CaseOutcome<String> {
    wrote(&ctx.root.join("fixture-pages").join(name), html)?;
    let url = pages_url(ctx, name);
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    ctx.session_result(&session, &["wait", "--text", ready])?;
    Ok(session)
}

fn a_find_for_repeated_buttons_gives_each_line_its_row_text(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (edits, unique, headings, edit_rows) = ctx.with_broker(true, |ctx| {
        let session = open_page(ctx, "rows.html", ROWS, "roles ready")?;
        let edits = ctx.cli(
            Some(&session),
            &["find", "role", "button", "--name", "Edit"],
        )?;
        let unique = ctx.cli(
            Some(&session),
            &["find", "role", "button", "--name", "Add role"],
        )?;
        let headings = ctx.cli(Some(&session), &["find", "role", "heading"])?;
        let edit_rows =
            ctx.session_result(&session, &["find", "role", "button", "--name", "Edit"])?;
        ctx.stop_broker()?;
        Ok((edits, unique, headings, edit_rows))
    })?;

    ctx.assert_eq_msg(0, edits.status, &edits.stderr)?;
    let leading = Regex::new(r"^@e\d+")?;
    ctx.assert_eq(
        [
            "\tbutton\t\"Edit\"\tin \"Designer at Acme\"",
            "\tbutton\t\"Edit\"\tin \"Engineer at Globex\"",
            "\tbutton\t\"Edit\"\tin \"Writer at Initech\"",
        ],
        edits
            .stdout
            .lines()
            .map(|line| leading.sub("", line))
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_eq(
        [
            "Designer at Acme",
            "Engineer at Globex",
            "Writer at Initech",
        ],
        rows(&edit_rows["matches"])
            .iter()
            .map(|found| found["within"].clone())
            .collect::<Vec<_>>(),
    )?;
    ctx.assert_regex(&unique.stdout, r#"^@e\d+\tbutton\t"Add role"\n$"#)?;
    ctx.assert_regex(&headings.stdout, r#"^@e\d+\theading\t"Roles"\n$"#)
}

fn repeated_buttons_without_row_text_are_told_apart_by_their_boxes(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (bars, plain, look) = ctx.with_broker(true, |ctx| {
        let session = open_page(ctx, "tiles.html", TILES, "tiles ready")?;
        let bars =
            ctx.session_result(&session, &["find", "role", "button", "--name", "Bar (4×1)"])?;
        let plain = ctx.cli(
            Some(&session),
            &["find", "role", "button", "--name", "Bar (4×1)"],
        )?;
        let look = ctx.session_result(&session, &["look"])?;
        ctx.stop_broker()?;
        Ok((bars, plain, look))
    })?;

    let matches = rows(&bars["matches"]);
    let boxes: Vec<Value> = matches.iter().map(|found| found["box"].clone()).collect();
    ctx.assert_eq(2, boxes.len())?;
    ctx.assert_not_equal(boxes.first(), boxes.get(1))?;
    let looked: BTreeMap<String, Value> = rows(&look["refs"])
        .iter()
        .map(|row| (text_of(&row["ref"]), row["box"].clone()))
        .collect();
    for found in matches {
        ctx.assert_no_key("within", found)?;
        let reference = text_of(&found["ref"]);
        let Some(looked_box) = looked.get(&reference) else {
            return Err(CaseError::error("KeyError", shown(&reference)));
        };
        ctx.assert_eq(looked_box, &found["box"])?;
    }
    let lines: Vec<&str> = plain.stdout.lines().collect();
    if lines.len() != boxes.len() {
        return Err(CaseError::error(
            "ValueError",
            format!(
                "zip() arguments have lengths {} and {}",
                lines.len(),
                boxes.len()
            ),
        ));
    }
    for (line, corner) in lines.iter().zip(&boxes) {
        let corner: Vec<i64> = rows(corner)
            .iter()
            .map(integer)
            .collect::<CaseOutcome<_>>()?;
        let [x, y, width, height] = corner.as_slice() else {
            return Err(CaseError::error(
                "ValueError",
                format!("not a box: {corner:?}"),
            ));
        };
        ctx.assert_true(
            line.ends_with(&format!("\"Bar (4×1)\"\tat {x},{y} size {width}x{height}")),
            line,
        )?;
    }
    Ok(())
}

fn named(appeared: &[Value]) -> Vec<((Value, Value), Value)> {
    let mut named: Vec<((Value, Value), Value)> = Vec::new();
    for row in appeared.iter().filter(|row| row.get("among").is_none()) {
        let key = (row["role"].clone(), row["name"].clone());
        named.retain(|(known, _)| *known != key);
        named.push((key, row.clone()));
    }
    named
}

fn lookup<'n>(
    named: &'n [((Value, Value), Value)],
    role: &str,
    name: &str,
    message: &Value,
) -> CaseOutcome<&'n Value> {
    named
        .iter()
        .find(|((known_role, known_name), _)| known_role == role && known_name == name)
        .map(|(_, row)| row)
        .ok_or_else(|| {
            let keys: Vec<&(Value, Value)> = named.iter().map(|(key, _)| key).collect();
            CaseError::Failed(format!(
                "{} not found in {} : {message}",
                shown(&(role, name)),
                shown(&keys)
            ))
        })
}

fn check_nested_sheet(ctx: &mut CaseContext<'_>, beneath: &str) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_page(
            ctx,
            "sheets.html",
            &SHEETS.replace("__BENEATH__", beneath),
            "sheets ready",
        )?;
        let edit = ctx.session_result(
            &session,
            &["find", "role", "button", "--name", "Edit project"],
        )?;
        let opened = ctx.session_result(&session, &["click", &first_ref(&edit)])?;
        let appeared = opened.get("appeared").cloned().unwrap_or_else(|| json!([]));
        let named = named(rows(&appeared));
        lookup(&named, "dialog", "Project", &appeared)?;
        for name in ["Save", "Cancel"] {
            let row = lookup(&named, "button", name, &opened)?;
            ctx.assert_has_key("ref", row, &appeared.to_string())?;
        }
        let save = text_of(&lookup(&named, "button", "Save", &opened)?["ref"]);
        ctx.session_result(&session, &["click", &save])?;
        ctx.session_result(&session, &["wait", "--text", "project saved"])?;
        ctx.stop_broker()
    })
}

fn a_sheet_over_a_hidden_sheet_reports_its_save_and_cancel(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    check_nested_sheet(ctx, HIDDEN_BENEATH)
}

fn a_sheet_over_a_rerendered_sheet_reports_its_save_and_cancel(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    check_nested_sheet(ctx, RERENDERED_BENEATH)
}

fn cancel_nested_sheet(ctx: &mut CaseContext<'_>, beneath: &str) -> CaseOutcome<Value> {
    let cancelled = ctx.with_broker(true, |ctx| {
        let session = open_page(
            ctx,
            "sheets.html",
            &SHEETS.replace("__BENEATH__", &format!("{CANCELLED_BENEATH}{beneath}")),
            "sheets ready",
        )?;
        ctx.session_result(&session, &["snapshot", "-i"])?;
        let edit = ctx.session_result(
            &session,
            &["find", "role", "button", "--name", "Edit project"],
        )?;
        let opened = ctx.session_result(&session, &["click", &first_ref(&edit)])?;
        let cancel = first_where(rows(&opened["appeared"]), |row| {
            row.get("name") == Some(&json!("Cancel"))
        })?;
        let cancelled = ctx.session_result(&session, &["click", &text_of(&cancel["ref"])])?;
        ctx.session_result(&session, &["wait", "--text", "project cancelled"])?;
        ctx.stop_broker()?;
        Ok(cancelled)
    })?;
    ctx.assert_eq(
        json!({
            "role": "dialog",
            "name": "Project",
            "onto": {"role": "dialog", "name": "Projects"},
        }),
        &cancelled["modal_closed"],
    )?;
    ctx.assert_eq("Projects", &cancelled["modal"]["name"])?;
    ctx.assert_no_key("more_appeared", &cancelled)?;
    Ok(cancelled)
}

fn cancelling_a_sheet_over_a_list_sheet_returns_to_it_in_one_line(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let cancelled = cancel_nested_sheet(ctx, "")?;

    ctx.assert_no_key("appeared", &cancelled)
}

fn a_control_added_beneath_a_cancelled_sheet_is_still_listed(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let cancelled = cancel_nested_sheet(ctx, ADDED_BENEATH)?;

    ctx.assert_eq(
        [("button", "Archive")],
        rows(&cancelled["appeared"])
            .iter()
            .map(|row| (row["role"].clone(), row["name"].clone()))
            .collect::<Vec<_>>(),
    )
}

const ROWS: &str = r#"<html><head><title>Roles</title></head><body><h1>Roles</h1><ul><li><span>Designer at Acme</span> <button type="button">Edit</button></li><li><span>Engineer at Globex</span> <button type="button">Edit</button></li><li><span>Writer at Initech</span> <button type="button">Edit</button></li></ul><button type="button">Add role</button><p id="status">roles ready</p></body></html>"#;
const TILES: &str = r#"<html><head><meta charset="utf-8"><title>Tiles</title><style>.tile{display:inline-block;width:160px;height:80px;margin:10px}</style></head><body><div class="tile"><button type="button">Bar (4×1)</button></div><div class="tile"><button type="button">Bar (4×1)</button></div><p id="status">tiles ready</p></body></html>"#;
const SHEETS: &str = r#"<html><head><title>Sheets</title><style>.portal{position:fixed;inset:0;background:rgba(0,0,0,.3);pointer-events:auto}.portal>div{position:fixed;left:20%;top:10%;background:#fff;padding:20px}</style></head><body><div id="app"><h1>Editor</h1><p id="status">sheets ready</p></div><script>const app=document.getElementById('app');const status=document.getElementById('status');const projects=document.createElement('div');projects.className='portal';const list='<div role="dialog" aria-modal="true" aria-label="Projects"><p>Tidewater <button type="button" class="open">Edit project</button></p><p>Kelp <button type="button" class="open">Edit project</button></p><button type="button">Cancel</button> <button type="button">Save</button></div>';projects.innerHTML=list;document.body.append(projects);app.setAttribute('aria-hidden','true');document.body.style.pointerEvents='none';const open=()=>{const sheet=document.createElement('div');sheet.className='portal';sheet.innerHTML='<div role="dialog" aria-modal="true" aria-label="Project"><label>Title <input value="Tidewater"></label> <button type="button" id="cancel">Cancel</button> <button type="button" id="save">Save</button></div>';document.body.append(sheet);sheet.querySelector('#save').addEventListener('click',()=>{status.textContent='project saved';});__BENEATH__};const wire=()=>projects.querySelector('.open').addEventListener('click',open);wire();</script></body></html>"#;
const HIDDEN_BENEATH: &str = r#"projects.setAttribute('aria-hidden','true');"#;
const RERENDERED_BENEATH: &str = r#"projects.innerHTML=list;projects.setAttribute('inert','');"#;
const CANCELLED_BENEATH: &str = r#"projects.setAttribute('aria-hidden','true');sheet.querySelector('#cancel').addEventListener('click',()=>{sheet.remove();projects.removeAttribute('aria-hidden');status.textContent='project cancelled';});"#;
const ADDED_BENEATH: &str = r#"projects.firstChild.insertAdjacentHTML('beforeend','<button type="button">Archive</button>');"#;
