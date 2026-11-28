use serde_json::{Value, json};

use super::slice2_helpers::{Checks, integer, items, number, text, write_fixture};
use crate::harness::{LookedRef, looked_refs};
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec, Platform,
    Quarantine,
};

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_pointer",
    "LivePointerTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_a_click_lands_on_the_point_seen_in_the_refs_look",
            a_click_lands_on_the_point_seen_in_the_refs_look,
        ),
        LiveCaseSpec::new(
            "test_a_click_in_a_zoomed_region_lands_on_the_page_pixel_it_shows",
            a_click_in_a_zoomed_region_lands_on_the_page_pixel_it_shows,
        ),
        LiveCaseSpec::new(
            "test_a_point_click_says_when_it_drew_something_without_a_new_control",
            a_point_click_says_when_it_drew_something_without_a_new_control,
        ),
        LiveCaseSpec::new(
            "test_a_click_point_off_screen_on_a_ref_taller_than_the_viewport_is_refused",
            a_click_point_off_screen_on_a_ref_taller_than_the_viewport_is_refused,
        ),
        LiveCaseSpec::new(
            "test_a_drag_onto_another_tile_reorders_the_grid",
            a_drag_onto_another_tile_reorders_the_grid,
        ),
        LiveCaseSpec::new(
            "test_a_drag_without_a_ref_moves_between_points_of_the_pages_look",
            a_drag_without_a_ref_moves_between_points_of_the_pages_look,
        ),
        LiveCaseSpec::new(
            "test_drags_from_a_zoomed_page_look_move_and_report_image_pixels",
            drags_from_a_zoomed_page_look_move_and_report_image_pixels,
        ),
        LiveCaseSpec::new(
            "test_match_finds_the_dark_twin_of_a_light_shape",
            match_finds_the_dark_twin_of_a_light_shape,
        ),
        LiveCaseSpec::new(
            "test_loose_match_finds_turned_larger_recoloured_symbols_in_order",
            loose_match_finds_turned_larger_recoloured_symbols_in_order,
        ),
        LiveCaseSpec::new(
            "test_orient_ranks_the_turn_that_returns_a_round_part_to_its_picture",
            orient_ranks_the_turn_that_returns_a_round_part_to_its_picture,
        ),
        LiveCaseSpec::new(
            "test_a_held_step_and_two_looks_measure_how_far_a_dial_turned",
            a_held_step_and_two_looks_measure_how_far_a_dial_turned,
        ),
        LiveCaseSpec::new(
            "test_a_held_drag_keeps_the_button_down_until_it_is_released",
            a_held_drag_keeps_the_button_down_until_it_is_released,
        ),
        LiveCaseSpec::new(
            "test_a_held_step_says_how_to_correct_a_part_out_of_step_with_the_pointer",
            a_held_step_says_how_to_correct_a_part_out_of_step_with_the_pointer,
        ),
        LiveCaseSpec::new(
            "test_small_held_nudges_move_by_the_pixels_asked_and_say_so",
            small_held_nudges_move_by_the_pixels_asked_and_say_so,
        ),
        LiveCaseSpec::new(
            "test_closing_a_tab_whose_drag_holds_the_button_lets_go_of_it",
            closing_a_tab_whose_drag_holds_the_button_lets_go_of_it,
        ),
        LiveCaseSpec::new(
            "test_a_drag_from_an_empty_point_says_it_had_no_effect",
            a_drag_from_an_empty_point_says_it_had_no_effect,
        ),
        LiveCaseSpec::new(
            "test_a_drag_from_a_partly_visible_tile_moves_it_or_says_why_not",
            a_drag_from_a_partly_visible_tile_moves_it_or_says_why_not,
        ),
        LiveCaseSpec::new(
            "test_a_ref_drag_with_both_ends_in_view_moves_a_partly_visible_tile_in_place",
            a_ref_drag_with_both_ends_in_view_moves_a_partly_visible_tile_in_place,
        ),
        LiveCaseSpec::new(
            "test_a_drag_refused_after_scrolling_its_ref_into_view_says_so",
            a_drag_refused_after_scrolling_its_ref_into_view_says_so,
        )
        .quarantined(&[Quarantine {
            issue: 572,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_a_slider_drag_by_an_offset_sets_its_value",
            a_slider_drag_by_an_offset_sets_its_value,
        ),
        LiveCaseSpec::new(
            "test_escape_without_a_ref_reaches_the_page",
            escape_without_a_ref_reaches_the_page,
        ),
        LiveCaseSpec::new(
            "test_a_point_click_presses_whatever_is_on_top_there",
            a_point_click_presses_whatever_is_on_top_there,
        ),
        LiveCaseSpec::new(
            "test_a_drag_holds_long_enough_for_delay_activated_sorting",
            a_drag_holds_long_enough_for_delay_activated_sorting,
        ),
        LiveCaseSpec::new(
            "test_a_click_without_a_ref_lands_on_the_point_seen_in_the_pages_look",
            a_click_without_a_ref_lands_on_the_point_seen_in_the_pages_look,
        )
        .quarantined(&[Quarantine {
            issue: 572,
            platforms: &[Platform::Linux],
        }]),
        LiveCaseSpec::new(
            "test_reports_name_refs_that_moved_resized_or_scrolled_with_the_page",
            reports_name_refs_that_moved_resized_or_scrolled_with_the_page,
        ),
        LiveCaseSpec::new(
            "test_geometry_behind_a_held_dialog_is_reported_when_it_is_answered",
            geometry_behind_a_held_dialog_is_reported_when_it_is_answered,
        ),
    ],
)
.shared_broker()
.weight(107.0);

const WINDOW_WIDTH: i64 = 1440;

