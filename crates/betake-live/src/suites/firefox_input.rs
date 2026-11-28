use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use betake_adapter_protocol::types::{self, AdapterError};
use betake_adapter_protocol::{DeadlineMs, ElementTarget, TabId, ops};
use serde_json::{Value, json};

use super::slice4_helpers::{
    OPEN_AND_SAVE_PANEL_OWNER, WindowWatch, at, clipboard_config, clipboard_text, close_tab,
    code_of, create_tab, deadline, found, kind_of, locked, number, on_screen_windows,
    own_descendants, point, pump_for, raised, round_half_even, run_script, text, truthy,
};
use crate::adapter::{LiveAdapter, LiveAdapterError};
use crate::clock;
use crate::firefox_case::{Driver, adapter_for};
use crate::fixtures::{HttpServer, Response};
use crate::process_table::kill_browsers_launched_under;
use crate::registry::{
    CaseContext, CaseError, CaseOutcome, Engine, EngineScope, Lane, LiveCaseSpec, LiveSuiteSpec,
    Platform, Quarantine,
};

const POINTER_TESTS: &str = "tests.test_live_pointer.LivePointerTests";
const DOCTYPE: &str = "<!doctype html>";
const QUIRKS_PATH: &str = "/quirks";
const SHADOW_PATH: &str = "/shadow";
const PAGE: &str = concat!(
    r#"<!doctype html><title>input</title><style>body{margin:0;height:3000px}.at{position:absolute}"#,
    r#"</style><button id="click" class="at" style="left:60px;top:60px;width:160px;height:60px">"#,
    r#"Click</button><input id="fill" class="at" style="left:60px;top:160px" value="seed"><input id="type" class="at" style="left:60px;"#,
    r#"top:200px" value="ab"><input id="check" type="checkbox" class="at" style="left:300px;"#,
    r#"top:60px"><select id="choose" class="at" style="left:300px;top:120px"><option>Alpha</option>"#,
    r#"<option>Beta</option><option>Big Apple</option></select><div id="handle" class="at" draggable="true" style="left:60px;"#,
    r#"top:260px;width:80px;height:60px;background:#9ad"></div><div id="drop" class="at" style="left:240px;"#,
    r#"top:260px;width:120px;height:90px;background:#ddd"></div><div id="pane" class="at" style="left:420px;"#,
    r#"top:260px;width:200px;height:120px;overflow:auto"><div style="height:1200px">pane</div>"#,
    r#"</div><button id="far" class="at" style="left:60px;top:2200px">Far</button><button id="peek" class="at" style="left:700px;"#,
    r#"top:-12px;height:40px">Peek</button><input id="trap" class="at" style="left:60px;top:420px" onmousedown="event.preventDefault()">"#,
    r#"<label id="agree" class="at" style="left:300px;top:420px">Agree <input id="hidden-box" type="checkbox" style="opacity:0">"#,
    r#"</label><input id="file" type="file" class="at" style="left:60px;top:480px"><input id="file-two" type="file" class="at" style="left:60px;"#,
    r#"top:540px"><p id="words" class="at" style="left:300px;top:600px">quick brown</p><button id="confirm" class="at" style="left:700px;"#,
    r#"top:120px" onclick="confirm('sure?')">Confirm</button><form class="at" style="left:700px;"#,
    r#"top:200px" action="/"><input id="submit-field" name="landed"></form><input id="date" type="date" class="at" style="left:700px;"#,
    r#"top:300px"><button id="below-date" class="at" style="left:700px;top:340px;width:200px;"#,
    r#"height:40px">Below</button><button id="zoomed" class="at" style="left:600px;top:500px;"#,
    r#"width:40px;height:30px">Z</button><script>(()=>{const name=node=>node&&node.id?node.id:node&&node.nodeName?node.nodeName.toLowerCase():'window';"#,
    r#"let pending=[];let dispatched=0;const [cancel,cancelKey]=(new URLSearchParams(location.search).get('cancel')||'').split(':');"#,
    r#"if(cancel)window.addEventListener(cancel,event=>{if(!cancelKey||event.key===cancelKey)event.preventDefault();"#,
    r#"},true);const params=new URLSearchParams(location.search);if(params.get('busy'))window.addEventListener(params.get('busy'),"#,
    r#"()=>{const begun=performance.now();while(performance.now()-begun<30000){}},true);if(params.get('shift'))window.addEventListener('mousemove',"#,
    r#"()=>setTimeout(()=>{const moved=document.getElementById(params.get('shift'));moved.style.left='700px';"#,
    r#"moved.style.top='400px';},30),{once:true});if(params.get('swap'))window.addEventListener('mousemove',"#,
    r#"()=>setTimeout(()=>{const old=document.getElementById('click');const twin=old.cloneNode(true);"#,
    r#"if(params.get('swap')==='other')twin.textContent='Other';old.replaceWith(twin);},30),"#,
    r#"{once:true});const flush=()=>{const batch=pending;pending=[];fetch('/events',{method:'POST',"#,
    r#"body:JSON.stringify(batch)});};setInterval(()=>{if(pending.length)flush();},50);document.getElementById('handle').addEventListener('dragstart',"#,
    r#"event=>event.dataTransfer.setData('text/plain','handle'));document.getElementById('drop').addEventListener('dragover',"#,
    r#"event=>event.preventDefault());const placed=event=>event.screenX===undefined?null:Math.abs(event.screenX-event.clientX-window.mozInnerScreenX)<=1&&Math.abs(event.screenY-event.clientY-window.mozInnerScreenY)<=1;"#,
    r#"const record=event=>{const box=event.target.getBoundingClientRect?event.target.getBoundingClientRect():null;"#,
    r#"pending.push({seq:dispatched++,type:event.type,target:name(event.target),trusted:event.isTrusted,"#,
    r#"activated:navigator.userActivation.isActive,placed:placed(event),pointer:event.pointerType??null,"#,
    r#"buttons:event.buttons??null,pressure:event.pressure??null,key:event.key??null,code:event.code??null,"#,
    r#"inputType:event.inputType??null,data:event.data??null,time:event.timeStamp,clip:event.clipboardData?event.clipboardData.getData('text/plain'):null,"#,
    r#"clipTypes:event.clipboardData?[...event.clipboardData.types]:null,meta:event.metaKey??null,"#,
    r#"href:location.search,x:event.clientX??null,y:event.clientY??null,detail:event.detail??null,"#,
    r#"value:'value' in event.target?String(event.target.value):null,box:box&&[box.left,box.top,"#,
    r#"box.width,box.height],scroller:event.type==='wheel'?(event.target.closest('#pane')?'pane':'document'):event.type==='scroll'?(event.target===document?'document':name(event.target)):null,"#,
    r#"offset:event.type!=='scroll'?null:event.target===document?window.scrollY:event.target.scrollTop,"#,
    r#"delta:event.deltaY??null,stack:event.type==='pointerdown'||event.type==='keydown'?String(new Error().stack):null}"#,
    r#");};for(const type of ["pointerrawupdate", "pointermove", "mousemove", "pointerdown","#,
    r#" "pointerup", "mousedown", "mouseup", "click", "dblclick", "keydown", "keypress", "keyup","#,
    r#" "beforeinput", "input", "change", "compositionend", "focus", "wheel", "scroll", "dragstart","#,
    r#" "drop", "dragend", "copy", "cut", "paste", "cancel"])window.addEventListener(type,record,"#,
    r#"{capture:true,passive:true});})();</script>"#,
);
const SHADOW_PAGE: &str = concat!(
    r#"<!doctype html><title>shadow</title><div id="outer"></div><div id="nested"></div><div id="closed">"#,
    r#"</div><script>(()=>{const field=(root,value)=>{const input=document.createElement('input');"#,
    r#"input.value=value;root.append(input);return input;};field(document.getElementById('outer').attachShadow({"#,
    r#"mode:'open'}),'seed');const middle=document.createElement('div');document.getElementById('nested').attachShadow({"#,
    r#"mode:'open'}).append(middle);field(middle.attachShadow({mode:'open'}),'ab');const host=document.getElementById('closed');"#,
    r#"const kept=field(host.attachShadow({mode:'closed'}),'kept');kept.addEventListener('input',"#,
    r#"()=>{host.dataset.value=kept.value;});})();</script>"#,
);
const OUTER_FIELD: &str =
    r#"() => document.querySelector('#outer').shadowRoot.querySelector('input')"#;
