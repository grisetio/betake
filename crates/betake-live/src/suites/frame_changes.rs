use serde_json::{Value, json};

use super::slice1_helpers::{first_where, fixture_url, integer, marker_ref, rows, text_of};
use crate::registry::{CaseContext, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_frame_changes",
    "LiveFrameChangeTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_control_a_navigated_frame_shows_keeps_its_ref",
            a_control_a_navigated_frame_shows_keeps_its_ref,
        ),
        LiveCaseSpec::new(
            "test_a_point_drag_on_a_slider_in_a_frame_is_not_called_ineffective",
            a_point_drag_on_a_slider_in_a_frame_is_not_called_ineffective,
        ),
        LiveCaseSpec::new(
            "test_a_drag_of_a_frame_slider_without_a_role_reports_it_moved",
            a_drag_of_a_frame_slider_without_a_role_reports_it_moved,
        ),
        LiveCaseSpec::new(
            "test_a_click_that_replaces_a_frames_controls_reports_it",
            a_click_that_replaces_a_frames_controls_reports_it,
        ),
        LiveCaseSpec::new(
            "test_the_page_cannot_see_the_navigation_watch",
            the_page_cannot_see_the_navigation_watch,
        ),
    ],
)
.weight(39.0)
.shared_broker();

fn open_gate(ctx: &mut CaseContext<'_>, frame: &str, ready: &str) -> CaseOutcome<String> {
    let frame_url = fixture_url(ctx, "frame.html", frame)?.replace("//127.0.0.1:", "//localhost:");
    let gate_url = fixture_url(
        ctx,
        "gate.html",
        format!(
            "<html><head><title>Gate</title></head><body style='margin:0'><h1>Gate</h1><button type=button>Outer</button><br><iframe width=\"480\" height=\"240\" src=\"{frame_url}\"></iframe></body></html>"
        ),
    )?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &gate_url])?;
    ctx.session_result(&session, &["wait", "--text", ready])?;
    Ok(session)
}

fn read_content(ctx: &CaseContext<'_>, session: &str) -> CaseOutcome<String> {
    Ok(text_of(&ctx.session_result(session, &["read"])?["content"]))
}

fn box_of(row: &Value) -> CaseOutcome<[i64; 4]> {
    let parts = rows(&row["box"]);
    let mut corner = [0_i64; 4];
    for (slot, part) in corner.iter_mut().zip(parts) {
        *slot = integer(part)?;
    }
    Ok(corner)
}

fn a_control_a_navigated_frame_shows_keeps_its_ref(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    fixture_url(ctx, "frame-done.html", DONE)?;
    ctx.with_broker(true, |ctx| {
        let session = open_gate(ctx, CHALLENGE, "Pick every tile")?;
        let content = read_content(ctx, &session)?;

        let report = ctx.session_result(&session, &["click", &marker_ref(&content, "Finish")?])?;

        let appeared = rows(&report["appeared"]);
        ctx.assert_eq(
            [("button", "Done")],
            appeared
                .iter()
                .map(|row| (row["role"].clone(), row["name"].clone()))
                .collect::<Vec<_>>(),
        )?;
        let done_ref = appeared
            .first()
            .map(|row| text_of(&row["ref"]))
            .unwrap_or_default();
        let read = read_content(ctx, &session)?;
        ctx.assert_eq(&done_ref, marker_ref(&read, "Done")?)?;
        let snapshot = text_of(&ctx.session_result(&session, &["snapshot", "-i"])?["content"]);
        ctx.assert_contains(
            &format!(
                "button \"Done\" [ref={}]",
                done_ref.strip_prefix('@').unwrap_or(&done_ref)
            ),
            &snapshot,
        )
    })
}

fn a_point_drag_on_a_slider_in_a_frame_is_not_called_ineffective(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_gate(ctx, RANGE, "volume 0")?;
        let looked = ctx.session_result(&session, &["look"])?;
        let slider = first_where(rows(&looked["refs"]), |row| row["role"] == "slider")?;
        let [x, y, _width, height] = box_of(slider)?;

        let report = ctx.session_result(
            &session,
            &[
                "drag",
                "--from",
                &format!("{},{}", x + 4, y + height.div_euclid(2)),
                "--by",
                "90,0",
            ],
        )?;

        ctx.assert_no_key("no_effect", &report)?;
        ctx.assert_not_contains(
            "volume 0",
            &ctx.session_result(&session, &["read"])?.to_string(),
        )
    })
}