const CANVAS: &str = r###"<html><head><title>Canvas</title><style>body{margin:0}#board{position:absolute;left:40px;top:40px;width:400px;height:200px;cursor:pointer}</style></head><body><canvas id="board" width="400" height="200"></canvas><p id="status" style="position:absolute;top:260px">idle</p><script>const board=document.getElementById('board');const paint=board.getContext('2d');paint.fillStyle='#2a6';paint.fillRect(0,0,200,200);paint.fillStyle='#a26';paint.fillRect(200,0,200,200);board.addEventListener('click',(event)=>{document.getElementById('status').textContent=event.offsetX<200?'left side':'right side';});</script></body></html>"###;
const TALL_CANVAS: &str = r###"<html><head><title>Tall canvas</title><style>body{margin:0}#board{display:block;width:400px;height:3000px;cursor:pointer}</style></head><body><canvas id="board" width="400" height="3000"></canvas></body></html>"###;
const TILES: &str = r###"<html><head><title>Tiles</title><style>body{margin:0;font-family:sans-serif}#grid{display:flex;gap:12px;padding:20px}.tile{width:120px;height:80px;background:#9ad;cursor:grab;user-select:none;display:flex;align-items:center;justify-content:center}</style></head><body><div id="grid"><div class="tile" data-id="about">About</div><div class="tile" data-id="projects">Projects</div><div class="tile" data-id="contact">Contact</div></div><p id="order">about,projects,contact</p><script>const grid=document.getElementById('grid');let held=null;grid.addEventListener('pointerdown',(event)=>{held=event.target.closest('.tile');});document.addEventListener('pointerup',(event)=>{if(!held)return;const below=document.elementFromPoint(event.clientX,event.clientY);const over=below&&below.closest('.tile');if(over&&over!==held)grid.insertBefore(held,over);held=null;document.getElementById('order').textContent=[...grid.children].map((tile)=>tile.dataset.id).join(',');});</script></body></html>"###;
const SLIDER: &str = r###"<html><head><title>Slider</title></head><body style="margin:0"><label style="display:block;margin:20px">Volume <input id="volume" type="range" min="0" max="100" value="0" style="width:200px;margin:0;padding:0"></label></body></html>"###;
const MODAL: &str = r###"<html><head><title>Modal</title><style>#promo{position:fixed;inset:0;background:rgba(0,0,0,.5)}#promo[hidden]{display:none}</style></head><body><p id="status">open</p><div id="promo"><p>Sale!</p></div><script>document.addEventListener('keydown',(event)=>{if(event.key==='Escape'){document.getElementById('promo').hidden=true;document.getElementById('status').textContent='closed';}});</script></body></html>"###;
const LAYERED: &str = r###"<html><head><title>Layered</title><style>body{margin:0}#tile{position:absolute;left:20px;top:20px;width:300px;height:160px;background:#9ad;cursor:grab}#toolbar{position:absolute;left:220px;top:24px;display:flex;gap:4px}#toolbar span{display:block;width:24px;height:24px;background:#333;cursor:pointer}</style></head><body><div id="tile"></div><div id="toolbar"><span id="wide"></span><span id="tall"></span></div><p id="status" style="margin-top:200px">idle</p><script>document.getElementById('tall').addEventListener('click',()=>{document.getElementById('status').textContent='tall chosen';});</script></body></html>"###;
const UNMARKED: &str = r###"<html><head><title>Unmarked</title><style>body{margin:0;height:3000px}#upper,#lower{position:absolute;left:0;width:50vw;height:200px}#upper{top:0;background:#c84}#lower{top:300px;background:#48c}#status{position:fixed;right:20px;bottom:20px}</style></head><body><div id="upper"></div><div id="lower"></div><p id="status">idle</p><script>const status=document.getElementById('status');for(const id of ['upper','lower']){document.getElementById(id).addEventListener('click',()=>{status.textContent=id+' hit';});}</script></body></html>"###;
const GEOMETRY: &str = r###"<html><head><title>Geometry</title><style>body{margin:0;height:3000px;font-family:sans-serif}#tile{position:absolute;left:20px;top:20px;width:200px;height:100px;background:#9ad;cursor:grab}#tile.big{width:400px;height:200px}#tile.shifted{left:300px}#controls{position:absolute;left:20px;top:240px}#list{position:absolute;left:20px;top:300px;width:200px;height:120px;overflow:auto}#list button{display:block;width:180px;height:40px}#handle{position:absolute;left:500px;top:300px;width:80px;height:80px;background:#d9a;cursor:grab}</style></head><body><div id="tile"></div><div id="controls"><button id="grow" type="button">Grow</button><button id="shift" type="button">Shift</button><button type="button">Nothing</button><button id="roll" type="button">Roll</button><button id="ask" type="button">Ask</button></div><div id="list"><button type="button">Item 1</button><button type="button">Item 2</button><button type="button">Item 3</button><button type="button">Item 4</button><button type="button">Item 5</button><button type="button">Item 6</button></div><div id="handle"></div><script>const tile=document.getElementById('tile');document.getElementById('grow').addEventListener('click',()=>{tile.classList.toggle('big');});document.getElementById('shift').addEventListener('click',()=>{tile.classList.toggle('shifted');});document.getElementById('roll').addEventListener('click',()=>{document.getElementById('list').scrollTop=80;});document.getElementById('ask').addEventListener('click',()=>{tile.classList.toggle('shifted');window.scrollTo(0,200);confirm('Keep the move?');});const handle=document.getElementById('handle');let held=false;handle.addEventListener('pointerdown',()=>{held=true;});window.addEventListener('pointermove',()=>{if(held&&window.scrollY===0){window.scrollTo(0,330);}});window.addEventListener('pointerup',()=>{held=false;});</script></body></html>"###;
const SORTABLE: &str = r###"<html><head><title>Sortable</title><style>body{margin:0;font-family:sans-serif}#list{padding:20px}.item{width:240px;height:48px;margin:8px 0;background:#ddd;cursor:grab;user-select:none;touch-action:none}</style></head><body><div id="list"><div class="item" data-id="one">One</div><div class="item" data-id="two">Two</div><div class="item" data-id="three">Three</div></div><p id="order">one,two,three</p><script>const list=document.getElementById('list');let pending=null;let active=null;list.addEventListener('pointerdown',(event)=>{const item=event.target.closest('.item');if(!item)return;const x=event.clientX,y=event.clientY;pending={item,x,y,timer:setTimeout(()=>{active=item;item.setPointerCapture(event.pointerId);pending=null;},250)};});document.addEventListener('pointermove',(event)=>{if(pending&&Math.hypot(event.clientX-pending.x,event.clientY-pending.y)>5){clearTimeout(pending.timer);pending=null;}});document.addEventListener('pointerup',(event)=>{if(pending){clearTimeout(pending.timer);pending=null;}if(!active)return;const over=document.elementsFromPoint(event.clientX,event.clientY).map((node)=>node.closest&&node.closest('.item')).find((node)=>node&&node!==active);if(over)list.insertBefore(active,over);active=null;document.getElementById('order').textContent=[...list.children].map((node)=>node.dataset.id).join(',');});</script></body></html>"###;
const FREE: &str = r###"<html><head><title>Free</title><style>body{margin:0}#tile{position:absolute;left:300px;top:200px;width:160px;height:90px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const MARKER: &str = r###"<html><head><title>Marker</title><style>body{margin:0}#board{position:absolute;left:40px;top:40px;width:300px;height:200px;background:#9ad}.dot{position:absolute;width:16px;height:16px;margin:-8px 0 0 -8px;border-radius:8px;background:#d33}</style></head><body><div id="board"></div><script>const board=document.getElementById('board');board.addEventListener('click',(event)=>{const dot=document.createElement('div');dot.className='dot';dot.style.left=event.offsetX+'px';dot.style.top=event.offsetY+'px';board.appendChild(dot);});</script></body></html>"###;
const POINTS: &str = r###"<html><head><title>Points</title><style>body{margin:0;height:100vh;background:#eee}#status{position:absolute;left:600px;top:400px}</style></head><body><p id="status">idle</p><script>document.body.addEventListener('click',(event)=>{document.getElementById('status').textContent='at '+event.clientX+','+event.clientY;});</script></body></html>"###;
const HELD: &str = r###"<html><head><title>Free</title><style>body{margin:0}#tile{position:absolute;left:300px;top:200px;width:160px;height:90px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><p id="status">idle</p><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});tile.addEventListener('pointerdown',()=>{document.getElementById('status').textContent='pressed';});document.addEventListener('pointerup',(event)=>{held=null;document.getElementById('status').textContent='released at '+event.clientX+','+event.clientY;});</script></body></html>"###;
const TRACED: &str = r###"<html><head><title>Free</title><style>body{margin:0}#tile{position:absolute;left:300px;top:200px;width:160px;height:90px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><p id="press">idle</p><p id="status">idle</p><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});tile.addEventListener('pointerdown',(event)=>{document.getElementById('press').textContent='pressed at '+event.clientX+','+event.clientY;});document.addEventListener('pointerup',(event)=>{held=null;document.getElementById('status').textContent='released at '+event.clientX+','+event.clientY;});</script></body></html>"###;
const GEARED: &str = r###"<html><head><title>Geared</title><style>body{margin:0}#handle{position:absolute;left:300px;top:320px;width:80px;height:40px;background:#36c;cursor:grab;touch-action:none;user-select:none}#piece{position:absolute;left:300px;top:120px;width:60px;height:60px;background:#c63;cursor:pointer}</style></head><body><div id="piece"></div><div id="handle"></div><script>const handle=document.getElementById('handle');const piece=document.getElementById('piece');let held=null;handle.addEventListener('pointerdown',(event)=>{held={x:event.clientX,handle:handle.offsetLeft,piece:piece.offsetLeft};});document.addEventListener('pointermove',(event)=>{if(!held)return;const moved=event.clientX-held.x;handle.style.left=held.handle+moved+'px';piece.style.left=held.piece+moved*1.06+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const PARTLY: &str = r###"<html><head><title>Free</title><style>body{margin:0;height:2400px}#tile{position:absolute;left:300px;top:calc(100vh - 54px);width:160px;height:90px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const CENTRE_IN_VIEW: &str = r###"<html><head><title>Free</title><style>body{margin:0;height:2400px}#tile{position:absolute;left:300px;top:calc(100vh - 100px);width:160px;height:160px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const CENTRE_BELOW_VIEW: &str = r###"<html><head><title>Free</title><style>body{margin:0;height:2400px}#tile{position:absolute;left:300px;top:calc(100vh - 40px);width:160px;height:160px;background:#9ad;cursor:grab;touch-action:none;user-select:none}</style></head><body><div id="tile"></div><script>const tile=document.getElementById('tile');let held=null;tile.addEventListener('pointerdown',(event)=>{held={x:event.clientX,y:event.clientY,left:tile.offsetLeft,top:tile.offsetTop};});document.addEventListener('pointermove',(event)=>{if(!held)return;tile.style.left=held.left+event.clientX-held.x+'px';tile.style.top=held.top+event.clientY-held.y+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const SHAPES: &str = r###"<html><head><title>Shapes</title><style>body{margin:0}#field{position:absolute;left:0;top:0;width:800px;height:400px;background:repeating-linear-gradient(45deg,#7a9 0 14px,#596 14px 30px)}</style></head><body><svg id="field" width="800" height="400"><g fill="rgba(255,255,255,.6)" stroke="#fff" stroke-width="2"><rect x="40" y="150" width="60" height="60"/><circle cx="100" cy="180" r="14"/></g><g fill="rgba(0,0,0,.45)" stroke="#eee" stroke-width="2"><rect x="300" y="150" width="60" height="60"/><circle cx="330" cy="150" r="14"/><rect x="560" y="152" width="60" height="60"/><circle cx="620" cy="182" r="14"/></g></svg></body></html>"###;
const SYMBOLS: &str = r###"<html><head><title>Symbols</title><style>body{margin:0}svg{position:absolute;left:0;top:0}</style></head><body><svg width="800" height="480" font-family="sans-serif" font-weight="bold" text-anchor="middle" dominant-baseline="central"><rect width="800" height="360" fill="#596"/><g stroke="#7a9" stroke-width="14"><path d="M0 60 L800 300 M0 300 L800 20 M120 0 L640 360"/></g><text x="200" y="150" font-size="56" fill="#fd3" transform="rotate(30 200 150)">F</text><text x="380" y="110" font-size="56" fill="#fd3" transform="rotate(10 380 110)">K</text><text x="560" y="230" font-size="56" fill="#fd3" transform="rotate(-45 560 230)">4</text><rect y="400" width="200" height="70" fill="#fff"/><text x="60" y="435" font-size="32" fill="#36d">F</text><text x="130" y="435" font-size="32" fill="#36d">4</text></svg></body></html>"###;
const ROUND: &str = r###"<html><head><title>Round</title><style>body{margin:0}.scene{position:absolute;left:0;top:0;width:800px;height:480px;background:radial-gradient(circle at 30% 40%,#e33 0 60px,transparent 61px),radial-gradient(circle at 62% 38%,#3c6 0 70px,transparent 71px),linear-gradient(35deg,#224 0 30%,#fd3 30% 45%,#3af 45% 70%,#a5c 70%)}#disc{position:absolute;left:300px;top:140px;width:200px;height:200px;border-radius:50%;overflow:hidden;transform:rotate(40deg);box-shadow:0 0 0 4px #fff}#disc .scene{left:-300px;top:-140px}</style></head><body><div class="scene"></div><div id="disc"><div class="scene"></div></div></body></html>"###;
const DIAL: &str = r###"<html><head><title>Dial</title><style>body{margin:0}#disc{position:absolute;left:300px;top:120px;width:200px;height:200px;border-radius:50%;background:conic-gradient(#d33 0 40deg,#fd3 40deg 75deg,#3a6 75deg 160deg,#36d 160deg 230deg,#222 230deg 260deg,#eee 260deg)}#knob{position:absolute;left:300px;top:400px;width:40px;height:40px;background:#555;cursor:grab;touch-action:none}</style></head><body><div id="disc"></div><div id="knob"></div><script>const disc=document.getElementById('disc');const knob=document.getElementById('knob');let held=null;let angle=0;knob.addEventListener('pointerdown',(event)=>{held={x:event.clientX,angle:angle};});document.addEventListener('pointermove',(event)=>{if(!held)return;angle=held.angle+(event.clientX-held.x)/2;disc.style.transform='rotate('+angle+'deg)';knob.style.left=300+angle*2+'px';});document.addEventListener('pointerup',()=>{held=null;});</script></body></html>"###;
const BUTTONS: &str = r###"<html><head><title>Buttons</title><style>body{margin:0;height:100vh;background:#eee}</style></head><body><p id="status">idle</p><script>const seen=new Set();document.addEventListener('pointermove',(event)=>{seen.add(event.buttons);});document.addEventListener('pointerdown',()=>{document.getElementById('status').textContent='buttons '+JSON.stringify([...seen]);});</script></body></html>"###;