const NESTED_FIELD: &str = r#"() => document.querySelector('#nested').shadowRoot.querySelector('div').shadowRoot.querySelector('input')"#;
const SHADOW_VALUES: &str = concat!(
    r#"() => [(() => document.querySelector('#outer').shadowRoot.querySelector('input'))().value,"#,
    r#" (() => document.querySelector('#nested').shadowRoot.querySelector('div').shadowRoot.querySelector('input'))().value,"#,
    r#" document.querySelector('#closed').dataset.value ?? null]"#,
);
const APPROACH_WINDOW_MS: f64 = 1000.0;
const APPROACH_MOVES: usize = 5;
const PARKED: &str = "#below-date";
const MIN_HOLD_MS: f64 = 40.0;
const CENTRE_TOLERANCE_PX: f64 = 1.0;
const SCROLL_ROUNDING_PX: f64 = 1.0;
const FOCUS_TO_TEXT_MS: f64 = 50.0;
const QUIET: Duration = Duration::from_millis(500);
const UNANSWERED_CHOOSER: Duration = Duration::from_secs(6);
const CHOOSER_TIMEOUT: Duration = Duration::from_secs(5);
const CHOOSER_POLL: Duration = Duration::from_millis(100);
const OPEN_CHOOSERS: &str =
    "() => [...document.querySelectorAll('input[type=file]:open')].map(i => i.id)";
const RECORD_TIMEOUT: Duration = Duration::from_secs(20);
const RECORD_POLL: Duration = Duration::from_millis(20);
const WEDGED_BUDGET_MS: i64 = 8_000;
const WEDGED_SLACK: Duration = Duration::from_secs(1);
const DIALOG_BUDGET_MS: i64 = 8_000;
const QUICK_FIND_KEYS: &[&str] = &["b", "Escape", "/", "q", "u", "Escape", "b"];
const PAGE_FOCUS_AND_SELECTION: &str = "() => [document.hasFocus(), String(getSelection())]";
const PRESSED: &[&str] = &["keydown", "keypress", "keyup"];
const TAKEN_BY_FIND: &[&str] = &["keydown", "keypress"];
const RELEASED: &[&str] = &["keydown", "keyup"];
const ZOOM_POLL: Duration = Duration::from_millis(100);
const ZOOM_TIMEOUT: Duration = Duration::from_secs(5);
const APP_UNITS_PER_CSS_PIXEL: f64 = 60.0;
const SITE_ZOOMS: &[f64] = &[1.1, 0.9];
const FULL_ZOOM_SETTING: &str = "browser.content.full-zoom";
const FIXTURE_HOST: &str = "127.0.0.1";
const OTHER_SITE_HOST: &str = "localhost";
const OPEN_SELECT: &str = "() => document.querySelector('#choose').matches(':open')";
const OPEN_DATE: &str = "() => document.querySelector('#date').matches(':open')";
const DATE_ICON_INSET_PX: f64 = 10.0;
const MACOS: bool = cfg!(target_os = "macos");
const EDITING_COMMAND: &str = if MACOS { "Meta" } else { "Control" };
const HISTORY_BACK_CHORD: &str = if MACOS {
    "Meta+ArrowLeft"
} else {
    "Alt+ArrowLeft"
};
const DOUBLE_CLICK_MS: f64 = 500.0;
const INVALID_TARGET: &str = "invalid_target";
const STALE_REF: &str = "stale_ref";
const DEADLINE_EXPIRED: &str = "deadline_expired";
const DOM_CONTENT_LOADED: types::LoadState = types::LoadState::Domcontentloaded;

fn quick_find_seen() -> Value {
    json!([
        ["b", PRESSED, [true, ""]],
        ["Escape", RELEASED, [true, ""]],
        ["/", TAKEN_BY_FIND, [false, ""]],
        ["q", TAKEN_BY_FIND, [false, "q"]],
        ["u", TAKEN_BY_FIND, [false, "u"]],
        ["Escape", RELEASED, [true, "u"]],
        ["b", TAKEN_BY_FIND, [false, "b"]],
    ])
}

fn refused_chords() -> Vec<String> {
    let mut chords: Vec<String> = "twlqv"
        .chars()
        .map(|key| format!("{EDITING_COMMAND}+{key}"))
        .collect();
    chords.push(HISTORY_BACK_CHORD.to_owned());
    chords.push(format!("{EDITING_COMMAND}+Shift+Delete"));
    chords.push("Shift+Escape".to_owned());
    chords.push("F6".to_owned());
    chords
}

const LINUX_573: &[Quarantine] = &[Quarantine {
    issue: 573,
    platforms: &[Platform::Linux],
}];
const LINUX_572: &[Quarantine] = &[Quarantine {
    issue: 572,
    platforms: &[Platform::Linux],
}];