fn a_drag_of_a_frame_slider_without_a_role_reports_it_moved(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_gate(ctx, KNOB, "slide to verify")?;
        let looked = ctx.session_result(&session, &["look"])?;
        let knob = first_where(rows(&looked["refs"]), |row| row["role"] == "clickable")?.clone();
        let [x, y, width, height] = box_of(&knob)?;

        let report = ctx.session_result(
            &session,
            &[
                "drag",
                "--from",
                &format!("{},{}", x + width.div_euclid(2), y + height.div_euclid(2)),
                "--by",
                "120,0",
            ],
        )?;

        ctx.assert_no_key("no_effect", &report)?;
        ctx.assert_eq(
            [knob["ref"].clone()],
            rows(&report["moved"])
                .iter()
                .map(|row| row["ref"].clone())
                .collect::<Vec<_>>(),
        )?;
        ctx.assert_contains(
            "slid to",
            &ctx.session_result(&session, &["read"])?.to_string(),
        )
    })
}

fn a_click_that_replaces_a_frames_controls_reports_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let replaced = json!({"changed": true, "replaced": [{"frame": 1, "controls": 6}]});
    let (redrawn, reloaded) = ctx.with_broker(true, |ctx| {
        let session = open_gate(ctx, CHALLENGE, "Pick every tile")?;
        let content = read_content(ctx, &session)?;

        let redrawn = ctx.session_result(&session, &["click", &marker_ref(&content, "Redraw")?])?;
        ctx.session_result(&session, &["wait", "--text", "redrawn tile"])?;
        let content = read_content(ctx, &session)?;
        let reloaded = ctx.session_result(
            &session,
            &["click", &marker_ref(&content, "Next challenge")?],
        )?;
        Ok((redrawn, reloaded))
    })?;

    ctx.assert_eq(&replaced, &redrawn)?;
    ctx.assert_eq(&replaced, &reloaded)
}

fn the_page_cannot_see_the_navigation_watch(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = open_gate(ctx, WATCHED, "waiting")?;
        let content = read_content(ctx, &session)?;

        ctx.session_result(&session, &["click", &marker_ref(&content, "Probe")?])?;
        ctx.session_result(&session, &["wait", "--text", "added:"])?;

        ctx.assert_contains("added: none", &read_content(ctx, &session)?)
    })
}

const CHALLENGE: &str = r#"<html><body><p id=prompt>Pick every tile</p><div id=tiles><button type=button>Tile 1</button><button type=button>Tile 2</button><button type=button>Tile 3</button><button type=button id=redraw>Redraw</button><button type=button id=next>Next challenge</button><button type=button id=finish>Finish</button></div><script>const tiles=document.getElementById('tiles');document.addEventListener('click',event=>{const id=event.target.id;if(id==='redraw'){tiles.innerHTML=tiles.innerHTML;document.getElementById('prompt').textContent='Pick every redrawn tile';}if(id==='next')location.href='frame.html?round=2';if(id==='finish')location.href='frame-done.html';});</script></body></html>"#;
const RANGE: &str = r#"<html><body style='margin:0'><label style='display:block;margin:20px'>Volume <input id=volume type=range min=0 max=100 value=0 style='width:200px;margin:0;padding:0'></label><p id=state>volume 0</p><script>const volume=document.getElementById('volume');volume.addEventListener('input',()=>{document.getElementById('state').textContent='volume '+volume.value;});</script></body></html>"#;
const KNOB: &str = r#"<html><head><style>body{margin:0}#track{position:relative;width:300px;height:40px;background:#ddd;margin:20px}#knob{position:absolute;left:0;top:0;width:40px;height:40px;background:#36c;cursor:pointer}</style></head><body><div id=track><div id=knob></div></div><p id=state>slide to verify</p><button type=button>Refresh</button><script>const knob=document.getElementById('knob');let from=null;knob.addEventListener('pointerdown',event=>{from=event.clientX-knob.offsetLeft;knob.setPointerCapture(event.pointerId);});knob.addEventListener('pointermove',event=>{if(from===null)return;knob.style.left=Math.max(0,Math.min(260,event.clientX-from))+'px';});knob.addEventListener('pointerup',()=>{from=null;document.getElementById('state').textContent='slid to '+knob.style.left;});</script></body></html>"#;
const DONE: &str = r#"<html><body><p>Verified</p><button type=button>Done</button></body></html>"#;
const WATCHED: &str = r#"<html><body><p id=state>waiting</p><button type=button>Probe</button><script>const before=new Set(Object.getOwnPropertyNames(window));document.querySelector('button').addEventListener('click',()=>setTimeout(()=>{const added=Object.getOwnPropertyNames(window).filter(name=>!before.has(name));document.getElementById('state').textContent='added: '+(added.join(' ')||'none');},50));</script></body></html>"#;