fn opened(ctx: &mut CaseContext<'_>, name: &str, source: &str) -> CaseOutcome<String> {
    let url = write_fixture(ctx, name, source)?;
    ctx.start_broker()?;
    let session = ctx.session_name("agent");
    ctx.session_result(&session, &["tab", "new", &url])?;
    Ok(session)
}

fn zoom_of(ctx: &CaseContext<'_>, session: &str, reference: &str) -> CaseOutcome<f64> {
    number(&ctx.session_result(session, &["look", reference])?["zoom"])
}

fn scaled(value: f64, zoom: f64) -> String {
    format!("{}", (value * zoom).round_ties_even())
}

fn point(x: i64, y: i64) -> String {
    format!("{x},{y}")
}

fn box_of(listed: &LookedRef) -> CaseOutcome<[i64; 4]> {
    match listed.r#box.as_slice() {
        [x, y, width, height] => Ok([*x, *y, *width, *height]),
        other => Err(CaseError::error(
            "ValueError",
            format!("a box of four numbers, not {other:?}"),
        )),
    }
}

fn centre(listed: &LookedRef) -> CaseOutcome<String> {
    let [x, y, width, height] = box_of(listed)?;
    Ok(point(x + width / 2, y + height / 2))
}

fn clickable(looked: &Value) -> CaseOutcome<LookedRef> {
    looked_refs(looked)?
        .into_iter()
        .find(|listed| listed.role == "clickable")
        .ok_or_else(|| CaseError::error("StopIteration", "no clickable ref in the look"))
}