pub const SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_input",
    "FirefoxInputLiveTests",
    EngineScope::Neutral,
    Lane::Parallel,
    &[
        LiveCaseSpec::new(
            "test_presses_approach_aim_off_centre_hold_and_carry_buttons",
            presses_approach_aim_off_centre_hold_and_carry_buttons,
        ),
        LiveCaseSpec::new(
            "test_check_and_uncheck_press_the_box",
            check_and_uncheck_press_the_box,
        ),
        LiveCaseSpec::new(
            "test_fill_and_type_reach_fields_inside_open_shadow_roots",
            fill_and_type_reach_fields_inside_open_shadow_roots,
        ),
        LiveCaseSpec::new(
            "test_a_closed_shadow_root_stays_out_of_reach",
            a_closed_shadow_root_stays_out_of_reach,
        ),
        LiveCaseSpec::new(
            "test_type_presses_the_field_then_keys_each_character_at_a_human_pace",
            type_presses_the_field_then_keys_each_character_at_a_human_pace,
        ),
        LiveCaseSpec::new(
            "test_select_chooses_from_the_open_dropdown_with_one_change",
            select_chooses_from_the_open_dropdown_with_one_change,
        )
        .quarantined(LINUX_573),
        LiveCaseSpec::new("test_scrolls_turn_the_wheel", scrolls_turn_the_wheel)
            .quarantined(LINUX_572),
        LiveCaseSpec::new(
            "test_a_quirks_mode_page_is_clicked_in_place_and_revealed_by_wheel",
            a_quirks_mode_page_is_clicked_in_place_and_revealed_by_wheel,
        )
        .quarantined(LINUX_572),
        LiveCaseSpec::new(
            "test_a_target_cut_off_by_the_document_edge_is_clicked_where_seen",
            a_target_cut_off_by_the_document_edge_is_clicked_where_seen,
        ),
        LiveCaseSpec::new(
            "test_pointer_positions_keep_half_pixels_at_two_device_pixels",
            pointer_positions_keep_half_pixels_at_two_device_pixels,
        ),
        LiveCaseSpec::new(
            "test_a_page_that_stops_answering_frees_input_and_the_clipboard",
            a_page_that_stops_answering_frees_input_and_the_clipboard,
        ),
        LiveCaseSpec::new(
            "test_a_click_that_opens_confirm_frees_input_for_the_next_session",
            a_click_that_opens_confirm_frees_input_for_the_next_session,
        ),
        LiveCaseSpec::new(
            "test_a_target_that_moves_during_the_glide_is_not_pressed",
            a_target_that_moves_during_the_glide_is_not_pressed,
        ),
        LiveCaseSpec::new(
            "test_a_target_replaced_by_its_twin_during_the_glide_is_pressed",
            a_target_replaced_by_its_twin_during_the_glide_is_pressed,
        ),
        LiveCaseSpec::new(
            "test_a_target_replaced_by_another_control_is_not_pressed",
            a_target_replaced_by_another_control_is_not_pressed,
        ),
        LiveCaseSpec::new(
            "test_a_return_that_submits_stops_the_rest_of_the_text",
            a_return_that_submits_stops_the_rest_of_the_text,
        ),
        LiveCaseSpec::new(
            "test_a_press_that_does_not_focus_the_field_sends_no_keys",
            a_press_that_does_not_focus_the_field_sends_no_keys,
        ),
        LiveCaseSpec::new(
            "test_presses_land_on_target_at_site_zoom",
            presses_land_on_target_at_site_zoom,
        ),
        LiveCaseSpec::new(
            "test_browser_shortcuts_are_refused_before_any_key",
            browser_shortcuts_are_refused_before_any_key,
        ),
        LiveCaseSpec::new(
            "test_a_hidden_checkbox_is_pressed_through_its_label",
            a_hidden_checkbox_is_pressed_through_its_label,
        ),
        LiveCaseSpec::new(
            "test_quick_presses_on_one_spot_stay_single_clicks",
            quick_presses_on_one_spot_stay_single_clicks,
        ),
        LiveCaseSpec::new(
            "test_the_pointer_never_moves_in_place",
            the_pointer_never_moves_in_place,
        ),
        LiveCaseSpec::new(
            "test_an_open_dropdown_takes_the_approach_and_closes_at_the_press",
            an_open_dropdown_takes_the_approach_and_closes_at_the_press,
        )
        .quarantined(LINUX_573),
        LiveCaseSpec::new(
            "test_an_open_date_panel_closes_before_a_press_beneath_it",
            an_open_date_panel_closes_before_a_press_beneath_it,
        ),
        LiveCaseSpec::new(
            "test_a_slash_opens_quick_find_which_then_takes_each_letter",
            a_slash_opens_quick_find_which_then_takes_each_letter,
        ),
    ],
)
.clipboard()
.shared_driver()
.weight(184.0);

pub const WINDOW_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_input",
    "FirefoxInputWindowTests",
    EngineScope::Neutral,
    Lane::Serial {
        reason: "watches host on-screen windows",
    },
    &[LiveCaseSpec::new(
        "test_a_file_chooser_stays_open_unanswered_without_a_panel",
        a_file_chooser_stays_open_unanswered_without_a_panel,
    )],
);

pub const DRAG_SUITE: LiveSuiteSpec = LiveSuiteSpec::new(
    "tests.test_live_firefox_input",
    "FirefoxDragLiveTests",
    EngineScope::Specific {
        engines: &[Engine::FirefoxPatched],
        covered_by: POINTER_TESTS,
    },
    Lane::Parallel,
    &[LiveCaseSpec::new(
        "test_drag_carries_a_drag_session_to_the_drop_target",
        drag_carries_a_drag_session_to_the_drop_target,
    )
    .quarantined(&[Quarantine {
        issue: 574,
        platforms: &[Platform::Linux],
    }])],
);

type Event = Value;

fn page_for(target: &str) -> String {
    match target {
        QUIRKS_PATH => PAGE.strip_prefix(DOCTYPE).unwrap_or(PAGE).to_owned(),
        SHADOW_PATH => SHADOW_PAGE.to_owned(),
        _ => PAGE.to_owned(),
    }
}

struct RecordingServer {
    server: HttpServer,
    events: Arc<Mutex<Vec<Event>>>,
}

impl RecordingServer {
    fn start() -> CaseOutcome<Self> {
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let recorded = Arc::clone(&events);
        let server = HttpServer::start(
            move |request| {
                if request.method == "POST" {
                    if let Ok(Value::Array(batch)) = serde_json::from_slice(&request.body) {
                        locked(&recorded).extend(batch);
                    }
                    return Some(Response::bytes("text/plain", Vec::new()).with_status(204));
                }
                Some(Response::html(page_for(&request.target)))
            },
            None,
        )
        .map_err(|error| CaseError::error("OSError", error))?;
        Ok(Self { server, events })
    }

    fn url(&self) -> String {
        format!("{}/", self.server.base_url())
    }

    fn take(&self, driver: &mut LiveAdapter) -> CaseOutcome<Vec<Event>> {
        let given_up = clock::now() + RECORD_TIMEOUT;
        let mut seen = None;
        let mut quiet_from = clock::now();
        loop {
            let count = locked(&self.events).len();
            if seen != Some(count) {
                seen = Some(count);
                quiet_from = clock::now();
            } else if clock::now() >= quiet_from + QUIET {
                let mut taken = std::mem::take(&mut *locked(&self.events));
                taken.sort_by_key(|event| event["seq"].as_i64().unwrap_or(i64::MAX));
                return Ok(taken);
            }
            if clock::now() >= given_up {
                return Err(CaseError::error("TimeoutError", ""));
            }
            driver.pump_once(RECORD_POLL)?;
        }
    }
}

impl Drop for RecordingServer {
    fn drop(&mut self) {
        self.server.close();
    }
}

fn of<'a>(events: &'a [Event], kind: &str) -> Vec<&'a Event> {
    events
        .iter()
        .filter(|event| event["type"] == kind)
        .collect()
}

fn keyed<'a>(events: &'a [Event], key: &str) -> Vec<&'a Event> {
    events
        .iter()
        .filter(|event| event["type"] == "keydown" && event["key"] == key)
        .collect()
}

fn clicked<'a>(events: &'a [Event], target: &str) -> Vec<&'a Event> {
    of(events, "click")
        .into_iter()
        .filter(|event| event["target"] == target)
        .collect()
}

fn unpacked<const N: usize>(found: Vec<&Event>) -> CaseOutcome<[&Event; N]> {
    let count = found.len();
    found.try_into().map_err(|_| {
        let detail = if count > N {
            format!("too many values to unpack (expected {N})")
        } else {
            format!("not enough values to unpack (expected {N}, got {count})")
        };
        CaseError::error("ValueError", detail)
    })
}

fn wheel_travel(events: &[&Event], scroller: &Value) -> f64 {
    events
        .iter()
        .filter(|event| event["type"] == "wheel" && &event["scroller"] == scroller)
        .map(|event| number(&event["delta"]).abs())
        .sum()
}

fn scrolls_ahead_of_their_wheels(events: &[Event]) -> Vec<Event> {
    let mut ahead = Vec::new();
    for (index, event) in events.iter().enumerate() {
        if event["type"] != "scroll" {
            continue;
        }
        let scroller = &event["scroller"];
        let in_flight = events
            .iter()
            .skip(index + 1)
            .find(|later| later["type"] == "wheel" && &later["scroller"] == scroller);
        let reached: Vec<&Event> = events.iter().take(index).chain(in_flight).collect();
        if number(&event["offset"]) > wheel_travel(&reached, scroller) + SCROLL_ROUNDING_PX {
            ahead.push(event.clone());
        }
    }
    ahead
}