fn clickables(looked: &Value) -> CaseOutcome<Vec<LookedRef>> {
    Ok(looked_refs(looked)?
        .into_iter()
        .filter(|listed| listed.role == "clickable")
        .collect())
}

fn listed_as(looked: &Value, reference: &str) -> CaseOutcome<LookedRef> {
    looked_refs(looked)?
        .into_iter()
        .find(|listed| listed.r#ref == reference)
        .ok_or_else(|| CaseError::error("StopIteration", format!("{reference} is not in the look")))
}

fn listed_name(listed: &LookedRef) -> String {
    listed.name.clone().unwrap_or_else(|| "None".to_owned())
}

fn named_ref(looked: &Value, name: &str) -> CaseOutcome<String> {
    looked_refs(looked)?
        .into_iter()
        .rev()
        .find(|listed| listed_name(listed) == name)
        .map(|listed| listed.r#ref)
        .ok_or_else(|| CaseError::error("KeyError", name))
}

fn moved_refs(report: &Value) -> Value {
    Value::Array(
        items(&report["moved"])
            .iter()
            .map(|row| row["ref"].clone())
            .collect(),
    )
}

fn first_moved_by(report: &Value, axis: usize) -> CaseOutcome<f64> {
    number(&report["moved"][0]["by"][axis])
}

fn a_click_lands_on_the_point_seen_in_the_refs_look(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "canvas.html", CANVAS)?;
        ctx.session_result(&session, &["look"])?;
        let scoped = ctx.session_result(&session, &["look", "@e1"])?;
        ctx.assert_eq(
            json!([640, 320]),
            json!([scoped["width"], scoped["height"]]),
        )?;

        ctx.session_result(&session, &["click", "@e1", "--at", "480,160"])?;
        ctx.session_result(&session, &["wait", "--text", "right side"])?;
        ctx.session_result(&session, &["click", "@e1", "--at", "64,160"])?;
        ctx.session_result(&session, &["wait", "--text", "left side"])?;
        ctx.assert_eq(
            "invalid_target",
            &ctx.session_error(&session, &["click", "@e1", "--at", "700,10"])?["code"],
        )
    })
}

fn a_click_in_a_zoomed_region_lands_on_the_page_pixel_it_shows(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "points.html", POINTS)?;
        let page = ctx.session_result(&session, &["look"])?;
        ctx.assert_eq(WINDOW_WIDTH * 8 / 9, &page["width"])?;

        let region = ctx.session_result(&session, &["look", "--region", "200,100,40,20"])?;
        ctx.assert_eq(
            json!([180, 92, 4, [200, 100, 40, 20], 4.5]),
            json!([
                region["width"],
                region["height"],
                region["zoom"],
                region["region"],
                region["enlarged"],
            ]),
        )?;
        ctx.session_result(&session, &["click", "--at", "12,8"])?;
        ctx.session_result(&session, &["wait", "--text", "at 228,114"])?;
        ctx.session_result(&session, &["click", "--at", "16,8"])?;
        ctx.session_result(&session, &["wait", "--text", "at 229,114"])?;

        let beside = ctx.session_result(&session, &["look", "--region", "190,100,40,20"])?;
        ctx.assert_eq(json!([189, 100, 41, 20]), &beside["region"])?;
        ctx.session_result(&session, &["click", "--at", "12,8"])?;
        ctx.session_result(&session, &["wait", "--text", "at 216,114"])?;

        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["click", "--at", "200,104"])?;
        ctx.session_result(&session, &["wait", "--text", "at 225,117"])?;
        Ok(())
    })
}

fn a_point_click_says_when_it_drew_something_without_a_new_control(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (drawn, blank) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "marker.html", MARKER)?;
        ctx.session_result(&session, &["look"])?;

        let drawn = ctx.session_result(&session, &["click", "--at", "150,120"])?;
        let blank = ctx.session_result(&session, &["click", "--at", "600,500"])?;
        Ok((drawn, blank))
    })?;

    ctx.assert_is(false, &drawn["changed"])?;
    ctx.assert_is(true, &drawn["drawn_at_point"])?;
    ctx.assert_is(false, &blank["drawn_at_point"])
}

fn a_click_point_off_screen_on_a_ref_taller_than_the_viewport_is_refused(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let refused = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "tall-canvas.html", TALL_CANVAS)?;
        ctx.session_result(&session, &["look"])?;
        let zoom = zoom_of(ctx, &session, "@e1")?;

        let at = format!("{},{}", scaled(200.0, zoom), scaled(2900.0, zoom));
        ctx.session_error(&session, &["click", "@e1", "--at", &at])
    })?;

    ctx.assert_eq("invalid_target", &refused["code"])?;
    ctx.assert_contains(
        "click point is outside the viewport",
        &text(&refused["detail"]),
    )
}

fn a_drag_onto_another_tile_reorders_the_grid(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "tiles.html", TILES)?;
        ctx.session_result(&session, &["look"])?;

        ctx.session_result(&session, &["drag", "@e3", "@e1"])?;

        ctx.session_result(&session, &["wait", "--text", "contact,about,projects"])?;
        Ok(())
    })
}

fn a_drag_without_a_ref_moves_between_points_of_the_pages_look(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "tiles.html", TILES)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let mut start = None;
        let mut end = None;
        for listed in looked_refs(&looked)? {
            match listed_name(&listed).as_str() {
                "Contact" => start = Some(centre(&listed)?),
                "About" => end = Some(centre(&listed)?),
                _ => {}
            }
        }
        let (Some(start), Some(end)) = (start, end) else {
            return Err(CaseError::error("KeyError", "Contact or About"));
        };

        ctx.session_result(&session, &["drag", "--from", &start, "--to", &end])?;

        ctx.session_result(&session, &["wait", "--text", "contact,about,projects"])?;
        Ok(())
    })
}

fn drags_from_a_zoomed_page_look_move_and_report_image_pixels(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (looked, tile, by_ref, placed, by_points) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "free.html", FREE)?;
        let looked = ctx.session_result(&session, &["look"])?;
        ctx.assert_true(
            looked["zoom"] != json!(1) && looked["zoom"] != json!(1.0),
            "",
        )?;
        let tile = clickable(&looked)?;

        let by_ref = ctx.session_result(&session, &["drag", &tile.r#ref, "--by", "200,120"])?;
        let relooked = ctx.session_result(&session, &["look"])?;
        let placed = box_of(&listed_as(&relooked, &tile.r#ref)?)?;
        let start = (placed[0] + placed[2] / 2, placed[1] + placed[3] / 2);
        let by_points = ctx.session_result(
            &session,
            &[
                "drag",
                "--from",
                &point(start.0, start.1),
                "--to",
                &point(start.0 - 150, start.1 - 60),
            ],
        )?;
        Ok((looked, tile, by_ref, placed, by_points))
    })?;
    let [x, y, width, height] = box_of(&tile)?;

    ctx.assert_almost((x + 200) as f64, placed[0] as f64, 1.0)?;
    ctx.assert_almost((y + 120) as f64, placed[1] as f64, 1.0)?;
    ctx.assert_eq([width, height], [placed[2], placed[3]])?;
    for (report, expected) in [(&by_ref, [200, 120]), (&by_points, [-150, -60])] {
        ctx.subtest(
            &format!("expected=({}, {})", expected[0], expected[1]),
            |ctx| {
                ctx.assert_eq(&looked["zoom"], &report["zoom"])?;
                ctx.assert_eq(json!([tile.r#ref]), moved_refs(report))?;
                let by = items(&report["moved"][0]["by"]);
                ctx.assert_eq(expected.len(), by.len())?;
                for (got, wanted) in by.iter().zip(expected) {
                    ctx.assert_almost(wanted as f64, number(got)?, 1.0)?;
                }
                Ok(())
            },
        );
    }
    Ok(())
}

fn match_finds_the_dark_twin_of_a_light_shape(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let matched = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "shapes.html", SHAPES)?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["match", "30,128,80,64"])
    })?;

    let matches = &matched["templates"][0]["matches"];
    let best = &matches[0]["box"];
    ctx.assert_almost(492.0, number(&best[0])?, 3.0)?;
    ctx.assert_almost(130.0, number(&best[1])?, 3.0)?;
    ctx.assert_greater(
        number(&matches[0]["score"])?,
        number(&matches[1]["score"])?,
        "",
    )
}

fn loose_match_finds_turned_larger_recoloured_symbols_in_order(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let matched = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "symbols.html", SYMBOLS)?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(
            &session,
            &[
                "match",
                "32,365,43,43",
                "94,365,43,43",
                "--in",
                "0,0,711,320",
                "--loose",
            ],
        )
    })?;

    ctx.assert_eq(json!([0, 0]), &matched["picks"])?;
    let templates = items(&matched["templates"]);
    let expected = [((178.0, 133.0), 30.0), ((498.0, 204.0), -45.0)];
    ctx.assert_eq(expected.len(), templates.len())?;
    for (template, ((x, y), clockwise)) in templates.iter().zip(expected) {
        let best = &template["matches"][0];
        let found = &best["box"];
        let (left, top, width, height) = (
            number(&found[0])?,
            number(&found[1])?,
            number(&found[2])?,
            number(&found[3])?,
        );
        ctx.assert_almost(x, left + width / 2.0, 6.0)?;
        ctx.assert_almost(y, top + height / 2.0, 6.0)?;
        ctx.assert_almost(clockwise, number(&best["turned"])?, 12.0)?;
    }
    Ok(())
}

fn orient_ranks_the_turn_that_returns_a_round_part_to_its_picture(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let found = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "round.html", ROUND)?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["orient", "267,124,178,178"])
    })?;

    let centre = &found["centre"];
    ctx.assert_almost(355.6, number(&centre[0])?, 2.0)?;
    ctx.assert_almost(213.3, number(&centre[1])?, 2.0)?;
    ctx.assert_almost(-40.0, number(&found["turns"][0]["turned"])?, 4.0)
}

fn a_held_step_and_two_looks_measure_how_far_a_dial_turned(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (stepped, measured) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "dial.html", DIAL)?;
        ctx.session_result(&session, &["look"])?;
        let stepped = ctx.session_result(
            &session,
            &[
                "drag",
                "--from",
                "284,373",
                "--by",
                "80,0",
                "--hold",
                "--measure",
                "268,108,176,176",
            ],
        )?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["drag", "--by", "-40,0", "--hold"])?;
        ctx.session_result(&session, &["look"])?;
        let measured = ctx.session_result(&session, &["measure", "268,108,176,176"])?;
        ctx.session_result(&session, &["drag", "--release"])?;
        Ok((stepped, measured))
    })?;

    let step = &stepped["measured"];
    ctx.assert_almost(45.0, number(&step["turned"])?, 2.0)?;
    ctx.assert_greater(number(&step["turn_score"])?, 0.8, "")?;
    ctx.assert_almost(-22.5, number(&measured["turned"])?, 2.0)
}