fn missing_marks(event: &Event, page: &str) -> Vec<&'static str> {
    let kind = text(&event["type"]);
    let stack = &event["stack"];
    let checks = [
        ("isTrusted", event["trusted"] == true),
        (
            "user activation",
            !matches!(kind.as_str(), "pointerdown" | "mousedown") || event["activated"] == true,
        ),
        (
            "screen position",
            event["placed"].is_null() || event["placed"] == true,
        ),
        (
            "mouse pointer",
            !kind.starts_with("pointer") || event["pointer"] == "mouse",
        ),
        (
            "physical key",
            !matches!(kind.as_str(), "keydown" | "keyup") || truthy(&event["code"]),
        ),
        (
            "page-only stack",
            stack.as_str().is_none_or(|stack| {
                stack
                    .lines()
                    .filter(|line| !line.is_empty())
                    .all(|line| line.contains(page))
            }),
        ),
    ];
    checks
        .into_iter()
        .filter(|(_, present)| !present)
        .map(|(mark, _)| mark)
        .collect()
}

fn sqlite_failed(error: rusqlite::Error) -> CaseError {
    CaseError::error("sqlite3.Error", error)
}

fn seed_site_zoom(profile: &Path, host: &str, zoom: f64) -> CaseOutcome {
    let database = profile.join("content-prefs.sqlite");
    if !database.exists() {
        return Err(CaseError::Failed(
            "the browser kept no content preferences".into(),
        ));
    }
    let mut prefs = rusqlite::Connection::open(&database).map_err(sqlite_failed)?;
    let seeding = prefs.transaction().map_err(sqlite_failed)?;
    seeding
        .execute("INSERT INTO groups(name) VALUES (?)", [host])
        .map_err(sqlite_failed)?;
    seeding
        .execute("INSERT INTO settings(name) VALUES (?)", [FULL_ZOOM_SETTING])
        .map_err(sqlite_failed)?;
    seeding
        .execute(
            "INSERT INTO prefs(groupID, settingID, value, timestamp) \
             SELECT groups.id, settings.id, ?, 0 FROM groups, settings \
             WHERE groups.name = ? AND settings.name = ?",
            rusqlite::params![zoom, host, FULL_ZOOM_SETTING],
        )
        .map_err(sqlite_failed)?;
    seeding.commit().map_err(sqlite_failed)
}

struct Input {
    server: RecordingServer,
}

impl Input {
    fn set_up() -> CaseOutcome<Self> {
        Ok(Self {
            server: RecordingServer::start()?,
        })
    }

    fn opened(
        &self,
        ctx: &mut CaseContext<'_>,
        prefs: Option<Value>,
        path: &str,
    ) -> CaseOutcome<(Driver, TabId)> {
        let mut driver = match prefs {
            None if ctx.shared_driver.is_some() => ctx.started(None)?,
            prefs => {
                let config = clipboard_config(ctx, prefs.unwrap_or_else(|| json!({})))?;
                ctx.started(Some(adapter_for(config)?))?
            }
        };
        let url = format!(
            "{}{}",
            self.server.url(),
            path.strip_prefix('/').unwrap_or(path)
        );
        let tab = create_tab(&mut driver, Some(&url))?;
        self.server.take(&mut driver)?;
        Ok((driver, tab.tab_id))
    }

    fn take(&self, driver: &mut LiveAdapter) -> CaseOutcome<Vec<Event>> {
        self.server.take(driver)
    }

    fn zoomed_to(
        &self,
        ctx: &CaseContext<'_>,
        driver: &mut LiveAdapter,
        tab: &TabId,
        ratio: f64,
    ) -> CaseOutcome {
        let until = clock::now() + ZOOM_TIMEOUT;
        loop {
            let current = run_script(driver, tab, "() => devicePixelRatio")?;
            if round_half_even(APP_UNITS_PER_CSS_PIXEL / number(&current))
                == round_half_even(APP_UNITS_PER_CSS_PIXEL / ratio)
            {
                return Ok(());
            }
            if clock::now() >= until {
                return ctx.fail(format!("the page zoom stayed at {current}, not {ratio}"));
            }
            pump_for(driver, ZOOM_POLL)?;
        }
    }

    fn elsewhere(&self, driver: &mut LiveAdapter) -> CaseOutcome<TabId> {
        let url = self.server.url().replace(FIXTURE_HOST, OTHER_SITE_HOST);
        let tab = create_tab(driver, Some(&url))?.tab_id;
        self.take(driver)?;
        Ok(tab)
    }

    fn assert_real(&self, ctx: &CaseContext<'_>, events: &[Event]) -> CaseOutcome {
        ctx.assert_true(!events.is_empty(), "[] is not true")?;
        let page = self.server.url();
        for event in events {
            ctx.assert_eq_msg(
                Vec::<&str>::new(),
                missing_marks(event, &page),
                &event.to_string(),
            )?;
        }
        Ok(())
    }
}

fn click(
    driver: &mut LiveAdapter,
    tab: &TabId,
    target: ElementTarget,
    at_point: Option<types::Point>,
    deadline_ms: Option<DeadlineMs>,
) -> Result<(), LiveAdapterError> {
    driver.call(
        ops::Click {
            tab_id: tab.clone(),
            target,
            point: at_point,
        },
        deadline_ms,
    )
}

fn click_on(driver: &mut LiveAdapter, tab: &TabId, selector: &str) -> CaseOutcome {
    let target = at(driver, tab, selector)?;
    Ok(click(driver, tab, target, None, None)?)
}

fn press(
    driver: &mut LiveAdapter,
    tab: &TabId,
    selector: &str,
    deadline_ms: Option<i64>,
) -> CaseOutcome<Result<(), LiveAdapterError>> {
    let target = at(driver, tab, selector)?;
    let deadline_ms = deadline_ms.map(deadline).transpose()?;
    Ok(click(driver, tab, target, None, deadline_ms))
}

fn hover(driver: &mut LiveAdapter, tab: &TabId, selector: &str) -> CaseOutcome {
    let target = at(driver, tab, selector)?;
    Ok(driver.call(
        ops::Hover {
            tab_id: tab.clone(),
            target,
        },
        None,
    )?)
}

fn fill(
    driver: &mut LiveAdapter,
    tab: &TabId,
    text: &str,
    target: ElementTarget,
    deadline_ms: Option<DeadlineMs>,
) -> Result<Option<ElementTarget>, LiveAdapterError> {
    driver.call(
        ops::Fill {
            tab_id: tab.clone(),
            text: text.to_owned(),
            target,
        },
        deadline_ms,
    )
}

fn type_text(
    driver: &mut LiveAdapter,
    tab: &TabId,
    text: &str,
    target: ElementTarget,
) -> Result<Option<ElementTarget>, LiveAdapterError> {
    driver.call(
        ops::TypeText {
            tab_id: tab.clone(),
            text: text.to_owned(),
            target,
        },
        None,
    )
}

fn press_key(
    driver: &mut LiveAdapter,
    tab: &TabId,
    key: &str,
    target: Option<ElementTarget>,
) -> Result<(), LiveAdapterError> {
    driver.call(
        ops::Press {
            tab_id: tab.clone(),
            key: key.to_owned(),
            target,
        },
        None,
    )
}

fn scroll(
    driver: &mut LiveAdapter,
    tab: &TabId,
    pixels: i64,
    target: Option<ElementTarget>,
) -> CaseOutcome<Option<types::Scroll>> {
    Ok(driver.call(
        ops::Scroll {
            tab_id: tab.clone(),
            direction: types::ScrollDirection::Down,
            pixels,
            target,
        },
        None,
    )?)
}

fn code(error: &AdapterError) -> Option<&'static str> {
    code_of(error)
}

fn time(event: &Event) -> f64 {
    number(&event["time"])
}