fn a_held_drag_keeps_the_button_down_until_it_is_released(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (tile, held, refused, nudged, released, placed) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "held.html", HELD)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let tile = clickable(&looked)?;
        let start = centre(&tile)?;

        let held = ctx.session_result(
            &session,
            &["drag", "--from", &start, "--by", "120,0", "--hold"],
        )?;
        ctx.session_result(&session, &["wait", "--text", "pressed"])?;
        let refused = ctx.session_error(&session, &["click", "--at", &start])?;
        let nudged = ctx.session_result(&session, &["drag", "--by", "-40,0", "--hold"])?;
        ctx.session_result(&session, &["wait", "--text", "pressed"])?;
        let released = ctx.session_result(&session, &["drag", "--release"])?;
        ctx.session_result(&session, &["wait", "--text", "released at"])?;
        let relooked = ctx.session_result(&session, &["look"])?;
        let placed = box_of(&listed_as(&relooked, &tile.r#ref)?)?;
        Ok((tile, held, refused, nudged, released, placed))
    })?;
    let [x, y, _width, _height] = box_of(&tile)?;

    ctx.assert_is(true, &held["holding"])?;
    ctx.assert_is(true, &nudged["holding"])?;
    ctx.assert_no_key("out_of_step", &held)?;
    ctx.assert_no_key("holding", &released)?;
    ctx.assert_no_key("released_out_of_step", &released)?;
    ctx.assert_is(true, &released["redrawn_on_release"])?;
    ctx.assert_eq("invalid_target", &refused["code"])?;
    ctx.assert_contains("drag --release", &text(&refused["detail"]))?;
    for (report, expected) in [(&held, 120.0), (&nudged, -40.0)] {
        ctx.assert_eq(json!([tile.r#ref]), moved_refs(report))?;
        ctx.assert_almost(expected, first_moved_by(report, 0)?, 1.0)?;
    }
    ctx.assert_almost((x + 80) as f64, placed[0] as f64, 1.0)?;
    ctx.assert_eq(y, placed[1])
}

fn a_held_step_says_how_to_correct_a_part_out_of_step_with_the_pointer(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (piece, lagged, corrected, placed, checked, unchecked) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "geared.html", GEARED)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let mut sorted = looked_refs(&looked)?;
        sorted.sort_by_key(|listed| listed.r#box.get(1).copied().unwrap_or(i64::MAX));
        let [piece, handle] = <[LookedRef; 2]>::try_from(sorted).map_err(|sorted| {
            CaseError::error(
                "ValueError",
                format!("expected two refs, not {}", sorted.len()),
            )
        })?;
        let start = centre(&handle)?;
        let held = ctx.session_result(
            &session,
            &["drag", "--from", &start, "--by", "120,0", "--hold"],
        )?;
        let lagged = held["out_of_step"].clone();
        let correction = &lagged[0]["correct_by"];
        let by = format!("{},{}", text(&correction[0]), text(&correction[1]));
        let corrected = ctx.session_result(&session, &["drag", "--by", &by, "--hold"])?;
        let relooked = ctx.session_result(&session, &["look"])?;
        let placed = box_of(&listed_as(&relooked, &piece.r#ref)?)?;
        let checked = ctx.session_result(&session, &["drag", "--release"])?;
        let last = ctx.session_result(&session, &["look"])?;
        let from = centre(&listed_as(&last, &handle.r#ref)?)?;
        ctx.session_result(
            &session,
            &["drag", "--from", &from, "--by", "-60,0", "--hold"],
        )?;
        let unchecked = ctx.session_result(&session, &["drag", "--release"])?;
        Ok((piece, lagged, corrected, placed, checked, unchecked))
    })?;
    let correction = &lagged[0]["correct_by"];

    ctx.assert_eq(
        json!([piece.r#ref]),
        Value::Array(
            items(&lagged)
                .iter()
                .map(|row| row["ref"].clone())
                .collect(),
        ),
    )?;
    ctx.assert_eq(json!([120, 0]), &lagged[0]["pointer"])?;
    ctx.assert_almost(1.06, number(&lagged[0]["times"])?, 0.01)?;
    ctx.assert_almost(127.0, number(&lagged[0]["by"][0])?, 1.0)?;
    ctx.assert_almost(-7.0, number(&correction[0])?, 1.0)?;
    ctx.assert_eq(0, &correction[1])?;
    ctx.assert_no_key("out_of_step", &corrected)?;
    ctx.assert_almost((box_of(&piece)?[0] + 120) as f64, placed[0] as f64, 1.0)?;
    ctx.assert_no_key("released_out_of_step", &checked)?;
    ctx.assert_eq(json!([piece.r#ref]), &unchecked["released_out_of_step"])
}

fn copysign_round(value: f64) -> f64 {
    value.abs().round_ties_even().copysign(value)
}

fn pressed_and_released(read: &str) -> Vec<(f64, f64)> {
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(rest) = read.get(index..) {
        if rest.is_empty() {
            break;
        }
        let after = ["pressed at ", "released at "]
            .iter()
            .find_map(|marker| rest.strip_prefix(marker));
        let parsed = after.and_then(|after| {
            let first: String = after
                .chars()
                .take_while(|character| character.is_ascii_digit() || *character == '.')
                .collect();
            let tail = after.get(first.len()..)?.strip_prefix(',')?;
            let second: String = tail
                .chars()
                .take_while(|character| character.is_ascii_digit() || *character == '.')
                .collect();
            let x = first.parse::<f64>().ok()?;
            let y = second.parse::<f64>().ok()?;
            let consumed = rest.len() - tail.len() + second.len();
            Some(((x, y), consumed))
        });
        match parsed {
            Some((pair, consumed)) => {
                found.push(pair);
                index += consumed;
            }
            None => index += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

fn small_held_nudges_move_by_the_pixels_asked_and_say_so(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    const STEPS: [(i64, i64); 6] = [(40, 0), (1, 0), (-1, 0), (3, 0), (0, 2), (4, 0)];
    let (looked, tile, nudges, read) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "traced.html", TRACED)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let tile = clickable(&looked)?;
        let start = centre(&tile)?;
        ctx.session_result(
            &session,
            &["drag", "--from", &start, "--by", "40,0", "--hold"],
        )?;
        ctx.session_result(&session, &["wait", "--text", "pressed at"])?;
        let mut nudges = Vec::new();
        for (dx, dy) in STEPS.iter().skip(1) {
            nudges
                .push(ctx.session_result(&session, &["drag", "--by", &point(*dx, *dy), "--hold"])?);
        }
        ctx.session_result(&session, &["drag", "--release"])?;
        ctx.session_result(&session, &["wait", "--text", "released at"])?;
        let read = ctx.session_result(&session, &["read"])?;
        Ok((looked, tile, nudges, read))
    })?;

    let scale = WINDOW_WIDTH as f64 / number(&looked["width"])?;
    let [pressed, released] = <[(f64, f64); 2]>::try_from(pressed_and_released(&read.to_string()))
        .map_err(|found| {
            CaseError::error(
                "ValueError",
                format!("expected two points, not {}", found.len()),
            )
        })?;
    let expected_x: f64 = STEPS
        .iter()
        .map(|(dx, _)| copysign_round(*dx as f64 * scale))
        .sum();
    let expected_y: f64 = STEPS
        .iter()
        .map(|(_, dy)| copysign_round(*dy as f64 * scale))
        .sum();
    ctx.assert_eq(
        json!([expected_x, expected_y]),
        json!([released.0 - pressed.0, released.1 - pressed.1]),
    )?;
    for ((dx, dy), report) in STEPS.iter().skip(1).zip(&nudges) {
        ctx.assert_no_key("no_effect", report)?;
        ctx.assert_eq_shown(
            json!([{"ref": tile.r#ref, "by": [dx, dy]}]),
            &report["moved"],
            report,
        )?;
    }
    Ok(())
}

fn closing_a_tab_whose_drag_holds_the_button_lets_go_of_it(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let held = ctx.with_broker(true, |ctx| {
        let session = ctx.session_name("agent");
        let held_url = write_fixture(ctx, "held.html", HELD)?;
        let holding_tab =
            text(&ctx.session_result(&session, &["tab", "new", &held_url])?["tab_id"]);
        let looked = ctx.session_result(&session, &["look"])?;
        let start = centre(&clickable(&looked)?)?;
        let held = ctx.session_result(
            &session,
            &["drag", "--from", &start, "--by", "80,0", "--hold"],
        )?;
        ctx.session_result(&session, &["wait", "--text", "pressed"])?;
        ctx.session_result(&session, &["tab", "close", &holding_tab])?;
        let buttons_url = write_fixture(ctx, "buttons.html", BUTTONS)?;
        ctx.session_result(&session, &["tab", "new", &buttons_url])?;
        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["click", "--at", "300,300"])?;
        ctx.session_result(&session, &["wait", "--text", "buttons [0]"])?;
        Ok(held)
    })?;

    ctx.assert_is(true, &held["holding"])
}

fn a_drag_from_an_empty_point_says_it_had_no_effect(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let (empty, plain) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "free.html", FREE)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let [x, y, width, _height] = box_of(&clickable(&looked)?)?;
        let from = point(x + width + 60, y);

        let empty = ctx.session_result(&session, &["drag", "--from", &from, "--by", "100,0"])?;
        let plain = ctx.cli(Some(&session), &["drag", "--from", &from, "--by", "100,0"])?;
        Ok((empty, plain))
    })?;

    ctx.assert_eq(json!({"changed": false, "no_effect": true}), empty)?;
    ctx.assert_eq_msg(0, plain.status, &plain.stderr)?;
    ctx.assert_eq("the gesture had no effect: nothing moved\n", plain.stdout)
}

fn a_drag_from_a_partly_visible_tile_moves_it_or_says_why_not(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (tile, by_point, reference, by_ref) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "partly.html", PARTLY)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let tile = clickable(&looked)?;
        let [x, _y, width, _height] = box_of(&tile)?;
        let from = point(x + width / 2, integer(&looked["height"])? - 4);
        let by_point =
            ctx.session_result(&session, &["drag", "--from", &from, "--by", "0,-200"])?;
        let again_url = write_fixture(ctx, "partly.html", PARTLY)?;
        ctx.session_result(&session, &["tab", "new", &again_url])?;
        let again = ctx.session_result(&session, &["look"])?;
        let reference = clickable(&again)?.r#ref;
        let by_ref = ctx.session_result(&session, &["drag", &reference, "--by", "0,-200"])?;
        Ok((tile, by_point, reference, by_ref))
    })?;

    ctx.assert_true(
        by_point.get("moved").is_some() || by_point["partly_in_view"] == json!(tile.r#ref),
        &by_point.to_string(),
    )?;
    ctx.assert_no_key("no_effect", &by_ref)?;
    ctx.assert_eq(json!([reference]), moved_refs(&by_ref))?;
    ctx.assert_almost(-200.0, first_moved_by(&by_ref, 1)?, 1.0)
}

fn a_ref_drag_with_both_ends_in_view_moves_a_partly_visible_tile_in_place(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (tile, dragged) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "centre-in-view.html", CENTRE_IN_VIEW)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let tile = clickable(&looked)?;
        let [_x, y, width, height] = box_of(&tile)?;
        ctx.assert_eq(&looked["height"], y + height)?;
        ctx.assert_less(height as f64, width as f64, "")?;

        let dragged = ctx.session_result(&session, &["drag", &tile.r#ref, "--by", "0,-300"])?;
        ctx.session_result(&session, &["click", "--at", "4,4"])?;
        Ok((tile, dragged))
    })?;

    ctx.assert_no_key("scrolled", &dragged)?;
    ctx.assert_eq(json!([tile.r#ref]), moved_refs(&dragged))?;
    ctx.assert_almost(-300.0, first_moved_by(&dragged, 1)?, 1.0)
}

fn scrolled_down_by(detail: &str) -> Option<i64> {
    let marker = "the page scrolled down ";
    let mut rest = detail;
    while let Some(at) = rest.find(marker) {
        let after = rest.get(at + marker.len()..).unwrap_or_default();
        let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
        if !digits.is_empty()
            && after
                .get(digits.len()..)
                .is_some_and(|tail| tail.starts_with(" px"))
        {
            return digits.parse().ok();
        }
        rest = rest.get(at + 1..).unwrap_or_default();
    }
    None
}

fn a_drag_refused_after_scrolling_its_ref_into_view_says_so(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (refused, stale_point) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "centre-below-view.html", CENTRE_BELOW_VIEW)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let tile = clickable(&looked)?;

        let by = format!("0,-{}", text(&looked["height"]));
        let refused = ctx.session_error(&session, &["drag", &tile.r#ref, "--by", &by])?;
        let stale_point = ctx.session_error(&session, &["click", "--at", "4,4"])?;
        Ok((refused, stale_point))
    })?;

    ctx.assert_eq("invalid_target", &refused["code"])?;
    let detail = text(&refused["detail"]);
    let Some(scrolled) = scrolled_down_by(&detail) else {
        return ctx.fail(refused.to_string());
    };
    ctx.assert_greater(scrolled as f64, 0.0, "")?;
    ctx.assert_contains(
        "points from the previous page image no longer apply",
        &detail,
    )?;
    ctx.assert_contains("run look again", &text(&stale_point["detail"]))
}

fn a_slider_drag_by_an_offset_sets_its_value(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "slider.html", SLIDER)?;
        ctx.session_result(&session, &["snapshot", "-i"])?;
        let zoom = zoom_of(ctx, &session, "@e1")?;

        let from = format!("{},{}", scaled(4.0, zoom), scaled(8.0, zoom));
        let by = format!("{},0", scaled(100.0, zoom));
        ctx.session_result(&session, &["drag", "@e1", "--from", &from, "--by", &by])?;

        let value = ctx.session_result(&session, &["get", "value", "@e1"])?;
        let set: i64 = text(&value["value"])
            .parse()
            .map_err(|error| CaseError::error("ValueError", error))?;
        ctx.assert_true((40..=60).contains(&set), &value.to_string())
    })
}

fn escape_without_a_ref_reaches_the_page(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "modal.html", MODAL)?;

        ctx.session_result(&session, &["press", "Escape"])?;

        ctx.session_result(&session, &["wait", "--text", "closed"])?;
        Ok(())
    })
}

fn a_point_click_presses_whatever_is_on_top_there(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "layered.html", LAYERED)?;
        ctx.session_result(&session, &["look"])?;
        let zoom = zoom_of(ctx, &session, "@e1")?;

        let at = format!("{},{}", scaled(240.0, zoom), scaled(16.0, zoom));
        ctx.session_result(&session, &["click", "@e1", "--at", &at])?;

        ctx.session_result(&session, &["wait", "--text", "tall chosen"])?;
        Ok(())
    })
}

fn a_drag_holds_long_enough_for_delay_activated_sorting(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "sortable.html", SORTABLE)?;
        ctx.session_result(&session, &["look"])?;

        ctx.session_result(&session, &["drag", "@e3", "@e1"])?;

        ctx.session_result(&session, &["wait", "--text", "three,one,two"])?;
        Ok(())
    })
}

fn a_click_without_a_ref_lands_on_the_point_seen_in_the_pages_look(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "unmarked.html", UNMARKED)?;
        ctx.assert_eq(
            "invalid_target",
            &ctx.session_error(&session, &["click", "--at", "20,20"])?["code"],
        )?;
        ctx.session_result(&session, &["look"])?;

        ctx.session_result(&session, &["click", "--at", "20,20"])?;
        ctx.session_result(&session, &["wait", "--text", "upper hit"])?;

        ctx.session_result(&session, &["scroll", "down", "300"])?;
        let scrolled = ctx.session_error(&session, &["click", "--at", "20,20"])?;
        ctx.assert_eq("invalid_target", &scrolled["code"])?;
        ctx.assert_contains("run look again", &text(&scrolled["detail"]))?;

        ctx.session_result(&session, &["look"])?;
        ctx.session_result(&session, &["click", "--at", "20,20"])?;
        ctx.session_result(&session, &["wait", "--text", "lower hit"])?;
        Ok(())
    })
}