fn position(events: &[Event], wanted: &Event) -> CaseOutcome<usize> {
    events
        .iter()
        .position(|event| event == wanted)
        .ok_or_else(|| CaseError::error("ValueError", format!("{wanted} is not in list")))
}

fn distinct(values: &[f64]) -> usize {
    let mut seen: Vec<f64> = Vec::new();
    for value in values {
        if !seen.contains(value) {
            seen.push(*value);
        }
    }
    seen.len()
}

fn presses_approach_aim_off_centre_hold_and_carry_buttons(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let patched = ctx.engine.name == Engine::FirefoxPatched;
    let mut offsets: Vec<f64> = Vec::new();
    for _ in 0..3 {
        hover(&mut driver, &tab, PARKED)?;
        input.take(&mut driver)?;
        click_on(&mut driver, &tab, "#click")?;
        let events = input.take(&mut driver)?;
        input.assert_real(ctx, &events)?;
        let [down] = unpacked(of(&events, "pointerdown"))?;
        let [up] = unpacked(of(&events, "pointerup"))?;
        let pressed = time(down);
        let approach = of(&events, "pointerrawupdate")
            .into_iter()
            .filter(|event| pressed - APPROACH_WINDOW_MS <= time(event) && time(event) <= pressed)
            .count();
        ctx.assert_true(
            approach >= APPROACH_MOVES,
            &format!("{approach} not greater than or equal to {APPROACH_MOVES}"),
        )?;
        let held = time(up) - pressed;
        ctx.assert_true(
            held >= MIN_HOLD_MS,
            &format!("{held} not greater than or equal to {MIN_HOLD_MS}"),
        )?;
        let [left, top, width, height] = [0, 1, 2, 3].map(|index| number(&down["box"][index]));
        offsets.push(
            (number(&down["x"]) - (left + width / 2.0))
                .abs()
                .max((number(&down["y"]) - (top + height / 2.0)).abs()),
        );
        ctx.assert_eq(1, of(&events, "click").len())?;
        if patched {
            ctx.assert_eq(1, &down["buttons"])?;
            ctx.assert_eq(0.5, &down["pressure"])?;
            ctx.assert_eq(0, &up["buttons"])?;
        }
    }
    let widest = offsets.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    ctx.assert_true(
        widest > CENTRE_TOLERANCE_PX,
        &format!("{widest} not greater than {CENTRE_TOLERANCE_PX}"),
    )
}

fn check_and_uncheck_press_the_box(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    for checked in [true, true, false] {
        let target = at(&mut driver, &tab, "#check")?;
        let tab_id = tab.clone();
        if checked {
            driver.call(ops::Check { tab_id, target }, None)?;
        } else {
            driver.call(ops::Uncheck { tab_id, target }, None)?;
        }
    }
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    ctx.assert_eq(2, of(&events, "pointerdown").len())?;
    ctx.assert_eq(2, of(&events, "change").len())
}

fn fill_and_type_reach_fields_inside_open_shadow_roots(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, SHADOW_PATH)?;
    for (script, filled, more) in [
        (OUTER_FIELD, "ops@example.test", "x"),
        (NESTED_FIELD, "deep", "er"),
    ] {
        let target = found(&mut driver, &tab, script)?;
        fill(&mut driver, &tab, filled, target, None)?;
        let target = found(&mut driver, &tab, script)?;
        type_text(&mut driver, &tab, more, target)?;
    }
    ctx.assert_eq(
        json!(["ops@example.testx", "deeper", null]),
        run_script(&mut driver, &tab, SHADOW_VALUES)?,
    )
}

fn a_closed_shadow_root_stays_out_of_reach(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, SHADOW_PATH)?;
    for typed in [false, true] {
        let target = at(&mut driver, &tab, "#closed")?;
        let outcome = if typed {
            type_text(&mut driver, &tab, "x", target)
        } else {
            fill(&mut driver, &tab, "x", target, None)
        };
        let (error, _) = raised(outcome)?;
        ctx.assert_eq(INVALID_TARGET, code(&error))?;
    }
    ctx.assert_eq(
        json!(["seed", "ab", null]),
        run_script(&mut driver, &tab, SHADOW_VALUES)?,
    )
}

fn type_presses_the_field_then_keys_each_character_at_a_human_pace(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let typed = "Hi there!";
    let target = at(&mut driver, &tab, "#type")?;
    type_text(&mut driver, &tab, typed, target)?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let inserts: Vec<&Event> = of(&events, "input")
        .into_iter()
        .filter(|event| event["inputType"] == "insertText")
        .collect();
    let characters: Vec<String> = typed.chars().map(String::from).collect();
    let data: Vec<&Value> = inserts.iter().map(|event| &event["data"]).collect();
    ctx.assert_eq(&characters, &data)?;
    let (Some(first), Some(last)) = (inserts.first(), inserts.last()) else {
        return Err(CaseError::error("IndexError", "list index out of range"));
    };
    ctx.assert_eq(format!("ab{typed}"), &last["value"])?;
    let focus = events
        .iter()
        .find(|event| event["type"] == "focus" && event["target"] == "type")
        .ok_or_else(|| CaseError::error("StopIteration", ""))?;
    let [pressed, ..] = of(&events, "pointerdown")[..] else {
        return Err(CaseError::error("IndexError", "list index out of range"));
    };
    let (pressed_at, focused_at) = (position(&events, pressed)?, position(&events, focus)?);
    ctx.assert_true(
        pressed_at < focused_at,
        &format!("{pressed_at} not less than {focused_at}"),
    )?;
    let lead = time(first) - time(focus);
    ctx.assert_true(
        lead >= FOCUS_TO_TEXT_MS,
        &format!("{lead} not greater than or equal to {FOCUS_TO_TEXT_MS}"),
    )?;
    let mut holds: Vec<f64> = Vec::new();
    let mut downs: Vec<f64> = Vec::new();
    for insert in &inserts {
        let index = position(&events, insert)?;
        let key = &insert["data"];
        let down = events
            .iter()
            .take(index)
            .rfind(|event| event["type"] == "keydown" && &event["key"] == key)
            .ok_or_else(|| CaseError::error("StopIteration", ""))?;
        let up = events
            .iter()
            .skip(index)
            .find(|event| event["type"] == "keyup" && &event["key"] == key)
            .ok_or_else(|| CaseError::error("StopIteration", ""))?;
        downs.push(time(down));
        holds.push(time(up) - time(down));
    }
    let gaps: Vec<f64> = downs
        .windows(2)
        .map(|pair| {
            pair.get(1).copied().unwrap_or_default() - pair.first().copied().unwrap_or_default()
        })
        .collect();
    let (held, gapped) = (distinct(&holds), distinct(&gaps));
    ctx.assert_true(held > 1, &format!("{held} not greater than 1"))?;
    ctx.assert_true(gapped > 1, &format!("{gapped} not greater than 1"))
}

fn select_chooses_from_the_open_dropdown_with_one_change(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let target = at(&mut driver, &tab, "#choose")?;
    driver.call(
        ops::Select {
            tab_id: tab.clone(),
            value: "Big Apple".into(),
            target,
        },
        None,
    )?;
    click_on(&mut driver, &tab, "#click")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let chosen: Vec<Value> = events
        .iter()
        .filter(|event| event["type"] == "input" || event["type"] == "change")
        .map(|event| json!([event["type"], event["value"]]))
        .collect();
    ctx.assert_eq(
        json!([["input", "Big Apple"], ["change", "Big Apple"]]),
        &chosen,
    )?;
    let keydowns = of(&events, "keydown");
    let Some((opener, tabs)) = keydowns.split_last() else {
        return Err(CaseError::error(
            "ValueError",
            "not enough values to unpack (expected at least 1, got 0)",
        ));
    };
    let keys: BTreeSet<String> = tabs.iter().map(|event| text(&event["key"])).collect();
    ctx.assert_eq(["Tab"], &keys)?;
    ctx.assert_eq(
        json!(["ArrowDown", "choose", "Alpha"]),
        json!([opener["key"], opener["target"], opener["value"]]),
    )?;
    ctx.assert_eq(1, clicked(&events, "click").len())
}

fn scrolls_turn_the_wheel(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let page = scroll(&mut driver, &tab, 400, None)?;
    let target = at(&mut driver, &tab, "#pane")?;
    let pane = scroll(&mut driver, &tab, 300, Some(target))?;
    click_on(&mut driver, &tab, "#far")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    ctx.assert_eq(400, page.map(|page| page.moved))?;
    ctx.assert_eq(300, pane.map(|pane| pane.moved))?;
    ctx.assert_true(!of(&events, "wheel").is_empty(), "[] is not true")?;
    ctx.assert_eq(1, clicked(&events, "far").len())?;
    let scrollers: BTreeSet<String> = of(&events, "scroll")
        .iter()
        .map(|event| text(&event["scroller"]))
        .collect();
    ctx.assert_eq(["document", "pane"], &scrollers)?;
    ctx.assert_eq(Vec::<Value>::new(), scrolls_ahead_of_their_wheels(&events))
}

fn a_quirks_mode_page_is_clicked_in_place_and_revealed_by_wheel(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, QUIRKS_PATH)?;
    ctx.assert_eq(
        "BackCompat",
        run_script(&mut driver, &tab, "() => document.compatMode")?,
    )?;
    click_on(&mut driver, &tab, "#click")?;
    let near = input.take(&mut driver)?;
    click_on(&mut driver, &tab, "#far")?;
    let far = input.take(&mut driver)?;
    let both: Vec<Event> = near.iter().chain(&far).cloned().collect();
    input.assert_real(ctx, &both)?;
    ctx.assert_eq(Vec::<Value>::new(), of(&near, "scroll"))?;
    ctx.assert_eq(1, clicked(&near, "click").len())?;
    ctx.assert_eq(1, clicked(&far, "far").len())?;
    ctx.assert_true(!of(&far, "wheel").is_empty(), "[] is not true")?;
    ctx.assert_eq(Vec::<Value>::new(), scrolls_ahead_of_their_wheels(&far))
}

fn a_target_cut_off_by_the_document_edge_is_clicked_where_seen(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    click_on(&mut driver, &tab, "#peek")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    ctx.assert_eq(Vec::<Value>::new(), of(&events, "wheel"))?;
    ctx.assert_eq(1, clicked(&events, "peek").len())
}

fn pointer_positions_keep_half_pixels_at_two_device_pixels(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) =
        input.opened(ctx, Some(json!({"layout.css.devPixelsPerPx": "2"})), "/")?;
    click_on(&mut driver, &tab, "#click")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let positions: Vec<f64> = of(&events, "pointerrawupdate")
        .iter()
        .map(|event| number(&event["x"]))
        .collect();
    ctx.assert_true(
        positions
            .iter()
            .any(|position| position.rem_euclid(1.0) == 0.5),
        &format!("{positions:?}"),
    )
}

fn a_page_that_stops_answering_frees_input_and_the_clipboard(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let config = clipboard_config(ctx, json!({}))?;
    let run_root = PathBuf::from(config["profile_dir"].as_str().unwrap_or_default())
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut driver = ctx.started(Some(adapter_for(config)?))?;
    let tab = create_tab(
        &mut driver,
        Some(&format!("{}?busy=input", input.server.url())),
    )?
    .tab_id;
    input.take(&mut driver)?;
    let other = input.elsewhere(&mut driver)?;
    let field = at(&mut driver, &tab, "#fill")?;
    let begun = clock::now();
    let outcome = fill(
        &mut driver,
        &tab,
        "secret",
        field,
        Some(deadline(WEDGED_BUDGET_MS)?),
    );
    let (error, _) = raised(outcome)?;
    ctx.assert_eq(DEADLINE_EXPIRED, kind_of(&error))?;
    let budget = Duration::from_millis(WEDGED_BUDGET_MS.unsigned_abs()) + WEDGED_SLACK;
    let elapsed = begun.elapsed();
    ctx.assert_true(
        elapsed < budget,
        &format!("{elapsed:?} not less than {budget:?}"),
    )?;
    press(&mut driver, &other, "#click", None)??;
    let events = input.take(&mut driver)?;
    ctx.assert_eq(1, clicked(&events, "click").len())?;
    ctx.assert_eq("", clipboard_text(&mut driver, &other)?)?;
    if !driver.discard() {
        let _ = kill_browsers_launched_under(&run_root);
    }
    Ok(())
}

fn a_click_that_opens_confirm_frees_input_for_the_next_session(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let other = input.elsewhere(&mut driver)?;
    let begun = clock::now();
    press(&mut driver, &tab, "#confirm", Some(DIALOG_BUDGET_MS))??;
    let budget = Duration::from_millis(DIALOG_BUDGET_MS.unsigned_abs());
    let elapsed = begun.elapsed();
    ctx.assert_true(
        elapsed < budget,
        &format!("{elapsed:?} not less than {budget:?}"),
    )?;
    press(&mut driver, &other, "#click", None)??;
    let events = input.take(&mut driver)?;
    ctx.assert_eq(1, clicked(&events, "click").len())
}

fn no_press(ctx: &CaseContext<'_>, events: &[Event]) -> CaseOutcome {
    let pressed: Vec<&Event> = of(events, "pointerdown")
        .into_iter()
        .chain(of(events, "mousedown"))
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), pressed)
}

fn a_target_that_moves_during_the_glide_is_not_pressed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/?shift=click")?;
    let (error, _) = raised(press(&mut driver, &tab, "#click", None)?)?;
    ctx.assert_eq(STALE_REF, code(&error))?;
    let events = input.take(&mut driver)?;
    ctx.assert_true(!of(&events, "mousemove").is_empty(), "[] is not true")?;
    no_press(ctx, &events)
}

fn a_target_replaced_by_its_twin_during_the_glide_is_pressed(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/?swap=same")?;
    press(&mut driver, &tab, "#click", None)??;
    let events = input.take(&mut driver)?;
    ctx.assert_eq(1, clicked(&events, "click").len())
}

fn a_target_replaced_by_another_control_is_not_pressed(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/?swap=other")?;
    let (error, _) = raised(press(&mut driver, &tab, "#click", None)?)?;
    ctx.assert_eq(STALE_REF, code(&error))?;
    let events = input.take(&mut driver)?;
    no_press(ctx, &events)
}

fn a_return_that_submits_stops_the_rest_of_the_text(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let field = at(&mut driver, &tab, "#submit-field")?;
    let (error, _) = raised(type_text(&mut driver, &tab, "ab\ncdefghijklmnop", field))?;
    ctx.assert_eq(STALE_REF, code(&error))?;
    let events = input.take(&mut driver)?;
    let landed: Vec<&Event> = events
        .iter()
        .filter(|event| text(&event["href"]).contains("landed"))
        .collect();
    ctx.assert_true(
        !landed.is_empty(),
        "the form submitted and the next page loaded",
    )?;
    let keys: Vec<Value> = landed
        .iter()
        .filter(|event| {
            truthy(&event["key"]) && !(event["type"] == "keyup" && event["key"] == "Enter")
        })
        .map(|event| json!([event["type"], event["key"]]))
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), keys)
}