fn reports_name_refs_that_moved_resized_or_scrolled_with_the_page(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (tile, item, resized, moved, unchanged, rolled, stale_point, dragged, scrolled_point) = ctx
        .with_broker(true, |ctx| {
            let session = opened(ctx, "geometry.html", GEOMETRY)?;
            let looked = ctx.session_result(&session, &["look"])?;
            let [tile, handle] =
                <[LookedRef; 2]>::try_from(clickables(&looked)?).map_err(|found| {
                    CaseError::error(
                        "ValueError",
                        format!("expected two clickable refs, not {}", found.len()),
                    )
                })?;

            let resized = ctx.session_result(&session, &["click", &named_ref(&looked, "Grow")?])?;
            let moved = ctx.session_result(&session, &["click", &named_ref(&looked, "Shift")?])?;
            let unchanged =
                ctx.session_result(&session, &["click", &named_ref(&looked, "Nothing")?])?;
            let rolled = ctx.session_result(&session, &["click", &named_ref(&looked, "Roll")?])?;
            let stale_point = ctx.session_error(&session, &["click", "--at", "40,40"])?;
            let relooked = ctx.session_result(&session, &["look"])?;
            let from = centre(&listed_as(&relooked, &handle.r#ref)?)?;
            let dragged =
                ctx.session_result(&session, &["drag", "--from", &from, "--by", "0,-60"])?;
            let scrolled_point = ctx.session_error(&session, &["click", "--at", "40,40"])?;
            Ok((
                tile.r#ref,
                named_ref(&looked, "Item 1")?,
                resized,
                moved,
                unchanged,
                rolled,
                stale_point,
                dragged,
                scrolled_point,
            ))
        })?;

    ctx.assert_eq(
        json!({
            "changed": true,
            "resized": [{"ref": tile, "from": [178, 89], "to": [356, 178]}],
            "zoom": 0.89,
        }),
        resized,
    )?;
    ctx.assert_eq(
        json!({"changed": true, "moved": [{"ref": tile, "by": [249, 0]}], "zoom": 0.89}),
        moved,
    )?;
    ctx.assert_eq(json!({"changed": false}), unchanged)?;
    ctx.assert_eq(
        json!({"changed": true, "scrolled_within": [{"ref": item, "by": [0, 80]}]}),
        rolled,
    )?;
    ctx.assert_eq(json!({"changed": true, "scrolled": [0, 330]}), dragged)?;
    for refused in [&stale_point, &scrolled_point] {
        ctx.assert_eq("invalid_target", &refused["code"])?;
        ctx.assert_contains("run look again", &text(&refused["detail"]))?;
    }
    Ok(())
}

fn geometry_behind_a_held_dialog_is_reported_when_it_is_answered(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let (tile, held, answered, refused) = ctx.with_broker(true, |ctx| {
        let session = opened(ctx, "geometry.html", GEOMETRY)?;
        let looked = ctx.session_result(&session, &["look"])?;
        let ask = named_ref(&looked, "Ask")?;
        let tile = clickable(&looked)?.r#ref;

        let held = ctx.session_result(&session, &["click", &ask])?;
        let answered = ctx.session_result(&session, &["dialog", "accept"])?;
        let refused = ctx.session_error(&session, &["click", "--at", "40,40"])?;
        Ok((tile, held, answered, refused))
    })?;

    ctx.assert_eq(
        json!({
            "changed": true,
            "dialog": {"kind": "confirm", "message": "Keep the move?"},
        }),
        held,
    )?;
    ctx.assert_eq(
        json!({
            "changed": true,
            "scrolled": [0, 200],
            "moved": [{"ref": tile, "by": [249, 0]}],
            "zoom": 0.89,
        }),
        answered,
    )?;
    ctx.assert_eq("invalid_target", &refused["code"])?;
    ctx.assert_contains("run look again", &text(&refused["detail"]))
}

#[cfg(test)]
mod tests {
    use super::{copysign_round, pressed_and_released, scrolled_down_by};

    #[test]
    fn pressed_and_released_points_are_read_in_order() {
        let read = r#"{"content":"pressed at 400.5,245\nreleased at 452,247"}"#;
        assert_eq!(
            vec![(400.5, 245.0), (452.0, 247.0)],
            pressed_and_released(read)
        );
        assert_eq!(
            Vec::<(f64, f64)>::new(),
            pressed_and_released("pressed at x,1")
        );
    }

    #[test]
    fn rounding_keeps_the_sign_and_rounds_halves_to_even() {
        assert!((copysign_round(-2.5) + 2.0).abs() < f64::EPSILON);
        assert!((copysign_round(3.5) - 4.0).abs() < f64::EPSILON);
        assert!((copysign_round(-0.4) - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn the_scrolled_distance_is_read_from_the_refusal() {
        assert_eq!(
            Some(48),
            scrolled_down_by("refused: the page scrolled down 48 px; run look again")
        );
        assert_eq!(None, scrolled_down_by("the page scrolled down far"));
    }
}