fn a_press_that_does_not_focus_the_field_sends_no_keys(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    click_on(&mut driver, &tab, "#type")?;
    input.take(&mut driver)?;
    let target = at(&mut driver, &tab, "#trap")?;
    let outcome = fill(&mut driver, &tab, "secret", target, None);
    let (error, _) = raised(outcome)?;
    let events = input.take(&mut driver)?;
    ctx.assert_eq(INVALID_TARGET, code(&error))?;
    let typed: Vec<&Event> = of(&events, "keydown")
        .into_iter()
        .chain(of(&events, "input"))
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), typed)?;
    ctx.assert_eq(1, of(&events, "pointerdown").len())?;
    ctx.assert_eq(
        json!(["ab", ""]),
        run_script(
            &mut driver,
            &tab,
            "() => ['#type', '#trap'].map(s => document.querySelector(s).value)",
        )?,
    )
}

fn zoomed_press(ctx: &mut CaseContext<'_>, input: &Input, zoom: f64) -> CaseOutcome {
    let config = clipboard_config(ctx, json!({}))?;
    let mut seeding = adapter_for(config.clone())?;
    seeding.start()?;
    let seeded = create_tab(&mut seeding, Some(&input.server.url()));
    seeding.stop()?;
    seeded?;
    seed_site_zoom(
        &PathBuf::from(config["profile_dir"].as_str().unwrap_or_default()),
        FIXTURE_HOST,
        zoom,
    )?;
    let mut driver = ctx.started(Some(adapter_for(config.clone())?))?;
    let tab = create_tab(&mut driver, Some(&input.server.url()))?.tab_id;
    let identity = &config["machine_identity"];
    let base = if identity.is_null() {
        1.0
    } else {
        number(&identity["pixel_ratio"])
    };
    input.zoomed_to(ctx, &mut driver, &tab, zoom * base)?;
    input.take(&mut driver)?;
    click_on(&mut driver, &tab, "#zoomed")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    ctx.assert_eq(1, clicked(&events, "zoomed").len())?;
    let [down] = unpacked(of(&events, "pointerdown"))?;
    ctx.assert_eq("zoomed", &down["target"])?;
    Ok(driver.stop()?)
}

fn presses_land_on_target_at_site_zoom(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    for zoom in SITE_ZOOMS {
        ctx.subtest(&format!("zoom={zoom}"), |ctx| {
            zoomed_press(ctx, &input, *zoom)
        });
    }
    Ok(())
}

fn browser_shortcuts_are_refused_before_any_key(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let field = at(&mut driver, &tab, "#type")?;
    for chord in refused_chords() {
        for target in [None, Some(field.clone())] {
            let named = if target.is_some() { "True" } else { "False" };
            ctx.subtest(&format!("chord={chord}, target={named}"), |ctx| {
                let (error, _) = raised(press_key(&mut driver, &tab, &chord, target))?;
                ctx.assert_eq(INVALID_TARGET, code(&error))
            });
        }
    }
    let events = input.take(&mut driver)?;
    ctx.assert_eq(Vec::<Value>::new(), of(&events, "keydown"))?;
    ctx.assert_eq(
        input.server.url(),
        run_script(&mut driver, &tab, "() => location.href")?,
    )
}

fn a_hidden_checkbox_is_pressed_through_its_label(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let target = at(&mut driver, &tab, "#hidden-box")?;
    driver.call(
        ops::Check {
            tab_id: tab.clone(),
            target,
        },
        None,
    )?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let [down] = unpacked(of(&events, "pointerdown"))?;
    ctx.assert_true(
        down["target"] == "agree" || down["target"] == "hidden-box",
        &format!("{} not found in {{'agree', 'hidden-box'}}", down["target"]),
    )?;
    let keys: Vec<&Event> = keyed(&events, "Tab")
        .into_iter()
        .chain(keyed(&events, " "))
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), keys)?;
    let checked = run_script(
        &mut driver,
        &tab,
        "() => document.querySelector('#hidden-box').checked",
    )?;
    ctx.assert_true(truthy(&checked), &format!("{checked} is not true"))
}

fn quick_presses_on_one_spot_stay_single_clicks(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    for _ in 0..2 {
        let target = at(&mut driver, &tab, "#click")?;
        click(&mut driver, &tab, target, Some(point(40.0, 30.0)?), None)?;
    }
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let [first, second] = unpacked(of(&events, "pointerdown"))?;
    let between = time(second) - time(first);
    ctx.assert_true(
        between >= DOUBLE_CLICK_MS,
        &format!("{between} not greater than or equal to {DOUBLE_CLICK_MS}"),
    )?;
    let details: Vec<&Value> = clicked(&events, "click")
        .iter()
        .map(|event| &event["detail"])
        .collect();
    ctx.assert_eq([1, 1], &details)?;
    ctx.assert_eq(Vec::<Value>::new(), of(&events, "dblclick"))
}

fn the_pointer_never_moves_in_place(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    for selector in ["#click", "#check", "#click"] {
        hover(&mut driver, &tab, selector)?;
        click_on(&mut driver, &tab, selector)?;
    }
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let moves: Vec<Value> = of(&events, "pointerrawupdate")
        .iter()
        .map(|event| json!([event["x"], event["y"]]))
        .collect();
    ctx.assert_true(!moves.is_empty(), "[] is not true")?;
    let still: Vec<&[Value]> = moves
        .windows(2)
        .filter(|pair| pair.first() == pair.get(1))
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), still)
}

fn an_open_dropdown_takes_the_approach_and_closes_at_the_press(
    ctx: &mut CaseContext<'_>,
) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    click_on(&mut driver, &tab, "#choose")?;
    let opened = input.take(&mut driver)?;
    ctx.assert_eq(Vec::<Value>::new(), clicked(&opened, "choose"))?;
    let open = run_script(&mut driver, &tab, OPEN_SELECT)?;
    ctx.assert_true(truthy(&open), &format!("{open} is not true"))?;
    click_on(&mut driver, &tab, "#click")?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let [down] = unpacked(of(&events, "pointerdown"))?;
    ctx.assert_eq("click", &down["target"])?;
    ctx.assert_eq(1, of(&events, "pointerup").len())?;
    ctx.assert_eq(1, of(&events, "mouseup").len())?;
    let before = events.get(..position(&events, down)?).unwrap_or_default();
    ctx.assert_eq(Vec::<Value>::new(), of(before, "pointerrawupdate"))?;
    let details: Vec<&Value> = clicked(&events, "click")
        .iter()
        .map(|event| &event["detail"])
        .collect();
    ctx.assert_eq([1], &details)?;
    ctx.assert_eq(
        json!([false, "Alpha"]),
        run_script(
            &mut driver,
            &tab,
            "() => [document.querySelector('#choose').matches(':open'), \
             document.querySelector('#choose').value]",
        )?,
    )
}

fn an_open_date_panel_closes_before_a_press_beneath_it(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let size = run_script(
        &mut driver,
        &tab,
        "() => { const box = document.querySelector('#date')\
         .getBoundingClientRect(); return [box.width, box.height]; }",
    )?;
    let (width, height) = (number(&size[0]), number(&size[1]));
    let target = at(&mut driver, &tab, "#date")?;
    click(
        &mut driver,
        &tab,
        target,
        Some(point(width - DATE_ICON_INSET_PX, height / 2.0)?),
        None,
    )?;
    let open = run_script(&mut driver, &tab, OPEN_DATE)?;
    ctx.assert_true(truthy(&open), &format!("{open} is not true"))?;
    input.take(&mut driver)?;
    click_on(&mut driver, &tab, "#below-date")?;
    let events = input.take(&mut driver)?;
    ctx.assert_eq(1, clicked(&events, "below-date").len())?;
    let open = run_script(&mut driver, &tab, OPEN_DATE)?;
    ctx.assert_false(truthy(&open), &format!("{open} is not false"))
}

fn a_slash_opens_quick_find_which_then_takes_each_letter(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let mut seen: Vec<Value> = Vec::new();
    for key in QUICK_FIND_KEYS {
        press_key(&mut driver, &tab, key, None)?;
        pump_for(&mut driver, QUIET)?;
        let events: Vec<Event> = input
            .take(&mut driver)?
            .into_iter()
            .filter(|event| event["key"] == *key)
            .collect();
        input.assert_real(ctx, &events)?;
        let kinds: Vec<String> = events.iter().map(|event| text(&event["type"])).collect();
        let state = run_script(&mut driver, &tab, PAGE_FOCUS_AND_SELECTION)?;
        seen.push(json!([key, kinds, state]));
    }
    ctx.assert_eq(quick_find_seen(), seen)
}

fn until_open_choosers(
    ctx: &CaseContext<'_>,
    driver: &mut LiveAdapter,
    tab: &TabId,
    expected: Value,
) -> CaseOutcome {
    let until = clock::now() + CHOOSER_TIMEOUT;
    loop {
        let found = run_script(driver, tab, OPEN_CHOOSERS)?;
        if found == expected {
            return Ok(());
        }
        if clock::now() >= until {
            return ctx.fail(format!("the page held {found} open, not {expected}"));
        }
        pump_for(driver, CHOOSER_POLL)?;
    }
}

fn chooser_reported(driver: &mut LiveAdapter, tab: &TabId) -> CaseOutcome<bool> {
    let until = clock::now() + CHOOSER_TIMEOUT;
    while !driver.take_unanswered_file_chooser(tab) {
        if clock::now() >= until {
            return Ok(false);
        }
        pump_for(driver, CHOOSER_POLL)?;
    }
    Ok(true)
}

fn chooser_session(
    ctx: &CaseContext<'_>,
    input: &Input,
    driver: &mut LiveAdapter,
    tab: &TabId,
) -> CaseOutcome<TabId> {
    press(driver, tab, "#file", None)??;
    until_open_choosers(ctx, driver, tab, json!(["file"]))?;
    ctx.assert_true(chooser_reported(driver, tab)?, "False is not true")?;
    pump_for(driver, UNANSWERED_CHOOSER)?;
    ctx.assert_eq(json!(["file"]), run_script(driver, tab, OPEN_CHOOSERS)?)?;
    press(driver, tab, "#file", None)??;
    pump_for(driver, QUIET)?;
    ctx.assert_eq(json!(["file"]), run_script(driver, tab, OPEN_CHOOSERS)?)?;
    ctx.assert_false(
        driver.take_unanswered_file_chooser(tab),
        "True is not false",
    )?;
    press(driver, tab, "#file-two", None)??;
    until_open_choosers(ctx, driver, tab, json!(["file", "file-two"]))?;
    ctx.assert_true(chooser_reported(driver, tab)?, "False is not true")?;
    press(driver, tab, "#click", None)??;
    let events = input.take(driver)?;
    ctx.assert_eq(1, clicked(&events, "click").len())?;
    let settled: Vec<&Event> = events
        .iter()
        .filter(|event| event["type"] == "cancel" || event["type"] == "change")
        .collect();
    ctx.assert_eq(Vec::<Value>::new(), settled)?;
    driver.call(
        ops::Navigate {
            tab_id: tab.clone(),
            url: input.server.url(),
            wait_until: DOM_CONTENT_LOADED,
        },
        None,
    )?;
    input.take(driver)?;
    press(driver, tab, "#file", None)??;
    until_open_choosers(ctx, driver, tab, json!(["file"]))?;
    ctx.assert_true(chooser_reported(driver, tab)?, "False is not true")?;
    close_tab(driver, tab)?;
    let other = create_tab(driver, Some(&input.server.url()))?.tab_id;
    input.take(driver)?;
    press(driver, &other, "#click", None)??;
    let events = input.take(driver)?;
    ctx.assert_eq(1, clicked(&events, "click").len())?;
    Ok(other)
}

fn a_file_chooser_stays_open_unanswered_without_a_panel(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let browser = own_descendants()?;
    if browser.is_empty() {
        return ctx.fail("the browser runs under the test process");
    }
    let before: BTreeSet<i64> = on_screen_windows()?
        .iter()
        .map(|window| window.window_id)
        .collect();
    let watch = WindowWatch::start()?;
    let session = chooser_session(ctx, &input, &mut driver, &tab);
    let samples = watch.stop();
    let other = session?;
    let mut appeared = Vec::new();
    for window in samples.into_iter().flatten() {
        let ours = i32::try_from(window.pid).is_ok_and(|pid| browser.contains(&pid))
            || window.owner == OPEN_AND_SAVE_PANEL_OWNER;
        if !before.contains(&window.window_id) && ours && !appeared.contains(&window) {
            appeared.push(window);
        }
    }
    ctx.assert_eq(Vec::<Value>::new(), &appeared)?;
    ctx.assert_false(
        driver.take_unanswered_file_chooser(&other),
        "True is not false",
    )
}

fn drag_carries_a_drag_session_to_the_drop_target(ctx: &mut CaseContext<'_>) -> CaseOutcome {
    let input = Input::set_up()?;
    let (mut driver, tab) = input.opened(ctx, None, "/")?;
    let target = at(&mut driver, &tab, "#handle")?;
    let destination = at(&mut driver, &tab, "#drop")?;
    driver.call(
        ops::Drag {
            tab_id: tab.clone(),
            target,
            source_point: None,
            destination: Some(destination),
            destination_point: None,
            offset: None,
            hold: false,
        },
        None,
    )?;
    let events = input.take(&mut driver)?;
    input.assert_real(ctx, &events)?;
    let dragged: Vec<&Value> = events
        .iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("dragstart" | "drop" | "dragend")
            )
        })
        .map(|event| &event["type"])
        .collect();
    ctx.assert_eq(["dragstart", "drop", "dragend"], &dragged)?;
    let Some(dropped) = of(&events, "drop").first().copied() else {
        return Err(CaseError::error("IndexError", "list index out of range"));
    };
    ctx.assert_eq("drop", &dropped["target"])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{PAGE, missing_marks, page_for, refused_chords, scrolls_ahead_of_their_wheels};

    #[test]
    fn a_scroll_past_the_wheels_that_reach_it_is_ahead() {
        let events = vec![
            json!({"type": "wheel", "scroller": "document", "delta": 100}),
            json!({"type": "scroll", "scroller": "document", "offset": 150}),
            json!({"type": "wheel", "scroller": "document", "delta": 100}),
            json!({"type": "scroll", "scroller": "document", "offset": 301.5}),
        ];
        assert_eq!(
            vec![json!({"type": "scroll", "scroller": "document", "offset": 301.5})],
            scrolls_ahead_of_their_wheels(&events)
        );
    }

    #[test]
    fn a_synthetic_press_misses_its_marks() {
        let page = "http://127.0.0.1:1/";
        let event = json!({
            "type": "pointerdown", "trusted": false, "activated": false, "placed": false,
            "pointer": "pen", "code": null,
            "stack": "record@http://127.0.0.1:1/:1\nrun@chrome://x:2\n",
        });
        assert_eq!(
            vec![
                "isTrusted",
                "user activation",
                "screen position",
                "mouse pointer",
                "page-only stack"
            ],
            missing_marks(&event, page)
        );
    }

    #[test]
    fn the_quirks_page_drops_only_the_doctype() {
        assert_eq!(PAGE, format!("<!doctype html>{}", page_for("/quirks")));
        assert_eq!(9, refused_chords().len());
    }
}
